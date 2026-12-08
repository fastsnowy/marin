//! The `marin-video` native component: an NSView hosting a CAMetalLayer. A CVDisplayLink thread
//! pulls the due frame from the player's tap each refresh and draws it; resizes and backing scale
//! changes redraw the last frame on the main thread at the new drawable size.

use std::cell::OnceCell;
use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use marin_media::{FrameTap, VideoFrame};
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

use crate::meter::Meter;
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

/// Starts the display link that feeds `screen` from `tap`, logging meter lines every second.
pub fn start(tap: FrameTap<VideoFrame>, paused: Arc<AtomicBool>, screen: Arc<Screen>) -> DisplayLink {
    struct Feed {
        tap: FrameTap<VideoFrame>,
        paused: Arc<AtomicBool>,
        screen: Arc<Screen>,
        meter: Meter,
    }

    unsafe extern "C-unwind" fn tick(
        _: NonNull<CVDisplayLink>,
        _: NonNull<CVTimeStamp>,
        _: NonNull<CVTimeStamp>,
        _: CVOptionFlags,
        _: NonNull<CVOptionFlags>,
        context: *mut c_void,
    ) -> CVReturn {
        let feed = unsafe { &mut *(context as *mut Feed) };
        if let Some(due) = feed.tap.frame_for_display() {
            let start = Instant::now();
            let mut renderer = feed.screen.renderer.lock().unwrap();
            renderer.upload(&due.frame);
            feed.screen.draw(&renderer, false);
            drop(renderer);
            feed.meter.upload += start.elapsed();
            if let Some(clock) = due.clock {
                feed.meter.frame(due.pts, clock, due.epoch, due.dropped);
            }
        }
        feed.meter.tick(&feed.tap, feed.paused.load(Ordering::Relaxed));
        0
    }

    let feed = Box::into_raw(Box::new(Feed { tap, paused, screen, meter: Meter::new() }));
    let mut link: *mut CVDisplayLink = std::ptr::null_mut();
    #[allow(deprecated)]
    let link = unsafe {
        assert_eq!(CVDisplayLink::create_with_active_cg_displays(NonNull::from(&mut link)), 0, "CVDisplayLink");
        let link = CFRetained::from_raw(NonNull::new(link).expect("CVDisplayLink"));
        link.set_output_callback(Some(tick), feed.cast());
        link.start();
        link
    };
    DisplayLink(link)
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
