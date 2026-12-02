//! The legacy OpenAI Completions API (`/v1/completions`, route and
//! `textCompletionTransform.ts`): a text-completion body (`prompt`) becomes a
//! chat body served by the chat path, and a successful chat answer, JSON or
//! SSE, is written back in the text-completion shape.
use axum::{
    body::{to_bytes, Body, Bytes},
    http::header,
    response::Response,
};
use futures_util::StreamExt;
use serde_json::{json, Map, Value};

/// The most of a JSON answer read for the projection.
const MAX_ANSWER_BYTES: usize = 64 * 1024 * 1024;

/// JavaScript `String(value)` for a prompt.
fn js_string(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => "null".to_owned(),
        Value::Bool(value) => value.to_string(),
        Value::Number(number) => number.to_string(),
        Value::Array(items) => items.iter().map(join_item).collect::<Vec<_>>().join(","),
        Value::Object(_) => "[object Object]".to_owned(),
    }
}

/// `Array.prototype.join` of one element: `null` is empty.
fn join_item(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        value => js_string(value),
    }
}

/// JavaScript truthiness.
fn truthy(value: &Value) -> bool {
    crate::audio_speech::truthy(value)
}

/// The legacy route's normalization: a body with `prompt` and no truthy
/// `messages` becomes `{...body, messages: [{role: "user", content}]}`
/// without `prompt` (an array prompt joined with new lines).
pub(crate) fn chat_body(body: &Value) -> Option<Value> {
    let object = body.as_object()?;
    let prompt = object.get("prompt")?;
    if object.get("messages").is_some_and(truthy) {
        return None;
    }
    let content = match prompt {
        Value::Array(items) => items.iter().map(join_item).collect::<Vec<_>>().join("\n"),
        prompt => js_string(prompt),
    };
    let mut normalized = object.clone();
    normalized.remove("prompt");
    normalized.insert(
        "messages".to_owned(),
        json!([{ "role": "user", "content": content }]),
    );
    Some(Value::Object(normalized))
}

/// `value ?? next`: present and not `null`.
fn present(value: Option<&Value>) -> Option<&Value> {
    value.filter(|value| !value.is_null())
}

/// Legacy `choiceText`.
fn choice_text(choice: &Value) -> String {
    let text = present(
        choice
            .get("message")
            .and_then(|message| message.get("content")),
    )
    .or_else(|| present(choice.get("delta").and_then(|delta| delta.get("content"))))
    .or_else(|| present(choice.get("text")));
    text.and_then(Value::as_str).unwrap_or_default().to_owned()
}

/// Legacy `toTextCompletionObject`: anything but an object with a `choices`
/// array is returned unchanged.
pub(crate) fn text_object(value: &Value, requested_model: Option<&str>) -> Value {
    let Some(object) = value.as_object() else {
        return value.clone();
    };
    let Some(choices) = object.get("choices").and_then(Value::as_array) else {
        return value.clone();
    };
    let choices: Vec<Value> = choices
        .iter()
        .enumerate()
        .map(|(position, choice)| {
            json!({
                "text": choice_text(choice),
                "index": choice
                    .get("index")
                    .filter(|index| index.is_number())
                    .cloned()
                    .unwrap_or_else(|| json!(position)),
                "logprobs": present(choice.get("logprobs")).cloned().unwrap_or(Value::Null),
                "finish_reason": present(choice.get("finish_reason"))
                    .cloned()
                    .unwrap_or(Value::Null),
            })
        })
        .collect();
    let mut out = Map::new();
    if let Some(id) = object.get("id") {
        out.insert("id".to_owned(), id.clone());
    }
    out.insert("object".to_owned(), json!("text_completion"));
    if let Some(created) = object.get("created") {
        out.insert("created".to_owned(), created.clone());
    }
    match requested_model {
        Some(model) => {
            out.insert("model".to_owned(), json!(model));
        }
        None => {
            if let Some(model) = object.get("model") {
                out.insert("model".to_owned(), model.clone());
            }
        }
    }
    out.insert("choices".to_owned(), Value::Array(choices));
    if let Some(usage) = object.get("usage").filter(|usage| truthy(usage)) {
        out.insert("usage".to_owned(), usage.clone());
    }
    if let Some(fingerprint) = object.get("system_fingerprint") {
        out.insert("system_fingerprint".to_owned(), fingerprint.clone());
    }
    Value::Object(out)
}

/// Legacy `transformSseData`.
pub(crate) fn sse_data(payload: &str, requested_model: Option<&str>) -> String {
    let trimmed = payload.trim();
    if trimmed.is_empty() || trimmed == "[DONE]" {
        return trimmed.to_owned();
    }
    match serde_json::from_str::<Value>(trimmed) {
        Ok(value) => text_object(&value, requested_model).to_string(),
        Err(_) => trimmed.to_owned(),
    }
}

/// Legacy `transformLine`.
fn sse_line(line: &str, requested_model: Option<&str>) -> String {
    match line.strip_prefix("data:") {
        Some(payload) => format!(
            "data: {}",
            sse_data(
                payload.strip_prefix(' ').unwrap_or(payload),
                requested_model
            )
        ),
        None => line.to_owned(),
    }
}

/// The line-oriented SSE rewrite (`createTextCompletionStreamTransformer`).
fn sse_stream(body: Body, requested_model: Option<String>) -> Body {
    struct Lines {
        stream: axum::body::BodyDataStream,
        buffer: Vec<u8>,
        done: bool,
        requested_model: Option<String>,
    }
    let lines = Lines {
        stream: body.into_data_stream(),
        buffer: Vec::new(),
        done: false,
        requested_model,
    };
    Body::from_stream(futures_util::stream::unfold(
        lines,
        |mut lines| async move {
            if lines.done {
                return None;
            }
            loop {
                match lines.stream.next().await {
                    Some(Ok(chunk)) => {
                        lines.buffer.extend_from_slice(&chunk);
                        let mut out = String::new();
                        while let Some(end) = lines.buffer.iter().position(|byte| *byte == b'\n') {
                            let line: Vec<u8> = lines.buffer.drain(..=end).collect();
                            out.push_str(&sse_line(
                                &String::from_utf8_lossy(&line[..end]),
                                lines.requested_model.as_deref(),
                            ));
                            out.push('\n');
                        }
                        if !out.is_empty() {
                            return Some((Ok::<Bytes, axum::Error>(Bytes::from(out)), lines));
                        }
                    }
                    Some(Err(error)) => {
                        lines.done = true;
                        return Some((Err(error), lines));
                    }
                    None => {
                        lines.done = true;
                        if lines.buffer.is_empty() {
                            return None;
                        }
                        let rest = std::mem::take(&mut lines.buffer);
                        let out = sse_line(
                            &String::from_utf8_lossy(&rest),
                            lines.requested_model.as_deref(),
                        );
                        return Some((Ok(Bytes::from(out)), lines));
                    }
                }
            }
        },
    ))
}

/// Legacy `asTextCompletionResponse`: a failed answer and any body that is
/// neither SSE nor JSON pass through.
pub(crate) async fn response(response: Response, requested_model: Option<String>) -> Response {
    if !response.status().is_success() {
        return response;
    }
    let content_type = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    if content_type.contains("text/event-stream") {
        let (mut parts, body) = response.into_parts();
        parts.headers.remove(header::CONTENT_LENGTH);
        return Response::from_parts(parts, sse_stream(body, requested_model));
    }
    if !content_type.contains("application/json") {
        return response;
    }
    let (mut parts, body) = response.into_parts();
    let Ok(bytes) = to_bytes(body, MAX_ANSWER_BYTES).await else {
        return crate::error(
            axum::http::StatusCode::BAD_GATEWAY,
            "Invalid provider response",
        );
    };
    let value = match serde_json::from_slice::<Value>(&bytes) {
        Ok(value) if !value.is_null() => value,
        _ => return Response::from_parts(parts, Body::from(bytes)),
    };
    parts.headers.remove(header::CONTENT_LENGTH);
    Response::from_parts(
        parts,
        Body::from(text_object(&value, requested_model.as_deref()).to_string()),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn oracle() -> Value {
        serde_json::from_str(include_str!("text_completion_oracle.json")).unwrap()
    }

    #[test]
    fn prompts_become_chat_bodies_like_the_legacy_route() {
        for case in oracle()["normalized"].as_array().unwrap() {
            assert_eq!(
                chat_body(&case["body"]).unwrap_or(Value::Null),
                case["normalized"],
                "{}",
                case["body"]
            );
        }
    }

    #[test]
    fn chat_answers_become_text_completions_like_the_legacy_transform() {
        for case in oracle()["projected"].as_array().unwrap() {
            assert_eq!(
                text_object(&case["value"], case["requested"].as_str()),
                case["out"],
                "{case}"
            );
        }
        for case in oracle()["sse"].as_array().unwrap() {
            let out = sse_data(case["payload"].as_str().unwrap(), Some("asked/model"));
            let expected = case["out"].as_str().unwrap();
            match (
                serde_json::from_str::<Value>(&out),
                serde_json::from_str::<Value>(expected),
            ) {
                (Ok(out), Ok(expected)) => assert_eq!(out, expected, "{case}"),
                _ => assert_eq!(out, expected, "{case}"),
            }
        }
        assert_eq!(sse_line("event: x", None), "event: x");
        assert_eq!(sse_line("data:[DONE]", None), "data: [DONE]");
        assert_eq!(sse_line("data:  [DONE]\r", None), "data: [DONE]");
    }
}
