//! Parsed file-name templates for saved captures.
//!
//! A template is a relative path built from literal text, `/` folder separators, and `{...}`
//! variables. Every substituted value is sanitized so it cannot introduce path separators or
//! invalid file-name characters; an empty path component becomes `_`.

use std::fmt;
use std::path::PathBuf;

use jiff::Timestamp;
use jiff::tz::{Offset, TimeZone};
use marin_core::Pts90k;

use crate::save::{Format, Meta, sanitize};

/// Default template; matches marin's original `{title}/{title}_{time}_{pts_ms}` layout.
pub const DEFAULT_TEMPLATE: &str = "{title}/{title}_{time:%Y%m%d_%H%M%S}_{pts_ms}";
/// Default strftime format for `{time}` and `{captured}` when no `:FMT` is given.
pub const DEFAULT_TIME_FMT: &str = "%Y%m%d_%H%M%S";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TemplateError(String);

impl TemplateError {
    fn new(msg: impl Into<String>) -> Self {
        Self(msg.into())
    }
}

impl fmt::Display for TemplateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for TemplateError {}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Var {
    Title,
    Work,
    Episode,
    Program,
    Service,
    Time(String),
    Captured(String),
    PtsMs,
    Pts,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Token {
    Literal(String),
    Var(Var),
}

/// A validated capture file-name template, ready to render without failing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NameTemplate {
    segments: Vec<Vec<Token>>,
}

impl Default for NameTemplate {
    fn default() -> Self {
        Self::parse(DEFAULT_TEMPLATE).expect("default template is valid")
    }
}

impl NameTemplate {
    /// Parses `input` into folder segments and tokens. Returns an error with a user-facing
    /// message for unclosed braces, unknown variables, invalid time formats, or empty segments.
    pub fn parse(input: &str) -> Result<Self, TemplateError> {
        if input.trim().is_empty() {
            return Err(TemplateError::new("テンプレートが空です"));
        }

        let mut segments: Vec<Vec<Token>> = vec![Vec::new()];
        let mut lit = String::new();
        let mut chars = input.char_indices().peekable();

        while let Some((_, ch)) = chars.next() {
            match ch {
                '/' => {
                    if !lit.is_empty() {
                        segments.last_mut().unwrap().push(Token::Literal(std::mem::take(&mut lit)));
                    }
                    if segments.last().unwrap().is_empty() {
                        return Err(TemplateError::new("先頭の / や連続する // は使えません"));
                    }
                    segments.push(Vec::new());
                }
                '}' => {
                    return Err(TemplateError::new("対応する { がない } があります"));
                }
                '{' => {
                    if !lit.is_empty() {
                        segments.last_mut().unwrap().push(Token::Literal(std::mem::take(&mut lit)));
                    }
                    let mut expr = String::new();
                    let mut closed = false;
                    for (_, c) in chars.by_ref() {
                        if c == '}' {
                            closed = true;
                            break;
                        }
                        if c == '{' {
                            return Err(TemplateError::new("変数の中に { は入れられません"));
                        }
                        expr.push(c);
                    }
                    if !closed {
                        return Err(TemplateError::new("閉じられていない { があります"));
                    }
                    let var = parse_var(&expr)?;
                    segments.last_mut().unwrap().push(Token::Var(var));
                }
                other => lit.push(other),
            }
        }

        if !lit.is_empty() {
            segments.last_mut().unwrap().push(Token::Literal(lit));
        }
        if segments.last().unwrap().is_empty() {
            return Err(TemplateError::new("末尾の / の後にファイル名が必要です"));
        }

        Ok(Self { segments })
    }

    /// Renders the relative path (with extension) for one capture.
    pub fn render(&self, meta: &Meta, pts: Pts90k, captured: Timestamp, format: Format) -> PathBuf {
        let mut out = PathBuf::new();
        let last_idx = self.segments.len() - 1;
        for (i, seg) in self.segments.iter().enumerate() {
            let mut part = String::new();
            for token in seg {
                match token {
                    Token::Literal(s) => part.push_str(&sanitize_literal(s)),
                    Token::Var(var) => part.push_str(&render_var(var, meta, pts, captured)),
                }
            }
            let cleaned = clean_segment(&part);
            if i == last_idx {
                out.push(format!("{cleaned}.{}", format.extension()));
            } else {
                out.push(cleaned);
            }
        }
        out
    }
}

fn parse_var(expr: &str) -> Result<Var, TemplateError> {
    if expr.is_empty() {
        return Err(TemplateError::new("変数名が空です"));
    }
    if let Some((name, fmt)) = expr.split_once(':') {
        match name {
            "time" => {
                validate_time_fmt(fmt)?;
                Ok(Var::Time(fmt.to_owned()))
            }
            "captured" => {
                validate_time_fmt(fmt)?;
                Ok(Var::Captured(fmt.to_owned()))
            }
            _ => Err(TemplateError::new(format!("不明な変数 {{{expr}}} です"))),
        }
    } else {
        match expr {
            "title" => Ok(Var::Title),
            "work" => Ok(Var::Work),
            "episode" => Ok(Var::Episode),
            "program" => Ok(Var::Program),
            "service" => Ok(Var::Service),
            "time" => Ok(Var::Time(DEFAULT_TIME_FMT.to_owned())),
            "captured" => Ok(Var::Captured(DEFAULT_TIME_FMT.to_owned())),
            "pts_ms" => Ok(Var::PtsMs),
            "pts" => Ok(Var::Pts),
            _ => Err(TemplateError::new(format!("不明な変数 {{{expr}}} です"))),
        }
    }
}

fn validate_time_fmt(fmt: &str) -> Result<(), TemplateError> {
    if fmt.is_empty() {
        return Err(TemplateError::new("時刻書式が空です"));
    }
    let sample = Timestamp::UNIX_EPOCH.to_zoned_datetime(jst());
    jiff::fmt::strtime::format(fmt, &sample).map_err(|e| TemplateError::new(format!("時刻書式 `{fmt}` が不正です: {e}")))?;
    Ok(())
}

fn render_var(var: &Var, meta: &Meta, pts: Pts90k, captured: Timestamp) -> String {
    match var {
        Var::Title => meta.title(),
        Var::Work => meta.work.as_deref().map(sanitize).unwrap_or_default(),
        Var::Episode => meta.episode.as_deref().map(sanitize).unwrap_or_default(),
        Var::Program => meta.program.as_deref().map(sanitize).unwrap_or_default(),
        Var::Service => meta.service.as_deref().map(sanitize).unwrap_or_default(),
        Var::Time(fmt) => sanitize(&format_jst(meta.broadcast_time.unwrap_or(captured), fmt)),
        Var::Captured(fmt) => sanitize(&format_jst(captured, fmt)),
        Var::PtsMs => (pts.ticks() / (Pts90k::HZ / 1000)).to_string(),
        Var::Pts => pts.ticks().to_string(),
    }
}

fn jst() -> TimeZone {
    TimeZone::fixed(Offset::constant(9))
}

fn format_jst(ts: Timestamp, fmt: &str) -> String {
    let zdt = ts.to_zoned_datetime(jst());
    jiff::fmt::strtime::format(fmt, &zdt).unwrap_or_else(|_| zdt.strftime(DEFAULT_TIME_FMT).to_string())
}

fn sanitize_literal(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_control() || r#"\:*?"<>|"#.contains(c) { '_' } else { c })
        .collect()
}

fn clean_segment(raw: &str) -> String {
    let trimmed = raw.trim().trim_end_matches('.');
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        "_".to_owned()
    } else {
        trimmed.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_meta() -> Meta {
        Meta {
            work: Some("灯台守のマリン".into()),
            episode: Some("7".into()),
            program: Some("灯台守のマリン #7「霧の夜に」".into()),
            service: Some("マリンテレビ".into()),
            broadcast_time: Some("2026-12-05T12:00:01.5Z".parse().unwrap()),
            ..Meta::default()
        }
    }

    #[test]
    fn renders_every_variable() {
        let meta = sample_meta();
        let captured: Timestamp = "2026-12-05T13:30:45Z".parse().unwrap();
        let pts = Pts90k::new(900_090);

        let t = NameTemplate::parse("{service}/{work}/ep{episode}_{program}_{title}_{time:%Y-%m-%d}_{captured:%H%M}_{pts_ms}_{pts}").unwrap();
        let path = t.render(&meta, pts, captured, Format::Png);
        assert_eq!(
            path,
            PathBuf::from("マリンテレビ/灯台守のマリン/ep7_灯台守のマリン #7「霧の夜に」_灯台守のマリン_2026-12-05_2230_10001_900090.png")
        );
    }

    #[test]
    fn bare_time_and_captured_use_default_format() {
        let meta = sample_meta();
        let captured: Timestamp = "2026-12-05T00:00:00Z".parse().unwrap();
        let t = NameTemplate::parse("{time}_{captured}").unwrap();
        assert_eq!(
            t.render(&meta, Pts90k::new(0), captured, Format::Jpeg),
            PathBuf::from("20261205_210001_20261205_090000.jpg")
        );
    }

    #[test]
    fn slash_inside_value_does_not_create_folder() {
        let meta = Meta {
            program: Some("A/B:C".into()),
            service: Some("BS/CS".into()),
            ..Meta::default()
        };
        let t = NameTemplate::parse("{service}/{program}").unwrap();
        let path = t.render(&meta, Pts90k::new(0), Timestamp::UNIX_EPOCH, Format::Png);
        assert_eq!(path.components().count(), 2);
        assert_eq!(path, PathBuf::from("BS_CS/A_B_C.png"));
    }

    #[test]
    fn empty_and_dot_segments_become_underscore() {
        let meta = Meta::default();
        let t = NameTemplate::parse("{work}/{episode}").unwrap();
        assert_eq!(t.render(&meta, Pts90k::new(0), Timestamp::UNIX_EPOCH, Format::Png), PathBuf::from("_/_.png"));

        let dot = NameTemplate::parse("../{work}").unwrap();
        assert_eq!(dot.render(&meta, Pts90k::new(0), Timestamp::UNIX_EPOCH, Format::Png), PathBuf::from("_/_.png"));
    }

    #[test]
    fn rejects_invalid_templates() {
        assert!(NameTemplate::parse("").is_err());
        assert!(NameTemplate::parse("   ").is_err());
        assert!(NameTemplate::parse("/foo").is_err());
        assert!(NameTemplate::parse("foo/").is_err());
        assert!(NameTemplate::parse("foo//bar").is_err());
        assert!(NameTemplate::parse("{unclosed").is_err());
        assert!(NameTemplate::parse("stray}").is_err());
        assert!(NameTemplate::parse("{}").is_err());
        assert!(NameTemplate::parse("{unknown}").is_err());
        assert!(NameTemplate::parse("{title:%Y}").is_err());
        assert!(NameTemplate::parse("{time:}").is_err());
        assert!(NameTemplate::parse("{time:%!}").is_err());
        assert!(NameTemplate::parse("{captured:%}").is_err());
        assert!(NameTemplate::parse("{{title}}").is_err());
    }
}
