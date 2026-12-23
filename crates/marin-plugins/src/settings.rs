//! A plugin's settings: the schema its manifest declares, which the host renders as a form, and the
//! values the user saved, which the host keeps per plugin and hands to its engines.

use std::path::Path;

use nsh_core::JsonValue;
use serde::{Deserialize, Serialize};
use serde_json::Map;

/// One field of the settings form.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SettingField {
    /// The value's key: 1–64 of `a-z 0-9 _`.
    pub key: String,
    #[serde(rename = "type")]
    pub kind: SettingType,
    /// The form's label.
    pub label: String,
    /// Help shown under the field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// The value before the user sets one; without it, the type's empty value (`""`, `0`, `false`,
    /// the first option). A `folder`'s is `""` or under `${dataDir}`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<JsonValue>,
    /// `number` and `integer`: the smallest value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<f64>,
    /// `number` and `integer`: the largest value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<f64>,
    /// `string`: a text area instead of one line.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub multiline: bool,
    /// `select`: the choices.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<SelectOption>,
    /// `file`: the extensions the picker offers (`["lgd", "lgd2"]`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extensions: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SettingType {
    String,
    /// Masked text input (e.g. API tokens).
    Secret,
    Number,
    Integer,
    Boolean,
    Select,
    File,
    /// An absolute folder path the user picks; the plugin may read and write under it.
    Folder,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SelectOption {
    pub value: String,
    pub label: String,
}

impl SettingField {
    fn empty(&self) -> JsonValue {
        match self.kind {
            SettingType::String | SettingType::Secret | SettingType::File | SettingType::Folder => {
                JsonValue::String(String::new())
            }
            SettingType::Number | SettingType::Integer => JsonValue::from(self.min.unwrap_or(0.0).max(0.0)),
            SettingType::Boolean => JsonValue::Bool(false),
            SettingType::Select => JsonValue::String(self.options.first().map(|o| o.value.clone()).unwrap_or_default()),
        }
    }

    /// The field's value before the user sets one.
    pub fn default_value(&self) -> JsonValue {
        self.default.clone().unwrap_or_else(|| self.empty())
    }

    /// Why `value` does not fit the field, if it does not.
    pub fn check(&self, value: &JsonValue) -> Result<(), String> {
        let key = &self.key;
        match self.kind {
            SettingType::String | SettingType::Secret | SettingType::File => {
                value.as_str().map(|_| ()).ok_or_else(|| format!("{key}: not a string"))
            }
            SettingType::Folder => {
                let v = value.as_str().ok_or_else(|| format!("{key}: not a string"))?;
                if v.is_empty() || valid_folder(v) { Ok(()) } else { Err(format!("{key}: `{v}` is not an absolute folder path")) }
            }
            SettingType::Boolean => value.as_bool().map(|_| ()).ok_or_else(|| format!("{key}: not a boolean")),
            SettingType::Select => {
                let v = value.as_str().ok_or_else(|| format!("{key}: not a string"))?;
                if self.options.iter().any(|o| o.value == v) { Ok(()) } else { Err(format!("{key}: `{v}` is not an option")) }
            }
            SettingType::Number | SettingType::Integer => {
                let n = value.as_f64().ok_or_else(|| format!("{key}: not a number"))?;
                if self.kind == SettingType::Integer && n.fract() != 0.0 {
                    return Err(format!("{key}: {n} is not an integer"));
                }
                if self.min.is_some_and(|min| n < min) || self.max.is_some_and(|max| n > max) {
                    return Err(format!("{key}: {n} is out of range"));
                }
                Ok(())
            }
        }
    }
}

const DATA_DIR: &str = "${dataDir}";

/// An absolute path, or one under `${dataDir}`, that nsh takes as a filesystem root.
fn valid_folder(v: &str) -> bool {
    let (rooted, rest) = match v.strip_prefix(DATA_DIR) {
        Some(tail) => (tail.is_empty() || tail.starts_with('/'), tail),
        None => (Path::new(v).is_absolute(), v),
    };
    rooted
        && !rest.contains("${")
        && !rest.contains(['\0', '*'])
        && !Path::new(rest).components().any(|c| c == std::path::Component::ParentDir)
}

/// The folders the `folder` settings in `values` name: roots the plugin may read and write.
pub fn folder_roots(fields: &[SettingField], values: &Map<String, JsonValue>) -> Vec<String> {
    fields
        .iter()
        .filter(|f| f.kind == SettingType::Folder)
        .filter_map(|f| values.get(&f.key)?.as_str().filter(|v| !v.is_empty()).map(str::to_owned))
        .collect()
}

/// What a plugin may change through `Marin.setSettings`: `values` without the `folder` keys that
/// hold `current`'s value. A `folder` takes only `""` (back to its default) from a plugin; any
/// other value is an error.
pub fn from_plugin(fields: &[SettingField], current: &Map<String, JsonValue>, mut values: Map<String, JsonValue>) -> Result<Map<String, JsonValue>, String> {
    for field in fields.iter().filter(|f| f.kind == SettingType::Folder) {
        match values.get(&field.key) {
            None => {}
            Some(v) if v.as_str() == Some("") => {}
            Some(v) if current.get(&field.key) == Some(v) => {
                values.remove(&field.key);
            }
            Some(_) => return Err(format!("{}: only the user picks a folder", field.key)),
        }
    }
    Ok(values)
}

/// Every problem with a manifest's `settings`.
pub(crate) fn validate_schema(fields: &[SettingField]) -> Vec<String> {
    let mut errors = Vec::new();
    for (i, field) in fields.iter().enumerate() {
        let valid_key = (1..=64).contains(&field.key.len())
            && field.key.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
        if !valid_key {
            errors.push(format!("settings key `{}` is not 1-64 of a-z 0-9 _", field.key));
        }
        if fields[..i].iter().any(|f| f.key == field.key) {
            errors.push(format!("settings key `{}` is used twice", field.key));
        }
        if field.kind == SettingType::Select && field.options.is_empty() {
            errors.push(format!("settings `{}`: a select needs options", field.key));
        }
        if let Some(default) = &field.default
            && let Err(e) = field.check(default)
        {
            errors.push(format!("settings default {e}"));
        }
        if field.kind == SettingType::Folder
            && field.default.as_ref().and_then(JsonValue::as_str).is_some_and(|d| !d.is_empty() && !d.starts_with(DATA_DIR))
        {
            errors.push(format!("settings `{}`: a folder's default must be under {DATA_DIR}", field.key));
        }
    }
    errors
}

/// The values to hand the plugin: each saved value that still fits its field, else its default.
/// Saved values of fields the manifest no longer has are left out. A `folder` saved as `""` takes
/// its default, and one under `${dataDir}` becomes an absolute path under `storage_dir` (nsh's
/// storage directory), when there is one.
pub fn resolve(fields: &[SettingField], saved: &Map<String, JsonValue>, storage_dir: Option<&Path>) -> Map<String, JsonValue> {
    fields
        .iter()
        .map(|f| {
            let mut value = saved
                .get(&f.key)
                .filter(|v| f.check(v).is_ok() && !(f.kind == SettingType::Folder && v.as_str() == Some("")))
                .cloned()
                .unwrap_or_else(|| f.default_value());
            if f.kind == SettingType::Folder
                && let (Some(v), Some(dir)) = (value.as_str().filter(|v| v.starts_with(DATA_DIR)), storage_dir)
                && let Ok(path) = nsh_core::access::TrustedPaths::default().resolve_root(v, dir)
            {
                value = JsonValue::String(path.display().to_string());
            }
            (f.key.clone(), value)
        })
        .collect()
}

/// Checks values the user is saving: every key known, every value fitting its field. Keys left
/// out keep their defaults.
pub fn validate(fields: &[SettingField], values: &Map<String, JsonValue>) -> Result<(), Vec<String>> {
    let mut errors: Vec<String> = values
        .iter()
        .filter_map(|(key, value)| match fields.iter().find(|f| &f.key == key) {
            None => Some(format!("{key}: no such setting")),
            Some(field) => field.check(value).err(),
        })
        .collect();
    errors.sort();
    if errors.is_empty() { Ok(()) } else { Err(errors) }
}

pub const FILE: &str = "settings.json";

pub fn load(dir: &Path) -> Map<String, JsonValue> {
    std::fs::read(dir.join(FILE))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

pub fn save(dir: &Path, values: &Map<String, JsonValue>) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let tmp = dir.join(format!("{FILE}.tmp"));
    let text = serde_json::to_vec_pretty(values).map_err(|e| e.to_string())?;
    std::fs::write(&tmp, text).map_err(|e| format!("{}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, dir.join(FILE)).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn fields() -> Vec<SettingField> {
        serde_json::from_value(json!([
            { "key": "api_base", "type": "string", "label": "API", "default": "https://cal.syoboi.jp" },
            { "key": "ttl", "type": "integer", "label": "TTL", "min": 0, "max": 1440, "default": 60 },
            { "key": "tags", "type": "boolean", "label": "タグ" },
            { "key": "mode", "type": "select", "label": "モード", "options": [
                { "value": "fast", "label": "速い" }, { "value": "exact", "label": "正確" } ] },
            { "key": "token", "type": "secret", "label": "トークン" }
        ]))
        .unwrap()
    }

    #[test]
    fn resolve_fills_defaults_and_drops_values_that_no_longer_fit() {
        let saved = json!({ "ttl": 5000, "tags": true, "gone": 1, "mode": "exact" });
        let values = resolve(&fields(), saved.as_object().unwrap(), None);
        assert_eq!(
            JsonValue::Object(values),
            json!({ "api_base": "https://cal.syoboi.jp", "ttl": 60, "tags": true, "mode": "exact", "token": "" })
        );
    }

    #[test]
    fn validate_reports_unknown_keys_wrong_types_and_ranges() {
        let values = json!({ "ttl": 1.5, "tags": "yes", "mode": "slow", "nope": 1 });
        let errors = validate(&fields(), values.as_object().unwrap()).unwrap_err();
        assert_eq!(
            errors,
            vec!["mode: `slow` is not an option", "nope: no such setting", "tags: not a boolean", "ttl: 1.5 is not an integer"]
        );
    }

    #[test]
    fn a_schema_with_a_bad_default_or_an_empty_select_is_refused() {
        let bad: Vec<SettingField> = serde_json::from_value(json!([
            { "key": "n", "type": "integer", "label": "n", "max": 10, "default": 11 },
            { "key": "s", "type": "select", "label": "s" },
            { "key": "n", "type": "boolean", "label": "dup" }
        ]))
        .unwrap();
        assert_eq!(validate_schema(&bad).len(), 3);
    }

    #[test]
    fn a_folder_takes_absolute_paths_and_defaults_only_under_the_data_dir() {
        let fields: Vec<SettingField> = serde_json::from_value(json!([
            { "key": "logos", "type": "folder", "label": "ロゴ", "default": "${dataDir}/logos" }
        ]))
        .unwrap();
        assert!(validate_schema(&fields).is_empty());
        let absolute = if cfg!(windows) { "C:\\Users\\me\\logos" } else { "/Users/me/logos" };
        for ok in [absolute, "", "${dataDir}"] {
            assert!(fields[0].check(&json!(ok)).is_ok(), "{ok}");
        }
        for bad in [json!("logos"), json!("${homeDir}/logos"), json!("${dataDir}/../x"), json!(1)] {
            assert!(fields[0].check(&bad).is_err(), "{bad}");
        }

        let dir = std::env::temp_dir().join("marin-folder-resolve");
        let values = resolve(&fields, &Map::new(), Some(&dir));
        assert_eq!(values["logos"], json!(dir.join("logos").display().to_string()));
        let reset = json!({ "logos": "" });
        assert_eq!(resolve(&fields, reset.as_object().unwrap(), Some(&dir)), values);
        assert_eq!(folder_roots(&fields, &values), vec![dir.join("logos").display().to_string()]);

        let wide: Vec<SettingField> = serde_json::from_value(json!([
            { "key": "logos", "type": "folder", "label": "ロゴ", "default": absolute }
        ]))
        .unwrap();
        assert_eq!(validate_schema(&wide).len(), 1);
    }

    #[test]
    fn saved_values_round_trip_through_the_data_directory() {
        let dir = std::env::temp_dir().join(format!("marin-settings-{}", std::process::id()));
        let values = json!({ "ttl": 30 }).as_object().unwrap().clone();
        save(&dir, &values).unwrap();
        assert_eq!(load(&dir), values);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
