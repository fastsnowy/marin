//! ARIB captions for captures: the caption timeline read straight from the ring buffer's TS
//! packets (no FFmpeg), and a headless renderer that burns a caption screen onto a capture with
//! the system fonts, laid out like the player's overlay.

use std::fmt::Write as _;
use std::io::{ErrorKind, Read};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use marin_buffer::{AtEnd, RingBuffer};
use marin_caption::{Decoder, Drcs, Glyph, Rgba, Screen};
use marin_core::Pts90k;
use marin_image::RgbImage;
use marin_ts::{
    PACKET_LEN, Packet, Pid, Pmt, SYNC_BYTE, StreamIndex, StreamKind, TsEvent, TsParser,
};

use crate::{MAX_FRAME_TICKS, MAX_STEP_TICKS, Target};

/// A caption stays on screen until the next statement replaces or clears it. Broadcasters clear
/// well within this, so an older statement is stale (and likely from before a gap in the buffer).
const MAX_HOLD_TICKS: i64 = 60 * Pts90k::HZ as i64;
/// The least the extractor reads back before the target, so a caption that went up a while
/// before the frame is still found.
const MIN_LOOKBACK: Duration = Duration::from_secs(20);
/// Read past the window's end: caption PES are multiplexed by the system clock, which trails the
/// video PTS, so a caption timed inside the window arrives after the window's last picture.
const LOOKAHEAD: Duration = Duration::from_secs(1);

/// Default display tail when a caption statement is the last entry in a timeline with no
/// following clear yet.
const DEFAULT_TAIL_TICKS: i64 = 5 * Pts90k::HZ as i64;

/// A single continuous caption display interval in a [`CaptionTimeline`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CaptionSpan {
    pub start_pts: Pts90k,
    pub end_pts: Pts90k,
    pub text: String,
    /// `true` when `end_pts` was determined by a following statement or clear packet; `false`
    /// when it uses the default trailing display tail.
    pub resolved_end: bool,
}

/// The screens one caption language showed over a stretch of stream, in stream order.
#[derive(Clone, Debug, Default)]
pub struct CaptionTimeline {
    entries: Vec<(Pts90k, Arc<Screen>)>,
}

impl CaptionTimeline {
    /// The screen shown at `pts`: the latest statement at or before it, at most a minute old.
    /// `None` when nothing is shown, including after a clear (a screen with no runs).
    pub fn at(&self, pts: Pts90k) -> Option<&Screen> {
        self.shared_at(pts).map(Arc::as_ref)
    }

    /// Like [`at`](Self::at), as the shared screen.
    pub fn shared_at(&self, pts: Pts90k) -> Option<&Arc<Screen>> {
        let (at, screen) = self
            .entries
            .iter()
            .rev()
            .find(|(at, _)| pts.since(*at) >= 0)?;
        (pts.since(*at) <= MAX_HOLD_TICKS && !screen.runs.is_empty()).then_some(screen)
    }

    /// Every statement as `(PTS, screen)`, in stream order. Clears are screens with no runs.
    pub fn entries(&self) -> &[(Pts90k, Arc<Screen>)] {
        &self.entries
    }

    /// Whether any statement in the timeline shows text.
    pub fn has_any_captions(&self) -> bool {
        self.entries.iter().any(|(_, s)| !s.runs.is_empty())
    }

    /// Non-empty caption display spans with whitespace-collapsed single-line text.
    pub fn spans(&self) -> Vec<CaptionSpan> {
        let mut out = Vec::new();
        for (i, (pts, screen)) in self.entries.iter().enumerate() {
            if screen.runs.is_empty() {
                continue;
            }
            let text = screen.text().split_whitespace().collect::<Vec<_>>().join(" ");
            if text.is_empty() {
                continue;
            }
            let (end_pts, resolved_end) = match self.entries.get(i + 1) {
                Some((next_pts, _)) => (
                    pts.add_ticks(next_pts.since(*pts).clamp(0, MAX_HOLD_TICKS)),
                    true,
                ),
                None => (pts.add_ticks(DEFAULT_TAIL_TICKS), false),
            };
            out.push(CaptionSpan { start_pts: *pts, end_pts, text, resolved_end });
        }
        out
    }
}

/// Reads the caption statements from `max(window, 20 s)` before `target.pts` to `window + 1 s`
/// after it, within the stretch of `buffer` around the target that has no timestamp jump.
///
/// `pid` picks the caption stream; `None` takes the PMT's first ARIB caption stream (stream type
/// 0x06, component tag 0x30..=0x37), else the first private PES stream whose data starts with
/// an ARIB data identifier. `language` is the caption `language_tag`; when the stream never
/// lists or sends it, the first listed language is used. An unreadable buffer yields an empty
/// timeline.
pub fn extract_caption_timeline(
    buffer: &RingBuffer,
    target: Target,
    window: Duration,
    pid: Option<Pid>,
    language: u8,
) -> CaptionTimeline {
    extract(
        buffer,
        None,
        target,
        window,
        pid,
        language,
        &AtomicBool::new(false),
    )
}

/// Like [`extract_caption_timeline`], aborting early when `stop` is set.
pub fn extract_caption_timeline_cancelable(
    buffer: &RingBuffer,
    target: Target,
    window: Duration,
    pid: Option<Pid>,
    language: u8,
    stop: &AtomicBool,
) -> CaptionTimeline {
    extract(buffer, None, target, window, pid, language, stop)
}

/// Reads all ARIB caption statements from a TS `reader` (such as a recording slice prefixed with
/// PAT/PMT packets) without requiring a `RingBuffer` index.
pub fn extract_caption_timeline_reader<R: Read>(
    reader: R,
    pid: Option<Pid>,
    language: u8,
    stop: &AtomicBool,
) -> CaptionTimeline {
    let scan = Scan::new(pid, Vec::new(), None);
    read_captions(reader, None, None, scan, language, stop)
}

/// The caption shown at `target.pts`, from [`extract_caption_timeline`] with no window.
pub fn extract_caption_at(
    buffer: &RingBuffer,
    target: Target,
    pid: Option<Pid>,
    language: u8,
) -> Option<Arc<Screen>> {
    extract_caption_at_with_video(buffer, target, None, pid, language)
}

/// [`extract_caption_at`], with `target` a frame of the video on `video_pid` (`None`: the first
/// video stream).
pub fn extract_caption_at_with_video(
    buffer: &RingBuffer,
    target: Target,
    video_pid: Option<Pid>,
    pid: Option<Pid>,
    language: u8,
) -> Option<Arc<Screen>> {
    let video_pid = buffer.with_index(|index| crate::video_with(index, video_pid, &target));
    extract(buffer, video_pid, target, Duration::ZERO, pid, language, &AtomicBool::new(false))
        .shared_at(target.pts)
        .cloned()
}

/// [`extract_caption_timeline`] around a target frame of the video on `video_pid`.
pub(crate) fn extract(
    buffer: &RingBuffer,
    video_pid: Option<Pid>,
    target: Target,
    window: Duration,
    pid: Option<Pid>,
    language: u8,
    stop: &AtomicBool,
) -> CaptionTimeline {
    let back = ticks(window.max(MIN_LOOKBACK));
    let ahead = ticks(window + LOOKAHEAD);
    let Some(span) = buffer.with_index(|index| span(index, video_pid, &target, back, ahead)) else {
        return CaptionTimeline::default();
    };
    let start = span.start.max(buffer.retained().start);
    let Ok(stream) = buffer.stream(start, AtEnd::Stop) else {
        return CaptionTimeline::default();
    };
    let position = stream.position();
    let scan = Scan::new(pid, span.frames, Some((target.pts, back, ahead)));
    read_captions(stream, Some(position.as_ref()), span.end, scan, language, stop)
}

fn read_captions<R: Read>(
    mut reader: R,
    position: Option<&std::sync::atomic::AtomicU64>,
    span_end: Option<u64>,
    mut scan: Scan,
    language: u8,
    stop: &AtomicBool,
) -> CaptionTimeline {
    let mut chunk = vec![0u8; PACKET_LEN * 512];
    let mut pending: Vec<u8> = Vec::new();
    let mut synced = false;
    'read: while !stop.load(Ordering::Acquire) {
        let n = match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(_) => break,
        };
        pending.extend_from_slice(&chunk[..n]);
        // Prefix bytes (the PAT and PMT a stream opened mid-buffer starts with) do not move the
        // position, so they come out before `start`, which no bound looks at.
        let read_to = position.map(|p| p.load(Ordering::Acquire));
        let mut i = 0;
        while pending.len() - i >= PACKET_LEN {
            if pending[i] != SYNC_BYTE {
                synced = false;
                i += 1;
                continue;
            }
            // A payload byte can look like a sync byte; a packet has another one right after it.
            if !synced {
                match pending.get(i + PACKET_LEN) {
                    Some(&SYNC_BYTE) => synced = true,
                    Some(_) => {
                        i += 1;
                        continue;
                    }
                    None => break,
                }
            }
            let offset = read_to.map_or(0, |pos| pos.saturating_sub((pending.len() - i) as u64));
            if span_end.is_some_and(|end| offset >= end) {
                break 'read;
            }
            let packet: &[u8; PACKET_LEN] = pending[i..i + PACKET_LEN].try_into().unwrap();
            scan.packet(packet, offset);
            i += PACKET_LEN;
        }
        pending.drain(..i);
    }
    if stop.load(Ordering::Acquire) {
        return CaptionTimeline::default();
    }
    scan.finish(language)
}

fn ticks(d: Duration) -> i64 {
    (d.as_secs_f64() * Pts90k::HZ as f64) as i64
}

/// The bytes to read, from the index.
struct Span {
    start: u64,
    /// The first picture past the window or across a jump; `None` reads to the buffer's end.
    end: Option<u64>,
    /// `(offset, PTS)` of each picture in between, in offset order, to time a caption PES
    /// without a PTS.
    frames: Vec<(u64, Pts90k)>,
}

/// Finds the picture that shows the target the way [`crate::open_session`] does, then walks back
/// up to `back` ticks and forward past `ahead` ticks without crossing a timestamp jump.
fn span(index: &StreamIndex, video_pid: Option<Pid>, target: &Target, back: i64, ahead: i64) -> Option<Span> {
    let frames_of = || index.frames_for_pid(video_pid);
    let pos = frames_of().rposition(|f| {
        f.offset < target.read_before && (0..MAX_FRAME_TICKS).contains(&target.pts.since(f.pts))
    })?;
    let found = *frames_of().nth(pos)?;
    let mut frames = vec![(found.offset, found.pts)];
    let mut newer = found.pts;
    for f in frames_of().take(pos).rev() {
        if f.pts.since(newer).abs() > MAX_STEP_TICKS || target.pts.since(f.pts) > back {
            break;
        }
        newer = f.pts;
        frames.push((f.offset, f.pts));
    }
    frames.reverse();
    let mut end = None;
    let mut prev = found.pts;
    for f in frames_of().skip(pos + 1) {
        if f.pts.since(prev).abs() > MAX_STEP_TICKS || f.pts.since(target.pts) > ahead {
            end = Some(f.offset);
            break;
        }
        prev = f.pts;
        frames.push((f.offset, f.pts));
    }
    Some(Span {
        start: frames[0].0,
        end,
        frames,
    })
}

/// One PES being put back together from its transport packets.
#[derive(Default)]
struct PesAssembler {
    bytes: Vec<u8>,
    /// Byte offset of the packet that started it.
    offset: u64,
    /// Video PTS active when this PES started, used when a reader-mode caption PES has no PTS.
    video_pts: Option<Pts90k>,
}

impl PesAssembler {
    /// Total PES size from `PES_packet_length`, once the first six bytes are in; `None` when
    /// unbounded (length 0).
    fn expected(&self) -> Option<usize> {
        let len = u16::from_be_bytes([*self.bytes.get(4)?, *self.bytes.get(5)?]);
        (len != 0).then(|| 6 + usize::from(len))
    }
}

/// PTS from a PES header start, when the packet carries one.
fn pes_pts(b: &[u8]) -> Option<Pts90k> {
    if b.len() < 14 || b[..3] != [0, 0, 1] || b[6] & 0xC0 != 0x80 || b[7] & 0x80 == 0 || b[8] < 5 {
        return None;
    }
    Some(Pts90k::new(
        u64::from(b[9] >> 1 & 0x07) << 30
            | u64::from(b[10]) << 22
            | u64::from(b[11] >> 1) << 15
            | u64::from(b[12]) << 7
            | u64::from(b[13] >> 1),
    ))
}

/// A complete PES: its PTS and its payload from `data_identifier` on.
fn split_pes(b: &[u8]) -> Option<(Option<Pts90k>, &[u8])> {
    if b.len() < 6 || b[..3] != [0, 0, 1] {
        return None;
    }
    if matches!(b[3], 0xBC | 0xBE | 0xBF | 0xF0 | 0xF1 | 0xF2 | 0xF8 | 0xFF) {
        return Some((None, &b[6..]));
    }
    if b.len() < 9 || b[6] & 0xC0 != 0x80 {
        return None;
    }
    let start = 9 + usize::from(b[8]);
    let payload = b.get(start..)?;
    Some((pes_pts(b), payload))
}

/// Caption data identifiers: 0x80 closed captions, 0x81 superimposed text (ARIB STD-B24).
fn is_arib_caption_data(payload: &[u8]) -> bool {
    matches!(payload.first(), Some(0x80 | 0x81))
}

struct Scan {
    psi: TsParser,
    events: Vec<TsEvent>,
    pmt_pid: Option<Pid>,
    video_pid: Option<Pid>,
    last_video_pts: Option<Pts90k>,
    /// The caller's PID, which wins over the PMT.
    requested: Option<Pid>,
    /// Streams that may carry captions. Settled once it is a single PID known to be captions.
    candidates: Vec<(Pid, PesAssembler)>,
    settled: bool,
    decoder: Decoder,
    frames: Vec<(u64, Pts90k)>,
    frame_cursor: usize,
    range: Option<(Pts90k, i64, i64)>,
    by_language: [Vec<(Pts90k, Arc<Screen>)>; 8],
}

impl Scan {
    fn new(
        requested: Option<Pid>,
        frames: Vec<(u64, Pts90k)>,
        range: Option<(Pts90k, i64, i64)>,
    ) -> Self {
        Self {
            psi: TsParser::new(),
            events: Vec::new(),
            pmt_pid: None,
            video_pid: None,
            last_video_pts: None,
            requested,
            candidates: requested
                .map(|p| (p, PesAssembler::default()))
                .into_iter()
                .collect(),
            settled: requested.is_some(),
            decoder: Decoder::new(),
            frames,
            frame_cursor: 0,
            range,
            by_language: Default::default(),
        }
    }

    fn packet(&mut self, raw: &[u8; PACKET_LEN], offset: u64) {
        let pid = Pid::new(u16::from_be_bytes([raw[1], raw[2]]));
        if pid == Pid::PAT || Some(pid) == self.pmt_pid {
            self.psi(raw);
            return;
        }
        if self.frames.is_empty() && Some(pid) == self.video_pid
            && let Some(p) = Packet::parse(raw)
            && p.payload_unit_start
            && let Some(pts) = pes_pts(p.payload)
        {
            self.last_video_pts = Some(pts);
        }
        let Some(i) = self.candidates.iter().position(|(p, _)| *p == pid) else {
            return;
        };
        let Some(p) = Packet::parse(raw) else { return };
        let last_video_pts = self.last_video_pts;
        let asm = &mut self.candidates[i].1;
        if p.payload_unit_start {
            let previous = std::mem::take(asm);
            asm.offset = offset;
            asm.video_pts = last_video_pts;
            asm.bytes.extend_from_slice(p.payload);
            if !previous.bytes.is_empty() {
                self.complete(pid, previous);
            }
        } else if !asm.bytes.is_empty() {
            asm.bytes.extend_from_slice(p.payload);
        }
        // Find the assembler again: completing the previous PES may have settled the candidates.
        let Some(asm) = self
            .candidates
            .iter_mut()
            .find(|(p, _)| *p == pid)
            .map(|(_, a)| a)
        else {
            return;
        };
        if let Some(expected) = asm.expected()
            && asm.bytes.len() >= expected
        {
            let mut done = std::mem::take(asm);
            done.bytes.truncate(expected);
            self.complete(pid, done);
        }
    }

    fn psi(&mut self, raw: &[u8; PACKET_LEN]) {
        let mut events = std::mem::take(&mut self.events);
        self.psi.feed(raw, &mut events);
        for event in events.drain(..) {
            match event {
                TsEvent::Pat(pat) => self.pmt_pid = pat.programs.first().map(|p| p.pmt_pid),
                TsEvent::Pmt(pmt) => self.on_pmt(&pmt),
                _ => {}
            }
        }
        self.events = events;
    }

    fn on_pmt(&mut self, pmt: &Pmt) {
        self.video_pid = pmt.video_pid();
        if self.requested.is_some() {
            return;
        }
        let current: Vec<Pid> = self.candidates.iter().map(|(p, _)| *p).collect();
        if self.settled
            && current
                .iter()
                .all(|p| pmt.streams.iter().any(|s| s.pid == *p))
        {
            return;
        }
        let (pids, settled) = match pmt.streams.iter().find(|s| s.kind == StreamKind::Caption) {
            Some(s) => (vec![s.pid], true),
            None => (
                pmt.streams
                    .iter()
                    .filter(|s| s.stream_type == 0x06 && s.kind == StreamKind::Other)
                    .map(|s| s.pid)
                    .collect(),
                false,
            ),
        };
        if pids != current {
            self.candidates = pids
                .into_iter()
                .map(|p| (p, PesAssembler::default()))
                .collect();
            self.decoder = Decoder::new();
        }
        self.settled = settled;
    }

    fn complete(&mut self, pid: Pid, pes: PesAssembler) {
        let Some((pts, payload)) = split_pes(&pes.bytes) else {
            return;
        };
        if !self.settled {
            if !is_arib_caption_data(payload) {
                return;
            }
            self.candidates.retain(|(p, _)| *p == pid);
            self.settled = true;
        }
        let captions = self.decoder.decode(payload);
        if captions.is_empty() {
            return;
        }
        let Some(pts) = pts
            .or_else(|| self.video_pts_at(pes.offset))
            .or(pes.video_pts)
            .or(self.last_video_pts)
        else {
            return;
        };
        if let Some((target, back, ahead)) = self.range {
            let d = pts.since(target);
            if d < -(back + MAX_HOLD_TICKS) || d > ahead + MAX_HOLD_TICKS {
                return;
            }
        }
        for caption in captions {
            if let Some(lane) = self.by_language.get_mut(usize::from(caption.language)) {
                lane.push((pts, Arc::new(caption.screen)));
            }
        }
    }

    /// The PTS of the latest picture at or before `offset`.
    fn video_pts_at(&mut self, offset: u64) -> Option<Pts90k> {
        while self
            .frames
            .get(self.frame_cursor + 1)
            .is_some_and(|(o, _)| *o <= offset)
        {
            self.frame_cursor += 1;
        }
        self.frames
            .get(self.frame_cursor)
            .filter(|(o, _)| *o <= offset)
            .map(|(_, pts)| *pts)
    }

    fn finish(mut self, language: u8) -> CaptionTimeline {
        let pending: Vec<(Pid, PesAssembler)> = self
            .candidates
            .iter_mut()
            .map(|(p, a)| (*p, std::mem::take(a)))
            .collect();
        for (pid, asm) in pending {
            // An unbounded PES ends at the next start; at the end of the read, take what is there.
            if !asm.bytes.is_empty() && asm.expected().is_none() {
                self.complete(pid, asm);
            }
        }
        let listed = self.decoder.languages();
        let sent = |tag: u8| {
            self.by_language
                .get(usize::from(tag))
                .is_some_and(|l| !l.is_empty())
        };
        let tag = if sent(language) || listed.iter().any(|l| l.tag == language) {
            language
        } else {
            listed.first().map_or(0, |l| l.tag)
        };
        let entries = self
            .by_language
            .get_mut(usize::from(tag))
            .map(std::mem::take)
            .unwrap_or_default();
        CaptionTimeline { entries }
    }
}

// ---------------------------------------------------------------------------------------------
// Rendering
// ---------------------------------------------------------------------------------------------

/// Broadcast-style families tried after the requested one, before the generic `sans-serif`.
#[cfg(target_os = "windows")]
const OS_FAMILIES: &[&str] = &[
    "Windows TV 丸ゴシック",
    "BIZ UDPGothic",
    "Yu Gothic UI",
    "Meiryo",
];
#[cfg(target_os = "macos")]
const OS_FAMILIES: &[&str] = &["Hiragino Maru Gothic ProN", "Hiragino Sans"];
#[cfg(not(any(target_os = "windows", target_os = "macos")))]
const OS_FAMILIES: &[&str] = &["Noto Sans CJK JP", "Noto Sans JP"];

/// The system fonts, loaded once per process (loading takes a noticeable fraction of a second).
fn font_db() -> Arc<fontdb::Database> {
    static DB: OnceLock<Arc<fontdb::Database>> = OnceLock::new();
    DB.get_or_init(|| {
        let mut db = fontdb::Database::new();
        db.load_system_fonts();
        // The generic family defaults to Arial, which has no kana or kanji.
        let installed = OS_FAMILIES.iter().find(|f| {
            db.faces()
                .any(|face| face.families.iter().any(|(n, _)| n == *f))
        });
        if let Some(family) = installed {
            db.set_sans_serif_family(*family);
        }
        Arc::new(db)
    })
    .clone()
}

/// The CSS `font-family` list: the requested family, the OS defaults, then `sans-serif`.
fn family_list(font_family: Option<&str>) -> String {
    let requested = font_family
        .map(|f| f.replace(['\'', '"', ',', ';', '\\'], ""))
        .map(|f| f.trim().to_owned())
        .filter(|f| !f.is_empty());
    let mut list = String::new();
    for family in requested
        .iter()
        .map(String::as_str)
        .chain(OS_FAMILIES.iter().copied())
    {
        let _ = write!(list, "'{family}', ");
    }
    list.push_str("sans-serif");
    list
}

/// Escapes text for an XML attribute or element.
fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c => out.push(c),
        }
    }
    out
}

fn svg_fill(c: Rgba) -> String {
    format!(
        "fill=\"rgb({},{},{})\" fill-opacity=\"{:.4}\"",
        c.r,
        c.g,
        c.b,
        f32::from(c.a) / 255.0
    )
}

/// A DRCS pattern to composite after the SVG, in image pixels.
struct DrcsPlacement<'a> {
    drcs: &'a Drcs,
    fg: Rgba,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

/// Burns an ARIB `Screen` onto `image` (in place) using the requested system font family.
/// Falls back to OS broadcast-style defaults (`Windows TV 丸ゴシック` on Windows,
/// `Hiragino Maru Gothic ProN` on macOS) and then any installed sans-serif font.
///
/// The caption plane is stretched over the whole image, with the player overlay's layout:
/// glyphs centred in their cells at the run's character size (scaled by the smaller axis),
/// background boxes where the run has one, a dark outline and drop shadow where it has none, and
/// DRCS patterns tinted with the run's colour. An empty screen leaves the image untouched.
pub fn burn_caption(image: &mut RgbImage, screen: &Screen, font_family: Option<&str>) {
    if image.data.len() < image.width as usize * image.height as usize * 3 {
        return;
    }
    if let Some(pixmap) = rasterize(screen, image.width, image.height, font_family) {
        blend_onto(image, &pixmap);
    }
}

/// Draws `screen` stretched over a `width` x `height` canvas, as [`burn_caption`] lays it out,
/// and returns its premultiplied RGBA pixels, rows top to bottom. `None` when nothing shows.
pub fn render_caption(
    screen: &Screen,
    width: u32,
    height: u32,
    font_family: Option<&str>,
) -> Option<Vec<u8>> {
    rasterize(screen, width, height, font_family).map(tiny_skia::Pixmap::take)
}

fn natural_em_width(ch: char) -> f32 {
    match ch {
        '(' | ')' | '[' | ']' | '{' | '}' | '!' | '|' | '\'' | '"' | '.' | ',' | ':' | ';'
        | '`' | 'i' | 'j' | 'l' | 'I' | 't' | 'f' | 'r' | '1' | '\u{FF61}'..='\u{FF65}' => 0.50,
        'W' | 'M' | 'w' | 'm' | '@' | '%' | '&' => 0.92,
        'A'..='Z' | '#' | '+' | '=' | '<' | '>' | '^' | '~' | '$' | '\u{A5}' | '\u{203E}' => 0.70,
        '!'..='~' | '\u{FF66}'..='\u{FF9F}' => 0.58,
        _ => 1.0,
    }
}

fn glyph_scale_x(ch: char, glyph_box: marin_caption::Size, sx: f32, sy: f32) -> f32 {
    let glyph_w = f32::from(glyph_box.width) * sx;
    let font_size = (f32::from(glyph_box.height) * sy).max(1.0);
    let em = natural_em_width(ch);
    if em >= 1.0 {
        return (glyph_w / font_size).max(0.1);
    }
    let aspect = sx / sy.max(f32::EPSILON);
    let wide_cap = (f32::from(glyph_box.width) / f32::from(glyph_box.height).max(1.0)).max(1.0) * aspect;
    (glyph_w / (em * font_size)).clamp(0.1, wide_cap)
}

fn rasterize(
    screen: &Screen,
    w: u32,
    h: u32,
    font_family: Option<&str>,
) -> Option<tiny_skia::Pixmap> {
    if screen.runs.is_empty()
        || screen.plane.width == 0
        || screen.plane.height == 0
        || w == 0
        || h == 0
    {
        return None;
    }
    let sx = w as f32 / f32::from(screen.plane.width);
    let sy = h as f32 / f32::from(screen.plane.height);

    let families = xml_escape(&family_list(font_family));
    let mut svg = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{w}\" height=\"{h}\" viewBox=\"0 0 {w} {h}\">"
    );
    let mut has_vector = false;

    // Emit all background boxes before foreground text so a run's semi-transparent box never
    // paints over an adjacent run's glyphs, and merge contiguous same-colour boxes on a row to
    // avoid fractional-pixel anti-aliasing seams at MSZ/NSZ transitions.
    let mut boxes: Vec<(u16, u16, Rgba, u32, u32)> = Vec::new();
    for run in &screen.runs {
        if run.glyphs.is_empty() || run.bg.a == 0 {
            continue;
        }
        let x0 = u32::from(run.x);
        let x1 = x0 + u32::from(run.cell.width) * run.glyphs.len() as u32;
        match boxes.last_mut() {
            Some(prev) if (prev.0, prev.1, prev.2, prev.4) == (run.y, run.cell.height, run.bg, x0) => {
                prev.4 = x1;
            }
            _ => boxes.push((run.y, run.cell.height, run.bg, x0, x1)),
        }
    }
    for (y, ch, bg, x0, x1) in boxes {
        let bx = x0 as f32 * sx;
        let by = f32::from(y) * sy;
        let bw = (x1 - x0) as f32 * sx;
        let bh = f32::from(ch) * sy;
        let _ = write!(
            svg,
            "<rect x=\"{bx:.2}\" y=\"{by:.2}\" width=\"{bw:.2}\" height=\"{bh:.2}\" {}/>",
            svg_fill(bg)
        );
        has_vector = true;
    }

    let mut drcs_list = Vec::new();
    for run in &screen.runs {
        if run.glyphs.is_empty() {
            continue;
        }
        let cell_w = f32::from(run.cell.width) * sx;
        let cell_h = f32::from(run.cell.height) * sy;
        let glyph_w = f32::from(run.glyph.width) * sx;
        let glyph_h = f32::from(run.glyph.height) * sy;
        let run_x = f32::from(run.x) * sx;
        let run_y = f32::from(run.y) * sy;
        let font_size = glyph_h.max(1.0);
        // Without a box, light text needs an edge of its own to stand out from a bright picture.
        let boxless = run.bg.a == 0;
        let shadow = boxless.then(|| (font_size * 0.06).clamp(1.0, 2.5));
        let outline = if boxless {
            format!(
                " stroke=\"rgb(0,0,0)\" stroke-opacity=\"0.85\" stroke-width=\"{:.2}\" stroke-linejoin=\"round\" paint-order=\"stroke fill\"",
                (font_size * 0.08).clamp(1.5, 6.0)
            )
        } else {
            String::new()
        };
        let _ = write!(
            svg,
            "<g font-family=\"{families}\" font-size=\"{font_size:.2}\" font-weight=\"600\" text-anchor=\"middle\" dominant-baseline=\"central\">"
        );
        for (i, glyph) in run.glyphs.iter().enumerate() {
            let cx = run_x + i as f32 * cell_w;
            match glyph {
                Glyph::Char(' ' | '\u{3000}') => {}
                Glyph::Char(ch) => {
                    let text = xml_escape(ch.encode_utf8(&mut [0; 4]));
                    let (mid_x, mid_y) = (cx + cell_w * 0.5, run_y + cell_h * 0.5);
                    let scale_x = glyph_scale_x(*ch, run.glyph, sx, sy);
                    let mut glyph_svg = |x: f32, y: f32, fill: &str| {
                        if (scale_x - 1.0).abs() < 0.001 {
                            let _ = write!(
                                svg,
                                "<text x=\"{x:.2}\" y=\"{y:.2}\" {fill}>{text}</text>"
                            );
                        } else {
                            let _ = write!(
                                svg,
                                "<text transform=\"translate({x:.2},{y:.2}) scale({scale_x:.4},1)\" {fill}>{text}</text>"
                            );
                        }
                    };
                    if let Some(offset) = shadow {
                        glyph_svg(
                            mid_x + offset,
                            mid_y + offset,
                            "fill=\"rgb(0,0,0)\" fill-opacity=\"0.8\"",
                        );
                    }
                    glyph_svg(mid_x, mid_y, &format!("{}{outline}", svg_fill(run.fg)));
                    has_vector = true;
                }
                Glyph::Drcs(drcs) => drcs_list.push(DrcsPlacement {
                    drcs,
                    fg: run.fg,
                    x: cx + (cell_w - glyph_w) * 0.5,
                    y: run_y + (cell_h - glyph_h) * 0.5,
                    w: glyph_w,
                    h: glyph_h,
                }),
            }
        }
        svg.push_str("</g>");
    }
    svg.push_str("</svg>");
    if !has_vector && drcs_list.is_empty() {
        return None;
    }
    let mut pixmap = tiny_skia::Pixmap::new(w, h)?;
    if has_vector {
        let options = usvg::Options {
            fontdb: font_db(),
            font_family: OS_FAMILIES
                .first()
                .copied()
                .unwrap_or("sans-serif")
                .to_owned(),
            ..usvg::Options::default()
        };
        if let Ok(tree) = usvg::Tree::from_str(&svg, &options) {
            resvg::render(
                &tree,
                tiny_skia::Transform::identity(),
                &mut pixmap.as_mut(),
            );
        }
    }
    for placement in &drcs_list {
        draw_drcs(&mut pixmap, placement);
    }
    Some(pixmap)
}

/// Composites a DRCS alpha pattern, scaled bilinearly to its box and tinted, over the pixmap.
fn draw_drcs(pixmap: &mut tiny_skia::Pixmap, p: &DrcsPlacement<'_>) {
    let (dw, dh) = (usize::from(p.drcs.width), usize::from(p.drcs.height));
    if dw == 0 || dh == 0 || p.drcs.alpha.len() < dw * dh || p.w <= 0.0 || p.h <= 0.0 {
        return;
    }
    let (pw, ph) = (pixmap.width() as i64, pixmap.height() as i64);
    let x0 = (p.x.floor() as i64).max(0);
    let y0 = (p.y.floor() as i64).max(0);
    let x1 = ((p.x + p.w).ceil() as i64).min(pw);
    let y1 = ((p.y + p.h).ceil() as i64).min(ph);
    let sample = |u: f32, v: f32| -> f32 {
        // Pixel-centre mapping into the pattern, clamped at its edges.
        let fx = (u * dw as f32 - 0.5).clamp(0.0, (dw - 1) as f32);
        let fy = (v * dh as f32 - 0.5).clamp(0.0, (dh - 1) as f32);
        let (ix, iy) = (fx as usize, fy as usize);
        let (nx, ny) = ((ix + 1).min(dw - 1), (iy + 1).min(dh - 1));
        let (tx, ty) = (fx - ix as f32, fy - iy as f32);
        let a = |x: usize, y: usize| f32::from(p.drcs.alpha[y * dw + x]);
        let top = a(ix, iy) * (1.0 - tx) + a(nx, iy) * tx;
        let bottom = a(ix, ny) * (1.0 - tx) + a(nx, ny) * tx;
        top * (1.0 - ty) + bottom * ty
    };
    let fg_a = f32::from(p.fg.a) / 255.0;
    let pixels = pixmap.data_mut();
    for y in y0..y1 {
        let v = (y as f32 + 0.5 - p.y) / p.h;
        if !(0.0..1.0).contains(&v) {
            continue;
        }
        for x in x0..x1 {
            let u = (x as f32 + 0.5 - p.x) / p.w;
            if !(0.0..1.0).contains(&u) {
                continue;
            }
            let a = sample(u, v) / 255.0 * fg_a;
            if a <= 0.0 {
                continue;
            }
            let i = (y as usize * pw as usize + x as usize) * 4;
            let px = &mut pixels[i..i + 4];
            let keep = 1.0 - a;
            for (c, src) in px[..3].iter_mut().zip([p.fg.r, p.fg.g, p.fg.b]) {
                *c = (f32::from(src) * a + f32::from(*c) * keep)
                    .round()
                    .min(255.0) as u8;
            }
            px[3] = (255.0 * a + f32::from(px[3]) * keep).round().min(255.0) as u8;
        }
    }
}

/// Source-over of the premultiplied RGBA pixmap onto the RGB image.
fn blend_onto(image: &mut RgbImage, pixmap: &tiny_skia::Pixmap) {
    let pixels = image.data.as_chunks_mut::<3>().0;
    for (dst, src) in pixels.iter_mut().zip(pixmap.data().as_chunks::<4>().0) {
        let a = u16::from(src[3]);
        if a == 0 {
            continue;
        }
        let keep = 255 - a;
        for c in 0..3 {
            let v = u16::from(src[c]) + (u16::from(dst[c]) * keep + 127) / 255;
            dst[c] = v.min(255) as u8;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xml_escape_handles_markup_characters() {
        assert_eq!(
            xml_escape(r#"<a & 'b' "c">"#),
            "&lt;a &amp; &apos;b&apos; &quot;c&quot;&gt;"
        );
        assert_eq!(xml_escape("字幕"), "字幕");
    }

    #[test]
    fn family_list_puts_the_request_first_and_strips_quotes() {
        let list = family_list(Some(" My 'Font' "));
        assert!(list.starts_with("'My Font', "), "{list}");
        assert!(list.ends_with("sans-serif"));
        assert_eq!(family_list(Some("  ")), family_list(None));
    }

    #[test]
    fn split_pes_reads_the_pts_and_the_payload() {
        let pes = marin_ts::fixture::private_pes(Pts90k::new(123_456), &[0x80, 0xFF, 0x01]);
        let (pts, payload) = split_pes(&pes).unwrap();
        assert_eq!(pts, Some(Pts90k::new(123_456)));
        assert_eq!(payload, [0x80, 0xFF, 0x01]);
    }

    #[test]
    fn timeline_holds_the_latest_statement_until_a_clear_or_a_minute() {
        use marin_caption::{Run, Size};
        let size = Size {
            width: 36,
            height: 36,
        };
        let white = Rgba {
            r: 255,
            g: 255,
            b: 255,
            a: 255,
        };
        let screen = |text: &str| {
            Arc::new(Screen {
                plane: Size {
                    width: 960,
                    height: 540,
                },
                runs: vec![Run {
                    x: 0,
                    y: 0,
                    cell: size,
                    glyph: size,
                    fg: white,
                    bg: white,
                    glyphs: text.chars().map(Glyph::Char).collect(),
                }],
            })
        };
        let t = CaptionTimeline {
            entries: vec![
                (Pts90k::new(1000), screen("a")),
                (Pts90k::new(5000), screen("b")),
                (Pts90k::new(9000), Arc::new(Screen::default())),
                (Pts90k::new(20_000), screen("c")),
            ],
        };
        assert!(t.at(Pts90k::new(999)).is_none());
        assert_eq!(t.at(Pts90k::new(1000)).unwrap().text(), "a");
        assert_eq!(t.at(Pts90k::new(8999)).unwrap().text(), "b");
        assert!(t.at(Pts90k::new(9000)).is_none());
        assert_eq!(t.at(Pts90k::new(20_000 + 90_000)).unwrap().text(), "c");
        assert!(t.at(Pts90k::new(20_001 + MAX_HOLD_TICKS as u64)).is_none());
        assert!(t.has_any_captions());
    }

    #[test]
    fn spans_skip_whitespace_only_runs_clamp_max_hold_and_handle_pts_wraparound() {
        use marin_caption::{Run, Size};
        let size = Size { width: 36, height: 36 };
        let white = Rgba { r: 255, g: 255, b: 255, a: 255 };
        let screen = |text: &str| {
            Arc::new(Screen {
                plane: Size { width: 960, height: 540 },
                runs: vec![Run {
                    x: 0,
                    y: 0,
                    cell: size,
                    glyph: size,
                    fg: white,
                    bg: white,
                    glyphs: text.chars().map(Glyph::Char).collect(),
                }],
            })
        };

        // Whitespace-only run is skipped from spans(), yet resolves the preceding span's end.
        let t = CaptionTimeline {
            entries: vec![
                (Pts90k::new(10_000), screen("  hello \u{3000} world  ")),
                (Pts90k::new(55_000), screen("  \u{3000}\n\t ")),
                (Pts90k::new(100_000), screen("long hold")),
                (Pts90k::new(100_000 + 120 * 90_000), Arc::new(Screen::default())),
            ],
        };
        let spans = t.spans();
        assert_eq!(
            spans,
            vec![
                CaptionSpan {
                    start_pts: Pts90k::new(10_000),
                    end_pts: Pts90k::new(55_000),
                    text: "hello world".into(),
                    resolved_end: true,
                },
                CaptionSpan {
                    start_pts: Pts90k::new(100_000),
                    end_pts: Pts90k::new(100_000 + MAX_HOLD_TICKS as u64),
                    text: "long hold".into(),
                    resolved_end: true,
                },
            ]
        );

        // 33-bit PTS wraparound (2^33 = 8_589_934_592 ticks).
        let wrap_start = Pts90k::new((1u64 << 33) - 90_000);
        let wrap_next = Pts90k::new(90_000);
        let wrap_tail = Pts90k::new((1u64 << 33) - 45_000);
        let wrapped = CaptionTimeline {
            entries: vec![
                (wrap_start, screen("across wrap")),
                (wrap_next, Arc::new(Screen::default())),
                (wrap_tail, screen("tail wrap")),
            ],
        };
        let wrapped_spans = wrapped.spans();
        assert_eq!(
            wrapped_spans,
            vec![
                CaptionSpan {
                    start_pts: wrap_start,
                    end_pts: wrap_next,
                    text: "across wrap".into(),
                    resolved_end: true,
                },
                CaptionSpan {
                    start_pts: wrap_tail,
                    end_pts: wrap_tail.add_ticks(DEFAULT_TAIL_TICKS),
                    text: "tail wrap".into(),
                    resolved_end: false,
                },
            ]
        );
        assert_eq!(wrapped_spans[0].end_pts.since(wrapped_spans[0].start_pts), 180_000);
        assert_eq!(wrapped_spans[1].end_pts.since(wrapped_spans[1].start_pts), DEFAULT_TAIL_TICKS);
    }

    fn crc16_ccitt(data: &[u8]) -> u16 {
        data.iter().fold(0u16, |crc, &b| {
            (0..8).fold(crc ^ u16::from(b) << 8, |c, _| {
                if c & 0x8000 != 0 { c << 1 ^ 0x1021 } else { c << 1 }
            })
        })
    }

    fn arib_data_group(id: u8, payload: &[u8]) -> Vec<u8> {
        let mut group = vec![id << 2, 0x00, 0x00];
        group.extend((payload.len() as u16).to_be_bytes());
        group.extend_from_slice(payload);
        group.extend(crc16_ccitt(&group).to_be_bytes());
        [&[0x80, 0xFF, 0xF0][..], &group].concat()
    }

    fn arib_with_units(prefix: &[u8], units: &[u8]) -> Vec<u8> {
        let mut data = vec![0x3F];
        data.extend_from_slice(prefix);
        data.extend_from_slice(&(units.len() as u32).to_be_bytes()[1..]);
        data.extend_from_slice(units);
        data
    }

    fn arib_data_unit(param: u8, body: &[u8]) -> Vec<u8> {
        let mut unit = vec![0x1F, param];
        unit.extend_from_slice(&(body.len() as u32).to_be_bytes()[1..]);
        unit.extend_from_slice(body);
        unit
    }

    fn arib_ascii_statement(ascii: &str) -> Vec<u8> {
        let mut body = vec![0x0C, 0x1C, 0x47, 0x42, 0x89, 0x0E];
        body.extend_from_slice(ascii.as_bytes());
        arib_data_group(1, &arib_with_units(&[], &arib_data_unit(0x20, &body)))
    }

    fn ts_packet(pid: u16, pusi: bool, cc: u8, payload: &[u8]) -> [u8; PACKET_LEN] {
        let mut pkt = [0xFFu8; PACKET_LEN];
        let stuffing = PACKET_LEN - 4 - payload.len();
        let control = if stuffing > 0 { 0x30 } else { 0x10 };
        pkt[0] = SYNC_BYTE;
        pkt[1] = (if pusi { 0x40 } else { 0 }) | ((pid >> 8) as u8 & 0x1F);
        pkt[2] = (pid & 0xFF) as u8;
        pkt[3] = control | (cc & 0x0F);
        if stuffing > 0 {
            pkt[4] = (stuffing - 1) as u8;
            if stuffing > 1 {
                pkt[5] = 0x00;
            }
        }
        pkt[4 + stuffing..].copy_from_slice(payload);
        pkt
    }

    fn video_pts_packet(pid: u16, pts: Pts90k, cc: u8) -> [u8; PACKET_LEN] {
        let t = pts.ticks();
        let pes = [
            0x00, 0x00, 0x01, 0xE0, 0x00, 0x00, 0x80, 0x80, 0x05,
            0x21 | (((t >> 29) & 0x0E) as u8),
            (t >> 22) as u8,
            0x01 | (((t >> 14) & 0xFE) as u8),
            (t >> 7) as u8,
            0x01 | (((t << 1) & 0xFE) as u8),
        ];
        ts_packet(pid, true, cc, &pes)
    }

    fn synthetic_pat_pmt(video_pid: u16, caption_pid: u16) -> Vec<u8> {
        fn crc32(data: &[u8]) -> u32 {
            data.iter().fold(0xFFFF_FFFFu32, |crc, &b| {
                (0..8).fold(crc ^ u32::from(b) << 24, |c, _| {
                    if c & 0x8000_0000 != 0 { c << 1 ^ 0x04C1_1DB7 } else { c << 1 }
                })
            })
        }
        let mut out = Vec::new();
        // PAT: program 1 -> PMT PID 0x100
        let mut pat = vec![0x00, 0xB0, 0x0D, 0x00, 0x01, 0xC1, 0x00, 0x00, 0x00, 0x01, 0xE1, 0x00];
        pat.extend_from_slice(&crc32(&pat).to_be_bytes());
        let mut pat_pkt = [0xFFu8; PACKET_LEN];
        pat_pkt[..5].copy_from_slice(&[0x47, 0x40, 0x00, 0x10, 0x00]);
        pat_pkt[5..5 + pat.len()].copy_from_slice(&pat);
        // TsParser requires 3 consecutive sync packets to lock onto the stream.
        for cc in 0..3u8 {
            pat_pkt[3] = 0x10 | cc;
            out.extend_from_slice(&pat_pkt);
        }

        // PMT: video + ARIB caption (stream_type 0x06 + tag 0x30 + data_component 0x0008)
        let cap_desc = [0x52, 0x01, 0x30, 0xFD, 0x03, 0x00, 0x08, 0x3D];
        let mut pmt = vec![
            0x02, 0x00, 0x00, 0x00, 0x01, 0xC1, 0x00, 0x00,
            0xE0 | ((video_pid >> 8) as u8 & 0x1F), (video_pid & 0xFF) as u8,
            0xF0, 0x00,
            0x02, 0xE0 | ((video_pid >> 8) as u8 & 0x1F), (video_pid & 0xFF) as u8, 0xF0, 0x00,
            0x06, 0xE0 | ((caption_pid >> 8) as u8 & 0x1F), (caption_pid & 0xFF) as u8,
            0xF0, cap_desc.len() as u8,
        ];
        pmt.extend_from_slice(&cap_desc);
        let section_len = (pmt.len() + 4 - 3) as u16;
        pmt[1] = 0xB0 | ((section_len >> 8) as u8);
        pmt[2] = (section_len & 0xFF) as u8;
        pmt.extend_from_slice(&crc32(&pmt).to_be_bytes());
        let mut pmt_pkt = [0xFFu8; PACKET_LEN];
        pmt_pkt[..5].copy_from_slice(&[0x47, 0x41, 0x00, 0x10, 0x00]);
        pmt_pkt[5..5 + pmt.len()].copy_from_slice(&pmt);
        out.extend_from_slice(&pmt_pkt);
        out
    }

    #[test]
    fn reader_stamps_unbounded_pts_less_caption_pes_at_pes_start_not_eof() {
        let (video_pid, caption_pid) = (0x101u16, 0x130u16);
        let mut ts = synthetic_pat_pmt(video_pid, caption_pid);

        // Management group with explicit PTS so language 0 (jpn) is registered.
        let mgmt = arib_data_group(0x00, &arib_with_units(&[0x01, 0x10, b'j', b'p', b'n', 0x80], &[]));
        let mgmt_pes = marin_ts::fixture::private_pes(Pts90k::new(90_000), &mgmt);
        ts.extend_from_slice(&video_pts_packet(video_pid, Pts90k::new(90_000), 0));
        ts.extend_from_slice(&ts_packet(caption_pid, true, 0, &mgmt_pes));

        // Unbounded (PES_packet_length == 0) and PTS-less (flags == 0) caption PES split across
        // two TS packets, starting while video PTS is 180_000 (2 s).
        ts.extend_from_slice(&video_pts_packet(video_pid, Pts90k::new(180_000), 1));
        let stmt = arib_ascii_statement("PTS-less unbounded");
        let mut unbounded_pes = vec![0x00, 0x00, 0x01, 0xBD, 0x00, 0x00, 0x84, 0x00, 0x00];
        unbounded_pes.extend_from_slice(&stmt);
        let split = unbounded_pes.len() / 2;
        ts.extend_from_slice(&ts_packet(caption_pid, true, 1, &unbounded_pes[..split]));
        // Later video PTS arrives before the continuation packet and before EOF.
        ts.extend_from_slice(&video_pts_packet(video_pid, Pts90k::new(900_000), 2));
        ts.extend_from_slice(&ts_packet(caption_pid, false, 2, &unbounded_pes[split..]));
        ts.extend_from_slice(&video_pts_packet(video_pid, Pts90k::new(1_800_000), 3));

        let timeline = extract_caption_timeline_reader(
            std::io::Cursor::new(ts),
            None,
            0,
            &AtomicBool::new(false),
        );
        let spans = timeline.spans();
        assert_eq!(spans.len(), 1);
        assert_eq!(spans[0].text, "PTS-less unbounded");
        assert_eq!(
            spans[0].start_pts,
            Pts90k::new(180_000),
            "must stamp unbounded PTS-less PES at PES-start video PTS, not EOF video PTS"
        );
    }

    #[test]
    fn a_stray_sync_byte_before_the_first_packet_does_not_cost_the_tables() {
        let (video_pid, caption_pid) = (0x101u16, 0x130u16);
        let mut ts = vec![0xFFu8; 100];
        ts[90] = SYNC_BYTE;
        // Two PATs, which the table parser needs to lock: skipping one loses the tables.
        let psi = synthetic_pat_pmt(video_pid, caption_pid);
        ts.extend_from_slice(&psi[PACKET_LEN..]);
        let mgmt = arib_data_group(0x00, &arib_with_units(&[0x01, 0x10, b'j', b'p', b'n', 0x80], &[]));
        let stmt = arib_ascii_statement("kept");
        for (cc, data) in [(0, &mgmt), (1, &stmt)] {
            let pes = marin_ts::fixture::private_pes(Pts90k::new(90_000), data);
            ts.extend_from_slice(&ts_packet(caption_pid, true, cc, &pes));
        }
        let timeline = extract_caption_timeline_reader(std::io::Cursor::new(ts), None, 0, &AtomicBool::new(false));
        assert_eq!(timeline.spans().iter().map(|s| s.text.as_str()).collect::<Vec<_>>(), ["kept"]);
    }

    #[test]
    fn boxless_captions_have_a_dark_edge_on_a_white_picture_and_boxed_ones_do_not() {
        use marin_caption::{Run, Size};
        let white = Rgba { r: 255, g: 255, b: 255, a: 255 };
        // How many dark bands a line down the middle of a horizontal bar crosses.
        let dark_bands = |bg: Rgba| {
            let screen = Screen {
                plane: Size { width: 960, height: 540 },
                runs: vec![Run {
                    x: 100,
                    y: 400,
                    cell: Size { width: 40, height: 60 },
                    glyph: Size { width: 36, height: 36 },
                    fg: white,
                    bg,
                    glyphs: vec![Glyph::Char('一')],
                }],
            };
            let mut image = RgbImage { width: 1920, height: 1080, data: vec![255; 1920 * 1080 * 3] };
            burn_caption(&mut image, &screen, None);
            let dark: Vec<bool> = (800..920).map(|y| image.data[(y * 1920 + 240) * 3] < 128).collect();
            dark.windows(2).filter(|w| !w[0] && w[1]).count()
        };
        // A shadow alone would only darken below the bar.
        assert_eq!(dark_bands(Rgba { r: 0, g: 0, b: 0, a: 0 }), 2);
        assert_eq!(dark_bands(white), 0);
    }

    #[test]
    fn mid_scan_cancellation_discards_partial_captions() {
        struct CancelAfterChunk {
            chunks: Vec<Vec<u8>>,
            idx: usize,
            stop: Arc<AtomicBool>,
        }
        impl Read for CancelAfterChunk {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                let Some(chunk) = self.chunks.get(self.idx) else {
                    return Ok(0);
                };
                let n = chunk.len().min(buf.len());
                buf[..n].copy_from_slice(&chunk[..n]);
                self.idx += 1;
                if self.idx == 1 {
                    self.stop.store(true, Ordering::Release);
                }
                Ok(n)
            }
        }

        let (video_pid, caption_pid) = (0x101u16, 0x130u16);
        let mut first_chunk = synthetic_pat_pmt(video_pid, caption_pid);
        let mgmt = arib_data_group(0x00, &arib_with_units(&[0x01, 0x10, b'j', b'p', b'n', 0x80], &[]));
        let stmt = arib_ascii_statement("partial caption");
        first_chunk.extend_from_slice(&ts_packet(caption_pid, true, 0, &marin_ts::fixture::private_pes(Pts90k::new(90_000), &mgmt)));
        first_chunk.extend_from_slice(&ts_packet(caption_pid, true, 1, &marin_ts::fixture::private_pes(Pts90k::new(90_000), &stmt)));
        let second_chunk = ts_packet(video_pid, true, 0, &[]).to_vec();

        // Sanity check: without cancellation, the first chunk alone yields the caption.
        let uncancelled = extract_caption_timeline_reader(
            std::io::Cursor::new(first_chunk.clone()),
            None,
            0,
            &AtomicBool::new(false),
        );
        assert_eq!(uncancelled.spans().len(), 1);
        assert_eq!(uncancelled.spans()[0].text, "partial caption");

        let stop = Arc::new(AtomicBool::new(false));
        let reader = CancelAfterChunk {
            chunks: vec![first_chunk.clone(), second_chunk],
            idx: 0,
            stop: stop.clone(),
        };
        let pos = std::sync::atomic::AtomicU64::new(first_chunk.len() as u64);
        let cancelled = read_captions(
            reader,
            Some(&pos),
            None,
            Scan::new(None, Vec::new(), None),
            0,
            &stop,
        );
        assert!(
            cancelled.entries().is_empty(),
            "mid-scan cancellation must discard partial captions collected before stop"
        );
    }

    #[test]
    fn msz_parentheses_and_katakana_stay_inside_halfwidth_cells_without_box_shadow() {
        use marin_caption::{Run, Size};

        let white = Rgba { r: 255, g: 255, b: 255, a: 255 };
        let half_black = Rgba { r: 0, g: 0, b: 0, a: 128 };
        let msz_cell = Size { width: 20, height: 60 };
        let msz_glyph = Size { width: 18, height: 36 };
        let nsz_cell = Size { width: 40, height: 60 };
        let nsz_glyph = Size { width: 36, height: 36 };

        // 1. Half-width (MSZ) full-width parenthesis `（` followed by an NSZ run with a
        // semi-transparent black background box: `（` must fit inside its 20-dot cell (200..240 at
        // 1920x1080) and never be darkened by the following run's background box.
        let paren_screen = Screen {
            plane: Size { width: 960, height: 540 },
            runs: vec![
                Run {
                    x: 100,
                    y: 400,
                    cell: msz_cell,
                    glyph: msz_glyph,
                    fg: white,
                    bg: half_black,
                    glyphs: vec![Glyph::Char('（')],
                },
                Run {
                    x: 120,
                    y: 400,
                    cell: nsz_cell,
                    glyph: nsz_glyph,
                    fg: white,
                    bg: half_black,
                    glyphs: vec![Glyph::Char('\u{3000}')],
                },
            ],
        };
        let mut canvas = RgbImage {
            width: 1920,
            height: 1080,
            data: vec![0; 1920 * 1080 * 3],
        };
        burn_caption(&mut canvas, &paren_screen, None);
        let data = &canvas.data;
        let max_in_next_cell = (800..920)
            .flat_map(|y| (241..320).map(move |x| data[(y * 1920 + x) * 3]))
            .max()
            .unwrap_or(0);
        assert_eq!(
            max_in_next_cell, 0,
            "MSZ `（` bled into the next cell (max red={max_in_next_cell})"
        );

        // Even if a proportional glyph extends across a run boundary, a later run's background
        // `<rect>` must never paint over an earlier run's foreground text. Compare contiguous
        // background boxes at a fractional scale (2000x1125) for subpixel seam uniformity too.
        let mut bright = RgbImage {
            width: 2000,
            height: 1125,
            data: vec![240; 2000 * 1125 * 3],
        };
        let seam_screen = Screen {
            plane: Size { width: 960, height: 540 },
            runs: vec![
                Run {
                    x: 110,
                    y: 400,
                    cell: msz_cell,
                    glyph: msz_glyph,
                    fg: white,
                    bg: half_black,
                    glyphs: vec![Glyph::Char(' ')],
                },
                Run {
                    x: 130,
                    y: 400,
                    cell: nsz_cell,
                    glyph: nsz_glyph,
                    fg: white,
                    bg: half_black,
                    glyphs: vec![Glyph::Char('\u{3000}')],
                },
            ],
        };
        burn_caption(&mut bright, &seam_screen, None);
        // Plane x=110..170 -> canvas x=229.17..354.17, y=400 -> 833.3..958.3.
        let row_vals: Vec<u8> = (232..350)
            .map(|x| bright.data[(850 * 2000 + x) * 3])
            .collect();
        let min_v = *row_vals.iter().min().unwrap();
        let max_v = *row_vals.iter().max().unwrap();
        assert_eq!(
            min_v, max_v,
            "contiguous MSZ/NSZ background boxes should have no seam: min={min_v} max={max_v}"
        );

        // 2. Half-width (MSZ) Katakana `ア` in cell 100..120 (canvas x=200..240) must not bleed
        // into adjacent MSZ Katakana cell 120..140 (canvas x=240..280).
        let kana_screen = Screen {
            plane: Size { width: 960, height: 540 },
            runs: vec![Run {
                x: 100,
                y: 400,
                cell: msz_cell,
                glyph: msz_glyph,
                fg: white,
                bg: half_black,
                glyphs: vec![Glyph::Char('ア')],
            }],
        };
        let mut kana_canvas = RgbImage {
            width: 1920,
            height: 1080,
            data: vec![0; 1920 * 1080 * 3],
        };
        burn_caption(&mut kana_canvas, &kana_screen, None);
        let kdata = &kana_canvas.data;
        let kana_drawn: usize = (800..920)
            .flat_map(|y| (200..240).map(move |x| usize::from(kdata[(y * 1920 + x) * 3] > 0)))
            .sum();
        let kana_bleed_right: usize = (800..920)
            .flat_map(|y| (241..280).map(move |x| usize::from(kdata[(y * 1920 + x) * 3] > 0)))
            .sum();
        let kana_bleed_left: usize = (800..920)
            .flat_map(|y| (160..199).map(move |x| usize::from(kdata[(y * 1920 + x) * 3] > 0)))
            .sum();
        assert!(kana_drawn > 200, "MSZ Katakana drew {kana_drawn} pixels");
        assert_eq!(kana_bleed_right, 0, "MSZ Katakana bled {kana_bleed_right} px into next cell");
        assert_eq!(kana_bleed_left, 0, "MSZ Katakana bled {kana_bleed_left} px into previous cell");

        // 3. Wide proportional ASCII (`W`) in MSZ also fits its cell without bleeding.
        let wide_ascii = Screen {
            plane: Size { width: 960, height: 540 },
            runs: vec![Run {
                x: 100,
                y: 400,
                cell: msz_cell,
                glyph: msz_glyph,
                fg: white,
                bg: half_black,
                glyphs: vec![Glyph::Char('W')],
            }],
        };
        let mut ascii_canvas = RgbImage {
            width: 1920,
            height: 1080,
            data: vec![0; 1920 * 1080 * 3],
        };
        burn_caption(&mut ascii_canvas, &wide_ascii, None);
        let adata = &ascii_canvas.data;
        let ascii_bleed_right: usize = (800..920)
            .flat_map(|y| (241..280).map(move |x| usize::from(adata[(y * 1920 + x) * 3] > 0)))
            .sum();
        assert_eq!(ascii_bleed_right, 0, "MSZ `W` bled {ascii_bleed_right} px into next cell");

        // 4. Even when an oversized glyph intentionally overhangs into the following run, the
        // following run's background box must sit behind it rather than darkening it to ~127.
        let overhang = Screen {
            plane: Size { width: 960, height: 540 },
            runs: vec![
                Run {
                    x: 100,
                    y: 400,
                    cell: msz_cell,
                    glyph: Size { width: 54, height: 36 },
                    fg: white,
                    bg: half_black,
                    glyphs: vec![Glyph::Char('（')],
                },
                Run {
                    x: 120,
                    y: 400,
                    cell: nsz_cell,
                    glyph: nsz_glyph,
                    fg: white,
                    bg: half_black,
                    glyphs: vec![Glyph::Char('\u{3000}')],
                },
            ],
        };
        let mut overhang_canvas = RgbImage {
            width: 1920,
            height: 1080,
            data: vec![0; 1920 * 1080 * 3],
        };
        burn_caption(&mut overhang_canvas, &overhang, None);
        let odata = &overhang_canvas.data;
        let peak_overhang = (800..920)
            .flat_map(|y| (241..275).map(move |x| odata[(y * 1920 + x) * 3]))
            .max()
            .unwrap_or(0);
        assert_eq!(peak_overhang, 255, "overhanging stroke was darkened by next run's box (peak={peak_overhang})");
    }
}
