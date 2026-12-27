//! The capture preview on Windows: a still frame converted as the player converts it and drawn
//! with the player's Direct2D path, with the caption laid over it at the picture's pixel size by a
//! worker thread.

use std::cell::RefCell;
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};

use marin_capture::Screen as Caption;
use marin_core::VideoFrame;
use nsh_platform_windows::windows::Win32::Graphics::Direct2D::ID2D1DeviceContext;
use nsh_platform_windows::{ComponentContext, NativeComponent};

use crate::video::{Layers, Picture, caption_picture, draw, picture_of};
use crate::windows::AppView;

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

/// What the components draw, and the picture's size in pixels where it was last drawn.
#[derive(Default)]
struct Shared {
    picture: Option<Arc<Picture>>,
    caption: Option<Arc<Picture>>,
    size: Option<(u32, u32)>,
    views: Vec<(usize, ComponentContext)>,
    next_view: usize,
}

impl Shared {
    fn redraw(&self) {
        for (_, view) in &self.views {
            view.redraw();
        }
    }
}

pub struct Preview {
    shared: Arc<Mutex<Shared>>,
    state: Arc<Mutex<State>>,
    jobs: Sender<Job>,
}

impl Preview {
    /// Registers the component in `view`.
    pub fn attach(view: &AppView) -> Arc<Preview> {
        let shared = Arc::new(Mutex::new(Shared::default()));
        let component = shared.clone();
        view.register_component(
            NAME,
            std::rc::Rc::new(move |context: ComponentContext| {
                Box::new(PreviewComponent::new(component.clone(), context))
            }),
        );
        let state = Arc::new(Mutex::new(State::default()));
        let (jobs, rx) = mpsc::channel::<Job>();
        let (worker_shared, worker_state) = (shared.clone(), state.clone());
        std::thread::Builder::new()
            .name("marin-capture-caption".into())
            .spawn(move || {
                while let Ok(mut job) = rx.recv() {
                    while let Ok(newer) = rx.try_recv() {
                        job = newer;
                    }
                    let (w, h) = job.size;
                    let pixels = marin_capture::render_caption(&job.caption, w, h, job.font.as_deref());
                    if pixels.is_some() {
                        println!("capture: caption drawn {w}x{h} \"{}\"", job.caption.text().replace('\n', " / "));
                    }
                    let state = worker_state.lock().unwrap();
                    if state.generation != job.generation {
                        continue;
                    }
                    let mut shared = worker_shared.lock().unwrap();
                    shared.caption = pixels.map(|p| Arc::new(caption_picture(p, w, h)));
                    shared.redraw();
                }
            })
            .expect("spawn capture caption thread");
        Arc::new(Preview { shared, state, jobs })
    }

    /// Shows `frame`, with `overlay` over it.
    pub fn show(&self, frame: &VideoFrame, overlay: Option<Overlay>) {
        let picture = Arc::new(picture_of(frame.clone()));
        let mut state = self.state.lock().unwrap();
        state.generation += 1;
        state.overlay = overlay;
        state.drawn = None;
        {
            let mut shared = self.shared.lock().unwrap();
            shared.picture = Some(picture);
            shared.caption = None;
            shared.redraw();
        }
        drop(state);
        self.refresh();
    }

    /// Draws the caption again when the picture's size changed since it was drawn.
    pub fn refresh(&self) {
        let Some(size) = self.shared.lock().unwrap().size.filter(|s| s.0 > 0 && s.1 > 0) else { return };
        let mut state = self.state.lock().unwrap();
        if state.drawn == Some(size) {
            return;
        }
        let Some((caption, font)) = state.overlay.clone() else { return };
        state.drawn = Some(size);
        let _ = self.jobs.send(Job { generation: state.generation, caption, size, font });
    }
}

struct PreviewComponent {
    shared: Arc<Mutex<Shared>>,
    id: usize,
    cache: RefCell<Layers>,
}

impl PreviewComponent {
    fn new(shared: Arc<Mutex<Shared>>, context: ComponentContext) -> Self {
        let id = {
            let mut shared = shared.lock().unwrap();
            let id = shared.next_view;
            shared.next_view += 1;
            shared.views.push((id, context));
            id
        };
        Self { shared, id, cache: RefCell::new(Layers::default()) }
    }
}

impl Drop for PreviewComponent {
    fn drop(&mut self) {
        self.shared.lock().unwrap().views.retain(|(id, _)| *id != self.id);
    }
}

impl NativeComponent for PreviewComponent {
    fn draw(&self, dc: &ID2D1DeviceContext, size: (f32, f32)) {
        let (picture, caption) = {
            let shared = self.shared.lock().unwrap();
            let Some(picture) = shared.picture.clone() else { return };
            (picture, shared.caption.clone())
        };
        let mut cache = self.cache.borrow_mut();
        match draw(&mut cache, dc, size, &picture, caption.as_ref()) {
            Ok(pixels) => self.shared.lock().unwrap().size = Some(pixels),
            Err(e) => {
                eprintln!("marin-capture-preview: draw failed: {e}");
                *cache = Layers::default();
            }
        }
    }

    fn set_prop(&mut self, _: &str, _: Option<&nsh_core::JsonValue>) {}
}
