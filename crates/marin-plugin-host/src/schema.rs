//! Checks a settings object against the plugin's `settings_schema`, so bad settings are
//! refused when they are saved rather than when the plugin trips over them.
//!
//! Covers the JSON Schema subset settings forms use: `type` (a name or a list of names),
//! `enum`, `minimum`, `maximum`, `minLength`, `maxLength`, `items`, `properties`, `required`
//! and `additionalProperties: false`, applied recursively. Other keywords (`title`, `default`,
//! `format`, ...) are ignored. An optional property set to `null` counts as unset.

use serde_json::{Map, Value};

/// `Ok` when `settings` is a JSON object that satisfies `schema`, else one message per problem.
pub fn validate_settings(schema: &Value, settings: &Value) -> Result<(), Vec<String>> {
    let mut errors = Vec::new();
    if !settings.is_object() {
        errors.push("settings must be a JSON object".to_string());
    } else {
        check(schema, settings, "settings", &mut errors);
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

fn check(schema: &Value, value: &Value, path: &str, errors: &mut Vec<String>) {
    let Some(schema) = schema.as_object() else {
        return;
    };
    if let Some(ty) = schema.get("type") {
        let names: Vec<&str> = match ty {
            Value::String(s) => vec![s.as_str()],
            Value::Array(a) => a.iter().filter_map(Value::as_str).collect(),
            _ => Vec::new(),
        };
        if !names.is_empty() && !names.iter().any(|n| has_type(value, n)) {
            errors.push(format!(
                "{path} must be {}, got {}",
                names.join(" or "),
                type_name(value)
            ));
            return;
        }
    }
    if let Some(Value::Array(allowed)) = schema.get("enum")
        && !allowed.contains(value)
    {
        let shown: Vec<String> = allowed.iter().map(Value::to_string).collect();
        errors.push(format!("{path} must be one of {}", shown.join(", ")));
    }
    match value {
        Value::Number(n) => {
            let n = n.as_f64().unwrap_or(f64::NAN);
            if let Some(min) = schema.get("minimum").and_then(Value::as_f64)
                && n < min
            {
                errors.push(format!("{path} must be at least {min}"));
            }
            if let Some(max) = schema.get("maximum").and_then(Value::as_f64)
                && n > max
            {
                errors.push(format!("{path} must be at most {max}"));
            }
        }
        Value::String(s) => {
            let len = s.chars().count() as u64;
            if let Some(min) = schema.get("minLength").and_then(Value::as_u64)
                && len < min
            {
                errors.push(format!("{path} must be at least {min} characters"));
            }
            if let Some(max) = schema.get("maxLength").and_then(Value::as_u64)
                && len > max
            {
                errors.push(format!("{path} must be at most {max} characters"));
            }
        }
        Value::Array(items) => {
            if let Some(item_schema) = schema.get("items") {
                for (i, item) in items.iter().enumerate() {
                    check(item_schema, item, &format!("{path}[{i}]"), errors);
                }
            }
        }
        Value::Object(map) => check_object(schema, map, path, errors),
        Value::Null | Value::Bool(_) => {}
    }
}

fn check_object(
    schema: &Map<String, Value>,
    map: &Map<String, Value>,
    path: &str,
    errors: &mut Vec<String>,
) {
    let properties = schema.get("properties").and_then(Value::as_object);
    if let Some(Value::Array(required)) = schema.get("required") {
        for key in required.iter().filter_map(Value::as_str) {
            if map.get(key).is_none_or(Value::is_null) {
                errors.push(format!("{path}.{key} is required"));
            }
        }
    }
    let closed = schema.get("additionalProperties") == Some(&Value::Bool(false));
    for (key, value) in map {
        match properties.and_then(|p| p.get(key)) {
            Some(_) if value.is_null() => {}
            Some(prop) => check(prop, value, &format!("{path}.{key}"), errors),
            None if closed => errors.push(format!("{path}.{key} is not a known setting")),
            None => {}
        }
    }
}

fn has_type(value: &Value, name: &str) -> bool {
    match name {
        "string" => value.is_string(),
        "number" => value.is_number(),
        "integer" => match value {
            Value::Number(n) => {
                n.is_i64() || n.is_u64() || n.as_f64().is_some_and(|f| f.fract() == 0.0)
            }
            _ => false,
        },
        "boolean" => value.is_boolean(),
        "array" => value.is_array(),
        "object" => value.is_object(),
        "null" => value.is_null(),
        _ => true,
    }
}

fn type_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn schema() -> Value {
        json!({
            "type": "object",
            "additionalProperties": false,
            "required": ["url"],
            "properties": {
                "url": { "type": "string", "minLength": 1, "maxLength": 20 },
                "count": { "type": "integer", "minimum": 0, "maximum": 10 },
                "ratio": { "type": "number" },
                "on": { "type": "boolean" },
                "mode": { "type": "string", "enum": ["a", "b"] },
                "tags": { "type": "array", "items": { "type": "string" } },
                "nested": {
                    "type": "object",
                    "properties": { "x": { "type": "integer" } }
                }
            }
        })
    }

    #[test]
    fn good_settings_pass() {
        let ok = json!({
            "url": "http://x",
            "count": 3,
            "ratio": 0.5,
            "on": true,
            "mode": "b",
            "tags": ["a"],
            "nested": { "x": 2 },
            "token": null
        });
        // `token` is unknown, but null counts as unset only for known keys.
        assert!(validate_settings(&schema(), &ok).is_err());
        let ok = json!({ "url": "http://x", "count": 3.0, "mode": null, "tags": [] });
        assert_eq!(validate_settings(&schema(), &ok), Ok(()));
    }

    #[test]
    fn every_problem_is_reported() {
        let bad = json!({
            "count": 11,
            "ratio": "x",
            "on": 1,
            "mode": "c",
            "tags": ["a", 2],
            "nested": { "x": 1.5 },
            "extra": true
        });
        let errors = validate_settings(&schema(), &bad).unwrap_err();
        let all = errors.join("\n");
        for want in [
            "settings.url is required",
            "settings.count must be at most 10",
            "settings.ratio must be number",
            "settings.on must be boolean",
            "settings.mode must be one of",
            "settings.tags[1] must be string",
            "settings.nested.x must be integer",
            "settings.extra is not a known setting",
        ] {
            assert!(all.contains(want), "missing {want:?} in:\n{all}");
        }
        let short = validate_settings(&schema(), &json!({ "url": "" })).unwrap_err();
        assert!(short[0].contains("at least 1 characters"), "{short:?}");
    }

    #[test]
    fn settings_must_be_an_object() {
        assert!(validate_settings(&schema(), &json!([1])).is_err());
        assert_eq!(validate_settings(&json!({}), &json!({ "any": 1 })), Ok(()));
    }
}
