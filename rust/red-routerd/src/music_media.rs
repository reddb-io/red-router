//! Music generation (legacy `/v1/music/generations` route and
//! `handleMusicGeneration`): the `kie-music`, `fal-ai-music`,
//! `minimax-music` and `comfyui` branches.
//!
//! KIE, fal and ComfyUI run on their media-only accounts; MiniMax, a chat
//! provider that also serves music, presents its account's key to the
//! music endpoint at its account's origin. The handlers share the video
//! module's [`Transport`], so the oracle `music-media` (the legacy handlers
//! recorded end to end against scripted provider answers) replays each request
//! and result. A finished generation is charged per requested audio second
//! under native usage accounting, the legacy `calculateModalCost("audio")`
//! with `Number(body.duration) || 0` seconds.
use super::*;

const MUSIC_CATEGORY: &str = "music";
const MUSIC_FALLBACK: &str = "Music generation provider error";
/// The legacy fallback when no callback URL is configured.
const KIE_CALLBACK_FALLBACK: &str = "https://omniroute.local/api/kie/callback";
const MINIMAX_ENDPOINT: &str = "https://api.minimax.io/v1/music_generation";
/// The regional deployment, the only host accepting `aigc_watermark`.
const MINIMAX_REGIONAL_HOST: &str = "api.minimaxi.com";
const MINIMAX_AUDIO_FORMATS: [&str; 3] = ["mp3", "wav", "pcm"];

/// The legacy `MUSIC_PROVIDERS` registry: each provider and its models, in
/// declaration order (the bare-model index keeps the first provider).
const REGISTRY: [(&str, &[&str]); 6] = [
    ("vertex", &["lyria-002"]),
    ("fal-ai", &["ace-step"]),
    ("kie", &["suno-v4.0", "suno-v3.5"]),
    ("udio", &["udio-default"]),
    (
        "minimax",
        &[
            "music-3.0",
            "music-2.6",
            "music-3.0-free",
            "music-2.6-free",
            "music-cover",
            "music-cover-free",
        ],
    ),
    ("comfyui", &["stable-audio-open", "musicgen-medium"]),
];

/// The providers served natively; Vertex Lyria (no native Vertex
/// credential) and Udio (a web-session cookie) find no credentials.
const SERVED: [&str; 4] = ["kie", "fal-ai", "minimax", "comfyui"];

/// Legacy `parseMusicModel` (`parseModelFromRegistry`): a provider prefix,
/// otherwise a bare registry model.
fn parse_music_model(model: &str) -> Option<(&'static str, &str)> {
    if unsafe_model_id(model) {
        return None;
    }
    for (id, _) in REGISTRY {
        if let Some(rest) = model
            .strip_prefix(id)
            .and_then(|rest| rest.strip_prefix('/'))
        {
            return Some((id, rest));
        }
    }
    REGISTRY
        .iter()
        .find(|(_, models)| models.contains(&model))
        .map(|(id, _)| (*id, model))
}

/// `POST /v1/music/generations` (legacy `postHandler`).
pub(crate) async fn generate(state: ProxyState, request: Request) -> Response {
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
    let limit = crate::body_limits::request_body_limit(
        "/v1/music/generations",
        control.max_body_size_bytes().await,
    );
    let Ok(bytes) = to_bytes(body, limit).await else {
        return crate::error(StatusCode::PAYLOAD_TOO_LARGE, "Request body too large");
    };
    if let Some(blocked) = injection_guard(&state, &bytes).await {
        return blocked;
    }
    let Ok(parsed) = serde_json::from_slice::<Value>(&bytes) else {
        return fail(400, "Invalid JSON body");
    };
    drop(bytes);
    let Some(input) = sync_input(&parsed) else {
        return fail(400, "Invalid request");
    };
    if input.prompt.is_none() {
        return fail(400, "Prompt is required");
    }
    if let Some(refusal) =
        admit_category(&control, policy, Some(&input.model), MUSIC_CATEGORY).await
    {
        return refusal;
    }
    let Some((provider, routed)) = parse_music_model(&input.model) else {
        return fail(
            400,
            &format!(
                "Invalid music model: {}. Use format: provider/model",
                input.model
            ),
        );
    };
    let routed = routed.to_owned();
    let account = if SERVED.contains(&provider) {
        let tenant = policy
            .identity()
            .map_or("red", |identity| identity.tenant_id.as_ref());
        match control.media_account(tenant, provider).await {
            Ok(account) => account,
            Err(reason) => return crate::error(StatusCode::SERVICE_UNAVAILABLE, reason),
        }
    } else {
        None
    };
    let Some(account) = account else {
        return fail(
            400,
            &format!("No credentials for music provider: {provider}"),
        );
    };
    let usage = match begin_usage(
        &state,
        &control,
        policy,
        (&headers, &parsed),
        (provider, &routed),
        crate::native_usage::UsageKind::Music,
    )
    .await
    {
        Ok(usage) => usage,
        Err(refusal) => return *refusal,
    };
    let mut transport = Http {
        allow_private: account.allow_private,
        pinned: None,
    };
    let base = if provider == "minimax" {
        minimax_endpoint(&account.base_url)
    } else {
        account.base_url.clone()
    };
    let generated = run(
        provider,
        &mut transport,
        &base,
        account.api_key.as_str(),
        &routed,
        &input,
    )
    .await;
    let generated = match generated {
        Ok(generated) => generated,
        Err((status, message)) => {
            return (
                StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY),
                Json(crate::upstream_error_payload::from_text(
                    &message,
                    MUSIC_FALLBACK,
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
                    kind: crate::native_usage::UsageKind::Music,
                    provider,
                    model: &routed,
                    units: charged_seconds(&input.body),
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
    // fal answers its own `created`; the others the current time.
    let created = match generated.created {
        Some(created) => serde_json::from_str(&js_number_json(created)).unwrap_or(Value::Null),
        None => Value::from(
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |elapsed| elapsed.as_secs()),
        ),
    };
    Json(json!({ "created": created, "data": generated.data })).into_response()
}

/// The music endpoint of a MiniMax account: `/v1/music_generation` at the
/// origin of its chat endpoint (the global or the regional deployment).
fn minimax_endpoint(upstream: &str) -> String {
    reqwest::Url::parse(upstream)
        .ok()
        .filter(|url| matches!(url.scheme(), "http" | "https"))
        .map_or_else(
            || MINIMAX_ENDPOINT.to_owned(),
            |url| format!("{}/v1/music_generation", url.origin().ascii_serialization()),
        )
}

async fn run<T: Transport>(
    provider: &str,
    transport: &mut T,
    base_url: &str,
    key: &str,
    model: &str,
    input: &SyncInput,
) -> Outcome {
    let base = base_url.strip_suffix('/').unwrap_or(base_url);
    match provider {
        "kie" => kie(transport, base, key, model, input).await,
        "fal-ai" => {
            fal_queue(
                transport,
                base,
                key,
                model.to_owned(),
                fal_stringify(&fal_music_body(&input.body)),
                FalKind::Music,
            )
            .await
        }
        "minimax" => minimax(transport, base, key, model, &input.body).await,
        "comfyui" => {
            let workflow = comfy_music_workflow(model, input, transport.seed());
            comfy_run(transport, base, workflow, "wav").await
        }
        _ => Err((
            400,
            format!("Music provider {provider} is not served by the native router"),
        )),
    }
}

/// A thrown error caught by a music handler: the error's `String()`,
/// sanitized (`sanitizeErrorMessage(err) || "Music provider error"`).
fn music_thrown(status: u16, message: &str) -> (u16, String) {
    let message = sanitized(message);
    if message.is_empty() {
        (status, "Music provider error".to_owned())
    } else {
        (status, message)
    }
}

// ---------------------------------------------------------------- Kie

/// Legacy `normalizeKieSunoModel`.
fn kie_suno_model(model: &str) -> &str {
    match model {
        "suno-v3.5" => "V3_5",
        "suno-v4.0" => "V4",
        other => other,
    }
}

/// Legacy `callbackUrlFromBaseUrl`: the callback path at a public base.
fn callback_from_base(base: Option<String>) -> Option<String> {
    let base = base?;
    if base.trim().is_empty() {
        return None;
    }
    let mut url = reqwest::Url::parse(&base).ok()?;
    url.set_path("/api/kie/callback");
    url.set_query(None);
    url.set_fragment(None);
    Some(url.to_string())
}

/// Legacy `getConfiguredKieCallbackUrl`.
fn configured_kie_callback() -> String {
    let explicit = ["KIE_CALLBACK_URL", "OMNIROUTE_KIE_CALLBACK_URL"]
        .into_iter()
        .filter_map(|name| std::env::var(name).ok())
        .map(|value| crate::audio_speech::js_trim(&value).to_owned())
        .find(|value| !value.is_empty());
    if let Some(explicit) = explicit {
        return explicit;
    }
    [
        "OMNIROUTE_PUBLIC_URL",
        "NEXT_PUBLIC_APP_URL",
        "APP_URL",
        "PUBLIC_URL",
    ]
    .into_iter()
    .find_map(|name| callback_from_base(std::env::var(name).ok()))
    .unwrap_or_else(|| KIE_CALLBACK_FALLBACK.to_owned())
}

/// Legacy `getKieCallbackUrl`: the request's `callBackUrl ?? callback_url ??
/// callbackUrl` when it is a non-blank string, otherwise the configured one.
fn kie_callback(body: &Map<String, Value>) -> String {
    let requested = ["callBackUrl", "callback_url", "callbackUrl"]
        .into_iter()
        .filter_map(|key| body.get(key))
        .find(|value| !value.is_null());
    match requested {
        Some(Value::String(url)) if !crate::audio_speech::js_trim(url).is_empty() => url.clone(),
        _ => configured_kie_callback(),
    }
}

/// The URL of a track (`audioUrl`, `audio_url`, then `url`, the first that
/// is a string).
fn track_url(track: &Value) -> Option<String> {
    match track {
        Value::String(url) => Some(url.clone()),
        Value::Object(track) => ["audioUrl", "audio_url", "url"]
            .into_iter()
            .find_map(|key| track.get(key).and_then(Value::as_str))
            .map(str::to_owned),
        _ => None,
    }
}

/// Legacy `normalizeKieMusicTracks` reduced to the tracks' URLs.
fn kie_tracks(record: &Value) -> Vec<String> {
    let data = object_field(record, "data");
    let response = data.and_then(|data| object_field(data, "response"));
    let result = kie_result_json(record);
    let from_data = |key: &str| data.and_then(|data| data.get(key));
    let from_response = |key: &str| response.and_then(|response| response.get(key));
    let candidates = [
        from_response("sunoData"),
        from_response("data"),
        from_data("data"),
        from_data("sunoData"),
        result.get("sunoData"),
        result.get("data"),
        result.get("result"),
    ];
    let tracks = candidates
        .into_iter()
        .flatten()
        .filter_map(Value::as_array)
        .find(|tracks| !tracks.is_empty());
    let urls: Vec<String> = match tracks {
        Some(tracks) => tracks.iter().filter_map(track_url).collect(),
        None => first_truthy([
            from_response("audioUrl"),
            from_response("audio_url"),
            from_data("resultUrl"),
            from_data("audio_url"),
            result.get("audioUrl"),
            result.get("audio_url"),
            result.get("url"),
        ])
        .and_then(Value::as_str)
        .map(str::to_owned)
        .into_iter()
        .collect(),
    };
    urls.into_iter().filter(|url| !url.is_empty()).collect()
}

/// The failure message of a failed KIE music task.
fn kie_music_failure(record: &Value) -> String {
    let data = object_field(record, "data");
    let field = |key: &str| data.and_then(|data| data.get(key));
    first_truthy([field("errorMessage"), field("failMsg"), record.get("msg")])
        .map_or_else(|| "KIE music task failed".to_owned(), js_string)
}

/// Legacy `handleKieMusicGeneration` with `kieExecutor`: the Suno models
/// through `/api/v1/generate`, a market model (an id with a slash) through
/// the jobs API, the task polled until a final state or the deadline.
async fn kie<T: Transport>(
    transport: &mut T,
    base: &str,
    key: &str,
    model: &str,
    input: &SyncInput,
) -> Outcome {
    let body = &input.body;
    let timeout = duration_ms(positive_or(body.get("timeout_ms"), SYNC_TIMEOUT_MS));
    let interval = duration_ms(positive_or(
        body.get("poll_interval_ms"),
        SYNC_POLL_INTERVAL_MS,
    ));
    if key.is_empty() {
        return Err((401, "KIE API key is required".to_owned()));
    }
    let prompt = Value::from(input.prompt.as_deref().unwrap_or_default());
    let callback = Value::from(kie_callback(body));
    let market = model.contains('/');
    let (create_url, payload, status_url) = if market {
        (
            format!("{base}/api/v1/jobs/createTask"),
            format!(
                "{{\"model\":{},\"callBackUrl\":{callback},\"input\":{{\"prompt\":{prompt},\"instrumental\":true}}}}",
                Value::from(model)
            ),
            format!("{base}/api/v1/jobs/recordInfo"),
        )
    } else {
        (
            format!("{base}/api/v1/generate"),
            format!(
                "{{\"prompt\":{prompt},\"customMode\":false,\"instrumental\":true,\"model\":{},\"callBackUrl\":{callback}}}",
                Value::from(kie_suno_model(model))
            ),
            format!("{base}/api/v1/generate/record-info"),
        )
    };
    let network = |_| music_thrown(502, "TypeError: fetch failed");
    let authorization = format!("Bearer {key}");
    let created = transport
        .send(Exchange::post(
            create_url,
            vec![
                ("authorization", authorization.clone()),
                ("content-type", JSON_TYPE.to_owned()),
            ],
            payload,
        ))
        .await
        .map_err(network)?;
    if !created.ok() {
        let text = created.text();
        let message = if text.is_empty() {
            format!("Kie createTask failed with status {}", created.status)
        } else {
            text
        };
        return Err(music_thrown(created.status, &format!("Error: {message}")));
    }
    let created = created.object();
    let Some(task_id) = kie_task_id(&created) else {
        let message = first_truthy([
            created.get("msg"),
            created.get("message"),
            created.get("error"),
        ])
        .map_or_else(
            || "KIE music generation did not return taskId".to_owned(),
            js_string,
        );
        return Err((502, message));
    };
    let mut status_url = reqwest::Url::parse(&status_url).map_err(|_| network(Failure::Network))?;
    status_url.query_pairs_mut().append_pair("taskId", &task_id);
    let deadline = Instant::now().checked_add(timeout);
    while deadline.is_none_or(|deadline| Instant::now() < deadline) {
        let polled = transport
            .send(Exchange::get(
                status_url.to_string(),
                vec![("authorization", authorization.clone())],
            ))
            .await
            .map_err(network)?;
        if !polled.ok() {
            let text = polled.text();
            let message = if text.is_empty() {
                format!("Kie poll failed with status {}", polled.status)
            } else {
                text
            };
            return Err(music_thrown(polled.status, &format!("Error: {message}")));
        }
        let record = polled.object();
        match kie_state(&record) {
            KieState::Success => {
                return Ok(Generated::now(
                    kie_tracks(&record)
                        .into_iter()
                        .map(|url| json!({ "url": url, "format": "mp3" }))
                        .collect(),
                ))
            }
            KieState::Failed => return Err((502, kie_music_failure(&record))),
            KieState::Pending => transport.sleep(interval).await,
        }
    }
    Err(music_thrown(504, "Error: Kie task timed out"))
}

// ---------------------------------------------------------------- fal

/// Legacy `buildFalMusicRequestBody` (ACE-Step).
fn fal_music_body(body: &Map<String, Value>) -> FalBody {
    let tags = string_value(body.get("tags"))
        .or_else(|| string_value(body.get("prompt")))
        .unwrap_or_default();
    let mut request: FalBody = vec![("tags", Value::from(tags))];
    if let Some(lyrics) = string_value(body.get("lyrics")) {
        request.push(("lyrics", Value::from(lyrics)));
    }
    if let Some(duration) = number_value(body.get("duration")) {
        request.push(("duration", number(duration.clamp(5.0, 240.0))));
    }
    if let Some(seed) = number_value(body.get("seed")) {
        request.push(("seed", number(seed)));
    }
    for field in [
        "number_of_steps",
        "granularity_scale",
        "guidance_interval",
        "guidance_interval_decay",
        "tag_guidance_scale",
        "lyric_guidance_scale",
        "minimum_guidance_scale",
        "guidance_scale",
    ] {
        if let Some(value) = number_value(body.get(field)) {
            request.push((field, number(value)));
        }
    }
    if let Some(scheduler) =
        string_value(body.get("scheduler")).filter(|value| matches!(*value, "euler" | "heun"))
    {
        request.push(("scheduler", Value::from(scheduler)));
    }
    if let Some(guidance) = string_value(body.get("guidance_type"))
        .filter(|value| matches!(*value, "cfg" | "apg" | "cfg_star"))
    {
        request.push(("guidance_type", Value::from(guidance)));
    }
    request
}

// ---------------------------------------------------------------- MiniMax

/// A boolean field.
fn boolean_value(value: Option<&Value>) -> Option<bool> {
    value.and_then(Value::as_bool)
}

/// The lowercased `audio_setting.format` when it is a known container.
fn minimax_audio_format(setting: Option<&Value>) -> Option<String> {
    string_value(setting.and_then(|setting| setting.get("format")))
        .map(str::to_lowercase)
        .filter(|format| MINIMAX_AUDIO_FORMATS.contains(&format.as_str()))
}

/// Legacy `buildUpstreamBody`: the JSON and whether the audio comes back hex.
fn minimax_body(model: &str, body: &Map<String, Value>, regional: bool) -> (String, bool) {
    let output = string_value(body.get("output_format"))
        .map(str::to_lowercase)
        .filter(|format| matches!(format.as_str(), "url" | "hex"))
        .unwrap_or_else(|| "url".to_owned());
    let hex = output == "hex";
    let mut fields = vec![
        format!("\"model\":{}", Value::from(model)),
        "\"stream\":false".to_owned(),
        format!("\"output_format\":{}", Value::from(output)),
    ];
    for field in [
        "prompt",
        "lyrics",
        "audio_url",
        "audio_base64",
        "cover_feature_id",
    ] {
        if let Some(value) = string_value(body.get(field)) {
            fields.push(format!("\"{field}\":{}", Value::from(value)));
        }
    }
    let setting = body.get("audio_setting").filter(|value| value.is_object());
    let mut audio = Vec::new();
    for field in ["sample_rate", "bitrate"] {
        if let Some(value) = number_value(setting.and_then(|setting| setting.get(field))) {
            audio.push(format!("\"{field}\":{}", js_number_json(value)));
        }
    }
    if let Some(format) = minimax_audio_format(setting) {
        audio.push(format!("\"format\":{}", Value::from(format)));
    }
    if !audio.is_empty() {
        fields.push(format!("\"audio_setting\":{{{}}}", audio.join(",")));
    }
    if let Some(optimizer) = boolean_value(body.get("lyrics_optimizer")) {
        fields.push(format!("\"lyrics_optimizer\":{optimizer}"));
    }
    if let Some(instrumental) = boolean_value(body.get("is_instrumental"))
        .or_else(|| boolean_value(body.get("instrumental")))
    {
        fields.push(format!("\"is_instrumental\":{instrumental}"));
    }
    if regional {
        if let Some(watermark) = boolean_value(body.get("aigc_watermark")) {
            fields.push(format!("\"aigc_watermark\":{watermark}"));
        }
    }
    (format!("{{{}}}", fields.join(",")), hex)
}

/// Legacy `readEnvelopeError`: a non-zero `base_resp.status_code`.
fn minimax_envelope_error(payload: &Value) -> Option<String> {
    let envelope = payload.get("base_resp").filter(|value| value.is_object());
    let code = number_value(envelope.and_then(|envelope| envelope.get("status_code")))?;
    if code == 0.0 {
        return None;
    }
    Some(
        string_value(envelope.and_then(|envelope| envelope.get("status_msg"))).map_or_else(
            || format!("upstream status code {}", js_number_json(code)),
            str::to_owned,
        ),
    )
}

/// Legacy `hexAudioToBase64`.
fn hex_to_base64(hex: &str) -> Option<String> {
    use base64::Engine as _;
    if !hex.len().is_multiple_of(2) || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let bytes: Option<Vec<u8>> = hex
        .as_bytes()
        .chunks(2)
        .map(|pair| {
            std::str::from_utf8(pair)
                .ok()
                .and_then(|pair| u8::from_str_radix(pair, 16).ok())
        })
        .collect();
    bytes.map(|bytes| base64::engine::general_purpose::STANDARD.encode(bytes))
}

/// Legacy `handleMinimaxMusicGeneration`: one POST answering the finished
/// audio as a URL or hex.
async fn minimax<T: Transport>(
    transport: &mut T,
    endpoint: &str,
    key: &str,
    model: &str,
    body: &Map<String, Value>,
) -> Outcome {
    let token = crate::audio_speech::js_trim(key);
    if token.is_empty() {
        return Err((401, "MiniMax API key is required".to_owned()));
    }
    let model = crate::audio_speech::js_trim(model);
    if model.is_empty() {
        return Err((400, "MiniMax music model is required".to_owned()));
    }
    let regional = reqwest::Url::parse(endpoint)
        .is_ok_and(|url| url.host_str() == Some(MINIMAX_REGIONAL_HOST) && url.port().is_none());
    let (request, hex) = minimax_body(model, body, regional);
    let format = minimax_audio_format(body.get("audio_setting").filter(|value| value.is_object()))
        .unwrap_or_else(|| "mp3".to_owned());
    let answer = transport
        .send(Exchange::post(
            endpoint.to_owned(),
            vec![
                ("content-type", JSON_TYPE.to_owned()),
                ("authorization", format!("Bearer {token}")),
            ],
            request,
        ))
        .await
        .map_err(|_| music_thrown(502, "TypeError: fetch failed"))?;
    let payload = answer.json().unwrap_or(Value::Null);
    if !answer.ok() {
        let message = minimax_envelope_error(&payload)
            .unwrap_or_else(|| format!("MiniMax music generation failed ({})", answer.status));
        return Err((answer.status, message));
    }
    if let Some(message) = minimax_envelope_error(&payload) {
        return Err((502, message));
    }
    let data = payload.get("data").filter(|value| value.is_object());
    if number_value(data.and_then(|data| data.get("status"))) == Some(1.0) {
        return Err((
            502,
            "MiniMax music generation is still in progress; retry the request".to_owned(),
        ));
    }
    let Some(audio) = string_value(data.and_then(|data| data.get("audio"))) else {
        return Err((502, "MiniMax music generation returned no audio".to_owned()));
    };
    let track = if hex {
        let Some(encoded) = hex_to_base64(audio) else {
            return Err(music_thrown(
                502,
                "Error: MiniMax music generation returned invalid hex audio",
            ));
        };
        json!({ "b64_json": encoded, "format": format })
    } else {
        json!({ "url": audio, "format": format })
    };
    Ok(Generated::now(vec![track]))
}

// ---------------------------------------------------------------- ComfyUI

/// The audio workflow of `handleComfyUIMusicGeneration` (Stable Audio or
/// MusicGen).
fn comfy_music_workflow(model: &str, input: &SyncInput, seed: u32) -> Ordered {
    let body = &input.body;
    let mut positive = text_field(input.prompt.as_deref());
    positive.push(("clip", link("1", 1.0)));
    let negative = vec![
        ("text", or_value(body.get("negative_prompt"), text(""))),
        ("clip", link("1", 1.0)),
    ];
    let node = |class: &str, inputs: Vec<(&str, Ordered)>| {
        object(vec![
            ("class_type", text(class)),
            ("inputs", object(inputs)),
        ])
    };
    object(vec![
        (
            "1",
            node("CheckpointLoaderSimple", vec![("ckpt_name", text(model))]),
        ),
        ("2", node("CLIPTextEncode", positive)),
        ("3", node("CLIPTextEncode", negative)),
        (
            "4",
            node(
                "EmptyLatentAudio",
                vec![(
                    "seconds",
                    or_value(body.get("duration"), Ordered::Number(10.0)),
                )],
            ),
        ),
        (
            "5",
            node(
                "KSampler",
                vec![
                    ("seed", Ordered::Number(f64::from(seed))),
                    ("steps", or_value(body.get("steps"), Ordered::Number(100.0))),
                    ("cfg", or_value(body.get("cfg_scale"), Ordered::Number(7.0))),
                    ("sampler_name", text("euler")),
                    ("scheduler", text("normal")),
                    ("denoise", Ordered::Number(1.0)),
                    ("model", link("1", 0.0)),
                    ("positive", link("2", 0.0)),
                    ("negative", link("3", 0.0)),
                    ("latent_image", link("4", 0.0)),
                ],
            ),
        ),
        (
            "6",
            node(
                "VAEDecodeAudio",
                vec![("samples", link("5", 0.0)), ("vae", link("1", 2.0))],
            ),
        ),
        (
            "7",
            node(
                "SaveAudio",
                vec![
                    ("filename_prefix", text("omniroute_music")),
                    ("audio", link("6", 0.0)),
                ],
            ),
        ),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{BTreeMap, VecDeque};

    /// A transport answering from the oracle's script and recording each
    /// request; a missing or failing answer is a failed fetch.
    struct Replay {
        script: VecDeque<Option<Answer>>,
        seen: Vec<Exchange>,
    }

    impl Transport for Replay {
        async fn send(&mut self, exchange: Exchange) -> Result<Answer, Failure> {
            self.seen.push(exchange);
            self.script.pop_front().flatten().ok_or(Failure::Network)
        }

        async fn sleep(&mut self, _: Duration) {}

        fn seed(&mut self) -> u32 {
            0
        }
    }

    #[tokio::test]
    async fn music_handlers_replay_the_legacy_handlers() {
        let oracle: Value = serde_json::from_str(include_str!("music_media_oracle.json")).unwrap();
        for case in oracle["handlers"].as_array().unwrap() {
            let model = case["model"].as_str().unwrap();
            let mut body = case["body"].as_object().unwrap().clone();
            body.insert("model".to_owned(), Value::from(model));
            let input = sync_input(&Value::Object(body)).unwrap();
            let (provider, routed) = parse_music_model(model).unwrap();
            let script = case["responses"]
                .as_array()
                .unwrap()
                .iter()
                .map(|response| {
                    response.get("throw").is_none().then(|| Answer {
                        status: u16::try_from(response["status"].as_u64().unwrap()).unwrap(),
                        body: response["body"].as_str().unwrap().as_bytes().to_vec(),
                    })
                })
                .collect();
            let mut replay = Replay {
                script,
                seen: Vec::new(),
            };
            let base = case["base"].as_str().unwrap();
            let outcome = run(provider, &mut replay, base, "secret", routed, &input).await;
            let requests: Vec<Value> = replay
                .seen
                .iter()
                .map(|exchange| {
                    let headers: BTreeMap<&str, &str> = exchange
                        .headers
                        .iter()
                        .map(|(name, value)| (*name, value.as_str()))
                        .collect();
                    json!({
                        "method": exchange.method.as_str(),
                        "url": exchange.url,
                        "headers": headers,
                        "body": exchange.body.as_ref().map(|body| String::from_utf8(body.clone()).unwrap()),
                    })
                })
                .collect();
            let expected: Vec<Value> = case["requests"]
                .as_array()
                .unwrap()
                .iter()
                .map(|request| {
                    let headers: BTreeMap<String, Value> = request["headers"]
                        .as_object()
                        .unwrap()
                        .iter()
                        .map(|(name, value)| (name.clone(), value.clone()))
                        .collect();
                    json!({
                        "method": request["method"],
                        "url": request["url"],
                        "headers": headers,
                        "body": request["body"],
                    })
                })
                .collect();
            assert_eq!(requests, expected, "{model} {}", case["body"]);
            let result = match outcome {
                Ok(generated) => json!({
                    "success": true,
                    "data": {
                        "created": generated.created.map_or_else(|| Value::from("now"), number),
                        "data": generated.data,
                    }
                }),
                Err((status, error)) => json!({"success": false, "status": status, "error": error}),
            };
            assert_eq!(result, case["result"], "{model} {}", case["body"]);
        }
    }

    #[test]
    fn music_models_and_endpoints_follow_the_legacy_registry() {
        assert_eq!(
            parse_music_model("kie/mureka/song"),
            Some(("kie", "mureka/song"))
        );
        assert_eq!(
            parse_music_model("music-2.6"),
            Some(("minimax", "music-2.6"))
        );
        assert_eq!(
            parse_music_model("lyria-002"),
            Some(("vertex", "lyria-002"))
        );
        assert_eq!(parse_music_model("unknown"), None);
        assert_eq!(parse_music_model("kie/../x"), None);
        assert_eq!(
            minimax_endpoint("https://api.minimaxi.com/anthropic/v1/messages"),
            "https://api.minimaxi.com/v1/music_generation"
        );
        assert_eq!(
            minimax_endpoint("http://127.0.0.1:9/minimax/v1/chat/completions"),
            "http://127.0.0.1:9/v1/music_generation"
        );
        assert_eq!(minimax_endpoint("not a url"), MINIMAX_ENDPOINT);
        assert_eq!(hex_to_base64("48656C6c6f").as_deref(), Some("SGVsbG8="));
        assert_eq!(hex_to_base64("abc"), None);
        assert_eq!(hex_to_base64("zz"), None);
        assert_eq!(
            callback_from_base(Some("https://router.example/app?x=1#y".to_owned())).as_deref(),
            Some("https://router.example/api/kie/callback")
        );
        assert_eq!(callback_from_base(Some(" ".to_owned())), None);
    }
}
