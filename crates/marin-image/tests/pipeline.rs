use marin_core::{ColorInfo, ColorMatrix, ColorRange, Plane, Pts90k, VideoFrame};
use marin_image::{
    Error, ExifTime, MARIN_KEYWORD, Rect, RenderOptions, RgbImage, crop, encode_jpeg, encode_png,
    render, yuv_to_rgb,
};

const BT601_LIMITED: ColorInfo = ColorInfo {
    matrix: ColorMatrix::Bt601,
    range: ColorRange::Limited,
};
const BT709_FULL: ColorInfo = ColorInfo {
    matrix: ColorMatrix::Bt709,
    range: ColorRange::Full,
};

/// Planes filled by `f(plane, x, y)`.
fn frame(w: u32, h: u32, color: ColorInfo, f: impl Fn(usize, usize, usize) -> u8) -> VideoFrame {
    let plane = |i, pw: usize, ph: usize| {
        let data = (0..pw * ph).map(|n| f(i, n % pw, n / pw)).collect();
        Plane { data, stride: pw }
    };
    let (w_, h_) = (w as usize, h as usize);
    let (cw, ch) = (w_.div_ceil(2), h_.div_ceil(2));
    VideoFrame {
        pts: Pts90k::new(0),
        width: w,
        height: h,
        sar: (1, 1),
        color,
        planes: [plane(0, w_, h_), plane(1, cw, ch), plane(2, cw, ch)],
    }
}

fn flat(color: ColorInfo, yuv: [u8; 3]) -> VideoFrame {
    frame(16, 8, color, |i, _, _| yuv[i])
}

fn px(img: &RgbImage, x: u32, y: u32) -> [u8; 3] {
    let i = ((y * img.width + x) * 3) as usize;
    [img.data[i], img.data[i + 1], img.data[i + 2]]
}

fn assert_near(got: [u8; 3], want: [u8; 3], tol: u8) {
    let ok = got.iter().zip(want).all(|(g, w)| g.abs_diff(w) <= tol);
    assert!(ok, "got {got:?}, want {want:?} within {tol}");
}

#[test]
fn bt709_limited_maps_nominal_levels_to_full_rgb() {
    let rgb = |yuv| {
        px(
            &yuv_to_rgb(&flat(ColorInfo::BROADCAST_HD, yuv)).unwrap(),
            5,
            3,
        )
    };
    assert_eq!(rgb([235, 128, 128]), [255, 255, 255]);
    assert_eq!(rgb([16, 128, 128]), [0, 0, 0]);
    assert_eq!(rgb([126, 128, 128]), [128, 128, 128]);
    // 100% primaries as a BT.709 encoder writes them.
    assert_near(rgb([63, 102, 240]), [255, 0, 0], 1);
    assert_near(rgb([173, 42, 26]), [0, 255, 0], 1);
    assert_near(rgb([32, 240, 118]), [0, 0, 255], 1);
}

#[test]
fn bt601_and_full_range_use_their_own_coefficients() {
    let rgb = |c, yuv| px(&yuv_to_rgb(&flat(c, yuv)).unwrap(), 5, 3);
    let bt601_red = [81, 90, 240];
    assert_near(rgb(BT601_LIMITED, bt601_red), [255, 0, 0], 1);
    // The same code values read as BT.709 are a visibly different red.
    let as_709 = rgb(ColorInfo::BROADCAST_HD, bt601_red);
    assert!(
        as_709[1] >= 20,
        "BT.601 red decoded as BT.709 should gain green, got {as_709:?}"
    );

    assert_eq!(rgb(BT709_FULL, [255, 128, 128]), [255, 255, 255]);
    assert_eq!(rgb(BT709_FULL, [0, 128, 128]), [0, 0, 0]);
    assert_eq!(rgb(BT709_FULL, [100, 128, 128]), [100, 100, 100]);
}

#[test]
fn chroma_is_left_sited_horizontally() {
    // V steps from 128 to 240 at chroma column 4, which sits on luma column 8.
    let f = frame(32, 8, ColorInfo::BROADCAST_HD, |i, x, _| match i {
        0 => 126,
        2 if x >= 4 => 240,
        _ => 128,
    });
    let img = yuv_to_rgb(&f).unwrap();
    let grey = px(&img, 6, 4);
    assert_eq!(
        grey,
        [128, 128, 128],
        "luma column 6 sits on chroma column 3"
    );
    let step = px(&img, 8, 4);
    assert_eq!(
        step,
        px(&img, 20, 4),
        "luma column 8 sits exactly on the first stepped chroma sample"
    );
    // Column 7 is halfway, so it is neither end.
    let mid = px(&img, 7, 4)[0];
    assert!(
        mid > grey[0] && mid < step[0],
        "{mid} not between {} and {}",
        grey[0],
        step[0]
    );
}

#[test]
fn chroma_is_interstitial_vertically() {
    // U steps at chroma row 4, the boundary between luma rows 7 and 8: those rows mirror each other.
    let f = frame(8, 32, ColorInfo::BROADCAST_HD, |i, _, y| match i {
        0 => 126,
        1 if y >= 4 => 160,
        _ => 128,
    });
    let img = yuv_to_rgb(&f).unwrap();
    let (top, bottom) = (px(&img, 3, 0)[2] as i32, px(&img, 3, 31)[2] as i32);
    let (r7, r8) = (px(&img, 3, 7)[2] as i32, px(&img, 3, 8)[2] as i32);
    assert!(r7 > top && r8 < bottom && r7 < r8);
    assert!(
        ((r7 - top) - (bottom - r8)).abs() <= 1,
        "rows 7 ({r7}) and 8 ({r8}) are not symmetric about the edge"
    );
}

#[test]
fn odd_sizes_convert() {
    let img = yuv_to_rgb(&frame(7, 5, ColorInfo::BROADCAST_HD, |_, _, _| 128)).unwrap();
    assert_eq!((img.width, img.height, img.data.len()), (7, 5, 7 * 5 * 3));
}

#[test]
fn short_planes_are_rejected() {
    let mut f = flat(ColorInfo::BROADCAST_HD, [16, 128, 128]);
    f.planes[2].data.truncate(10);
    assert!(matches!(yuv_to_rgb(&f), Err(Error::Invalid(_))));
}

#[test]
fn isdb_hd_renders_at_display_size_and_crop_keeps_the_sar() {
    let mut f = frame(1440, 1080, ColorInfo::BROADCAST_HD, |i, x, _| {
        if i == 0 { (16 + x % 200) as u8 } else { 128 }
    });
    f.sar = (4, 3);
    let full = render(&f, &RenderOptions::default()).unwrap();
    assert_eq!((full.width, full.height), (1920, 1080));

    let crop = Some(Rect {
        x: 360,
        y: 270,
        width: 720,
        height: 540,
    });
    let cropped = render(&f, &RenderOptions { crop, size: None }).unwrap();
    assert_eq!((cropped.width, cropped.height), (960, 540));

    let thumb = render(
        &f,
        &RenderOptions {
            crop: None,
            size: Some((640, 360)),
        },
    )
    .unwrap();
    assert_eq!(
        (thumb.width, thumb.height, thumb.data.len()),
        (640, 360, 640 * 360 * 3)
    );
}

#[test]
fn crop_copies_the_rectangle_and_rejects_overflow() {
    let img = RgbImage {
        width: 4,
        height: 3,
        data: (0..36).collect(),
    };
    let c = crop(
        &img,
        Rect {
            x: 1,
            y: 1,
            width: 2,
            height: 2,
        },
    )
    .unwrap();
    assert_eq!(c.data, [15, 16, 17, 18, 19, 20, 27, 28, 29, 30, 31, 32]);
    let err = crop(
        &img,
        Rect {
            x: 3,
            y: 0,
            width: 2,
            height: 1,
        },
    );
    assert!(matches!(err, Err(Error::CropOutOfBounds { .. })));
    assert!(
        crop(
            &img,
            Rect {
                x: u32::MAX,
                y: 0,
                width: 2,
                height: 1
            }
        )
        .is_err()
    );
}

fn sample_image() -> RgbImage {
    let (w, h) = (64u32, 48u32);
    let data = (0..w * h)
        .flat_map(|i| [(i % w * 4) as u8, (i / w * 5) as u8, 90])
        .collect();
    RgbImage {
        width: w,
        height: h,
        data,
    }
}

#[test]
fn png_round_trips_pixels_and_marin_itxt() {
    let img = sample_image();
    let json = r#"{"service":"TEST MX1","pts":1234567,"title":"テスト"}"#;
    let bytes = encode_png(&img, json).unwrap();

    let mut reader = png::Decoder::new(std::io::Cursor::new(bytes))
        .read_info()
        .unwrap();
    let chunk = reader
        .info()
        .utf8_text
        .iter()
        .find(|c| c.keyword == MARIN_KEYWORD)
        .expect("marin iTXt chunk");
    assert_eq!(chunk.get_text().unwrap(), json);

    let mut buf = vec![0; reader.output_buffer_size().unwrap()];
    let frame = reader.next_frame(&mut buf).unwrap();
    assert_eq!(
        (frame.width, frame.height, frame.color_type),
        (64, 48, png::ColorType::Rgb)
    );
    assert_eq!(&buf[..frame.buffer_size()], &img.data[..]);
}

#[test]
fn jpeg_decodes_close_to_the_source() {
    let img = sample_image();
    let bytes = encode_jpeg(&img, 95, "{}", None).unwrap();
    let mut dec = zune_jpeg::JpegDecoder::new(std::io::Cursor::new(&bytes));
    let pixels = dec.decode().unwrap();
    let info = dec.info().unwrap();
    assert_eq!((info.width, info.height), (64, 48));
    let worst = pixels
        .iter()
        .zip(&img.data)
        .map(|(a, b)| a.abs_diff(*b))
        .max()
        .unwrap();
    assert!(worst <= 8, "worst channel error {worst}");
    assert!(
        encode_jpeg(&img, 30, "{}", None).unwrap().len() < bytes.len(),
        "lower quality should be smaller"
    );
}

/// The COM segments before the scan, in order.
fn jpeg_comments(bytes: &[u8]) -> Vec<&[u8]> {
    let mut comments = Vec::new();
    let mut at = 2;
    while bytes[at] == 0xFF && bytes[at + 1] != 0xDA {
        let len = u16::from_be_bytes([bytes[at + 2], bytes[at + 3]]) as usize;
        if bytes[at + 1] == 0xFE {
            comments.push(&bytes[at + 4..at + 2 + len]);
        }
        at += 2 + len;
    }
    comments
}

#[test]
fn jpeg_carries_the_metadata_as_a_comment_and_the_time_taken_as_exif() {
    let img = sample_image();
    let json = r#"{"service":"TEST MX1","title":"テスト"}"#;
    let taken = ExifTime {
        local: "2026:12:06 00:50:36",
        offset: "+09:00",
    };
    let bytes = encode_jpeg(&img, 95, json, Some(taken)).unwrap();

    assert_eq!(jpeg_comments(&bytes), [json.as_bytes()]);
    let mut dec = zune_jpeg::JpegDecoder::new(std::io::Cursor::new(&bytes));
    dec.decode().unwrap();
    let exif = dec.exif().expect("EXIF").clone();
    let text = String::from_utf8_lossy(&exif);
    assert!(text.contains("2026:12:06 00:50:36\0+09:00\0"), "{text:?}");

    let plain = encode_jpeg(&img, 95, json, None).unwrap();
    assert_eq!(jpeg_comments(&plain), [json.as_bytes()]);
    assert!(
        encode_jpeg(
            &img,
            95,
            json,
            Some(ExifTime {
                local: "2026-12-06",
                offset: "+09:00"
            })
        )
        .is_err()
    );
}
