//! The sampled providers: CPU load, memory, network throughput, weather.
//!
//! Each one is a [`Poll`]: asked for a sample, it returns the provider's
//! values (in the order of its field table) and how long to wait before the
//! next sample. A poller runs on a thread of its own, only while a visible
//! widget reads it (see [`crate::runtime`]), so a stalled weather request
//! never delays the CPU reading and nothing runs for a hidden widget.

use crate::weather::{self, Place};
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use walrus_scene::bind::{Provider, SourceDecl, Units, Value};

/// One sample of a provider.
#[derive(Debug)]
pub struct Sample {
    /// The provider's values in field-table order, if there are any yet.
    pub values: Option<Vec<Value>>,
    /// Time until the next sample.
    pub next: Duration,
}

/// Something that can be sampled repeatedly.
pub trait Poll: Send {
    /// Takes a sample.
    fn poll(&mut self) -> Sample;
    /// Forgets what a rate needs from the previous sample; called when the
    /// source was not being read for a while.
    fn reset(&mut self) {}
}

/// Fetches a URL (swapped for a fake in tests).
pub trait Fetch: Send + Sync {
    fn get(&self, url: &str) -> Result<Vec<u8>, String>;
}

/// WinHTTP.
#[cfg(windows)]
#[derive(Debug)]
pub struct WinHttp;

#[cfg(windows)]
impl Fetch for WinHttp {
    fn get(&self, url: &str) -> Result<Vec<u8>, String> {
        walrus_platform::http::get(url, Duration::from_secs(15), 1 << 20).map_err(|e| e.to_string())
    }
}

/// The poller for `decl`'s provider, or `None` for providers that are
/// computed when read (time, uptime).
pub fn for_source(decl: &SourceDecl, fetch: Option<std::sync::Arc<dyn Fetch>>, cache: Option<PathBuf>) -> Option<(Box<dyn Poll>, Duration)> {
    let every = |default: f32, min: f32| Duration::from_secs_f32(decl.interval.unwrap_or(default).max(min));
    match decl.provider {
        Provider::Cpu => Some((Box::new(Cpu::default()), every(1.0, 0.25))),
        Provider::Ram => Some((Box::new(Ram), every(2.0, 0.25))),
        Provider::Net => Some((Box::new(Net::default()), every(1.0, 0.25))),
        Provider::Weather => {
            let interval = every(600.0, 300.0);
            let w = Weather::new(decl, fetch?, cache, interval);
            Some((Box::new(w), interval))
        }
        Provider::Time | Provider::Uptime => None,
    }
}

/// A short wait for a rate whose first sample has nothing to compare with.
const FIRST_RATE_WAIT: Duration = Duration::from_millis(400);

#[derive(Default)]
struct Cpu {
    previous: Option<sys::CpuTimes>,
}

impl Poll for Cpu {
    fn poll(&mut self) -> Sample {
        let interval = Duration::from_secs(1);
        let now = sys::cpu_times();
        let load = match (now, self.previous) {
            (Some(n), Some(p)) => n.load_since(p),
            _ => None,
        };
        self.previous = now;
        match load {
            Some(l) => Sample { values: Some(vec![Value::Number(l), Value::Number(sys::logical_cores() as f64)]), next: interval },
            None => Sample { values: None, next: FIRST_RATE_WAIT },
        }
    }

    fn reset(&mut self) {
        self.previous = None;
    }
}

struct Ram;

impl Poll for Ram {
    fn poll(&mut self) -> Sample {
        let values = sys::memory().map(|m| {
            let used = m.total.saturating_sub(m.available);
            let gb = |b: u64| b as f64 / (1024.0 * 1024.0 * 1024.0);
            vec![
                Value::Number(if m.total > 0 { 100.0 * used as f64 / m.total as f64 } else { 0.0 }),
                Value::Number(used as f64),
                Value::Number(m.available as f64),
                Value::Number(m.total as f64),
                Value::Number(gb(used)),
                Value::Number(gb(m.total)),
            ]
        });
        Sample { values, next: Duration::from_secs(2) }
    }
}

#[derive(Default)]
struct Net {
    previous: Option<(Instant, u64, u64)>,
}

impl Poll for Net {
    fn poll(&mut self) -> Sample {
        let now = sys::network_bytes().map(|(rx, tx)| (Instant::now(), rx, tx));
        let rates = match (now, self.previous) {
            (Some((t, rx, tx)), Some((t0, rx0, tx0))) => {
                let secs = t.duration_since(t0).as_secs_f64();
                (secs > 0.0).then(|| (rx.saturating_sub(rx0) as f64 / secs, tx.saturating_sub(tx0) as f64 / secs))
            }
            _ => None,
        };
        self.previous = now;
        match rates {
            Some((down, up)) => {
                let mbit = |bytes_per_s: f64| bytes_per_s * 8.0 / 1e6;
                Sample {
                    values: Some(vec![Value::Number(down), Value::Number(up), Value::Number(mbit(down)), Value::Number(mbit(up))]),
                    next: Duration::from_secs(1),
                }
            }
            None => Sample { values: None, next: FIRST_RATE_WAIT },
        }
    }

    fn reset(&mut self) {
        self.previous = None;
    }
}

/// How long a cached forecast may be shown while the network is not
/// answering.
const CACHE_MAX_AGE: u64 = 6 * 3600;

struct Weather {
    fetch: std::sync::Arc<dyn Fetch>,
    city: Option<String>,
    place: Option<Place>,
    units: Units,
    interval: Duration,
    cache: Option<PathBuf>,
    /// Consecutive failures, for the retry delay.
    failures: u32,
    started: bool,
}

/// What is kept on disk between runs.
#[derive(serde::Serialize, serde::Deserialize)]
struct Cached {
    fetched: u64,
    place: Place,
    /// The raw forecast response.
    forecast: String,
}

fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

impl Weather {
    fn new(decl: &SourceDecl, fetch: std::sync::Arc<dyn Fetch>, cache_dir: Option<PathBuf>, interval: Duration) -> Weather {
        let place = match (decl.latitude, decl.longitude) {
            (Some(latitude), Some(longitude)) => {
                Some(Place { name: decl.city.clone().unwrap_or_else(|| format!("{latitude:.2}, {longitude:.2}")), latitude, longitude })
            }
            _ => None,
        };
        let units = decl.units.unwrap_or_default();
        // The cache file is named after what makes the answer different.
        let cache = cache_dir.map(|dir| dir.join(format!("weather-{:016x}.json", fnv(decl.key().as_bytes()))));
        Weather { fetch, city: decl.city.clone(), place, units, interval, cache, failures: 0, started: false }
    }

    fn read_cache(&self) -> Option<Cached> {
        let c: Cached = serde_json::from_slice(&std::fs::read(self.cache.as_ref()?).ok()?).ok()?;
        (unix_now().saturating_sub(c.fetched) < CACHE_MAX_AGE).then_some(c)
    }

    fn write_cache(&self, place: &Place, forecast: &[u8]) {
        let Some(path) = &self.cache else { return };
        let Ok(forecast) = String::from_utf8(forecast.to_vec()) else { return };
        let cached = Cached { fetched: unix_now(), place: place.clone(), forecast };
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let tmp = path.with_extension("tmp");
        if let Ok(json) = serde_json::to_vec(&cached)
            && std::fs::write(&tmp, json).is_ok()
        {
            let _ = std::fs::rename(&tmp, path);
        }
    }

    fn retry_delay(&self) -> Duration {
        // 1, 2, 4, ... minutes, never longer than a normal refresh.
        Duration::from_secs(60 << self.failures.min(8)).min(self.interval)
    }

    fn fail(&mut self, what: &str, why: &str) -> Sample {
        self.failures += 1;
        let delay = self.retry_delay();
        tracing::warn!("weather: {what}: {why}; trying again in {} s", delay.as_secs());
        Sample { values: None, next: delay }
    }
}

impl Poll for Weather {
    fn poll(&mut self) -> Sample {
        // First sample after start: show what the last run knew, if recent,
        // and fetch again once it is due.
        if !self.started {
            self.started = true;
            if let Some(c) = self.read_cache()
                && let Ok(values) = weather::parse_forecast(c.forecast.as_bytes(), &c.place.name, self.units)
            {
                let age = Duration::from_secs(unix_now().saturating_sub(c.fetched));
                self.place.get_or_insert(c.place);
                return Sample { values: Some(values), next: self.interval.saturating_sub(age).max(Duration::from_secs(1)) };
            }
        }
        if self.place.is_none() {
            let Some(city) = self.city.clone() else { return self.fail("no place", "the source has no city or coordinates") };
            match self.fetch.get(&weather::geocode_url(&city)).and_then(|body| weather::parse_geocode(&body)) {
                Ok(p) => self.place = Some(p),
                Err(e) => return self.fail("looking up the place", &e),
            }
        }
        let place = self.place.clone().expect("place was just set");
        match self.fetch.get(&weather::forecast_url(&place, self.units)) {
            Ok(body) => match weather::parse_forecast(&body, &place.name, self.units) {
                Ok(values) => {
                    self.failures = 0;
                    self.write_cache(&place, &body);
                    Sample { values: Some(values), next: self.interval }
                }
                Err(e) => self.fail("reading the forecast", &e),
            },
            Err(e) => self.fail("fetching the forecast", &e),
        }
    }

    fn reset(&mut self) {
        // Show the cached forecast again on re-activation instead of
        // waiting for the network.
        self.started = false;
    }
}

fn fnv(bytes: &[u8]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for b in bytes {
        h ^= *b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// The Windows readings, or stand-ins where there is no Windows (so the
/// crate still builds and its tests still run elsewhere).
#[cfg(windows)]
mod sys {
    pub use walrus_platform::sysinfo::{CpuTimes, cpu_times, memory, network_bytes};

    pub fn logical_cores() -> usize {
        std::thread::available_parallelism().map_or(1, |n| n.get())
    }
}

#[cfg(not(windows))]
mod sys {
    #[derive(Clone, Copy)]
    pub struct CpuTimes;
    impl CpuTimes {
        pub fn load_since(self, _: CpuTimes) -> Option<f64> {
            None
        }
    }
    pub struct Memory {
        pub total: u64,
        pub available: u64,
    }
    pub fn cpu_times() -> Option<CpuTimes> {
        None
    }
    pub fn memory() -> Option<Memory> {
        None
    }
    pub fn network_bytes() -> Option<(u64, u64)> {
        None
    }
    pub fn logical_cores() -> usize {
        1
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    const FORECAST: &str = r#"{"current":{"temperature_2m":10.4,"relative_humidity_2m":94,"apparent_temperature":7.7,"is_day":1,"weather_code":3,"wind_speed_10m":17.3},
        "daily":{"temperature_2m_max":[10.8],"temperature_2m_min":[2.4]}}"#;
    const GEOCODE: &str = r#"{"results":[{"name":"Ghent","latitude":51.05,"longitude":3.71667}]}"#;

    /// Answers from a script and records the URLs it was asked for.
    struct Fake {
        calls: Mutex<Vec<String>>,
        fail: Mutex<bool>,
    }

    impl Fake {
        fn new() -> Arc<Fake> {
            Arc::new(Fake { calls: Mutex::new(Vec::new()), fail: Mutex::new(false) })
        }
        fn calls(&self) -> Vec<String> {
            self.calls.lock().unwrap().clone()
        }
    }

    impl Fetch for Fake {
        fn get(&self, url: &str) -> Result<Vec<u8>, String> {
            self.calls.lock().unwrap().push(url.to_owned());
            if *self.fail.lock().unwrap() {
                return Err("offline".into());
            }
            Ok(if url.contains("geocoding") { GEOCODE } else { FORECAST }.as_bytes().to_vec())
        }
    }

    fn decl(city: Option<&str>, coords: Option<(f64, f64)>) -> SourceDecl {
        SourceDecl {
            name: "home".into(),
            provider: Provider::Weather,
            city: city.map(String::from),
            latitude: coords.map(|c| c.0),
            longitude: coords.map(|c| c.1),
            ..Default::default()
        }
    }

    fn weather(fake: &Arc<Fake>, d: &SourceDecl, cache: Option<PathBuf>) -> Weather {
        Weather::new(d, fake.clone(), cache, Duration::from_secs(600))
    }

    #[test]
    fn a_city_is_looked_up_once_then_the_forecast_is_fetched() {
        let fake = Fake::new();
        let mut w = weather(&fake, &decl(Some("Ghent"), None), None);
        let s = w.poll();
        assert_eq!(s.next, Duration::from_secs(600));
        assert!(s.values.is_some());
        let calls = fake.calls();
        assert_eq!(calls.len(), 2);
        assert!(calls[0].contains("geocoding-api") && calls[1].contains("latitude=51.0500&longitude=3.7167"), "{calls:?}");
        // The next sample reuses the place.
        w.poll();
        assert_eq!(fake.calls().len(), 3);
    }

    #[test]
    fn coordinates_skip_the_lookup() {
        let fake = Fake::new();
        let mut w = weather(&fake, &decl(None, Some((51.0, 3.7))), None);
        assert!(w.poll().values.is_some());
        assert_eq!(fake.calls().len(), 1);
    }

    #[test]
    fn failures_retry_with_growing_delays_up_to_the_interval() {
        let fake = Fake::new();
        *fake.fail.lock().unwrap() = true;
        let mut w = weather(&fake, &decl(None, Some((51.0, 3.7))), None);
        let delays: Vec<u64> = (0..6).map(|_| w.poll()).map(|s| s.next.as_secs()).collect();
        assert_eq!(delays, vec![120, 240, 480, 600, 600, 600], "a failure is retried sooner than a refresh, backing off");
        *fake.fail.lock().unwrap() = false;
        let ok = w.poll();
        assert!(ok.values.is_some() && ok.next == Duration::from_secs(600));
        *fake.fail.lock().unwrap() = true;
        assert_eq!(w.poll().next.as_secs(), 120, "the back-off starts over after a success");
    }

    #[test]
    fn unknown_places_and_empty_sources_are_failures() {
        let fake = Fake::new();
        let mut none = weather(&fake, &decl(None, None), None);
        assert!(none.poll().values.is_none());
        assert!(fake.calls().is_empty());
    }

    #[test]
    fn the_last_forecast_is_shown_at_start_without_the_network() {
        let dir = std::env::temp_dir().join(format!("walrus-weather-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let d = decl(Some("Ghent"), None);
        let online = Fake::new();
        weather(&online, &d, Some(dir.clone())).poll();
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "one cache file");

        // A new run, offline: the cached forecast is shown straight away and
        // nothing is fetched until it is due.
        let offline = Fake::new();
        *offline.fail.lock().unwrap() = true;
        let mut w = weather(&offline, &d, Some(dir.clone()));
        let s = w.poll();
        assert!(s.values.is_some());
        assert!(offline.calls().is_empty());
        assert!(s.next > Duration::from_secs(590) && s.next <= Duration::from_secs(600), "{:?}", s.next);
        // Another place does not share the cache.
        let other = Fake::new();
        *other.fail.lock().unwrap() = true;
        assert!(weather(&other, &decl(Some("Bruges"), None), Some(dir.clone())).poll().values.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sources_get_the_right_pollers_and_intervals() {
        let mk = |p: Provider, interval: Option<f32>| SourceDecl { name: "x".into(), provider: p, interval, city: Some("Ghent".into()), ..Default::default() };
        let fake: Arc<dyn Fetch> = Fake::new();
        let every = |p: Provider, i: Option<f32>| for_source(&mk(p, i), Some(fake.clone()), None).map(|(_, d)| d.as_secs_f32());
        assert_eq!(every(Provider::Cpu, None), Some(1.0));
        assert_eq!(every(Provider::Cpu, Some(0.01)), Some(0.25), "no faster than four times a second");
        assert_eq!(every(Provider::Ram, None), Some(2.0));
        assert_eq!(every(Provider::Weather, None), Some(600.0));
        assert_eq!(every(Provider::Weather, Some(5.0)), Some(300.0), "weather is not polled more than every five minutes");
        assert_eq!(every(Provider::Time, None), None);
        assert_eq!(every(Provider::Uptime, None), None);
    }

    #[cfg(windows)]
    #[test]
    fn the_windows_pollers_publish_every_field_of_their_table() {
        for (provider, wait) in [(Provider::Cpu, true), (Provider::Ram, false), (Provider::Net, true)] {
            let d = SourceDecl { name: "x".into(), provider, ..Default::default() };
            let (mut poll, _) = for_source(&d, None, None).unwrap();
            let mut s = poll.poll();
            if wait {
                // Rates need two readings.
                assert!(s.values.is_none());
                std::thread::sleep(Duration::from_millis(300));
                s = poll.poll();
            }
            let values = s.values.unwrap_or_else(|| panic!("{provider:?} has values"));
            assert_eq!(values.len(), provider.fields().len(), "{provider:?}");
            for (v, f) in values.iter().zip(provider.fields()) {
                assert_eq!(matches!(v, Value::Text(_)), f.text, "{provider:?}.{}", f.name);
            }
        }
    }
}
