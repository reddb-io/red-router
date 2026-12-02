//! Vertex AI account (legacy `vertex` and `vertex-partner` providers,
//! `open-sse/executors/vertex.ts`).
//!
//! A service-account account keeps the key file as its refresh credential.
//! The OAuth refresh mints the bearer with an RS256 assertion
//! (`google_service_account`), like the legacy `getAccessToken`: the scopes
//! of `VERTEX_OAUTH_SCOPES`, `sub` repeating the issuer, the key id in the
//! header, and an access token held for an hour from the mint whatever the
//! endpoint reports. The legacy mints on demand and reuses the token until
//! 60 seconds before that hour. Natively, the background refresh renews it
//! within the refresh lead (five minutes) before then, so the bearer is
//! renewed earlier, never later.
//!
//! The project and region follow the legacy `buildUrl`. The key file's
//! `project_id` wins over the connection's project (`project_id`, then
//! `providerSpecificData.projectId` or `.project`). The region is
//! `providerSpecificData.region`, else `us-central1`. A Gemini model is
//! served at the project-scoped publisher endpoint on the global host.
use crate::google_service_account::{self, KeyError};
use zeroize::Zeroizing;

/// Legacy `VERTEX_OAUTH_SCOPES`, space separated as the assertion carries them.
pub(crate) const OAUTH_SCOPE: &str = "https://www.googleapis.com/auth/cloud-platform https://www.googleapis.com/auth/generative-language.retriever";
/// The legacy default region.
pub(crate) const DEFAULT_REGION: &str = "us-central1";
/// The bearer an adopted account holds until its first mint; it is expired
/// at once, so it is never sent.
pub(crate) const PENDING_ACCESS_TOKEN: &str = "vertex-access-token-pending";
/// The provider name the native account carries in its OAuth row.
pub(crate) const OAUTH_PROVIDER: &str = "vertex";

/// The project-scoped Gemini publisher base the Gemini protocol appends
/// `/{model}:generateContent` (or `:streamGenerateContent?alt=sse`) to
/// (legacy `buildProjectScopedVertexUrl`).
pub(crate) fn gemini_base_url(project: &str, region: &str) -> String {
    format!(
        "https://aiplatform.googleapis.com/v1/projects/{project}/locations/{region}/publishers/google/models"
    )
}

/// A project id as a URL path segment: Google project ids, including the
/// domain-scoped `example.com:project` form.
pub(crate) fn valid_project(value: &str) -> bool {
    (1..=128).contains(&value.len())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b':' | b'_'))
}

/// A region as a URL path segment and a host label (`us-central1`,
/// `europe-west4`, `global`).
pub(crate) fn valid_region(value: &str) -> bool {
    (1..=63).contains(&value.len())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

/// A legacy service-account connection ready to adopt.
pub(crate) struct Adopted {
    /// The key file, compacted (the refresh credential).
    pub(crate) service_account: Zeroizing<String>,
    pub(crate) project: String,
    pub(crate) region: String,
    pub(crate) client_email: String,
}

impl Adopted {
    /// The session the account keeps beside its credentials.
    pub(crate) fn session(&self) -> serde_json::Value {
        serde_json::json!({"vertex":{"projectId":self.project,"region":self.region}})
    }
}

/// Read a legacy Vertex connection: its credential (`api_key`, a
/// service-account key file), the connection project and the remaining
/// provider data (the model rules already taken out).
pub(crate) fn adopt(
    credential: &str,
    connection_project: Option<&str>,
    specific: &serde_json::Map<String, serde_json::Value>,
) -> Result<Adopted, &'static str> {
    // Legacy execute trims a pasted credential.
    let credential = credential.trim();
    if google_service_account::is_express_api_key(credential) {
        return Err("legacy Vertex credential is an Express API key");
    }
    let key = google_service_account::parse_key(credential).map_err(|error| match error {
        KeyError::OAuthClient => {
            "legacy Vertex credential is an OAuth client, not a service account"
        }
        KeyError::NotJson | KeyError::MissingFields => "legacy Vertex service account is invalid",
    })?;
    if key.client_email.len() > 320 || key.client_email.chars().any(char::is_control) {
        return Err("legacy Vertex service account is invalid");
    }
    // The key must sign: a key that cannot would fail every mint.
    google_service_account::sign_assertion(
        &key,
        &google_service_account::AssertionShape {
            scope: OAUTH_SCOPE,
            legacy_vertex: true,
        },
        0,
    )
    .map_err(|_| "legacy Vertex service account key is invalid")?;
    if specific
        .keys()
        .any(|name| !matches!(name.as_str(), "projectId" | "project" | "region"))
    {
        return Err("legacy Vertex configuration requires migration");
    }
    let optional = |name: &str| -> Result<Option<&str>, &'static str> {
        match specific.get(name) {
            None | Some(serde_json::Value::Null) => Ok(None),
            Some(serde_json::Value::String(value)) => {
                Ok(Some(value.as_str()).filter(|value| !value.is_empty()))
            }
            Some(_) => Err("invalid legacy Vertex configuration"),
        }
    };
    // Legacy `projectIdFromServiceAccount || configuredVertexProjectId`.
    let configured = connection_project
        .filter(|value| !value.is_empty())
        .or(optional("projectId")?)
        .or(optional("project")?);
    let project = key
        .project_id
        .clone()
        .or(configured.map(str::to_owned))
        .ok_or("legacy Vertex project is missing")?;
    if !valid_project(&project) {
        return Err("invalid legacy Vertex project");
    }
    let region = optional("region")?
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or(DEFAULT_REGION)
        .to_owned();
    if !valid_region(&region) {
        return Err("invalid legacy Vertex region");
    }
    // The key file is kept compact: the refresh credential holds no control
    // characters (the private key's line breaks stay escaped).
    let value: serde_json::Value =
        serde_json::from_str(credential).map_err(|_| "legacy Vertex service account is invalid")?;
    let service_account = Zeroizing::new(
        serde_json::to_string(&value).map_err(|_| "legacy Vertex service account is invalid")?,
    );
    if service_account.len() > 8192 {
        return Err("legacy Vertex service account is too large");
    }
    Ok(Adopted {
        service_account,
        project,
        region,
        client_email: key.client_email,
    })
}

/// The Vertex providers (legacy `vertex` and `vertex-partner`).
pub(crate) fn is_vertex(provider: Option<&str>) -> bool {
    matches!(provider, Some("vertex" | "vertex-partner"))
}

/// The project-less Express publisher base (legacy `buildExpressGeminiUrl`).
pub(crate) const EXPRESS_GEMINI_BASE_URL: &str =
    "https://aiplatform.googleapis.com/v1/publishers/google/models";

/// Legacy `buildExpressGeminiUrl`: an Express key asked for a model of
/// another publisher.
pub(crate) const EXPRESS_PARTNER_MODELS: &str = "Vertex partner models require project-scoped credentials; Express API keys support Gemini models only";

/// Whether an account base is the project-less Express endpoint.
pub(crate) fn is_express_base(base: &reqwest::Url) -> bool {
    !base.path().contains("/projects/")
}

/// Legacy `VertexModelTransport`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Transport {
    Gemini,
    Anthropic,
    Mistral,
    OpenAi,
}

const NATIVE_PUBLISHERS: [&str; 3] = ["google", "anthropic", "mistralai"];
const LEGACY_OPENAI_MAAS_PUBLISHERS: [(&str, &str); 7] = [
    ("deepseek-", "deepseek-ai"),
    ("qwen", "qwen"),
    ("llama-", "meta"),
    ("glm-", "zai-org"),
    ("gpt-oss-", "openai"),
    ("kimi-", "moonshotai"),
    ("minimax-", "minimaxai"),
];

fn publisher_model(publisher: &str, model: &str) -> String {
    let publisher = publisher.to_lowercase();
    if NATIVE_PUBLISHERS.contains(&publisher.as_str()) {
        model.to_owned()
    } else {
        format!("{publisher}/{model}")
    }
}

/// Legacy `normalizeVertexModelId`: Model Garden resource and version names
/// become the id the inference API takes (a bare id on the native Google,
/// Anthropic and Mistral endpoints, `publisher/model` on the MaaS endpoint).
pub(crate) fn normalize_model_id(model: &str) -> String {
    let trimmed = model.trim();
    let lower = trimmed.to_ascii_lowercase();
    let trimmed = if lower.starts_with("vertex/") {
        &trimmed[7..]
    } else if lower.starts_with("vp/") {
        &trimmed[3..]
    } else {
        trimmed
    };
    // `(projects/*/locations/*/)?publishers/{publisher}/models/{id}` or
    // `{publisher}/models/{id}`.
    let segments: Vec<&str> = trimmed.splitn(7, '/').collect();
    let resource = match segments.as_slice() {
        [projects, _, locations, _, publishers, publisher, rest]
            if projects.eq_ignore_ascii_case("projects")
                && locations.eq_ignore_ascii_case("locations")
                && publishers.eq_ignore_ascii_case("publishers")
                && !publisher.is_empty() =>
        {
            rest.split_once('/')
                .filter(|(models, id)| models.eq_ignore_ascii_case("models") && !id.is_empty())
                .map(|(_, id)| (*publisher, id))
        }
        _ => None,
    }
    .or_else(|| {
        let mut parts = trimmed.splitn(4, '/');
        let first = parts.next()?;
        let second = parts.next()?;
        if first.eq_ignore_ascii_case("publishers") {
            let models = parts.next()?;
            let id = parts.next()?;
            (!second.is_empty() && models.eq_ignore_ascii_case("models") && !id.is_empty())
                .then_some((second, id))
        } else if second.eq_ignore_ascii_case("models") && !first.is_empty() {
            let rest = trimmed.splitn(3, '/').nth(2)?;
            (!rest.is_empty()).then_some((first, rest))
        } else {
            None
        }
    });
    if let Some((publisher, id)) = resource {
        return publisher_model(publisher, id);
    }
    if let Some((namespace, id)) = trimmed.split_once('/') {
        if !namespace.is_empty()
            && !id.is_empty()
            && NATIVE_PUBLISHERS.contains(&namespace.to_lowercase().as_str())
        {
            return id.to_owned();
        }
    }
    // An id that already names its publisher is sent as it is. The legacy
    // prefixes it again (`deepseek-ai/deepseek-ai/...`), a name no endpoint
    // serves.
    if trimmed.contains('/') {
        return trimmed.to_owned();
    }
    let lower = trimmed.to_lowercase();
    if lower.starts_with("grok-") {
        return format!("xai/{trimmed}");
    }
    if let Some((_, publisher)) = LEGACY_OPENAI_MAAS_PUBLISHERS
        .iter()
        .find(|(prefix, _)| lower.starts_with(prefix))
    {
        return format!("{publisher}/{trimmed}");
    }
    trimmed.to_owned()
}

/// Legacy `getVertexModelTransport`.
pub(crate) fn transport(model: &str) -> Transport {
    let normalized = normalize_model_id(model).to_lowercase();
    if normalized.starts_with("claude-") {
        Transport::Anthropic
    } else if normalized.starts_with("mistral-") {
        Transport::Mistral
    } else if normalized.contains('/') {
        Transport::OpenAi
    } else {
        Transport::Gemini
    }
}

/// A model id the account can carry: a native-endpoint id is a URL path
/// segment (a version may follow `@`); a MaaS id travels in the body. An
/// Express account serves Gemini models only (legacy
/// `buildExpressGeminiUrl`).
pub(crate) fn valid_model(model: &str, express: bool) -> bool {
    let normalized = normalize_model_id(model);
    let transport = transport(&normalized);
    if express && transport != Transport::Gemini {
        return false;
    }
    if !(1..=256).contains(&normalized.len()) {
        return false;
    }
    match transport {
        Transport::OpenAi => !normalized.chars().any(char::is_control),
        _ => normalized
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'@')),
    }
}

/// Where one model goes from an account's Gemini publisher base (legacy
/// `buildProjectScopedVertexUrl`): the URL (none for a Gemini model, whose
/// action the Gemini protocol appends), the transport and the model id.
pub(crate) struct Route {
    pub(crate) url: Option<reqwest::Url>,
    pub(crate) transport: Transport,
    pub(crate) model: String,
}

pub(crate) fn route(base: &reqwest::Url, model: &str) -> Route {
    let model = normalize_model_id(model);
    let transport = transport(&model);
    let replace = |suffix: String| {
        let prefix = base.path().strip_suffix("/publishers/google/models")?;
        let mut url = base.clone();
        url.set_path(&format!("{prefix}{suffix}"));
        Some(url)
    };
    let url = match transport {
        Transport::Gemini => None,
        // rawPredict even for a stream (the legacy found streamRawPredict
        // answers one JSON body); the stream is synthesized from it.
        Transport::Anthropic => replace(format!("/publishers/anthropic/models/{model}:rawPredict")),
        Transport::Mistral => replace(format!("/publishers/mistralai/models/{model}:rawPredict")),
        // The OpenAI-compatible MaaS endpoint is always in the global location.
        Transport::OpenAi => base
            .path()
            .find("/locations/")
            .map(|index| base.path()[..index].to_owned())
            .map(|prefix| {
                let mut url = base.clone();
                url.set_path(&format!(
                    "{prefix}/locations/global/endpoints/openapi/chat/completions"
                ));
                url
            }),
    };
    Route {
        url,
        transport,
        model,
    }
}

/// A Mistral model streams at `streamRawPredict`.
pub(crate) fn apply_stream(url: &mut reqwest::Url, stream: bool) {
    if !stream {
        return;
    }
    if let Some(prefix) = url.path().strip_suffix(":rawPredict") {
        if url.path().contains("/publishers/mistralai/") {
            let path = format!("{prefix}:streamRawPredict");
            url.set_path(&path);
        }
    }
}

/// The legacy Claude models Vertex refuses the one-hour cache TTL for.
const ONE_HOUR_TTL_UNSUPPORTED: [&str; 4] = [
    "claude-3-7-sonnet",
    "claude-3-5-sonnet-v2",
    "claude-3-5-sonnet",
    "claude-3-opus",
];

fn downgrade_ttl(block: &mut serde_json::Value) {
    let Some(control) = block
        .get_mut("cache_control")
        .and_then(serde_json::Value::as_object_mut)
    else {
        return;
    };
    if control.get("type").and_then(serde_json::Value::as_str) == Some("ephemeral")
        && control.get("ttl").and_then(serde_json::Value::as_str) == Some("1h")
    {
        control.remove("ttl");
    }
}

/// Legacy `VertexExecutor.execute` for a Claude model: rawPredict takes
/// `anthropic_version` in the body (unless the request names one), refuses a
/// `model` field, and the legacy Claude models keep the cache breakpoint
/// without the one-hour TTL (`downgradeUnsupportedVertexClaudeTtl`).
pub(crate) fn shape_claude_body(body: &mut serde_json::Value, model: &str) {
    let Some(object) = body.as_object_mut() else {
        return;
    };
    if object
        .get("anthropic_version")
        .is_none_or(serde_json::Value::is_null)
    {
        object.insert(
            "anthropic_version".to_owned(),
            serde_json::Value::String("vertex-2023-10-16".to_owned()),
        );
    }
    object.remove("model");
    let lower = model.to_lowercase();
    let base = lower.split('@').next().unwrap_or_default();
    if !ONE_HOUR_TTL_UNSUPPORTED.contains(&base) {
        return;
    }
    if let Some(serde_json::Value::Array(system)) = object.get_mut("system") {
        system.iter_mut().for_each(downgrade_ttl);
    }
    if let Some(serde_json::Value::Array(messages)) = object.get_mut("messages") {
        for message in messages {
            if let Some(serde_json::Value::Array(content)) = message.get_mut("content") {
                content.iter_mut().for_each(downgrade_ttl);
            }
        }
    }
    if let Some(serde_json::Value::Array(tools)) = object.get_mut("tools") {
        tools.iter_mut().for_each(downgrade_ttl);
    }
}

/// Legacy `synthesizeClaudeSse`: the Anthropic event stream of one
/// rawPredict JSON answer (`now_ms` names a message without an id).
pub(crate) fn synthesize_claude_sse(response: &serde_json::Value, now_ms: i64) -> String {
    use serde_json::{json, Value};
    let message_id = response
        .get("id")
        .and_then(Value::as_str)
        .map_or_else(|| format!("msg_{now_ms}"), str::to_owned);
    let model = response.get("model").and_then(Value::as_str).unwrap_or("");
    let empty = serde_json::Map::new();
    let usage = response
        .get("usage")
        .and_then(Value::as_object)
        .unwrap_or(&empty);
    let truthy_or_zero = |name: &str| match usage.get(name) {
        Some(Value::Number(number)) if number.as_f64() != Some(0.0) => {
            Value::Number(number.clone())
        }
        Some(value @ Value::String(text)) if !text.is_empty() => value.clone(),
        Some(Value::Bool(true)) => Value::Bool(true),
        Some(value @ (Value::Array(_) | Value::Object(_))) => value.clone(),
        _ => json!(0),
    };
    let stop_reason = response
        .get("stop_reason")
        .and_then(Value::as_str)
        .unwrap_or("end_turn");
    let stop_sequence = match response.get("stop_sequence") {
        None | Some(Value::Null) => Value::Null,
        Some(value) => value.clone(),
    };
    let mut input_usage = json!({"input_tokens":truthy_or_zero("input_tokens"),"output_tokens":0});
    for name in ["cache_creation_input_tokens", "cache_read_input_tokens"] {
        if let Some(value @ Value::Number(_)) = usage.get(name) {
            input_usage[name] = value.clone();
        }
    }
    let mut events: Vec<(&str, Value)> = vec![(
        "message_start",
        json!({"type":"message_start","message":{"id":message_id,"type":"message","role":"assistant","content":[],"model":model,"stop_reason":null,"stop_sequence":null,"usage":input_usage}}),
    )];
    let content = response
        .get("content")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    let truthy_text = |value: Option<&Value>| match value {
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Null) | None => false,
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(number)) => number.as_f64() != Some(0.0),
        Some(_) => true,
    };
    for (index, block) in content.iter().enumerate() {
        let kind = block.get("type").and_then(Value::as_str);
        let stop = json!({"type":"content_block_stop","index":index});
        match kind {
            Some("text") => {
                events.push(("content_block_start", json!({"type":"content_block_start","index":index,"content_block":{"type":"text","text":""}})));
                if truthy_text(block.get("text")) {
                    events.push(("content_block_delta", json!({"type":"content_block_delta","index":index,"delta":{"type":"text_delta","text":block["text"]}})));
                }
                events.push(("content_block_stop", stop));
            }
            Some("tool_use") => {
                let input = match block.get("input") {
                    None | Some(Value::Null) => json!({}),
                    Some(value) => value.clone(),
                };
                let mut start = json!({"type":"tool_use","input":{}});
                if let Some(id) = block.get("id") {
                    start["id"] = id.clone();
                }
                if let Some(name) = block.get("name") {
                    start["name"] = name.clone();
                }
                events.push((
                    "content_block_start",
                    json!({"type":"content_block_start","index":index,"content_block":start}),
                ));
                events.push(("content_block_delta", json!({"type":"content_block_delta","index":index,"delta":{"type":"input_json_delta","partial_json":input.to_string()}})));
                events.push(("content_block_stop", stop));
            }
            Some("thinking") => {
                events.push(("content_block_start", json!({"type":"content_block_start","index":index,"content_block":{"type":"thinking","thinking":""}})));
                if truthy_text(block.get("thinking")) {
                    events.push(("content_block_delta", json!({"type":"content_block_delta","index":index,"delta":{"type":"thinking_delta","thinking":block["thinking"]}})));
                }
                events.push(("content_block_stop", stop));
            }
            _ => {}
        }
    }
    events.push((
        "message_delta",
        json!({"type":"message_delta","delta":{"stop_reason":stop_reason,"stop_sequence":stop_sequence},"usage":{"output_tokens":truthy_or_zero("output_tokens")}}),
    ));
    events.push(("message_stop", json!({"type":"message_stop"})));
    events
        .into_iter()
        .map(|(event, data)| format!("event: {event}\ndata: {data}\n\n"))
        .collect()
}

/// A streamed Claude request answered with one JSON body becomes the
/// Anthropic event stream the translator reads (legacy `execute`); an
/// event-stream answer, or a body that is not JSON, passes unchanged.
pub(crate) async fn synthesize_stream(
    response: reqwest::Response,
    limit: usize,
) -> reqwest::Response {
    let content_type = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
        .to_owned();
    if !content_type.contains("application/json") || content_type.contains("text/event-stream") {
        return response;
    }
    let status = response.status();
    let mut headers = response.headers().clone();
    let body = match response.bytes().await {
        Ok(body) if body.len() <= limit => body,
        Ok(body) => {
            let mut rebuilt = axum::http::Response::new(reqwest::Body::from(body));
            *rebuilt.status_mut() = status;
            *rebuilt.headers_mut() = headers;
            return reqwest::Response::from(rebuilt);
        }
        Err(_) => bytes::Bytes::new(),
    };
    let synthesized = serde_json::from_slice::<serde_json::Value>(&body)
        .ok()
        .map(|value| synthesize_claude_sse(&value, crate::unix_time_ms()));
    headers.remove(reqwest::header::CONTENT_LENGTH);
    let body = match synthesized {
        Some(events) => {
            headers.insert(
                reqwest::header::CONTENT_TYPE,
                reqwest::header::HeaderValue::from_static("text/event-stream"),
            );
            bytes::Bytes::from(events)
        }
        None => body,
    };
    let mut rebuilt = axum::http::Response::new(reqwest::Body::from(body));
    *rebuilt.status_mut() = status;
    *rebuilt.headers_mut() = headers;
    reqwest::Response::from(rebuilt)
}

/// An Express-mode API key adopted as itself (legacy `isExpressApiKey`): the
/// key is sent as the `key` query parameter and never refreshes.
pub(crate) struct AdoptedExpress {
    pub(crate) key: Zeroizing<String>,
    pub(crate) base_url: String,
    pub(crate) session: serde_json::Value,
}

/// Legacy `buildUrl` for an Express key: the project-less publisher endpoint,
/// or the project-scoped one when the connection names a project.
pub(crate) fn adopt_express(
    credential: &str,
    connection_project: Option<&str>,
    specific: &serde_json::Map<String, serde_json::Value>,
) -> Result<AdoptedExpress, &'static str> {
    let key = credential.trim();
    if !(1..=2048).contains(&key.len()) || key.chars().any(|c| c.is_control() || c == ' ') {
        return Err("invalid legacy Vertex Express API key");
    }
    if specific
        .keys()
        .any(|name| !matches!(name.as_str(), "projectId" | "project" | "region"))
    {
        return Err("legacy Vertex configuration requires migration");
    }
    let optional = |name: &str| -> Result<Option<&str>, &'static str> {
        match specific.get(name) {
            None | Some(serde_json::Value::Null) => Ok(None),
            Some(serde_json::Value::String(value)) => {
                Ok(Some(value.as_str()).filter(|value| !value.is_empty()))
            }
            Some(_) => Err("invalid legacy Vertex configuration"),
        }
    };
    let project = connection_project
        .filter(|value| !value.is_empty())
        .or(optional("projectId")?)
        .or(optional("project")?);
    let region = optional("region")?
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or(DEFAULT_REGION);
    let (base_url, session) = match project {
        None => (
            EXPRESS_GEMINI_BASE_URL.to_owned(),
            serde_json::json!({"vertex":{"express":true}}),
        ),
        Some(project) => {
            if !valid_project(project) {
                return Err("invalid legacy Vertex project");
            }
            if !valid_region(region) {
                return Err("invalid legacy Vertex region");
            }
            (
                gemini_base_url(project, region),
                serde_json::json!({"vertex":{"express":true,"projectId":project,"region":region}}),
            )
        }
    };
    Ok(AdoptedExpress {
        key: Zeroizing::new(key.to_owned()),
        base_url,
        session,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::google_service_account::test_support::test_key_pair;

    fn key_file(pem: &str, project: Option<&str>) -> String {
        let mut value = serde_json::json!({
            "type":"service_account",
            "private_key_id":"kid-1",
            "private_key":pem,
            "client_email":"svc@sa-project.iam.gserviceaccount.com",
            "token_uri":"https://oauth2.googleapis.com/token",
        });
        if let Some(project) = project {
            value["project_id"] = serde_json::json!(project);
        }
        serde_json::to_string_pretty(&value).expect("key file")
    }

    fn specific(value: serde_json::Value) -> serde_json::Map<String, serde_json::Value> {
        value.as_object().expect("object").clone()
    }

    #[test]
    fn the_scope_is_the_legacy_scope_list() {
        let cases: serde_json::Value =
            serde_json::from_str(include_str!("vertex_oracle.json")).expect("oracle");
        let mint = cases["cases"]
            .as_array()
            .expect("cases")
            .iter()
            .find(|case| case["kind"] == "mint")
            .expect("mint");
        let scopes: Vec<&str> = mint["scopes"]
            .as_array()
            .expect("scopes")
            .iter()
            .filter_map(serde_json::Value::as_str)
            .collect();
        assert_eq!(OAUTH_SCOPE, scopes.join(" "));
    }

    // Legacy buildUrl for a Gemini model: the key file's project wins, then
    // the connection's, and the region defaults to us-central1.
    #[test]
    fn the_project_and_region_follow_the_legacy_url() {
        let cases: serde_json::Value =
            serde_json::from_str(include_str!("vertex_oracle.json")).expect("oracle");
        let (pem, _) = test_key_pair();
        let urls = cases["cases"]
            .as_array()
            .expect("cases")
            .iter()
            .filter(|case| {
                case["kind"] == "url"
                    && case["model"] == "gemini-2.5-pro"
                    && case["stream"] == false
                    && case["set"]
                        .as_str()
                        .is_some_and(|set| set.starts_with("sa"))
            })
            .collect::<Vec<_>>();
        assert_eq!(urls.len(), 4);
        for case in urls {
            let legacy_key: serde_json::Value =
                serde_json::from_str(case["credentials"]["apiKey"].as_str().expect("key"))
                    .expect("key JSON");
            let file = key_file(&pem, legacy_key["project_id"].as_str());
            let data = case["credentials"]
                .get("providerSpecificData")
                .cloned()
                .unwrap_or_else(|| serde_json::json!({}));
            let outcome = adopt(&file, None, &specific(data));
            if case["set"] == "saNothing" {
                // The legacy falls back to `unknown-project`, which no
                // request can reach: adoption refuses it instead.
                assert_eq!(
                    case["url"]
                        .as_str()
                        .map(|url| url.contains("/projects/unknown-project/")),
                    Some(true)
                );
                assert_eq!(outcome.err(), Some("legacy Vertex project is missing"));
                continue;
            }
            let adopted = outcome.expect("adopted");
            assert_eq!(
                format!(
                    "{}/gemini-2.5-pro:generateContent",
                    gemini_base_url(&adopted.project, &adopted.region)
                ),
                case["url"].as_str().expect("url"),
                "{}",
                case["set"]
            );
        }
    }

    #[test]
    fn adoption_refuses_what_it_cannot_carry() {
        let (pem, _) = test_key_pair();
        let file = key_file(&pem, Some("sa-project"));
        assert_eq!(
            adopt("AIzaSyExpress", None, &specific(serde_json::json!({}))).err(),
            Some("legacy Vertex credential is an Express API key")
        );
        assert_eq!(
            adopt(
                r#"{"web":{"client_id":"x"}}"#,
                None,
                &specific(serde_json::json!({}))
            )
            .err(),
            Some("legacy Vertex credential is an OAuth client, not a service account")
        );
        assert_eq!(
            adopt(
                &key_file("not a key", Some("p")),
                None,
                &specific(serde_json::json!({}))
            )
            .err(),
            Some("legacy Vertex service account key is invalid")
        );
        assert_eq!(
            adopt(&file, None, &specific(serde_json::json!({"location":"x"}))).err(),
            Some("legacy Vertex configuration requires migration")
        );
        assert_eq!(
            adopt(
                &file,
                None,
                &specific(serde_json::json!({"region":"us central"}))
            )
            .err(),
            Some("invalid legacy Vertex region")
        );
        let adopted = adopt(
            &format!("  {file}\n"),
            Some("ignored"),
            &specific(serde_json::json!({"region":" europe-west4 "})),
        )
        .expect("adopted");
        assert_eq!(adopted.project, "sa-project");
        assert_eq!(adopted.region, "europe-west4");
        assert!(!adopted.service_account.contains('\n'));
        assert_eq!(
            adopted.session(),
            serde_json::json!({"vertex":{"projectId":"sa-project","region":"europe-west4"}})
        );
        let key = crate::google_service_account::parse_key(&adopted.service_account)
            .expect("compact key file");
        assert_eq!(key.private_key.as_str(), pem);
    }
}

#[cfg(test)]
mod chat_tests {
    use super::*;

    fn oracle(kind: &str) -> Vec<serde_json::Value> {
        let cases: serde_json::Value =
            serde_json::from_str(include_str!("vertex_oracle.json")).expect("oracle");
        cases["cases"]
            .as_array()
            .expect("cases")
            .iter()
            .filter(|case| case["kind"] == kind)
            .cloned()
            .collect()
    }

    #[test]
    fn model_ids_and_transports_follow_the_legacy() {
        for case in oracle("model") {
            let model = case["model"].as_str().expect("model");
            // The legacy prefixes an already namespaced MaaS id a second time;
            // the port sends the name once.
            let doubled = model
                .split_once('/')
                .is_some_and(|(publisher, _)| case["normalized"] == format!("{publisher}/{model}"));
            if doubled {
                assert_eq!(normalize_model_id(model), model, "{model}");
            } else {
                assert_eq!(normalize_model_id(model), case["normalized"], "{model}");
            }
            let expected = match case["transport"].as_str() {
                Some("gemini") => Transport::Gemini,
                Some("anthropic") => Transport::Anthropic,
                Some("mistral") => Transport::Mistral,
                _ => Transport::OpenAi,
            };
            assert_eq!(transport(model), expected, "{model}");
        }
    }

    /// The URL a native request reaches: the account base (as adoption
    /// writes it), the model route, the Gemini action the Gemini protocol
    /// appends, the Mistral stream operation and the Express key query.
    fn native_url(base: &str, model: &str, stream: bool, key: Option<&str>) -> String {
        let base = reqwest::Url::parse(base).expect("base");
        let route = route(&base, model);
        let mut url = match route.url {
            Some(url) => url,
            None => {
                let mut url = base.clone();
                let action = if stream {
                    "streamGenerateContent"
                } else {
                    "generateContent"
                };
                url.set_path(&format!("{}/{}:{action}", base.path(), route.model));
                if stream {
                    url.set_query(Some("alt=sse"));
                }
                url
            }
        };
        apply_stream(&mut url, stream);
        if let Some(key) = key {
            url.query_pairs_mut().append_pair("key", key);
        }
        url.to_string()
    }

    // Legacy buildUrl over the service-account and Express sets the native
    // account kinds cover (an explicit OAuth bearer is not one).
    #[test]
    fn request_urls_follow_the_legacy() {
        let (pem, _) = crate::google_service_account::test_support::test_key_pair();
        let mut checked = 0;
        for case in oracle("url") {
            let set = case["set"].as_str().expect("set");
            let model = case["model"].as_str().expect("model");
            let stream = case["stream"] == true;
            let credentials = &case["credentials"];
            let data = credentials
                .get("providerSpecificData")
                .and_then(serde_json::Value::as_object)
                .cloned()
                .unwrap_or_default();
            let connection_project = credentials["projectId"].as_str();
            let api_key = credentials["apiKey"].as_str().unwrap_or_default();
            let (base, key) = if set == "bearer" || set == "saNothing" {
                continue;
            } else if set.starts_with("express") {
                let adopted =
                    adopt_express(api_key, connection_project, &data).expect("express adopted");
                (adopted.base_url, Some(adopted.key.to_string()))
            } else {
                let mut file: serde_json::Value = serde_json::from_str(api_key).expect("key file");
                file["private_key"] = serde_json::json!(pem);
                let adopted = adopt(&file.to_string(), connection_project, &data).expect("adopted");
                (gemini_base_url(&adopted.project, &adopted.region), None)
            };
            let parsed = reqwest::Url::parse(&base).expect("base");
            let express = key.is_some() && is_express_base(&parsed);
            match case["url"].as_str() {
                Some(url) => {
                    assert!(valid_model(model, express), "{set} {model}");
                    assert_eq!(
                        native_url(&base, model, stream, key.as_deref()),
                        url,
                        "{set} {model} {stream}"
                    );
                }
                None => assert!(!valid_model(model, express), "{set} {model}"),
            }
            checked += 1;
        }
        assert_eq!(checked, 60);
    }

    #[test]
    fn claude_bodies_follow_the_legacy_execute() {
        for case in oracle("execute") {
            let name = case["name"].as_str().expect("name");
            if !name.starts_with("claude-") || name == "claude-gemini-shaped" {
                // The native translator always sends Messages to a Claude
                // model, so the legacy Gemini-shaped fallback never applies.
                continue;
            }
            let mut body = case["input"].clone();
            shape_claude_body(&mut body, case["sent"]["model"].as_str().expect("model"));
            assert_eq!(body, case["sent"]["body"], "{name}");
        }
    }

    fn events(stream: &str) -> Vec<(String, serde_json::Value)> {
        stream
            .split("\n\n")
            .filter(|frame| !frame.is_empty())
            .map(|frame| {
                let (event, data) = frame.split_once('\n').expect("frame");
                let mut data: serde_json::Value =
                    serde_json::from_str(data.strip_prefix("data: ").expect("data")).expect("json");
                // Compare a tool input by value: the key order differs.
                if let Some(partial) = data["delta"]["partial_json"].as_str() {
                    data["delta"]["partial_json"] =
                        serde_json::from_str(partial).expect("partial json");
                }
                (event.trim_start_matches("event: ").to_owned(), data)
            })
            .collect()
    }

    #[test]
    fn a_rawpredict_answer_replays_as_the_legacy_event_stream() {
        let mut checked = 0;
        for case in oracle("execute") {
            if case["answerContentType"] != "text/event-stream" {
                continue;
            }
            let answer = if case["name"] == "claude-stream-synthesized" {
                serde_json::json!({"id":"msg_1","type":"message","role":"assistant","model":"claude-opus-4-5","content":[{"type":"thinking","thinking":"hmm"},{"type":"text","text":"Hello"},{"type":"tool_use","id":"toolu_1","name":"get","input":{"q":1}},{"type":"text","text":""}],"stop_reason":"tool_use","stop_sequence":null,"usage":{"input_tokens":10,"output_tokens":5,"cache_read_input_tokens":2}})
            } else {
                serde_json::json!({"content":[]})
            };
            let synthesized = synthesize_claude_sse(&answer, 1_800_000_000_000);
            assert_eq!(
                events(&synthesized),
                events(case["answer"].as_str().expect("answer")),
                "{}",
                case["name"]
            );
            checked += 1;
        }
        assert_eq!(checked, 2);
    }
}

/// Legacy `buildModelRequest` without either credential.
pub(crate) const MEDIA_NO_CREDENTIAL: &str =
    "Vertex AI requires a Service Account JSON (with project_id) or a Vertex AI Express API key";

/// The URL and headers of a Vertex media request.
pub(crate) type MediaRequest = (String, Vec<(&'static str, String)>);

/// Legacy `buildModelRequest` (`vertexMedia.ts`): a service-account bearer
/// calls the project-scoped publisher model on the regional host
/// (`{region}-aiplatform.googleapis.com`); an Express key calls the
/// project-less publisher model with the `key` query, whatever project the
/// connection names. The scheme, host and port of a non-Google base (a test
/// server) are kept.
pub(crate) fn media_request(
    base: &reqwest::Url,
    key: &str,
    query_key: bool,
    model: &str,
    action: &str,
) -> Result<MediaRequest, &'static str> {
    let mut headers = vec![("content-type", "application/json".to_owned())];
    let path = base.path();
    let mut url = base.clone();
    url.set_query(None);
    if query_key {
        let root = match path.split_once("/projects/") {
            Some((prefix, _)) => format!("{prefix}/publishers/google/models"),
            None => path.to_owned(),
        };
        url.set_path(&format!("{root}/{model}:{action}"));
        url.query_pairs_mut().append_pair("key", key);
        return Ok((url.to_string(), headers));
    }
    let region = path
        .split_once("/locations/")
        .and_then(|(_, rest)| rest.split('/').next())
        .filter(|region| path.contains("/projects/") && valid_region(region))
        .ok_or(MEDIA_NO_CREDENTIAL)?
        .to_owned();
    if url.host_str() == Some("aiplatform.googleapis.com") {
        url.set_host(Some(&format!("{region}-aiplatform.googleapis.com")))
            .map_err(|_| MEDIA_NO_CREDENTIAL)?;
    }
    url.set_path(&format!("{path}/{model}:{action}"));
    headers.push(("authorization", format!("Bearer {key}")));
    Ok((url.to_string(), headers))
}

/// Legacy `vertexError`: the answer's `error.message`, else
/// `Vertex AI error (status)`, or the first 300 characters of a body that is
/// not JSON.
pub(crate) fn media_error_message(status: u16, body: &[u8]) -> String {
    let fallback = format!("Vertex AI error ({status})");
    let detail = String::from_utf8_lossy(body);
    if detail.is_empty() {
        return fallback;
    }
    match serde_json::from_str::<serde_json::Value>(&detail) {
        Ok(parsed) => parsed["error"]["message"]
            .as_str()
            .filter(|message| !message.is_empty())
            .map_or(fallback, str::to_owned),
        Err(_) => detail.chars().take(300).collect(),
    }
}

/// Legacy `vertexGenerateSpeech` request: the input as one user text part,
/// audio out, the trimmed voice or Kore.
pub(crate) fn speech_body(
    input: &serde_json::Value,
    voice: Option<&serde_json::Value>,
) -> serde_json::Value {
    let voice = voice
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|voice| !voice.is_empty())
        .unwrap_or("Kore");
    serde_json::json!({
        "contents": [{"role": "user", "parts": [{"text": input}]}],
        "generationConfig": {
            "responseModalities": ["AUDIO"],
            "speechConfig": {"voiceConfig": {"prebuiltVoiceConfig": {"voiceName": voice}}},
        },
    })
}

/// Legacy `vertexTranscribe` request: the trimmed prompt, else the verbatim
/// instruction (naming the language when given), and the audio inline.
pub(crate) fn transcription_body(
    audio_base64: &str,
    mime_type: Option<&str>,
    prompt: Option<&str>,
    language: Option<&str>,
) -> serde_json::Value {
    let instruction = match prompt.map(str::trim).filter(|prompt| !prompt.is_empty()) {
        Some(prompt) => prompt.to_owned(),
        None => format!(
            "Transcribe this audio verbatim. Output only the spoken words{}, with no commentary.",
            language
                .filter(|language| !language.is_empty())
                .map(|language| format!(" (language: {language})"))
                .unwrap_or_default()
        ),
    };
    serde_json::json!({
        "contents": [{
            "role": "user",
            "parts": [
                {"text": instruction},
                {"inlineData": {
                    "mimeType": mime_type.filter(|mime| !mime.is_empty()).unwrap_or("audio/wav"),
                    "data": audio_base64,
                }},
            ],
        }],
    })
}

/// Legacy `extractText`: the text parts of the first candidate, joined and
/// trimmed.
pub(crate) fn transcript_text(data: &serde_json::Value) -> String {
    data["candidates"][0]["content"]["parts"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|part| part["text"].as_str())
        .collect::<String>()
        .trim()
        .to_owned()
}

#[cfg(test)]
mod media_tests {
    use super::*;

    // The legacy requests of vertexGenerateSpeech and vertexTranscribe and
    // their error messages, for the account bases adoption writes.
    #[test]
    fn media_requests_follow_the_legacy() {
        let cases: serde_json::Value =
            serde_json::from_str(include_str!("vertex_oracle.json")).expect("oracle");
        let mut checked = 0;
        for case in cases["cases"]
            .as_array()
            .expect("cases")
            .iter()
            .filter(|case| case["kind"] == "media")
        {
            let name = case["name"].as_str().expect("name");
            let credentials = &case["credentials"];
            let api_key = credentials["apiKey"].as_str().expect("key");
            let express = google_service_account::is_express_api_key(api_key);
            let (base, key) = if express {
                (EXPRESS_GEMINI_BASE_URL.to_owned(), api_key.to_owned())
            } else {
                let file: serde_json::Value = serde_json::from_str(api_key).expect("key file");
                let Some(project) = file["project_id"].as_str() else {
                    // The legacy media path reads the key file's project only;
                    // adoption refuses a key file without one and no project.
                    assert_eq!(case["error"], MEDIA_NO_CREDENTIAL, "{name}");
                    continue;
                };
                let region = credentials["providerSpecificData"]["region"]
                    .as_str()
                    .unwrap_or(DEFAULT_REGION);
                (gemini_base_url(project, region), "ya29.minted".to_owned())
            };
            let options = &case["options"];
            let model = options["model"].as_str().expect("model");
            let (url, headers) = media_request(
                &reqwest::Url::parse(&base).expect("base"),
                &key,
                express,
                model,
                "generateContent",
            )
            .expect("request");
            let sent = &case["sent"];
            assert_eq!(url, sent["url"].as_str().expect("url"), "{name}");
            let mut legacy_headers: Vec<(String, String)> = sent["headers"]
                .as_object()
                .expect("headers")
                .iter()
                .map(|(name, value)| {
                    (
                        name.to_ascii_lowercase(),
                        value.as_str().unwrap_or_default().to_owned(),
                    )
                })
                .collect();
            let mut native_headers: Vec<(String, String)> = headers
                .into_iter()
                .map(|(name, value)| (name.to_owned(), value))
                .collect();
            // The oracle's header object carries no order.
            legacy_headers.sort();
            native_headers.sort();
            assert_eq!(native_headers, legacy_headers, "{name}");
            let body = if case["media"] == "speech" {
                speech_body(&options["input"], options.get("voice"))
            } else {
                transcription_body(
                    options["audioBase64"].as_str().expect("audio"),
                    options["mimeType"].as_str(),
                    options["prompt"].as_str(),
                    options["language"].as_str(),
                )
            };
            assert_eq!(body, sent["body"], "{name}");
            let upstream = &case["upstream"];
            let status = upstream["status"].as_u64().expect("status") as u16;
            let answer = match &upstream["body"] {
                serde_json::Value::String(text) => text.clone().into_bytes(),
                value => value.to_string().into_bytes(),
            };
            if !(200..300).contains(&status) {
                assert_eq!(
                    media_error_message(status, &answer),
                    case["error"].as_str().expect("error"),
                    "{name}"
                );
            } else if case["media"] == "transcribe" {
                assert_eq!(transcript_text(&upstream["body"]), case["value"], "{name}");
            }
            checked += 1;
        }
        assert_eq!(checked, 11);
    }
}
