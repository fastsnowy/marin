//! Plugin settings schemas: parsing a manifest's JSON schema into form fields, the text each
//! field starts with, building the settings JSON back from what was typed, and plugin list labels.

use marin_plugin_host::install::{InstallSource, InstallSourceKind};

use crate::text::{escape_newlines, unescape_newlines};

#[derive(Clone, Debug, PartialEq)]
pub enum FieldType {
    String,
    /// `format: "password"`: masked until the user shows it.
    Password,
    /// `format: "textarea"`: multi-line text, edited with line breaks written as `\n`.
    Textarea,
    /// `type: "array"` of strings, edited as one comma- or line-separated list.
    StringArray,
    /// `enum` of strings; `labels` are what the choices read as, from `enumNames` or
    /// `x-enum-labels`, else [`friendly_enum_label`].
    Enum { values: Vec<String>, labels: Vec<String> },
    FileBase64,
    Integer,
    Number,
    Boolean,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SchemaField {
    pub key: String,
    pub title: String,
    pub kind: FieldType,
    pub default: Option<serde_json::Value>,
    /// Shown in small print under the title.
    pub description: Option<String>,
    /// Listed in the schema's `required`: marked with `*` and refused when empty.
    pub required: bool,
    pub minimum: Option<f64>,
    pub maximum: Option<f64>,
}

impl SchemaField {
    /// The title with `*` when the field is required.
    pub fn label(&self) -> String {
        if self.required { format!("{} *", self.title) } else { self.title.clone() }
    }

    /// `0〜100`, `0 以上`, `100 以下`, or nothing, for a number field's caption.
    pub fn range_hint(&self) -> Option<String> {
        let n = |v: f64| if v.fract() == 0.0 && v.abs() < 1e15 { format!("{}", v as i64) } else { v.to_string() };
        match (self.minimum, self.maximum) {
            (Some(lo), Some(hi)) => Some(format!("{}〜{}", n(lo), n(hi))),
            (Some(lo), None) => Some(format!("{} 以上", n(lo))),
            (None, Some(hi)) => Some(format!("{} 以下", n(hi))),
            (None, None) => None,
        }
    }

    /// The caption under the title: the description and the allowed range.
    pub fn caption(&self) -> Option<String> {
        let parts: Vec<String> = self.description.iter().filter(|d| !d.trim().is_empty()).cloned().chain(self.range_hint().map(|r| format!("範囲: {r}"))).collect();
        (!parts.is_empty()).then(|| parts.join("  "))
    }

    /// Why `n` is out of range, if it is.
    fn range_error(&self, n: f64) -> Option<String> {
        let below = self.minimum.is_some_and(|lo| n < lo);
        let above = self.maximum.is_some_and(|hi| n > hi);
        (below || above).then(|| format!("{} は {} で入力してください", self.title, self.range_hint().unwrap_or_default()))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum FieldInputValue {
    Text(String),
    Bool(bool),
}

/// Where a plugin was installed from, for its row: `GitHub: owner/repo`, or the link itself.
pub fn install_source_label(source: &InstallSource) -> String {
    match (source.kind, source.owner.as_deref(), source.repo.as_deref()) {
        (InstallSourceKind::Direct, _, _) | (_, None, _) | (_, _, None) => source.url.clone(),
        (_, Some(owner), Some(repo)) => format!("GitHub: {owner}/{repo}"),
    }
}

/// `v0.1.0 → v0.2.0`.
pub fn update_badge_label(installed: &str, latest: &str) -> String {
    let v = |s: &str| if s.starts_with('v') { s.to_owned() } else { format!("v{s}") };
    format!("{} → {}", v(installed), v(latest))
}

/// The banner text over the plugin list when updates are available.
pub fn updates_banner_label(count: usize) -> String {
    format!("{count}件のプラグインに更新があります")
}

pub fn friendly_enum_label(raw: &str) -> String {
    match raw {
        "top-left" => "左上".into(),
        "top-right" => "右上".into(),
        "bottom-left" => "左下".into(),
        "bottom-right" => "右下".into(),
        other => other.to_owned(),
    }
}

pub fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = chunk.get(1).copied().map(u32::from).unwrap_or(0);
        let b2 = chunk.get(2).copied().map(u32::from).unwrap_or(0);
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        out.push(if chunk.len() > 1 { TABLE[((n >> 6) & 0x3f) as usize] as char } else { '=' });
        out.push(if chunk.len() > 2 { TABLE[(n & 0x3f) as usize] as char } else { '=' });
    }
    out
}

pub fn base64_decoded_len(b64: &str) -> usize {
    let bytes = b64.trim().as_bytes();
    if bytes.is_empty() {
        return 0;
    }
    let padding = bytes.iter().rev().take(2).take_while(|&&b| b == b'=').count();
    (bytes.len() * 3 / 4).saturating_sub(padding)
}

pub fn format_byte_size(bytes: usize) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MiB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{:.1} KiB", bytes as f64 / 1024.0)
    } else {
        format!("{bytes} B")
    }
}

/// What each choice of an enum reads as: `enumNames` (a list), else `x-enum-labels` (a list, or
/// an object keyed by value), else [`friendly_enum_label`].
fn enum_labels(obj: &serde_json::Map<String, serde_json::Value>, values: &[String]) -> Vec<String> {
    let list = |v: &serde_json::Value| v.as_array().map(|a| a.iter().map(|l| l.as_str().map(str::to_owned)).collect::<Vec<_>>());
    let given: Vec<Option<String>> = obj
        .get("enumNames")
        .and_then(list)
        .or_else(|| obj.get("x-enum-labels").and_then(list))
        .or_else(|| obj.get("x-enum-labels").and_then(|v| v.as_object()).map(|m| values.iter().map(|v| m.get(v).and_then(|l| l.as_str()).map(str::to_owned)).collect()))
        .unwrap_or_default();
    values.iter().enumerate().map(|(i, v)| given.get(i).cloned().flatten().filter(|l| !l.is_empty()).unwrap_or_else(|| friendly_enum_label(v))).collect()
}

pub fn parse_schema_fields(schema: &serde_json::Value) -> Vec<SchemaField> {
    let Some(props) = schema.get("properties").and_then(|v| v.as_object()) else {
        return Vec::new();
    };
    let required: Vec<&str> = schema.get("required").and_then(|v| v.as_array()).map(|a| a.iter().filter_map(|v| v.as_str()).collect()).unwrap_or_default();
    let mut out = Vec::new();
    for (key, prop) in props {
        let Some(obj) = prop.as_object() else { continue };
        let format = obj.get("format").and_then(|v| v.as_str());
        let kind = match obj.get("type").and_then(|v| v.as_str()) {
            Some("string") => {
                let values: Vec<String> = obj.get("enum").and_then(|v| v.as_array()).map(|opts| opts.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect()).unwrap_or_default();
                match format {
                    Some("file-base64") => FieldType::FileBase64,
                    _ if !values.is_empty() => FieldType::Enum { labels: enum_labels(obj, &values), values },
                    Some("password") => FieldType::Password,
                    Some("textarea") => FieldType::Textarea,
                    _ => FieldType::String,
                }
            }
            Some("array") if obj.get("items").and_then(|i| i.get("type")).and_then(|t| t.as_str()) == Some("string") => FieldType::StringArray,
            Some("integer") => FieldType::Integer,
            Some("number") => FieldType::Number,
            Some("boolean") => FieldType::Boolean,
            _ => continue,
        };
        let title = obj
            .get("title")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(key)
            .to_owned();
        let default = obj.get("default").cloned();
        let description = obj.get("description").and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
        let number = |k: &str| obj.get(k).and_then(|v| v.as_f64());
        out.push(SchemaField {
            key: key.clone(),
            title,
            kind,
            default,
            description,
            required: required.contains(&key.as_str()),
            minimum: number("minimum"),
            maximum: number("maximum"),
        });
    }
    out
}

/// A string list as one line: `a, b, c`.
pub fn join_string_array(items: &[String]) -> String {
    items.join(", ")
}

/// The items of a comma- or line-separated list, trimmed, empty ones dropped.
pub fn split_string_array(text: &str) -> Vec<String> {
    text.split([',', '\n', '、']).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned).collect()
}

fn value_to_text(kind: &FieldType, value: &serde_json::Value) -> Option<String> {
    match kind {
        FieldType::String | FieldType::Password | FieldType::Enum { .. } | FieldType::FileBase64 => value.as_str().map(str::to_owned),
        FieldType::Textarea => value.as_str().map(escape_newlines),
        FieldType::StringArray => value.as_array().map(|a| join_string_array(&a.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect::<Vec<_>>())),
        FieldType::Integer => value
            .as_i64()
            .map(|n| n.to_string())
            .or_else(|| value.as_u64().map(|n| n.to_string())),
        FieldType::Number => value.as_f64().map(|n| n.to_string()),
        FieldType::Boolean => None,
    }
}

pub fn initial_text_value(field: &SchemaField, current: Option<&serde_json::Map<String, serde_json::Value>>) -> String {
    current
        .and_then(|m| m.get(&field.key))
        .and_then(|v| value_to_text(&field.kind, v))
        .or_else(|| field.default.as_ref().and_then(|v| value_to_text(&field.kind, v)))
        .unwrap_or_default()
}

pub fn default_placeholder(field: &SchemaField) -> String {
    field
        .default
        .as_ref()
        .and_then(|v| value_to_text(&field.kind, v))
        .unwrap_or_default()
}

pub fn initial_bool_value(field: &SchemaField, current: Option<&serde_json::Map<String, serde_json::Value>>) -> bool {
    current
        .and_then(|m| m.get(&field.key))
        .and_then(|v| v.as_bool())
        .or_else(|| field.default.as_ref().and_then(|v| v.as_bool()))
        .unwrap_or(false)
}

pub fn build_settings_json(
    fields: &[SchemaField],
    values: &[FieldInputValue],
    existing: Option<&serde_json::Map<String, serde_json::Value>>,
) -> Result<serde_json::Value, String> {
    let mut map = existing.cloned().unwrap_or_default();
    let put = |map: &mut serde_json::Map<String, serde_json::Value>, field: &SchemaField, value: Option<serde_json::Value>| match value {
        Some(v) => {
            map.insert(field.key.clone(), v);
            Ok(())
        }
        None if field.required => Err(format!("{} は必須です", field.title)),
        None => {
            map.remove(&field.key);
            Ok(())
        }
    };
    for (field, val) in fields.iter().zip(values.iter()) {
        match (&field.kind, val) {
            (FieldType::String | FieldType::Password | FieldType::Enum { .. } | FieldType::FileBase64, FieldInputValue::Text(s)) => {
                put(&mut map, field, (!s.is_empty()).then(|| serde_json::Value::String(s.clone())))?;
            }
            (FieldType::Textarea, FieldInputValue::Text(s)) => {
                let text = unescape_newlines(s);
                put(&mut map, field, (!text.is_empty()).then_some(serde_json::Value::String(text)))?;
            }
            (FieldType::StringArray, FieldInputValue::Text(s)) => {
                let items = split_string_array(s);
                put(&mut map, field, (!items.is_empty()).then(|| serde_json::Value::from(items)))?;
            }
            (FieldType::Integer, FieldInputValue::Text(s)) => {
                let t = s.trim();
                let value = if t.is_empty() {
                    None
                } else {
                    let n = t.parse::<i64>().map_err(|_| format!("{} は整数で入力してください", field.title))?;
                    if let Some(e) = field.range_error(n as f64) {
                        return Err(e);
                    }
                    Some(serde_json::Value::from(n))
                };
                put(&mut map, field, value)?;
            }
            (FieldType::Number, FieldInputValue::Text(s)) => {
                let t = s.trim();
                let value = if t.is_empty() {
                    None
                } else {
                    let n = t.parse::<f64>().ok().filter(|n| n.is_finite()).ok_or_else(|| format!("{} は数値で入力してください", field.title))?;
                    if let Some(e) = field.range_error(n) {
                        return Err(e);
                    }
                    Some(serde_json::Value::Number(serde_json::Number::from_f64(n).ok_or_else(|| format!("{} は数値で入力してください", field.title))?))
                };
                put(&mut map, field, value)?;
            }
            (FieldType::Boolean, FieldInputValue::Bool(b)) => {
                map.insert(field.key.clone(), serde_json::Value::Bool(*b));
            }
            _ => {}
        }
    }
    Ok(serde_json::Value::Object(map))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parse_schema_fields_handles_supported_types_enums_and_fallbacks() {
        let schema = json!({
            "type": "object",
            "properties": {
                "url": { "type": "string", "title": "API URL", "default": "http://localhost:41595" },
                "corner": { "type": "string", "title": "位置", "enum": ["top-left", "top-right"], "default": "top-right" },
                "retries": { "type": "integer", "default": 3 },
                "opacity": { "type": "number", "title": "", "default": 0.75 },
                "enabled": { "type": "boolean", "title": "有効", "default": true },
                "file": { "type": "string", "format": "file-base64", "title": "ファイル" },
                "tags": { "type": "array" },
                "nested": { "type": "object" }
            }
        });
        let fields = parse_schema_fields(&schema);
        assert_eq!(fields.len(), 6);
        assert_eq!(
            fields.iter().find(|f| f.key == "corner").unwrap().kind,
            FieldType::Enum { values: vec!["top-left".into(), "top-right".into()], labels: vec!["左上".into(), "右上".into()] }
        );
        assert_eq!(
            fields.iter().find(|f| f.key == "file").unwrap().kind,
            FieldType::FileBase64
        );
        assert!(parse_schema_fields(&json!({ "type": "object" })).is_empty());
    }

    #[test]
    fn initial_values_prefer_saved_settings_over_defaults() {
        let schema = json!({
            "properties": {
                "url": { "type": "string", "default": "http://default" },
                "count": { "type": "integer", "default": 5 },
                "flag": { "type": "boolean", "default": true }
            }
        });
        let fields = parse_schema_fields(&schema);
        let field = |k: &str| fields.iter().find(|f| f.key == k).unwrap();
        let saved = json!({ "url": "http://saved", "flag": false });
        let saved_obj = saved.as_object();

        assert_eq!(initial_text_value(field("url"), saved_obj), "http://saved");
        assert_eq!(initial_text_value(field("count"), saved_obj), "5");
        assert!(!initial_bool_value(field("flag"), saved_obj));
        assert_eq!(initial_text_value(field("url"), None), "http://default");
        assert_eq!(initial_text_value(field("count"), None), "5");
        assert!(initial_bool_value(field("flag"), None));
    }

    #[test]
    fn build_settings_json_validates_numbers_and_preserves_unknown_keys() {
        let schema = json!({
            "properties": {
                "url": { "type": "string", "title": "URL" },
                "count": { "type": "integer", "title": "回数" },
                "ratio": { "type": "number", "title": "倍率" },
                "flag": { "type": "boolean", "title": "有効" }
            }
        });
        let fields = parse_schema_fields(&schema);
        let existing = json!({ "extra": "keep" });
        let values = [
            FieldInputValue::Text("http://a".into()),
            FieldInputValue::Text("10".into()),
            FieldInputValue::Text("0.5".into()),
            FieldInputValue::Bool(true),
        ];
        // Note: JSON object property order is alphabetical in serde_json::Map (BTreeMap).
        let by_key: Vec<FieldInputValue> = fields
            .iter()
            .map(|f| match f.key.as_str() {
                "url" => values[0].clone(),
                "count" => values[1].clone(),
                "ratio" => values[2].clone(),
                "flag" => values[3].clone(),
                _ => unreachable!(),
            })
            .collect();
        let out = build_settings_json(&fields, &by_key, existing.as_object()).unwrap();
        assert_eq!(out["extra"], "keep");
        assert_eq!(out["url"], "http://a");
        assert_eq!(out["count"], 10);
        assert_eq!(out["ratio"], 0.5);
        assert_eq!(out["flag"], true);
    }

    #[test]
    fn parse_schema_fields_reads_new_kinds_descriptions_ranges_and_required() {
        let schema = json!({
            "type": "object",
            "required": ["token", "count"],
            "properties": {
                "token": { "type": "string", "format": "password", "title": "トークン", "description": "API トークン" },
                "template": { "type": "string", "format": "textarea" },
                "tags": { "type": "array", "items": { "type": "string" }, "default": ["a"] },
                "numbers": { "type": "array", "items": { "type": "integer" } },
                "mode": { "type": "string", "enum": ["a", "b", "top-left"], "enumNames": ["エー", "", null] },
                "level": { "type": "string", "enum": ["lo", "hi"], "x-enum-labels": { "hi": "高" } },
                "side": { "type": "string", "enum": ["l", "r"], "x-enum-labels": ["左", "右"] },
                "count": { "type": "integer", "minimum": 1, "maximum": 10 },
                "ratio": { "type": "number", "minimum": 0.5 }
            }
        });
        let fields = parse_schema_fields(&schema);
        let field = |k: &str| fields.iter().find(|f| f.key == k).unwrap();
        assert_eq!(fields.len(), 8, "an array of integers has no editor");
        assert_eq!(field("token").kind, FieldType::Password);
        assert!(field("token").required);
        assert_eq!(field("token").label(), "トークン *");
        assert_eq!(field("token").caption().as_deref(), Some("API トークン"));
        assert_eq!(field("template").kind, FieldType::Textarea);
        assert!(!field("template").required);
        assert_eq!(field("tags").kind, FieldType::StringArray);
        assert_eq!(field("mode").kind, FieldType::Enum { values: vec!["a".into(), "b".into(), "top-left".into()], labels: vec!["エー".into(), "b".into(), "左上".into()] });
        assert_eq!(field("level").kind, FieldType::Enum { values: vec!["lo".into(), "hi".into()], labels: vec!["lo".into(), "高".into()] });
        assert_eq!(field("side").kind, FieldType::Enum { values: vec!["l".into(), "r".into()], labels: vec!["左".into(), "右".into()] });
        assert_eq!((field("count").minimum, field("count").maximum), (Some(1.0), Some(10.0)));
        assert_eq!(field("count").caption().as_deref(), Some("範囲: 1〜10"));
        assert_eq!(field("ratio").range_hint().as_deref(), Some("0.5 以上"));
    }

    #[test]
    fn new_kinds_round_trip_through_text_and_json() {
        let schema = json!({
            "required": ["token"],
            "properties": {
                "token": { "type": "string", "format": "password", "title": "トークン" },
                "template": { "type": "string", "format": "textarea" },
                "tags": { "type": "array", "items": { "type": "string" } },
                "count": { "type": "integer", "title": "回数", "minimum": 1, "maximum": 10 },
                "ratio": { "type": "number", "title": "倍率", "maximum": 2 }
            }
        });
        let fields = parse_schema_fields(&schema);
        let saved = json!({ "template": "line1\nline2", "tags": ["x", "y"] });
        let text = |k: &str| initial_text_value(fields.iter().find(|f| f.key == k).unwrap(), saved.as_object());
        assert_eq!(text("template"), "line1\\nline2");
        assert_eq!(text("tags"), "x, y");

        let values = |pairs: &[(&str, &str)]| -> Vec<FieldInputValue> {
            fields.iter().map(|f| FieldInputValue::Text(pairs.iter().find(|(k, _)| *k == f.key).map_or("", |(_, v)| v).to_owned())).collect()
        };
        let out = build_settings_json(&fields, &values(&[("token", "s3cret"), ("template", "a\\nb"), ("tags", "one, two\nthree,, "), ("count", "3"), ("ratio", "1.5")]), None).unwrap();
        assert_eq!(out, json!({ "token": "s3cret", "template": "a\nb", "tags": ["one", "two", "three"], "count": 3, "ratio": 1.5 }));

        let err = |pairs: &[(&str, &str)]| build_settings_json(&fields, &values(pairs), None).unwrap_err();
        assert_eq!(err(&[("count", "3")]), "トークン は必須です");
        assert_eq!(err(&[("token", "t"), ("count", "0")]), "回数 は 1〜10 で入力してください");
        assert_eq!(err(&[("token", "t"), ("count", "11")]), "回数 は 1〜10 で入力してください");
        assert_eq!(err(&[("token", "t"), ("ratio", "2.5")]), "倍率 は 2 以下 で入力してください");

        let cleared = build_settings_json(&fields, &values(&[("token", "t")]), saved.as_object()).unwrap();
        assert!(cleared.get("tags").is_none() && cleared.get("template").is_none(), "emptied fields fall back to the plugin's defaults");
    }

    #[test]
    fn string_arrays_split_on_commas_and_lines() {
        assert_eq!(split_string_array(" a ,b\nc、d,,"), ["a", "b", "c", "d"]);
        assert!(split_string_array("  ").is_empty());
        assert_eq!(join_string_array(&["a".into(), "b".into()]), "a, b");
    }

    #[test]
    fn install_source_label_names_the_repo_or_falls_back_to_the_link() {
        let mut source = InstallSource {
            url: "https://github.com/acme/marin-tools/releases".into(),
            kind: InstallSourceKind::GithubRelease,
            owner: Some("acme".into()),
            repo: Some("marin-tools".into()),
            git_ref: None,
            subpath: None,
            release_tag: Some("v1.0.0".into()),
            installed_version: "1.0.0".into(),
        };
        assert_eq!(install_source_label(&source), "GitHub: acme/marin-tools");
        source.kind = InstallSourceKind::Direct;
        assert_eq!(install_source_label(&source), "https://github.com/acme/marin-tools/releases");
        source.kind = InstallSourceKind::GithubRepo;
        source.owner = None;
        assert_eq!(install_source_label(&source), "https://github.com/acme/marin-tools/releases");
    }

    #[test]
    fn update_labels_are_short_and_versioned() {
        assert_eq!(update_badge_label("0.1.0", "0.2.0"), "v0.1.0 → v0.2.0");
        assert_eq!(update_badge_label("v1.0.0", "1.1.0"), "v1.0.0 → v1.1.0");
        assert_eq!(updates_banner_label(2), "2件のプラグインに更新があります");
    }

    #[test]
    fn base64_encode_matches_rfc4648_vectors() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"foob"), "Zm9vYg==");
        assert_eq!(base64_encode(b"fooba"), "Zm9vYmE=");
        assert_eq!(base64_encode(b"foobar"), "Zm9vYmFy");
        assert_eq!(base64_encode(&[0x00, 0xFF, 0x80, 0x7F]), "AP+Afw==");

        assert_eq!(base64_decoded_len(""), 0);
        assert_eq!(base64_decoded_len("Zg=="), 1);
        assert_eq!(base64_decoded_len("Zm8="), 2);
        assert_eq!(base64_decoded_len("Zm9v"), 3);
        assert_eq!(format_byte_size(512), "512 B");
        assert_eq!(format_byte_size(12_698), "12.4 KiB");
    }
}
