//! しょぼいカレンダー (Syoboi Calendar) enricher plugin.
//!
//! Queries `cal.syoboi.jp` JSON endpoints (`ProgramByDate` when `broadcast_time`
//! is available, or `rss2.php?alt=json` otherwise), caches the parsed schedule
//! in plugin storage with a configurable TTL, and matches the EPG `ProgramInfo`
//! against schedule entries by normalized title similarity, broadcast time
//! proximity, and channel name. Falls back gracefully to parsing `program.name`
//! if the network is unavailable or no entry matches.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use marin_plugin::enricher::{self, exports::marin::plugin::enricher as api};
use marin_plugin::sink::marin::plugin::host::{self, LogLevel, Method, Request};
use marin_plugin::types::{Enrichment, ProgramInfo};
use regex_lite::Regex;
use serde::{Deserialize, Serialize};

const DEFAULT_API_BASE: &str = "https://cal.syoboi.jp";
const DEFAULT_CACHE_TTL_MINUTES: u64 = 60;
const MAX_STORAGE_BYTES: usize = 1_048_576; // 1 MiB host limit

/// EPG bracketed markers such as `[新]`, `[字]`, `[終]`, `【再】`, `［二］`.
static BRACKET_MARKER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[\[【［][^\]】］]{1,4}[\]】］]").expect("valid regex"));

/// Episode number patterns after full-width digits/ASCII are folded.
/// Matches `#9`, `#9.5`, `第9話`, `第9回`, `EP9`, `EP.9`, `Episode 9`.
static EPISODE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)(?:#\s*([0-9]+(?:\.[0-9]+)?)|第\s*([0-9]+(?:\.[0-9]+)?)\s*[話回]|\bep(?:isode)?\.?\s*([0-9]+(?:\.[0-9]+)?))",
    )
    .expect("valid regex")
});

#[derive(Debug, Clone, Deserialize)]
struct Settings {
    #[serde(default = "default_api_base")]
    api_base: String,
    #[serde(default = "default_cache_ttl_minutes")]
    cache_ttl_minutes: u64,
    #[serde(default = "default_enabled_tags")]
    enabled_tags: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            api_base: default_api_base(),
            cache_ttl_minutes: default_cache_ttl_minutes(),
            enabled_tags: default_enabled_tags(),
        }
    }
}

fn default_api_base() -> String {
    DEFAULT_API_BASE.to_string()
}

fn default_cache_ttl_minutes() -> u64 {
    DEFAULT_CACHE_TTL_MINUTES
}

fn default_enabled_tags() -> bool {
    true
}

impl Settings {
    fn from_json(raw: &str) -> Self {
        let mut parsed = serde_json::from_str::<Settings>(raw).unwrap_or_default();
        let trimmed = parsed.api_base.trim().trim_end_matches('/');
        if trimmed.is_empty() {
            parsed.api_base = default_api_base();
        } else {
            parsed.api_base = trimmed.to_string();
        }
        parsed
    }
}

static SETTINGS: LazyLock<Mutex<Settings>> = LazyLock::new(|| Mutex::new(Settings::default()));

/// Compact representation of a Syoboi Calendar program entry for matching and caching.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct ScheduleEntry {
    title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    short_title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    sub_title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    count: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    st_time: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ed_time: Option<i64>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    ch_name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    cat: String,
    #[serde(default, skip_serializing_if = "is_zero")]
    flag: u32,
}

fn is_zero(v: &u32) -> bool {
    *v == 0
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CachedSchedule {
    fetched_at: i64,
    entries: Vec<ScheduleEntry>,
}

/// Abstraction over host capabilities so core logic can be unit-tested natively.
trait HostEnv {
    fn log(&self, level: LogLevel, message: &str);
    fn storage_get(&self, key: &str) -> Option<Vec<u8>>;
    fn storage_set(&self, key: &str, value: &[u8]);
    fn http_get(&self, url: &str) -> Result<(u16, Vec<u8>), String>;
    fn now_unix(&self) -> i64;
}

struct WasmHost;

impl HostEnv for WasmHost {
    fn log(&self, level: LogLevel, message: &str) {
        host::log(level, message);
    }

    fn storage_get(&self, key: &str) -> Option<Vec<u8>> {
        match host::storage_get(key) {
            Ok(v) => v,
            Err(e) => {
                host::log(LogLevel::Warn, &format!("storage_get({key}) failed: {e:?}"));
                None
            }
        }
    }

    fn storage_set(&self, key: &str, value: &[u8]) {
        if value.len() > MAX_STORAGE_BYTES {
            host::log(
                LogLevel::Warn,
                &format!("cache entry for {key} exceeds 1 MiB ({} bytes), skipping", value.len()),
            );
            return;
        }
        if let Err(e) = host::storage_set(key, value) {
            host::log(LogLevel::Warn, &format!("storage_set({key}) failed: {e:?}"));
        }
    }

    fn http_get(&self, url: &str) -> Result<(u16, Vec<u8>), String> {
        let resp = host::http_request(&Request {
            method: Method::Get,
            url: url.to_string(),
            headers: vec![
                ("accept".into(), "application/json".into()),
                ("user-agent".into(), "marin-syobocal-enricher/0.1.0".into()),
            ],
            body: None,
        })
        .map_err(|e| format!("{e:?}"))?;
        Ok((resp.status, resp.body))
    }

    fn now_unix(&self) -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0)
    }
}

struct Syobocal;

impl enricher::Guest for Syobocal {
    fn configure(settings: String) -> Result<(), String> {
        let parsed = Settings::from_json(&settings);
        if let Ok(mut guard) = SETTINGS.lock() {
            *guard = parsed;
        }
        Ok(())
    }
}

impl api::Guest for Syobocal {
    fn enrich(_id: String, program: ProgramInfo) -> Result<Enrichment, String> {
        let settings = SETTINGS
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        Ok(enrich_with_env(&WasmHost, &settings, &program))
    }
}

enricher::export_enricher!(Syobocal);

fn enrich_with_env<H: HostEnv>(env: &H, settings: &Settings, program: &ProgramInfo) -> Enrichment {
    let broadcast_unix = program
        .broadcast_time
        .as_deref()
        .and_then(parse_rfc3339_unix);

    let (url, cache_key) = build_endpoint(&settings.api_base, broadcast_unix);
    let now = {
        let t = env.now_unix();
        if t > 0 {
            t
        } else {
            broadcast_unix.unwrap_or(0)
        }
    };

    let entries = load_schedule(env, settings, &url, &cache_key, now);
    if let Some(entries) = entries {
        if let Some(matched) = find_best_match(program, broadcast_unix, &entries) {
            return build_enrichment_from_entry(matched, program, settings.enabled_tags);
        }
        env.log(
            LogLevel::Debug,
            &format!(
                "no Syoboi Calendar match for {:?} (checked {} entries)",
                program.name,
                entries.len()
            ),
        );
    }

    fallback_enrichment(program)
}

fn build_endpoint(api_base: &str, broadcast_unix: Option<i64>) -> (String, String) {
    if let Some(unix) = broadcast_unix {
        let start_date = jst_schedule_start_date(unix);
        let url = format!("{api_base}/json.php?Req=ProgramByDate&Start={start_date}&Days=2");
        let cache_key = format!("syobocal-date-{start_date}");
        (url, cache_key)
    } else {
        let url = format!("{api_base}/rss2.php?alt=json");
        let cache_key = "syobocal-rss2-latest".to_string();
        (url, cache_key)
    }
}

fn load_schedule<H: HostEnv>(
    env: &H,
    settings: &Settings,
    url: &str,
    cache_key: &str,
    now_unix: i64,
) -> Option<Vec<ScheduleEntry>> {
    let ttl_secs = (settings.cache_ttl_minutes as i64).saturating_mul(60);

    if ttl_secs > 0
        && let Some(raw) = env.storage_get(cache_key)
        && let Ok(cached) = serde_json::from_slice::<CachedSchedule>(&raw)
        && now_unix >= cached.fetched_at
        && (now_unix - cached.fetched_at) < ttl_secs
    {
        return Some(cached.entries);
    }

    let (status, body) = match env.http_get(url) {
        Ok(r) => r,
        Err(e) => {
            env.log(LogLevel::Warn, &format!("syobocal fetch failed: {e}"));
            return None;
        }
    };

    if status != 200 {
        env.log(
            LogLevel::Warn,
            &format!("syobocal returned HTTP {status} for {url}"),
        );
        return None;
    }

    let entries = match parse_schedule_json(&body) {
        Ok(entries) => entries,
        Err(e) => {
            env.log(LogLevel::Warn, &format!("syobocal JSON parse failed: {e}"));
            return None;
        }
    };

    if ttl_secs > 0 {
        let cached = CachedSchedule {
            fetched_at: now_unix,
            entries: entries.clone(),
        };
        if let Ok(bytes) = serde_json::to_vec(&cached) {
            env.storage_set(cache_key, &bytes);
        }
    }

    Some(entries)
}

/// Parses Syoboi Calendar JSON from either:
/// - `json.php?Req=ProgramByDate&Start=...&Days=...` (`{"Programs": { "<pid>": { ... } }}` or array)
/// - `rss2.php?alt=json` (`{"items": [ { ... } ]}`)
fn parse_schedule_json(bytes: &[u8]) -> Result<Vec<ScheduleEntry>, String> {
    let root: serde_json::Value =
        serde_json::from_slice(bytes).map_err(|e| format!("invalid json: {e}"))?;

    let mut raw_items: Vec<&serde_json::Value> = Vec::new();
    if let Some(programs) = root.get("Programs") {
        match programs {
            serde_json::Value::Object(map) => raw_items.extend(map.values()),
            serde_json::Value::Array(arr) => raw_items.extend(arr.iter()),
            serde_json::Value::Null => {}
            _ => return Err("unexpected Programs field type".into()),
        }
    } else if let Some(items) = root.get("items") {
        match items {
            serde_json::Value::Array(arr) => raw_items.extend(arr.iter()),
            serde_json::Value::Null => {}
            _ => return Err("unexpected items field type".into()),
        }
    } else if let Some(arr) = root.as_array() {
        raw_items.extend(arr.iter());
    } else {
        return Err("missing Programs or items in Syoboi Calendar response".into());
    }

    let mut entries = Vec::with_capacity(raw_items.len());
    for item in raw_items {
        let Some(obj) = item.as_object() else {
            continue;
        };
        if is_deleted(obj.get("Deleted")) {
            continue;
        }
        let title = value_as_string(obj.get("Title")).unwrap_or_default();
        if title.is_empty() {
            continue;
        }
        let short_title = value_as_string(obj.get("ShortTitle")).unwrap_or_default();
        let sub_title = value_as_string(obj.get("SubTitle")).unwrap_or_default();
        let count = value_as_string(obj.get("Count")).filter(|s| !s.is_empty());
        let st_time = value_as_i64(obj.get("StTime"));
        let ed_time = value_as_i64(obj.get("EdTime"));
        let ch_name = value_as_string(obj.get("ChName")).unwrap_or_default();
        let cat = value_as_string(obj.get("Cat")).unwrap_or_default();
        let flag = value_as_i64(obj.get("Flag")).unwrap_or(0).max(0) as u32;

        entries.push(ScheduleEntry {
            title,
            short_title,
            sub_title,
            count,
            st_time,
            ed_time,
            ch_name,
            cat,
            flag,
        });
    }

    Ok(entries)
}

fn is_deleted(val: Option<&serde_json::Value>) -> bool {
    match val {
        Some(serde_json::Value::Bool(b)) => *b,
        Some(serde_json::Value::Number(n)) => n.as_i64().is_some_and(|i| i != 0),
        Some(serde_json::Value::String(s)) => {
            let t = s.trim();
            t == "1" || t.eq_ignore_ascii_case("true")
        }
        _ => false,
    }
}

fn value_as_string(val: Option<&serde_json::Value>) -> Option<String> {
    match val {
        Some(serde_json::Value::String(s)) => Some(s.trim().to_string()),
        Some(serde_json::Value::Number(n)) => Some(n.to_string()),
        _ => None,
    }
}

fn value_as_i64(val: Option<&serde_json::Value>) -> Option<i64> {
    match val {
        Some(serde_json::Value::Number(n)) => n.as_i64(),
        Some(serde_json::Value::String(s)) => s.trim().parse::<i64>().ok(),
        _ => None,
    }
}

fn build_enrichment_from_entry(
    entry: &ScheduleEntry,
    program: &ProgramInfo,
    enabled_tags: bool,
) -> Enrichment {
    let episode = entry.count.clone().or_else(|| {
        program
            .name
            .as_deref()
            .and_then(|n| fallback_from_program_name(n).episode)
    });

    let mut tags = Vec::new();
    if enabled_tags && is_anime_category(&entry.cat) {
        tags.push("アニメ".to_string());
    }

    Enrichment {
        work: Some(entry.title.clone()),
        episode,
        tags,
    }
}

/// Syoboi Calendar categories: 1=アニメ, 7=OVA, 8=アニメ関連/映画, 10=アニメ(終了/再放送).
/// Empty category is treated as anime (default for Syoboi Calendar).
fn is_anime_category(cat: &str) -> bool {
    matches!(cat, "" | "1" | "7" | "8" | "10")
}

/// Scores and selects the best matching Syoboi Calendar entry for `program`.
fn find_best_match<'a>(
    program: &ProgramInfo,
    broadcast_unix: Option<i64>,
    entries: &'a [ScheduleEntry],
) -> Option<&'a ScheduleEntry> {
    let raw_name = program.name.as_deref().unwrap_or("").trim();
    if raw_name.is_empty() {
        return None;
    }

    let prog_norm = normalize_for_match(raw_name);
    let fallback = fallback_from_program_name(raw_name);
    let prog_work_norm = fallback
        .work
        .as_deref()
        .map(normalize_for_match)
        .unwrap_or_default();

    let service_norm = program.service.as_deref().map(normalize_channel);

    let min_score = if broadcast_unix.is_some() { 45.0 } else { 48.0 };
    let mut best: Option<(f64, &'a ScheduleEntry)> = None;

    for entry in entries {
        let Some(score) = score_candidate(
            &prog_norm,
            &prog_work_norm,
            service_norm.as_deref(),
            broadcast_unix,
            entry,
        ) else {
            continue;
        };

        if score >= min_score && best.is_none_or(|(best_score, _)| score > best_score) {
            best = Some((score, entry));
        }
    }

    best.map(|(_, entry)| entry)
}

fn score_candidate(
    prog_norm: &str,
    prog_work_norm: &str,
    service_norm: Option<&str>,
    broadcast_unix: Option<i64>,
    entry: &ScheduleEntry,
) -> Option<f64> {
    let title_norm = normalize_for_match(&entry.title);
    let short_norm = normalize_for_match(&entry.short_title);
    if title_norm.is_empty() && short_norm.is_empty() {
        return None;
    }

    let title_sim = best_title_similarity(prog_norm, prog_work_norm, &title_norm, &short_norm);

    let (time_score, time_within_30m) = match (broadcast_unix, entry.st_time) {
        (Some(bt), Some(st)) => {
            let diff = match entry.ed_time {
                Some(ed) if ed >= st && bt >= st && bt <= ed => 0,
                Some(ed) if ed >= st => (bt - st).abs().min((bt - ed).abs()),
                _ => (bt - st).abs(),
            };
            if diff == 0 {
                (30.0, true)
            } else if diff <= 1800 {
                (30.0 - (diff as f64 / 1800.0) * 25.0, true)
            } else if diff <= 7200 {
                (0.0, false)
            } else {
                (-20.0, false)
            }
        }
        _ => (0.0, false),
    };

    let ch_match = match (service_norm, entry.ch_name.is_empty()) {
        (Some(svc), false) => {
            let entry_ch = normalize_channel(&entry.ch_name);
            channels_match(svc, &entry_ch)
        }
        _ => false,
    };

    // Require meaningful title similarity to avoid false positives from unrelated shows.
    if title_sim < 0.30 && !(title_sim >= 0.15 && time_within_30m && ch_match) {
        return None;
    }

    let mut score = title_sim * 60.0 + time_score;
    if ch_match {
        score += 20.0;
    }

    if !entry.sub_title.is_empty() {
        let sub_norm = normalize_for_match(&entry.sub_title);
        if sub_norm.chars().count() >= 2 && prog_norm.contains(&sub_norm) {
            score += 10.0;
        }
    }

    Some(score)
}

fn best_title_similarity(
    prog_norm: &str,
    prog_work_norm: &str,
    entry_title_norm: &str,
    entry_short_norm: &str,
) -> f64 {
    let mut best = 0.0_f64;
    for prog in [prog_norm, prog_work_norm] {
        if prog.is_empty() {
            continue;
        }
        for target in [entry_title_norm, entry_short_norm] {
            if target.is_empty() {
                continue;
            }
            best = best.max(pair_similarity(prog, target));
        }
    }
    best
}

fn pair_similarity(a: &str, b: &str) -> f64 {
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    if a == b {
        return 1.0;
    }
    let a_len = a.chars().count();
    let b_len = b.chars().count();

    if b_len >= 2 && a.starts_with(b) {
        return 0.95;
    }
    if a_len >= 2 && b.starts_with(a) {
        return 0.90;
    }
    if b_len >= 2 && a.contains(b) {
        return 0.85;
    }
    if a_len >= 2 && b.contains(a) {
        return 0.80;
    }

    bigram_dice(a, b)
}

/// Sørensen-Dice coefficient over character bigrams (handles Japanese & Latin titles well).
fn bigram_dice(a: &str, b: &str) -> f64 {
    let a_chars: Vec<char> = a.chars().collect();
    let b_chars: Vec<char> = b.chars().collect();
    if a_chars.len() < 2 || b_chars.len() < 2 {
        return 0.0;
    }

    let mut counts: HashMap<(char, char), usize> = HashMap::new();
    for w in a_chars.windows(2) {
        *counts.entry((w[0], w[1])).or_insert(0) += 1;
    }

    let mut intersection = 0usize;
    for w in b_chars.windows(2) {
        if let Some(c) = counts.get_mut(&(w[0], w[1]))
            && *c > 0
        {
            *c -= 1;
            intersection += 1;
        }
    }

    let total = (a_chars.len() - 1) + (b_chars.len() - 1);
    (2.0 * intersection as f64) / total as f64
}

/// Strips ARIB enclosed characters (e.g., `🈟`, `🈑`, `🈡`) and bracketed EPG markers
/// (`[新]`, `[字]`, `[終]`, `【再】`, etc.).
fn strip_arib_markers(s: &str) -> String {
    let no_enclosed: String = s.chars().filter(|&c| !is_arib_enclosed(c)).collect();
    BRACKET_MARKER.replace_all(&no_enclosed, " ").into_owned()
}

fn is_arib_enclosed(c: char) -> bool {
    matches!(c, '\u{1F130}'..='\u{1F18F}' | '\u{1F200}'..='\u{1F25F}')
}

/// Converts full-width ASCII (`！`..`～`) to half-width and ideographic space to `' '`.
fn fold_fullwidth(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            '\u{FF01}'..='\u{FF5E}' => char::from_u32(c as u32 - 0xFF01 + 0x21).unwrap_or(c),
            '\u{3000}' => ' ',
            _ => c,
        })
        .collect()
}

/// Normalizes a title for fuzzy comparison: strips ARIB marks, folds full-width ASCII,
/// lowercases ASCII, and removes whitespace and punctuation.
fn normalize_for_match(s: &str) -> String {
    let stripped = strip_arib_markers(s);
    let folded = fold_fullwidth(&stripped);
    folded
        .chars()
        .filter_map(|c| {
            if c.is_whitespace() || is_strip_punct(c) {
                None
            } else {
                Some(c.to_ascii_lowercase())
            }
        })
        .collect()
}

fn is_strip_punct(c: char) -> bool {
    matches!(
        c,
        '!' | '?'
            | ':'
            | ';'
            | ','
            | '.'
            | '/'
            | '\\'
            | '-'
            | '_'
            | '~'
            | '〜'
            | '～'
            | '・'
            | '「'
            | '」'
            | '『'
            | '』'
            | '('
            | ')'
            | '['
            | ']'
            | '【'
            | '】'
            | '［'
            | '］'
            | '〈'
            | '〉'
            | '《'
            | '》'
            | '"'
            | '\''
            | '’'
            | '”'
            | '“'
            | '#'
            | '★'
            | '☆'
            | '♪'
    )
}

fn normalize_channel(s: &str) -> String {
    let folded = fold_fullwidth(s);
    let compact: String = folded
        .chars()
        .filter(|c| !c.is_whitespace() && !matches!(c, '-' | '・' | '　' | '_' | '/'))
        .map(|c| c.to_ascii_lowercase())
        .collect();

    if compact.starts_with("tokyomx") {
        return "tokyomx".into();
    }
    if compact.starts_with("bs11") {
        return "bs11".into();
    }
    if compact.starts_with("nhk総合") {
        return "nhk総合".into();
    }
    if compact.starts_with("nhkeテレ") || compact.starts_with("eテレ") {
        return "nhkeテレ".into();
    }
    if compact.starts_with("テレビ東京") || compact.starts_with("テレ東") {
        return "テレビ東京".into();
    }
    if compact.starts_with("日本テレビ") || compact.starts_with("日テレ") {
        return "日本テレビ".into();
    }
    if compact.starts_with("テレビ朝日") || compact.starts_with("テレ朝") {
        return "テレビ朝日".into();
    }
    if compact.starts_with("フジテレビ") {
        return "フジテレビ".into();
    }
    if compact == "tbs" || compact.starts_with("tbs1") || compact.starts_with("tbsテレビ") {
        return "tbs".into();
    }
    if compact.starts_with("atx") {
        return "atx".into();
    }
    if compact.starts_with("bs日テレ") || compact.starts_with("bs日本") {
        return "bs日テレ".into();
    }
    if compact.starts_with("bs朝日") {
        return "bs朝日".into();
    }
    if compact.starts_with("bstbs") {
        return "bstbs".into();
    }
    if compact.starts_with("bsテレ東") || compact.starts_with("bsジャパン") {
        return "bsテレ東".into();
    }
    if compact.starts_with("bsフジ") {
        return "bsフジ".into();
    }
    if compact.starts_with("mbs") || compact.contains("毎日放送") {
        return "mbs".into();
    }
    if compact.starts_with("abc") || compact.starts_with("朝日放送") {
        return "abc".into();
    }
    if compact.starts_with("関西テレビ") || compact.starts_with("カンテレ") {
        return "関西テレビ".into();
    }
    if compact.starts_with("読売テレビ") || compact == "ytv" {
        return "読売テレビ".into();
    }

    compact
}

fn channels_match(a: &str, b: &str) -> bool {
    if a.is_empty() || b.is_empty() {
        return false;
    }
    a == b || a.starts_with(b) || b.starts_with(a)
}

fn fallback_enrichment(program: &ProgramInfo) -> Enrichment {
    program
        .name
        .as_deref()
        .map(fallback_from_program_name)
        .unwrap_or(Enrichment {
            work: None,
            episode: None,
            tags: Vec::new(),
        })
}

fn fallback_from_program_name(name: &str) -> Enrichment {
    let cleaned = fold_fullwidth(&strip_arib_markers(name));
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");

    if let Some(m) = EPISODE_RE.captures(&collapsed) {
        let episode = m
            .get(1)
            .or_else(|| m.get(2))
            .or_else(|| m.get(3))
            .map(|e| e.as_str().to_string());
        let start = m.get(0).expect("group 0 always matches").start();
        let work = collapsed[..start].trim_matches(|c: char| {
            c.is_whitespace() || matches!(c, '「' | '『' | '-' | ':' | '：')
        });
        return Enrichment {
            work: (!work.is_empty()).then(|| work.to_string()),
            episode,
            tags: Vec::new(),
        };
    }

    let work = collapsed
        .split('「')
        .next()
        .unwrap_or(&collapsed)
        .trim();
    Enrichment {
        work: (!work.is_empty()).then(|| work.to_string()),
        episode: None,
        tags: Vec::new(),
    }
}

/// Parses an RFC 3339 timestamp (e.g. `"2026-04-10T23:30:00+09:00"` or `"2026-04-10T14:30:00Z"`)
/// into Unix epoch seconds.
fn parse_rfc3339_unix(s: &str) -> Option<i64> {
    let s = s.trim();
    if s.len() < 20 {
        return None;
    }
    let bytes = s.as_bytes();
    if bytes[4] != b'-'
        || bytes[7] != b'-'
        || (bytes[10] != b'T' && bytes[10] != b't' && bytes[10] != b' ')
        || bytes[13] != b':'
        || bytes[16] != b':'
    {
        return None;
    }

    let year: i32 = s[0..4].parse().ok()?;
    let month: u32 = s[5..7].parse().ok()?;
    let day: u32 = s[8..10].parse().ok()?;
    let hour: u32 = s[11..13].parse().ok()?;
    let minute: u32 = s[14..16].parse().ok()?;
    let second: u32 = s[17..19].parse().ok()?;

    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 60
    {
        return None;
    }

    let mut rest = &s[19..];
    if let Some(after_dot) = rest.strip_prefix('.') {
        let digits = after_dot.bytes().take_while(|b| b.is_ascii_digit()).count();
        rest = &after_dot[digits..];
    }

    let offset_secs: i64 = if rest.eq_ignore_ascii_case("Z") {
        0
    } else if rest.len() == 6 && (rest.starts_with('+') || rest.starts_with('-')) {
        let sign: i64 = if rest.starts_with('+') { 1 } else { -1 };
        if rest.as_bytes()[3] != b':' {
            return None;
        }
        let oh: i64 = rest[1..3].parse().ok()?;
        let om: i64 = rest[4..6].parse().ok()?;
        if oh > 23 || om > 59 {
            return None;
        }
        sign * (oh * 3600 + om * 60)
    } else {
        return None;
    };

    let days = days_from_civil(year, month, day);
    let local_secs = days * 86_400 + (hour as i64) * 3600 + (minute as i64) * 60 + (second as i64);
    Some(local_secs - offset_secs)
}

/// Returns the `YYYY-MM-DD` start date (in JST) to query Syoboi Calendar's `ProgramByDate`.
/// For late-night broadcasts (00:00–04:59 JST), shifts back 1 day so the 2-day window
/// covers both the late-night broadcast and the following day.
fn jst_schedule_start_date(unix_secs: i64) -> String {
    const JST_OFFSET: i64 = 9 * 3600;
    let jst_secs = unix_secs + JST_OFFSET;
    let mut days = jst_secs.div_euclid(86_400);
    let secs_of_day = jst_secs.rem_euclid(86_400);
    let hour = secs_of_day / 3600;
    if hour < 5 {
        days -= 1;
    }
    let (y, m, d) = civil_from_days(days);
    format!("{y:04}-{m:02}-{d:02}")
}

/// Howard Hinnant's algorithm: civil date to days since 1970-01-01.
fn days_from_civil(y: i32, m: u32, d: u32) -> i64 {
    let y = y as i64 - if m <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let m = m as u64;
    let d = d as u64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe as i64 - 719_468
}

/// Howard Hinnant's algorithm: days since 1970-01-01 to civil `(year, month, day)`.
fn civil_from_days(z: i64) -> (i32, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + if m <= 2 { 1 } else { 0 };
    (year as i32, m as u32, d as u32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    struct MockHost {
        now: i64,
        storage: RefCell<HashMap<String, Vec<u8>>>,
        http_response: RefCell<Result<(u16, Vec<u8>), String>>,
        http_calls: RefCell<Vec<String>>,
    }

    impl MockHost {
        fn new(now: i64, http_response: Result<(u16, Vec<u8>), String>) -> Self {
            Self {
                now,
                storage: RefCell::new(HashMap::new()),
                http_response: RefCell::new(http_response),
                http_calls: RefCell::new(Vec::new()),
            }
        }
    }

    impl HostEnv for MockHost {
        fn log(&self, _level: LogLevel, _message: &str) {}

        fn storage_get(&self, key: &str) -> Option<Vec<u8>> {
            self.storage.borrow().get(key).cloned()
        }

        fn storage_set(&self, key: &str, value: &[u8]) {
            self.storage
                .borrow_mut()
                .insert(key.to_string(), value.to_vec());
        }

        fn http_get(&self, url: &str) -> Result<(u16, Vec<u8>), String> {
            self.http_calls.borrow_mut().push(url.to_string());
            self.http_response.borrow().clone()
        }

        fn now_unix(&self) -> i64 {
            self.now
        }
    }

    const SAMPLE_PROGRAM_BY_DATE: &str = r#"{
      "Programs": {
        "654321": {
          "PID": "654321",
          "TID": "7001",
          "StTime": "1775831400",
          "EdTime": "1775833200",
          "ChID": "19",
          "StOffset": "0",
          "SubTitle": "旅立ち",
          "Count": "1",
          "Flag": "2",
          "Deleted": "0",
          "Warn": "0",
          "Revision": "1",
          "AllDay": "0",
          "Title": "灯台守のマリン",
          "ShortTitle": "マリン",
          "Cat": "1",
          "ChName": "TOKYO MX"
        },
        "654322": {
          "PID": "654322",
          "TID": "7002",
          "StTime": "1775833200",
          "EdTime": "1775835000",
          "ChID": "128",
          "SubTitle": "霧の港",
          "Count": "12",
          "Flag": "4",
          "Deleted": "0",
          "Title": "葬送のフリーレン",
          "ShortTitle": "",
          "Cat": "1",
          "ChName": "BS11"
        },
        "654323": {
          "PID": "654323",
          "TID": "7003",
          "StTime": "1775831400",
          "EdTime": "1775833200",
          "Count": "5",
          "Deleted": "1",
          "Title": "削除された番組",
          "Cat": "1",
          "ChName": "TOKYO MX"
        }
      }
    }"#;

    const SAMPLE_RSS2_JSON: &str = r#"{
      "items": [
        {
          "StTime": "1775831400",
          "EdTime": "1775833200",
          "Count": "7",
          "SubTitle": "星の見える夜",
          "Deleted": "0",
          "Title": "ぼっち・ざ・ろっく！",
          "ShortTitle": "ぼざろ",
          "Cat": "1",
          "ChName": "TOKYO MX"
        }
      ]
    }"#;

    #[test]
    fn parse_program_by_date_skips_deleted() {
        let entries = parse_schedule_json(SAMPLE_PROGRAM_BY_DATE.as_bytes()).unwrap();
        assert_eq!(entries.len(), 2);
        assert!(entries.iter().any(|e| e.title == "灯台守のマリン" && e.count.as_deref() == Some("1")));
        assert!(entries.iter().any(|e| e.title == "葬送のフリーレン" && e.count.as_deref() == Some("12")));
        assert!(!entries.iter().any(|e| e.title == "削除された番組"));
    }

    #[test]
    fn parse_rss2_json_format() {
        let entries = parse_schedule_json(SAMPLE_RSS2_JSON.as_bytes()).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].title, "ぼっち・ざ・ろっく！");
        assert_eq!(entries[0].short_title, "ぼざろ");
        assert_eq!(entries[0].count.as_deref(), Some("7"));
        assert_eq!(entries[0].ch_name, "TOKYO MX");
    }

    #[test]
    fn strip_arib_prefixes_and_enclosed_symbols() {
        assert_eq!(
            normalize_for_match("[新][字]🈟灯台守のマリン　＃１「旅立ち」"),
            "灯台守のマリン1旅立ち"
        );
        assert_eq!(
            normalize_for_match("【再】［二］葬送のフリーレン[終]🈑"),
            "葬送のフリーレン"
        );
    }

    #[test]
    fn rfc3339_and_jst_date_conversion() {
        // 2026-04-10T23:30:00+09:00 -> 2026-04-10T14:30:00Z -> 1775831400
        let ts = parse_rfc3339_unix("2026-04-10T23:30:00+09:00").unwrap();
        assert_eq!(ts, 1_775_831_400);
        assert_eq!(jst_schedule_start_date(ts), "2026-04-10");

        // Late-night 01:30 JST on 2026-04-11 shifts start date back to 2026-04-10.
        let late = parse_rfc3339_unix("2026-04-11T01:30:00+09:00").unwrap();
        assert_eq!(jst_schedule_start_date(late), "2026-04-10");
    }

    #[test]
    fn matches_by_title_time_and_channel() {
        let host = MockHost::new(
            1_775_831_500,
            Ok((200, SAMPLE_PROGRAM_BY_DATE.as_bytes().to_vec())),
        );
        let settings = Settings::default();
        let program = ProgramInfo {
            name: Some("[新][字]灯台守のマリン #1「旅立ち」".into()),
            service: Some("TOKYO MX1".into()),
            broadcast_time: Some("2026-04-10T23:35:00+09:00".into()),
        };

        let result = enrich_with_env(&host, &settings, &program);
        assert_eq!(result.work.as_deref(), Some("灯台守のマリン"));
        assert_eq!(result.episode.as_deref(), Some("1"));
        assert_eq!(result.tags, vec!["アニメ"]);

        let calls = host.http_calls.borrow();
        assert_eq!(calls.len(), 1);
        assert_eq!(
            calls[0],
            "https://cal.syoboi.jp/json.php?Req=ProgramByDate&Start=2026-04-10&Days=2"
        );
    }

    #[test]
    fn caches_schedule_within_ttl() {
        let host = MockHost::new(
            1_775_831_500,
            Ok((200, SAMPLE_PROGRAM_BY_DATE.as_bytes().to_vec())),
        );
        let settings = Settings::default();
        let program = ProgramInfo {
            name: Some("🈟葬送のフリーレン[終]".into()),
            service: Some("BS11イレブン".into()),
            broadcast_time: Some("2026-04-11T00:05:00+09:00".into()),
        };

        let r1 = enrich_with_env(&host, &settings, &program);
        assert_eq!(r1.work.as_deref(), Some("葬送のフリーレン"));
        assert_eq!(r1.episode.as_deref(), Some("12"));
        assert_eq!(host.http_calls.borrow().len(), 1);

        // Second call within TTL uses storage cache without hitting HTTP.
        let r2 = enrich_with_env(&host, &settings, &program);
        assert_eq!(r2.work.as_deref(), Some("葬送のフリーレン"));
        assert_eq!(r2.episode.as_deref(), Some("12"));
        assert_eq!(host.http_calls.borrow().len(), 1);
    }

    #[test]
    fn uses_rss2_when_broadcast_time_absent_and_respects_enabled_tags() {
        let host = MockHost::new(
            1_775_831_500,
            Ok((200, SAMPLE_RSS2_JSON.as_bytes().to_vec())),
        );
        let settings = Settings::from_json(r#"{"enabled_tags": false}"#);
        let program = ProgramInfo {
            name: Some("[字]ぼっち・ざ・ろっく！　第７話".into()),
            service: Some("TOKYO MX".into()),
            broadcast_time: None,
        };

        let result = enrich_with_env(&host, &settings, &program);
        assert_eq!(result.work.as_deref(), Some("ぼっち・ざ・ろっく！"));
        assert_eq!(result.episode.as_deref(), Some("7"));
        assert!(result.tags.is_empty());
        assert_eq!(
            host.http_calls.borrow()[0],
            "https://cal.syoboi.jp/rss2.php?alt=json"
        );
    }

    #[test]
    fn graceful_fallback_when_offline_or_http_error() {
        let host = MockHost::new(1_775_831_500, Err("transport timeout".into()));
        let settings = Settings::default();
        let program = ProgramInfo {
            name: Some("[新]灯台守のマリン　第９話「霧の夜に」".into()),
            service: Some("TOKYO MX".into()),
            broadcast_time: Some("2026-04-10T23:30:00+09:00".into()),
        };

        let result = enrich_with_env(&host, &settings, &program);
        assert_eq!(result.work.as_deref(), Some("灯台守のマリン"));
        assert_eq!(result.episode.as_deref(), Some("9"));
        assert!(result.tags.is_empty());
    }

    #[test]
    fn graceful_fallback_when_no_entry_matches() {
        let host = MockHost::new(
            1_775_831_500,
            Ok((200, SAMPLE_PROGRAM_BY_DATE.as_bytes().to_vec())),
        );
        let settings = Settings::default();
        let program = ProgramInfo {
            name: Some("[字]ニュースウオッチ9".into()),
            service: Some("NHK総合1・東京".into()),
            broadcast_time: Some("2026-04-10T21:00:00+09:00".into()),
        };

        let result = enrich_with_env(&host, &settings, &program);
        assert_eq!(result.work.as_deref(), Some("ニュースウオッチ9"));
        assert_eq!(result.episode, None);
        assert!(result.tags.is_empty());
    }

    #[test]
    fn settings_parsing_falls_back_to_defaults() {
        let defaults = Settings::from_json("{}");
        assert_eq!(defaults.api_base, "https://cal.syoboi.jp");
        assert_eq!(defaults.cache_ttl_minutes, 60);
        assert!(defaults.enabled_tags);

        let custom = Settings::from_json(
            r#"{"api_base": "https://cal.syoboi.jp/", "cache_ttl_minutes": 30, "enabled_tags": false}"#,
        );
        assert_eq!(custom.api_base, "https://cal.syoboi.jp");
        assert_eq!(custom.cache_ttl_minutes, 30);
        assert!(!custom.enabled_tags);

        let invalid = Settings::from_json("not valid json");
        assert_eq!(invalid.api_base, "https://cal.syoboi.jp");
        assert_eq!(invalid.cache_ttl_minutes, 60);
        assert!(invalid.enabled_tags);
    }

    #[test]
    fn graceful_fallback_on_non_200_status() {
        let host = MockHost::new(
            1_775_831_500,
            Ok((503, b"Service Unavailable".to_vec())),
        );
        let settings = Settings::default();
        let program = ProgramInfo {
            name: Some("[字]灯台守のマリン #4「潮風」".into()),
            service: Some("TOKYO MX".into()),
            broadcast_time: Some("2026-04-10T23:30:00+09:00".into()),
        };

        let result = enrich_with_env(&host, &settings, &program);
        assert_eq!(result.work.as_deref(), Some("灯台守のマリン"));
        assert_eq!(result.episode.as_deref(), Some("4"));
        assert!(result.tags.is_empty());
    }

    #[test]
    fn cache_expires_after_ttl() {
        let mut host = MockHost::new(
            1_775_831_500,
            Ok((200, SAMPLE_PROGRAM_BY_DATE.as_bytes().to_vec())),
        );
        let settings = Settings::from_json(r#"{"cache_ttl_minutes": 10}"#);
        let program = ProgramInfo {
            name: Some("灯台守のマリン #1".into()),
            service: Some("TOKYO MX".into()),
            broadcast_time: Some("2026-04-10T23:30:00+09:00".into()),
        };

        let _ = enrich_with_env(&host, &settings, &program);
        assert_eq!(host.http_calls.borrow().len(), 1);

        // Advance clock by 11 minutes (> 10 min TTL) -> should re-fetch.
        host.now += 11 * 60;
        let _ = enrich_with_env(&host, &settings, &program);
        assert_eq!(host.http_calls.borrow().len(), 2);
    }

    #[test]
    fn disambiguates_same_series_by_time_and_channel() {
        let payload = r#"{
          "Programs": {
            "1": {
              "StTime": "1775831400",
              "EdTime": "1775833200",
              "Count": "3",
              "Title": "灯台守のマリン",
              "Cat": "1",
              "ChName": "TOKYO MX"
            },
            "2": {
              "StTime": "1775842200",
              "EdTime": "1775844000",
              "Count": "4",
              "Title": "灯台守のマリン",
              "Cat": "1",
              "ChName": "BS11"
            }
          }
        }"#;
        let host = MockHost::new(1_775_842_300, Ok((200, payload.as_bytes().to_vec())));
        let settings = Settings::default();
        // 1775842200 = 2026-04-11T02:30:00+09:00
        let program = ProgramInfo {
            name: Some("灯台守のマリン".into()),
            service: Some("BS11イレブン".into()),
            broadcast_time: Some("2026-04-11T02:35:00+09:00".into()),
        };

        let result = enrich_with_env(&host, &settings, &program);
        assert_eq!(result.work.as_deref(), Some("灯台守のマリン"));
        assert_eq!(result.episode.as_deref(), Some("4"));
        assert_eq!(result.tags, vec!["アニメ"]);
    }
}
