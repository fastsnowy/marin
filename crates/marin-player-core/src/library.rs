//! Library data: recordings (local `.ts` files, EPGStation, KonomiTV) and captures, scanned from
//! folders or mapped from recorder listings, then grouped by series and filtered.

use std::collections::HashMap;
use std::fs::File;
use std::io::{BufReader, Read};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use marin_core::chapter::{Chapter, ChapterKind, load_sidecar_chapters};
use marin_core::title::{extract_series_title, fold_width, series_key};
use marin_guide::Millis;
use marin_source::{RecordedProgram, RecorderKind};

use crate::jst;

pub const UNSORTED: &str = "未分類";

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

/// Which recordings the 録画 tab lists. A programme both servers recorded would show twice, so
/// すべて (Auto) takes one server: KonomiTV when it is set up (it has CM chapters), else EPGStation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RecordingSourceFilter {
    #[default]
    Auto,
    KonomiTv,
    EpgStation,
    Local,
}

impl RecordingSourceFilter {
    pub const ALL: [RecordingSourceFilter; 4] = [Self::Auto, Self::KonomiTv, Self::EpgStation, Self::Local];

    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "すべて",
            Self::KonomiTv => "KonomiTV",
            Self::EpgStation => "EPGStation",
            Self::Local => "ローカル",
        }
    }

    /// The sources listed, given which servers are set up.
    pub fn sources(self, konomitv: bool, epgstation: bool) -> Vec<RecordingSource> {
        match self {
            Self::Auto if konomitv => vec![RecordingSource::Local, RecordingSource::KonomiTv],
            Self::Auto if epgstation => vec![RecordingSource::Local, RecordingSource::EpgStation],
            Self::Auto | Self::Local => vec![RecordingSource::Local],
            Self::KonomiTv => vec![RecordingSource::KonomiTv],
            Self::EpgStation => vec![RecordingSource::EpgStation],
        }
    }

    /// Whether the filter can be picked: a server's own filter only while it is set up.
    pub fn available(self, konomitv: bool, epgstation: bool) -> bool {
        match self {
            Self::KonomiTv => konomitv,
            Self::EpgStation => epgstation,
            Self::Auto | Self::Local => true,
        }
    }
}

/// The entries of `lists` whose source is in `sources`, in the order of `lists`.
pub fn filter_recordings(sources: &[RecordingSource], lists: &[&[RecordingEntry]]) -> Vec<RecordingEntry> {
    lists.iter().flat_map(|list| list.iter()).filter(|e| sources.contains(&e.source)).cloned().collect()
}

/// `チャプター 6件・CMあり`, `チャプター 3件`, `チャプターなし`.
pub fn chapter_badge_label(count: usize, has_commercial: bool) -> String {
    match (count, has_commercial) {
        (0, _) => "チャプターなし".to_owned(),
        (n, true) => format!("チャプター {n}件・CMあり"),
        (n, false) => format!("チャプター {n}件"),
    }
}

fn has_commercial(chapters: &[Chapter]) -> bool {
    chapters.iter().any(|c| c.kind == ChapterKind::Commercial)
}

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
    /// Whether any chapter is a CM.
    pub has_commercial_chapters: bool,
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
            has_commercial_chapters: has_commercial(&program.chapters),
            playable: program.is_mpeg_ts && !program.stream_url.is_empty(),
            target: RecordingTarget::Remote(Box::new(program)),
        }
    }
}

/// The `marin-capture/1` metadata a capture carries in its PNG iTXt chunk or JPEG COM segment.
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
    fold_width(haystack).to_lowercase().contains(needle)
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
/// `query` keeps every entry, otherwise only the entries that match are kept. Case is ignored,
/// full and half widths match, and a blank query keeps everything. Series names with one
/// [`series_key`] (`ＳＴＥＰ　ＵＰ` and `STEP UP`, `第2期` and `Season 2`) are one group, named as
/// its newest entry names it.
pub fn group_by_series<T: LibraryItem>(items: &[T], query: &str) -> Vec<SeriesGroup> {
    let needle = fold_width(query.trim()).to_lowercase();
    let mut by_key: HashMap<String, Vec<usize>> = HashMap::new();
    for (i, item) in items.iter().enumerate() {
        by_key.entry(series_key(item.series_title())).or_default().push(i);
    }
    let mut groups: Vec<SeriesGroup> = by_key
        .into_values()
        .filter_map(|mut indices| {
            indices.sort_by_key(|&i| std::cmp::Reverse(items[i].sort_key()));
            let title = items[*indices.first()?].series_title().to_owned();
            if !needle.is_empty() && !indices.iter().any(|&i| contains(items[i].series_title(), &needle)) {
                indices.retain(|&i| items[i].matches(&needle));
            }
            let latest = items[*indices.first()?].sort_key();
            Some(SeriesGroup { title, items: indices, latest })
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

/// How many folder levels a scan reads, counting the scanned folder itself: recordings are saved
/// at most one series folder deep, captures as deep as the capture name template goes.
const RECORDING_DEPTH: usize = 2;
const CAPTURE_DEPTH: usize = 8;

/// Files in `root` and its subfolders, `depth` levels in all, whose extension is one of `exts`,
/// each with the direct subfolder of `root` it was found under. Hidden entries and symlinks are
/// skipped; an unreadable folder is empty.
fn walk(root: &Path, depth: usize, exts: &[&str]) -> Vec<(PathBuf, Option<String>)> {
    let wanted = |path: &Path| path.extension().and_then(|e| e.to_str()).is_some_and(|e| exts.iter().any(|x| e.eq_ignore_ascii_case(x)));
    let mut found = Vec::new();
    let mut pending = vec![(root.to_owned(), None::<String>, 1)];
    while let Some((dir, series, level)) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let Ok(kind) = entry.file_type() else { continue };
            if name.starts_with('.') {
                continue;
            }
            let path = entry.path();
            if kind.is_dir() && level < depth {
                pending.push((path, series.clone().or(Some(name)), level + 1));
            } else if kind.is_file() && wanted(&path) {
                found.push((path, series.clone()));
            }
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
    walk(record_dir, RECORDING_DEPTH, &["ts", "m2ts"])
        .into_iter()
        .filter_map(|(path, folder)| {
            let meta = std::fs::metadata(&path).ok()?;
            let stem = path.file_stem()?.to_string_lossy().into_owned();
            let (stamp, rest) = split_stamp(&stem);
            let title = strip_copy_number(rest).to_owned();
            let title = if title.is_empty() { stem.clone() } else { title };
            let series_title = folder.unwrap_or_else(|| extract_series_title(&title));
            let chapters = load_sidecar_chapters(&path, None);
            Some(RecordingEntry {
                series_title,
                title,
                source: RecordingSource::Local,
                channel: None,
                at: stamp.unwrap_or_else(|| modified_ms(&meta)),
                duration_ms: None,
                size_bytes: Some(meta.len()),
                chapter_count: chapters.len(),
                has_commercial_chapters: has_commercial(&chapters),
                playable: true,
                target: RecordingTarget::Local(path),
            })
        })
        .collect()
}

/// Captures in `capture_dir` and its subfolders. The outermost subfolder names the series; otherwise the file
/// metadata's work, else its programme's series title, else [`UNSORTED`].
pub fn scan_captures(capture_dir: &Path) -> Vec<CaptureEntry> {
    walk(capture_dir, CAPTURE_DEPTH, &["png", "jpg", "jpeg"])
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

pub const PNG_SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1A, b'\n'];
/// Larger text chunks are someone else's.
const MAX_ITXT: usize = 256 * 1024;

/// The `marin-capture/1` metadata of a PNG's iTXt chunk or a JPEG's COM segment, read from the
/// start of the file. It stops where the pixels begin (PNG `IDAT`, JPEG `SOS`), since the metadata
/// marin writes always precedes them, so no image data is read or decoded.
pub fn read_capture_meta(path: &Path) -> Option<CaptureMeta> {
    let mut file = BufReader::new(File::open(path).ok()?);
    let mut signature = [0; 8];
    file.read_exact(&mut signature[..2]).ok()?;
    if signature[..2] == [0xFF, 0xD8] {
        return read_jpeg_meta(&mut file);
    }
    file.read_exact(&mut signature[2..]).ok()?;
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
    parse_capture_json(&rest[translated_end + 1..])
}

/// The first COM segment holding `marin-capture/1` JSON, read from just after SOI.
fn read_jpeg_meta(file: &mut BufReader<File>) -> Option<CaptureMeta> {
    loop {
        let mut head = [0; 4];
        file.read_exact(&mut head).ok()?;
        // SOS starts the pixels and EOI ends the file.
        if head[0] != 0xFF || matches!(head[1], 0xDA | 0xD9) {
            return None;
        }
        let len = usize::from(u16::from_be_bytes([head[2], head[3]])).checked_sub(2)?;
        if head[1] == 0xFE {
            let mut data = vec![0; len];
            file.read_exact(&mut data).ok()?;
            if let Some(meta) = parse_capture_json(&data) {
                return Some(meta);
            }
        } else {
            file.seek_relative(len as i64).ok()?;
        }
    }
}

fn parse_capture_json(text: &[u8]) -> Option<CaptureMeta> {
    let json: serde_json::Value = serde_json::from_slice(text).ok()?;
    if json.get("format")?.as_str()? != "marin-capture/1" {
        return None;
    }
    let field = |key: &str| json.get(key).and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
    Some(CaptureMeta { work: field("work"), episode: field("episode"), program: field("program"), service: field("service"), captured_at: field("captured_at") })
}

/// `30分`, `1時間05分`.
pub fn duration_label(ms: u64) -> String {
    let minutes = ms.div_ceil(60_000);
    if minutes >= 60 { format!("{}時間{:02}分", minutes / 60, minutes % 60) } else { format!("{minutes}分") }
}

/// The sources a group's recordings come from, as `ローカル・EPGStation`.
pub fn sources_label(items: &[RecordingEntry], indices: &[usize]) -> String {
    let mut sources: Vec<RecordingSource> = indices.iter().map(|&i| items[i].source).collect();
    sources.sort();
    sources.dedup();
    sources.iter().map(|s| s.label()).collect::<Vec<_>>().join("・")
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
        assert_eq!(found.iter().map(|e| e.has_commercial_chapters).collect::<Vec<_>>(), [false, true, false]);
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
    fn captures_in_nested_folders_belong_to_the_outermost_one() {
        let dir = scratch("nested-captures");
        let work = dir.join("灯台守のマリン");
        touch(&work.join("#03").join("2026-12-05.png"), &png(&[], &[]));
        touch(&work.join("#03").join("raw").join("2026-12-06.jpg"), &[0xFF, 0xD8, 0xFF, 0xD9]);
        touch(&work.join(".cache").join("thumb.png"), &png(&[], &[]));
        let deepest = (2..CAPTURE_DEPTH).fold(dir.join("深い"), |p, n| p.join(n.to_string()));
        touch(&deepest.join("in.png"), &png(&[], &[]));
        touch(&deepest.join("9").join("out.png"), &png(&[], &[]));
        #[cfg(unix)]
        std::os::unix::fs::symlink(&dir, work.join("loop")).unwrap();

        let mut found = scan_captures(&dir);
        found.sort_by(|a, b| a.file_name.cmp(&b.file_name));
        let summary: Vec<(&str, &str)> = found.iter().map(|e| (e.file_name.as_str(), e.series_title.as_str())).collect();
        assert_eq!(summary, [("2026-12-05.png", "灯台守のマリン"), ("2026-12-06.jpg", "灯台守のマリン"), ("in.png", "深い")]);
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

    #[test]
    fn jpeg_metadata_is_read_from_a_comment_before_the_scan() {
        let segment = |marker: u8, data: &[u8]| {
            let mut out = vec![0xFF, marker];
            out.extend_from_slice(&(data.len() as u16 + 2).to_be_bytes());
            out.extend_from_slice(data);
            out
        };
        // SOI, JFIF, EXIF, another app's comment, `before`, SOS with garbage, `after`.
        let jpeg = |before: &[u8], after: &[u8]| {
            let mut out = vec![0xFF, 0xD8];
            out.extend(segment(0xE0, b"JFIF\0\x01\x02\0\0\x01\0\x01\0\0"));
            out.extend(segment(0xE1, b"Exif\0\0MM\0\x2A\0\0\0\x08\0\0\0\0\0\0"));
            out.extend(segment(0xFE, b"made by something else"));
            out.extend_from_slice(before);
            out.extend(segment(0xDA, &[0xDE, 0xAD]));
            out.extend_from_slice(after);
            out.extend_from_slice(&[0xFF, 0xD9]);
            out
        };
        let dir = scratch("jpeg-com");
        let path = dir.join("x.jpg");
        let com = segment(0xFE, capture_json(Some("作品"), Some("#02"), None).as_bytes());
        touch(&path, &jpeg(&com, &[]));
        let meta = read_capture_meta(&path).unwrap();
        assert_eq!((meta.work.as_deref(), meta.episode.as_deref()), (Some("作品"), Some("#02")));

        touch(&path, &jpeg(&[], &com));
        assert_eq!(read_capture_meta(&path), None, "nothing after SOS is looked for");
        touch(&path, &[0xFF, 0xD8, 0xFF, 0xD9]);
        assert_eq!(read_capture_meta(&path), None);
        touch(&path, &[0xFF, 0xD8, 0xFF, 0xFE, 0x00]);
        assert_eq!(read_capture_meta(&path), None, "a truncated segment");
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
            has_commercial_chapters: false,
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
    fn spellings_of_one_series_are_one_group_named_by_its_newest_entry() {
        let items = [local("ＳＴＥＰ　ＵＰ", "#1", 10), local("STEP UP", "#2", 30), local("作品 第2期", "#3", 20), local("作品 Season 2", "#4", 5), local("作品", "#1", 1)];
        let groups = group_by_series(&items, "");
        let summary: Vec<(&str, &[usize])> = groups.iter().map(|g| (g.title.as_str(), g.items.as_slice())).collect();
        assert_eq!(summary, [("STEP UP", &[1, 0][..]), ("作品 第2期", &[2, 3][..]), ("作品", &[4][..])]);
        // Any spelling of the series name finds the whole group.
        assert_eq!(group_by_series(&items, "ｓｔｅｐ").len(), 1);
        assert_eq!(group_by_series(&items, "season 2")[0].items, [2, 3]);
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

    fn remote(source: RecordingSource, title: &str) -> RecordingEntry {
        RecordingEntry { source, ..local("A", title, 1) }
    }

    #[test]
    fn auto_lists_local_files_and_one_server_so_nothing_shows_twice() {
        use RecordingSource::{EpgStation, KonomiTv, Local};
        use RecordingSourceFilter as F;
        assert_eq!(F::Auto.sources(true, true), [Local, KonomiTv]);
        assert_eq!(F::Auto.sources(true, false), [Local, KonomiTv]);
        assert_eq!(F::Auto.sources(false, true), [Local, EpgStation]);
        assert_eq!(F::Auto.sources(false, false), [Local]);
        assert_eq!(F::EpgStation.sources(true, true), [EpgStation]);
        assert_eq!(F::KonomiTv.sources(true, true), [KonomiTv]);
        assert_eq!(F::Local.sources(true, true), [Local]);
        assert!(!F::EpgStation.available(true, false) && F::EpgStation.available(false, true));
        assert!(!F::KonomiTv.available(false, true) && F::Auto.available(false, false));

        // The same programme recorded by both servers.
        let local_files = [local("A", "file", 1)];
        let konomi = [remote(KonomiTv, "#1")];
        let epg = [remote(EpgStation, "#1")];
        let lists: [&[RecordingEntry]; 3] = [&local_files, &konomi, &epg];
        let shown = |filter: F, k: bool, e: bool| filter_recordings(&filter.sources(k, e), &lists).into_iter().map(|e| (e.source, e.title)).collect::<Vec<_>>();
        assert_eq!(shown(F::Auto, true, true), [(Local, "file".to_owned()), (KonomiTv, "#1".to_owned())]);
        assert_eq!(shown(F::Auto, false, true), [(Local, "file".to_owned()), (EpgStation, "#1".to_owned())]);
        assert_eq!(shown(F::EpgStation, true, true), [(EpgStation, "#1".to_owned())]);
        assert_eq!(shown(F::Local, true, true), [(Local, "file".to_owned())]);
    }

    #[test]
    fn every_row_says_whether_it_has_chapters_and_cms() {
        assert_eq!(chapter_badge_label(6, true), "チャプター 6件・CMあり");
        assert_eq!(chapter_badge_label(3, false), "チャプター 3件");
        assert_eq!(chapter_badge_label(0, false), "チャプターなし");
        assert_eq!(chapter_badge_label(0, true), "チャプターなし");
    }

    #[test]
    fn labels_read_plainly() {
        assert_eq!(duration_label(1_800_000), "30分");
        assert_eq!(duration_label(3_900_000), "1時間05分");
        let items = [local("A", "a", 1), RecordingEntry { source: RecordingSource::EpgStation, ..local("A", "b", 2) }, local("A", "c", 3)];
        assert_eq!(sources_label(&items, &[0, 1, 2]), "ローカル・EPGStation");
    }
}
