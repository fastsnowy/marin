//! Chapters of a recorded program: the shared model, parsers for local sidecar files (OGM
//! `.chapters.txt`, MPlayer `.edl`), conversion of recorder CM spans, navigation and CM-skip
//! helpers, and a series-title normalizer for Japanese EPG titles.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ChapterKind {
    Main,
    Commercial,
    Marker,
}

/// One chapter. `start_ms` and `end_ms` are milliseconds from the start of the recording.
/// `end_ms` is `None` when the end is unknown (the last chapter of a file whose duration is not
/// known).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chapter {
    pub start_ms: u64,
    pub end_ms: Option<u64>,
    pub title: String,
    pub kind: ChapterKind,
}

/// Parses OGM chapters (`CHAPTER01=00:01:23.456` / `CHAPTER01NAME=...`). Each chapter ends where
/// the next one starts; titles mentioning a CM become [`ChapterKind::Commercial`].
pub fn parse_ogm_chapters(text: &str) -> Vec<Chapter> {
    let mut starts = BTreeMap::<u32, u64>::new();
    let mut names = BTreeMap::<u32, String>::new();
    for line in text.lines() {
        let line = line.trim_start_matches('\u{feff}').trim();
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        let Some(rest) = key
            .get(..7)
            .filter(|p| p.eq_ignore_ascii_case("CHAPTER"))
            .map(|_| &key[7..])
        else {
            continue;
        };
        let digits = rest
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(rest.len());
        let (number, suffix) = rest.split_at(digits);
        let Ok(number) = number.parse::<u32>() else {
            continue;
        };
        if suffix.is_empty() {
            if let Some(ms) = parse_timestamp(value.trim()) {
                starts.insert(number, ms);
            }
        } else if suffix.eq_ignore_ascii_case("NAME") {
            names.insert(number, value.trim().to_owned());
        }
    }
    let mut chapters: Vec<Chapter> = starts
        .iter()
        .map(|(number, &start_ms)| {
            let title = names
                .get(number)
                .filter(|n| !n.is_empty())
                .cloned()
                .unwrap_or_else(|| format!("Chapter {number}"));
            let kind = if is_commercial_title(&title) {
                ChapterKind::Commercial
            } else {
                ChapterKind::Main
            };
            Chapter {
                start_ms,
                end_ms: None,
                title,
                kind,
            }
        })
        .collect();
    chapters.sort_by_key(|c| c.start_ms);
    for i in 1..chapters.len() {
        let next_start = chapters[i].start_ms;
        chapters[i - 1].end_ms = Some(next_start);
    }
    chapters
}

/// Parses an MPlayer EDL (`<start_sec> <end_sec> <action>` per line). Actions `0` (cut) and `3`
/// (commercial break) mark CM spans; the timeline is then split into alternating main and CM
/// chapters. Without `duration_ms`, the chapter after the last CM has an open end.
pub fn parse_edl_chapters(text: &str, duration_ms: Option<u64>) -> Vec<Chapter> {
    let spans = text
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let start = parse_seconds(fields.next()?)?;
            let end = parse_seconds(fields.next()?)?;
            matches!(fields.next()?, "0" | "3").then_some((start, end))
        })
        .collect();
    alternating_chapters(spans, duration_ms)
}

/// Builds `本編 1`, `CM 1`, `本編 2`, ... from `(start_ms, end_ms)` CM spans (KonomiTV
/// `cm_sections`). Spans are clamped to `duration_ms`, sorted and merged. No spans gives no
/// chapters. A `duration_ms` of 0 is treated as unknown.
pub fn chapters_from_cm_sections(sections: &[(u64, u64)], duration_ms: u64) -> Vec<Chapter> {
    alternating_chapters(sections.to_vec(), (duration_ms > 0).then_some(duration_ms))
}

/// Looks for chapter files next to `ts_path`: `<stem>.chapters.txt`, `<stem>.chapter.txt`,
/// `<stem>.chapter` (OGM) and `<stem>.edl`, then the same names after the full file name
/// (`<name>.ts.chapters.txt`). Returns the first non-empty list.
pub fn load_sidecar_chapters(ts_path: &Path, duration_ms: Option<u64>) -> Vec<Chapter> {
    let dir = ts_path.parent().unwrap_or(Path::new(""));
    let bases = [ts_path.file_stem(), ts_path.file_name()];
    for base in bases.into_iter().flatten() {
        let base = base.to_string_lossy();
        let sibling = |suffix: &str| -> PathBuf { dir.join(format!("{base}{suffix}")) };
        for suffix in [".chapters.txt", ".chapter.txt", ".chapter", ".edl"] {
            let Ok(bytes) = std::fs::read(sibling(suffix)) else {
                continue;
            };
            let text = String::from_utf8_lossy(&bytes);
            let chapters = if suffix == ".edl" {
                parse_edl_chapters(&text, duration_ms)
            } else {
                parse_ogm_chapters(&text)
            };
            if !chapters.is_empty() {
                return chapters;
            }
        }
    }
    Vec::new()
}

/// Index of the chapter containing `pos_ms`: the last one starting at or before it. `chapters`
/// must be sorted by `start_ms`.
pub fn current_chapter_index(chapters: &[Chapter], pos_ms: u64) -> Option<usize> {
    chapters
        .partition_point(|c| c.start_ms <= pos_ms)
        .checked_sub(1)
}

/// The first chapter starting more than 250 ms after `pos_ms`, so pressing "next" right after a
/// jump does not land on the chapter just reached.
pub fn next_chapter(chapters: &[Chapter], pos_ms: u64) -> Option<&Chapter> {
    chapters
        .iter()
        .find(|c| c.start_ms > pos_ms.saturating_add(250))
}

/// "Previous" as media players do it: back to the start of the current chapter when more than
/// `back_threshold_ms` into it, otherwise to the previous chapter (or the first chapter's start).
pub fn prev_chapter(chapters: &[Chapter], pos_ms: u64, back_threshold_ms: u64) -> Option<&Chapter> {
    let index = current_chapter_index(chapters, pos_ms)?;
    let current = &chapters[index];
    if pos_ms - current.start_ms > back_threshold_ms || index == 0 {
        Some(current)
    } else {
        Some(&chapters[index - 1])
    }
}

/// Where to jump to skip the CM at `pos_ms`: the end of the commercial chapter (and of any CM
/// chapters directly after it), if that is more than 500 ms ahead.
pub fn commercial_skip_target(chapters: &[Chapter], pos_ms: u64) -> Option<u64> {
    let index = current_chapter_index(chapters, pos_ms)?;
    if chapters[index].kind != ChapterKind::Commercial {
        return None;
    }
    let mut end = chapters[index].end_ms?;
    for next in &chapters[index + 1..] {
        match next.end_ms {
            Some(next_end) if next.kind == ChapterKind::Commercial && next.start_ms <= end => {
                end = end.max(next_end);
            }
            _ => break,
        }
    }
    (end > pos_ms.saturating_add(500)).then_some(end)
}

/// The series name of an EPG title: broadcast markers (`[新]`, `［字］`, `【...】` at either end),
/// the episode number and everything after it (`#12`, `＃１２`, `第12話`, `EP12`, `Episode 12`,
/// `(12)`, `「subtitle」`) are removed and whitespace collapsed. Falls back to the trimmed input
/// when nothing would be left.
pub fn extract_series_title(raw: &str) -> String {
    let stripped = strip_short_markers(raw);
    let base = match episode_start(&stripped) {
        Some(cut) => &stripped[..cut],
        None => stripped.as_str(),
    };
    let base = strip_lenticular(base);
    let base = base.trim_end_matches(|c: char| {
        c.is_whitespace() || matches!(c, '-' | '－' | ':' | '：' | '/' | '／' | '・')
    });
    let title = collapse_whitespace(base);
    if title.is_empty() {
        collapse_whitespace(raw)
    } else {
        title
    }
}

/// The episode part of an EPG title that [`extract_series_title`] removes, e.g.
/// `#01「はじまりの光」` or `第12話`, without broadcast markers.
pub fn extract_episode(raw: &str) -> Option<String> {
    let stripped = strip_short_markers(raw);
    let cut = episode_start(&stripped)?;
    let episode = collapse_whitespace(&stripped[cut..]);
    (!episode.is_empty()).then_some(episode)
}

fn alternating_chapters(mut spans: Vec<(u64, u64)>, duration_ms: Option<u64>) -> Vec<Chapter> {
    if let Some(duration) = duration_ms {
        for span in &mut spans {
            span.0 = span.0.min(duration);
            span.1 = span.1.min(duration);
        }
    }
    spans.retain(|(start, end)| start < end);
    spans.sort_unstable();
    let mut merged: Vec<(u64, u64)> = Vec::with_capacity(spans.len());
    for (start, end) in spans {
        match merged.last_mut() {
            Some(last) if start <= last.1 => last.1 = last.1.max(end),
            _ => merged.push((start, end)),
        }
    }
    if merged.is_empty() {
        return Vec::new();
    }
    let main = |n: usize, start_ms: u64, end_ms: Option<u64>| Chapter {
        start_ms,
        end_ms,
        title: format!("本編 {n}"),
        kind: ChapterKind::Main,
    };
    let mut chapters = Vec::with_capacity(merged.len() * 2 + 1);
    let (mut pos, mut mains, mut cms) = (0, 0, 0);
    for (start, end) in merged {
        if start > pos {
            mains += 1;
            chapters.push(main(mains, pos, Some(start)));
        }
        cms += 1;
        chapters.push(Chapter {
            start_ms: start,
            end_ms: Some(end),
            title: format!("CM {cms}"),
            kind: ChapterKind::Commercial,
        });
        pos = end;
    }
    match duration_ms {
        Some(duration) if pos < duration => chapters.push(main(mains + 1, pos, Some(duration))),
        None => chapters.push(main(mains + 1, pos, None)),
        _ => {}
    }
    chapters
}

/// `HH:MM:SS.mmm`, `MM:SS.mmm` or `SS.mmm` (`,` also accepted as the decimal separator).
fn parse_timestamp(s: &str) -> Option<u64> {
    let parts: Vec<&str> = s.split(':').collect();
    if parts.len() > 3 {
        return None;
    }
    let (seconds, hours_minutes) = parts.split_last()?;
    let mut total = 0u64;
    for part in hours_minutes {
        total = total * 60 + part.trim().parse::<u64>().ok()?;
    }
    let seconds = seconds.trim();
    let (whole, frac) = seconds.split_once(['.', ',']).unwrap_or((seconds, ""));
    let whole: u64 = whole.parse().ok()?;
    if !frac.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let mut ms = 0;
    let mut scale = 100;
    for b in frac.bytes().take(3) {
        ms += u64::from(b - b'0') * scale;
        scale /= 10;
    }
    Some((total * 60 + whole) * 1000 + ms)
}

fn parse_seconds(s: &str) -> Option<u64> {
    let seconds: f64 = s.parse().ok()?;
    (seconds.is_finite() && seconds >= 0.0).then(|| (seconds * 1000.0).round() as u64)
}

/// `CM`, `CM1`, `CM 2`, `本編後CM`, `コマーシャル`; not `Acme` or `CMYK`.
fn is_commercial_title(title: &str) -> bool {
    if title.contains("コマーシャル") {
        return true;
    }
    let chars: Vec<char> = title.chars().map(fold_latin).collect();
    let is_letter = |i: Option<usize>| {
        i.and_then(|i| chars.get(i))
            .is_some_and(char::is_ascii_alphabetic)
    };
    (0..chars.len().saturating_sub(1)).any(|i| {
        chars[i] == 'c'
            && chars[i + 1] == 'm'
            && !is_letter(i.checked_sub(1))
            && !is_letter(Some(i + 2))
    })
}

/// Lowercases ASCII and folds full-width Latin letters (`ＣＭ`) to ASCII lowercase.
fn fold_latin(c: char) -> char {
    match c {
        'Ａ'..='Ｚ' | 'ａ'..='ｚ' => char::from_u32(c as u32 - 'Ａ' as u32 + 'A' as u32)
            .map_or(c, |c| c.to_ascii_lowercase()),
        _ => c.to_ascii_lowercase(),
    }
}

fn is_digit(c: char) -> bool {
    c.is_ascii_digit() || ('０'..='９').contains(&c)
}

/// Removes bracketed markers of up to four characters anywhere: `[新]`, `[字]`, `[SS]`, `[無料]`,
/// `［終］`.
fn strip_short_markers(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(c) = rest.chars().next() {
        let close = match c {
            '[' => Some(']'),
            '［' => Some('］'),
            _ => None,
        };
        if let Some(close) = close {
            let inner = &rest[c.len_utf8()..];
            if let Some(end) = inner.find(close) {
                let content = &inner[..end];
                if !content.is_empty()
                    && content.chars().count() <= 4
                    && !content.contains(['[', '［'])
                {
                    out.push(' ');
                    rest = &inner[end + close.len_utf8()..];
                    continue;
                }
            }
        }
        out.push(c);
        rest = &rest[c.len_utf8()..];
    }
    out
}

/// Byte offset where the episode part of a title starts, if any, and only after some title text.
fn episode_start(s: &str) -> Option<usize> {
    let starts_episode = |i: usize, c: char| -> bool {
        let after = &s[i + c.len_utf8()..];
        match c {
            '#' | '＃' => after.trim_start().chars().next().is_some_and(is_digit),
            '第' => {
                let numeral_end = after
                    .find(|c: char| !(is_digit(c) || "〇一二三四五六七八九十百千".contains(c)))
                    .unwrap_or(after.len());
                numeral_end > 0
                    && after[numeral_end..]
                        .chars()
                        .next()
                        .is_some_and(|c| "話回夜章部弾幕巻集".contains(c))
            }
            '「' | '『' | '▽' | '▼' => true,
            '(' | '（' => {
                let digits_end = after.find(|c: char| !is_digit(c)).unwrap_or(after.len());
                digits_end > 0 && after[digits_end..].starts_with([')', '）'])
            }
            'E' | 'e' => {
                let prev_alnum = s[..i]
                    .chars()
                    .next_back()
                    .is_some_and(|p| p.is_ascii_alphanumeric());
                if prev_alnum {
                    return false;
                }
                let word = &s[i..];
                let rest = if word.len() >= 7 && word[..7].eq_ignore_ascii_case("episode") {
                    &word[7..]
                } else if word.len() >= 2 && word[..2].eq_ignore_ascii_case("ep") {
                    &word[2..]
                } else {
                    return false;
                };
                rest.trim_start_matches([' ', '.', '#'])
                    .chars()
                    .next()
                    .is_some_and(is_digit)
            }
            _ => false,
        }
    };
    s.char_indices()
        .find(|&(i, c)| !s[..i].trim().is_empty() && starts_episode(i, c))
        .map(|(i, _)| i)
}

/// Removes `【...】` from either end unless that would leave nothing (`【推しの子】` is a title).
fn strip_lenticular(s: &str) -> &str {
    let mut s = s.trim();
    loop {
        if let Some(rest) = s.strip_prefix('【')
            && let Some(end) = rest.find('】')
        {
            let after = rest[end + '】'.len_utf8()..].trim();
            if !after.is_empty() {
                s = after;
                continue;
            }
        }
        if let Some(rest) = s.strip_suffix('】')
            && let Some(open) = rest.rfind('【')
        {
            let before = rest[..open].trim();
            if !before.is_empty() {
                s = before;
                continue;
            }
        }
        return s;
    }
}

fn collapse_whitespace(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spans(chapters: &[Chapter]) -> Vec<(u64, Option<u64>, &str, ChapterKind)> {
        chapters
            .iter()
            .map(|c| (c.start_ms, c.end_ms, c.title.as_str(), c.kind))
            .collect()
    }

    use ChapterKind::{Commercial as C, Main as M};

    #[test]
    fn ogm_chapters_sort_link_ends_and_classify_cm() {
        let text = "\u{feff}CHAPTER02=00:01:30.500\r\nCHAPTER02NAME=CM 1\r\n\
                    CHAPTER01=00:00:00.000\r\nCHAPTER01NAME=Aパート\r\n\
                    CHAPTER03=00:03:00.000\r\nCHAPTER03NAME=Bパート\r\n\
                    CHAPTER04=1:00:00.25\r\nchapter04name=本編後CM2\r\n\
                    CHAPTER05=01:00:30.000\r\nCHAPTER05NAME=Acme presents\r\n\
                    garbage line\r\nCHAPTER06=bad\r\n";
        assert_eq!(
            spans(&parse_ogm_chapters(text)),
            vec![
                (0, Some(90_500), "Aパート", M),
                (90_500, Some(180_000), "CM 1", C),
                (180_000, Some(3_600_250), "Bパート", M),
                (3_600_250, Some(3_630_000), "本編後CM2", C),
                (3_630_000, None, "Acme presents", M),
            ]
        );
    }

    #[test]
    fn ogm_commercial_detection() {
        for title in ["CM", "cm1", "CM 1", "ＣＭ", "提供・CM", "コマーシャル"] {
            assert!(is_commercial_title(title), "{title}");
        }
        for title in ["Acme", "CMYK", "本編", "Comedy"] {
            assert!(!is_commercial_title(title), "{title}");
        }
        let chapters = parse_ogm_chapters("CHAPTER01=00:00:10.000");
        assert_eq!(spans(&chapters), vec![(10_000, None, "Chapter 1", M)]);
    }

    #[test]
    fn edl_builds_alternating_chapters() {
        let text = "# comment\n0 15.5 3\n300.0 330 0\n500 510 1\n1700.25 1800 3\n";
        assert_eq!(
            spans(&parse_edl_chapters(text, Some(1_800_000))),
            vec![
                (0, Some(15_500), "CM 1", C),
                (15_500, Some(300_000), "本編 1", M),
                (300_000, Some(330_000), "CM 2", C),
                (330_000, Some(1_700_250), "本編 2", M),
                (1_700_250, Some(1_800_000), "CM 3", C),
            ]
        );
        assert_eq!(
            spans(&parse_edl_chapters("10 20 3", None)),
            vec![
                (0, Some(10_000), "本編 1", M),
                (10_000, Some(20_000), "CM 1", C),
                (20_000, None, "本編 2", M),
            ]
        );
        assert!(parse_edl_chapters("10 20 1\n", Some(60_000)).is_empty());
    }

    #[test]
    fn cm_sections_cover_edge_cases() {
        assert!(chapters_from_cm_sections(&[], 60_000).is_empty());
        assert_eq!(
            spans(&chapters_from_cm_sections(&[(0, 5_000)], 60_000)),
            vec![
                (0, Some(5_000), "CM 1", C),
                (5_000, Some(60_000), "本編 1", M)
            ]
        );
        assert_eq!(
            spans(&chapters_from_cm_sections(&[(50_000, 70_000)], 60_000)),
            vec![
                (0, Some(50_000), "本編 1", M),
                (50_000, Some(60_000), "CM 1", C)
            ]
        );
        assert_eq!(
            spans(&chapters_from_cm_sections(
                &[
                    (40_000, 45_000),
                    (10_000, 20_000),
                    (15_000, 25_000),
                    (25_000, 26_000),
                    (90_000, 95_000)
                ],
                60_000
            )),
            vec![
                (0, Some(10_000), "本編 1", M),
                (10_000, Some(26_000), "CM 1", C),
                (26_000, Some(40_000), "本編 2", M),
                (40_000, Some(45_000), "CM 2", C),
                (45_000, Some(60_000), "本編 3", M),
            ]
        );
        assert!(chapters_from_cm_sections(&[(70_000, 80_000), (5, 5)], 60_000).is_empty());
    }

    fn sample() -> Vec<Chapter> {
        chapters_from_cm_sections(
            &[(10_000, 20_000), (20_000, 20_000), (40_000, 50_000)],
            60_000,
        )
    }

    #[test]
    fn navigation() {
        let c = sample();
        // 本編1 0-10s, CM1 10-20s, 本編2 20-40s, CM2 40-50s, 本編3 50-60s
        assert_eq!(current_chapter_index(&c, 0), Some(0));
        assert_eq!(current_chapter_index(&c, 10_000), Some(1));
        assert_eq!(current_chapter_index(&c, 59_999), Some(4));
        assert_eq!(current_chapter_index(&[], 5), None);

        assert_eq!(next_chapter(&c, 0).map(|c| c.start_ms), Some(10_000));
        assert_eq!(next_chapter(&c, 9_800).map(|c| c.start_ms), Some(20_000));
        assert_eq!(next_chapter(&c, 55_000), None);

        assert_eq!(
            prev_chapter(&c, 25_000, 3_000).map(|c| c.start_ms),
            Some(20_000)
        );
        assert_eq!(
            prev_chapter(&c, 21_000, 3_000).map(|c| c.start_ms),
            Some(10_000)
        );
        assert_eq!(prev_chapter(&c, 1_000, 3_000).map(|c| c.start_ms), Some(0));

        assert_eq!(commercial_skip_target(&c, 12_000), Some(20_000));
        assert_eq!(commercial_skip_target(&c, 19_600), None);
        assert_eq!(commercial_skip_target(&c, 25_000), None);
        assert_eq!(commercial_skip_target(&c, 40_000), Some(50_000));
    }

    #[test]
    fn skip_spans_consecutive_cm_chapters() {
        let c = parse_ogm_chapters(
            "CHAPTER01=00:00:00.000\nCHAPTER01NAME=OP\n\
             CHAPTER02=00:00:10.000\nCHAPTER02NAME=CM1\n\
             CHAPTER03=00:00:20.000\nCHAPTER03NAME=CM2\n\
             CHAPTER04=00:00:30.000\nCHAPTER04NAME=Aパート\n",
        );
        assert_eq!(commercial_skip_target(&c, 11_000), Some(30_000));
    }

    #[test]
    fn sidecar_files_are_found_by_stem_and_full_name() {
        let dir = std::env::temp_dir().join(format!("marin-chapter-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let ts = dir.join("show.ts");
        assert!(load_sidecar_chapters(&ts, None).is_empty());

        std::fs::write(dir.join("show.ts.edl"), "10 20 3\n").unwrap();
        assert_eq!(load_sidecar_chapters(&ts, Some(30_000)).len(), 3);

        std::fs::write(dir.join("show.chapter"), "").unwrap();
        std::fs::write(
            dir.join("show.chapters.txt"),
            "CHAPTER01=00:00:00.000\nCHAPTER01NAME=本編\n",
        )
        .unwrap();
        let chapters = load_sidecar_chapters(&ts, Some(30_000));
        assert_eq!(spans(&chapters), vec![(0, None, "本編", M)]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn series_titles_from_real_epg_names() {
        let cases = [
            (
                "[新]灯台守のマリン #01「はじまりの光」[字]",
                "灯台守のマリン",
            ),
            ("アニメ テスト作品 第12話[終]", "アニメ テスト作品"),
            ("【アニメ】テスト作品　＃１２　サブタイトル", "テスト作品"),
            ("［新］ドラマ「特別編」［字］［デ］", "ドラマ"),
            ("連続ドラマ 第十二回「再会」", "連続ドラマ"),
            ("Drama Show EP12 The End", "Drama Show"),
            ("Drama Show Episode 3", "Drama Show"),
            ("テスト作品(5)[再]", "テスト作品"),
            ("ニュース7", "ニュース7"),
            ("STEP UP 英会話", "STEP UP 英会話"),
            ("【推しの子】 #01", "【推しの子】"),
            ("「名探偵」スペシャル[SS][無料]", "「名探偵」スペシャル"),
            ("  タイトル　 -  #3", "タイトル"),
            ("#01", "#01"),
            ("[字]", "[字]"),
            ("映画　ザ・テスト【吹替版】", "映画 ザ・テスト"),
        ];
        for (raw, expected) in cases {
            assert_eq!(extract_series_title(raw), expected, "{raw}");
        }
    }

    #[test]
    fn episode_part() {
        assert_eq!(
            extract_episode("[新]灯台守のマリン #01「はじまりの光」[字]").as_deref(),
            Some("#01「はじまりの光」")
        );
        assert_eq!(
            extract_episode("アニメ テスト作品 第12話[終]").as_deref(),
            Some("第12話")
        );
        assert_eq!(extract_episode("ニュース7"), None);
    }
}
