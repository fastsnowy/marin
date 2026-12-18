//! The `marin-video` native component: an NSView hosting a CAMetalLayer. A CVDisplayLink thread
//! pulls the due frame from the core's frame source each refresh and draws it with the captions; resizes and backing scale
//! changes redraw the last frame on the main thread at the new drawable size.

use std::cell::OnceCell;
use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use std::sync::mpsc;

use marin_media::{Due, FrameTap, Screen as CaptionScreen};
use nsh_platform_macos::objc2::rc::Retained;
use nsh_platform_macos::objc2::runtime::ProtocolObject;
use nsh_platform_macos::objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use nsh_platform_macos::objc2_app_kit::NSView;
use nsh_platform_macos::objc2_foundation::{NSRect, NSSize};
use nsh_platform_macos::{NativeComponent, objc2_foundation::NSObjectProtocol};
use objc2_core_foundation::{CFRetained, CGSize};
use objc2_core_video::{CVDisplayLink, CVOptionFlags, CVReturn, CVTimeStamp};
use objc2_metal::{MTLCommandBuffer, MTLDrawable, MTLPixelFormat};
use objc2_quartz_core::{CAMetalDrawable, CAMetalLayer};

/// The component name screens put the video under (`native(NAME)`).
pub const NAME: &str = "marin-video";

/// What the core hands this component: the decoded planes, converted on the GPU.
pub type Frame = marin_media::VideoFrame;

/// Keeps the video drawing while the window shows it.
pub type VideoLink = DisplayLink;

/// Where the frames come from, and where drawn frames are reported.
pub trait VideoFeed: Send + 'static {
    /// The current frame source and a number that changes whenever it does.
    fn source(&self) -> (u64, Option<FrameTap<Frame>>);
    fn generation(&self) -> u64;
    /// The caption font while captions show (`Some(None)`: the default font).
    fn captions(&self) -> Option<Option<String>>;
    /// A frame from the current source was drawn; `upload` is what drawing it took.
    fn presented(&self, due: Due<()>, upload: std::time::Duration);
}

/// Registers the component in `view` and starts drawing `feed`'s frames into it.
pub fn attach(view: &nsh_platform_macos::AppView, feed: impl VideoFeed) -> VideoLink {
    let mtm = MainThreadMarker::new().expect("main thread");
    let screen = screen().expect("Metal");
    let component = screen.clone();
    view.register_component(NAME, std::rc::Rc::new(move |_| Box::new(VideoComponent::new(mtm, component.clone()))));
    start(feed, screen)
}

use crate::render::Renderer;

/// What the display link thread and the main thread share.
pub struct Screen {
    renderer: Mutex<Renderer>,
    layer: Retained<CAMetalLayer>,
}

// CAMetalLayer's drawable APIs are thread-safe; the renderer is behind its mutex.
unsafe impl Send for Screen {}
unsafe impl Sync for Screen {}

impl Screen {
    /// Draws the current frame into the next drawable. `sync` waits for the GPU to schedule it so a
    /// resize on the main thread presents in the same transaction as the new layer size.
    fn draw(&self, renderer: &Renderer, sync: bool) -> bool {
        let Some(drawable) = self.layer.nextDrawable() else { return false };
        let buffer = renderer.encode(&drawable.texture());
        if sync {
            buffer.commit();
            buffer.waitUntilScheduled();
            drawable.present();
        } else {
            buffer.presentDrawable(ProtocolObject::from_ref(&*drawable));
            buffer.commit();
        }
        true
    }

    /// Changes the picture with `f` and draws it: a still frame's way in.
    #[allow(dead_code, reason = "marin-plugins' shell_demo compiles this file without the capture preview")]
    pub fn update(&self, f: impl FnOnce(&mut Renderer)) {
        let mut renderer = self.renderer.lock().unwrap();
        f(&mut renderer);
        self.draw(&renderer, false);
    }

    /// The picture's size in pixels in the current drawable.
    #[allow(dead_code, reason = "marin-plugins' shell_demo compiles this file without the capture preview")]
    pub fn picture_size(&self) -> Option<(u32, u32)> {
        let size = self.layer.drawableSize();
        let rect = self.renderer.lock().unwrap().picture_rect(size.width, size.height)?;
        Some((rect.2 as u32, rect.3 as u32))
    }

    fn resize(&self, size: CGSize, scale: f64) {
        let pixels = CGSize::new((size.width * scale).round().max(1.0), (size.height * scale).round().max(1.0));
        let renderer = self.renderer.lock().unwrap();
        if self.layer.drawableSize() == pixels && self.layer.contentsScale() == scale {
            return;
        }
        self.layer.setContentsScale(scale);
        self.layer.setDrawableSize(pixels);
        let drawn = renderer.has_frame() && {
            self.layer.setPresentsWithTransaction(true);
            let drawn = self.draw(&renderer, true);
            self.layer.setPresentsWithTransaction(false);
            drawn
        };
        println!("resize: {}x{} pt scale={scale} drawable={}x{} drawn={drawn}", size.width, size.height, pixels.width, pixels.height);
    }
}

pub struct Ivars {
    screen: OnceCell<Arc<Screen>>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "MarinVideoView"]
    #[ivars = Ivars]
    pub struct VideoView;

    unsafe impl NSObjectProtocol for VideoView {}

    impl VideoView {
        #[unsafe(method(setFrameSize:))]
        fn set_frame_size(&self, size: NSSize) {
            let _: () = unsafe { msg_send![super(self), setFrameSize: size] };
            self.relayout();
        }

        #[unsafe(method(viewDidChangeBackingProperties))]
        fn backing_changed(&self) {
            self.relayout();
        }

        #[unsafe(method(viewDidMoveToWindow))]
        fn moved_to_window(&self) {
            self.relayout();
        }

        #[unsafe(method(isOpaque))]
        fn is_opaque(&self) -> bool {
            true
        }
    }
);

impl VideoView {
    fn new(mtm: MainThreadMarker, screen: Arc<Screen>) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(Ivars { screen: OnceCell::new() });
        let this: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: NSRect::ZERO] };
        // Layer-hosting: the view owns the CAMetalLayer and sets its scale itself.
        this.setLayer(Some(&screen.layer));
        this.setWantsLayer(true);
        let _ = this.ivars().screen.set(screen);
        this
    }

    fn relayout(&self) {
        let Some(screen) = self.ivars().screen.get() else { return };
        let scale = self.window().map_or(1.0, |w| w.backingScaleFactor());
        screen.resize(self.bounds().size, scale);
    }
}

/// Starts the display link that draws `source`'s frames into `screen`, with captions over them
/// while they are on, and reports each frame drawn back to it.
fn start<S: VideoFeed>(source: S, screen: Arc<Screen>) -> DisplayLink {
    struct Feed<S> {
        feed: S,
        screen: Arc<Screen>,
        generation: u64,
        tap: Option<FrameTap<Frame>>,
        captions: Captions,
    }

    unsafe extern "C-unwind" fn tick<S: VideoFeed>(
        _: NonNull<CVDisplayLink>,
        _: NonNull<CVTimeStamp>,
        _: NonNull<CVTimeStamp>,
        _: CVOptionFlags,
        _: NonNull<CVOptionFlags>,
        context: *mut c_void,
    ) -> CVReturn {
        let feed = unsafe { &mut *(context as *mut Feed<S>) };
        let mut redraw = false;
        if feed.feed.generation() != feed.generation {
            (feed.generation, feed.tap) = feed.feed.source();
            if feed.tap.is_none() {
                feed.screen.renderer.lock().unwrap().clear();
                feed.captions.clear();
                redraw = true;
            }
        }
        let Some(tap) = &feed.tap else {
            if redraw {
                let renderer = feed.screen.renderer.lock().unwrap();
                feed.screen.draw(&renderer, false);
            }
            return 0;
        };
        let start = Instant::now();
        let due = tap.frame_for_display();
        let mut renderer = feed.screen.renderer.lock().unwrap();
        if let Some(due) = &due {
            renderer.upload(&due.frame);
            redraw = true;
        }
        let wanted = feed.feed.captions().and_then(|font| Some((tap.caption()?, font)));
        let size = feed.screen.layer.drawableSize();
        let rect = renderer.picture_rect(size.width, size.height);
        if feed.captions.update(wanted, rect.map(|r| (r.2 as u32, r.3 as u32)), &mut renderer) {
            redraw = true;
        }
        if redraw {
            feed.screen.draw(&renderer, false);
        }
        drop(renderer);
        if let Some(due) = due {
            let upload = start.elapsed();
            feed.feed.presented(Due { pts: due.pts, clock: due.clock, epoch: due.epoch, frame: (), dropped: due.dropped }, upload);
        }
        0
    }

    let feed = Box::into_raw(Box::new(Feed {
        feed: source,
        screen,
        generation: u64::MAX,
        tap: None,
        captions: Captions::new(),
    }));
    let mut link: *mut CVDisplayLink = std::ptr::null_mut();
    #[allow(deprecated)]
    let link = unsafe {
        assert_eq!(CVDisplayLink::create_with_active_cg_displays(NonNull::from(&mut link)), 0, "CVDisplayLink");
        let link = CFRetained::from_raw(NonNull::new(link).expect("CVDisplayLink"));
        link.set_output_callback(Some(tick::<S>), feed.cast());
        link.start();
        link
    };
    DisplayLink(link)
}

/// What a caption image shows: the screen (by identity, held so its address cannot be reused),
/// its size in pixels and the font.
#[derive(Clone)]
struct CaptionKey {
    screen: Arc<CaptionScreen>,
    size: (u32, u32),
    font: Option<String>,
}

impl PartialEq for CaptionKey {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.screen, &other.screen) && self.size == other.size && self.font == other.font
    }
}

/// A drawn caption: what it shows and its pixels.
type Drawn = (CaptionKey, Option<Vec<u8>>);

/// The captions over the picture: screens go to a worker thread that rasterizes them at the
/// picture's pixel size, and finished images go into the renderer.
struct Captions {
    shown: Option<CaptionKey>,
    jobs: mpsc::Sender<CaptionKey>,
    done: Arc<Mutex<Option<Drawn>>>,
    pending: bool,
}

impl Captions {
    fn new() -> Self {
        let (jobs, rx) = mpsc::channel::<CaptionKey>();
        let done = Arc::new(Mutex::new(None));
        let out = done.clone();
        std::thread::Builder::new()
            .name("marin-captions".into())
            .spawn(move || {
                while let Ok(mut job) = rx.recv() {
                    while let Ok(newer) = rx.try_recv() {
                        job = newer;
                    }
                    let (screen, (w, h)) = (&job.screen, job.size);
                    let pixels = marin_capture::render_caption(screen, w, h, job.font.as_deref());
                    if pixels.is_some() {
                        println!("caption: drawn {w}x{h} \"{}\"", screen.text().replace('\n', " / "));
                    }
                    *out.lock().unwrap() = Some((job, pixels));
                }
            })
            .expect("spawn caption thread");
        Self { shown: None, jobs, done, pending: false }
    }

    fn clear(&mut self) {
        self.shown = None;
        self.pending = false;
    }

    /// Follows `wanted` at `size`. Returns whether the renderer's overlay changed.
    fn update(&mut self, wanted: Option<(Arc<CaptionScreen>, Option<String>)>, size: Option<(u32, u32)>, renderer: &mut Renderer) -> bool {
        let target = match (wanted, size) {
            (Some((screen, font)), Some(size)) if size.0 > 0 && size.1 > 0 => Some(CaptionKey { screen, size, font }),
            _ => None,
        };
        let Some(key) = target else {
            let had = self.shown.take().is_some() || self.pending;
            self.pending = false;
            if had {
                renderer.set_overlay(None);
            }
            return had;
        };
        if self.shown.as_ref() != Some(&key) {
            self.shown = Some(key.clone());
            self.pending = true;
            let _ = self.jobs.send(key);
        }
        if !self.pending {
            return false;
        }
        let Some((drawn, pixels)) = self.done.lock().unwrap().take() else { return false };
        if self.shown.as_ref() != Some(&drawn) {
            return false;
        }
        self.pending = false;
        renderer.set_overlay(pixels.as_deref().map(|p| (drawn.size.0, drawn.size.1, p)));
        true
    }
}

/// Stops the link when dropped. The feed it calls back with stays allocated: the callback may
/// still be running on the link's thread when `stop` returns, and the process exits right after.
pub struct DisplayLink(CFRetained<CVDisplayLink>);

impl Drop for DisplayLink {
    fn drop(&mut self) {
        #[allow(deprecated)]
        self.0.stop();
    }
}

pub fn screen() -> Result<Arc<Screen>, String> {
    let renderer = Renderer::new()?;
    let layer = CAMetalLayer::new();
    layer.setDevice(Some(&renderer.device));
    layer.setPixelFormat(MTLPixelFormat::BGRA8Unorm);
    layer.setFramebufferOnly(true);
    layer.setOpaque(true);
    Ok(Arc::new(Screen { renderer: Mutex::new(renderer), layer }))
}

/// The component nsh mounts for `native("marin-video")`.
pub struct VideoComponent(pub Retained<VideoView>);

impl VideoComponent {
    pub fn new(mtm: MainThreadMarker, screen: Arc<Screen>) -> Self {
        Self(VideoView::new(mtm, screen))
    }
}

impl NativeComponent for VideoComponent {
    fn view(&self) -> Retained<NSView> {
        Retained::into_super(self.0.clone())
    }

    fn set_prop(&mut self, _: &str, _: Option<&nsh_core::JsonValue>) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(screen: &Arc<CaptionScreen>, font: Option<&str>) -> CaptionKey {
        CaptionKey { screen: screen.clone(), size: (960, 540), font: font.map(str::to_owned) }
    }

    #[test]
    fn caption_redraws_for_a_new_font_or_screen() {
        let screen = Arc::new(CaptionScreen::default());
        assert!(key(&screen, None) == key(&screen, None));
        assert!(key(&screen, None) != key(&screen, Some("Hiragino Sans")));
        assert!(key(&screen, Some("Hiragino Sans")) != key(&screen, Some("Osaka")));
        let equal_content = Arc::new(CaptionScreen::default());
        assert!(key(&screen, None) != key(&equal_content, None));
    }
}
