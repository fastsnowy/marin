//! Reads the work title and episode out of an EPG program name.
//! "[新]灯台守のマリン #1「旅立ち」" → work "灯台守のマリン", episode "1", tags ["新番組"].
//! "灯台守のマリン　第９話「霧の夜に」" → work "灯台守のマリン", episode "9".
//! A name without an episode number gets no opinion.

use std::sync::LazyLock;

use marin_plugin::enricher::{self, exports::marin::plugin::enricher as api};
use marin_plugin::types::{Enrichment, ProgramInfo};
use regex_lite::Regex;

/// EPG markers such as [新] or 【再】, at most three characters inside.
static MARKER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[\[【]([^\]】]{1,3})[\]】]").expect("valid regex"));
/// `#9`, `＃9.5`, `第9話`, `第9回`, after full-width digits are folded to ASCII.
static EPISODE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:[#＃]\s*([0-9]+(?:\.[0-9]+)?)|第\s*([0-9]+)\s*[話回])").expect("valid regex")
});

struct Episodes;

impl enricher::Guest for Episodes {
    fn configure(_settings: String) -> Result<(), String> {
        Ok(())
    }
}

impl api::Guest for Episodes {
    fn enrich(_id: String, program: ProgramInfo) -> Result<Enrichment, String> {
        Ok(program.name.as_deref().map(parse).unwrap_or(Enrichment {
            work: None,
            episode: None,
            tags: Vec::new(),
        }))
    }
}

fn parse(name: &str) -> Enrichment {
    let name: String = name
        .chars()
        .map(|c| match c {
            '０'..='９' => char::from_u32(c as u32 - '０' as u32 + '0' as u32).unwrap_or(c),
            _ => c,
        })
        .collect();
    let tags = MARKER
        .captures_iter(&name)
        .filter_map(|c| match &c[1] {
            "新" => Some("新番組"),
            "終" => Some("最終回"),
            "再" => Some("再放送"),
            _ => None,
        })
        .map(String::from)
        .collect();
    let clean = MARKER.replace_all(&name, "");
    let Some(m) = EPISODE.captures(&clean) else {
        return Enrichment {
            work: None,
            episode: None,
            tags,
        };
    };
    let episode = m.get(1).or(m.get(2)).map(|e| e.as_str().to_string());
    let start = m.get(0).expect("group 0 always matches").start();
    let work = clean[..start].trim_matches(|c: char| c.is_whitespace() || c == '　');
    Enrichment {
        work: (!work.is_empty()).then(|| work.to_string()),
        episode,
        tags,
    }
}

enricher::export_enricher!(Episodes);
