//! The capture preview on macOS: a still frame in the player's Metal component (same shader, so the
//! same colours), with the caption laid over it at the picture's pixel size by a worker thread.

use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};

use marin_capture::Screen as Caption;
use marin_core::VideoFrame;
use nsh_platform_macos::AppView;
use nsh_platform_macos::objc2::MainThreadMarker;

use crate::video::{self, Screen, VideoComponent};

/// The component name the capture window puts the preview under.
pub const NAME: &str = "marin-capture-preview";

/// A caption and the font it is drawn in.
pub type Overlay = (Arc<Caption>, Option<String>);

struct Job {
    generation: u64,
    caption: Arc<Caption>,
    size: (u32, u32),
    font: Option<String>,
}

#[derive(Default)]
struct State {
    generation: u64,
    overlay: Option<Overlay>,
    /// The size the caption was last drawn at.
    drawn: Option<(u32, u32)>,
}

pub struct Preview {
    screen: Arc<Screen>,
    state: Arc<Mutex<State>>,
    jobs: Sender<Job>,
}

impl Preview {
    /// Registers the component in `view`.
    pub fn attach(view: &AppView) -> Arc<Preview> {
        let mtm = MainThreadMarker::new().expect("main thread");
        let screen = video::screen().expect("Metal");
        let component = screen.clone();
        view.register_component(NAME, std::rc::Rc::new(move |_| Box::new(VideoComponent::new(mtm, component.clone()))));
        let state = Arc::new(Mutex::new(State::default()));
        let (jobs, rx) = mpsc::channel::<Job>();
        let (worker_screen, worker_state) = (screen.clone(), state.clone());
        std::thread::Builder::new()
            .name("marin-capture-caption".into())
            .spawn(move || {
                while let Ok(mut job) = rx.recv() {
                    while let Ok(newer) = rx.try_recv() {
                        job = newer;
                    }
                    let pixels = marin_capture::render_caption(&job.caption, job.size.0, job.size.1, job.font.as_deref());
                    if pixels.is_some() {
                        println!("capture: caption drawn {}x{} \"{}\"", job.size.0, job.size.1, job.caption.text().replace('\n', " / "));
                    }
                    let state = worker_state.lock().unwrap();
                    if state.generation != job.generation {
                        continue;
                    }
                    worker_screen.update(|r| r.set_overlay(pixels.as_deref().map(|p| (job.size.0, job.size.1, p))));
                }
            })
            .expect("spawn capture caption thread");
        Arc::new(Preview { screen, state, jobs })
    }

    /// Shows `frame`, with `overlay` over it.
    pub fn show(&self, frame: &VideoFrame, overlay: Option<Overlay>) {
        let mut state = self.state.lock().unwrap();
        state.generation += 1;
        state.overlay = overlay;
        state.drawn = None;
        self.screen.update(|r| {
            r.upload(frame);
            r.set_overlay(None);
        });
        drop(state);
        self.refresh();
    }

    /// Draws the caption again when the picture's size changed since it was drawn.
    pub fn refresh(&self) {
        let Some(size) = self.screen.picture_size().filter(|s| s.0 > 0 && s.1 > 0) else { return };
        let mut state = self.state.lock().unwrap();
        if state.drawn == Some(size) {
            return;
        }
        let Some((caption, font)) = state.overlay.clone() else { return };
        state.drawn = Some(size);
        let _ = self.jobs.send(Job { generation: state.generation, caption, size, font });
    }
}
