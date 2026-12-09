//! The text engine, kept only while a shown scene has text.
//!
//! Finding the system's fonts reads the header of every installed font file
//! (about 200 ms for 560 faces), and ranking the faces for each family and
//! weight a scene uses takes another 7 ms or so per style, so both happen on
//! a thread of its own the first time a scene with text is shown. The engine
//! is dropped again when no shown scene needs it. Scenes with text wait to be drawn until the
//! engine is ready, like they wait for their images, so text never pops in
//! after the rest.

use std::cell::RefCell;
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use walrus_platform::wait::Wake;
use walrus_render::TextEngine;
use walrus_scene::CompiledScene;
use walrus_scene::compiled::{AssetKind, Kind};

#[derive(Debug, Default)]
enum State {
    #[default]
    Off,
    /// Finding fonts; the thread wakes the engine loop when done.
    Loading { handle: JoinHandle<TextEngine>, done: Arc<AtomicBool> },
    /// Boxed: the engine is large and the other states are small.
    Ready(Box<RefCell<TextEngine>>),
}

/// Marks the font thread done and wakes the loop, also when the thread
/// panics. The mark comes first: a wake-up that finds the thread "not
/// finished" yet would be lost, and the scene would wait for ever.
struct Finished {
    done: Arc<AtomicBool>,
    wake: Wake,
}

impl Drop for Finished {
    fn drop(&mut self) {
        self.done.store(true, Ordering::SeqCst);
        self.wake.wake();
    }
}

/// A family, weight and italic flag a scene's text uses.
pub type FontStyle = (String, u16, bool);

/// What the shown scenes need from the text engine.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TextNeeds {
    /// Font files the scenes bring.
    pub fonts: HashSet<PathBuf>,
    pub styles: HashSet<FontStyle>,
}

impl TextNeeds {
    /// Adds what `scene` needs.
    pub fn add(&mut self, scene: &CompiledScene) {
        self.fonts.extend(scene.assets.iter().filter(|a| a.kind == AssetKind::Font).map(|a| PathBuf::from(&a.path)));
        self.styles.extend(scene.nodes.iter().filter_map(|n| match &n.kind {
            Kind::Text(t) => Some((t.family.clone(), t.weight, t.italic)),
            _ => None,
        }));
    }

    /// Loads the fonts into `engine` and ranks faces for the styles.
    fn prepare(&self, engine: &mut TextEngine) {
        for path in &self.fonts {
            match engine.load_font_file(path) {
                Ok(families) if families.is_empty() => tracing::warn!("text: {} holds no usable font", path.display()),
                Ok(families) => tracing::debug!("text: {} has {}", path.display(), families.join(", ")),
                Err(e) => tracing::warn!("text: could not load {}: {e}", path.display()),
            }
        }
        for (family, weight, italic) in &self.styles {
            engine.prepare_style(family, *weight, *italic);
        }
    }
}

/// The text engine, if one is needed.
#[derive(Debug, Default)]
pub struct TextSystem {
    state: State,
    needs: TextNeeds,
}

impl TextSystem {
    /// Starts the engine when `needed` and it is not running, or drops it
    /// when not `needed` (`needs` is what the shown scenes use).
    pub fn plan(&mut self, needed: bool, needs: TextNeeds, wake: Wake) {
        if !needed {
            if !matches!(self.state, State::Off) {
                tracing::debug!("text: no scene shows text; dropping the text engine");
            }
            // A thread still loading finishes on its own; its engine is dropped.
            self.state = State::Off;
            self.needs = TextNeeds::default();
            return;
        }
        match &mut self.state {
            State::Off => {
                let on_thread = needs.clone();
                let done = Arc::new(AtomicBool::new(false));
                let finished = Finished { done: done.clone(), wake: wake.clone() };
                match std::thread::Builder::new().name("walrus-fonts".into()).spawn(move || {
                    let _finished = finished;
                    let mut engine = TextEngine::with_system_fonts();
                    on_thread.prepare(&mut engine);
                    engine
                }) {
                    Ok(handle) => self.state = State::Loading { handle, done },
                    Err(e) => {
                        // Without a thread, find the fonts here: slower to start, but text still works.
                        tracing::warn!("text: could not start the font thread ({e}); loading fonts now");
                        let mut engine = TextEngine::with_system_fonts();
                        needs.prepare(&mut engine);
                        self.state = State::Ready(Box::new(RefCell::new(engine)));
                    }
                }
            }
            // What changed meanwhile is added when the thread is done.
            State::Loading { .. } => {}
            // Loaded fonts and ranked styles are kept, so this only adds new ones.
            State::Ready(engine) => needs.prepare(engine.get_mut()),
        }
        self.needs = needs;
    }

    /// Takes the engine once its thread is done. Returns `true` when it
    /// just became ready (scenes waiting for it can now be drawn).
    pub fn poll(&mut self) -> bool {
        if !matches!(&self.state, State::Loading { done, .. } if done.load(Ordering::SeqCst)) {
            return false;
        }
        // The thread has marked itself done and is about to return.
        let State::Loading { handle, .. } = std::mem::take(&mut self.state) else { unreachable!() };
        match handle.join() {
            Ok(mut engine) => {
                // Cheap for what the thread already did; adds later changes.
                self.needs.prepare(&mut engine);
                self.state = State::Ready(Box::new(RefCell::new(engine)));
                true
            }
            Err(_) => {
                // The panic was logged by the panic hook. Text stays off
                // (scenes draw without it) rather than retrying in a loop.
                tracing::error!("text: the font thread failed; text is not drawn");
                false
            }
        }
    }

    /// The engine, when ready.
    pub fn engine(&self) -> Option<&RefCell<TextEngine>> {
        match &self.state {
            State::Ready(engine) => Some(engine),
            _ => None,
        }
    }

    /// Whether scenes with text should wait: the engine is being started.
    pub fn is_loading(&self) -> bool {
        matches!(self.state, State::Loading { .. })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};
    use walrus_platform::wait::Waiter;

    #[test]
    fn starts_on_demand_and_stops_when_unused() {
        let waiter = Waiter::new().unwrap();
        let mut text = TextSystem::default();
        text.plan(false, TextNeeds::default(), waiter.waker());
        assert!(text.engine().is_none() && !text.is_loading());

        let arial = PathBuf::from(std::env::var("WINDIR").unwrap()).join("Fonts").join("arial.ttf");
        let needs = TextNeeds { fonts: [arial].into(), styles: [("Arial".to_owned(), 700, false)].into() };
        text.plan(true, needs, waiter.waker());
        assert!(text.is_loading());
        let deadline = Instant::now() + Duration::from_secs(30);
        while !text.poll() {
            assert!(Instant::now() < deadline, "fonts did not load");
            waiter.wait_until(Some(Instant::now() + Duration::from_millis(50)));
        }
        let engine = text.engine().expect("ready");
        assert!(engine.borrow().has_family("Arial"));
        assert!(!text.poll(), "ready only once");

        text.plan(false, TextNeeds::default(), waiter.waker());
        assert!(text.engine().is_none());
    }
}
