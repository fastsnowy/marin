//! Draws planar YUV 4:2:0 frames with Metal: three R8 textures, converted to RGB in the fragment
//! shader and aspect-fitted with the viewport.

use std::ffi::c_void;
use std::ptr::NonNull;

use marin_core::{ColorInfo, ColorMatrix, ColorRange, VideoFrame};
use nsh_platform_macos::objc2::rc::Retained;
use nsh_platform_macos::objc2::runtime::ProtocolObject;
use nsh_platform_macos::objc2_foundation::NSString;
use objc2_metal::{
    MTLBlendFactor, MTLClearColor, MTLCommandBuffer, MTLCommandEncoder, MTLCommandQueue, MTLCreateSystemDefaultDevice, MTLDevice,
    MTLLibrary, MTLLoadAction, MTLOrigin, MTLPixelFormat, MTLPrimitiveType, MTLRegion, MTLRenderCommandEncoder,
    MTLRenderPassDescriptor, MTLRenderPipelineDescriptor, MTLRenderPipelineState, MTLSize, MTLStorageMode,
    MTLStoreAction, MTLTexture, MTLTextureDescriptor, MTLTextureUsage, MTLViewport,
};

const SHADER: &str = r#"
#include <metal_stdlib>
using namespace metal;

struct Out { float4 position [[position]]; float2 uv; };

vertex Out vs(uint id [[vertex_id]]) {
    float2 p = float2((id << 1) & 2, id & 2);
    Out o;
    o.position = float4(p * 2.0 - 1.0, 0.0, 1.0);
    o.uv = float2(p.x, 1.0 - p.y);
    return o;
}

struct Convert { float4 r; float4 g; float4 b; float4 offset; };

fragment float4 fs(Out in [[stage_in]],
                   texture2d<float> y [[texture(0)]],
                   texture2d<float> u [[texture(1)]],
                   texture2d<float> v [[texture(2)]],
                   constant Convert& c [[buffer(0)]]) {
    constexpr sampler s(filter::linear, address::clamp_to_edge);
    float3 yuv = float3(y.sample(s, in.uv).r, u.sample(s, in.uv).r, v.sample(s, in.uv).r) - c.offset.xyz;
    return float4(saturate(float3(dot(c.r.xyz, yuv), dot(c.g.xyz, yuv), dot(c.b.xyz, yuv))), 1.0);
}

fragment float4 overlay(Out in [[stage_in]], texture2d<float> t [[texture(0)]]) {
    constexpr sampler s(filter::linear, address::clamp_to_edge);
    return t.sample(s, in.uv);
}
"#;

/// Rows of the YUV to RGB matrix (scaled for the range) and the offsets subtracted first.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Convert {
    r: [f32; 4],
    g: [f32; 4],
    b: [f32; 4],
    offset: [f32; 4],
}

impl Convert {
    pub fn of(color: ColorInfo) -> Self {
        let (kr, kb) = match color.matrix {
            ColorMatrix::Bt709 => (0.2126f32, 0.0722f32),
            ColorMatrix::Bt601 => (0.299, 0.114),
        };
        let kg = 1.0 - kr - kb;
        let (ys, cs, yo) = match color.range {
            ColorRange::Limited => (255.0 / 219.0, 255.0 / 224.0, 16.0 / 255.0),
            ColorRange::Full => (1.0, 1.0, 0.0),
        };
        let co = 128.0 / 255.0;
        let rv = 2.0 * (1.0 - kr) * cs;
        let bu = 2.0 * (1.0 - kb) * cs;
        let gu = -2.0 * kb * (1.0 - kb) / kg * cs;
        let gv = -2.0 * kr * (1.0 - kr) / kg * cs;
        Self { r: [ys, 0.0, rv, 0.0], g: [ys, gu, gv, 0.0], b: [ys, bu, 0.0, 0.0], offset: [yo, co, co, 0.0] }
    }
}

type Device = ProtocolObject<dyn MTLDevice>;
type Texture = ProtocolObject<dyn MTLTexture>;

pub struct Planes {
    textures: [Retained<Texture>; 3],
    width: u32,
    height: u32,
    aspect: f32,
    convert: Convert,
}

/// A premultiplied RGBA image drawn over the picture, covering the same rectangle.
struct Overlay {
    texture: Retained<Texture>,
    width: u32,
    height: u32,
}

pub struct Renderer {
    pub device: Retained<Device>,
    queue: Retained<ProtocolObject<dyn MTLCommandQueue>>,
    pipeline: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    overlay_pipeline: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    planes: Option<Planes>,
    overlay: Option<Overlay>,
}

// Metal devices, queues, pipelines and textures may be used from any thread; the renderer is only
// ever used behind a mutex.
unsafe impl Send for Renderer {}

impl Renderer {
    pub fn new() -> Result<Self, String> {
        let device = MTLCreateSystemDefaultDevice().ok_or("no Metal device")?;
        let queue = device.newCommandQueue().ok_or("no command queue")?;
        let library = device
            .newLibraryWithSource_options_error(&NSString::from_str(SHADER), None)
            .map_err(|e| format!("shader: {e}"))?;
        let vs = library.newFunctionWithName(&NSString::from_str("vs")).ok_or("no vs")?;
        let fs = library.newFunctionWithName(&NSString::from_str("fs")).ok_or("no fs")?;
        let desc = MTLRenderPipelineDescriptor::new();
        desc.setVertexFunction(Some(&vs));
        desc.setFragmentFunction(Some(&fs));
        unsafe { desc.colorAttachments().objectAtIndexedSubscript(0) }.setPixelFormat(MTLPixelFormat::BGRA8Unorm);
        let pipeline = device.newRenderPipelineStateWithDescriptor_error(&desc).map_err(|e| format!("pipeline: {e}"))?;
        let overlay = library.newFunctionWithName(&NSString::from_str("overlay")).ok_or("no overlay")?;
        desc.setFragmentFunction(Some(&overlay));
        let color = unsafe { desc.colorAttachments().objectAtIndexedSubscript(0) };
        color.setBlendingEnabled(true);
        color.setSourceRGBBlendFactor(MTLBlendFactor::One);
        color.setSourceAlphaBlendFactor(MTLBlendFactor::One);
        color.setDestinationRGBBlendFactor(MTLBlendFactor::OneMinusSourceAlpha);
        color.setDestinationAlphaBlendFactor(MTLBlendFactor::OneMinusSourceAlpha);
        let overlay_pipeline =
            device.newRenderPipelineStateWithDescriptor_error(&desc).map_err(|e| format!("overlay pipeline: {e}"))?;
        Ok(Self { device, queue, pipeline, overlay_pipeline, planes: None, overlay: None })
    }

    pub fn has_frame(&self) -> bool {
        self.planes.is_some()
    }

    /// Forgets the picture and the overlay: the next draw is black.
    pub fn clear(&mut self) {
        self.planes = None;
        self.overlay = None;
    }

    /// The picture's rectangle in a `w` x `h` target: origin and size in pixels.
    pub fn picture_rect(&self, w: f64, h: f64) -> Option<(f64, f64, f64, f64)> {
        let planes = self.planes.as_ref()?;
        let (pw, ph) = fit(w, h, planes.aspect as f64);
        Some((((w - pw) / 2.0).round(), ((h - ph) / 2.0).round(), pw.round(), ph.round()))
    }

    /// Sets the image drawn over the picture (premultiplied RGBA, `width` x `height`), or none.
    pub fn set_overlay(&mut self, image: Option<(u32, u32, &[u8])>) {
        let Some((w, h, pixels)) = image else {
            self.overlay = None;
            return;
        };
        if self.overlay.as_ref().is_none_or(|o| o.width != w || o.height != h) {
            let texture = self.texture(MTLPixelFormat::RGBA8Unorm, w, h, MTLTextureUsage::ShaderRead);
            self.overlay = Some(Overlay { texture, width: w, height: h });
        }
        let overlay = self.overlay.as_ref().expect("made above");
        let region = MTLRegion { origin: MTLOrigin { x: 0, y: 0, z: 0 }, size: MTLSize { width: w as usize, height: h as usize, depth: 1 } };
        assert!(pixels.len() >= w as usize * h as usize * 4, "overlay covers its size");
        let bytes = NonNull::new(pixels.as_ptr() as *mut c_void).expect("pixels are non-null");
        unsafe { overlay.texture.replaceRegion_mipmapLevel_withBytes_bytesPerRow(region, 0, bytes, w as usize * 4) };
    }

    /// Copies the frame's planes into the textures, remaking them when the size changes.
    pub fn upload(&mut self, frame: &VideoFrame) {
        let (w, h) = (frame.width, frame.height);
        let sizes = [(w, h), (w.div_ceil(2), h.div_ceil(2)), (w.div_ceil(2), h.div_ceil(2))];
        if self.planes.as_ref().is_none_or(|p| p.width != w || p.height != h) {
            let textures = sizes.map(|(pw, ph)| self.texture(MTLPixelFormat::R8Unorm, pw, ph, MTLTextureUsage::ShaderRead));
            self.planes = Some(Planes { textures, width: w, height: h, aspect: 1.0, convert: Convert::of(frame.color) });
        }
        let planes = self.planes.as_mut().expect("planes made above");
        planes.aspect = frame.display_width() as f32 / h as f32;
        planes.convert = Convert::of(frame.color);
        for ((texture, plane), (pw, ph)) in planes.textures.iter().zip(&frame.planes).zip(sizes) {
            let region = MTLRegion {
                origin: MTLOrigin { x: 0, y: 0, z: 0 },
                size: MTLSize { width: pw as usize, height: ph as usize, depth: 1 },
            };
            assert!(plane.data.len() >= plane.stride * (ph as usize - 1) + pw as usize, "plane covers the frame");
            let bytes = NonNull::new(plane.data.as_ptr() as *mut c_void).expect("plane data is non-null");
            unsafe { texture.replaceRegion_mipmapLevel_withBytes_bytesPerRow(region, 0, bytes, plane.stride) };
        }
    }

    pub fn texture(&self, format: MTLPixelFormat, w: u32, h: u32, usage: MTLTextureUsage) -> Retained<Texture> {
        let desc = unsafe {
            MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                format, w as usize, h as usize, false,
            )
        };
        desc.setUsage(usage);
        desc.setStorageMode(MTLStorageMode::Shared);
        self.device.newTextureWithDescriptor(&desc).expect("texture")
    }

    /// Encodes the current frame aspect-fitted into `target` (black bars around it) and returns
    /// the command buffer, uncommitted.
    pub fn encode(&self, target: &Texture) -> Retained<ProtocolObject<dyn MTLCommandBuffer>> {
        let buffer = self.queue.commandBuffer().expect("command buffer");
        let pass = MTLRenderPassDescriptor::new();
        let attachment = unsafe { pass.colorAttachments().objectAtIndexedSubscript(0) };
        attachment.setTexture(Some(target));
        attachment.setLoadAction(MTLLoadAction::Clear);
        attachment.setClearColor(MTLClearColor { red: 0.0, green: 0.0, blue: 0.0, alpha: 1.0 });
        attachment.setStoreAction(MTLStoreAction::Store);
        let encoder = buffer.renderCommandEncoderWithDescriptor(&pass).expect("encoder");
        if let Some(planes) = &self.planes {
            let (tw, th) = (target.width() as f64, target.height() as f64);
            let (w, h) = fit(tw, th, planes.aspect as f64);
            encoder.setViewport(MTLViewport {
                originX: ((tw - w) / 2.0).round(),
                originY: ((th - h) / 2.0).round(),
                width: w.round(),
                height: h.round(),
                znear: 0.0,
                zfar: 1.0,
            });
            encoder.setRenderPipelineState(&self.pipeline);
            unsafe {
                for (i, t) in planes.textures.iter().enumerate() {
                    encoder.setFragmentTexture_atIndex(Some(t), i);
                }
                let convert = NonNull::from(&planes.convert).cast::<c_void>();
                encoder.setFragmentBytes_length_atIndex(convert, size_of::<Convert>(), 0);
                encoder.drawPrimitives_vertexStart_vertexCount(MTLPrimitiveType::Triangle, 0, 3);
            }
            if let Some(overlay) = &self.overlay {
                encoder.setRenderPipelineState(&self.overlay_pipeline);
                unsafe {
                    encoder.setFragmentTexture_atIndex(Some(&overlay.texture), 0);
                    encoder.drawPrimitives_vertexStart_vertexCount(MTLPrimitiveType::Triangle, 0, 3);
                }
            }
        }
        encoder.endEncoding();
        buffer
    }
}

/// Width and height of the largest `aspect` rectangle inside `w` x `h`.
fn fit(w: f64, h: f64, aspect: f64) -> (f64, f64) {
    if w / h > aspect { (h * aspect, h) } else { (w, w / aspect) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rgb(c: Convert, y: u8, u: u8, v: u8) -> [f32; 3] {
        let yuv = [y as f32 / 255.0 - c.offset[0], u as f32 / 255.0 - c.offset[1], v as f32 / 255.0 - c.offset[2]];
        let dot = |row: [f32; 4]| (row[0] * yuv[0] + row[1] * yuv[1] + row[2] * yuv[2]).clamp(0.0, 1.0) * 255.0;
        [dot(c.r), dot(c.g), dot(c.b)]
    }

    #[test]
    fn limited_range_black_and_white_hit_the_ends() {
        for matrix in [ColorMatrix::Bt709, ColorMatrix::Bt601] {
            let c = Convert::of(ColorInfo { matrix, range: ColorRange::Limited });
            assert_eq!(rgb(c, 16, 128, 128).map(f32::round), [0.0; 3]);
            assert_eq!(rgb(c, 235, 128, 128).map(f32::round), [255.0; 3]);
        }
    }

    #[test]
    fn bt709_limited_red_matches_the_spec() {
        // 100% red in BT.709 limited range is Y=63 Cb=102 Cr=240.
        let c = Convert::of(ColorInfo::BROADCAST_HD);
        let [r, g, b] = rgb(c, 63, 102, 240);
        assert!(r > 253.0 && g < 2.0 && b < 2.0, "{r} {g} {b}");
    }

    #[test]
    fn fit_letterboxes_and_pillarboxes() {
        assert_eq!(fit(1920.0, 1200.0, 16.0 / 9.0), (1920.0, 1080.0));
        assert_eq!(fit(1600.0, 900.0, 4.0 / 3.0), (1200.0, 900.0));
    }
}
