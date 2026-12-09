//! The capture preview on Windows: a still frame converted as the player converts it and drawn
//! with the player's Direct2D path, with the caption blended in by a worker thread.

use std::cell::RefCell;
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};

use marin_capture::Screen as Caption;
use marin_core::VideoFrame;
use nsh_platform_windows::windows::Win32::Graphics::Direct2D::ID2D1DeviceContext;
use nsh_platform_windows::{ComponentContext, NativeComponent};

use crate::video::{Bitmap, Picture, draw, picture_of};
use crate::windows::AppView;

/// The component name the capture window puts the preview under.
pub const NAME: &str = "marin-capture-preview";

/// A caption and the font it is drawn in.
pub type Overlay = (Arc<Caption>, Option<String>);

struct Job {
    generation: u64,
    picture: Arc<Picture>,
    overlay: Overlay,
}

#[derive(Default)]
struct Shared {
    generation: u64,
    picture: Option<Arc<Picture>>,
    views: Vec<ComponentContext>,
}

impl Shared {
    fn set(&mut self, picture: Arc<Picture>) {
        self.picture = Some(picture);
        for view in &self.views {
            view.redraw();
        }
    }
}

pub struct Preview {
    shared: Arc<Mutex<Shared>>,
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
                component.lock().unwrap().views.push(context);
                Box::new(PreviewComponent { shared: component.clone(), cache: RefCell::new(None) })
            }),
        );
        let (jobs, rx) = mpsc::channel::<Job>();
        let worker = shared.clone();
        std::thread::Builder::new()
            .name("marin-capture-caption".into())
            .spawn(move || {
                while let Ok(mut job) = rx.recv() {
                    while let Ok(newer) = rx.try_recv() {
                        job = newer;
                    }
                    let Some(captioned) = with_caption(&job.picture, &job.overlay) else { continue };
                    let mut shared = worker.lock().unwrap();
                    if shared.generation == job.generation {
                        shared.set(Arc::new(captioned));
                    }
                }
            })
            .expect("spawn capture caption thread");
        Arc::new(Preview { shared, jobs })
    }

    /// Shows `frame`, with `overlay` over it.
    pub fn show(&self, frame: &VideoFrame, overlay: Option<Overlay>) {
        let picture = Arc::new(picture_of(frame.clone()));
        let mut shared = self.shared.lock().unwrap();
        shared.generation += 1;
        shared.set(picture.clone());
        if let Some(overlay) = overlay {
            let _ = self.jobs.send(Job { generation: shared.generation, picture, overlay });
        }
    }

    /// The caption is drawn into the picture once, at its own size.
    pub fn refresh(&self) {}
}

/// `picture` with the caption blended over it, or `None` when the caption shows nothing.
fn with_caption(picture: &Picture, (caption, font): &Overlay) -> Option<Picture> {
    let rgba = marin_capture::render_caption(caption, picture.width, picture.height, font.as_deref())?;
    println!("capture: caption drawn {}x{} \"{}\"", picture.width, picture.height, caption.text().replace('\n', " / "));
    let mut bgra = picture.bgra.clone();
    for (dst, src) in bgra.as_chunks_mut::<4>().0.iter_mut().zip(rgba.as_chunks::<4>().0) {
        let keep = 255 - u32::from(src[3]);
        for (d, s) in [(0, 2), (1, 1), (2, 0)] {
            dst[d] = (u32::from(src[s]) + (u32::from(dst[d]) * keep + 127) / 255).min(255) as u8;
        }
    }
    Some(Picture { bgra, width: picture.width, height: picture.height, aspect: picture.aspect })
}

struct PreviewComponent {
    shared: Arc<Mutex<Shared>>,
    cache: RefCell<Option<Bitmap>>,
}

impl NativeComponent for PreviewComponent {
    fn draw(&self, dc: &ID2D1DeviceContext, size: (f32, f32)) {
        let Some(picture) = self.shared.lock().unwrap().picture.clone() else { return };
        let mut cache = self.cache.borrow_mut();
        if let Err(e) = draw(&mut cache, dc, size, &picture) {
            eprintln!("marin-capture-preview: draw failed: {e}");
            *cache = None;
        }
    }

    fn set_prop(&mut self, _: &str, _: Option<&nsh_core::JsonValue>) {}
}
