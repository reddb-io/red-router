//! Read-only discovery of the public protocol surface for the dashboard.
//! Source schemas are reduced offline. The daemon does no filesystem lookups,
//! network requests or credential forwarding to build or serve this catalog.
use super::{feature_flags::authorize, ProxyState};
use axum::{
    body::Bytes,
    extract::State,
    http::{header, HeaderMap},
    response::{IntoResponse, Response},
};
use serde_json::{json, Map, Value};
use std::{collections::BTreeSet, sync::LazyLock};

fn string_example(schema: &Value, field: &str) -> Value {
    if let Some(first) = schema["enum"].as_array().and_then(|values| values.first()) {
        return first.clone();
    }
    let field = field.to_ascii_lowercase();
    Value::from(match schema["format"].as_str() {
        Some("date-time") => "2024-01-01T00:00:00Z",
        Some("email") => "user@example.com",
        Some("uri") => "https://example.com",
        _ if field.contains("model") => "openai/gpt-4o",
        _ if field.contains("prompt") => "Write a function to sort an array",
        _ if field.contains("system") => "You are a concise, helpful assistant.",
        _ if field.contains("query") => "What is the capital of France?",
        _ if ["input", "text", "content"]
            .iter()
            .any(|key| field.contains(key)) =>
        {
            "Sample text"
        }
        _ if field.contains("provider") => "openai",
        _ if field.contains("url") => "https://example.com",
        _ => "string",
    })
}

/// Preserve the legacy property-order and depth rules, including cycles through
/// $ref. The source compiler keeps property order separately from the sorted map.
pub(crate) fn generate_example_from_schema(
    schema: &Value,
    components: &Value,
    depth: u8,
    field: &str,
) -> Value {
    if depth > 3 || !schema.is_object() {
        return Value::Null;
    }
    if let Some(value) = schema.get("example").or_else(|| schema.get("default")) {
        return value.clone();
    }
    let next = |item: &Value| generate_example_from_schema(item, components, depth + 1, field);
    for kind in ["oneOf", "anyOf"] {
        if let Some(first) = schema[kind].as_array().and_then(|v| v.first()) {
            return next(first);
        }
    }
    if let Some(parts) = schema["allOf"].as_array().filter(|v| !v.is_empty()) {
        let mut merged = Map::new();
        for part in parts {
            if let Value::Object(fields) = next(part) {
                merged.extend(fields);
            }
        }
        return Value::Object(merged);
    }
    if let Some(name) = schema["$ref"]
        .as_str()
        .and_then(|s| s.strip_prefix("#/components/schemas/"))
    {
        return next(&components[name]);
    }
    match schema["type"].as_str() {
        Some("string") => string_example(schema, field),
        Some("integer" | "number") => schema
            .get("minimum")
            .filter(|n| n.is_number())
            .cloned()
            .unwrap_or_else(|| json!(0)),
        Some("boolean") => Value::Bool(false),
        Some("array") => {
            let item = next(&schema["items"]);
            if item.is_null() || item == false || item.as_f64() == Some(0.0) || item == "" {
                json!([])
            } else {
                json!([item])
            }
        }
        Some("object") => {
            let mut example = Map::new();
            let properties = &schema["properties"];
            // Some legacy operations declare required names without defining
            // any properties. TypeScript returns an empty object for those.
            if !properties.is_object() {
                return Value::Object(example);
            }
            let required = schema["required"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or_default();
            let names: Vec<&str> = match schema["order"].as_array() {
                Some(order) => order.iter().filter_map(Value::as_str).collect(),
                None => properties
                    .as_object()
                    .into_iter()
                    .flat_map(|object| object.keys())
                    .map(String::as_str)
                    .collect(),
            };
            let optional = names
                .into_iter()
                .filter(|name| !required.iter().any(|value| value.as_str() == Some(*name)))
                .take(3);
            for name in required.iter().filter_map(Value::as_str).chain(optional) {
                example.insert(
                    name.to_owned(),
                    generate_example_from_schema(&properties[name], components, depth + 1, name),
                );
            }
            Value::Object(example)
        }
        _ => Value::Null,
    }
}

fn catalog() -> Value {
    let source: Value =
        serde_json::from_str(include_str!("api_catalog.json")).expect("bundled operation catalog");
    let components = &source["schemas"];
    let mut tags = BTreeSet::new();
    let mut endpoints = Vec::new();
    for operation in source["operations"].as_array().expect("catalog operations") {
        let mut row = operation.as_object().expect("catalog operation").clone();
        let example = row
            .remove("body")
            .map(|schema| generate_example_from_schema(&schema, components, 0, ""))
            .unwrap_or_default();
        // Preserve the original schema sample. Its depth cap leaves null
        // message fields, so supply usable starter bodies separately.
        if row["method"] == "POST" {
            let template = match row["path"].as_str().unwrap_or_default() {
                "/v1/chat/completions" | "/v1/providers/{provider}/chat/completions" => Some(
                    json!({"model":"<model-id>","messages":[{"role":"user","content":"Hello"}]}),
                ),
                "/v1/responses" => Some(json!({"model":"<model-id>","input":"Hello"})),
                "/v1/messages" => Some(
                    json!({"model":"<model-id>","max_tokens":128,"messages":[{"role":"user","content":"Hello"}]}),
                ),
                _ => None,
            };
            if let Some(template) = template {
                row.insert("requestTemplate".into(), template);
            }
        }
        row.insert("exampleBody".into(), example);
        row.insert("security".into(), Value::Bool(true));
        for tag in operation["tags"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            tags.insert(tag);
        }
        endpoints.push(row);
    }
    json!({
        "info":{"title":"RedRouter API","version":env!("CARGO_PKG_VERSION"),"description":"Client endpoints served by this RedRouter build."},
        "servers":[{"url":"/","description":"Current router"}],
        "tags":tags.into_iter().map(|name|json!({"name":name})).collect::<Vec<_>>(),
        "endpoints":endpoints,
        "schemas":components.as_object().expect("catalog schemas").keys().collect::<Vec<_>>(),
    })
}

static CATALOG: LazyLock<Bytes> = LazyLock::new(|| Bytes::from(catalog().to_string()));

pub(crate) async fn get(State(state): State<ProxyState>, headers: HeaderMap) -> Response {
    if let Err(error) = authorize(&state, &headers).await {
        return error;
    }
    (
        [
            (header::CONTENT_TYPE, "application/json"),
            (header::CACHE_CONTROL, "private, no-store"),
        ],
        Bytes::clone(&CATALOG),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn api_catalog_examples_follow_typescript() {
        let examples: Value =
            serde_json::from_str(include_str!("api_catalog_oracle.json")).unwrap();
        let data = catalog();
        assert!(data["info"].is_object() && data["schemas"].is_array());
        assert!(!examples.as_object().unwrap().is_empty());
        let mut seen = BTreeSet::new();
        for row in data["endpoints"].as_array().unwrap() {
            let path = row["path"].as_str().unwrap();
            assert!(path.starts_with("/v1/"));
            let id = format!("{} {path}", row["method"].as_str().unwrap());
            assert_eq!(row["exampleBody"], examples[&id], "{id}");
            assert!(seen.insert(id));
        }
        for id in examples.as_object().unwrap().keys() {
            assert!(seen.contains(id));
        }
        for path in [
            "POST /v1/chat/completions",
            "POST /v1/responses",
            "POST /v1/messages",
            "GET /v1/models",
            "GET /v1/files",
            "POST /v1/batches",
        ] {
            assert!(seen.contains(path));
        }
        assert!(!seen.contains("GET /v1/mcp"));
    }

    #[test]
    fn api_catalog_schema_precedence_and_shapes() {
        let example = |v: Value| generate_example_from_schema(&v, &Value::Null, 0, "");
        assert_eq!(example(json!({"example":"hi","default":1})), "hi");
        assert_eq!(example(json!({"default":7})), 7);
        assert_eq!(example(json!({"type":"string","enum":["a","b"]})), "a");
        assert_eq!(
            example(json!({"type":"string","format":"date-time"})),
            "2024-01-01T00:00:00Z"
        );
        assert_eq!(
            example(json!({"type":"string","format":"email"})),
            "user@example.com"
        );
        assert_eq!(example(json!({"type":"string"})), "string");
        for (name, text) in [
            ("model", "openai/gpt-4o"),
            ("prompt", "Write a function to sort an array"),
            ("system", "You are a concise, helpful assistant."),
            ("query", "What is the capital of France?"),
            ("provider", "openai"),
        ] {
            assert_eq!(
                generate_example_from_schema(&json!({"type":"string"}), &Value::Null, 0, name),
                text
            );
        }
        assert_eq!(example(json!({"type":"integer","minimum":3})), 3);
        assert_eq!(example(json!({"type":"number"})), 0);
        assert_eq!(example(json!({"type":"boolean"})), false);
        assert_eq!(
            example(json!({"type":"object","required":["input","model"]})),
            json!({})
        );
        assert_eq!(example(json!({"type":"boolean","default":true})), true);
        assert_eq!(
            example(json!({"type":"array","items":{"type":"string"}})),
            json!(["string"])
        );
        assert_eq!(
            example(json!({"type":"array","items":{"type":"boolean"}})),
            json!([])
        );
        for kind in ["oneOf", "anyOf"] {
            assert_eq!(example(json!({(kind):[{"example":1},{"example":2}]})), 1);
        }
        assert_eq!(
            example(json!({"oneOf":[{"type":"string"},{"type":"number"}]})),
            "string"
        );
        assert_eq!(
            example(json!({"anyOf":[{"type":"integer","minimum":5}]})),
            5
        );
        let properties = json!({"model":{"type":"string"},"a":{"type":"string"},"b":{"type":"string"},"c":{"type":"string"},"d":{"type":"string"}});
        assert_eq!(
            example(json!({"type":"object","required":["model"],"properties":properties})),
            json!({"model":"openai/gpt-4o","a":"string","b":"string","c":"string"})
        );
        let messages = json!({"Msg":{"type":"object","properties":{"role":{"type":"string"}}}});
        let reference = json!({"$ref":"#/components/schemas/Msg"});
        assert_eq!(
            generate_example_from_schema(&reference, &messages, 0, ""),
            json!({"role":"string"})
        );
        let composition =
            json!({"allOf":[{"type":"object","properties":{"x":{"type":"boolean"}}}, reference]});
        assert_eq!(
            generate_example_from_schema(&composition, &messages, 0, ""),
            json!({"x":false,"role":"string"})
        );
        let schemas = json!({"Node":{"$ref":"#/components/schemas/Node"},"Base":{"type":"object","required":["a"],"properties":{"a":{"default":true}}}});
        assert_eq!(
            generate_example_from_schema(&schemas["Node"], &schemas, 0, ""),
            Value::Null
        );
        let object = json!({"type":"object","required":["y"],"order":["b","z","a","x","y"],"properties":{"b":{"example":2},"a":{"example":1},"x":{"example":9},"y":{"example":4},"z":{"example":3}}});
        let merged = json!({"allOf":[{"$ref":"#/components/schemas/Base"},object]});
        assert_eq!(
            generate_example_from_schema(&merged, &schemas, 0, ""),
            json!({"a":1,"b":2,"y":4,"z":3})
        );
    }
}
