//! Writing formats: vertical layouts, and management data that names a format or none.

use marin_caption::{Decoder, Glyph, Screen, Size};

fn pes(data_group_id: u8, data: &[u8]) -> Vec<u8> {
    let mut v = vec![0x80, 0xFF, 0xF0, data_group_id << 2, 0x00, 0x00];
    v.extend((data.len() as u16).to_be_bytes());
    v.extend(data);
    v.extend([0x00, 0x00]);
    v
}

fn len24(n: usize) -> [u8; 3] {
    let [_, a, b, c] = (n as u32).to_be_bytes();
    [a, b, c]
}

fn statement(body: &[u8]) -> Vec<u8> {
    let mut data = vec![0x3F];
    data.extend(len24(body.len() + 5));
    data.extend([0x1F, 0x20]);
    data.extend(len24(body.len()));
    data.extend(body);
    pes(1, &data)
}

/// Management data listing jpn with the given `Format` field.
fn management(format: u8) -> Vec<u8> {
    pes(
        0,
        &[0x3F, 0x01, 0x10, b'j', b'p', b'n', format << 4, 0, 0, 0],
    )
}

/// The screen of `body` after management data with `format`.
fn screen(format: u8, body: &[u8]) -> Screen {
    let mut decoder = Decoder::new();
    decoder.decode(&management(format));
    let mut captions = decoder.decode(&statement(body));
    assert_eq!(captions.len(), 1);
    captions.remove(0).screen
}

fn places(s: &Screen) -> Vec<(char, u16, u16)> {
    s.runs
        .iter()
        .map(|r| match r.glyphs[..] {
            [Glyph::Char(c)] => (c, r.x, r.y),
            _ => panic!("one character per run in {r:?}"),
        })
        .collect()
}

const KAN: [u8; 2] = [0x34, 0x41]; // 漢
const JI: [u8; 2] = [0x3B, 0x7A]; // 字

#[test]
fn vertical_characters_run_down_a_column_and_lines_go_right_to_left() {
    // 漢 字 APR 漢, in Format 9 (SWF 8): 960x540 vertical.
    let s = screen(9, &[&KAN[..], &JI, &[0x0D], &KAN].concat());
    assert_eq!((s.plane.width, s.plane.height), (960, 540));
    // 36x36 characters, 12 dots between them and 24 between columns.
    let cell = Size {
        width: 60,
        height: 48,
    };
    assert!(s.runs.iter().all(|r| r.cell == cell));
    assert_eq!(
        places(&s),
        [('漢', 900, 0), ('字', 900, 48), ('漢', 840, 0)]
    );
    assert_eq!(s.text(), "漢字\n漢");
}

#[test]
fn a_full_column_wraps_to_the_next_one_on_the_left() {
    // Eleven 48-dot cells fit in 540 dots; RPC repeats 漢 twelve times.
    let s = screen(9, &[&[0x98, 0x4C][..], &KAN].concat());
    let at = places(&s);
    assert_eq!(at.len(), 12);
    assert_eq!(at[10], ('漢', 900, 480));
    assert_eq!(at[11], ('漢', 840, 0));
}

#[test]
fn positions_and_motions_follow_the_vertical_writing_direction() {
    // APS line 1 character 2, then APD (next line), then APB (back one character).
    let s = screen(
        9,
        &[&[0x1C, 0x41, 0x42][..], &KAN, &[0x0A], &JI, &[0x08], &KAN].concat(),
    );
    assert_eq!(places(&s), [('漢', 840, 96), ('漢', 780, 144)]);

    // ACPS 500;100 is the centre of the cell's top edge.
    let acps = [&[0x9B][..], b"500;100", &[0x20, 0x61], &KAN].concat();
    assert_eq!(places(&screen(9, &acps)), [('漢', 470, 100)]);

    // The first column hugs the right edge of the display area: SDF 300x400, SDP 100,50.
    let area = [
        &[0x9B][..],
        b"300;400",
        &[0x20, 0x56, 0x9B],
        b"100;50",
        &[0x20, 0x5F],
        &KAN,
    ]
    .concat();
    assert_eq!(places(&screen(9, &area)), [('漢', 340, 50)]);
}

#[test]
fn every_vertical_format_has_its_plane() {
    for (swf, width, height, first) in [
        (6u8, 1920, 1080, (1860, 0)),
        (8, 960, 540, (900, 0)),
        (10, 720, 480, (660, 0)),
    ] {
        let digits = swf.to_string();
        let body = [&[0x9B][..], digits.as_bytes(), &[0x20, 0x53], &KAN, &JI].concat();
        let s = screen(8, &body);
        assert_eq!(s.plane, Size { width, height }, "SWF {swf}");
        assert_eq!((s.runs[0].x, s.runs[0].y), first, "SWF {swf}");
        assert_eq!(s.runs[1].x, s.runs[0].x, "SWF {swf}");
        assert!(s.runs[1].y > 0, "SWF {swf}");
        assert_eq!(s.text(), "漢字", "SWF {swf}");
    }
}

#[test]
fn horizontal_formats_stay_horizontal() {
    // Format 8 is SWF 7; Format 0 names none, so the default applies.
    for format in [8, 0] {
        let s = screen(format, &[KAN, JI].concat());
        assert_eq!((s.plane.width, s.plane.height), (960, 540));
        assert_eq!(s.runs.len(), 1);
        let cell = Size {
            width: 40,
            height: 60,
        };
        assert_eq!(s.runs[0].cell, cell);
        assert_eq!(s.text(), "漢字");
    }
}
