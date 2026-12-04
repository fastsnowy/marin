//! Runs the capture pipeline on a raw yuv420p file and writes raw rgb24 (for PSNR against FFmpeg).
//! Usage: capture <in.yuv> <width> <height> <out.rgb> [--size WxH] [--matrix bt709|bt601]
//!        [--range tv|pc] [--sar N:D] [--png out.png --meta JSON] [--bench N]
//! Without --size the output is the display size (SAR 4:3 by default).

use std::time::{Duration, Instant};

use marin_core::{ColorInfo, ColorMatrix, ColorRange, Plane, Pts90k, VideoFrame};
use marin_image::{RenderOptions, encode_png, render, resize, yuv_to_rgb};

fn parse_pair(s: &str, sep: char) -> (u32, u32) {
    let (a, b) = s.split_once(sep).expect("pair");
    (a.parse().expect("number"), b.parse().expect("number"))
}

fn median(mut v: Vec<Duration>) -> Duration {
    v.sort();
    v[v.len() / 2]
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [input, w, h, output] = &args[..4] else {
        panic!("usage: capture <in.yuv> <w> <h> <out.rgb> [flags]")
    };
    let (w, h): (u32, u32) = (w.parse().unwrap(), h.parse().unwrap());
    let mut opts = RenderOptions::default();
    let mut color = ColorInfo::BROADCAST_HD;
    let (mut sar, mut png, mut meta, mut bench) = ((4, 3), None, String::from("{}"), 0);
    let mut flags = args[4..].iter();
    while let Some(flag) = flags.next() {
        let value = flags.next().expect("flag value");
        match flag.as_str() {
            "--size" => opts.size = Some(parse_pair(value, 'x')),
            "--sar" => sar = parse_pair(value, ':'),
            "--matrix" => {
                color.matrix = if value == "bt601" {
                    ColorMatrix::Bt601
                } else {
                    ColorMatrix::Bt709
                }
            }
            "--range" => {
                color.range = if value == "pc" {
                    ColorRange::Full
                } else {
                    ColorRange::Limited
                }
            }
            "--png" => png = Some(value.clone()),
            "--meta" => meta = value.clone(),
            "--bench" => bench = value.parse().unwrap(),
            _ => panic!("unknown flag {flag}"),
        }
    }

    let raw = std::fs::read(input).expect("read yuv");
    let (luma, chroma) = ((w * h) as usize, (w.div_ceil(2) * h.div_ceil(2)) as usize);
    assert_eq!(
        raw.len(),
        luma + 2 * chroma,
        "file is not one {w}x{h} yuv420p frame"
    );
    let plane = |range: std::ops::Range<usize>, stride| Plane {
        data: raw[range].to_vec(),
        stride,
    };
    let cw = w.div_ceil(2) as usize;
    let frame = VideoFrame {
        pts: Pts90k::new(0),
        width: w,
        height: h,
        sar,
        color,
        planes: [
            plane(0..luma, w as usize),
            plane(luma..luma + chroma, cw),
            plane(luma + chroma..raw.len(), cw),
        ],
    };

    let img = render(&frame, &opts).expect("render");
    std::fs::write(output, &img.data).expect("write rgb");
    if let Some(path) = &png {
        std::fs::write(path, encode_png(&img, &meta).expect("png")).expect("write png");
    }

    if bench > 0 {
        let (mut convert, mut scale, mut encode) = (vec![], vec![], vec![]);
        for _ in 0..bench {
            let t = Instant::now();
            let rgb = yuv_to_rgb(&frame).unwrap();
            convert.push(t.elapsed());
            let t = Instant::now();
            let out = resize(&rgb, img.width, img.height).unwrap();
            scale.push(t.elapsed());
            let t = Instant::now();
            std::hint::black_box(encode_png(&out, &meta).unwrap());
            encode.push(t.elapsed());
        }
        println!(
            "timing (median of {bench}, {w}x{h} -> {}x{}): yuv_to_rgb {:?}, resize {:?}, png {:?}",
            img.width,
            img.height,
            median(convert),
            median(scale),
            median(encode)
        );
    }
}
