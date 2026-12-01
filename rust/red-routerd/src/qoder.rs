//! The global Qoder account (legacy `open-sse/executors/qoder.ts`
//! `QoderExecutor` with `getQoderDashscopeCompatHeaders` from
//! `config/providerHeaderProfiles.ts` and `sanitizeQwenThinkingToolChoice`
//! from `services/qwenThinking.ts`).
//!
//! A DashScope key (or an OAuth access token) is sent to DashScope's
//! OpenAI-compatible chat endpoint with the Qwen Code wire identity; the
//! public model names `qwen3.5-plus`/`qwen3.6-plus` and `vision-model` map to
//! DashScope's own, and a forced tool choice is neutralised to `auto` while
//! thinking is on. Qoder wraps upstream failures in an HTTP 200 SSE envelope
//! (`{statusCodeValue, body}`): the first event is peeked and such an envelope
//! becomes a real HTTP error the fallback can act on. A personal access token
//! (`pt-…`) runs through the local `qodercli` binary in the legacy and has no
//! native equivalent: adoption refuses it.

use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode};

/// Legacy default endpoint of a non-PAT token.
pub(crate) const PROVIDER_URL: &str =
    "https://dashscope.aliyuncs.com/compatible-mode/v1/chat/completions";
/// Legacy `QWEN_CLI_VERSION`.
const QWEN_CLI_VERSION: &str = "0.19.3";
/// Legacy peek budget of `unwrapQoderEnvelope`.
const PEEK_LIMIT: usize = 64 * 1024;

/// A Qoder personal access token, which only `qodercli` can use.
pub(crate) fn is_personal_access_token(token: &str) -> bool {
    token.trim().starts_with("pt-")
}

/// Legacy `execute` model mapping onto DashScope's model names.
pub(crate) fn upstream_model(model: &str) -> &str {
    match model {
        "" => "qwen3.8-max-preview",
        "qwen3.5-plus" | "qwen3.6-plus" => "coder-model",
        "vision-model" => "qwen3-vl-plus",
        other => other,
    }
}

/// Legacy `transformRequest`: the mapped model, and a forced tool choice
/// neutralised while Qwen thinking is on (`sanitizeQwenThinkingToolChoice`).
pub(crate) fn shape_body(body: &mut serde_json::Value, model: &str) {
    let Some(object) = body.as_object_mut() else {
        return;
    };
    object.insert(
        "model".to_owned(),
        serde_json::Value::String(upstream_model(model).to_owned()),
    );
    let thinking = match object.get("thinking") {
        Some(serde_json::Value::Bool(true)) => true,
        Some(serde_json::Value::Object(thinking)) => {
            thinking.get("type").and_then(serde_json::Value::as_str) == Some("enabled")
        }
        _ => false,
    } || object.get("enable_thinking") == Some(&serde_json::Value::Bool(true));
    let incompatible = match object.get("tool_choice") {
        Some(serde_json::Value::String(choice)) => choice == "required",
        Some(serde_json::Value::Object(_) | serde_json::Value::Array(_)) => true,
        _ => false,
    };
    if thinking && incompatible {
        object.insert(
            "tool_choice".to_owned(),
            serde_json::Value::String("auto".to_owned()),
        );
    }
}

/// Node's `process.platform` of this build.
fn runtime_platform() -> &'static str {
    match std::env::consts::OS {
        "windows" => "win32",
        "macos" => "darwin",
        other => other,
    }
}

/// Node's `process.arch` of this build.
fn runtime_arch() -> &'static str {
    match std::env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        "x86" => "ia32",
        "powerpc64" => "ppc64",
        other => other,
    }
}

/// Legacy `normalizeStainlessPlatform`.
fn stainless_platform(platform: &str) -> String {
    let normalized = platform.to_lowercase();
    match normalized.as_str() {
        value if value.contains("ios") => "iOS".to_owned(),
        "android" => "Android".to_owned(),
        "darwin" => "MacOS".to_owned(),
        "win32" => "Windows".to_owned(),
        "freebsd" => "FreeBSD".to_owned(),
        "openbsd" => "OpenBSD".to_owned(),
        "linux" => "Linux".to_owned(),
        "" => "Unknown".to_owned(),
        other => format!("Other:{other}"),
    }
}

/// Legacy `normalizeStainlessArch`.
fn stainless_arch(arch: &str) -> String {
    match arch {
        "x32" => "x32".to_owned(),
        "x86_64" | "x64" => "x64".to_owned(),
        "arm" => "arm".to_owned(),
        "aarch64" | "arm64" => "arm64".to_owned(),
        "" => "unknown".to_owned(),
        other => format!("other:{other}"),
    }
}

/// Legacy `getQoderDashscopeCompatHeaders` for a runtime platform and arch.
fn dashscope_headers_for(platform: &str, arch: &str) -> Vec<(&'static str, String)> {
    let user_agent = format!("QwenCode/{QWEN_CLI_VERSION} ({platform}; {arch})");
    vec![
        ("x-dashscope-authtype", "qwen-oauth".to_owned()),
        ("x-dashscope-cachecontrol", "enable".to_owned()),
        ("user-agent", user_agent.clone()),
        ("x-dashscope-useragent", user_agent),
        ("x-stainless-arch", stainless_arch(arch)),
        ("x-stainless-lang", "js".to_owned()),
        ("x-stainless-os", stainless_platform(platform)),
    ]
}

/// The DashScope wire identity every Qoder request carries.
pub(crate) fn headers() -> HeaderMap {
    let mut headers = HeaderMap::new();
    for (name, value) in dashscope_headers_for(runtime_platform(), runtime_arch()) {
        if let Ok(value) = HeaderValue::from_str(&value) {
            headers.insert(HeaderName::from_static(name), value);
        }
    }
    headers
}

/// Legacy `truncate`: at most `max` characters, then an ellipsis.
fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let mut cut: String = text.chars().take(max).collect();
    cut.push('…');
    cut
}

/// The decision on the peeked head of a 200 answer: `None` passes it
/// through, `Some((status, body))` replaces it with that JSON error.
fn envelope_error(peeked: &[u8], ended_empty: bool) -> Option<(u16, serde_json::Value)> {
    if ended_empty {
        return Some((
            502,
            serde_json::json!({"error":{"message":"[qoder] empty response","type":"provider_error"}}),
        ));
    }
    let text = String::from_utf8_lossy(peeked);
    let mut failure: Option<(u16, String)> = None;
    for line in text.split('\n') {
        let trimmed = line.trim();
        let Some(data) = trimmed.strip_prefix("data:") else {
            continue;
        };
        let data = data.trim();
        if data == "[DONE]" {
            break;
        }
        if let Ok(serde_json::Value::Object(envelope)) = serde_json::from_str(data) {
            let status = envelope
                .get("statusCodeValue")
                .and_then(serde_json::Value::as_f64)
                .unwrap_or(200.0);
            if status != 200.0 {
                let code = if (400.0..=599.0).contains(&status) && status.fract() == 0.0 {
                    status as u16
                } else {
                    502
                };
                let message = match envelope.get("body") {
                    Some(serde_json::Value::String(body)) => body.clone(),
                    _ => format!("upstream status {status}"),
                };
                failure = Some((code, message));
            }
        }
        break;
    }
    let (status, message) = failure?;
    let kind = if matches!(status, 401 | 403) {
        "authentication_error"
    } else {
        "provider_error"
    };
    let message = crate::error_sanitization::sanitize_error_message(&truncate(&message, 200));
    Some((
        status,
        serde_json::json!({"error":{"message":format!("[qoder error {status}: {message}]"),"type":kind}}),
    ))
}

/// Legacy `unwrapQoderEnvelope`: an error envelope in the first SSE event of
/// a 200 answer becomes that HTTP error; any other answer passes through
/// byte for byte.
pub(crate) async fn unwrap_envelope(response: reqwest::Response) -> reqwest::Response {
    use futures_util::StreamExt;
    if !response.status().is_success() {
        return response;
    }
    let status = response.status();
    let headers = response.headers().clone();
    let mut upstream = response.bytes_stream();
    let mut peeked: Vec<bytes::Bytes> = Vec::new();
    let mut seen: Vec<u8> = Vec::new();
    let mut ended = false;
    while seen.len() < PEEK_LIMIT {
        match upstream.next().await {
            Some(Ok(chunk)) => {
                seen.extend_from_slice(&chunk);
                peeked.push(chunk);
                if seen.windows(2).any(|pair| pair == b"\n\n")
                    || seen.windows(4).any(|quad| quad == b"\r\n\r\n")
                {
                    break;
                }
            }
            Some(Err(_)) | None => {
                ended = true;
                break;
            }
        }
    }
    if let Some((code, body)) = envelope_error(&seen, ended && peeked.is_empty()) {
        let mut rebuilt = axum::http::Response::new(reqwest::Body::from(body.to_string()));
        *rebuilt.status_mut() = StatusCode::from_u16(code).unwrap_or(StatusCode::BAD_GATEWAY);
        rebuilt.headers_mut().insert(
            axum::http::header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        );
        return reqwest::Response::from(rebuilt);
    }
    let head = futures_util::stream::iter(peeked.into_iter().map(Ok::<_, std::io::Error>));
    let rest = upstream.map(|chunk| chunk.map_err(std::io::Error::other));
    let mut rebuilt = axum::http::Response::new(reqwest::Body::wrap_stream(head.chain(rest)));
    *rebuilt.status_mut() = status;
    *rebuilt.headers_mut() = headers;
    reqwest::Response::from(rebuilt)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn oracle() -> serde_json::Value {
        serde_json::from_str(include_str!("qoder_oracle.json")).unwrap()
    }

    #[test]
    fn dashscope_identity_matches_the_legacy_headers() {
        let expected = oracle()["dashscopeHeaders"].clone();
        let actual: serde_json::Map<String, serde_json::Value> =
            dashscope_headers_for("linux", "x64")
                .into_iter()
                .map(|(name, value)| (name.to_owned(), serde_json::Value::String(value)))
                .collect();
        assert_eq!(serde_json::Value::Object(actual), expected);
        assert_eq!(stainless_platform("win32"), "Windows");
        assert_eq!(stainless_platform("sunos"), "Other:sunos");
        assert_eq!(stainless_arch("riscv64"), "other:riscv64");
        assert!(!headers().is_empty());
    }

    #[test]
    fn request_shaping_matches_the_legacy_executor() {
        for case in oracle()["intl"].as_array().unwrap() {
            let model = case["model"].as_str().unwrap();
            let mut body = case["body"].clone();
            shape_body(&mut body, model);
            let request = &case["request"];
            assert_eq!(body, request["body"], "{model}");
            // The custom resource URL of a credential never reaches the
            // native port: only the default endpoint is adopted.
            if case["credentials"].get("resourceUrl").is_none() {
                assert_eq!(request["url"], PROVIDER_URL);
            }
        }
        assert_eq!(upstream_model("qwen3.5-plus"), "coder-model");
        assert!(is_personal_access_token(" pt-abc"));
        assert!(!is_personal_access_token("sk-abc"));
    }

    #[tokio::test]
    async fn envelope_peek_matches_the_legacy_unwrap() {
        for case in oracle()["envelopes"].as_array().unwrap() {
            let input = case["input"].as_str().unwrap().to_owned();
            let response = reqwest::Response::from(axum::http::Response::new(reqwest::Body::from(
                input.clone(),
            )));
            let unwrapped = unwrap_envelope(response).await;
            let status = unwrapped.status().as_u16();
            let text = unwrapped.text().await.unwrap();
            assert_eq!(
                u64::from(status),
                case["status"].as_u64().unwrap(),
                "{input}"
            );
            if status == 200 {
                assert_eq!(text, case["output"].as_str().unwrap());
            } else {
                let actual: serde_json::Value = serde_json::from_str(&text).unwrap();
                let expected: serde_json::Value =
                    serde_json::from_str(case["output"].as_str().unwrap()).unwrap();
                assert_eq!(actual, expected, "{input}");
            }
        }
    }
}
