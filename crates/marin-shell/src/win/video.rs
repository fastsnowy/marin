//! The `marin-video` native component on Windows. Frames are converted to BGRA on the video thread;
//! a pacing thread takes the due one from the core's frame source, reports it to the core and asks
//! the window to draw again, and the component draws it with Direct2D in its view's bounds,
//! aspect-fitted. Captions are rasterized on a worker at the picture's pixel size and drawn over
//! it as a second, premultiplied bitmap.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use marin_core::{ColorMatrix, ColorRange, VideoFrame};
use marin_media::{Due, Screen as CaptionScreen};
use nsh_platform_windows::windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D_SIZE_U, D2D1_ALPHA_MODE, D2D1_ALPHA_MODE_IGNORE, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_PIXEL_FORMAT,
};
use nsh_platform_windows::windows::Win32::Graphics::Direct2D::{
    D2D1_BITMAP_OPTIONS, D2D1_BITMAP_OPTIONS_NONE, D2D1_BITMAP_PROPERTIES1, D2D1_INTERPOLATION_MODE_LINEAR,
    ID2D1Bitmap1, ID2D1Device, ID2D1DeviceContext,
};
use nsh_platform_windows::windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use nsh_platform_windows::windows::core::Result;
use nsh_platform_windows::{ComponentContext, NativeComponent};
use yuvutils_rs::{YuvPlanarImage, YuvRange, YuvStandardMatrix};

use crate::core::{CoreHandle, Msg};
use crate::windows::AppView;

/// The component name screens put the video under (`native(NAME)`).
pub const NAME: &str = "marin-video";

/// What the core hands this component.
pub type Frame = Option<Picture>;

pub fn present(frame: VideoFrame) -> Frame {
    try_picture_of(frame)
}

/// Keeps the video drawing while the window shows it.
pub type VideoLink = Pacer;

/// Registers the component in `view` and starts drawing `core`'s frames into it.
pub fn attach(view: &AppView, core: CoreHandle) -> VideoLink {
    let screen = Arc::new(Screen::default());
    let component = screen.clone();
    view.register_component(NAME, std::rc::Rc::new(move |context| Box::new(VideoComponent::new(component.clone(), context))));
    start(core, screen)
}

/// A frame ready to draw: BGRA pixels and the display aspect ratio. A caption is one too, with
/// premultiplied alpha.
pub struct Picture {
    pub bgra: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub aspect: f32,
}

/// Converts with the frame's matrix and range; runs on the video thread.
/// Returns `None` for zero-sized or malformed frames instead of panicking.
pub fn try_picture_of(frame: VideoFrame) -> Option<Picture> {
    let (w, h) = (frame.width, frame.height);
    if w == 0 || h == 0 {
        return None;
    }
    let [y, u, v] = &frame.planes;
    let planar = YuvPlanarImage {
        y_plane: &y.data,
        y_stride: u32::try_from(y.stride).ok()?,
        u_plane: &u.data,
        u_stride: u32::try_from(u.stride).ok()?,
        v_plane: &v.data,
        v_stride: u32::try_from(v.stride).ok()?,
        width: w,
        height: h,
    };
    let range = match frame.color.range {
        ColorRange::Limited => YuvRange::Limited,
        ColorRange::Full => YuvRange::Full,
    };
    let matrix = match frame.color.matrix {
        ColorMatrix::Bt709 => YuvStandardMatrix::Bt709,
        ColorMatrix::Bt601 => YuvStandardMatrix::Bt601,
    };
    let len = (w as usize).checked_mul(h as usize)?.checked_mul(4)?;
    let stride = w.checked_mul(4)?;
    let mut bgra = vec![0u8; len];
    yuvutils_rs::yuv420_to_bgra(&planar, &mut bgra, stride, range, matrix).ok()?;
    Some(Picture { bgra, width: w, height: h, aspect: frame.display_width() as f32 / h as f32 })
}

/// Converts with the frame's matrix and range; falls back to an empty picture for malformed frames.
pub fn picture_of(frame: VideoFrame) -> Picture {
    try_picture_of(frame).unwrap_or(Picture { bgra: Vec::new(), width: 0, height: 0, aspect: 1.0 })
}

/// A caption rasterized by `marin_capture::render_caption` (premultiplied RGBA, `w` x `h`) as a
/// premultiplied BGRA picture.
pub fn caption_picture(mut rgba: Vec<u8>, w: u32, h: u32) -> Picture {
    for px in rgba.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
    }
    Picture { bgra: rgba, width: w, height: h, aspect: w as f32 / h as f32 }
}

/// The picture on show, the caption over it, and the components showing them.
#[derive(Default)]
pub struct Screen {
    picture: Mutex<Option<Arc<Picture>>>,
    caption: Mutex<Option<Arc<Picture>>>,
    /// The picture's size in pixels where it was last drawn.
    drawn: Mutex<Option<(u32, u32)>>,
    views: Mutex<Vec<(usize, ComponentContext)>>,
    next_view: AtomicUsize,
}

impl Screen {
    fn show(&self, picture: Option<Arc<Picture>>) {
        *self.picture.lock().unwrap() = picture;
        self.redraw();
    }

    fn set_caption(&self, caption: Option<Arc<Picture>>) {
        *self.caption.lock().unwrap() = caption;
        self.redraw();
    }

    fn clear(&self) {
        *self.picture.lock().unwrap() = None;
        *self.caption.lock().unwrap() = None;
        self.redraw();
    }

    fn redraw(&self) {
        for (_, view) in self.views.lock().unwrap().iter() {
            view.redraw();
        }
    }

    fn current(&self) -> Option<(Arc<Picture>, Option<Arc<Picture>>)> {
        let picture = self.picture.lock().unwrap().clone()?;
        Some((picture, self.caption.lock().unwrap().clone()))
    }
}

/// Polls the core's frame source for due frames on its own thread until dropped, and keeps the
/// caption over them while captions are on.
fn start(core: CoreHandle, screen: Arc<Screen>) -> Pacer {
    let stop = Arc::new(AtomicBool::new(false));
    let thread = std::thread::Builder::new()
        .name("marin-video-pacer".into())
        .spawn({
            let stop = stop.clone();
            move || {
                let feed = core.feed();
                let (mut generation, mut tap) = (u64::MAX, None);
                let mut captions = Captions::new();
                while !stop.load(Ordering::Relaxed) {
                    if feed.generation() != generation {
                        (generation, tap) = feed.source();
                        if tap.is_none() {
                            captions.clear();
                            screen.clear();
                        }
                    }
                    if let Some(due) = tap.as_ref().and_then(|t| t.frame_for_display()) {
                        let start = Instant::now();
                        if let Some(picture) = due.frame {
                            screen.show(Some(Arc::new(picture)));
                        }
                        core.send(Msg::Presented {
                            due: Due { pts: due.pts, clock: due.clock, epoch: due.epoch, frame: (), dropped: due.dropped },
                            upload: start.elapsed(),
                        });
                    }
                    let wanted = feed.captions().and_then(|font| Some((tap.as_ref()?.caption()?, font)));
                    let size = *screen.drawn.lock().unwrap();
                    if let Some(caption) = captions.update(wanted, size) {
                        screen.set_caption(caption);
                    }
                    std::thread::sleep(Duration::from_millis(2));
                }
            }
        })
        .expect("spawn pacer");
    Pacer { stop, thread: Some(thread) }
}

pub struct Pacer {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for Pacer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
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

/// A drawn caption: what it shows and its picture.
type Drawn = (CaptionKey, Option<Arc<Picture>>);

/// The captions over the picture: screens go to a worker thread that rasterizes them at the
/// picture's pixel size.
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
                    let picture = pixels.map(|p| Arc::new(caption_picture(p, w, h)));
                    *out.lock().unwrap() = Some((job, picture));
                }
            })
            .expect("spawn caption thread");
        Self { shown: None, jobs, done, pending: false }
    }

    fn clear(&mut self) {
        self.shown = None;
        self.pending = false;
        *self.done.lock().unwrap() = None;
    }

    /// Follows `wanted` at `size`. Returns the caption to show when it changed.
    fn update(&mut self, wanted: Option<(Arc<CaptionScreen>, Option<String>)>, size: Option<(u32, u32)>) -> Option<Option<Arc<Picture>>> {
        let target = match (wanted, size) {
            (Some((screen, font)), Some(size)) if size.0 > 0 && size.1 > 0 => Some(CaptionKey { screen, size, font }),
            _ => None,
        };
        let Some(key) = target else {
            let had = self.shown.take().is_some() || self.pending;
            self.pending = false;
            return had.then_some(None);
        };
        if self.shown.as_ref() != Some(&key) {
            self.shown = Some(key.clone());
            self.pending = true;
            let _ = self.jobs.send(key);
        }
        if !self.pending {
            return None;
        }
        let (drawn, picture) = self.done.lock().unwrap().take()?;
        if self.shown.as_ref() != Some(&drawn) {
            return None;
        }
        self.pending = false;
        Some(picture)
    }
}

/// The bitmap a picture was last uploaded into, on the device that made it.
struct Bitmap {
    bitmap: ID2D1Bitmap1,
    device: ID2D1Device,
    width: u32,
    height: u32,
    uploaded: Option<Arc<Picture>>,
    #[cfg(test)]
    uploads: usize,
}

/// The bitmaps a component draws: the frame and the caption over it.
#[derive(Default)]
pub struct Layers {
    frame: Option<Bitmap>,
    caption: Option<Bitmap>,
}

pub fn bitmap_properties(options: D2D1_BITMAP_OPTIONS, alpha: D2D1_ALPHA_MODE) -> D2D1_BITMAP_PROPERTIES1 {
    D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: alpha },
        dpiX: 96.0,
        dpiY: 96.0,
        bitmapOptions: options,
        colorContext: std::mem::ManuallyDrop::new(None),
    }
}

/// `picture` in `slot`'s bitmap, uploading it when it is not the one uploaded last.
fn upload<'a>(
    slot: &'a mut Option<Bitmap>,
    dc: &ID2D1DeviceContext,
    device: &ID2D1Device,
    picture: &Arc<Picture>,
    alpha: D2D1_ALPHA_MODE,
) -> Result<&'a ID2D1Bitmap1> {
    unsafe {
        let fresh = slot
            .as_ref()
            .is_some_and(|b| b.device == *device && b.width == picture.width && b.height == picture.height);
        if !fresh {
            let bitmap = dc.CreateBitmap(
                D2D_SIZE_U { width: picture.width, height: picture.height },
                None,
                0,
                &bitmap_properties(D2D1_BITMAP_OPTIONS_NONE, alpha),
            )?;
            *slot = Some(Bitmap {
                bitmap,
                device: device.clone(),
                width: picture.width,
                height: picture.height,
                uploaded: None,
                #[cfg(test)]
                uploads: 0,
            });
        }
        let cached = slot.as_mut().expect("bitmap made above");
        if !cached.uploaded.as_ref().is_some_and(|p| Arc::ptr_eq(p, picture)) {
            cached.bitmap.CopyFromMemory(None, picture.bgra.as_ptr().cast(), picture.width * 4)?;
            cached.uploaded = Some(picture.clone());
            #[cfg(test)]
            {
                cached.uploads += 1;
            }
        }
        Ok(&cached.bitmap)
    }
}

/// Draws `picture` aspect-fitted in a `size` box at the context's origin and `caption` over the
/// same rectangle, uploading each into its cached bitmap when it changed. Returns the picture's
/// size in pixels, which is the size captions are rasterized at.
pub fn draw(
    cache: &mut Layers,
    dc: &ID2D1DeviceContext,
    size: (f32, f32),
    picture: &Arc<Picture>,
    caption: Option<&Arc<Picture>>,
) -> Result<(u32, u32)> {
    if picture.width == 0 || picture.height == 0 {
        return Ok((0, 0));
    }
    let dest = picture_rect(size, picture.aspect);
    unsafe {
        let device = dc.GetDevice()?;
        let frame = upload(&mut cache.frame, dc, &device, picture, D2D1_ALPHA_MODE_IGNORE)?;
        dc.DrawBitmap(frame, Some(&dest), 1.0, D2D1_INTERPOLATION_MODE_LINEAR, None, None);
        match caption {
            Some(caption) => {
                let bitmap = upload(&mut cache.caption, dc, &device, caption, D2D1_ALPHA_MODE_PREMULTIPLIED)?;
                dc.DrawBitmap(bitmap, Some(&dest), 1.0, D2D1_INTERPOLATION_MODE_LINEAR, None, None);
            }
            None => cache.caption = None,
        }
        let (mut dpi_x, mut dpi_y) = (96.0f32, 96.0f32);
        dc.GetDpi(&mut dpi_x, &mut dpi_y);
        Ok(pixel_size(&dest, dpi_x / 96.0, dpi_y / 96.0))
    }
}

/// The picture's rectangle in a `size` box (DIPs), centred and aspect-fitted.
fn picture_rect(size: (f32, f32), aspect: f32) -> D2D_RECT_F {
    let (w, h) = fit(size.0, size.1, aspect);
    let (left, top) = ((size.0 - w) / 2.0, (size.1 - h) / 2.0);
    D2D_RECT_F { left, top, right: left + w, bottom: top + h }
}

/// The size in pixels of `rect` (DIPs) at `scale_x` x `scale_y` pixels per DIP.
fn pixel_size(rect: &D2D_RECT_F, scale_x: f32, scale_y: f32) -> (u32, u32) {
    (((rect.right - rect.left) * scale_x).round().max(0.0) as u32, ((rect.bottom - rect.top) * scale_y).round().max(0.0) as u32)
}

/// Width and height of the largest `aspect` rectangle inside `w` x `h`.
fn fit(w: f32, h: f32, aspect: f32) -> (f32, f32) {
    if w / h > aspect { (h * aspect, h) } else { (w, w / aspect) }
}

/// The component nsh mounts for `native("marin-video")`.
pub struct VideoComponent {
    screen: Arc<Screen>,
    id: usize,
    cache: RefCell<Layers>,
}

impl VideoComponent {
    pub fn new(screen: Arc<Screen>, context: ComponentContext) -> Self {
        let id = screen.next_view.fetch_add(1, Ordering::Relaxed);
        screen.views.lock().unwrap().push((id, context));
        Self { screen, id, cache: RefCell::new(Layers::default()) }
    }
}

impl Drop for VideoComponent {
    fn drop(&mut self) {
        self.screen.views.lock().unwrap().retain(|(id, _)| *id != self.id);
    }
}

impl NativeComponent for VideoComponent {
    fn draw(&self, dc: &ID2D1DeviceContext, size: (f32, f32)) {
        let Some((picture, caption)) = self.screen.current() else { return };
        let mut cache = self.cache.borrow_mut();
        match draw(&mut cache, dc, size, &picture, caption.as_ref()) {
            Ok(pixels) => *self.screen.drawn.lock().unwrap() = Some(pixels),
            Err(e) => {
                eprintln!("marin-video: draw failed: {e}");
                *cache = Layers::default();
            }
        }
    }

    fn set_prop(&mut self, _: &str, _: Option<&nsh_core::JsonValue>) {}
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use marin_core::{ColorInfo, Plane, Pts90k};
    use nsh_platform_windows::windows::Win32::Foundation::HMODULE;
    use nsh_platform_windows::windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;
    use nsh_platform_windows::windows::Win32::Graphics::Direct2D::{
        D2D1_BITMAP_OPTIONS_CANNOT_DRAW, D2D1_BITMAP_OPTIONS_CPU_READ, D2D1_BITMAP_OPTIONS_TARGET,
        D2D1_DEVICE_CONTEXT_OPTIONS_NONE, D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_MAP_OPTIONS_READ, D2D1CreateFactory,
        ID2D1Factory1,
    };
    use nsh_platform_windows::windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_WARP;
    use nsh_platform_windows::windows::Win32::Graphics::Direct3D11::{
        D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION, D3D11CreateDevice, ID3D11Device,
    };
    use nsh_platform_windows::windows::Win32::Graphics::Dxgi::IDXGIDevice;
    use nsh_platform_windows::windows::core::Interface;

    use super::*;

    /// 75% colour bars as BT.709 limited-range YUV: white, yellow, cyan, green, magenta, red, blue, black.
    const BARS: [(u8, u8, u8); 8] = [
        (180, 128, 128),
        (168, 44, 136),
        (145, 147, 44),
        (133, 63, 52),
        (63, 193, 204),
        (51, 109, 212),
        (28, 212, 120),
        (16, 128, 128),
    ];

    fn bars(width: u32, height: u32, sar: (u32, u32), color: ColorInfo) -> VideoFrame {
        let (cw, ch) = (width as usize / 2, height as usize / 2);
        let bar = |x: usize, full: usize| BARS[x * BARS.len() / full];
        let y = (0..height as usize).flat_map(|_| (0..width as usize).map(|x| bar(x, width as usize).0)).collect();
        let u = (0..ch).flat_map(|_| (0..cw).map(|x| bar(x, cw).1)).collect();
        let v = (0..ch).flat_map(|_| (0..cw).map(|x| bar(x, cw).2)).collect();
        VideoFrame {
            pts: Pts90k::new(0),
            width,
            height,
            sar,
            color,
            planes: [
                Plane { data: y, stride: width as usize },
                Plane { data: u, stride: cw },
                Plane { data: v, stride: cw },
            ],
        }
    }

    fn reference(frame: &VideoFrame) -> Vec<u8> {
        let [y, u, v] = &frame.planes;
        let planar = YuvPlanarImage {
            y_plane: &y.data,
            y_stride: y.stride as u32,
            u_plane: &u.data,
            u_stride: u.stride as u32,
            v_plane: &v.data,
            v_stride: v.stride as u32,
            width: frame.width,
            height: frame.height,
        };
        let range = if frame.color.range == ColorRange::Full { YuvRange::Full } else { YuvRange::Limited };
        let matrix =
            if frame.color.matrix == ColorMatrix::Bt601 { YuvStandardMatrix::Bt601 } else { YuvStandardMatrix::Bt709 };
        let mut bgra = vec![0u8; frame.width as usize * frame.height as usize * 4];
        yuvutils_rs::yuv420_to_bgra(&planar, &mut bgra, frame.width * 4, range, matrix).unwrap();
        bgra
    }

    /// A Direct2D context on a WARP Direct3D 11 device, drawing into a `w` x `h` target bitmap.
    fn context(w: u32, h: u32) -> (ID2D1DeviceContext, ID2D1Bitmap1) {
        unsafe {
            let mut d3d: Option<ID3D11Device> = None;
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_WARP,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut d3d),
                None,
                None,
            )
            .unwrap();
            let dxgi: IDXGIDevice = d3d.unwrap().cast().unwrap();
            let factory: ID2D1Factory1 = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None).unwrap();
            let dc = factory.CreateDevice(&dxgi).unwrap().CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE).unwrap();
            let target = dc
                .CreateBitmap(
                    D2D_SIZE_U { width: w, height: h },
                    None,
                    0,
                    &bitmap_properties(D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW, D2D1_ALPHA_MODE_IGNORE),
                )
                .unwrap();
            dc.SetTarget(&target);
            (dc, target)
        }
    }

    fn frame_drawn(dc: &ID2D1DeviceContext, cache: &mut Layers, size: (f32, f32), picture: &Arc<Picture>) {
        drawn_with(dc, cache, size, picture, None);
    }

    fn drawn_with(
        dc: &ID2D1DeviceContext,
        cache: &mut Layers,
        size: (f32, f32),
        picture: &Arc<Picture>,
        caption: Option<&Arc<Picture>>,
    ) -> (u32, u32) {
        unsafe {
            dc.BeginDraw();
            dc.Clear(Some(&D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 1.0 }));
            let pixels = draw(cache, dc, size, picture, caption).unwrap();
            dc.EndDraw(None, None).unwrap();
            pixels
        }
    }

    fn read_back(dc: &ID2D1DeviceContext, target: &ID2D1Bitmap1, w: u32, h: u32) -> Vec<u8> {
        unsafe {
            let cpu = dc
                .CreateBitmap(
                    D2D_SIZE_U { width: w, height: h },
                    None,
                    0,
                    &bitmap_properties(D2D1_BITMAP_OPTIONS_CPU_READ | D2D1_BITMAP_OPTIONS_CANNOT_DRAW, D2D1_ALPHA_MODE_IGNORE),
                )
                .unwrap();
            cpu.CopyFromBitmap(None, target, None).unwrap();
            let mapped = cpu.Map(D2D1_MAP_OPTIONS_READ).unwrap();
            let row = w as usize * 4;
            let mut out = Vec::with_capacity(row * h as usize);
            for y in 0..h as usize {
                out.extend_from_slice(std::slice::from_raw_parts(mapped.bits.add(y * mapped.pitch as usize), row));
            }
            cpu.Unmap().unwrap();
            out
        }
    }

    #[test]
    fn colour_bars_match_yuvutils() {
        let (w, h) = (512u32, 64u32);
        let (dc, target) = context(w, h);
        let bar_width = w as usize / BARS.len();
        for matrix in [ColorMatrix::Bt709, ColorMatrix::Bt601] {
            for range in [ColorRange::Limited, ColorRange::Full] {
                let frame = bars(w, h, (1, 1), ColorInfo { matrix, range });
                let expected = reference(&frame);
                let picture = Arc::new(picture_of(frame));
                let mut cache = Layers::default();
                frame_drawn(&dc, &mut cache, (w as f32, h as f32), &picture);
                let shown = read_back(&dc, &target, w, h);
                let mut max = 0u8;
                for y in 4..h as usize - 4 {
                    for x in (0..w as usize).filter(|x| (4..bar_width - 4).contains(&(x % bar_width))) {
                        let i = (y * w as usize + x) * 4;
                        for c in 0..3 {
                            max = max.max(shown[i + c].abs_diff(expected[i + c]));
                        }
                    }
                }
                println!("bars: {matrix:?} {range:?} max_diff={max}");
                assert!(max <= 3, "{matrix:?} {range:?}: max diff {max}/255");
            }
        }
    }

    #[test]
    fn reuses_cached_bitmaps_across_same_size_frames_and_skips_repeat_uploads() {
        let (w, h) = (320u32, 180u32);
        let (dc, target) = context(w, h);
        let limited = Arc::new(picture_of(bars(1440, 1080, (4, 3), ColorInfo { matrix: ColorMatrix::Bt709, range: ColorRange::Limited })));
        let full = Arc::new(picture_of(bars(1440, 1080, (4, 3), ColorInfo { matrix: ColorMatrix::Bt709, range: ColorRange::Full })));
        let mut cache = Layers::default();

        frame_drawn(&dc, &mut cache, (w as f32, h as f32), &limited);
        let first_shown = read_back(&dc, &target, w, h);
        let first_layer = cache.frame.as_ref().expect("frame bitmap cached");
        let first_bmp = first_layer.bitmap.clone();
        assert_eq!(first_layer.uploads, 1);

        // Different frame with identical dimensions reuses the ID2D1Bitmap1 and updates its pixels.
        frame_drawn(&dc, &mut cache, (w as f32, h as f32), &full);
        let second_shown = read_back(&dc, &target, w, h);
        let second_layer = cache.frame.as_ref().expect("frame bitmap cached");
        assert_eq!(second_layer.bitmap.as_raw(), first_bmp.as_raw());
        assert_eq!(second_layer.uploads, 2);
        assert_ne!(second_shown, first_shown);

        // Redrawing the same Arc<Picture> skips CopyFromMemory.
        frame_drawn(&dc, &mut cache, (w as f32, h as f32), &full);
        let third_layer = cache.frame.as_ref().expect("frame bitmap cached");
        assert_eq!(third_layer.bitmap.as_raw(), first_bmp.as_raw());
        assert_eq!(third_layer.uploads, 2);

        // Changing dimensions allocates a fresh ID2D1Bitmap1.
        let sd = Arc::new(picture_of(bars(720, 480, (32, 27), ColorInfo { matrix: ColorMatrix::Bt601, range: ColorRange::Limited })));
        frame_drawn(&dc, &mut cache, (w as f32, h as f32), &sd);
        let resized_layer = cache.frame.as_ref().expect("resized frame bitmap cached");
        assert_ne!(resized_layer.bitmap.as_raw(), first_bmp.as_raw());
        assert_eq!((resized_layer.width, resized_layer.height, resized_layer.uploads), (720, 480, 1));

        // Caption bitmaps follow the same reuse, skip, and clear rules.
        let cap_a = Arc::new(caption_picture(caption_rgba(160, 90, 128), 160, 90));
        let cap_b = Arc::new(caption_picture(caption_rgba(160, 90, 64), 160, 90));
        drawn_with(&dc, &mut cache, (w as f32, h as f32), &sd, Some(&cap_a));
        let first_cap = cache.caption.as_ref().expect("caption bitmap cached");
        let cap_bmp = first_cap.bitmap.clone();
        assert_eq!(first_cap.uploads, 1);

        drawn_with(&dc, &mut cache, (w as f32, h as f32), &sd, Some(&cap_a));
        assert_eq!(cache.caption.as_ref().expect("caption bitmap cached").uploads, 1);

        drawn_with(&dc, &mut cache, (w as f32, h as f32), &sd, Some(&cap_b));
        let second_cap = cache.caption.as_ref().expect("caption bitmap cached");
        assert_eq!(second_cap.bitmap.as_raw(), cap_bmp.as_raw());
        assert_eq!(second_cap.uploads, 2);

        drawn_with(&dc, &mut cache, (w as f32, h as f32), &sd, None);
        assert!(cache.caption.is_none());
    }

    #[test]
    #[ignore = "WARP software-rasterizer benchmark; sensitive to shared CI runner load, run with --ignored"]
    fn draws_isdb_hd_frames_in_under_4ms() {
        let (w, h) = (1920u32, 1080u32);
        let (dc, _target) = context(w, h);
        let pictures = [ColorRange::Limited, ColorRange::Full]
            .map(|range| Arc::new(picture_of(bars(1440, 1080, (4, 3), ColorInfo { matrix: ColorMatrix::Bt709, range }))));
        let mut cache = Layers::default();
        for i in 0..5 {
            frame_drawn(&dc, &mut cache, (w as f32, h as f32), &pictures[i % 2]);
        }
        let runs = 120;
        let mut total = Duration::ZERO;
        let mut worst = Duration::ZERO;
        for i in 0..runs {
            let start = Instant::now();
            frame_drawn(&dc, &mut cache, (w as f32, h as f32), &pictures[i % 2]);
            let took = start.elapsed();
            total += took;
            worst = worst.max(took);
        }
        let mean = total / runs as u32;
        println!("draw 1440x1080 -> 1920x1080: mean={:.3}ms max={:.3}ms runs={runs}", mean.as_secs_f64() * 1e3, worst.as_secs_f64() * 1e3);
        assert!(mean < Duration::from_millis(4), "mean draw {mean:?}");
    }

    /// A caption plane of `w` x `h` (premultiplied RGBA, as `render_caption` makes it): its
    /// top-left quarter is white at alpha `a`, its bottom-right quarter opaque red, the rest clear.
    fn caption_rgba(w: u32, h: u32, a: u8) -> Vec<u8> {
        let mut rgba = vec![0u8; w as usize * h as usize * 4];
        for y in 0..h {
            for x in 0..w {
                let i = (y * w + x) as usize * 4;
                if x < w / 2 && y < h / 2 {
                    rgba[i..i + 4].copy_from_slice(&[a, a, a, a]);
                } else if x >= w / 2 && y >= h / 2 {
                    rgba[i..i + 4].copy_from_slice(&[255, 0, 0, 255]);
                }
            }
        }
        rgba
    }

    /// Polls `update` until the caption worker answers.
    fn drawn(captions: &mut Captions, screen: &Arc<CaptionScreen>, font: Option<&str>) -> Option<Option<Arc<Picture>>> {
        let start = Instant::now();
        while start.elapsed() < std::time::Duration::from_secs(5) {
            if let Some(caption) = captions.update(Some((screen.clone(), font.map(str::to_owned))), Some((960, 540))) {
                return Some(caption);
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        None
    }

    #[test]
    fn caption_redraws_when_the_font_changes() {
        let mut captions = Captions::new();
        let screen = Arc::new(CaptionScreen::default());
        assert!(drawn(&mut captions, &screen, None).is_some());
        assert!(captions.update(Some((screen.clone(), None)), Some((960, 540))).is_none(), "an unchanged caption is not redrawn");
        assert!(drawn(&mut captions, &screen, Some("Yu Gothic UI")).is_some());
        assert!(drawn(&mut captions, &Arc::new(CaptionScreen::default()), Some("Yu Gothic UI")).is_some());
    }

    #[test]
    fn caption_picture_swaps_to_bgra() {
        let picture = caption_picture(vec![10, 20, 30, 40, 1, 2, 3, 4], 2, 1);
        assert_eq!(picture.bgra, [30, 20, 10, 40, 3, 2, 1, 4]);
        assert_eq!((picture.width, picture.height), (2, 1));
    }

    #[test]
    fn pixel_size_scales_the_picture_rect() {
        let rect = picture_rect((640.0, 480.0), 16.0 / 9.0);
        assert_eq!((rect.left, rect.top, rect.right, rect.bottom), (0.0, 60.0, 640.0, 420.0));
        assert_eq!(pixel_size(&rect, 1.0, 1.0), (640, 360));
        assert_eq!(pixel_size(&rect, 1.5, 1.5), (960, 540));
    }

    /// The caption covers the picture's display rectangle (not its storage size, nor the letterbox)
    /// and blends over it with premultiplied alpha.
    #[test]
    fn caption_lands_on_the_picture_and_blends() {
        let (w, h) = (320u32, 240u32);
        let (dc, target) = context(w, h);
        // 1440x1080 stored, 16:9 displayed: the picture is 320x180 at y = 30.
        let picture = Arc::new(picture_of(bars(1440, 1080, (4, 3), ColorInfo { matrix: ColorMatrix::Bt709, range: ColorRange::Limited })));
        let size = (w as f32, h as f32);
        let mut cache = Layers::default();
        let pixels = drawn_with(&dc, &mut cache, size, &picture, None);
        assert_eq!(pixels, (320, 180));
        let plain = read_back(&dc, &target, w, h);

        // Rasterized at half the picture's size: it must still cover the whole picture.
        let alpha = 128u8;
        let caption = Arc::new(caption_picture(caption_rgba(160, 90, alpha), 160, 90));
        drawn_with(&dc, &mut cache, size, &picture, Some(&caption));
        let shown = read_back(&dc, &target, w, h);

        let at = |img: &[u8], x: u32, y: u32| {
            let i = (y * w + x) as usize * 4;
            [img[i], img[i + 1], img[i + 2]]
        };
        let (top, bottom) = (30u32, 210u32);
        let mut worst = 0u8;
        for y in (0..h).step_by(3) {
            for x in (0..w).step_by(3) {
                let (dst, got) = (at(&plain, x, y), at(&shown, x, y));
                let near = |v: u32, edge: u32| v.abs_diff(edge) <= 3;
                if near(y, top) || near(y, bottom) || near(y, (top + bottom) / 2) || near(x, w / 2) {
                    continue;
                }
                let expected = match ((top..bottom).contains(&y), x < w / 2, y < (top + bottom) / 2) {
                    (true, true, true) => {
                        dst.map(|d| (u32::from(alpha) + (u32::from(d) * (255 - u32::from(alpha)) + 127) / 255).min(255) as u8)
                    }
                    (true, false, false) => [0, 0, 255],
                    _ => dst,
                };
                for (g, e) in got.iter().zip(expected) {
                    worst = worst.max(g.abs_diff(e));
                }
            }
        }
        println!("caption blend: max_diff={worst}");
        assert!(worst <= 3, "caption blend max diff {worst}/255");
        assert_eq!(at(&shown, 160, 10), [0, 0, 0], "the letterbox stays black");

        drawn_with(&dc, &mut cache, size, &picture, None);
        assert_eq!(read_back(&dc, &target, w, h), plain, "no caption: the plain picture");
    }

    #[test]
    fn try_picture_of_skips_zero_and_malformed_frames() {
        let color = ColorInfo { matrix: ColorMatrix::Bt709, range: ColorRange::Limited };
        let empty = VideoFrame {
            pts: Pts90k::new(0),
            width: 0,
            height: 0,
            sar: (1, 1),
            color,
            planes: [
                Plane { data: Vec::new(), stride: 0 },
                Plane { data: Vec::new(), stride: 0 },
                Plane { data: Vec::new(), stride: 0 },
            ],
        };
        assert!(try_picture_of(empty).is_none());

        let mut truncated = bars(64, 64, (1, 1), color);
        truncated.planes[0].data.truncate(16);
        assert!(try_picture_of(truncated).is_none());
    }
}
