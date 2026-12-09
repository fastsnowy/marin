//! The `marin-video` native component on Windows. Frames are converted to BGRA on the video thread;
//! a pacing thread takes the due one from the core's frame source, reports it to the core and asks
//! the window to draw again, and the component draws it with Direct2D in its view's bounds,
//! aspect-fitted. Captions are not drawn on Windows yet.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use marin_core::{ColorMatrix, ColorRange, VideoFrame};
use marin_media::Due;
use nsh_platform_windows::windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D_SIZE_U, D2D1_ALPHA_MODE_IGNORE, D2D1_PIXEL_FORMAT,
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
pub type Frame = Picture;

pub fn present(frame: VideoFrame) -> Frame {
    picture_of(frame)
}

/// Keeps the video drawing while the window shows it.
pub type VideoLink = Pacer;

/// Registers the component in `view` and starts drawing `core`'s frames into it.
pub fn attach(view: &AppView, core: &CoreHandle) -> VideoLink {
    let screen = Arc::new(Screen::default());
    let component = screen.clone();
    view.register_component(NAME, std::rc::Rc::new(move |context| Box::new(VideoComponent::new(component.clone(), context))));
    start(core.clone(), screen)
}

/// A frame ready to draw: BGRA pixels and the display aspect ratio.
pub struct Picture {
    pub bgra: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub aspect: f32,
}

/// Converts with the frame's matrix and range; runs on the video thread.
pub fn picture_of(frame: VideoFrame) -> Picture {
    let (w, h) = (frame.width, frame.height);
    let [y, u, v] = &frame.planes;
    let planar = YuvPlanarImage {
        y_plane: &y.data,
        y_stride: y.stride as u32,
        u_plane: &u.data,
        u_stride: u.stride as u32,
        v_plane: &v.data,
        v_stride: v.stride as u32,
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
    let mut bgra = vec![0u8; w as usize * h as usize * 4];
    yuvutils_rs::yuv420_to_bgra(&planar, &mut bgra, w * 4, range, matrix).expect("planes cover the frame");
    Picture { bgra, width: w, height: h, aspect: frame.display_width() as f32 / h as f32 }
}

/// The picture on show, and the components showing it.
#[derive(Default)]
pub struct Screen {
    picture: Mutex<Option<Arc<Picture>>>,
    views: Mutex<Vec<(usize, ComponentContext)>>,
    next_view: AtomicUsize,
}

impl Screen {
    fn show(&self, picture: Option<Arc<Picture>>) {
        *self.picture.lock().unwrap() = picture;
        for (_, view) in self.views.lock().unwrap().iter() {
            view.redraw();
        }
    }

    fn current(&self) -> Option<Arc<Picture>> {
        self.picture.lock().unwrap().clone()
    }
}

/// Polls the core's frame source for due frames on its own thread until dropped.
fn start(core: CoreHandle, screen: Arc<Screen>) -> Pacer {
    let stop = Arc::new(AtomicBool::new(false));
    let thread = std::thread::Builder::new()
        .name("marin-video-pacer".into())
        .spawn({
            let stop = stop.clone();
            move || {
                let feed = core.feed();
                let (mut generation, mut tap) = (u64::MAX, None);
                while !stop.load(Ordering::Relaxed) {
                    if feed.generation() != generation {
                        (generation, tap) = feed.source();
                        if tap.is_none() {
                            screen.show(None);
                        }
                    }
                    if let Some(due) = tap.as_ref().and_then(|t| t.frame_for_display()) {
                        let start = Instant::now();
                        screen.show(Some(Arc::new(due.frame)));
                        core.send(Msg::Presented {
                            due: Due { pts: due.pts, clock: due.clock, epoch: due.epoch, frame: (), dropped: due.dropped },
                            upload: start.elapsed(),
                        });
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

/// The bitmap a picture was last uploaded into, on the device that made it.
pub struct Bitmap {
    bitmap: ID2D1Bitmap1,
    device: ID2D1Device,
    width: u32,
    height: u32,
    uploaded: Option<Arc<Picture>>,
}

pub fn bitmap_properties(options: D2D1_BITMAP_OPTIONS) -> D2D1_BITMAP_PROPERTIES1 {
    D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_IGNORE },
        dpiX: 96.0,
        dpiY: 96.0,
        bitmapOptions: options,
        colorContext: std::mem::ManuallyDrop::new(None),
    }
}

/// Draws `picture` aspect-fitted in a `size` box at the context's origin, uploading it into the
/// cached bitmap when it is not the one uploaded last.
pub fn draw(cache: &mut Option<Bitmap>, dc: &ID2D1DeviceContext, size: (f32, f32), picture: &Arc<Picture>) -> Result<()> {
    unsafe {
        let device = dc.GetDevice()?;
        let fresh = cache
            .as_ref()
            .is_some_and(|b| b.device == device && b.width == picture.width && b.height == picture.height);
        if !fresh {
            let bitmap = dc.CreateBitmap(
                D2D_SIZE_U { width: picture.width, height: picture.height },
                None,
                0,
                &bitmap_properties(D2D1_BITMAP_OPTIONS_NONE),
            )?;
            *cache = Some(Bitmap { bitmap, device, width: picture.width, height: picture.height, uploaded: None });
        }
        let cached = cache.as_mut().expect("bitmap made above");
        if !cached.uploaded.as_ref().is_some_and(|p| Arc::ptr_eq(p, picture)) {
            cached.bitmap.CopyFromMemory(None, picture.bgra.as_ptr().cast(), picture.width * 4)?;
            cached.uploaded = Some(picture.clone());
        }
        let (w, h) = fit(size.0, size.1, picture.aspect);
        let (left, top) = ((size.0 - w) / 2.0, (size.1 - h) / 2.0);
        let dest = D2D_RECT_F { left, top, right: left + w, bottom: top + h };
        dc.DrawBitmap(&cached.bitmap, Some(&dest), 1.0, D2D1_INTERPOLATION_MODE_LINEAR, None, None);
    }
    Ok(())
}

/// Width and height of the largest `aspect` rectangle inside `w` x `h`.
fn fit(w: f32, h: f32, aspect: f32) -> (f32, f32) {
    if w / h > aspect { (h * aspect, h) } else { (w, w / aspect) }
}

/// The component nsh mounts for `native("marin-video")`.
pub struct VideoComponent {
    screen: Arc<Screen>,
    id: usize,
    cache: RefCell<Option<Bitmap>>,
}

impl VideoComponent {
    pub fn new(screen: Arc<Screen>, context: ComponentContext) -> Self {
        let id = screen.next_view.fetch_add(1, Ordering::Relaxed);
        screen.views.lock().unwrap().push((id, context));
        Self { screen, id, cache: RefCell::new(None) }
    }
}

impl Drop for VideoComponent {
    fn drop(&mut self) {
        self.screen.views.lock().unwrap().retain(|(id, _)| *id != self.id);
    }
}

impl NativeComponent for VideoComponent {
    fn draw(&self, dc: &ID2D1DeviceContext, size: (f32, f32)) {
        let Some(picture) = self.screen.current() else { return };
        let mut cache = self.cache.borrow_mut();
        if let Err(e) = draw(&mut cache, dc, size, &picture) {
            eprintln!("marin-video: draw failed: {e}");
            *cache = None;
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
                    &bitmap_properties(D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW),
                )
                .unwrap();
            dc.SetTarget(&target);
            (dc, target)
        }
    }

    fn frame_drawn(dc: &ID2D1DeviceContext, cache: &mut Option<Bitmap>, size: (f32, f32), picture: &Arc<Picture>) {
        unsafe {
            dc.BeginDraw();
            dc.Clear(Some(&D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 1.0 }));
            draw(cache, dc, size, picture).unwrap();
            dc.EndDraw(None, None).unwrap();
        }
    }

    fn read_back(dc: &ID2D1DeviceContext, target: &ID2D1Bitmap1, w: u32, h: u32) -> Vec<u8> {
        unsafe {
            let cpu = dc
                .CreateBitmap(
                    D2D_SIZE_U { width: w, height: h },
                    None,
                    0,
                    &bitmap_properties(D2D1_BITMAP_OPTIONS_CPU_READ | D2D1_BITMAP_OPTIONS_CANNOT_DRAW),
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
                let mut cache = None;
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
    fn draws_isdb_hd_frames_in_under_4ms() {
        let (w, h) = (1920u32, 1080u32);
        let (dc, _target) = context(w, h);
        let pictures = [ColorRange::Limited, ColorRange::Full]
            .map(|range| Arc::new(picture_of(bars(1440, 1080, (4, 3), ColorInfo { matrix: ColorMatrix::Bt709, range }))));
        let mut cache = None;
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
}
