//! Draws the scene being edited, on a thread of its own.
//!
//! The editor asks for a picture each time the scene, the time or the size
//! of the canvas changes. Requests that arrive while one is being drawn are
//! merged: only the newest is drawn, so dragging never builds a queue.
//! Drawing uses the software rasterizer, like the thumbnails, so editing
//! never competes with the wallpapers for the graphics driver.

use crate::thumbs::Previewer;
use crossbeam_channel::{Receiver, Sender};
use eframe::egui;
use glam::Vec2;
use std::collections::HashMap;
use std::path::PathBuf;
use walrus_core::SizeU;
use walrus_scene::document::NodeId;
use walrus_scene::{CompiledScene, SceneDocument};

struct Request {
    serial: u64,
    doc: SceneDocument,
    folder: PathBuf,
    size: SizeU,
    time: f64,
}

struct Reply {
    serial: u64,
    picture: Result<([usize; 2], Vec<u8>), String>,
    text_sizes: HashMap<NodeId, Vec2>,
}

pub struct PreviewWorker {
    jobs: Sender<Request>,
    replies: Receiver<Reply>,
    texture: Option<egui::TextureHandle>,
    serial: u64,
    shown: u64,
    /// What the last request was for, to ask again only when it changes.
    last_key: Option<(u64, u64, SizeU)>,
    pub error: Option<String>,
    /// The boxes of text nodes, as the fonts lay them out.
    pub text_sizes: HashMap<NodeId, Vec2>,
}

impl std::fmt::Debug for PreviewWorker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PreviewWorker").field("serial", &self.serial).finish_non_exhaustive()
    }
}

impl PreviewWorker {
    pub fn new(repaint: impl Fn() + Send + 'static) -> PreviewWorker {
        let (jobs, job_rx) = crossbeam_channel::unbounded::<Request>();
        let (reply_tx, replies) = crossbeam_channel::unbounded();
        std::thread::Builder::new()
            .name("walrus-editor-preview".into())
            .spawn(move || {
                let mut previewer: Option<Result<Previewer, String>> = None;
                while let Ok(mut job) = job_rx.recv() {
                    // Only the newest request matters.
                    while let Ok(newer) = job_rx.try_recv() {
                        job = newer;
                    }
                    let previewer =
                        previewer.get_or_insert_with(|| Previewer::with_cache().map_err(|e| format!("no software renderer: {e}")));
                    let (picture, text_sizes) = match previewer {
                        Ok(p) => {
                            let picture = CompiledScene::compile(&job.doc, &job.folder)
                                .map_err(|e| e.to_string())
                                .and_then(|scene| p.render_at(&scene, job.size, job.time))
                                .map(|pixels| ([job.size.width as usize, job.size.height as usize], pixels));
                            (picture, p.text_sizes(&job.doc))
                        }
                        Err(e) => (Err(e.clone()), HashMap::new()),
                    };
                    let _ = reply_tx.send(Reply { serial: job.serial, picture, text_sizes });
                    repaint();
                }
            })
            .expect("start the editor preview thread");
        PreviewWorker { jobs, replies, texture: None, serial: 0, shown: 0, last_key: None, error: None, text_sizes: HashMap::new() }
    }

    /// A worker that never draws anything, for tests of what the editor does with the pointer.
    #[cfg(test)]
    pub fn idle() -> PreviewWorker {
        let (jobs, _) = crossbeam_channel::unbounded::<Request>();
        let (_, replies) = crossbeam_channel::unbounded();
        PreviewWorker { jobs, replies, texture: None, serial: 0, shown: 0, last_key: None, error: None, text_sizes: HashMap::new() }
    }

    /// Takes in finished pictures. Returns whether the picture or the text
    /// sizes changed (so the caller can redraw its gizmos).
    pub fn poll(&mut self, ctx: &egui::Context) -> bool {
        let mut changed = false;
        while let Ok(r) = self.replies.try_recv() {
            if r.serial < self.shown {
                continue;
            }
            self.shown = r.serial;
            self.text_sizes = r.text_sizes;
            match r.picture {
                Ok((size, pixels)) => {
                    let image = egui::ColorImage::from_rgba_unmultiplied(size, &pixels);
                    match &mut self.texture {
                        Some(t) => t.set(image, egui::TextureOptions::LINEAR),
                        None => self.texture = Some(ctx.load_texture("editor-preview", image, egui::TextureOptions::LINEAR)),
                    }
                    self.error = None;
                }
                Err(e) => self.error = Some(e),
            }
            changed = true;
        }
        changed
    }

    /// Asks for a new picture unless the same one was asked for already.
    pub fn request(&mut self, revision: u64, doc: &SceneDocument, folder: &std::path::Path, size: SizeU, time: f64) {
        let key = (revision, time.to_bits(), size);
        if self.last_key == Some(key) {
            return;
        }
        self.last_key = Some(key);
        self.serial += 1;
        let _ = self.jobs.send(Request { serial: self.serial, doc: doc.clone(), folder: folder.to_owned(), size, time });
    }

    /// Asks again even though nothing changed (a file on disk changed).
    pub fn invalidate(&mut self) {
        self.last_key = None;
    }

    pub fn texture(&self) -> Option<&egui::TextureHandle> {
        self.texture.as_ref()
    }
}
