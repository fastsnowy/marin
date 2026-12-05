//! Decoder behaviour on hand-built caption PES payloads. Byte values follow ARIB STD-B24: the
//! framing in Volume 1 Part 3 Chapter 9, the 8-unit code in Part 2 Chapter 7.

use std::sync::Arc;

use marin_caption::{Caption, Decoder, Drcs, Glyph, Language, Rgba, Screen, Size};

const WHITE: Rgba = Rgba {
    r: 255,
    g: 255,
    b: 255,
    a: 255,
};
const RED: Rgba = Rgba {
    r: 255,
    g: 0,
    b: 0,
    a: 255,
};
const BLACK: Rgba = Rgba {
    r: 0,
    g: 0,
    b: 0,
    a: 255,
};
const TRANSPARENT: Rgba = Rgba {
    r: 0,
    g: 0,
    b: 0,
    a: 0,
};

/// Synchronized PES data (data_identifier 0x80, private_stream_id 0xFF, no private data bytes)
/// around one data group. CRC_16 is left zero; the decoder does not check it.
fn pes(data_group_id: u8, data: &[u8]) -> Vec<u8> {
    let mut v = vec![0x80, 0xFF, 0xF0, data_group_id << 2, 0x00, 0x00];
    v.extend((data.len() as u16).to_be_bytes());
    v.extend(data);
    v.extend([0x00, 0x00]);
    v
}

/// Caption statement data (TMD 00) for a language tag, group A.
fn statement(tag: u8, units: &[Vec<u8>]) -> Vec<u8> {
    let units = units.concat();
    let mut data = vec![0x3F];
    data.extend(&(units.len() as u32).to_be_bytes()[1..]);
    data.extend(units);
    pes(tag + 1, &data)
}

fn unit(parameter: u8, data: &[u8]) -> Vec<u8> {
    let mut v = vec![0x1F, parameter];
    v.extend(&(data.len() as u32).to_be_bytes()[1..]);
    v.extend(data);
    v
}

fn body(bytes: &[u8]) -> Vec<u8> {
    unit(0x20, bytes)
}

/// Management data (group 0 for A, 1 for B) listing jpn as tag 0 and eng as tag 1, both
/// 960x540 horizontal (Format 1000), with `tcs` for eng.
fn management(group: u8, eng_tcs: u8, units: &[Vec<u8>]) -> Vec<u8> {
    let units = units.concat();
    let mut data = vec![0x3F, 0x02];
    data.extend([0x10, b'j', b'p', b'n', 0x80]);
    data.extend([0x30, b'e', b'n', b'g', 0x80 | eng_tcs << 2]);
    data.extend(&(units.len() as u32).to_be_bytes()[1..]);
    data.extend(units);
    pes(group << 5, &data)
}

fn screen(decoder: &mut Decoder, payload: &[u8]) -> Screen {
    let captions = decoder.decode(payload);
    assert_eq!(captions.len(), 1, "one caption from {payload:02X?}");
    captions.into_iter().next().unwrap().screen
}

fn text_of(bytes: &[u8]) -> String {
    screen(&mut Decoder::new(), &statement(0, &[body(bytes)])).text()
}

#[test]
fn management_data_lists_its_languages_and_shows_nothing() {
    let payload = [
        0x80, 0xFF, 0xF0, // synchronized PES, private_stream_id, no private data bytes
        0x00, 0x00, 0x00, // data_group_id 0 (management, group A), link numbers
        0x00, 0x0F, // data_group_size
        0x3F, // TMD 00
        0x02, // num_languages
        0x10, b'j', b'p', b'n', 0x80, // tag 0, DMF 0000, Format 1000, TCS 00
        0x30, b'e', b'n', b'g', 0x80, // tag 1
        0x00, 0x00, 0x00, // data_unit_loop_length
        0x00, 0x00, // CRC_16
    ];
    let mut decoder = Decoder::new();
    assert!(decoder.decode(&payload).is_empty());
    assert_eq!(
        decoder.languages(),
        [
            Language {
                tag: 0,
                code: *b"jpn"
            },
            Language {
                tag: 1,
                code: *b"eng"
            },
        ]
    );
}

#[test]
fn a_statement_shows_kanji_in_the_first_cell_of_the_default_format() {
    let payload = [
        0x80, 0xFF, 0xF0, // synchronized PES
        0x04, 0x00, 0x00, // data_group_id 1 (statement for language tag 0, group A)
        0x00, 0x0D, // data_group_size
        0x3F, // TMD 00
        0x00, 0x00, 0x09, // data_unit_loop_length
        0x1F, 0x20, 0x00, 0x00, 0x04, // statement body data unit, 4 bytes
        0x34, 0x41, 0x3B,
        0x7A, // 漢 (row 20 cell 33), 字 (row 27 cell 90) in G0 kanji via GL
        0x00, 0x00, // CRC_16
    ];
    let captions = Decoder::new().decode(&payload);
    let [Caption { language, screen }] = captions.as_slice() else {
        panic!("one caption, got {captions:?}");
    };
    assert_eq!(*language, 0);
    assert_eq!(screen.text(), "漢字");
    assert_eq!(
        screen.plane,
        Size {
            width: 960,
            height: 540
        }
    );
    // 960x540 horizontal: 36x36 characters, 4 dots horizontal and 24 vertical spacing.
    let run = &screen.runs[0];
    assert_eq!((run.x, run.y), (0, 0));
    assert_eq!(
        (run.cell, run.glyph),
        (
            Size {
                width: 40,
                height: 60
            },
            Size {
                width: 36,
                height: 36
            }
        )
    );
    assert_eq!((run.fg, run.bg), (WHITE, TRANSPARENT));
}

#[test]
fn hiragana_katakana_and_alphanumerics_decode_through_their_sets() {
    let text = text_of(&[
        0xA2, 0xA4, // あ い: G2 hiragana is invoked into GR from the start
        0x1B, 0x29, 0x31, // ESC ) 1: katakana to G1
        0x0E, // LS1
        0x2B, // カ
        0x1B, 0x29, 0x4A, // ESC ) J: alphanumerics to G1
        0x41, 0x42, 0x31, // A B 1
        0x1B, 0x7E, // LS1R
        0xA1, // ! through GR
    ]);
    assert_eq!(text, "あいカAB1!");
}

#[test]
fn additional_symbols_map_to_their_unicode_characters() {
    // Row 90 cell 54 is [字], row 93 cell 90 is ♬.
    assert_eq!(text_of(&[0x7A, 0x56, 0x7D, 0x7A]), "\u{1F211}\u{266C}");
    // Through the additional symbol set designated as G0 (ESC $ ; ).
    assert_eq!(text_of(&[0x1B, 0x24, 0x3B, 0x7A, 0x56]), "\u{1F211}");
}

#[test]
fn a_macro_redesignates_the_sets() {
    // SS3 invokes G3, the macro set, for one code; default macro 0x6E puts katakana in G0 and
    // alphanumerics in G2, then LS0 and LS2R.
    assert_eq!(text_of(&[0x1D, 0x6E, 0x2B, 0xC1]), "カA");
}

#[test]
fn aps_acps_and_the_display_area_place_characters() {
    let s = screen(
        &mut Decoder::new(),
        &statement(0, &[body(&[0x1C, 0x41, 0x42, 0x34, 0x41])]),
    );
    // APS row 1 column 2: two 40-dot cells in, one 60-dot row down.
    assert_eq!((s.runs[0].x, s.runs[0].y), (80, 60));

    let s = screen(
        &mut Decoder::new(),
        &statement(
            0,
            &[body(&[
                0x9B, b'6', b'2', b'0', b';', b'4', b'8', b'0', 0x20, 0x56, // SDF 620x480
                0x9B, b'1', b'7', b'0', b';', b'3', b'0', 0x20, 0x5F, // SDP 170,30
                0x1C, 0x40, 0x40, 0x34, 0x41, // APS 0,0 漢
                0x9B, b'2', b'0', b'0', b';', b'3', b'0', b'0', 0x20, 0x61, // ACPS 200,300
                0x3B, 0x7A, // 字
            ])],
        ),
    );
    assert_eq!((s.runs[0].x, s.runs[0].y), (170, 30));
    // The active position is the lower left of the cell.
    assert_eq!((s.runs[1].x, s.runs[1].y), (200, 240));
    assert_eq!(s.text(), "漢\n字");
}

#[test]
fn apr_starts_the_next_row() {
    let s = screen(
        &mut Decoder::new(),
        &statement(0, &[body(&[0x34, 0x41, 0x0D, 0x3B, 0x7A])]),
    );
    assert_eq!(s.text(), "漢\n字");
    assert_eq!((s.runs[1].x, s.runs[1].y), (0, 60));
}

#[test]
fn colour_controls_set_foreground_and_background() {
    let s = screen(
        &mut Decoder::new(),
        &statement(
            0,
            &[body(&[
                0x81, 0x34, 0x41, // RDF 漢
                0x90, 0x50, 0x3B, 0x7A, // COL 05/0 (background CLUT 0) 字
            ])],
        ),
    );
    assert_eq!(s.runs.len(), 2);
    assert_eq!((s.runs[0].fg, s.runs[0].bg), (RED, TRANSPARENT));
    assert_eq!((s.runs[1].fg, s.runs[1].bg), (RED, BLACK));
    assert_eq!(s.runs[1].x, 40);
}

#[test]
fn size_controls_scale_cells_and_glyphs() {
    let s = screen(
        &mut Decoder::new(),
        &statement(
            0,
            &[body(&[
                0x0E, 0x89, 0x41, 0x20, // LS1, MSZ, A, SP
                0x88, 0x42, // SSZ, B
                0x8A, 0x20, // NSZ, SP
            ])],
        ),
    );
    let shape = |i: usize| {
        let r = &s.runs[i];
        (
            r.x,
            r.y,
            r.cell.width,
            r.cell.height,
            r.glyph.width,
            r.glyph.height,
        )
    };
    assert_eq!(shape(0), (0, 0, 20, 60, 18, 36));
    assert_eq!(shape(1), (40, 30, 20, 30, 18, 18));
    assert_eq!(shape(2), (60, 0, 40, 60, 36, 36));
    // SP is a half-width space at middle size and an ideographic space otherwise. The small B
    // sits on the same baseline, so it shares the row.
    assert_eq!(s.text(), "A B\u{3000}");
}

#[test]
fn rpc_repeats_the_next_character() {
    assert_eq!(text_of(&[0x98, 0x43, 0x34, 0x41, 0x3B, 0x7A]), "漢漢漢字");
}

#[test]
fn cs_clears_the_screen_and_returns_to_the_first_cell() {
    let mut decoder = Decoder::new();
    screen(
        &mut decoder,
        &statement(0, &[body(&[0x1C, 0x43, 0x43, 0x34, 0x41])]),
    );
    let cleared = screen(&mut decoder, &statement(0, &[body(&[0x0C])]));
    assert!(cleared.runs.is_empty());
    assert_eq!(cleared.text(), "");
    let again = screen(&mut decoder, &statement(0, &[body(&[0x0C, 0x3B, 0x7A])]));
    assert_eq!((again.runs[0].x, again.runs[0].y), (0, 0));
    assert_eq!(again.text(), "字");
}

#[test]
fn each_language_keeps_its_own_screen() {
    let mut decoder = Decoder::new();
    decoder.decode(&management(0, 0, &[]));
    screen(&mut decoder, &statement(0, &[body(&[0x34, 0x41])]));
    let captions = decoder.decode(&statement(1, &[body(&[0x0E, 0x48, 0x69])]));
    assert_eq!(captions.len(), 1);
    assert_eq!(captions[0].language, 1);
    assert_eq!(captions[0].screen.text(), "Hi");
    // A statement without CS writes on after what the language already shows.
    let jpn = screen(&mut decoder, &statement(0, &[body(&[0x3B, 0x7A])]));
    assert_eq!(jpn.text(), "漢字");
}

/// A 1-byte DRCS data unit defining DRCS-1 code 0x21 as a 4x2 four-level pattern
/// (mode 0001, depth 2): pixel values 0 1 2 3 / 3 2 1 0, two bits each.
fn drcs_unit() -> Vec<u8> {
    unit(
        0x30,
        &[
            0x01, // NumberOfCode
            0x41,
            0x21, // CharacterCode: DRCS-1 (F 04/1), code 02/1
            0x01, // NumberOfFont
            0x01, // fontId 0, mode 0001
            0x02,
            0x04,
            0x02, // depth (4 levels), width, height
            0b0001_1011,
            0b1110_0100,
        ],
    )
}

/// ESC ) SP A puts DRCS-1 in G1; LS1 invokes it; 02/1 is the defined code.
const DRCS_1_CODE_21: [u8; 6] = [0x1B, 0x29, 0x20, 0x41, 0x0E, 0x21];

#[test]
fn drcs_patterns_decode_to_alpha_and_show_as_bitmaps() {
    let s = screen(
        &mut Decoder::new(),
        &statement(0, &[drcs_unit(), body(&DRCS_1_CODE_21)]),
    );
    assert_eq!(
        s.runs[0].glyphs,
        [Glyph::Drcs(Arc::new(Drcs {
            width: 4,
            height: 2,
            alpha: vec![0, 85, 170, 255, 255, 170, 85, 0],
        }))]
    );
    assert_eq!(s.text(), "\u{3013}");
}

#[test]
fn two_byte_drcs_and_two_level_patterns_decode() {
    let define = unit(
        0x31,
        &[
            0x01,
            0x21,
            0x21,
            0x01, // one code, 02/1 02/1, one font
            0x00,
            0x00,
            0x08,
            0x01, // mode 0000, depth 0 (2 levels), 8x1
            0b1010_0101,
        ],
    );
    // ESC $ ( SP @ puts DRCS-0 in G0.
    let use_it = body(&[0x1B, 0x24, 0x28, 0x20, 0x40, 0x21, 0x21]);
    let s = screen(&mut Decoder::new(), &statement(0, &[define, use_it]));
    let Glyph::Drcs(d) = &s.runs[0].glyphs[0] else {
        panic!("a DRCS glyph, got {:?}", s.runs[0].glyphs);
    };
    assert_eq!(d.alpha, [255, 0, 255, 0, 0, 255, 0, 255]);
}

#[test]
fn drcs_patterns_last_until_management_switches_groups() {
    let mut decoder = Decoder::new();
    decoder.decode(&management(0, 0, &[]));
    decoder.decode(&statement(0, &[drcs_unit()]));
    let used = screen(&mut decoder, &statement(0, &[body(&DRCS_1_CODE_21)]));
    assert!(matches!(used.runs[0].glyphs[0], Glyph::Drcs(_)));

    // Group A again is a repeat.
    decoder.decode(&management(0, 0, &[]));
    let repeat = screen(
        &mut decoder,
        &statement(0, &[body(&[0x0C]), body(&DRCS_1_CODE_21)]),
    );
    assert!(matches!(repeat.runs[0].glyphs[0], Glyph::Drcs(_)));

    // Group B starts a new caption set without the old patterns.
    decoder.decode(&management(1, 0, &[]));
    let switched = screen(&mut decoder, &statement(0, &[body(&DRCS_1_CODE_21)]));
    assert_eq!(switched.runs[0].glyphs, [Glyph::Char('\u{3013}')]);
}

#[test]
fn an_undefined_drcs_code_shows_a_geta_mark() {
    // ESC ) SP B: DRCS-2, which nothing defined.
    assert_eq!(text_of(&[0x1B, 0x29, 0x20, 0x42, 0x0E, 0x21]), "\u{3013}");
}

#[test]
fn swf_changes_the_plane() {
    let s = screen(
        &mut Decoder::new(),
        &statement(0, &[body(&[0x9B, b'9', 0x20, 0x53, 0x34, 0x41])]),
    );
    assert_eq!(
        s.plane,
        Size {
            width: 720,
            height: 480
        }
    );
    assert_eq!(s.runs[0].cell.height, 52);
}

#[test]
fn statements_of_a_ucs_language_are_skipped() {
    let mut decoder = Decoder::new();
    decoder.decode(&management(0, 1, &[]));
    assert!(
        decoder
            .decode(&statement(1, &[body(&[0x0E, 0x48])]))
            .is_empty()
    );
}

#[test]
fn a_malformed_control_ends_the_unit_but_keeps_what_was_written() {
    // CSI 04/1 is not a parameter, separator or 02/0.
    assert_eq!(text_of(&[0x34, 0x41, 0x9B, 0x41, 0x3B, 0x7A]), "漢");
    // A kanji code cut in half.
    assert_eq!(text_of(&[0x34, 0x41, 0x3B]), "漢");
}

#[test]
fn malformed_payloads_yield_nothing() {
    let mut decoder = Decoder::new();
    let good = statement(0, &[body(&[0x34, 0x41])]);
    let mut wrong_identifier = good.clone();
    wrong_identifier[0] = 0x81;
    assert!(decoder.decode(&wrong_identifier).is_empty());
    let mut wrong_stream = good.clone();
    wrong_stream[1] = 0x00;
    assert!(decoder.decode(&wrong_stream).is_empty());
    // data_group_size past the end.
    for cut in 0..good.len() - 2 {
        assert!(decoder.decode(&good[..cut]).is_empty(), "cut at {cut}");
    }
    assert!(decoder.decode(&[]).is_empty());
}

#[test]
fn random_bytes_never_panic() {
    let mut seed = 0x2545_F491_4F6C_DD1Du64;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let mut decoder = Decoder::new();
    for round in 0..20_000 {
        let len = (next() % 300) as usize;
        let bytes: Vec<u8> = (0..len).map(|_| next() as u8).collect();
        // Raw bytes, then the same bytes as a statement body, DRCS unit or management unit, so
        // the inner layers see garbage too.
        let payload = match round % 4 {
            0 => bytes,
            1 => statement((next() % 8) as u8, &[body(&bytes)]),
            2 => statement(
                0,
                &[unit(0x30 | (round as u8 & 1), &bytes), body(&[0x0E, 0x21])],
            ),
            _ => management((round / 4 % 2) as u8, 0, &[unit(0x30, &bytes)]),
        };
        for caption in decoder.decode(&payload) {
            caption.screen.text();
        }
    }
}
