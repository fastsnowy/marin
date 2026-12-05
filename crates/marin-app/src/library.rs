//! The library window: recordings (local `.ts` files, EPGStation, KonomiTV) and captures, grouped
//! by series in a two-pane browser.
//!
//! Folders are scanned and the recorder is asked on background threads; the window only groups
//! and draws what came back. Capture thumbnails decode lazily, only for the rows on screen, into a
//! bounded cache of small GPU images that the window releases when it closes.

#![allow(dead_code, reason = "main.rs opens LibraryWindow from Wave 3 on")]

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::File;
use std::io::{BufReader, Read};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use gpui::{
    AnyElement, App, Bounds, ClickEvent, ClipboardItem, Context, Corners, Entity, FocusHandle, FontWeight, Image, ImageFormat, KeyDownEvent, MouseButton,
    Pixels, Render, RenderImage, ScrollStrategy, SharedString, Subscription, Task, TitlebarOptions, UniformListScrollHandle, Window, WindowBounds,
    WindowHandle, WindowOptions, canvas, div, point, prelude::*, px, size, uniform_list,
};
use marin_core::chapter::{extract_series_title, load_sidecar_chapters};
use marin_guide::Millis;
use marin_source::{RecordedProgram, RecorderKind};

use crate::icons::Icon;
use crate::prefs::{self, Prefs};
use crate::search::SearchField;
use crate::theme::{self, ACCENT, BODY, BORDER, CAPTION, FILL, FILL_ACTIVE, FILL_HOVER, R_MD, R_SM, SMALL, TEXT, TEXT_2, TEXT_3, TITLE, WARN};
use crate::{jst, record};

const TITLE_BAR_H: f32 = 44.;
const WINDOW_BG: u32 = 0x16171CFF;
const BAR_BG: u32 = 0x111217FF;
const SERIES_PANE_W: f32 = 260.;
const CONTENT_PAD: f32 = 20.;

const CARD_W: f32 = 210.;
const CARD_THUMB_H: f32 = 118.;
const CARD_GAP: f32 = 14.;
/// Thumbnail area plus two lines of text.
const CARD_H: f32 = CARD_THUMB_H + 50.;

/// Thumbnails are decoded to fit this box: about 230 KB of BGRA each.
const THUMB_W: u32 = 320;
const THUMB_H: u32 = 180;
/// Thumbnails kept on the GPU at once; the least recently drawn go first.
const THUMB_CACHE_CAP: usize = 240;
/// Requests waiting for a decoder. Scrolling past rows piles up requests for rows already gone,
/// so the oldest are dropped and the newest decode first.
const THUMB_QUEUE_CAP: usize = 64;
const THUMB_WORKERS: usize = 2;

/// Remote recordings asked for in one go.
const REMOTE_LIMIT: usize = 200;

/// Where uncategorised captures go.
pub const UNSORTED: &str = "未分類";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LibraryTab {
    Recordings,
    Captures,
}

impl LibraryTab {
    fn index(self) -> usize {
        match self {
            LibraryTab::Recordings => 0,
            LibraryTab::Captures => 1,
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Data model
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum RecordingSource {
    Local,
    EpgStation,
    KonomiTv,
}

impl RecordingSource {
    pub fn label(self) -> &'static str {
        match self {
            RecordingSource::Local => "ローカル",
            RecordingSource::EpgStation => "EPGStation",
            RecordingSource::KonomiTv => "KonomiTV",
        }
    }
}

/// What "再生" opens.
#[derive(Clone, Debug, PartialEq)]
pub enum RecordingTarget {
    Local(PathBuf),
    Remote(Box<RecordedProgram>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct RecordingEntry {
    pub series_title: String,
    pub title: String,
    pub source: RecordingSource,
    pub channel: Option<String>,
    /// Broadcast start (the file name's stamp, or the recorder's), else the file's mtime.
    pub at: Millis,
    pub duration_ms: Option<u64>,
    pub size_bytes: Option<u64>,
    pub chapter_count: usize,
    /// Whether marin's player can open it: local files always, remote ones only as raw MPEG-TS.
    pub playable: bool,
    pub target: RecordingTarget,
}

impl RecordingEntry {
    pub fn local_path(&self) -> Option<&Path> {
        match &self.target {
            RecordingTarget::Local(path) => Some(path),
            RecordingTarget::Remote(_) => None,
        }
    }

    /// Maps a recorder's programme. Its series title wins; an empty one is derived from the title.
    pub fn from_recorded(program: RecordedProgram) -> Self {
        let source = match program.backend {
            RecorderKind::KonomiTv => RecordingSource::KonomiTv,
            _ => RecordingSource::EpgStation,
        };
        let series = program.series_title.trim();
        let series_title = if series.is_empty() { extract_series_title(&program.title) } else { series.to_owned() };
        RecordingEntry {
            series_title,
            title: program.title.clone(),
            source,
            channel: program.channel_name.clone(),
            at: program.start_at,
            duration_ms: (program.duration_ms > 0).then_some(program.duration_ms),
            size_bytes: program.size_bytes,
            chapter_count: program.chapters.len(),
            playable: program.is_mpeg_ts && !program.stream_url.is_empty(),
            target: RecordingTarget::Remote(Box::new(program)),
        }
    }
}

/// The `marin-capture/1` metadata a capture PNG carries in its iTXt chunk.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CaptureMeta {
    pub work: Option<String>,
    pub episode: Option<String>,
    pub program: Option<String>,
    pub service: Option<String>,
    pub captured_at: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CaptureEntry {
    pub path: PathBuf,
    pub series_title: String,
    pub file_name: String,
    pub modified_ms: Millis,
    pub meta: CaptureMeta,
}

impl CaptureEntry {
    /// The episode when the metadata names one, else the file name without its extension.
    pub fn label(&self) -> String {
        self.meta.episode.clone().unwrap_or_else(|| self.path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| self.file_name.clone()))
    }
}

/// What grouping and searching need from an entry.
pub trait LibraryItem {
    fn series_title(&self) -> &str;
    /// Newest first.
    fn sort_key(&self) -> Millis;
    /// Whether any of the entry's own text holds `needle`, which is already lowercase.
    fn matches(&self, needle: &str) -> bool;
}

fn contains(haystack: &str, needle: &str) -> bool {
    haystack.to_lowercase().contains(needle)
}

impl LibraryItem for RecordingEntry {
    fn series_title(&self) -> &str {
        &self.series_title
    }

    fn sort_key(&self) -> Millis {
        self.at
    }

    fn matches(&self, needle: &str) -> bool {
        contains(&self.title, needle) || self.channel.as_deref().is_some_and(|c| contains(c, needle))
    }
}

impl LibraryItem for CaptureEntry {
    fn series_title(&self) -> &str {
        &self.series_title
    }

    fn sort_key(&self) -> Millis {
        self.modified_ms
    }

    fn matches(&self, needle: &str) -> bool {
        let m = &self.meta;
        contains(&self.file_name, needle) || [&m.work, &m.episode, &m.program, &m.service].into_iter().flatten().any(|s| contains(s, needle))
    }
}

/// One series and the indices of its entries, newest first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SeriesGroup {
    pub title: String,
    pub items: Vec<usize>,
    /// The newest entry's `sort_key`.
    pub latest: Millis,
}

/// Groups `items` by series, newest series first, after the search: a series whose name matches
/// `query` keeps every entry, otherwise only the entries that match are kept. Case is ignored and
/// a blank query keeps everything.
pub fn group_by_series<T: LibraryItem>(items: &[T], query: &str) -> Vec<SeriesGroup> {
    let needle = query.trim().to_lowercase();
    let mut by_title: HashMap<&str, Vec<usize>> = HashMap::new();
    for (i, item) in items.iter().enumerate() {
        by_title.entry(item.series_title()).or_default().push(i);
    }
    let mut groups: Vec<SeriesGroup> = by_title
        .into_iter()
        .filter_map(|(title, mut indices)| {
            if !needle.is_empty() && !contains(title, &needle) {
                indices.retain(|&i| items[i].matches(&needle));
            }
            indices.sort_by_key(|&i| std::cmp::Reverse(items[i].sort_key()));
            let latest = items[*indices.first()?].sort_key();
            Some(SeriesGroup { title: title.to_owned(), items: indices, latest })
        })
        .collect();
    groups.sort_by(|a, b| b.latest.cmp(&a.latest).then_with(|| a.title.cmp(&b.title)));
    groups
}

/// Every entry the groups kept, newest first, for "すべて".
pub fn all_items<T: LibraryItem>(items: &[T], groups: &[SeriesGroup]) -> Vec<usize> {
    let mut all: Vec<usize> = groups.iter().flat_map(|g| g.items.iter().copied()).collect();
    all.sort_by_key(|&i| std::cmp::Reverse(items[i].sort_key()));
    all
}

// ---------------------------------------------------------------------------------------------
// Scanning
// ---------------------------------------------------------------------------------------------

/// Files in `root` and in its direct subfolders (depth 2) whose extension is one of `exts`, each
/// with the subfolder it was found in. Hidden entries are skipped; an unreadable folder is empty.
fn walk_depth2(root: &Path, exts: &[&str]) -> Vec<(PathBuf, Option<String>)> {
    let wanted = |path: &Path| path.extension().and_then(|e| e.to_str()).is_some_and(|e| exts.iter().any(|x| e.eq_ignore_ascii_case(x)));
    let hidden = |name: &std::ffi::OsStr| name.to_string_lossy().starts_with('.');
    let mut found = Vec::new();
    let Ok(top) = std::fs::read_dir(root) else { return found };
    for entry in top.flatten() {
        if hidden(&entry.file_name()) {
            continue;
        }
        let path = entry.path();
        let Ok(kind) = entry.file_type() else { continue };
        if kind.is_dir() {
            let series = entry.file_name().to_string_lossy().into_owned();
            let Ok(inner) = std::fs::read_dir(&path) else { continue };
            for file in inner.flatten() {
                let file_path = file.path();
                if !hidden(&file.file_name()) && file.file_type().is_ok_and(|t| t.is_file()) && wanted(&file_path) {
                    found.push((file_path, Some(series.clone())));
                }
            }
        } else if kind.is_file() && wanted(&path) {
            found.push((path, None));
        }
    }
    found
}

fn modified_ms(meta: &std::fs::Metadata) -> Millis {
    meta.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_millis() as Millis)
}

/// Local recordings in `record_dir` and its series subfolders. A file in a subfolder belongs to
/// the series the folder names; a file directly in `record_dir` (saved before series folders)
/// gets its series from its name.
pub fn scan_local_recordings(record_dir: &Path) -> Vec<RecordingEntry> {
    walk_depth2(record_dir, &["ts", "m2ts"])
        .into_iter()
        .filter_map(|(path, folder)| {
            let meta = std::fs::metadata(&path).ok()?;
            let stem = path.file_stem()?.to_string_lossy().into_owned();
            let (stamp, rest) = split_stamp(&stem);
            let title = strip_copy_number(rest).to_owned();
            let title = if title.is_empty() { stem.clone() } else { title };
            let series_title = folder.unwrap_or_else(|| extract_series_title(&title));
            let chapter_count = load_sidecar_chapters(&path, None).len();
            Some(RecordingEntry {
                series_title,
                title,
                source: RecordingSource::Local,
                channel: None,
                at: stamp.unwrap_or_else(|| modified_ms(&meta)),
                duration_ms: None,
                size_bytes: Some(meta.len()),
                chapter_count,
                playable: true,
                target: RecordingTarget::Local(path),
            })
        })
        .collect()
}

/// Captures in `capture_dir` and its subfolders. A subfolder names the series; otherwise the PNG
/// metadata's work, else its programme's series title, else [`UNSORTED`].
pub fn scan_captures(capture_dir: &Path) -> Vec<CaptureEntry> {
    walk_depth2(capture_dir, &["png", "jpg", "jpeg"])
        .into_iter()
        .filter_map(|(path, folder)| {
            let modified_ms = modified_ms(&std::fs::metadata(&path).ok()?);
            let meta = read_capture_meta(&path).unwrap_or_default();
            let series_title = folder
                .or_else(|| meta.work.clone())
                .or_else(|| meta.program.as_deref().map(extract_series_title).filter(|s| !s.is_empty()))
                .unwrap_or_else(|| UNSORTED.to_owned());
            let file_name = path.file_name()?.to_string_lossy().into_owned();
            Some(CaptureEntry { path, series_title, file_name, modified_ms, meta })
        })
        .collect()
}

/// `2026-12-05 2134 rest` as (the JST time, `rest`); a name without the stamp is all `rest`.
fn split_stamp(stem: &str) -> (Option<Millis>, &str) {
    let b = stem.as_bytes();
    let digits = |r: Range<usize>| b[r.clone()].iter().all(u8::is_ascii_digit).then(|| stem[r].parse::<i64>().ok()).flatten();
    if b.len() < 15 || b[4] != b'-' || b[7] != b'-' || b[10] != b' ' {
        return (None, stem);
    }
    let (Some(y), Some(mo), Some(d), Some(h), Some(mi)) = (digits(0..4), digits(5..7), digits(8..10), digits(11..13), digits(13..15)) else {
        return (None, stem);
    };
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || h > 23 || mi > 59 || (b.len() > 15 && b[15] != b' ') {
        return (None, stem);
    }
    let minutes = days_from_civil(y, mo, d) * 24 * 60 + h * 60 + mi;
    (Some(minutes * jst::MINUTE - 9 * jst::HOUR), stem[15..].trim_start())
}

/// Days since 1970-01-01 of a proleptic Gregorian date (Howard Hinnant's days_from_civil).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// `name (2)` as `name`: the number `record` adds when a file name is taken.
fn strip_copy_number(name: &str) -> &str {
    let trimmed = name.trim_end();
    let Some(inner) = trimmed.strip_suffix(')') else { return trimmed };
    let Some(open) = inner.rfind(" (") else { return trimmed };
    let number = &inner[open + 2..];
    if !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit()) { inner[..open].trim_end() } else { trimmed }
}

const PNG_SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1A, b'\n'];
/// Larger text chunks are someone else's.
const MAX_ITXT: usize = 256 * 1024;

/// The `marin-capture/1` metadata of a PNG, read chunk by chunk from the start of the file. It
/// stops at the first `IDAT`, where the metadata marin writes always precedes the pixels, so no
/// image data is read or decoded.
pub fn read_capture_meta(path: &Path) -> Option<CaptureMeta> {
    let mut file = BufReader::new(File::open(path).ok()?);
    let mut signature = [0; 8];
    file.read_exact(&mut signature).ok()?;
    if signature != PNG_SIGNATURE {
        return None;
    }
    loop {
        let mut head = [0; 8];
        file.read_exact(&mut head).ok()?;
        let len = u32::from_be_bytes([head[0], head[1], head[2], head[3]]) as usize;
        match &head[4..] {
            b"IDAT" | b"IEND" => return None,
            b"iTXt" if len <= MAX_ITXT => {
                let mut data = vec![0; len];
                file.read_exact(&mut data).ok()?;
                file.seek_relative(4).ok()?;
                if let Some(meta) = parse_marin_itxt(&data) {
                    return Some(meta);
                }
            }
            _ => file.seek_relative(len as i64 + 4).ok()?,
        }
    }
}

/// An uncompressed iTXt chunk's text, if it is `marin-capture/1` JSON.
fn parse_marin_itxt(data: &[u8]) -> Option<CaptureMeta> {
    let keyword_end = data.iter().position(|&b| b == 0)?;
    let rest = data.get(keyword_end + 1..)?;
    let (&compressed, rest) = rest.split_first()?;
    if compressed != 0 {
        return None;
    }
    let rest = rest.get(1..)?;
    let language_end = rest.iter().position(|&b| b == 0)?;
    let rest = &rest[language_end + 1..];
    let translated_end = rest.iter().position(|&b| b == 0)?;
    let json: serde_json::Value = serde_json::from_slice(&rest[translated_end + 1..]).ok()?;
    if json.get("format")?.as_str()? != "marin-capture/1" {
        return None;
    }
    let field = |key: &str| json.get(key).and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
    Some(CaptureMeta { work: field("work"), episode: field("episode"), program: field("program"), service: field("service"), captured_at: field("captured_at") })
}

/// The image at `path`, scaled down to fit `max_w`×`max_h`, as the BGRA image GPUI draws, and its
/// aspect ratio. Only PNG decodes: marin-app's `image` has no JPEG decoder.
fn decode_fit(path: &Path, max_w: u32, max_h: u32) -> Option<(Arc<RenderImage>, f32)> {
    let bytes = std::fs::read(path).ok()?;
    let rgba = image::load_from_memory(&bytes).ok()?.into_rgba8();
    let (w, h) = rgba.dimensions();
    if w == 0 || h == 0 {
        return None;
    }
    let scale = (max_w as f32 / w as f32).min(max_h as f32 / h as f32).min(1.);
    let (tw, th) = (((w as f32 * scale).round() as u32).max(1), ((h as f32 * scale).round() as u32).max(1));
    let mut out = if (tw, th) == (w, h) { rgba } else { image::imageops::thumbnail(&rgba, tw, th) };
    for px in out.pixels_mut() {
        px.0.swap(0, 2);
    }
    Some((Arc::new(RenderImage::new([image::Frame::new(out)])), w as f32 / h as f32))
}

// ---------------------------------------------------------------------------------------------
// Thumbnails
// ---------------------------------------------------------------------------------------------

enum ThumbSlot {
    Ready { image: Arc<RenderImage>, aspect: f32, last_used: u64 },
    /// Not decodable (a JPEG, a broken file): drawn as a placeholder and not retried until 更新.
    Failed,
}

#[derive(Default)]
struct Thumbs {
    slots: HashMap<PathBuf, ThumbSlot>,
    queue: VecDeque<PathBuf>,
    queued: HashSet<PathBuf>,
    workers: usize,
    /// Bumped each frame, so eviction can tell what was drawn recently.
    frame: u64,
    ready: usize,
}

impl Thumbs {
    /// The thumbnail of `path` if it is ready; otherwise asks for it.
    fn get(&mut self, path: &Path) -> Option<(Arc<RenderImage>, f32)> {
        match self.slots.get_mut(path) {
            Some(ThumbSlot::Ready { image, aspect, last_used }) => {
                *last_used = self.frame;
                Some((image.clone(), *aspect))
            }
            Some(ThumbSlot::Failed) => None,
            None => {
                if self.queued.insert(path.to_owned()) {
                    self.queue.push_back(path.to_owned());
                    if self.queue.len() > THUMB_QUEUE_CAP
                        && let Some(stale) = self.queue.pop_front()
                    {
                        self.queued.remove(&stale);
                    }
                }
                None
            }
        }
    }

    fn next_request(&mut self) -> Option<PathBuf> {
        let next = self.queue.pop_back();
        match &next {
            Some(path) => {
                self.queued.remove(path);
            }
            None => self.workers -= 1,
        }
        next
    }

    /// Stores a decoded thumbnail, evicting the least recently drawn into `retired` past the cap.
    fn insert(&mut self, path: PathBuf, decoded: Option<(Arc<RenderImage>, f32)>, retired: &mut Vec<Arc<RenderImage>>) {
        let slot = match decoded {
            Some((image, aspect)) => ThumbSlot::Ready { image, aspect, last_used: self.frame },
            None => ThumbSlot::Failed,
        };
        if matches!(slot, ThumbSlot::Ready { .. }) {
            self.ready += 1;
        }
        if let Some(ThumbSlot::Ready { image, .. }) = self.slots.insert(path, slot) {
            self.ready -= 1;
            retired.push(image);
        }
        while self.ready > THUMB_CACHE_CAP {
            let oldest = self.slots.iter().filter_map(|(p, s)| match s {
                ThumbSlot::Ready { last_used, .. } => Some((*last_used, p.clone())),
                ThumbSlot::Failed => None,
            });
            let Some((_, path)) = oldest.min_by_key(|(used, _)| *used) else { break };
            if let Some(ThumbSlot::Ready { image, .. }) = self.slots.remove(&path) {
                self.ready -= 1;
                retired.push(image);
            }
        }
    }

    /// Drops every thumbnail into `retired` and forgets pending requests.
    fn clear(&mut self, retired: &mut Vec<Arc<RenderImage>>) {
        for (_, slot) in self.slots.drain() {
            if let ThumbSlot::Ready { image, .. } = slot {
                retired.push(image);
            }
        }
        self.queue.clear();
        self.queued.clear();
        self.ready = 0;
    }
}

// ---------------------------------------------------------------------------------------------
// Window
// ---------------------------------------------------------------------------------------------

/// The settings a scan depends on; a change re-scans only what it affects.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Sources {
    record_dir: PathBuf,
    capture_dir: PathBuf,
    recorder: Option<(RecorderKind, String)>,
}

impl Sources {
    fn read(cx: &App) -> Self {
        let s = prefs::get(cx);
        let recorder = (s.recorder_kind != RecorderKind::None).then(|| (s.recorder_kind, s.recorder_url.clone().unwrap_or_default()));
        Sources { record_dir: prefs::record_dir(cx), capture_dir: prefs::capture_dir(cx), recorder }
    }
}

struct Preview {
    entry: CaptureEntry,
    image: Option<(Arc<RenderImage>, f32)>,
    loading: bool,
    note: Option<String>,
    _load: Task<()>,
}

pub struct LibraryWindow {
    tab: LibraryTab,
    focus: FocusHandle,
    search: Entity<SearchField>,
    /// The selected series per tab; `None` is "すべて".
    selected: [Option<String>; 2],
    sources: Sources,
    local: Vec<RecordingEntry>,
    remote: Vec<RecordingEntry>,
    /// `local` then `remote`, rebuilt when either changes.
    recordings: Vec<RecordingEntry>,
    captures: Vec<CaptureEntry>,
    local_loading: bool,
    remote_loading: bool,
    captures_loading: bool,
    remote_error: Option<String>,
    note: Option<String>,
    _local_scan: Option<Task<()>>,
    _remote_fetch: Option<Task<()>>,
    _capture_scan: Option<Task<()>>,
    thumbs: Thumbs,
    preview: Option<Preview>,
    /// GPU images no longer drawn, released through `Window::drop_image` at the next render.
    retired: Vec<Arc<RenderImage>>,
    capture_scroll: UniformListScrollHandle,
    _observers: Vec<Subscription>,
}

impl LibraryWindow {
    /// Opens the library on the recordings, or brings the open one to the front as it is.
    pub fn open(cx: &mut App) -> Option<WindowHandle<Self>> {
        if let Some(open) = cx.windows().into_iter().find_map(|w| w.downcast::<LibraryWindow>()) {
            let _ = open.update(cx, |_, window, _| window.activate_window());
            return Some(open);
        }
        Self::open_tab(LibraryTab::Recordings, cx)
    }

    /// Opens the library on `tab`, or switches the open one to `tab` and brings it to the front.
    pub fn open_tab(tab: LibraryTab, cx: &mut App) -> Option<WindowHandle<Self>> {
        if let Some(open) = cx.windows().into_iter().find_map(|w| w.downcast::<LibraryWindow>()) {
            let _ = open.update(cx, |this, window, cx| {
                this.set_tab(tab, cx);
                window.activate_window();
            });
            return Some(open);
        }
        let bounds = Bounds::centered(None, size(px(1120.), px(700.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions { title: Some("ライブラリ".into()), appears_transparent: true, traffic_light_position: Some(point(px(14.), px(16.))) }),
            window_min_size: Some(size(px(760.), px(480.))),
            ..Default::default()
        };
        let opened = cx.open_window(options, |window, cx| {
            let entity = cx.new(|cx| LibraryWindow::new(tab, window, cx));
            let weak = entity.downgrade();
            window.on_window_should_close(cx, move |window, cx| {
                let _ = weak.update(cx, |this, _| this.release(window));
                true
            });
            entity
        });
        match opened {
            Ok(handle) => {
                cx.activate(true);
                println!("library: open tab={tab:?}");
                Some(handle)
            }
            Err(e) => {
                eprintln!("marin: open library window failed: {e}");
                None
            }
        }
    }

    fn new(tab: LibraryTab, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let search = cx.new(|cx| SearchField::with_initial(String::new(), "シリーズ・タイトルを検索", cx));
        let observers = vec![
            cx.observe(&search, |_, _, cx| cx.notify()),
            cx.observe_global::<Prefs>(|this: &mut Self, cx| this.prefs_changed(cx)),
        ];
        let mut this = LibraryWindow {
            tab,
            focus,
            search,
            selected: [None, None],
            sources: Sources::read(cx),
            local: Vec::new(),
            remote: Vec::new(),
            recordings: Vec::new(),
            captures: Vec::new(),
            local_loading: false,
            remote_loading: false,
            captures_loading: false,
            remote_error: None,
            note: None,
            _local_scan: None,
            _remote_fetch: None,
            _capture_scan: None,
            thumbs: Thumbs::default(),
            preview: None,
            retired: Vec::new(),
            capture_scroll: UniformListScrollHandle::new(),
            _observers: observers,
        };
        this.scan_local(cx);
        this.fetch_remote(cx);
        this.scan_captures(cx);
        this
    }

    fn set_tab(&mut self, tab: LibraryTab, cx: &mut Context<Self>) {
        if self.tab != tab {
            self.tab = tab;
            self.note = None;
            cx.notify();
        }
    }

    fn select(&mut self, series: Option<String>, cx: &mut Context<Self>) {
        self.selected[self.tab.index()] = series;
        if self.tab == LibraryTab::Captures {
            self.capture_scroll.scroll_to_item(0, ScrollStrategy::Top);
        }
        cx.notify();
    }

    fn prefs_changed(&mut self, cx: &mut Context<Self>) {
        let next = Sources::read(cx);
        let prev = std::mem::replace(&mut self.sources, next.clone());
        if prev.record_dir != next.record_dir {
            self.scan_local(cx);
        }
        if prev.recorder != next.recorder {
            self.fetch_remote(cx);
        }
        if prev.capture_dir != next.capture_dir {
            self.thumbs.clear(&mut self.retired);
            self.scan_captures(cx);
        }
        cx.notify();
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.note = None;
        match self.tab {
            LibraryTab::Recordings => {
                self.scan_local(cx);
                self.fetch_remote(cx);
            }
            LibraryTab::Captures => {
                self.thumbs.clear(&mut self.retired);
                self.scan_captures(cx);
            }
        }
        cx.notify();
    }

    fn rebuild_recordings(&mut self) {
        self.recordings = self.local.iter().chain(&self.remote).cloned().collect();
    }

    fn scan_local(&mut self, cx: &mut Context<Self>) {
        let dir = self.sources.record_dir.clone();
        self.local_loading = true;
        self._local_scan = Some(cx.spawn(async move |this, cx| {
            let found = cx.background_executor().spawn(async move { scan_local_recordings(&dir) }).await;
            let _ = this.update(cx, |this, cx| {
                println!("library: local recordings={}", found.len());
                this.local = found;
                this.local_loading = false;
                this.rebuild_recordings();
                cx.notify();
            });
        }));
    }

    fn fetch_remote(&mut self, cx: &mut Context<Self>) {
        self.remote_error = None;
        let Some(client) = prefs::recorder_client(cx) else {
            self.remote.clear();
            self.remote_loading = false;
            self._remote_fetch = None;
            self.rebuild_recordings();
            return;
        };
        let source = match client.kind() {
            RecorderKind::KonomiTv => RecordingSource::KonomiTv,
            _ => RecordingSource::EpgStation,
        };
        self.remote_loading = true;
        self._remote_fetch = Some(cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { crate::tokio_runtime().block_on(client.recorded(REMOTE_LIMIT, 0)) }).await;
            let _ = this.update(cx, |this, cx| {
                this.remote_loading = false;
                match result {
                    Ok(programs) => {
                        println!("library: remote recordings={}", programs.len());
                        this.remote = programs.into_iter().map(RecordingEntry::from_recorded).collect();
                    }
                    Err(e) => {
                        eprintln!("marin: library: {}: {e}", source.label());
                        this.remote.clear();
                        this.remote_error = Some(format!("{} に接続できません", source.label()));
                    }
                }
                this.rebuild_recordings();
                cx.notify();
            });
        }));
    }

    fn scan_captures(&mut self, cx: &mut Context<Self>) {
        let dir = self.sources.capture_dir.clone();
        self.captures_loading = true;
        self._capture_scan = Some(cx.spawn(async move |this, cx| {
            let found = cx.background_executor().spawn(async move { scan_captures(&dir) }).await;
            let _ = this.update(cx, |this, cx| {
                println!("library: captures={}", found.len());
                this.captures = found;
                this.captures_loading = false;
                cx.notify();
            });
        }));
    }

    /// Starts decoders for queued thumbnails, up to `THUMB_WORKERS` at once.
    fn pump_thumbs(&mut self, cx: &mut Context<Self>) {
        while self.thumbs.workers < THUMB_WORKERS && !self.thumbs.queue.is_empty() {
            self.thumbs.workers += 1;
            cx.spawn(async move |this, cx| {
                loop {
                    let Ok(Some(path)) = this.update(cx, |this, _| this.thumbs.next_request()) else { break };
                    let source = path.clone();
                    let decoded = cx.background_executor().spawn(async move { decode_fit(&source, THUMB_W, THUMB_H) }).await;
                    let stored = this.update(cx, |this, cx| {
                        this.thumbs.insert(path, decoded, &mut this.retired);
                        cx.notify();
                    });
                    if stored.is_err() {
                        break;
                    }
                }
            })
            .detach();
        }
    }

    fn open_preview(&mut self, entry: CaptureEntry, cx: &mut Context<Self>) {
        self.close_preview();
        let path = entry.path.clone();
        let load = cx.spawn(async move |this, cx| {
            let decoded = cx.background_executor().spawn(async move { decode_fit(&path, 1920, 1080) }).await;
            let _ = this.update(cx, |this, cx| {
                match this.preview.as_mut() {
                    Some(preview) if preview.image.is_none() => {
                        preview.image = decoded;
                        preview.loading = false;
                    }
                    _ => this.retired.extend(decoded.map(|(image, _)| image)),
                }
                cx.notify();
            });
        });
        self.preview = Some(Preview { entry, image: None, loading: true, note: None, _load: load });
        cx.notify();
    }

    fn close_preview(&mut self) {
        if let Some(preview) = self.preview.take() {
            self.retired.extend(preview.image.map(|(image, _)| image));
        }
    }

    /// Releases every GPU image the window holds.
    fn release(&mut self, window: &mut Window) {
        self.close_preview();
        self.thumbs.clear(&mut self.retired);
        for image in self.retired.drain(..) {
            let _ = window.drop_image(image);
        }
    }

    fn on_key_down(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if ev.keystroke.key != "escape" || ev.keystroke.modifiers.modified() {
            return;
        }
        cx.stop_propagation();
        if self.preview.is_some() {
            self.close_preview();
            cx.notify();
        } else {
            self.release(window);
            window.remove_window();
        }
    }

    fn open_folder(&mut self, cx: &mut Context<Self>) {
        let dir = match self.tab {
            LibraryTab::Recordings => &self.sources.record_dir,
            LibraryTab::Captures => &self.sources.capture_dir,
        };
        match std::fs::create_dir_all(dir) {
            Ok(()) => cx.open_with_system(dir),
            Err(e) => {
                eprintln!("marin: library: {}: {e}", dir.display());
                self.note = Some(format!("フォルダを開けません: {e}"));
                cx.notify();
            }
        }
    }

    fn play(entry: &RecordingEntry, cx: &mut App) {
        if !entry.playable {
            return;
        }
        println!("library: play {:?} {}", entry.source, entry.title);
        match &entry.target {
            RecordingTarget::Local(path) => crate::open_local_ts_in_player(path.clone(), cx),
            RecordingTarget::Remote(program) => crate::open_recorded_in_player((**program).clone(), cx),
        }
    }

    fn copy_capture(&mut self, cx: &mut Context<Self>) {
        let Some(preview) = self.preview.as_mut() else { return };
        let path = &preview.entry.path;
        let format = match path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).as_deref() {
            Some("jpg" | "jpeg") => ImageFormat::Jpeg,
            _ => ImageFormat::Png,
        };
        preview.note = Some(match std::fs::read(path) {
            Ok(bytes) => {
                cx.write_to_clipboard(ClipboardItem::new_image(&Image::from_bytes(format, bytes)));
                println!("library: copied {}", path.display());
                "クリップボードにコピーしました".to_owned()
            }
            Err(e) => {
                eprintln!("marin: library: {}: {e}", path.display());
                format!("コピーできません: {e}")
            }
        });
        cx.notify();
    }
}

// ---------------------------------------------------------------------------------------------
// Rendering
// ---------------------------------------------------------------------------------------------

/// A small pill: a count, a source, a chapter count.
fn badge(text: impl Into<SharedString>, color: u32, bg: u32) -> gpui::Div {
    div().flex_none().h(px(20.)).px(px(8.)).flex().items_center().rounded_full().bg(theme::c(bg)).text_size(px(CAPTION)).text_color(theme::c(color)).child(text.into())
}

/// `30分`, `1時間05分`.
fn duration_label(ms: u64) -> String {
    let minutes = ms.div_ceil(60_000);
    if minutes >= 60 { format!("{}時間{:02}分", minutes / 60, minutes % 60) } else { format!("{minutes}分") }
}

fn when_label(t: Millis) -> String {
    format!("{} {}", jst::date(t), jst::hhmm(t))
}

/// `bounds` shrunk to `aspect`, centred.
fn fit(bounds: Bounds<Pixels>, aspect: f32) -> Bounds<Pixels> {
    let (w, h) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
    if w <= 0. || h <= 0. || aspect <= 0. {
        return bounds;
    }
    let (fw, fh) = if w / h > aspect { (h * aspect, h) } else { (w, w / aspect) };
    let origin = point(bounds.origin.x + px((w - fw) / 2.), bounds.origin.y + px((h - fh) / 2.));
    Bounds { origin, size: size(px(fw), px(fh)) }
}

fn image_canvas(image: Arc<RenderImage>, aspect: f32) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, (), window, _| {
            let target = fit(bounds, aspect);
            let _ = window.paint_image(target, target, Corners::default(), image, 0, false);
        },
    )
    .size_full()
}

/// The sources a group's recordings come from, as `ローカル・EPGStation`.
fn sources_label(items: &[RecordingEntry], indices: &[usize]) -> String {
    let mut sources: Vec<RecordingSource> = indices.iter().map(|&i| items[i].source).collect();
    sources.sort();
    sources.dedup();
    sources.iter().map(|s| s.label()).collect::<Vec<_>>().join("・")
}

impl LibraryWindow {
    fn status(&self) -> Option<(String, u32)> {
        let loading = match self.tab {
            LibraryTab::Recordings => self.local_loading || self.remote_loading,
            LibraryTab::Captures => self.captures_loading,
        };
        if loading {
            return Some(("読み込み中…".into(), TEXT_3));
        }
        if let Some(note) = &self.note {
            return Some((note.clone(), WARN));
        }
        match (&self.remote_error, self.tab) {
            (Some(e), LibraryTab::Recordings) => Some((e.clone(), WARN)),
            _ => None,
        }
    }

    fn render_title_bar(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tab = |id: &'static str, label: &'static str, target: LibraryTab| {
            (div().id(id).child(label).on_click(cx.listener(move |this, _, _, cx| this.set_tab(target, cx))), self.tab == target)
        };
        let tabs = theme::segmented([tab("library-tab-rec", "録画", LibraryTab::Recordings), tab("library-tab-cap", "キャプチャ", LibraryTab::Captures)]);
        let content = div()
            .min_w_0()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(10.))
            .child(div().flex_none().text_size(px(BODY)).font_weight(FontWeight::SEMIBOLD).child("ライブラリ"))
            .children(self.status().map(|(text, color)| div().min_w_0().truncate().text_size(px(CAPTION)).text_color(theme::c(color)).child(text)));
        let trailing = div()
            .flex_none()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.))
            .child(div().w(px(200.)).child(self.search.clone()))
            .child(theme::icon_button("library-refresh", Icon::Forward, 30.).on_click(cx.listener(|this, _, _, cx| this.refresh(cx))))
            .child(
                theme::button("library-open-folder", "フォルダを開く", Some(Icon::FolderOpen), false)
                    .h(px(30.))
                    .on_click(cx.listener(|this, _, _, cx| this.open_folder(cx))),
            );
        theme::title_bar("library-title-bar", window, Some(tabs.into_any_element()), content, Some(trailing.into_any_element()))
            .h(px(TITLE_BAR_H))
            .bg(theme::c(BAR_BG))
            .border_b_1()
            .border_color(theme::c(BORDER))
    }

    fn render_series_pane(&self, groups: &[SeriesGroup], total: usize, cx: &mut Context<Self>) -> impl IntoElement {
        let selected = self.selected[self.tab.index()].as_deref().filter(|s| groups.iter().any(|g| g.title == *s));
        let row = |id: gpui::ElementId, title: String, count: usize, sub: Option<String>, on: bool| {
            div()
                .id(id)
                .flex_none()
                .px(px(10.))
                .py(px(7.))
                .rounded(px(R_SM))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.))
                .cursor_pointer()
                .when(on, |d| d.bg(theme::c(FILL_ACTIVE)))
                .when(!on, |d| d.hover(|d| d.bg(theme::c(FILL_HOVER))))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(1.))
                        .child(div().truncate().text_size(px(BODY)).text_color(theme::c(if on { TEXT } else { TEXT_2 })).when(on, |d| d.font_weight(FontWeight::MEDIUM)).child(title))
                        .children(sub.map(|s| div().truncate().text_size(px(CAPTION)).text_color(theme::c(TEXT_3)).child(s))),
                )
                .child(badge(count.to_string(), TEXT_2, FILL))
        };
        let all = row("library-series-all".into(), "すべて".into(), total, None, selected.is_none()).on_click(cx.listener(|this, _, _, cx| this.select(None, cx)));
        let rows = groups.iter().enumerate().map(|(i, g)| {
            let sub = (self.tab == LibraryTab::Recordings).then(|| sources_label(&self.recordings, &g.items));
            let title = g.title.clone();
            row(("library-series", i).into(), g.title.clone(), g.items.len(), sub, selected == Some(g.title.as_str()))
                .on_click(cx.listener(move |this, _, _, cx| this.select(Some(title.clone()), cx)))
        });
        div()
            .id("library-series")
            .flex_none()
            .w(px(SERIES_PANE_W))
            .h_full()
            .overflow_y_scroll()
            .border_r_1()
            .border_color(theme::c(BORDER))
            .p(px(8.))
            .flex()
            .flex_col()
            .gap(px(2.))
            .child(all)
            .children(rows)
    }

    fn render_header(title: &str, count: usize) -> impl IntoElement {
        div()
            .flex_none()
            .px(px(CONTENT_PAD))
            .pt(px(16.))
            .pb(px(12.))
            .flex()
            .flex_row()
            .items_baseline()
            .gap(px(10.))
            .child(div().min_w_0().truncate().text_size(px(TITLE)).font_weight(FontWeight::SEMIBOLD).child(title.to_owned()))
            .child(div().flex_none().text_size(px(SMALL)).text_color(theme::c(TEXT_3)).child(format!("{count} 件")))
    }

    fn render_empty(&self, loading: bool) -> impl IntoElement {
        let (message, dir) = match self.tab {
            LibraryTab::Recordings => ("録画がありません", &self.sources.record_dir),
            LibraryTab::Captures => ("キャプチャがありません", &self.sources.capture_dir),
        };
        div()
            .flex_1()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(6.))
            .child(div().text_size(px(BODY)).text_color(theme::c(TEXT_2)).child(if loading { "読み込み中…" } else { message }))
            .child(div().text_size(px(CAPTION)).text_color(theme::c(TEXT_3)).child(dir.display().to_string()))
    }

    fn render_recording_row(ix: usize, entry: &RecordingEntry) -> AnyElement {
        let mut meta: Vec<String> = Vec::new();
        meta.extend(entry.channel.clone());
        meta.push(when_label(entry.at));
        meta.extend(entry.duration_ms.map(duration_label));
        meta.extend(entry.size_bytes.map(record::format_size));
        let glyph = if entry.source == RecordingSource::Local { Icon::Record } else { Icon::RadioTower };
        let play_entry = entry.clone();
        let row_entry = entry.clone();
        let play: AnyElement = if entry.playable {
            theme::button(("library-play", ix), "再生", Some(Icon::Play), true)
                .h(px(30.))
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    Self::play(&play_entry, cx);
                })
                .into_any_element()
        } else {
            div()
                .flex_none()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.))
                .child(div().text_size(px(CAPTION)).text_color(theme::c(TEXT_3)).child("TS 形式のみ再生可"))
                .child(
                    div()
                        .h(px(30.))
                        .px(px(14.))
                        .flex()
                        .items_center()
                        .gap(px(7.))
                        .rounded(px(R_MD))
                        .bg(theme::c(FILL))
                        .text_size(px(BODY))
                        .text_color(theme::c(TEXT_3))
                        .child(theme::icon(Icon::Play, 15., TEXT_3))
                        .child("再生"),
                )
                .into_any_element()
        };
        let reveal = entry.local_path().map(|path| {
            let path = path.to_owned();
            theme::icon_button_in(("library-reveal", ix), Icon::FolderOpen, 30., TEXT_2).on_click(move |_, _, cx| {
                cx.stop_propagation();
                cx.reveal_path(&path);
            })
        });
        div()
            .id(("library-rec", ix))
            .flex_none()
            .px(px(12.))
            .py(px(10.))
            .rounded(px(R_MD))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(12.))
            .hover(|d| d.bg(theme::c(FILL)))
            .on_click(move |ev: &ClickEvent, _, cx| {
                if ev.click_count() == 2 {
                    Self::play(&row_entry, cx);
                }
            })
            .child(div().flex_none().size(px(32.)).rounded(px(R_SM)).bg(theme::c(FILL)).flex().items_center().justify_center().child(theme::icon(glyph, 16., TEXT_2)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .child(div().truncate().text_size(px(BODY)).font_weight(FontWeight::MEDIUM).child(entry.title.clone()))
                    .child(div().truncate().text_size(px(CAPTION)).text_color(theme::c(TEXT_3)).child(meta.join(" · "))),
            )
            .child(badge(entry.source.label(), TEXT_2, FILL))
            .when(entry.chapter_count > 0, |d| d.child(badge(format!("チャプター {}", entry.chapter_count), 0xBFE5FFFF, theme::ACCENT_SOFT)))
            .child(play)
            .children(reveal)
            .into_any_element()
    }

    fn render_recordings(&self, indices: &[usize]) -> impl IntoElement {
        let rows: Vec<AnyElement> = indices.iter().map(|&i| Self::render_recording_row(i, &self.recordings[i])).collect();
        div().id("library-recordings").flex_1().min_h_0().overflow_y_scroll().px(px(CONTENT_PAD - 12.)).pb(px(16.)).flex().flex_col().gap(px(2.)).children(rows)
    }

    fn render_capture_card(&mut self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let entry = self.captures[ix].clone();
        let thumb = self.thumbs.get(&entry.path);
        let picture: AnyElement = match thumb {
            Some((image, aspect)) => image_canvas(image, aspect).into_any_element(),
            None => div().size_full().flex().items_center().justify_center().child(theme::icon(Icon::Image, 22., TEXT_3)).into_any_element(),
        };
        let label = entry.label();
        let when = when_label(entry.modified_ms);
        div()
            .id(("library-cap", ix))
            .flex_none()
            .w(px(CARD_W))
            .h(px(CARD_H))
            .flex()
            .flex_col()
            .rounded(px(R_MD))
            .overflow_hidden()
            .border_1()
            .border_color(theme::c(BORDER))
            .bg(theme::c(FILL))
            .cursor_pointer()
            .hover(|d| d.border_color(theme::c(0x3DB2FF80)).bg(theme::c(FILL_HOVER)))
            .on_click(cx.listener(move |this, _, _, cx| this.open_preview(entry.clone(), cx)))
            .child(div().flex_none().w_full().h(px(CARD_THUMB_H)).bg(theme::c(0x0C0D10FF)).child(picture))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .px(px(10.))
                    .py(px(7.))
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(div().truncate().text_size(px(SMALL)).child(label))
                    .child(div().truncate().text_size(px(CAPTION)).text_color(theme::c(TEXT_3)).child(when)),
            )
            .into_any_element()
    }

    fn render_captures(&self, indices: Vec<usize>, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let avail = f32::from(window.viewport_size().width) - SERIES_PANE_W - 2. * CONTENT_PAD;
        let cols = (((avail + CARD_GAP) / (CARD_W + CARD_GAP)).floor() as usize).max(1);
        let rows = indices.len().div_ceil(cols);
        let indices = Rc::new(indices);
        uniform_list(
            "library-captures",
            rows,
            cx.processor(move |this, range: Range<usize>, _window, cx| {
                let rows: Vec<AnyElement> = range
                    .map(|row| {
                        let cards: Vec<AnyElement> = indices.iter().skip(row * cols).take(cols).map(|&ix| this.render_capture_card(ix, cx)).collect();
                        div().h(px(CARD_H + CARD_GAP)).px(px(CONTENT_PAD)).flex().flex_row().gap(px(CARD_GAP)).children(cards).into_any_element()
                    })
                    .collect();
                this.pump_thumbs(cx);
                rows
            }),
        )
        .track_scroll(&self.capture_scroll)
        .flex_1()
        .min_h_0()
    }

    fn render_preview(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let preview = self.preview.as_ref()?;
        let entry = &preview.entry;
        let picture: AnyElement = match &preview.image {
            Some((image, aspect)) => image_canvas(image.clone(), *aspect).into_any_element(),
            None => div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(SMALL))
                .text_color(theme::c(TEXT_3))
                .child(if preview.loading { "読み込み中…" } else { "プレビューを表示できません" })
                .into_any_element(),
        };
        let m = &entry.meta;
        let fields = [("作品", m.work.clone()), ("エピソード", m.episode.clone()), ("番組", m.program.clone()), ("放送局", m.service.clone()), ("撮影日時", m.captured_at.clone()), ("ファイル", Some(entry.file_name.clone()))];
        let field_rows = fields.into_iter().map(|(label, value)| {
            div()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(theme::section_label(label))
                .child(div().text_size(px(SMALL)).text_color(theme::c(if value.is_some() { TEXT } else { TEXT_3 })).child(value.unwrap_or_else(|| "—".into())))
        });
        let open_path = entry.path.clone();
        let reveal_path = entry.path.clone();
        let side = div()
            .flex_none()
            .w(px(260.))
            .h_full()
            .p(px(18.))
            .flex()
            .flex_col()
            .gap(px(14.))
            .border_l_1()
            .border_color(theme::c(BORDER))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(div().min_w_0().truncate().text_size(px(BODY)).font_weight(FontWeight::SEMIBOLD).child(entry.series_title.clone()))
                    .child(theme::icon_button("library-preview-close", Icon::Close, 28.).on_click(cx.listener(|this, _, _, cx| {
                        this.close_preview();
                        cx.notify();
                    }))),
            )
            .child(div().id("library-preview-fields").flex_1().min_h_0().overflow_y_scroll().flex().flex_col().gap(px(12.)).children(field_rows))
            .children(preview.note.clone().map(|n| div().text_size(px(CAPTION)).text_color(theme::c(ACCENT)).child(n)))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(theme::button("library-preview-copy", "クリップボードにコピー", Some(Icon::Copy), true).on_click(cx.listener(|this, _, _, cx| this.copy_capture(cx))))
                    .child(theme::button("library-preview-open", "開く", Some(Icon::Image), false).on_click(move |_, _, cx| cx.open_with_system(&open_path)))
                    .child(theme::button("library-preview-reveal", "フォルダで表示", Some(Icon::FolderOpen), false).on_click(move |_, _, cx| cx.reveal_path(&reveal_path))),
            );
        let panel = theme::panel()
            .bg(theme::c(WINDOW_BG))
            .id("library-preview-panel")
            .size_full()
            .flex()
            .flex_row()
            .overflow_hidden()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(div().flex_1().min_w_0().h_full().p(px(16.)).bg(theme::c(0x0C0D10FF)).child(picture))
            .child(side);
        Some(
            div()
                .id("library-preview")
                .absolute()
                .inset_0()
                .p(px(36.))
                .bg(theme::c(0x000000B3))
                .occlude()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.close_preview();
                        cx.notify();
                    }),
                )
                .child(panel)
                .into_any_element(),
        )
    }
}

impl Render for LibraryWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        for image in self.retired.drain(..) {
            let _ = window.drop_image(image);
        }
        self.thumbs.frame += 1;
        let query = self.search.read(cx).query().to_owned();
        let (groups, total) = match self.tab {
            LibraryTab::Recordings => (group_by_series(&self.recordings, &query), self.recordings.len()),
            LibraryTab::Captures => (group_by_series(&self.captures, &query), self.captures.len()),
        };
        let shown_total = groups.iter().map(|g| g.items.len()).sum::<usize>();
        let total = if query.trim().is_empty() { total } else { shown_total };
        let selected = self.selected[self.tab.index()].as_deref().and_then(|s| groups.iter().find(|g| g.title == s));
        let (heading, indices) = match selected {
            Some(group) => (group.title.clone(), group.items.clone()),
            None => (
                "すべて".to_owned(),
                match self.tab {
                    LibraryTab::Recordings => all_items(&self.recordings, &groups),
                    LibraryTab::Captures => all_items(&self.captures, &groups),
                },
            ),
        };
        let loading = match self.tab {
            LibraryTab::Recordings => self.local_loading || self.remote_loading,
            LibraryTab::Captures => self.captures_loading,
        };
        let body: AnyElement = if indices.is_empty() {
            self.render_empty(loading).into_any_element()
        } else {
            match self.tab {
                LibraryTab::Recordings => self.render_recordings(&indices).into_any_element(),
                LibraryTab::Captures => self.render_captures(indices.clone(), window, cx).into_any_element(),
            }
        };
        let count = indices.len();
        div()
            .id("library-root")
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .bg(theme::c(WINDOW_BG))
            .text_color(theme::c(TEXT))
            .when_some(prefs::get(cx).ui_font.clone(), |d, f| d.font_family(f))
            .track_focus(&self.focus)
            .key_context("LibraryWindow")
            .on_key_down(cx.listener(Self::on_key_down))
            .child(self.render_title_bar(window, cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_row()
                    .child(self.render_series_pane(&groups, total, cx))
                    .child(div().flex_1().min_w_0().h_full().flex().flex_col().child(Self::render_header(&heading, count)).child(body)),
            )
            .children(self.render_preview(cx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fresh scratch folder for one test.
    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("marin-library-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn touch(path: &Path, bytes: &[u8]) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }

    fn crc32(bytes: &[u8]) -> u32 {
        let mut crc = !0u32;
        for &b in bytes {
            crc ^= u32::from(b);
            for _ in 0..8 {
                crc = if crc & 1 != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
            }
        }
        !crc
    }

    fn chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
        let mut out = (data.len() as u32).to_be_bytes().to_vec();
        let mut body = kind.to_vec();
        body.extend_from_slice(data);
        out.extend_from_slice(&body);
        out.extend_from_slice(&crc32(&body).to_be_bytes());
        out
    }

    fn itxt(keyword: &str, text: &str) -> Vec<u8> {
        let mut data = keyword.as_bytes().to_vec();
        data.extend_from_slice(&[0, 0, 0, 0, 0]);
        data.extend_from_slice(text.as_bytes());
        chunk(b"iTXt", &data)
    }

    /// A PNG whose header and text chunks are real and whose pixel data is garbage, so anything
    /// that decoded the pixels would fail on it.
    fn png(before_idat: &[Vec<u8>], after_idat: &[Vec<u8>]) -> Vec<u8> {
        let mut ihdr = Vec::new();
        ihdr.extend_from_slice(&1920u32.to_be_bytes());
        ihdr.extend_from_slice(&1080u32.to_be_bytes());
        ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
        let mut out = PNG_SIGNATURE.to_vec();
        out.extend(chunk(b"IHDR", &ihdr));
        out.extend(chunk(b"tEXt", b"Software\0marin"));
        before_idat.iter().for_each(|c| out.extend_from_slice(c));
        out.extend(chunk(b"IDAT", &[0xDE, 0xAD, 0xBE, 0xEF]));
        after_idat.iter().for_each(|c| out.extend_from_slice(c));
        out.extend(chunk(b"IEND", &[]));
        out
    }

    fn capture_json(work: Option<&str>, episode: Option<&str>, program: Option<&str>) -> String {
        serde_json::json!({
            "format": "marin-capture/1",
            "work": work,
            "episode": episode,
            "tags": [],
            "program": program,
            "service": "NHK総合1・東京",
            "captured_at": "2026-12-05T21:34:00.000+09:00",
        })
        .to_string()
    }

    #[test]
    fn local_recordings_come_from_series_folders_and_legacy_file_names() {
        let dir = scratch("recordings");
        let nested = dir.join("灯台守のマリン").join("2026-12-05 2134 局 [新]灯台守のマリン #03.ts");
        touch(&nested, &[0x47; 188 * 3]);
        touch(&nested.with_file_name("2026-12-05 2134 局 [新]灯台守のマリン #03.chapters.txt"), "CHAPTER01=00:00:00.000\nCHAPTER01NAME=OP\nCHAPTER02=00:01:30.000\nCHAPTER02NAME=Aパート\nCHAPTER03=00:12:00.000\nCHAPTER03NAME=CM\n".as_bytes());
        touch(&dir.join("灯台守のマリン").join("2026-12-12 2134 局 灯台守のマリン #04 (2).m2ts"), &[0x47; 188]);
        touch(&dir.join("2026-11-28 0100 星の旅人 第2話「出航」.ts"), &[0x47; 188]);
        touch(&dir.join("notes.txt"), b"not a recording");
        touch(&dir.join(".hidden.ts"), &[0x47; 188]);
        touch(&dir.join("a").join("b").join("too-deep.ts"), &[0x47; 188]);

        let mut found = scan_local_recordings(&dir);
        found.sort_by_key(|e| e.at);
        let summary: Vec<(&str, &str, usize)> = found.iter().map(|e| (e.series_title.as_str(), e.title.as_str(), e.chapter_count)).collect();
        assert_eq!(
            summary,
            [("星の旅人", "星の旅人 第2話「出航」", 0), ("灯台守のマリン", "局 [新]灯台守のマリン #03", 3), ("灯台守のマリン", "局 灯台守のマリン #04", 0)]
        );
        // 2026-12-05 21:34 JST, from the name rather than the file's mtime.
        assert_eq!(found[1].at, 1_796_474_040_000);
        assert_eq!(found[1].size_bytes, Some(188 * 3));
        assert!(found.iter().all(|e| e.source == RecordingSource::Local && e.playable));
        assert_eq!(found[1].local_path(), Some(nested.as_path()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_file_name_without_a_stamp_keeps_its_name_and_uses_the_mtime() {
        assert_eq!(split_stamp("録画テスト"), (None, "録画テスト"));
        assert_eq!(split_stamp("2026-13-05 2134 x"), (None, "2026-13-05 2134 x"));
        assert_eq!(split_stamp("2026-12-05 2134"), (Some(1_796_474_040_000), ""));
        assert_eq!(strip_copy_number("番組 (12)"), "番組");
        assert_eq!(strip_copy_number("番組 (再)"), "番組 (再)");
        assert_eq!(strip_copy_number("番組 ()"), "番組 ()");
    }

    #[test]
    fn captures_take_the_series_from_the_folder_then_the_png_metadata() {
        let dir = scratch("captures");
        touch(&dir.join("灯台守のマリン").join("a.png"), &png(&[itxt("marin", &capture_json(Some("別の作品"), Some("#03"), None))], &[]));
        touch(&dir.join("b.png"), &png(&[itxt("marin", &capture_json(Some("星の旅人"), Some("第2話"), Some("[再]星の旅人 第2話")))], &[]));
        touch(&dir.join("c.png"), &png(&[itxt("marin", &capture_json(None, None, Some("[新]灯台守のマリン #05「灯」")))], &[]));
        touch(&dir.join("d.jpg"), &[0xFF, 0xD8, 0xFF, 0xD9]);
        // Metadata after the pixels is not looked for.
        touch(&dir.join("e.png"), &png(&[], &[itxt("marin", &capture_json(Some("後ろ"), None, None))]));
        touch(&dir.join("readme.md"), b"#");

        let mut found = scan_captures(&dir);
        found.sort_by(|a, b| a.file_name.cmp(&b.file_name));
        let summary: Vec<(&str, &str)> = found.iter().map(|e| (e.file_name.as_str(), e.series_title.as_str())).collect();
        assert_eq!(summary, [("a.png", "灯台守のマリン"), ("b.png", "星の旅人"), ("c.png", "灯台守のマリン"), ("d.jpg", UNSORTED), ("e.png", UNSORTED)]);
        assert_eq!(found[0].meta.episode.as_deref(), Some("#03"));
        assert_eq!(found[0].label(), "#03");
        assert_eq!(found[3].label(), "d");
        assert_eq!(
            found[1].meta,
            CaptureMeta {
                work: Some("星の旅人".into()),
                episode: Some("第2話".into()),
                program: Some("[再]星の旅人 第2話".into()),
                service: Some("NHK総合1・東京".into()),
                captured_at: Some("2026-12-05T21:34:00.000+09:00".into()),
            }
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn png_metadata_is_read_without_touching_the_pixels() {
        let dir = scratch("itxt");
        let path = dir.join("x.png");
        // Another app's iTXt first, then a compressed one, then marin's.
        let mut compressed = b"marin\0\x01\x00\0\0".to_vec();
        compressed.extend_from_slice(b"\x78\x9c");
        let chunks = [itxt("XML:com.adobe.xmp", "<x/>"), chunk(b"iTXt", &compressed), itxt("marin", &capture_json(Some("作品"), None, None))];
        touch(&path, &png(&chunks, &[]));
        assert!(image::load_from_memory(&std::fs::read(&path).unwrap()).is_err(), "the pixel data is deliberately broken");
        assert_eq!(read_capture_meta(&path).and_then(|m| m.work), Some("作品".into()));

        touch(&path, &png(&[itxt("marin", r#"{"format":"other/1","work":"x"}"#)], &[]));
        assert_eq!(read_capture_meta(&path), None);
        touch(&path, b"not a png at all");
        assert_eq!(read_capture_meta(&path), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn local(series: &str, title: &str, at: Millis) -> RecordingEntry {
        RecordingEntry {
            series_title: series.into(),
            title: title.into(),
            source: RecordingSource::Local,
            channel: Some("局".into()),
            at,
            duration_ms: None,
            size_bytes: None,
            chapter_count: 0,
            playable: true,
            target: RecordingTarget::Local(PathBuf::from(format!("/rec/{title}.ts"))),
        }
    }

    #[test]
    fn groups_are_newest_first_and_so_are_their_items() {
        let items = [local("A", "A #1", 10), local("B", "B #1", 30), local("A", "A #2", 20), local("C", "C #1", 5)];
        let groups = group_by_series(&items, "");
        let summary: Vec<(&str, &[usize], Millis)> = groups.iter().map(|g| (g.title.as_str(), g.items.as_slice(), g.latest)).collect();
        assert_eq!(summary, [("B", &[1][..], 30), ("A", &[2, 0][..], 20), ("C", &[3][..], 5)]);
        assert_eq!(all_items(&items, &groups), [1, 2, 0, 3]);
    }

    #[test]
    fn search_keeps_whole_series_by_name_and_single_items_by_title() {
        let items = [local("灯台守のマリン", "灯台守のマリン #1", 10), local("Night News", "夜のニュース", 20), local("Night News", "特集 マリン", 30), local("星の旅人", "星の旅人 #1", 40)];
        let titles = |q: &str| group_by_series(&items, q).into_iter().map(|g| (g.title, g.items)).collect::<Vec<_>>();
        // "マリン" names one series and one item of another.
        assert_eq!(titles("マリン"), [("Night News".to_owned(), vec![2]), ("灯台守のマリン".to_owned(), vec![0])]);
        // A series name match keeps all of it, ignoring case.
        assert_eq!(titles("night"), [("Night News".to_owned(), vec![2, 1])]);
        // The channel counts as the item's text.
        assert_eq!(titles("局").len(), 3);
        assert!(titles("存在しない").is_empty());
        assert_eq!(titles("  ").len(), 3);
    }

    #[test]
    fn remote_recordings_keep_their_source_series_and_playability() {
        let program = |backend, series: &str, is_mpeg_ts| RecordedProgram {
            id: "1".into(),
            title: "[新]灯台守のマリン #03".into(),
            series_title: series.into(),
            episode: None,
            description: None,
            extended: None,
            channel_name: Some("局".into()),
            start_at: 1_796_474_040_000,
            duration_ms: 1_800_000,
            size_bytes: Some(1_234_000_000),
            stream_url: "http://rec/1.ts".into(),
            is_mpeg_ts,
            thumbnail_url: None,
            chapters: Vec::new(),
            backend,
        };
        let epg = RecordingEntry::from_recorded(program(RecorderKind::EpgStation, "", true));
        assert_eq!((epg.source, epg.series_title.as_str(), epg.playable, epg.duration_ms), (RecordingSource::EpgStation, "灯台守のマリン", true, Some(1_800_000)));
        let konomi = RecordingEntry::from_recorded(program(RecorderKind::KonomiTv, "マリン", false));
        assert_eq!((konomi.source, konomi.series_title.as_str(), konomi.playable), (RecordingSource::KonomiTv, "マリン", false));
        assert_eq!(konomi.local_path(), None);
    }

    #[test]
    fn labels_read_plainly() {
        assert_eq!(duration_label(1_800_000), "30分");
        assert_eq!(duration_label(3_900_000), "1時間05分");
        let items = [local("A", "a", 1), RecordingEntry { source: RecordingSource::EpgStation, ..local("A", "b", 2) }, local("A", "c", 3)];
        assert_eq!(sources_label(&items, &[0, 1, 2]), "ローカル・EPGStation");
    }
}
