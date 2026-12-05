//! Writes a copy of a TS with ARIB component tags and a caption stream, so the player's caption
//! and track handling can be tested without broadcast data.
//!
//! cargo run -p marin-caption --example inject_captions -- IN OUT [--late-pid PID:SECS]
//!
//! The caption stream (PID 0x130) carries management data for jpn and eng and, every 2 s, a
//! statement per language cycling through four screens: kanji, kana and alphanumerics; a white
//! and a yellow row; small text with a DRCS note; and a clear. `--late-pid` leaves that stream
//! out of the PMT until SECS after the first picture, then sends a new PMT version listing it.
//! The output is read back and its captions decoded; any mismatch fails the run.

use std::process::ExitCode;

use marin_caption::{Decoder, Glyph};
use marin_core::Pts90k;
use marin_ts::fixture::{arib_pmt, first_pmt, insert_pes, private_pes, replace_pmt};
use marin_ts::{PACKET_LEN, Packet, Pid, TsEvent, TsParser};

const CAPTION: Pid = Pid::new(0x130);
const PERIOD_SECS: f64 = 2.0;
const FIRST_SECS: f64 = 0.5;
const JPN: u8 = 0;
const ENG: u8 = 1;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (input, output, late) = match args.as_slice() {
        [i, o] => (i, o, None),
        [i, o, flag, value] if flag == "--late-pid" => match parse_late(value) {
            Some(late) => (i, o, Some(late)),
            None => return usage(),
        },
        _ => return usage(),
    };
    match run(input, output, late) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("inject_captions: {e}");
            ExitCode::FAILURE
        }
    }
}

fn usage() -> ExitCode {
    eprintln!("usage: inject_captions IN OUT [--late-pid PID:SECS]");
    ExitCode::FAILURE
}

fn parse_late(value: &str) -> Option<(Pid, f64)> {
    let (pid, secs) = value.split_once(':')?;
    let pid = match pid.strip_prefix("0x") {
        Some(hex) => u16::from_str_radix(hex, 16).ok()?,
        None => pid.parse().ok()?,
    };
    Some((Pid::new(pid), secs.parse().ok()?))
}

type Error = Box<dyn std::error::Error>;

fn run(input: &str, output: &str, late: Option<(Pid, f64)>) -> Result<(), Error> {
    let ts = std::fs::read(input)?;
    let events = parse(&ts);
    let video = events
        .iter()
        .find_map(|e| match e {
            TsEvent::Pmt(pmt) => pmt.video_pid(),
            _ => None,
        })
        .ok_or("no video stream in the PMT")?;
    let video_pts: Vec<Pts90k> = events
        .iter()
        .filter_map(|e| match e {
            TsEvent::Pes(p) if p.pid == video => p.pts,
            _ => None,
        })
        .collect();
    let first = *video_pts.first().ok_or("no video PTS")?;
    let span = video_pts.iter().map(|p| p.since(first)).max().unwrap_or(0);
    let at = |secs: f64| first.add_ticks((secs * Pts90k::HZ as f64) as i64);

    let (pmt_pid, section) = first_pmt(&ts).ok_or("no PMT")?;
    let version = section[5] >> 1 & 0x1F;
    let versions = match late {
        None => vec![(
            first,
            arib_pmt(&section, CAPTION, &[], version).ok_or("bad PMT")?,
        )],
        Some((pid, secs)) => vec![
            (
                first,
                arib_pmt(&section, CAPTION, &[pid], version).ok_or("bad PMT")?,
            ),
            (
                at(secs),
                arib_pmt(&section, CAPTION, &[], version + 1).ok_or("bad PMT")?,
            ),
        ],
    };

    let mut pes = Vec::new();
    let mut expected = Vec::new();
    for slot in 0.. {
        let pts = at(FIRST_SECS + slot as f64 * PERIOD_SECS);
        if pts.since(first) > span {
            break;
        }
        pes.push((pts, private_pes(pts, &management())));
        for language in [JPN, ENG] {
            let (payload, text, drcs) = statement(language, slot);
            pes.push((pts, private_pes(pts, &payload)));
            expected.push(Expected {
                pts,
                language,
                text,
                drcs,
            });
        }
    }

    let out = replace_pmt(&ts, pmt_pid, &versions).ok_or("fewer than two PCRs")?;
    let out = insert_pes(&out, CAPTION, &pes).ok_or("fewer than two PCRs")?;
    std::fs::write(output, &out)?;
    check(&out, &expected)?;
    println!(
        "{output}: {} caption statements on PID 0x{:04X} from PTS {}",
        expected.len(),
        CAPTION.value(),
        first.ticks()
    );
    Ok(())
}

struct Expected {
    pts: Pts90k,
    language: u8,
    text: &'static str,
    drcs: bool,
}

/// Reads the written stream back: prints each PMT version, decodes every caption PES, and
/// compares the screens with what was sent.
fn check(ts: &[u8], expected: &[Expected]) -> Result<(), Error> {
    for event in parse(ts) {
        if let TsEvent::Pmt(pmt) = event {
            let streams: Vec<String> = pmt
                .streams
                .iter()
                .map(|s| format!("0x{:04X}/{:02X?}", s.pid.value(), s.component_tag))
                .collect();
            println!("PMT: {}", streams.join(" "));
        }
    }
    let mut decoder = Decoder::new();
    let mut got = Vec::new();
    for (pts, payload) in caption_pes(ts) {
        for caption in decoder.decode(&payload) {
            let drcs = caption
                .screen
                .runs
                .iter()
                .flat_map(|r| &r.glyphs)
                .any(|g| matches!(g, Glyph::Drcs(d) if (d.width, d.height) == (36, 36)));
            let text = caption.screen.text();
            println!(
                "{:>10} {} {:?}",
                pts.ticks(),
                ["jpn", "eng"][usize::from(caption.language)],
                text
            );
            got.push((pts, caption.language, text, drcs));
        }
    }
    let codes: Vec<&[u8; 3]> = decoder.languages().iter().map(|l| &l.code).collect();
    if codes != [b"jpn", b"eng"] {
        return Err(format!("management data decoded as {codes:?}").into());
    }
    let want: Vec<_> = expected
        .iter()
        .map(|e| (e.pts, e.language, e.text.to_string(), e.drcs))
        .collect();
    if got != want {
        return Err("decoded captions differ from the ones sent".into());
    }
    Ok(())
}

/// Each caption PES on the caption PID: its PTS and its payload from data_identifier on.
fn caption_pes(ts: &[u8]) -> Vec<(Pts90k, Vec<u8>)> {
    let mut whole: Vec<Vec<u8>> = Vec::new();
    for p in ts
        .as_chunks::<PACKET_LEN>()
        .0
        .iter()
        .filter_map(Packet::parse)
    {
        if p.pid != CAPTION {
            continue;
        }
        if p.payload_unit_start {
            whole.push(Vec::new());
        }
        if let Some(pes) = whole.last_mut() {
            pes.extend_from_slice(p.payload);
        }
    }
    whole
        .into_iter()
        .filter_map(|pes| {
            let t = pes.get(9..14)?;
            let pts = u64::from(t[0] >> 1 & 0x07) << 30
                | u64::from(t[1]) << 22
                | u64::from(t[2] >> 1) << 15
                | u64::from(t[3]) << 7
                | u64::from(t[4] >> 1);
            let payload = pes.get(9 + usize::from(*pes.get(8)?)..)?.to_vec();
            Some((Pts90k::new(pts), payload))
        })
        .collect()
}

fn parse(ts: &[u8]) -> Vec<TsEvent> {
    let mut events = Vec::new();
    TsParser::new().feed(ts, &mut events);
    events
}

/// PES data around one caption data group (ARIB STD-B24 Volume 1 Part 3 Chapter 9).
fn data_group(id: u8, data: &[u8]) -> Vec<u8> {
    let mut group = vec![id << 2, 0x00, 0x00];
    group.extend((data.len() as u16).to_be_bytes());
    group.extend(data);
    group.extend(crc16(&group).to_be_bytes());
    [&[0x80, 0xFF, 0xF0][..], &group].concat()
}

/// CRC_16 as CRC-16/CCITT with a zero initial value, the reading of ARIB STD-B24 this fixture
/// assumes. marin-caption does not check it.
fn crc16(data: &[u8]) -> u16 {
    data.iter().fold(0u16, |crc, &b| {
        (0..8).fold(crc ^ u16::from(b) << 8, |c, _| {
            if c & 0x8000 != 0 {
                c << 1 ^ 0x1021
            } else {
                c << 1
            }
        })
    })
}

fn data_unit(parameter: u8, data: &[u8]) -> Vec<u8> {
    let mut unit = vec![0x1F, parameter];
    unit.extend(&(data.len() as u32).to_be_bytes()[1..]);
    unit.extend(data);
    unit
}

/// Free-running data (TMD 00) followed by the data unit loop.
fn with_units(prefix: &[u8], units: &[u8]) -> Vec<u8> {
    let mut data = vec![0x3F];
    data.extend(prefix);
    data.extend(&(units.len() as u32).to_be_bytes()[1..]);
    data.extend(units);
    data
}

/// Caption management data, group A: jpn as tag 0 and eng as tag 1, both shown automatically,
/// 960x540 horizontal (Format 1000) in the 8-unit code.
fn management() -> Vec<u8> {
    let languages = [
        &[0x02][..],
        &[0x10, b'j', b'p', b'n', 0x80],
        &[0x30, b'e', b'n', b'g', 0x80],
    ]
    .concat();
    data_group(0x00, &with_units(&languages, &[]))
}

/// The statement for a language in a slot: its PES payload, the text the screen should then
/// show, and whether it shows the DRCS note.
fn statement(language: u8, slot: usize) -> (Vec<u8>, &'static str, bool) {
    let mut b = Body::default();
    b.bytes.push(CS);
    b.layout();
    let mut units = Vec::new();
    let (text, drcs) = match (language, slot % 4) {
        (JPN, 0) => {
            b.aps(7, 2);
            b.text("字幕テスト　漢字とカナ");
            b.bytes.push(MSZ);
            b.text(" ABC 123");
            ("字幕テスト　漢字とカナ ABC 123", false)
        }
        (ENG, 0) => {
            b.aps(7, 2);
            b.bytes.push(MSZ);
            b.text("Caption test ABC 123");
            ("Caption test ABC 123", false)
        }
        (JPN, 1) => {
            b.aps(6, 2);
            b.text("一行目は白");
            b.bytes.push(YLF);
            b.aps(7, 2);
            b.text("二行目は黄色");
            ("一行目は白\n二行目は黄色", false)
        }
        (ENG, 1) => {
            b.bytes.push(MSZ);
            b.aps(6, 4);
            b.text("Line one is white");
            b.bytes.push(YLF);
            b.aps(7, 4);
            b.text("Line two is yellow");
            ("Line one is white\nLine two is yellow", false)
        }
        (JPN, 2) => {
            units.extend(note_drcs());
            b.aps(7, 2);
            b.drcs_note();
            b.text("音楽");
            b.bytes.push(SSZ);
            b.text("ちいさなじ");
            ("〓音楽ちいさなじ", true)
        }
        (ENG, 2) => {
            units.extend(note_drcs());
            b.aps(7, 2);
            b.drcs_note();
            b.bytes.push(MSZ);
            b.text("Music ");
            b.bytes.push(SSZ);
            b.text("small");
            ("〓Music small", true)
        }
        _ => ("", false),
    };
    if !text.is_empty() {
        units.extend(data_unit(0x20, &b.bytes));
    } else {
        units.extend(data_unit(0x20, &[CS]));
    }
    (
        data_group(language + 1, &with_units(&[], &units)),
        text,
        drcs,
    )
}

const CS: u8 = 0x0C;
const LS0: u8 = 0x0F;
const LS1: u8 = 0x0E;
const APS: u8 = 0x1C;
const YLF: u8 = 0x83;
const SSZ: u8 = 0x88;
const MSZ: u8 = 0x89;
const CSI: u8 = 0x9B;

/// A statement body in the 8-unit code, starting from the initial state each body data unit
/// gets: G0 kanji and G1 alphanumerics, GL on G0, GR on G2 hiragana.
#[derive(Default)]
struct Body {
    bytes: Vec<u8>,
    /// Whether GL is on G1.
    gl_g1: bool,
}

impl Body {
    /// SWF 7 (960x540 horizontal), SDF 960x540, SDP 0,0, SSM 36x36, SHS 4, SVS 24.
    fn layout(&mut self) {
        for (params, f) in [
            ("7", b'S'),
            ("960;540", b'V'),
            ("0;0", b'_'),
            ("36;36", b'W'),
            ("4", b'X'),
            ("24", b'Y'),
        ] {
            self.bytes.push(CSI);
            self.bytes.extend(params.bytes());
            self.bytes.extend([0x20, f]);
        }
    }

    fn aps(&mut self, row: u8, col: u8) {
        self.bytes.extend([APS, 0x40 | row, 0x40 | col]);
    }

    fn text(&mut self, s: &str) {
        for c in s.chars() {
            match c {
                ' ' => self.bytes.push(0x20),
                '!'..='~' => {
                    self.shift(true);
                    self.bytes.push(c as u8);
                }
                'ぁ'..='ん' => self
                    .bytes
                    .push((c as u32 - 'ぁ' as u32 + 0x21) as u8 | 0x80),
                _ => {
                    let mut utf8 = [0; 4];
                    let (euc, _, unmappable) = encoding_rs::EUC_JP.encode(c.encode_utf8(&mut utf8));
                    assert!(!unmappable && euc.len() == 2, "{c} is not in JIS X 0208");
                    self.shift(false);
                    self.bytes.extend([euc[0] & 0x7F, euc[1] & 0x7F]);
                }
            }
        }
    }

    /// DRCS-1 code 02/1, the note [`note_drcs`] defines, through G1.
    fn drcs_note(&mut self) {
        self.bytes.extend([0x1B, 0x29, 0x20, 0x41]);
        self.shift(true);
        self.bytes.push(0x21);
        self.bytes.extend([0x1B, 0x29, 0x4A]);
    }

    fn shift(&mut self, g1: bool) {
        if self.gl_g1 != g1 {
            self.bytes.push(if g1 { LS1 } else { LS0 });
            self.gl_g1 = g1;
        }
    }
}

/// A 1-byte DRCS data unit defining DRCS-1 code 02/1 as a 36x36 four-level eighth note.
fn note_drcs() -> Vec<u8> {
    const SIZE: usize = 36;
    const SUB: usize = 4;
    let inside = |x: f64, y: f64| {
        let head = ((x - 13.0) / 7.5).powi(2) + ((y - 27.0) / 5.5).powi(2) <= 1.0;
        let stem = (18.5..21.0).contains(&x) && (5.0..27.0).contains(&y);
        // The flag: a band from the top of the stem down to the right.
        let along = (x - 20.0) * 0.7 + (y - 5.0) * 0.7;
        let across = (x - 20.0) * 0.7 - (y - 5.0) * 0.7;
        let flag = (0.0..11.0).contains(&along) && (-0.5..2.5).contains(&across);
        head || stem || flag
    };
    let mut pixels = Vec::with_capacity(SIZE * SIZE);
    for y in 0..SIZE {
        for x in 0..SIZE {
            let covered = (0..SUB * SUB)
                .filter(|i| {
                    let sx = x as f64 + (i % SUB) as f64 / SUB as f64;
                    let sy = y as f64 + (i / SUB) as f64 / SUB as f64;
                    inside(sx, sy)
                })
                .count();
            pixels.push(((covered * 3 + SUB * SUB / 2) / (SUB * SUB)) as u8);
        }
    }
    let mut data = vec![
        0x01, // NumberOfCode
        0x41, 0x21, // DRCS-1, code 02/1
        0x01, // NumberOfFont
        0x01, // fontId 0, mode 0001 (multi-level)
        0x02, SIZE as u8, SIZE as u8, // depth (4 levels), width, height
    ];
    data.extend(
        pixels
            .chunks(4)
            .map(|four| four.iter().fold(0u8, |byte, &p| byte << 2 | p)),
    );
    data_unit(0x30, &data)
}
