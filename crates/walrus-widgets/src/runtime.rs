//! [`Providers`]: the running data sources of the host.
//!
//! Scenes name sources and fields; the host *binds* each one to an
//! [`InputId`] once, when it loads the scene, and reads it by that id every
//! frame. Binding the same source (same provider and options) from several
//! scenes shares one instance: five CPU widgets on three monitors still
//! mean one CPU reading per interval.
//!
//! * `time` and `uptime` are computed when read. They need no thread, and
//!   say when they next change, so the host sleeps until then.
//! * `cpu`, `ram`, `net` and `weather` are sampled by a thread each, but
//!   only while [`Providers::set_active`] names them (the host names the
//!   sources of scenes on outputs a person can see). A new sample wakes the
//!   host through the notifier; [`Providers::take_updated`] says which
//!   sources changed. Hidden or paused: no thread runs a sample.

use crate::pollers::{self, Fetch, Poll};
use crate::time::TimeSource;
use crate::{Change, Reading};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use walrus_scene::bind::{Field, Provider, SourceDecl, Value};

/// A source the host has bound.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SourceId(u32);

/// A field of a source the host has bound; what it reads each frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct InputId(u32);

/// Wakes the host when a sample arrives.
pub type Notify = Arc<dyn Fn() + Send + Sync>;

// Boxed: a time source carries a zone table, the others are small.
enum Kind {
    Time(Box<TimeSource>),
    Uptime,
    Polled(Polled),
}

struct Polled {
    shared: Arc<Shared>,
    /// Created at the first activation.
    thread: Option<JoinHandle<()>>,
    /// Built when the thread starts.
    poller: Option<(Box<dyn Poll>, Duration)>,
}

struct Source {
    decl: SourceDecl,
    kind: Kind,
}

struct Input {
    source: SourceId,
    field: Field,
    /// Position in the provider's field table (polled providers and uptime).
    index: usize,
}

/// State shared between a polled source and its thread.
#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    cv: Condvar,
    values: Mutex<Option<Arc<Vec<Value>>>>,
}

#[derive(Default)]
struct State {
    active: bool,
    stop: bool,
}

pub struct Providers {
    sources: Vec<Source>,
    by_key: HashMap<String, SourceId>,
    inputs: Vec<Input>,
    input_index: HashMap<(SourceId, Field), InputId>,
    updated: Arc<Mutex<Vec<SourceId>>>,
    notify: Notify,
    fetch: Option<Arc<dyn Fetch>>,
    cache_dir: Option<PathBuf>,
    /// Which polled sources are running now.
    running: HashSet<SourceId>,
}

impl std::fmt::Debug for Providers {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Providers").field("sources", &self.sources.len()).field("inputs", &self.inputs.len()).finish()
    }
}

impl Providers {
    /// `notify` is called (from a sampling thread) after each new sample.
    /// Weather forecasts are cached in `cache_dir`, if given.
    pub fn new(notify: Notify, cache_dir: Option<PathBuf>) -> Providers {
        #[cfg(windows)]
        let fetch: Option<Arc<dyn Fetch>> = Some(Arc::new(pollers::WinHttp));
        #[cfg(not(windows))]
        let fetch: Option<Arc<dyn Fetch>> = None;
        Providers::with_fetch(notify, cache_dir, fetch)
    }

    /// Like [`new`](Self::new), with another way to reach the network.
    pub fn with_fetch(notify: Notify, cache_dir: Option<PathBuf>, fetch: Option<Arc<dyn Fetch>>) -> Providers {
        Providers {
            sources: Vec::new(),
            by_key: HashMap::new(),
            inputs: Vec::new(),
            input_index: HashMap::new(),
            updated: Arc::default(),
            notify,
            fetch,
            cache_dir,
            running: HashSet::new(),
        }
    }

    /// The source for `decl` (created on first use).
    pub fn source(&mut self, decl: &SourceDecl) -> SourceId {
        let key = decl.key();
        if let Some(&id) = self.by_key.get(&key) {
            return id;
        }
        let id = SourceId(self.sources.len() as u32);
        let kind = match decl.provider {
            Provider::Time => Kind::Time(Box::new(TimeSource::new(decl))),
            Provider::Uptime => Kind::Uptime,
            _ => Kind::Polled(Polled {
                shared: Arc::default(),
                thread: None,
                poller: pollers::for_source(decl, self.fetch.clone(), self.cache_dir.clone()),
            }),
        };
        self.sources.push(Source { decl: decl.clone(), kind });
        self.by_key.insert(key, id);
        id
    }

    /// The input reading `field` of `decl`'s source, or `None` if the
    /// provider has no such field.
    pub fn bind(&mut self, decl: &SourceDecl, field: &Field) -> Option<InputId> {
        let source = self.source(decl);
        if let Some(&id) = self.input_index.get(&(source, field.clone())) {
            return Some(id);
        }
        let index = match field {
            Field::Named(name) => decl.provider.fields().iter().position(|f| f.name == name)?,
            Field::Strftime(_) if decl.provider.formats_time() => 0,
            Field::Strftime(_) => return None,
        };
        let id = InputId(self.inputs.len() as u32);
        self.inputs.push(Input { source, field: field.clone(), index });
        self.input_index.insert((source, field.clone()), id);
        Some(id)
    }

    pub fn source_of(&self, input: InputId) -> SourceId {
        self.inputs[input.0 as usize].source
    }

    /// The current value of `input`, and when it next changes by itself.
    /// `None` while a sampled source has no sample yet (or cannot make one).
    pub fn read(&self, input: InputId) -> Option<Reading> {
        let i = &self.inputs[input.0 as usize];
        match &self.sources[i.source.0 as usize].kind {
            Kind::Time(t) => t.read(&i.field),
            Kind::Uptime => uptime(i.index),
            Kind::Polled(p) => {
                let values = p.shared.values.lock().unwrap_or_else(|e| e.into_inner()).clone()?;
                Some(Reading { value: values.get(i.index)?.clone(), change: Change::Never })
            }
        }
    }

    /// Runs exactly the sampled sources in `wanted` and stops the others.
    /// Computed sources are always available and ignore this.
    pub fn set_active(&mut self, wanted: &HashSet<SourceId>) {
        for (index, source) in self.sources.iter_mut().enumerate() {
            let id = SourceId(index as u32);
            let Kind::Polled(p) = &mut source.kind else { continue };
            let on = wanted.contains(&id);
            if on == self.running.contains(&id) {
                continue;
            }
            if on {
                self.running.insert(id);
                if p.thread.is_none() {
                    let Some((poller, _)) = p.poller.take() else {
                        tracing::warn!("source {:?} cannot be sampled on this system", source.decl.name);
                        continue;
                    };
                    let shared = p.shared.clone();
                    let updated = self.updated.clone();
                    let notify = self.notify.clone();
                    let name = format!("walrus-{}", source.decl.provider.name());
                    p.thread = std::thread::Builder::new()
                        .name(name)
                        .stack_size(256 * 1024)
                        .spawn(move || sample_loop(id, poller, shared, updated, notify))
                        .map_err(|e| tracing::error!("could not start the sampling thread: {e}"))
                        .ok();
                }
            } else {
                self.running.remove(&id);
            }
            let mut st = p.shared.state.lock().unwrap_or_else(|e| e.into_inner());
            st.active = on;
            p.shared.cv.notify_all();
        }
    }

    /// Sources that got a new sample since the last call.
    pub fn take_updated(&self) -> Vec<SourceId> {
        let mut u = self.updated.lock().unwrap_or_else(|e| e.into_inner());
        let mut taken = std::mem::take(&mut *u);
        taken.sort_unstable_by_key(|s| s.0);
        taken.dedup();
        taken
    }

    /// Sampled sources running now (for tests and diagnostics).
    pub fn running(&self) -> usize {
        self.running.len()
    }
}

impl Drop for Providers {
    fn drop(&mut self) {
        for source in &mut self.sources {
            if let Kind::Polled(p) = &mut source.kind {
                {
                    let mut st = p.shared.state.lock().unwrap_or_else(|e| e.into_inner());
                    st.stop = true;
                }
                p.shared.cv.notify_all();
                if let Some(t) = p.thread.take() {
                    let _ = t.join();
                }
            }
        }
    }
}

/// The thread of one sampled source: waits while it is not wanted, samples
/// when due, publishes, tells the host.
fn sample_loop(id: SourceId, mut poller: Box<dyn Poll>, shared: Arc<Shared>, updated: Arc<Mutex<Vec<SourceId>>>, notify: Notify) {
    let mut due: Option<Instant> = None;
    let mut was_active = false;
    loop {
        {
            let mut st = shared.state.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if st.stop {
                    return;
                }
                if !st.active {
                    if was_active {
                        // Not read for a while: rates must start over.
                        poller.reset();
                        was_active = false;
                    }
                    due = None;
                    st = shared.cv.wait(st).unwrap_or_else(|e| e.into_inner());
                    continue;
                }
                was_active = true;
                let now = Instant::now();
                match due {
                    None => break,
                    Some(d) if d <= now => break,
                    Some(d) => {
                        st = shared.cv.wait_timeout(st, d - now).unwrap_or_else(|e| e.into_inner()).0;
                    }
                }
            }
        }
        let sample = poller.poll();
        due = Some(Instant::now() + sample.next);
        if let Some(values) = sample.values {
            *shared.values.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(values));
            updated.lock().unwrap_or_else(|e| e.into_inner()).push(id);
            notify();
        }
    }
}

/// Uptime fields, computed when read.
fn uptime(index: usize) -> Option<Reading> {
    #[cfg(windows)]
    let ms = walrus_platform::sysinfo::uptime_ms();
    #[cfg(not(windows))]
    let ms = 0u64;
    uptime_at(ms, index)
}

/// Fields in table order: total, days, hours, minutes, seconds.
fn uptime_at(ms: u64, index: usize) -> Option<Reading> {
    let s = ms / 1000;
    let into_second = Duration::from_millis(ms % 1000);
    let (value, unit) = match index {
        0 => (s, 1),
        1 => (s / 86_400, 86_400),
        2 => (s / 3600 % 24, 3600),
        3 => (s / 60 % 60, 60),
        4 => (s % 60, 1),
        _ => return None,
    };
    // Until the next whole `unit` seconds of uptime.
    let into_unit = Duration::from_secs(s % unit) + into_second;
    let wait = Duration::from_secs(unit).saturating_sub(into_unit) + Duration::from_millis(2);
    Some(Reading { value: Value::Number(value as f64), change: Change::After(wait) })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn decl(provider: Provider) -> SourceDecl {
        SourceDecl::default_for(provider)
    }

    fn named(f: &str) -> Field {
        Field::Named(f.into())
    }

    fn providers() -> (Providers, Arc<AtomicUsize>) {
        let wakes = Arc::new(AtomicUsize::new(0));
        let w = wakes.clone();
        (Providers::with_fetch(Arc::new(move || {
            w.fetch_add(1, Ordering::SeqCst);
        }), None, None), wakes)
    }

    /// Counts its samples; the value is the count.
    struct Counter(Arc<AtomicUsize>, usize);
    impl Poll for Counter {
        fn poll(&mut self) -> pollers::Sample {
            let n = self.0.fetch_add(1, Ordering::SeqCst) + 1;
            let mut values = vec![Value::Number(0.0); self.1];
            values[0] = Value::Number(n as f64);
            pollers::Sample { values: Some(values), next: Duration::from_millis(5) }
        }
    }

    /// Replaces cpu's poller by a counter.
    fn counting(p: &mut Providers, polls: &Arc<AtomicUsize>) -> SourceId {
        let id = p.source(&decl(Provider::Cpu));
        let Kind::Polled(polled) = &mut p.sources[id.0 as usize].kind else { panic!() };
        polled.poller = Some((Box::new(Counter(polls.clone(), Provider::Cpu.fields().len())), Duration::from_millis(5)));
        id
    }

    fn wait_for(what: &str, mut ok: impl FnMut() -> bool) {
        let start = Instant::now();
        while !ok() {
            assert!(start.elapsed() < Duration::from_secs(5), "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn the_same_source_is_shared_whatever_it_is_called() {
        let (mut p, _) = providers();
        let a = p.bind(&decl(Provider::Cpu), &named("total")).unwrap();
        let again = p.bind(&decl(Provider::Cpu), &named("total")).unwrap();
        let other_field = p.bind(&decl(Provider::Cpu), &named("cores")).unwrap();
        let renamed = SourceDecl { name: "processor".into(), ..decl(Provider::Cpu) };
        let via_other_name = p.bind(&renamed, &named("total")).unwrap();
        assert_eq!((a, a), (again, via_other_name));
        assert_ne!(a, other_field);
        assert_eq!(p.source_of(a), p.source_of(other_field));
        assert_eq!(p.sources.len(), 1);
        // Another zone is another source.
        let tokyo = SourceDecl { name: "tokyo".into(), zone: Some("Asia/Tokyo".into()), ..decl(Provider::Time) };
        let t = p.bind(&tokyo, &named("hour")).unwrap();
        assert_ne!(p.source_of(t), p.source_of(a));
        assert!(p.bind(&decl(Provider::Cpu), &named("nope")).is_none());
        assert!(p.bind(&decl(Provider::Cpu), &Field::Strftime("%H".into())).is_none());
    }

    #[test]
    fn many_subscribers_cause_one_sample_stream_that_stops_when_hidden() {
        let (mut p, wakes) = providers();
        let polls = Arc::new(AtomicUsize::new(0));
        let id = counting(&mut p, &polls);
        let inputs: Vec<InputId> = (0..5).map(|_| p.bind(&decl(Provider::Cpu), &named("total")).unwrap()).collect();
        assert!(inputs.iter().all(|i| *i == inputs[0]));

        // Nobody looks: nothing runs and there is no value.
        assert_eq!(p.running(), 0);
        assert!(p.read(inputs[0]).is_none());
        std::thread::sleep(Duration::from_millis(30));
        assert_eq!(polls.load(Ordering::SeqCst), 0);

        p.set_active(&HashSet::from([id]));
        wait_for("samples", || polls.load(Ordering::SeqCst) >= 3);
        assert_eq!(p.running(), 1);
        let Some(Reading { value: Value::Number(n), change: Change::Never }) = p.read(inputs[0]) else { panic!() };
        assert!(n >= 1.0);
        assert!(wakes.load(Ordering::SeqCst) >= 3, "the host is woken for each sample");
        assert_eq!(p.take_updated(), vec![id]);
        assert!(p.take_updated().is_empty());

        // Hidden again: sampling stops.
        p.set_active(&HashSet::new());
        std::thread::sleep(Duration::from_millis(30));
        let stopped_at = polls.load(Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(60));
        assert_eq!(polls.load(Ordering::SeqCst), stopped_at, "no samples while hidden");
        assert_eq!(p.running(), 0);

        // Visible again: resumes.
        p.set_active(&HashSet::from([id]));
        wait_for("sampling to resume", || polls.load(Ordering::SeqCst) > stopped_at + 2);
    }

    #[test]
    fn dropping_the_providers_stops_the_threads() {
        let (mut p, _) = providers();
        let polls = Arc::new(AtomicUsize::new(0));
        let id = counting(&mut p, &polls);
        p.set_active(&HashSet::from([id]));
        wait_for("a sample", || polls.load(Ordering::SeqCst) >= 1);
        drop(p); // joins the thread
        let after = polls.load(Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(30));
        assert_eq!(polls.load(Ordering::SeqCst), after);
    }

    #[test]
    fn clocks_are_computed_when_read_and_need_no_activation() {
        let (mut p, _) = providers();
        let tokyo = SourceDecl { name: "tokyo".into(), zone: Some("Asia/Tokyo".into()), ..decl(Provider::Time) };
        let hour = p.bind(&tokyo, &named("hour")).unwrap();
        let text = p.bind(&tokyo, &Field::Strftime("%H:%M".into())).unwrap();
        let r = p.read(hour).unwrap();
        assert!(matches!(r.value, Value::Number(h) if (0.0..24.0).contains(&h)));
        assert!(matches!(r.change, Change::After(d) if d > Duration::ZERO && d <= Duration::from_secs(3601)));
        assert!(matches!(p.read(text).unwrap().value, Value::Text(t) if t.len() == 5));
        assert_eq!(p.running(), 0);
    }

    #[test]
    fn uptime_splits_into_parts_and_says_when_each_changes() {
        // 3 days, 4 h, 12 min, 9.5 s.
        let ms = ((3 * 86_400 + 4 * 3600 + 12 * 60 + 9) * 1000) + 500;
        let get = |i| uptime_at(ms, i).unwrap();
        let parts: Vec<f64> = (0..5).map(|i| get(i).value.as_number().unwrap()).collect();
        assert_eq!(parts, vec![(3 * 86_400 + 4 * 3600 + 12 * 60 + 9) as f64, 3.0, 4.0, 12.0, 9.0]);
        let change = |i| match get(i).change {
            Change::After(d) => d.as_millis(),
            c => panic!("{c:?}"),
        };
        assert_eq!(change(4), 500 + 2, "seconds change in half a second");
        assert_eq!(change(3), (50 * 1000) + 500 + 2, "minutes in 60 s - 9.5 s");
        assert!(uptime_at(ms, 9).is_none());
    }

    #[test]
    fn real_pollers_deliver_values_end_to_end() {
        let (mut p, wakes) = providers();
        let ram = p.bind(&decl(Provider::Ram), &named("percent")).unwrap();
        let total = p.bind(&decl(Provider::Ram), &named("total_gb")).unwrap();
        let id = p.source_of(ram);
        p.set_active(&HashSet::from([id]));
        wait_for("a memory sample", || p.read(ram).is_some());
        let Value::Number(percent) = p.read(ram).unwrap().value else { panic!() };
        assert!((0.0..=100.0).contains(&percent), "{percent}");
        let Value::Number(gb) = p.read(total).unwrap().value else { panic!() };
        assert!(gb > 1.0);
        assert!(wakes.load(Ordering::SeqCst) >= 1);
    }
}
