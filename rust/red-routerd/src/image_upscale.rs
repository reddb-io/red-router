//! Image upscaling (legacy `/v1/images/upscale` route and
//! `handleImageUpscale`): the `stability-upscale` and `topaz-upscale`
//! formats on Stability AI and Topaz Labs media-only accounts.
//!
//! The route keeps the legacy checks in order (the body, the
//! `v1ImageUpscaleSchema` validation, the key policy under the `images`
//! category, the model, its provider entry, the source image, the model's
//! prompt, the credentials) and the account is chosen among those the key's
//! connection grants allow, like `getProviderCredentialsWithQuotaPreflight`
//! with the key's `allowedConnections`: none is the legacy 400 and every
//! one cooling down the rate-limited 429. Adobe Firefly upscaling drives a
//! pasted `firefly.adobe.com` web session, so it finds no credentials.
//!
//! The handlers are written against a small [`Transport`], so the legacy
//! handlers' requests and answers replay exactly in the unit tests (oracle
//! `image-upscale`). Over HTTP every provider call goes through the
//! SSRF-checked direct client, and a source image named by URL is fetched
//! like `fetchUntrustedRemoteImage`: never from a private or loopback host,
//! at most three redirects and 20 MiB. A finished upscale is charged as one
//! image under native usage accounting (legacy `calculateModalCost("image")`
//! with `n: 1`).
use super::*;

#[path = "image_edit_fal.rs"]
pub(super) mod fal_edit;

const UPSCALE_CATEGORY: &str = "images";
const UPSCALE_FALLBACK: &str = "Image upscale provider error";
const INVALID_BODY: &str = "Invalid request body. Send JSON or multipart/form-data with an image.";
/// Legacy `MAX_UPSCALE_SOURCE_BYTES` and the remote image limit.
const MAX_SOURCE_BYTES: usize = 20 * 1024 * 1024;
/// Topaz's largest output edge.
const MAX_OUTPUT_EDGE: f64 = 16_000.0;
/// The most bytes of a provider answer read (Stability answers base64 JSON).
const MAX_UPSCALE_ANSWER: usize = 64 * 1024 * 1024;
const PROVIDER_TIMEOUT: Duration = Duration::from_secs(300);
/// Legacy `DEFAULT_TIMEOUT_MS` and `DEFAULT_MAX_REDIRECTS` of the remote
/// image fetch.
const REMOTE_TIMEOUT: Duration = Duration::from_secs(15);
const REMOTE_REDIRECTS: usize = 3;
/// Stability's creative job polling.
const STABILITY_POLL: Duration = Duration::from_secs(3);
const STABILITY_TIMEOUT_MS: f64 = 300_000.0;
const OUTPUT_FORMATS: [&str; 3] = ["png", "jpeg", "webp"];

/// The legacy `UPSCALE_PROVIDERS` registry: each provider, its alias and its
/// models with whether the model requires a prompt, in declaration order.
type Entry = (&'static str, bool);
const REGISTRY: [(&str, Option<&str>, &[Entry]); 3] = [
    (
        "adobe-firefly",
        Some("firefly"),
        &[
            ("topaz", false),
            ("topaz-standard", false),
            ("topaz-bloom", false),
        ],
    ),
    (
        "stability-ai",
        None,
        &[("fast", false), ("conservative", true), ("creative", true)],
    ),
    ("topaz", None, &[("topaz-enhance", false)]),
];

/// The providers served natively; Adobe Firefly (a web session) finds no
/// credentials.
const SERVED: [&str; 2] = ["stability-ai", "topaz"];

/// Legacy `parseUpscaleModel` (`parseModelFromRegistry`): a provider id or
/// alias prefix, otherwise a bare registry model; an unsafe id parses to
/// nothing.
fn parse_upscale_model(model: &str) -> (Option<&'static str>, Option<&str>) {
    if unsafe_model_id(model) {
        return (None, None);
    }
    for (id, alias, _) in REGISTRY {
        for prefix in std::iter::once(id).chain(alias) {
            if let Some(rest) = model
                .strip_prefix(prefix)
                .and_then(|rest| rest.strip_prefix('/'))
            {
                return (Some(id), Some(rest));
            }
        }
    }
    let provider = REGISTRY
        .iter()
        .find(|(_, _, models)| models.iter().any(|(id, _)| *id == model))
        .map(|(id, _, _)| *id);
    (provider, Some(model))
}

/// Zod `v1ImageUpscaleSchema`: the validated body (model and prompt
/// trimmed), or nothing for any failure (the legacy `Invalid request`).
fn validated(body: &Value) -> Option<Map<String, Value>> {
    let mut object = body.as_object()?.clone();
    let model = crate::audio_speech::model_id(object.get("model"))?.to_owned();
    object.insert("model".to_owned(), Value::from(model));
    let prompt = match object.get("prompt") {
        None => None,
        Some(Value::String(prompt)) => {
            let prompt = crate::audio_speech::js_trim(prompt);
            if prompt.is_empty() {
                return None;
            }
            Some(prompt.to_owned())
        }
        Some(_) => return None,
    };
    if let Some(prompt) = prompt {
        object.insert("prompt".to_owned(), Value::from(prompt));
    }
    for key in ["factor", "creativity"] {
        if object
            .get(key)
            .is_some_and(|value| !value.is_number() && !value.is_string())
        {
            return None;
        }
    }
    match object.get("response_format") {
        None => {}
        Some(Value::String(format)) if matches!(format.as_str(), "url" | "b64_json") => {}
        Some(_) => return None,
    }
    Some(object)
}

/// Legacy `readUpscaleBody` for a multipart form: each entry in order, a
/// later one of the same name replacing an earlier one; a non-empty file
/// becomes a data URL (its type when an image, else PNG).
fn form_body(form: &crate::audio_transcription::Form) -> Map<String, Value> {
    use base64::Engine as _;
    let mut body = Map::new();
    for (name, entry) in form.entries() {
        match entry {
            Ok(text) => {
                body.insert(name.to_owned(), Value::from(text));
            }
            Err(file) if file.bytes().is_empty() => {}
            Err(file) => {
                let mime = file
                    .content_type()
                    .map(str::to_ascii_lowercase)
                    .filter(|mime| mime.starts_with("image/"))
                    .unwrap_or_else(|| "image/png".to_owned());
                let encoded = base64::engine::general_purpose::STANDARD.encode(file.bytes());
                body.insert(
                    name.to_owned(),
                    Value::from(format!("data:{mime};base64,{encoded}")),
                );
            }
        }
    }
    body
}

/// `POST /v1/images/upscale` (legacy `postHandler`).
pub(crate) async fn upscale(state: ProxyState, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let headers = parts.headers;
    let (control, policies) = match client_policies(&state).await {
        Ok(found) => found,
        Err(reason) => return policies_unavailable(reason),
    };
    let clients = policies.as_deref().unwrap_or(state.clients.as_ref());
    let Some(policy) = clients.authenticate(&headers, ProviderProtocol::OpenAi) else {
        return crate::error(StatusCode::UNAUTHORIZED, "Invalid API key");
    };
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    let multipart = content_type.contains("multipart/form-data");
    let configured = control.max_body_size_bytes().await;
    let limit = if multipart {
        crate::body_limits::upload_limit(configured)
    } else {
        crate::body_limits::request_body_limit("/v1/images/upscale", configured)
    };
    let Ok(bytes) = to_bytes(body, limit).await else {
        return crate::error(StatusCode::PAYLOAD_TOO_LARGE, "Request body too large");
    };
    if let Some(blocked) = injection_guard(&state, &bytes).await {
        return blocked;
    }
    let raw = if multipart {
        crate::audio_transcription::boundary(&content_type)
            .and_then(|boundary| crate::audio_transcription::parse_form(&bytes, &boundary).ok())
            .map(|form| Value::Object(form_body(&form)))
    } else {
        serde_json::from_slice::<Value>(&bytes)
            .ok()
            .filter(Value::is_object)
    };
    drop(bytes);
    let Some(raw) = raw else {
        return fail(400, INVALID_BODY);
    };
    let Some(body) = validated(&raw) else {
        return fail(400, "Invalid request");
    };
    drop(raw);
    let model = body
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    if let Some(refusal) = admit_category(&control, policy, Some(&model), UPSCALE_CATEGORY).await {
        return refusal;
    }
    let (Some(provider), Some(routed)) = parse_upscale_model(&model) else {
        return invalid_model(&model);
    };
    if routed.is_empty() {
        return invalid_model(&model);
    }
    let routed = routed.to_owned();
    let models = REGISTRY
        .iter()
        .find(|(id, _, _)| *id == provider)
        .map_or(&[][..], |(_, _, models)| *models);
    let Some((_, prompt_required)) = models.iter().find(|(id, _)| *id == routed) else {
        let available: Vec<&str> = models.iter().map(|(id, _)| *id).collect();
        return fail(
            400,
            &format!(
                "Unsupported upscale model for {provider}: {routed}. Available: {}.",
                available.join(", ")
            ),
        );
    };
    if extract_source(&body).is_none() {
        return fail(
            400,
            "A source image is required for upscaling. Send \"image\" or \"image_url\" (data URL, http(s) URL, or a multipart file part).",
        );
    }
    if *prompt_required && !body.get("prompt").is_some_and(Value::is_string) {
        return fail(
            400,
            &format!("Upscale model {provider}/{routed} requires a prompt describing the image."),
        );
    }
    // Legacy getProviderCredentialsWithQuotaPreflight with the key's
    // connections: none is the 400, every one cooling down the 429.
    let lookup = if SERVED.contains(&provider) {
        let tenant = policy
            .identity()
            .map_or("red", |identity| identity.tenant_id.as_ref());
        match control
            .media_account_lookup(tenant, provider, |id| policy.provider_allowed(Some(id)))
            .await
        {
            Ok(lookup) => lookup,
            Err(reason) => return crate::error(StatusCode::SERVICE_UNAVAILABLE, reason),
        }
    } else {
        MediaLookup::Missing
    };
    let account = match lookup {
        MediaLookup::Ready(account) => account,
        MediaLookup::RateLimited(until) => {
            return crate::control_plane::web_fetch::rate_limited(provider, until)
        }
        MediaLookup::Missing => {
            return fail(
                400,
                &format!("No credentials for upscale provider: {provider}"),
            )
        }
    };
    let usage = match begin_usage(
        &state,
        &control,
        policy,
        (&headers, &Value::Object(body.clone())),
        (provider, &routed),
        crate::native_usage::UsageKind::Image,
    )
    .await
    {
        Ok(usage) => usage,
        Err(refusal) => return *refusal,
    };
    let mut transport = Http {
        allow_private: account.allow_private,
    };
    let upscaled = run(
        provider,
        &routed,
        &mut transport,
        &account.base_url,
        account.api_key.as_str(),
        &body,
    )
    .await;
    let upscaled = match upscaled {
        Ok(upscaled) => upscaled,
        Err((status, message)) => {
            return (
                StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY),
                Json(crate::upstream_error_payload::from_text(
                    &message,
                    UPSCALE_FALLBACK,
                )),
            )
                .into_response()
        }
    };
    if let Some(attempt) = usage {
        let recorded = control
            .record_native_unit_usage(
                &attempt.event_id,
                &attempt.identity,
                NativeUnitUsageRecord {
                    kind: crate::native_usage::UsageKind::Image,
                    provider,
                    model: &routed,
                    units: 1,
                    price: attempt.price.as_ref(),
                    attribution: &attempt.attribution,
                },
            )
            .await;
        if recorded.is_err() {
            return crate::error(
                StatusCode::SERVICE_UNAVAILABLE,
                "Usage accounting unavailable",
            );
        }
    }
    let created = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs());
    Json(json!({
        "created": created,
        "data": upscaled.data,
        "upscale": upscaled.meta,
    }))
    .into_response()
}

fn invalid_model(model: &str) -> Response {
    fail(
        400,
        &format!(
            "Invalid upscale model: {model}. Use format: provider/model (e.g. adobe-firefly/topaz-bloom)."
        ),
    )
}

/// A finished upscale: the image entries and the legacy `upscale` metadata.
struct Upscaled {
    data: Vec<Value>,
    meta: Value,
}

type Outcome = Result<Upscaled, (u16, String)>;

/// One multipart field a provider request carries.
#[derive(Clone, Debug)]
enum Part {
    Text(String),
    File { mime: String, bytes: Vec<u8> },
}

/// One request a handler sends.
#[derive(Clone, Debug)]
struct Call {
    method: reqwest::Method,
    url: String,
    headers: Vec<(&'static str, String)>,
    form: Option<Vec<(&'static str, Part)>>,
    /// A JSON request body.
    json: Option<String>,
    /// A caller-supplied source image: never fetched from a private or
    /// loopback host, nor followed through a redirect.
    untrusted: bool,
}

impl Call {
    fn get(url: String, headers: Vec<(&'static str, String)>) -> Self {
        Self {
            method: reqwest::Method::GET,
            url,
            headers,
            form: None,
            json: None,
            untrusted: false,
        }
    }

    fn post(
        url: String,
        headers: Vec<(&'static str, String)>,
        form: Vec<(&'static str, Part)>,
    ) -> Self {
        Self {
            method: reqwest::Method::POST,
            url,
            headers,
            form: Some(form),
            json: None,
            untrusted: false,
        }
    }

    fn post_json(url: String, headers: Vec<(&'static str, String)>, body: String) -> Self {
        Self {
            method: reqwest::Method::POST,
            url,
            headers,
            form: None,
            json: Some(body),
            untrusted: false,
        }
    }

    fn source(url: String) -> Self {
        Self {
            untrusted: true,
            ..Self::get(url, Vec::new())
        }
    }
}

/// A provider's answer.
struct Reply {
    status: u16,
    content_type: Option<String>,
    location: Option<String>,
    body: Vec<u8>,
}

impl Reply {
    fn ok(&self) -> bool {
        (200..300).contains(&self.status)
    }

    fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    /// `await response.json().catch(() => ({}))` read as an object.
    fn object(&self) -> Map<String, Value> {
        match serde_json::from_slice::<Value>(&self.body) {
            Ok(Value::Object(object)) => object,
            _ => Map::new(),
        }
    }
}

/// Why a request got no answer: the thrown error's message.
type Thrown = String;

trait Transport {
    async fn send(&mut self, call: Call) -> Result<Reply, Thrown>;
    async fn sleep(&mut self, duration: Duration);
}

/// The HTTP transport: a direct client pinned to each host's checked
/// addresses.
struct Http {
    allow_private: bool,
}

/// The multipart body of a provider request (`FormData` as fetch sends it).
fn multipart(form: Vec<(&'static str, Part)>) -> (String, Vec<u8>) {
    let mut seed = [0_u8; 12];
    let _ = getrandom::fill(&mut seed);
    let boundary = format!("----redrouter{}", hex::encode(seed));
    let mut body = Vec::new();
    for (name, part) in form {
        body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
        match part {
            Part::Text(text) => {
                body.extend_from_slice(
                    format!("Content-Disposition: form-data; name=\"{name}\"\r\n\r\n").as_bytes(),
                );
                body.extend_from_slice(text.as_bytes());
            }
            Part::File { mime, bytes } => {
                body.extend_from_slice(
                    format!(
                        "Content-Disposition: form-data; name=\"{name}\"; filename=\"image\"\r\nContent-Type: {mime}\r\n\r\n"
                    )
                    .as_bytes(),
                );
                body.extend_from_slice(&bytes);
            }
        }
        body.extend_from_slice(b"\r\n");
    }
    body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    (format!("multipart/form-data; boundary={boundary}"), body)
}

impl Transport for Http {
    async fn send(&mut self, call: Call) -> Result<Reply, Thrown> {
        const FETCH_FAILED: &str = "fetch failed";
        let untrusted = call.untrusted;
        let url = reqwest::Url::parse(&call.url).map_err(|_| FETCH_FAILED.to_owned())?;
        let (allow_private, timeout, limit) = if call.untrusted {
            (false, REMOTE_TIMEOUT, MAX_SOURCE_BYTES)
        } else {
            (self.allow_private, PROVIDER_TIMEOUT, MAX_UPSCALE_ANSWER)
        };
        let blocked = "Remote image host could not be resolved (blocked)";
        if call.untrusted
            && !crate::control_plane::proxy_subscriptions::fetch_url_allowed(&url, false)
        {
            return Err(blocked.to_owned());
        }
        let Some(client) = crate::control_plane::search::direct_client(&url, allow_private).await
        else {
            return Err(if call.untrusted {
                blocked.to_owned()
            } else {
                FETCH_FAILED.to_owned()
            });
        };
        let mut request = client.request(call.method, url).timeout(timeout);
        for (name, value) in call.headers {
            request = request.header(name, value);
        }
        if let Some(body) = call.json {
            request = request.body(body);
        }
        if let Some(form) = call.form {
            let (content_type, body) = multipart(form);
            request = request
                .header(header::CONTENT_TYPE, content_type)
                .body(body);
        }
        let failure = |error: reqwest::Error| {
            if error.is_timeout() && untrusted {
                "The operation was aborted due to timeout".to_owned()
            } else {
                FETCH_FAILED.to_owned()
            }
        };
        let mut response = request.send().await.map_err(failure)?;
        let status = response.status().as_u16();
        let text_header = |name: header::HeaderName| {
            response
                .headers()
                .get(name)
                .and_then(|value| value.to_str().ok())
                .map(str::to_owned)
        };
        let content_type = text_header(header::CONTENT_TYPE);
        let location = text_header(header::LOCATION);
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(failure)? {
            if body.len().saturating_add(chunk.len()) > limit {
                return Err(if untrusted {
                    format!("Remote image exceeds {MAX_SOURCE_BYTES} byte limit")
                } else {
                    FETCH_FAILED.to_owned()
                });
            }
            body.extend_from_slice(&chunk);
        }
        Ok(Reply {
            status,
            content_type,
            location,
            body,
        })
    }

    async fn sleep(&mut self, duration: Duration) {
        tokio::time::sleep(duration).await;
    }
}

async fn run<T: Transport>(
    provider: &str,
    model: &str,
    transport: &mut T,
    base_url: &str,
    key: &str,
    body: &Map<String, Value>,
) -> Outcome {
    let base = base_url.strip_suffix('/').unwrap_or(base_url);
    match provider {
        "stability-ai" => stability(transport, base, key, model, body).await,
        "topaz" => topaz(transport, base, key, model, body).await,
        _ => Err((
            400,
            format!("Upscale provider {provider} is not served by the native router"),
        )),
    }
}

/// The caught error of a handler: `Image upscale provider error: <message>`.
fn provider_error(message: &str) -> (u16, String) {
    (
        502,
        format!(
            "{UPSCALE_FALLBACK}: {}",
            crate::error_sanitization::sanitize_error_message(message)
        ),
    )
}

/// A non-2xx provider answer: its text, else `HTTP <status>`.
fn answer_error(reply: &Reply) -> (u16, String) {
    let text = reply.text();
    let message = if text.is_empty() {
        format!("HTTP {}", reply.status)
    } else {
        text
    };
    (reply.status, message)
}

/// `value ?? fallback` over the request fields.
fn present(value: Option<&Value>) -> Option<&Value> {
    value.filter(|value| !value.is_null())
}

fn js_trim(text: &str) -> &str {
    crate::audio_speech::js_trim(text)
}

/// `String(value ?? "")`.
fn string_or_empty(value: Option<&Value>) -> String {
    present(value).map(js_string).unwrap_or_default()
}

/// `Number(String(value).replace("%", "").trim())`, or the number itself.
fn percent_number(value: &Value) -> f64 {
    match value {
        Value::Number(number) => number.as_f64().unwrap_or(f64::NAN),
        value => {
            let text = js_string(value).replacen('%', "", 1);
            js_text_number(js_trim(&text))
        }
    }
}

/// JavaScript `Math.round`.
fn js_round(value: f64) -> f64 {
    let floor = value.floor();
    if value - floor >= 0.5 {
        floor + 1.0
    } else {
        floor
    }
}

fn round2(value: f64) -> f64 {
    js_round(value * 100.0) / 100.0
}

/// `String(number)` for the values these handlers write.
fn number_text(value: f64) -> String {
    js_number_json(value)
}

/// A JSON number written like JavaScript (integers without a fraction).
fn number_value(value: f64) -> Value {
    serde_json::from_str(&js_number_json(value)).unwrap_or(Value::Null)
}

/// Legacy `normalizeOutputFormat`.
fn output_format(body: &Map<String, Value>) -> &'static str {
    let raw = string_or_empty(present(body.get("output_format")).or_else(|| body.get("format")));
    let raw = js_trim(&raw).to_lowercase();
    if raw == "jpg" {
        return "jpeg";
    }
    OUTPUT_FORMATS
        .into_iter()
        .find(|format| *format == raw)
        .unwrap_or("png")
}

/// Legacy `buildUpscaleImageEntry`.
fn image_entry(bytes: &[u8], content_type: &str, body: &Map<String, Value>) -> Value {
    use base64::Engine as _;
    if bytes.is_empty() {
        return json!({ "url": "" });
    }
    let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
    let wants_base64 = string_or_empty(body.get("response_format")).to_lowercase() == "b64_json";
    if wants_base64 {
        json!({ "b64_json": encoded })
    } else {
        json!({ "url": format!("data:{content_type};base64,{encoded}") })
    }
}

// ---- Source images (legacy `extractUpscaleSourceImage` and
// `resolveUpscaleImageSource`).

const SOURCE_KEYS: [&str; 14] = [
    "image_url",
    "imageUrl",
    "input_image",
    "source_image",
    "promptImage",
    "prompt_image",
    "image",
    "images",
    "image_urls",
    "imageUrls",
    "input_images",
    "reference_images",
    "referenceImages",
    "reference_image",
];

/// Legacy `firstImageCandidate`.
fn image_candidate(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::String(text) => {
            let trimmed = js_trim(text);
            (!matches!(trimmed, "" | "null" | "undefined")).then(|| trimmed.to_owned())
        }
        Value::Array(items) => items.iter().find_map(|item| image_candidate(Some(item))),
        Value::Object(object) => {
            if let Some(Value::String(_)) = object.get("url") {
                return image_candidate(object.get("url"));
            }
            match object.get("image_url") {
                Some(Value::String(_)) => return image_candidate(object.get("image_url")),
                Some(Value::Object(inner)) => return image_candidate(inner.get("url")),
                Some(Value::Array(_)) => return None,
                _ => {}
            }
            for key in ["b64_json", "base64"] {
                if let Some(Value::String(data)) = object.get(key) {
                    return Some(format!("data:image/png;base64,{data}"));
                }
            }
            None
        }
        _ => None,
    }
}

/// Legacy `extractUpscaleSourceImage`.
fn extract_source(body: &Map<String, Value>) -> Option<String> {
    let options = body.get("provider_options").and_then(Value::as_object);
    for key in SOURCE_KEYS {
        let found = image_candidate(body.get(key))
            .or_else(|| image_candidate(options.and_then(|options| options.get(key))));
        if found.is_some() {
            return found;
        }
    }
    for message in body.get("messages").and_then(Value::as_array)? {
        let Some(content) = message.get("content").and_then(Value::as_array) else {
            continue;
        };
        for part in content.iter().filter_map(Value::as_object) {
            if matches!(
                part.get("type").and_then(Value::as_str),
                Some("image_url" | "image")
            ) {
                let value = [part.get("image_url"), part.get("image"), part.get("url")]
                    .into_iter()
                    .flatten()
                    .find(|value| !value.is_null());
                if let Some(found) = image_candidate(value) {
                    return Some(found);
                }
            }
        }
    }
    None
}

/// Node's `Buffer.from(text, "base64")`: both alphabets, other characters
/// skipped, decoding stops at the first `=`.
fn lenient_base64(text: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len() / 4 * 3);
    let mut buffer = 0_u32;
    let mut bits = 0_u32;
    for byte in text.bytes() {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' => break,
            _ => continue,
        };
        buffer = (buffer << 6) | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buffer >> bits) & 0xff) as u8);
        }
    }
    out
}

fn js_space(character: char) -> bool {
    character.is_whitespace() || character == '\u{feff}'
}

/// The legacy data URL pattern
/// `^data:([^;,]+)?(?:;charset=[^;,]+)?;base64,([\s\S]+)$` (any case): the
/// declared type and the base64 text.
fn data_url(text: &str) -> Option<(Option<&str>, &str)> {
    let starts = |text: &str, prefix: &str| {
        text.get(..prefix.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
    };
    if !starts(text, "data:") {
        return None;
    }
    let rest = &text[5..];
    let end = rest.find([';', ',']).unwrap_or(rest.len());
    let declared = (end > 0).then(|| &rest[..end]);
    let mut rest = &rest[end..];
    if starts(rest, ";charset=") {
        let tail = &rest[9..];
        let end = tail.find([';', ',']).unwrap_or(tail.len());
        if end > 0 {
            rest = &tail[end..];
        }
    }
    if !starts(rest, ";base64,") {
        return None;
    }
    let data = &rest[8..];
    (!data.is_empty()).then_some((declared, data))
}

/// A resolved source image.
struct Source {
    bytes: Vec<u8>,
    content_type: String,
}

fn checked_source(bytes: &[u8]) -> Result<(), Thrown> {
    if bytes.is_empty() {
        return Err("Source image decoded to empty bytes".to_owned());
    }
    if bytes.len() > MAX_SOURCE_BYTES {
        return Err(format!(
            "Source image too large ({} bytes; max {MAX_SOURCE_BYTES})",
            bytes.len()
        ));
    }
    Ok(())
}

/// Legacy `resolveUpscaleImageSource`.
async fn resolve_source<T: Transport>(transport: &mut T, source: &str) -> Result<Source, Thrown> {
    let trimmed = js_trim(source);
    if trimmed.is_empty() {
        return Err("Invalid image source".to_owned());
    }
    if let Some((declared, data)) = data_url(trimmed) {
        let content_type = js_trim(declared.unwrap_or("image/png")).to_lowercase();
        let cleaned: String = data.chars().filter(|c| !js_space(*c)).collect();
        let bytes = lenient_base64(&cleaned);
        checked_source(&bytes)?;
        let content_type = if content_type.starts_with("image/") {
            content_type
        } else {
            "image/png".to_owned()
        };
        return Ok(Source {
            bytes,
            content_type,
        });
    }
    let lower = trimmed.get(..8).unwrap_or(trimmed).to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        let (bytes, declared) = remote_image(transport, trimmed).await?;
        checked_source(&bytes)?;
        let declared = declared
            .split(';')
            .next()
            .map(js_trim)
            .unwrap_or_default()
            .to_lowercase();
        let content_type = if declared.starts_with("image/") {
            declared
        } else {
            sniff_mime(&bytes).to_owned()
        };
        return Ok(Source {
            bytes,
            content_type,
        });
    }
    let cleaned: String = trimmed.chars().filter(|c| !js_space(*c)).collect();
    let bytes = lenient_base64(&cleaned);
    checked_source(&bytes)?;
    let content_type = sniff_mime(&bytes).to_owned();
    Ok(Source {
        bytes,
        content_type,
    })
}

/// Legacy `fetchUntrustedRemoteImage`: a public host at every hop, at most
/// three redirects, the bytes and the declared type.
async fn remote_image<T: Transport>(
    transport: &mut T,
    url: &str,
) -> Result<(Vec<u8>, String), Thrown> {
    let mut current = reqwest::Url::parse(url).map_err(|_| "Invalid URL".to_owned())?;
    for redirects in 0..=REMOTE_REDIRECTS {
        let reply = transport.send(Call::source(current.to_string())).await?;
        if (300..400).contains(&reply.status) {
            let Some(location) = reply.location.as_deref() else {
                return Err(format!(
                    "Remote image redirect missing Location header ({})",
                    reply.status
                ));
            };
            if redirects >= REMOTE_REDIRECTS {
                break;
            }
            current = current
                .join(location)
                .map_err(|_| "Invalid URL".to_owned())?;
            continue;
        }
        if !reply.ok() {
            return Err(format!("Remote image fetch error {}", reply.status));
        }
        let declared = reply
            .content_type
            .clone()
            .unwrap_or_else(|| "application/octet-stream".to_owned());
        return Ok((reply.body, declared));
    }
    Err(format!(
        "Remote image exceeded {REMOTE_REDIRECTS} redirect limit"
    ))
}

/// Node's `buffer.toString("ascii", start, end)` (the high bit cleared)
/// compared with `expected`.
fn ascii_is(bytes: &[u8], start: usize, expected: &str) -> bool {
    let end = start + expected.len();
    bytes.get(start..end).is_some_and(|slice| {
        slice
            .iter()
            .zip(expected.bytes())
            .all(|(byte, wanted)| byte & 0x7f == wanted)
    })
}

/// Legacy `sniffImageMime`.
fn sniff_mime(bytes: &[u8]) -> &'static str {
    if bytes.len() >= 3 && bytes[..3] == [0xff, 0xd8, 0xff] {
        "image/jpeg"
    } else if bytes.len() >= 8 && bytes[0] == 0x89 && ascii_is(bytes, 1, "PNG") {
        "image/png"
    } else if bytes.len() >= 6 && ascii_is(bytes, 0, "GIF") {
        "image/gif"
    } else if bytes.len() >= 12 && ascii_is(bytes, 0, "RIFF") && ascii_is(bytes, 8, "WEBP") {
        "image/webp"
    } else if bytes.len() >= 2 && ascii_is(bytes, 0, "BM") {
        "image/bmp"
    } else {
        "image/png"
    }
}

fn u16_le(bytes: &[u8], at: usize) -> Option<f64> {
    let slice = bytes.get(at..at + 2)?;
    Some(f64::from(u16::from_le_bytes([slice[0], slice[1]])))
}

fn u16_be(bytes: &[u8], at: usize) -> Option<f64> {
    let slice = bytes.get(at..at + 2)?;
    Some(f64::from(u16::from_be_bytes([slice[0], slice[1]])))
}

fn u32_be(bytes: &[u8], at: usize) -> Option<f64> {
    let slice = bytes.get(at..at + 4)?;
    Some(f64::from(u32::from_be_bytes([
        slice[0], slice[1], slice[2], slice[3],
    ])))
}

fn u32_le(bytes: &[u8], at: usize) -> Option<u32> {
    let slice = bytes.get(at..at + 4)?;
    Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn i32_le(bytes: &[u8], at: usize) -> Option<f64> {
    let slice = bytes.get(at..at + 4)?;
    Some(f64::from(i32::from_le_bytes([
        slice[0], slice[1], slice[2], slice[3],
    ])))
}

fn u24_le(bytes: &[u8], at: usize) -> Option<f64> {
    let slice = bytes.get(at..at + 3)?;
    Some(f64::from(
        u32::from(slice[0]) | (u32::from(slice[1]) << 8) | (u32::from(slice[2]) << 16),
    ))
}

/// Legacy `readImageDimensions` (a read past the end is no dimensions).
fn image_dimensions(bytes: &[u8]) -> Option<(f64, f64)> {
    if bytes.len() >= 24 && bytes[0] == 0x89 && ascii_is(bytes, 1, "PNG") {
        return Some((u32_be(bytes, 16)?, u32_be(bytes, 20)?));
    }
    if bytes.len() >= 6 && ascii_is(bytes, 0, "GIF") {
        return Some((u16_le(bytes, 6)?, u16_le(bytes, 8)?));
    }
    if bytes.len() >= 26 && ascii_is(bytes, 0, "BM") {
        return Some((i32_le(bytes, 18)?, i32_le(bytes, 22)?.abs()));
    }
    if bytes.len() >= 30 && ascii_is(bytes, 0, "RIFF") && ascii_is(bytes, 8, "WEBP") {
        return webp_dimensions(bytes);
    }
    if bytes.len() >= 4 && bytes[0] == 0xff && bytes[1] == 0xd8 {
        return jpeg_dimensions(bytes);
    }
    None
}

fn webp_dimensions(bytes: &[u8]) -> Option<(f64, f64)> {
    if ascii_is(bytes, 12, "VP8 ") {
        let width = u16_le(bytes, 26)? as u32 & 0x3fff;
        let height = u16_le(bytes, 28)? as u32 & 0x3fff;
        return Some((f64::from(width), f64::from(height)));
    }
    if ascii_is(bytes, 12, "VP8L") {
        let bits = u32_le(bytes, 21)?;
        return Some((
            f64::from((bits & 0x3fff) + 1),
            f64::from(((bits >> 14) & 0x3fff) + 1),
        ));
    }
    if ascii_is(bytes, 12, "VP8X") {
        return Some((1.0 + u24_le(bytes, 24)?, 1.0 + u24_le(bytes, 27)?));
    }
    None
}

fn jpeg_dimensions(bytes: &[u8]) -> Option<(f64, f64)> {
    let mut offset = 2_usize;
    while offset + 9 < bytes.len() {
        if bytes[offset] != 0xff {
            offset += 1;
            continue;
        }
        let marker = bytes[offset + 1];
        if marker == 0xd8 || marker == 0x01 || (0xd0..=0xd7).contains(&marker) {
            offset += 2;
            continue;
        }
        let length = u16_be(bytes, offset + 2)?;
        let start_of_frame =
            (0xc0..=0xcf).contains(&marker) && !matches!(marker, 0xc4 | 0xc8 | 0xcc);
        if start_of_frame {
            return Some((u16_be(bytes, offset + 7)?, u16_be(bytes, offset + 5)?));
        }
        if length <= 0.0 {
            return None;
        }
        offset += 2 + length as usize;
    }
    None
}

// ---- Stability AI (legacy `handleStabilityImageUpscale`).

fn stability_endpoint(model: &str) -> Option<&'static str> {
    match model {
        "fast" => Some("/v2beta/stable-image/upscale/fast"),
        "conservative" => Some("/v2beta/stable-image/upscale/conservative"),
        "creative" => Some("/v2beta/stable-image/upscale/creative"),
        _ => None,
    }
}

/// Legacy `CREATIVITY_RANGES`: the minimum, maximum and fallback.
fn creativity_range(model: &str) -> Option<(f64, f64, f64)> {
    match model {
        "conservative" => Some((0.2, 0.5, 0.35)),
        "creative" => Some((0.0, 0.35, 0.3)),
        _ => None,
    }
}

/// Legacy `mapCreativity`.
fn stability_creativity(body: &Map<String, Value>, (min, max, fallback): (f64, f64, f64)) -> f64 {
    let raw = present(body.get("creativity"))
        .or_else(|| present(body.get("creativity_percent")))
        .or_else(|| present(body.get("creativityPercent")));
    let Some(raw) = raw else {
        return fallback;
    };
    if js_trim(&js_string(raw)).is_empty() {
        return fallback;
    }
    let value = percent_number(raw);
    if !value.is_finite() {
        return fallback;
    }
    if value > 0.0 && value < 1.0 {
        return round2(value.clamp(min, max));
    }
    let percent = value.clamp(0.0, 100.0);
    round2(min + ((max - min) * percent) / 100.0)
}

/// Legacy `normalizePositiveNumber(body.timeout_ms, ...)`.
fn positive_number(value: Option<&Value>, fallback: f64) -> f64 {
    let value = js_number(value);
    if value.is_finite() && value > 0.0 {
        value
    } else {
        fallback
    }
}

async fn stability<T: Transport>(
    transport: &mut T,
    base: &str,
    key: &str,
    model: &str,
    body: &Map<String, Value>,
) -> Outcome {
    let Some(endpoint) = stability_endpoint(model) else {
        return Err((
            400,
            format!("Unsupported Stability AI upscale model: {model}. Use fast, conservative or creative."),
        ));
    };
    if key.is_empty() {
        return Err((401, "Missing Stability AI API key".to_owned()));
    }
    let Some(source) = extract_source(body) else {
        return Err((
            400,
            format!("Stability AI upscale model {model} requires a source image"),
        ));
    };
    let prompt = match body.get("prompt") {
        Some(Value::String(prompt)) => js_trim(prompt).to_owned(),
        _ => String::new(),
    };
    if creativity_range(model).is_some() && prompt.is_empty() {
        return Err((
            400,
            format!("Stability AI \"{model}\" upscale requires a prompt describing the image. Use the \"fast\" model for a prompt-free 4x upscale."),
        ));
    }
    let format = output_format(body);
    let creativity = creativity_range(model).map(|range| stability_creativity(body, range));
    let headers = || {
        vec![
            ("accept", "application/json".to_owned()),
            ("authorization", format!("Bearer {key}")),
        ]
    };
    let image = resolve_source(transport, &source)
        .await
        .map_err(|message| provider_error(&message))?;
    let mut form = vec![
        (
            "image",
            Part::File {
                mime: image.content_type,
                bytes: image.bytes,
            },
        ),
        ("output_format", Part::Text(format.to_owned())),
    ];
    if !prompt.is_empty() {
        form.push(("prompt", Part::Text(prompt)));
    }
    if let Some(Value::String(negative)) = body.get("negative_prompt") {
        let negative = js_trim(negative);
        if !negative.is_empty() {
            form.push(("negative_prompt", Part::Text(negative.to_owned())));
        }
    }
    if let Some(creativity) = creativity {
        form.push(("creativity", Part::Text(number_text(creativity))));
    }
    if let Some(seed) = present(body.get("seed")) {
        let seed = js_string(seed);
        if !js_trim(&seed).is_empty() {
            form.push(("seed", Part::Text(seed)));
        }
    }
    if let Some(Value::String(style)) = body.get("style_preset") {
        let style = js_trim(style);
        if !style.is_empty() {
            form.push(("style_preset", Part::Text(style.to_owned())));
        }
    }
    let reply = transport
        .send(Call::post(format!("{base}{endpoint}"), headers(), form))
        .await
        .map_err(|message| provider_error(&message))?;
    if !reply.ok() {
        return Err(answer_error(&reply));
    }
    let mut payload = reply.object();
    let job = match payload.get("id") {
        Some(Value::String(id)) if model == "creative" && !id.is_empty() => Some(id.clone()),
        _ => None,
    };
    if let Some(id) = job {
        let timeout_ms = positive_number(body.get("timeout_ms"), STABILITY_TIMEOUT_MS);
        payload = stability_poll(transport, base, &id, timeout_ms, headers)
            .await
            .map_err(|message| provider_error(&message))?;
    }
    let finish = string_or_empty(payload.get("finish_reason")).to_uppercase();
    if finish == "CONTENT_FILTERED" {
        return Err((
            400,
            "Stability AI filtered the upscale result (CONTENT_FILTERED)".to_owned(),
        ));
    }
    let encoded = match payload.get("image") {
        Some(Value::String(image)) => image.as_str(),
        _ => "",
    };
    if encoded.is_empty() {
        return Err((502, "Stability AI upscale returned no image".to_owned()));
    }
    let bytes = lenient_base64(encoded);
    let mut meta = vec![
        ("provider".to_owned(), Value::from("stability-ai")),
        ("model".to_owned(), Value::from(model)),
        ("factor".to_owned(), Value::from(4)),
    ];
    if let Some(creativity) = creativity {
        meta.push(("creativity".to_owned(), number_value(creativity)));
    }
    if let Some(seed) = payload.get("seed") {
        meta.push(("seed".to_owned(), seed.clone()));
    }
    Ok(Upscaled {
        data: vec![image_entry(&bytes, &format!("image/{format}"), body)],
        meta: Value::Object(meta.into_iter().collect()),
    })
}

/// Legacy `pollStabilityResult`: a pending (202), throttled or failing
/// (5xx) answer polls again after three seconds until the deadline.
async fn stability_poll<T: Transport>(
    transport: &mut T,
    base: &str,
    id: &str,
    timeout_ms: f64,
    headers: impl Fn() -> Vec<(&'static str, String)>,
) -> Result<Map<String, Value>, Thrown> {
    let started = tokio::time::Instant::now();
    let url = format!(
        "{base}/v2beta/results/{}",
        utf8_percent_encode(id, super::super::files_api::URI_COMPONENT)
    );
    while (started.elapsed().as_millis() as f64) < timeout_ms {
        let reply = transport.send(Call::get(url.clone(), headers())).await?;
        if reply.status == 202 {
            transport.sleep(STABILITY_POLL).await;
            continue;
        }
        if !reply.ok() {
            if reply.status == 429 || reply.status >= 500 {
                transport.sleep(STABILITY_POLL).await;
                continue;
            }
            let text: String = reply.text().chars().take(300).collect();
            return Err(format!(
                "Stability AI upscale result failed ({}): {text}",
                reply.status
            ));
        }
        return Ok(reply.object());
    }
    Err("Stability AI creative upscale timed out".to_owned())
}

// ---- Topaz Labs (legacy `handleTopazImageUpscale`).

/// Legacy `normalizeFactor`: the nearer of 2 and 4.
fn topaz_factor(body: &Map<String, Value>) -> f64 {
    let raw = [
        "factor",
        "scale",
        "upscale_factor",
        "upscaleFactor",
        "upsampler_factor",
        "upsamplerFactor",
    ]
    .into_iter()
    .find_map(|key| present(body.get(key)));
    let value = match raw {
        Some(Value::Number(number)) => number.as_f64().unwrap_or(f64::NAN),
        raw => {
            let digits: String = string_or_empty(raw)
                .chars()
                .filter(|c| c.is_ascii_digit() || *c == '.')
                .collect();
            js_text_number(&digits)
        }
    };
    if !value.is_finite() || value <= 0.0 {
        return 2.0;
    }
    if (value - 4.0).abs() < (value - 2.0).abs() {
        4.0
    } else {
        2.0
    }
}

/// Legacy `parseExplicitSize`: `<width>x<height>` (or `×`), each capped.
fn explicit_size(value: Option<&Value>) -> Option<(f64, f64)> {
    let text = js_trim(value?.as_str()?);
    let digits = |text: &str| -> Option<(usize, f64)> {
        let end = text
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(text.len());
        (end > 0).then(|| (end, text[..end].parse::<f64>().unwrap_or(f64::INFINITY)))
    };
    let (end, width) = digits(text)?;
    let rest = text[end..].trim_start_matches(js_space);
    let rest = rest
        .strip_prefix(['x', 'X', '×'])?
        .trim_start_matches(js_space);
    let (end, height) = digits(rest)?;
    if end != rest.len()
        || !width.is_finite()
        || !height.is_finite()
        || width <= 0.0
        || height <= 0.0
    {
        return None;
    }
    Some((width.min(MAX_OUTPUT_EDGE), height.min(MAX_OUTPUT_EDGE)))
}

/// Legacy `scaleDimensions` with Topaz's largest edge.
fn scaled_dimensions(bytes: &[u8], factor: f64) -> Option<(f64, f64)> {
    let (width, height) = image_dimensions(bytes)?;
    if width <= 0.0 || height <= 0.0 {
        return None;
    }
    let factor = if factor.is_finite() && factor > 0.0 {
        factor
    } else {
        2.0
    };
    let scale = factor.min(MAX_OUTPUT_EDGE / width.max(height)).max(1.0);
    Some((
        js_round(width * scale).max(1.0),
        js_round(height * scale).max(1.0),
    ))
}

/// Legacy `appendUnitFloat`.
fn unit_float(
    form: &mut Vec<(&'static str, Part)>,
    key: &'static str,
    value: Option<&Value>,
    percent_aware: bool,
) {
    let Some(value) = present(value) else {
        return;
    };
    if js_trim(&js_string(value)).is_empty() {
        return;
    }
    let mut number = percent_number(value);
    if !number.is_finite() {
        return;
    }
    if percent_aware && number > 1.0 {
        number /= 100.0;
    }
    let rounded = round2(number.clamp(0.0, 1.0));
    form.push((key, Part::Text(number_text(rounded))));
}

/// Legacy `toBoolean`.
fn to_boolean(value: &Value) -> bool {
    match value {
        Value::Bool(value) => *value,
        value => matches!(
            js_trim(&js_string(value)).to_lowercase().as_str(),
            "true" | "1" | "yes" | "on"
        ),
    }
}

async fn topaz<T: Transport>(
    transport: &mut T,
    base: &str,
    key: &str,
    model: &str,
    body: &Map<String, Value>,
) -> Outcome {
    if key.is_empty() {
        return Err((401, "Missing Topaz Labs API key".to_owned()));
    }
    let Some(source) = extract_source(body) else {
        return Err((
            400,
            format!("Topaz Labs upscale model {model} requires a source image"),
        ));
    };
    let factor = topaz_factor(body);
    let format = output_format(body);
    let image = resolve_source(transport, &source)
        .await
        .map_err(|message| provider_error(&message))?;
    let explicit = explicit_size(present(body.get("size")).or_else(|| body.get("output_size")));
    let target = explicit.or_else(|| scaled_dimensions(&image.bytes, factor));
    let mut form = vec![
        (
            "image",
            Part::File {
                mime: image.content_type,
                bytes: image.bytes,
            },
        ),
        ("output_format", Part::Text(format.to_owned())),
    ];
    if let Some((width, height)) = target {
        form.push(("output_width", Part::Text(number_text(width))));
        form.push(("output_height", Part::Text(number_text(height))));
    }
    if let Some(Value::String(topaz_model)) = body.get("topaz_model") {
        let topaz_model = js_trim(topaz_model);
        if !topaz_model.is_empty() {
            form.push(("model", Part::Text(topaz_model.to_owned())));
        }
    }
    unit_float(&mut form, "sharpen", body.get("sharpen"), false);
    unit_float(&mut form, "denoise", body.get("denoise"), false);
    unit_float(
        &mut form,
        "fix_compression",
        body.get("fix_compression"),
        false,
    );
    if let Some(face) = present(body.get("face_enhancement")) {
        let enabled = to_boolean(face);
        form.push((
            "face_enhancement",
            Part::Text(if enabled { "true" } else { "false" }.to_owned()),
        ));
        if enabled {
            let creativity =
                present(body.get("creativity")).or_else(|| body.get("face_enhancement_creativity"));
            unit_float(&mut form, "face_enhancement_creativity", creativity, true);
            unit_float(
                &mut form,
                "face_enhancement_strength",
                body.get("face_enhancement_strength"),
                false,
            );
        }
    }
    let headers = vec![
        ("accept", format!("image/{format}")),
        ("x-api-key", key.to_owned()),
    ];
    let reply = transport
        .send(Call::post(
            format!("{base}/image/v1/enhance"),
            headers,
            form,
        ))
        .await
        .map_err(|message| provider_error(&message))?;
    if !reply.ok() {
        return Err(answer_error(&reply));
    }
    if reply.body.is_empty() {
        return Err((502, "Topaz Labs upscale returned an empty body".to_owned()));
    }
    let declared = reply
        .content_type
        .as_deref()
        .unwrap_or_default()
        .split(';')
        .next()
        .map(js_trim)
        .unwrap_or_default()
        .to_lowercase();
    let content_type = if declared.starts_with("image/") {
        declared
    } else {
        sniff_mime(&reply.body).to_owned()
    };
    let mut meta = vec![
        ("provider".to_owned(), Value::from("topaz")),
        ("model".to_owned(), Value::from(model)),
        ("factor".to_owned(), number_value(factor)),
    ];
    if let Some((width, height)) = target {
        meta.push(("width".to_owned(), number_value(width)));
        meta.push(("height".to_owned(), number_value(height)));
    }
    Ok(Upscaled {
        data: vec![image_entry(&reply.body, &content_type, body)],
        meta: Value::Object(meta.into_iter().collect()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{BTreeMap, VecDeque};

    /// A transport answering from the oracle's script and recording each
    /// request; a missing or failing answer is a failed fetch.
    struct Replay {
        script: VecDeque<Option<Reply>>,
        seen: Vec<Call>,
    }

    impl Transport for Replay {
        async fn send(&mut self, call: Call) -> Result<Reply, Thrown> {
            self.seen.push(call);
            self.script
                .pop_front()
                .flatten()
                .ok_or_else(|| "fetch failed".to_owned())
        }

        async fn sleep(&mut self, _: Duration) {}
    }

    fn reply(answer: &Value) -> Option<Reply> {
        use base64::Engine as _;
        if answer.get("throw").is_some() {
            return None;
        }
        let body = match (answer.get("base64"), answer.get("text")) {
            (Some(Value::String(data)), _) => base64::engine::general_purpose::STANDARD
                .decode(data)
                .unwrap(),
            (_, Some(Value::String(text))) => text.as_bytes().to_vec(),
            _ => Vec::new(),
        };
        let content_type = match answer.get("type") {
            Some(Value::Null) => None,
            Some(Value::String(kind)) => Some(kind.clone()),
            _ => Some("application/json".to_owned()),
        };
        Some(Reply {
            status: answer
                .get("status")
                .and_then(Value::as_u64)
                .map_or(200, |status| u16::try_from(status).unwrap()),
            content_type,
            location: None,
            body,
        })
    }

    fn recorded(call: &Call) -> Value {
        use base64::Engine as _;
        let headers: BTreeMap<&str, &str> = call
            .headers
            .iter()
            .map(|(name, value)| (*name, value.as_str()))
            .collect();
        let body = call.form.as_ref().map_or(Value::Null, |form| {
            let fields: Vec<Value> = form
                .iter()
                .map(|(name, part)| match part {
                    Part::Text(text) => json!([name, text]),
                    Part::File { mime, bytes } => json!([name, {
                        "type": mime,
                        "base64": base64::engine::general_purpose::STANDARD.encode(bytes),
                    }]),
                })
                .collect();
            json!({ "form": fields })
        });
        json!({
            "method": call.method.as_str(),
            "url": call.url,
            "headers": headers,
            "body": body,
        })
    }

    #[tokio::test]
    async fn upscale_handlers_replay_the_legacy_handlers() {
        let oracle: Value =
            serde_json::from_str(include_str!("image_upscale_oracle.json")).unwrap();
        for case in oracle["handlers"].as_array().unwrap() {
            let model = case["model"].as_str().unwrap();
            let mut body = Map::new();
            body.insert("model".to_owned(), Value::from(model));
            for (key, value) in case["body"].as_object().unwrap() {
                body.insert(key.clone(), value.clone());
            }
            let (Some(provider), Some(routed)) = parse_upscale_model(model) else {
                panic!("{model}");
            };
            let mut replay = Replay {
                script: case["responses"]
                    .as_array()
                    .map(|answers| answers.iter().map(reply).collect())
                    .unwrap_or_default(),
                seen: Vec::new(),
            };
            let base = crate::media_providers::default_base_url(provider).unwrap();
            let outcome = run(provider, routed, &mut replay, base, "secret", &body).await;
            let requests: Vec<Value> = replay.seen.iter().map(recorded).collect();
            assert_eq!(
                Value::Array(requests),
                case["requests"],
                "{model} {}",
                case["body"]
            );
            let result = match outcome {
                Ok(upscaled) => json!({
                    "success": true,
                    "data": {"created": "now", "data": upscaled.data, "upscale": upscaled.meta},
                }),
                Err((status, error)) => {
                    json!({"success": false, "status": status, "error": error})
                }
            };
            assert_eq!(result, case["result"], "{model} {}", case["body"]);
        }
    }

    #[test]
    fn upscale_bodies_validate_like_the_legacy_schema() {
        let oracle: Value =
            serde_json::from_str(include_str!("image_upscale_oracle.json")).unwrap();
        for case in oracle["schema"].as_array().unwrap() {
            let data = validated(&case["body"]).map(Value::Object);
            assert_eq!(data.is_some(), case["valid"] == true, "{case}");
            assert_eq!(data.unwrap_or(Value::Null), case["data"], "{case}");
        }
        for case in oracle["sources"].as_array().unwrap() {
            let source = extract_source(case["body"].as_object().unwrap());
            assert_eq!(
                source.map_or(Value::Null, Value::from),
                case["source"],
                "{case}"
            );
        }
        for case in oracle["models"].as_array().unwrap() {
            let (provider, model) = parse_upscale_model(case["model"].as_str().unwrap());
            assert_eq!(
                json!({"provider": provider, "model": model}),
                case["parsed"],
                "{case}"
            );
        }
    }

    #[test]
    fn sources_decode_like_node() {
        assert_eq!(lenient_base64("QQ==QUJD"), b"A");
        assert_eq!(lenient_base64("QUJD QUJD"), b"ABCABC");
        assert_eq!(lenient_base64("a-_b"), [0x6b_u8, 0xef, 0xdb]);
        assert_eq!(lenient_base64("Q"), b"");
        assert_eq!(
            data_url("DATA:image/PNG;Charset=x;BASE64,QUJD"),
            Some((Some("image/PNG"), "QUJD"))
        );
        assert_eq!(data_url("data:;base64,QQ"), Some((None, "QQ")));
        assert_eq!(data_url("data:image/png;base64,"), None);
        assert_eq!(data_url("data:image/png,QQ"), None);
        assert_eq!(explicit_size(Some(&json!(" 10 X 20 "))), Some((10.0, 20.0)));
        assert_eq!(explicit_size(Some(&json!("10x20px"))), None);
        assert_eq!(topaz_factor(&Map::new()), 2.0);
        assert_eq!(js_round(-2.5), -2.0);
        assert_eq!(round2(0.456), 0.46);
    }

    #[test]
    fn multipart_entries_become_the_legacy_body() {
        let raw = b"--b\r\nContent-Disposition: form-data; name=\"model\"\r\n\r\ntopaz/topaz-enhance\r\n--b\r\nContent-Disposition: form-data; name=\"image\"; filename=\"a.bin\"\r\nContent-Type: Application/Octet-Stream\r\n\r\nAB\r\n--b\r\nContent-Disposition: form-data; name=\"image\"; filename=\"e.png\"\r\nContent-Type: image/png\r\n\r\n\r\n--b\r\nContent-Disposition: form-data; name=\"factor\"\r\n\r\n4\r\n--b--\r\n";
        let form = crate::audio_transcription::parse_form(raw, "b").unwrap();
        assert_eq!(
            Value::Object(form_body(&form)),
            json!({
                "model": "topaz/topaz-enhance",
                "image": "data:image/png;base64,QUI=",
                "factor": "4",
            })
        );
    }
}
