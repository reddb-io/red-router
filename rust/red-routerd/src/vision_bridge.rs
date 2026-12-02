//! The vision bridge guardrail (priority 5), ported from the legacy
//! `src/lib/guardrails/visionBridge.ts`, `visionBridgeHelpers.ts`,
//! `visionBridgeRouter.ts` and the vision half of
//! `src/shared/constants/visionBridgeDefaults.ts`.
//!
//! An image-bearing chat request (Chat Completions `messages`, Responses
//! `input` or Anthropic `messages`) for a model that cannot see is either
//! rerouted whole to a vision-capable model or has its images described by
//! the configured vision model and replaced by text parts (`text`, or
//! `input_text` in a Responses `input`), following the legacy decision tree:
//! the forced-bridge models, the combo decision (all members see: skip; some:
//! describe; none: reroute-eligible), the bare-id-with-unknown-capability
//! guard, the `auto` / `describe` / `reroute` modes, the keep-credentialed-
//! model guard, the reroute target's credential guard, the image limit, the
//! task-aware prompt, the shared describe cache keyed by the base prompt and
//! the configured model, the description cap, fail-partial descriptions that
//! keep a failed image and the "(unavailable …)" stubs when every describe
//! failed for a combo whose targets cannot see.
//!
//! Native equivalents of the legacy collaborators:
//! - Capabilities, combos and "usable credentials" come from the calling
//!   key's own model listing ([`VisionCatalog`], built from the daemon's
//!   `/v1/models` rows): a model is usable when the key lists it or another
//!   model of its provider (the legacy check was per provider connection),
//!   sees when its row (else the bundled model specs) says so, and a combo's
//!   members are its listed `members`; a combo none of whose members is
//!   known to see, with a member of unknown capability, is not treated as
//!   blind (the legacy counted unknown as blind, but native listings often
//!   carry no modalities). Native combos only target provider
//!   models, so the legacy `combo-ref` recursion and the model-to-combo
//!   mappings have no counterpart; account lockouts are left to the router.
//! - Every describe call goes through the daemon's own router in process as
//!   the calling key (OpenAI chat format, the full `provider/model` id,
//!   `stream: false`, `detail: "high"`, 300 tokens), like the legacy
//!   self-loop; the legacy direct calls to `api.openai.com` and
//!   `api.anthropic.com` with environment keys have no counterpart.
//! - Remote images bound for a Claude-wire provider are fetched through the
//!   daemon's public-only image fetch and inlined as data URIs (the legacy
//!   `sharp` downscale is not applied).
//! - The router's selection and no-candidate caches are kept per calling
//!   key, since each key lists its own models; the latency record is shared.

use crate::media_parts::{detect_media_parts, MediaKind, MediaShape, PathStep};
use crate::modality_bridge::{ModalityBridgeSettings, VisionMode};
use base64::Engine;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::future::Future;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

pub(crate) const GUARDRAIL: &str = "vision-bridge";

// ---------------------------------------------------------------------------
// JavaScript value helpers.

/// JavaScript truthiness of a JSON value.
pub(crate) fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

/// JavaScript `String.prototype.trim`.
pub(crate) fn js_trim(text: &str) -> &str {
    text.trim_matches(|ch: char| ch.is_whitespace() || ch == '\u{feff}')
}

/// JavaScript `String(value)`.
fn js_string(value: &Value) -> String {
    match value {
        Value::Null => "null".to_owned(),
        Value::Bool(flag) => flag.to_string(),
        Value::Number(number) => number
            .as_f64()
            .map_or_else(|| number.to_string(), crate::a2a::js_number),
        Value::String(text) => text.clone(),
        Value::Array(items) => items
            .iter()
            .map(|item| match item {
                Value::Null => String::new(),
                other => js_string(other),
            })
            .collect::<Vec<_>>()
            .join(","),
        Value::Object(_) => "[object Object]".to_owned(),
    }
}

pub(crate) fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// JavaScript `text.slice(0, length)`.
pub(crate) fn utf16_prefix(text: &str, length: usize) -> String {
    let units: Vec<u16> = text.encode_utf16().take(length).collect();
    String::from_utf16_lossy(&units)
}

// ---------------------------------------------------------------------------
// Image parts (legacy extractImageParts / replaceImageParts).

/// Legacy `ImagePart`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ImagePart {
    // The indexes and type mirror the legacy part (the oracle reads them);
    // the splice walks the detector again.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) message_index: usize,
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) part_index: usize,
    pub(crate) image_url: String,
    /// `image_url`, `image` or `url`.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) image_type: &'static str,
    /// The path from the content part to a nested image.
    pub(crate) path: Option<Vec<PathStep>>,
}

/// Legacy `REPLACEABLE_IMAGE_SHAPES`.
fn replaceable(kind: MediaKind, shape: MediaShape) -> bool {
    kind == MediaKind::Image
        && matches!(
            shape,
            MediaShape::ImageUrl
                | MediaShape::ImageBase64
                | MediaShape::ImageSourceUrl
                | MediaShape::InputImage
        )
}

/// Legacy `extractImageParts`.
pub(crate) fn extract_image_parts(messages: &[Value]) -> Vec<ImagePart> {
    detect_media_parts(messages)
        .into_iter()
        .filter(|part| replaceable(part.kind, part.shape))
        .map(|part| ImagePart {
            message_index: part.message_index,
            part_index: part.part_index,
            image_type: match part.shape {
                MediaShape::ImageBase64 => "image",
                MediaShape::ImageSourceUrl => "url",
                _ => "image_url",
            },
            image_url: part.reference,
            path: part.nested.then_some(part.path),
        })
        .collect()
}

/// The request's role/content container: `messages` when it is an array,
/// else a Responses `input` array.
fn container_key(body: &Value) -> Option<&'static str> {
    if body.get("messages").is_some_and(Value::is_array) {
        Some("messages")
    } else if body.get("input").is_some_and(Value::is_array) {
        Some("input")
    } else {
        None
    }
}

pub(crate) fn request_messages(body: &Value) -> Option<&Vec<Value>> {
    body.get(container_key(body)?)?.as_array()
}

/// Legacy `replaceImageParts`: each description replaces the image it was
/// made for, in extraction order; a `None` keeps the image.
pub(crate) fn replace_image_parts(body: &mut Value, descriptions: &[Option<String>]) {
    if descriptions.is_empty() {
        return;
    }
    let Some(key) = container_key(body) else {
        return;
    };
    let text_type = if key == "input" { "input_text" } else { "text" };
    let Some(messages) = body.get_mut(key).and_then(Value::as_array_mut) else {
        return;
    };
    let parts: Vec<_> = detect_media_parts(messages)
        .into_iter()
        .filter(|part| replaceable(part.kind, part.shape))
        .collect();
    let mut next = descriptions.iter();
    for part in parts {
        let Some(Some(description)) = next.next() else {
            continue;
        };
        let replacement = json!({"type": text_type, "text": description});
        let Some(content) = messages
            .get_mut(part.message_index)
            .and_then(|message| message.get_mut("content"))
            .and_then(Value::as_array_mut)
        else {
            continue;
        };
        if part.path.is_empty() {
            if let Some(slot) = content.get_mut(part.part_index) {
                *slot = replacement;
            }
        } else if let Some(container) = content.get_mut(part.part_index) {
            replace_at_path(container, &part.path, replacement);
        }
    }
}

/// Legacy `replaceObjectAtPath`.
fn replace_at_path(container: &mut Value, path: &[PathStep], replacement: Value) {
    let Some((last, walk)) = path.split_last() else {
        return;
    };
    let mut node = container;
    for step in walk {
        let next = match (node, step) {
            (Value::Object(object), PathStep::Key(key)) => object.get_mut(key),
            (Value::Array(items), PathStep::Index(index)) => items.get_mut(*index),
            _ => None,
        };
        match next {
            Some(next) if next.is_object() || next.is_array() => node = next,
            _ => return,
        }
    }
    match (node, last) {
        (Value::Object(object), PathStep::Key(key)) => {
            object.insert(key.clone(), replacement);
        }
        (Value::Array(items), PathStep::Index(index)) => {
            if let Some(slot) = items.get_mut(*index) {
                *slot = replacement;
            }
        }
        _ => {}
    }
}

/// Legacy `resolveImageAsDataUri`.
pub(crate) fn resolve_image_as_data_uri(image_url: &str) -> Result<String, String> {
    if image_url.is_empty() {
        return Err("Invalid image URL: must be a non-empty string".to_owned());
    }
    if image_url.starts_with("data:")
        || image_url.starts_with("http://")
        || image_url.starts_with("https://")
    {
        return Ok(image_url.to_owned());
    }
    Ok(format!("data:image/png;base64,{image_url}"))
}

/// Legacy `CLAUDE_WIRE_PROVIDERS`: the registry providers whose wire format
/// is Anthropic Messages (pinned by `vision_bridge_oracle.json`).
const CLAUDE_WIRE_PROVIDERS: [&str; 10] = [
    "agentrouter",
    "anthropic",
    "bailian-coding-plan",
    "claude",
    "devin-cli-agentic",
    "kimi-coding",
    "kimi-coding-apikey",
    "tabitoken",
    "wafer",
    "zai",
];

/// Legacy `isClaudeWireFormatModel`.
pub(crate) fn is_claude_wire_model(model: &str) -> bool {
    let provider = if model.contains('/') {
        js_trim(model.split('/').next().unwrap_or_default()).to_lowercase()
    } else {
        String::new()
    };
    CLAUDE_WIRE_PROVIDERS.contains(&provider.as_str())
}

/// Legacy `FORCED_VISION_BRIDGE_MODELS`.
const FORCED_MODELS: [&str; 12] = [
    "opencode-go/deepseek-v4-flash",
    "opencode-go/deepseek-v4-pro",
    "opencode-go/kimi-k2.6",
    "opencode-go/kimi-k2.5",
    "opencode-go/glm-5.1",
    "opencode-go/glm-5",
    "opencode-go/qwen3.6-plus",
    "opencode-go/qwen3.5-plus",
    "opencode-zen/deepseek-v4-flash",
    "opencode-zen/deepseek-v4-pro",
    "tokenrouter/deepseek-v4-pro",
    "tokenrouter/deepseek-v4-flash",
];

/// Legacy `isVisionBridgeForcedModel`.
pub(crate) fn is_forced_model(model: &str) -> bool {
    let lower = js_trim(model).to_lowercase();
    if lower.is_empty() {
        return false;
    }
    if FORCED_MODELS.contains(&lower.as_str()) {
        return true;
    }
    let normalized = match lower.rsplit_once('/') {
        Some((_, last)) if !last.is_empty() => last,
        _ => lower.as_str(),
    };
    FORCED_MODELS.contains(&normalized)
}

/// Legacy `composeVisionPrompt`.
pub(crate) fn compose_vision_prompt(
    base: &str,
    last_user_text: Option<&str>,
    task_aware: bool,
) -> String {
    let text = js_trim(last_user_text.unwrap_or_default());
    if !task_aware || text.is_empty() {
        return base.to_owned();
    }
    let hint = if utf16_len(text) > 500 {
        format!("{}…", utf16_prefix(text, 500))
    } else {
        text.to_owned()
    };
    format!(
        "{base}\n\nThe user asked: \"{hint}\". Focus your description on what is relevant to answering this, and transcribe any text visible in the image."
    )
}

/// Legacy `extractLastUserText`: the text of the last user message that has
/// any (a non-blank string content, or its first non-blank text part).
pub(crate) fn last_user_text(messages: &[Value]) -> Option<&str> {
    messages.iter().rev().find_map(|message| {
        if message.get("role").and_then(Value::as_str) != Some("user") {
            return None;
        }
        match message.get("content") {
            Some(Value::String(text)) if !js_trim(text).is_empty() => Some(text.as_str()),
            Some(Value::Array(parts)) => parts.iter().find_map(|part| {
                let kind = part.get("type").and_then(Value::as_str);
                let text = part.get("text").and_then(Value::as_str)?;
                (matches!(kind, Some("text" | "input_text")) && !js_trim(text).is_empty())
                    .then_some(text)
            }),
            _ => None,
        }
    })
}

// ---------------------------------------------------------------------------
// Describe answers (legacy readVisionResponseBody, parseSseVisionBody,
// extractOpenAICompatibleContent).

/// Legacy `unwrapVisionSummary`.
fn unwrap_summary(value: Value) -> Value {
    match value {
        Value::Object(mut object) => match object.remove("summary") {
            Some(summary) if summary.is_object() || summary.is_array() => summary,
            Some(summary) => {
                object.insert("summary".to_owned(), summary);
                Value::Object(object)
            }
            None => Value::Object(object),
        },
        other => other,
    }
}

const EMPTY_ANSWER: &str = "Vision API returned empty or invalid response";

/// Legacy `parseSseVisionBody` past its whole-body JSON attempt.
fn parse_sse(raw: &str) -> Result<Option<Value>, String> {
    let trimmed = js_trim(raw);
    if trimmed.is_empty() {
        return Ok(None);
    }
    let mut content = String::new();
    let mut reasoning = String::new();
    let mut anthropic = String::new();
    let mut saw_choices = false;
    let pushed = |target: &mut String, value: Option<&Value>| {
        if let Some(text) = value
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
        {
            target.push_str(text);
        }
    };
    for line in trimmed.split('\n') {
        let line = js_trim(line.strip_suffix('\r').unwrap_or(line));
        let Some(payload) = line.strip_prefix("data:") else {
            continue;
        };
        let payload = js_trim(payload);
        if payload.is_empty() || payload == "[DONE]" {
            continue;
        }
        let Ok(chunk) = serde_json::from_str::<Value>(payload) else {
            continue;
        };
        if !(chunk.is_object() || chunk.is_array()) {
            continue;
        }
        let chunk = unwrap_summary(chunk);
        let choices = chunk.get("choices");
        if let Some(error) = chunk.get("error").filter(|error| !error.is_null()) {
            if !choices.is_some_and(Value::is_array) {
                let message = match error {
                    Value::String(text) => text.clone(),
                    Value::Object(object) => match object.get("message").filter(|m| truthy(m)) {
                        Some(message) => js_string(message),
                        None => error.to_string(),
                    },
                    other => js_string(other),
                };
                return Err(format!("Vision API error: {message}"));
            }
        }
        let choice = choices
            .and_then(Value::as_array)
            .and_then(|choices| choices.first());
        if choice.is_some_and(truthy) {
            saw_choices = true;
        }
        let delta = choice.and_then(|choice| choice.get("delta"));
        pushed(&mut content, delta.and_then(|d| d.get("content")));
        pushed(
            &mut reasoning,
            delta.and_then(|d| d.get("reasoning_content")),
        );
        pushed(&mut reasoning, delta.and_then(|d| d.get("reasoning")));
        let message = choice.and_then(|choice| choice.get("message"));
        pushed(&mut content, message.and_then(|m| m.get("content")));
        pushed(
            &mut reasoning,
            message.and_then(|m| m.get("reasoning_content")),
        );
        pushed(&mut reasoning, message.and_then(|m| m.get("reasoning")));
        if let Some(blocks) = chunk.get("content").and_then(Value::as_array) {
            for block in blocks {
                pushed(&mut anthropic, block.get("text"));
            }
        }
    }
    if content.is_empty() && reasoning.is_empty() && anthropic.is_empty() && !saw_choices {
        return Ok(None);
    }
    let content = js_trim(&content);
    let reasoning = js_trim(&reasoning);
    let anthropic = js_trim(&anthropic);
    if !anthropic.is_empty() && content.is_empty() {
        return Ok(Some(
            json!({"content": [{"type": "text", "text": anthropic}]}),
        ));
    }
    let mut message = Map::new();
    message.insert("role".to_owned(), json!("assistant"));
    message.insert("content".to_owned(), json!(content));
    if !reasoning.is_empty() {
        message.insert("reasoning_content".to_owned(), json!(reasoning));
    }
    Ok(Some(json!({"choices": [{"message": message}]})))
}

/// Legacy `extractOpenAICompatibleContent`.
fn openai_content(data: &Value) -> Result<String, String> {
    let Value::Object(record) = data else {
        return Err("Vision API returned invalid response".to_owned());
    };
    if let Some(error) = record.get("error").filter(|error| truthy(error)) {
        let message = match error.get("message").filter(|message| truthy(message)) {
            Some(message) => js_string(message),
            None => error.to_string(),
        };
        return Err(format!("Vision API error: {message}"));
    }
    let message = record
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|choices| choices.first())
        .and_then(|choice| choice.get("message"));
    let field = |name: &str| message.and_then(|message| message.get(name)?.as_str());
    let content = field("content").map(js_trim).unwrap_or_default();
    if !content.is_empty() {
        return Ok(content.to_owned());
    }
    let reasoning = match field("reasoning_content") {
        Some(text) => js_trim(text),
        None => field("reasoning").map(js_trim).unwrap_or_default(),
    };
    if !reasoning.is_empty() {
        return Ok(reasoning.to_owned());
    }
    Err(EMPTY_ANSWER.to_owned())
}

/// A describe answer's text: the JSON body (or its diagnostics `summary`),
/// else an SSE stream aggregated into one message.
pub(crate) fn describe_answer(raw: &str) -> Result<String, String> {
    let parsed = match serde_json::from_str::<Value>(raw) {
        Ok(value) => unwrap_summary(value),
        Err(_) => parse_sse(raw)?.ok_or_else(|| EMPTY_ANSWER.to_owned())?,
    };
    openai_content(&parsed)
}

// ---------------------------------------------------------------------------
// The calling key's catalog and the router (legacy visionBridgeRouter.ts).

/// One model the calling key can list.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct CatalogRow {
    pub(crate) id: String,
    /// The row's `vision` capability, when it states one.
    pub(crate) vision: Option<bool>,
    /// Whether the row's input modalities include audio, when it lists
    /// them.
    pub(crate) audio: Option<bool>,
    /// Whether the row's input modalities include video, when it lists
    /// them.
    pub(crate) video: Option<bool>,
    /// A combo's routable member ids.
    pub(crate) members: Option<Vec<String>>,
}

/// What the bridge knows about the calling key's models.
#[derive(Clone, Debug)]
pub(crate) struct VisionCatalog {
    /// The key the router caches belong to.
    pub(crate) principal: String,
    /// `None` when the listing was unavailable (every check fails open).
    pub(crate) rows: Option<Vec<CatalogRow>>,
}

impl VisionCatalog {
    fn row(&self, id: &str) -> Option<&CatalogRow> {
        self.rows.as_ref()?.iter().find(|row| row.id == id)
    }

    /// Legacy `hasUsableCredentialsForModel`: whether the key reaches the
    /// model's provider (it lists the model, or another model under the same
    /// `provider/` prefix); `None` when unknown.
    pub(crate) fn usable(&self, model: &str) -> Option<bool> {
        let rows = self.rows.as_ref()?;
        let provider = model.split_once('/').map(|(provider, _)| provider);
        Some(rows.iter().any(|row| {
            row.id == model
                || provider.is_some_and(|provider| {
                    row.members.is_none()
                        && row.id.split_once('/').map(|(prefix, _)| prefix) == Some(provider)
                })
        }))
    }

    /// Legacy `getResolvedModelCapabilities(model).supportsAudio`.
    pub(crate) fn audio(&self, model: &str) -> Option<bool> {
        if let Some(audio) = self
            .row(model)
            .filter(|row| row.members.is_none())
            .and_then(|row| row.audio)
        {
            return Some(audio);
        }
        let spec =
            |id: &str| crate::model_specs::model_spec(id).and_then(|spec| spec.supports_audio);
        spec(model).or_else(|| spec(model.split_once('/')?.1))
    }

    /// Legacy `getResolvedModelCapabilities(model).supportsVideo`.
    pub(crate) fn video(&self, model: &str) -> Option<bool> {
        if let Some(video) = self
            .row(model)
            .filter(|row| row.members.is_none())
            .and_then(|row| row.video)
        {
            return Some(video);
        }
        let spec =
            |id: &str| crate::model_specs::model_spec(id).and_then(|spec| spec.supports_video);
        spec(model).or_else(|| spec(model.split_once('/')?.1))
    }

    /// Legacy `getResolvedModelCapabilities(model).supportsVision`.
    pub(crate) fn vision(&self, model: &str) -> Option<bool> {
        if let Some(vision) = self
            .row(model)
            .filter(|row| row.members.is_none())
            .and_then(|row| row.vision)
        {
            return Some(vision);
        }
        let spec =
            |id: &str| crate::model_specs::model_spec(id).and_then(|spec| spec.supports_vision);
        spec(model).or_else(|| spec(model.split_once('/')?.1))
    }

    fn combo(&self, id: &str) -> Option<&CatalogRow> {
        self.row(id).filter(|row| row.members.is_some())
    }
}

/// Legacy `ComboVisionBridgeDecision`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ComboDecision {
    Process,
    Skip,
    NotCombo,
    NoVision,
}

/// Legacy `getComboVisionBridgeDecision` over the key's combos (also under
/// a `combo/` prefix).
pub(crate) fn combo_decision(model: &str, catalog: &VisionCatalog) -> ComboDecision {
    let combo = catalog
        .combo(model)
        .or_else(|| catalog.combo(model.strip_prefix("combo/")?));
    let Some(members) = combo.and_then(|combo| combo.members.as_ref()) else {
        return ComboDecision::NotCombo;
    };
    if members.is_empty() {
        return ComboDecision::NotCombo;
    }
    let capabilities: Vec<Option<bool>> = members
        .iter()
        .map(|member| catalog.vision(member))
        .collect();
    let seeing = capabilities
        .iter()
        .filter(|vision| **vision == Some(true))
        .count();
    if seeing == members.len() {
        ComboDecision::Skip
    } else if seeing > 0 {
        ComboDecision::Process
    } else if capabilities.contains(&None) {
        // Native listings often carry no modalities: a member of unknown
        // capability does not make the combo blind (no stubs, no reroute
        // of a combo the key can use), like the legacy bare-id guard.
        ComboDecision::NotCombo
    } else {
        ComboDecision::NoVision
    }
}

struct LatencyRecord {
    latency_ms: f64,
    timestamp: f64,
    success: bool,
}

#[derive(Default)]
struct KeyCaches {
    /// `(model, expires at)` of the last pick.
    selection: Option<(String, f64)>,
    /// When the "no candidate" answer expires.
    no_candidate_until: Option<f64>,
}

static LATENCY: LazyLock<Mutex<HashMap<String, Vec<LatencyRecord>>>> =
    LazyLock::new(Mutex::default);
static KEY_CACHES: LazyLock<Mutex<HashMap<String, KeyCaches>>> = LazyLock::new(Mutex::default);

const MAX_FALLBACK_ATTEMPTS: usize = 3;
const SELECTION_TTL_MS: f64 = 60_000.0;

/// Legacy `readNoCandidateCacheTtlMs`
/// (`OMNIROUTE_VISION_BRIDGE_NEGATIVE_CACHE_MS`, default 30 s).
fn no_candidate_ttl_ms() -> f64 {
    static TTL: LazyLock<f64> =
        LazyLock::new(
            || match std::env::var("OMNIROUTE_VISION_BRIDGE_NEGATIVE_CACHE_MS") {
                Ok(raw) if !js_trim(&raw).is_empty() => match js_trim(&raw).parse::<f64>() {
                    Ok(parsed) if parsed.is_finite() && parsed >= 0.0 => parsed.floor(),
                    _ => 30_000.0,
                },
                _ => 30_000.0,
            },
        );
    *TTL
}

fn now_ms() -> f64 {
    crate::bridge_cache::now_ms()
}

/// Legacy `recordLatency` (the last 100 attempts per model).
pub(crate) fn record_latency(model: &str, latency_ms: f64, success: bool) {
    let mut store = LATENCY
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let records = store.entry(model.to_owned()).or_default();
    records.push(LatencyRecord {
        latency_ms,
        timestamp: now_ms(),
        success,
    });
    if records.len() > 100 {
        let excess = records.len() - 100;
        records.drain(..excess);
    }
}

/// Legacy `calculateAverageLatency` and `calculateSuccessRate`.
fn latency_profile(model: &str, now: f64) -> (f64, f64) {
    let store = LATENCY
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let Some(records) = store.get(model).filter(|records| !records.is_empty()) else {
        return (f64::INFINITY, 1.0);
    };
    let recent: Vec<f64> = records
        .iter()
        .filter(|record| record.timestamp > now - 300_000.0 && record.success)
        .map(|record| record.latency_ms)
        .collect();
    let average = if recent.is_empty() {
        f64::INFINITY
    } else {
        recent.iter().sum::<f64>() / recent.len() as f64
    };
    let last = &records[records.len().saturating_sub(50)..];
    let successes = last.iter().filter(|record| record.success).count();
    (average, successes as f64 / last.len() as f64)
}

/// Legacy `getVisionCapableModels` + the score of `selectBestModel`, best
/// first: the key's seeing models that are not forced through the bridge.
fn ranked_candidates(catalog: &VisionCatalog) -> Vec<String> {
    let now = now_ms();
    let mut scored: Vec<(f64, String)> = catalog
        .rows
        .iter()
        .flatten()
        .filter(|row| row.members.is_none())
        .filter(|row| catalog.vision(&row.id) == Some(true) && !is_forced_model(&row.id))
        .filter_map(|row| {
            let alias = row.id.split('/').next().unwrap_or_default();
            let priority = if alias == "openai" || alias == "anthropic" {
                50.0
            } else if alias == "vertex" || alias == "gemini" {
                55.0
            } else if alias.starts_with("opencode-") {
                95.0
            } else {
                75.0
            };
            let (average, success_rate) = latency_profile(&row.id, now);
            (success_rate >= 0.5).then(|| {
                let latency = if average.is_infinite() {
                    10_000.0
                } else {
                    average
                };
                (priority * 1_000.0 + latency, row.id.clone())
            })
        })
        .collect();
    scored.sort_by(|a, b| a.0.total_cmp(&b.0));
    scored.into_iter().map(|(_, id)| id).collect()
}

/// Legacy `getBestVisionModel`.
pub(crate) fn best_vision_model(fixed: Option<&str>, catalog: &VisionCatalog) -> Option<String> {
    let virtual_combo = fixed.filter(|fixed| *fixed == "auto" || fixed.starts_with("auto/"));
    if let Some(fixed) = fixed.filter(|_| virtual_combo.is_none()) {
        if catalog.usable(fixed) != Some(false) {
            return Some(fixed.to_owned());
        }
    }
    let now = now_ms();
    let mut caches = KEY_CACHES
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let key = caches.entry(catalog.principal.clone()).or_default();
    if let Some((cached, expires_at)) = key.selection.clone() {
        if expires_at > now {
            // Legacy cachedModelRemainsAvailable.
            let available =
                cached.find('/').is_some_and(|at| at >= 1) && catalog.row(&cached).is_some();
            if available {
                match virtual_combo {
                    None => return Some(cached),
                    Some(combo) if catalog.usable(&cached) != Some(false) => {
                        return Some(combo.to_owned())
                    }
                    Some(_) => {}
                }
            }
        }
        key.selection = None;
    }
    if let Some(until) = key.no_candidate_until {
        if until > now {
            return None;
        }
        key.no_candidate_until = None;
    }
    let Some(best) = ranked_candidates(catalog).into_iter().next() else {
        let ttl = no_candidate_ttl_ms();
        if ttl > 0.0 {
            key.no_candidate_until = Some(now + ttl);
        }
        return None;
    };
    key.no_candidate_until = None;
    key.selection = Some((best.clone(), now + SELECTION_TTL_MS));
    Some(virtual_combo.map_or(best, str::to_owned))
}

/// Legacy `getFallbackModels`.
fn fallback_models(exclude: &str, catalog: &VisionCatalog) -> Vec<String> {
    ranked_candidates(catalog)
        .into_iter()
        .filter(|model| model != exclude)
        .take(MAX_FALLBACK_ATTEMPTS - 1)
        .collect()
}

// ---------------------------------------------------------------------------
// The describe calls.

/// What the bridge needs from the daemon.
pub(crate) trait VisionHost: Sync {
    /// One OpenAI chat completion through the daemon's router as the
    /// calling key: the answer's status and body text.
    fn complete(&self, body: Value) -> impl Future<Output = Result<(u16, String), String>> + Send;

    /// A public remote image's bytes and content type.
    fn fetch_image(
        &self,
        url: &str,
    ) -> impl Future<Output = Result<(Vec<u8>, String), String>> + Send;
}

/// Legacy `fetchRemoteImageAsDataUri` (without the downscale).
async fn remote_data_uri<H: VisionHost>(host: &H, url: &str) -> Result<String, String> {
    let (bytes, content_type) = host.fetch_image(url).await?;
    let media = js_trim(content_type.split(';').next().unwrap_or_default());
    let media = if media.is_empty() { "image/png" } else { media };
    Ok(format!(
        "data:{media};base64,{}",
        base64::engine::general_purpose::STANDARD.encode(bytes)
    ))
}

/// Legacy `callVisionModelSingle` (the routed OpenAI-compatible branch).
async fn describe_once<H: VisionHost>(
    host: &H,
    image: &str,
    model: &str,
    prompt: &str,
    timeout_ms: f64,
) -> Result<String, String> {
    let call = async {
        let mut image = resolve_image_as_data_uri(image)?;
        if is_claude_wire_model(model)
            && (image.starts_with("http://") || image.starts_with("https://"))
        {
            image = remote_data_uri(host, &image).await?;
        }
        let body = json!({
            "model": model,
            "stream": false,
            "messages": [{
                "role": "user",
                "content": [
                    {"type": "image_url", "image_url": {"url": image, "detail": "high"}},
                    {"type": "text", "text": prompt},
                ],
            }],
            "max_tokens": 300,
        });
        let (status, text) = host.complete(body).await?;
        if !(200..300).contains(&status) {
            return Err(format!("Vision API error {status}: {text}"));
        }
        describe_answer(&text)
    };
    let timeout = Duration::from_millis(timeout_ms.max(0.0) as u64);
    match tokio::time::timeout(timeout, call).await {
        Ok(result) => result,
        Err(_) => Err("Vision model call timed out".to_owned()),
    }
}

/// Legacy `callVisionModel`: the best usable model (the configured one when
/// the key can use it), then up to two fallbacks.
pub(crate) async fn call_vision_model<H: VisionHost>(
    host: &H,
    catalog: &VisionCatalog,
    image: &str,
    configured_model: &str,
    prompt: &str,
    timeout_ms: f64,
) -> Result<String, String> {
    call_vision_model_tracked(host, catalog, image, configured_model, prompt, timeout_ms)
        .await
        .map(|(text, _)| text)
}

/// [`call_vision_model`] with the model that answered (legacy
/// `onModelUsed`, which the video bridge reports).
pub(crate) async fn call_vision_model_tracked<H: VisionHost>(
    host: &H,
    catalog: &VisionCatalog,
    image: &str,
    configured_model: &str,
    prompt: &str,
    timeout_ms: f64,
) -> Result<(String, String), String> {
    let Some(first) = best_vision_model(Some(configured_model), catalog) else {
        return Err(
            "No vision-capable provider connected, cannot process image request".to_owned(),
        );
    };
    let mut models = vec![first.clone()];
    models.extend(fallback_models(&first, catalog));
    let mut last_error = None;
    for model in models.iter().take(MAX_FALLBACK_ATTEMPTS) {
        let started = Instant::now();
        match describe_once(host, image, model, prompt, timeout_ms).await {
            Ok(text) => {
                record_latency(model, started.elapsed().as_millis() as f64, true);
                return Ok((text, model.clone()));
            }
            Err(error) => {
                record_latency(model, started.elapsed().as_millis() as f64, false);
                last_error = Some(error);
            }
        }
    }
    Err(last_error.unwrap_or_else(|| "All vision models failed".to_owned()))
}

/// Legacy `ensureBase64ImagesForClaudeWire`: a reroute to a Claude-wire
/// provider inlines the top-level remote images of `messages` (fail-open).
pub(crate) async fn inline_images_for_claude_wire<H: VisionHost>(
    host: &H,
    body: &mut Value,
    model: &str,
) {
    if !is_claude_wire_model(model) {
        return;
    }
    let messages = body
        .get("messages")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    let parts: Vec<ImagePart> = extract_image_parts(messages)
        .into_iter()
        .filter(|part| part.path.is_none())
        .collect();
    if parts.is_empty() {
        return;
    }
    let resolved = futures_util::future::join_all(parts.iter().map(|part| async move {
        let normalized = resolve_image_as_data_uri(&part.image_url).ok()?;
        if normalized.starts_with("data:") {
            return None;
        }
        remote_data_uri(host, &normalized).await.ok()
    }))
    .await;
    if resolved.iter().all(Option::is_none) {
        return;
    }
    let Some(messages) = body.get_mut("messages").and_then(Value::as_array_mut) else {
        return;
    };
    let mut index = 0;
    for message in messages {
        let Some(content) = message.get_mut("content").and_then(Value::as_array_mut) else {
            continue;
        };
        for part in content {
            let kind = part.get("type").and_then(Value::as_str);
            if !matches!(kind, Some("image_url" | "image")) {
                continue;
            }
            if let (Some(Some(uri)), Some(object)) = (resolved.get(index), part.as_object_mut()) {
                object.insert("image_url".to_owned(), json!({"url": uri}));
            }
            index += 1;
        }
    }
}

// ---------------------------------------------------------------------------
// The guardrail (legacy VisionBridgeGuardrail.preCall).

/// What the bridge did to a request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum VisionOutcome {
    Unchanged,
    /// The whole request goes to a vision-capable model.
    Rerouted,
    /// The describe path ran over `parts` images with the configured
    /// `model` (legacy `imagesProcessed`, `visionModel`); `modified` when
    /// at least one image was replaced (a failed describe keeps its image).
    Described {
        parts: usize,
        model: String,
        modified: bool,
    },
}

impl VisionOutcome {
    /// Whether the request body changed.
    pub(crate) fn modified(&self) -> bool {
        match self {
            Self::Unchanged => false,
            Self::Rerouted => true,
            Self::Described { modified, .. } => *modified,
        }
    }

    /// The legacy `x-omniroute-modality-bridge` segment
    /// (`buildModalityBridgeHeader`) of a describe pass.
    pub(crate) fn header_segment(&self) -> Option<String> {
        match self {
            Self::Described { parts, model, .. } if *parts > 0 => Some(format!(
                "image->text;model={};parts={parts}",
                header_token(model)
            )),
            _ => None,
        }
    }
}

/// Legacy `headerModelToken`: the first 200 UTF-16 units, each one outside
/// `[A-Za-z0-9._~/-]` replaced by `_`.
pub(crate) fn header_token(value: &str) -> String {
    value
        .encode_utf16()
        .take(200)
        .map(|unit| match char::from_u32(u32::from(unit)) {
            Some(ch) if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '~' | '/' | '-') => {
                ch
            }
            _ => '_',
        })
        .collect()
}

/// Whether the bridge could act at all (a model, a container with an
/// image, the bridge switched on), checked before the key's catalog is read.
pub(crate) fn wants(body: &Value, settings: &ModalityBridgeSettings) -> bool {
    body.get("model")
        .and_then(Value::as_str)
        .is_some_and(|model| !model.is_empty())
        && request_messages(body).is_some_and(|messages| !messages.is_empty())
        && settings.vision().enabled
        && request_messages(body).is_some_and(|messages| !extract_image_parts(messages).is_empty())
}

/// Legacy `VisionBridgeGuardrail.preCall` (once the plan and the caller left
/// it on).
pub(crate) async fn run<H: VisionHost>(
    body: &mut Value,
    settings: &ModalityBridgeSettings,
    catalog: &VisionCatalog,
    host: &H,
) -> VisionOutcome {
    let Some(model) = body
        .get("model")
        .and_then(Value::as_str)
        .filter(|model| !model.is_empty())
        .map(str::to_owned)
    else {
        return VisionOutcome::Unchanged;
    };
    let is_auto = model == "auto" || model.starts_with("auto/");
    let mut forced = false;
    let mut decision = None;
    let mut requested_vision = None;
    if !is_auto {
        forced = is_forced_model(&model);
        requested_vision = catalog.vision(&model);
        let combo = if forced {
            ComboDecision::Process
        } else {
            combo_decision(&model, catalog)
        };
        decision = Some(combo);
        if combo == ComboDecision::Skip {
            return VisionOutcome::Unchanged;
        }
        if requested_vision == Some(true)
            && !forced
            && !matches!(combo, ComboDecision::Process | ComboDecision::NoVision)
        {
            return VisionOutcome::Unchanged;
        }
    }
    let Some(messages) = request_messages(body).filter(|messages| !messages.is_empty()) else {
        return VisionOutcome::Unchanged;
    };
    let runtime = settings.vision();
    if !runtime.enabled {
        return VisionOutcome::Unchanged;
    }
    let image_parts = extract_image_parts(messages);
    if image_parts.is_empty() {
        return VisionOutcome::Unchanged;
    }
    let reroute_text_only = settings.vision_reroute_text_only();
    let bare_unknown = !is_auto
        && !forced
        && !model.contains('/')
        && requested_vision.is_none()
        && decision == Some(ComboDecision::NotCombo);
    if bare_unknown {
        eprintln!(
            "VISION_BRIDGE vision capability unknown for bare model {model}; describing images and keeping the requested model"
        );
    }
    let reroute_eligible = reroute_text_only
        || (!bare_unknown
            && (matches!(
                decision,
                Some(ComboDecision::NotCombo | ComboDecision::NoVision)
            ) || is_auto)
            && !forced);
    if reroute_eligible && runtime.mode != VisionMode::Describe {
        let original_usable = if runtime.mode == VisionMode::Reroute {
            Some(false)
        } else {
            catalog.usable(&model)
        };
        if !(original_usable == Some(true) && !is_auto && !reroute_text_only) {
            let configured = settings.configured_vision_model();
            if let Some(best) =
                best_vision_model(configured.as_deref(), catalog).filter(|best| *best != model)
            {
                if catalog.usable(&best) == Some(false) && !best.starts_with("auto/") {
                    eprintln!(
                        "VISION_BRIDGE vision reroute target {best} has no usable credentials; describing images instead of rerouting {model}"
                    );
                } else {
                    inline_images_for_claude_wire(host, body, &best).await;
                    if let Some(object) = body.as_object_mut() {
                        object.insert("model".to_owned(), Value::String(best.clone()));
                    }
                    eprintln!(
                        "VISION_BRIDGE whole-request vision reroute {model} -> {best} for {} image(s)",
                        image_parts.len()
                    );
                    return VisionOutcome::Rerouted;
                }
            }
        }
    }
    let limit = runtime.max_images.max(0.0) as usize;
    let limited: Vec<&ImagePart> = image_parts.iter().take(limit).collect();
    let prompt = compose_vision_prompt(
        &runtime.prompt,
        last_user_text(messages),
        runtime.task_aware,
    );
    let cache_bounds = runtime.cache_enabled.then_some((
        runtime.cache_ttl_minutes * 60_000.0,
        runtime.cache_max_entries,
    ));
    let results =
        futures_util::future::join_all(limited.iter().enumerate().map(|(index, part)| {
            let prompt = &prompt;
            let runtime = &runtime;
            async move {
                let key = cache_bounds.map(|_| {
                    crate::bridge_cache::CacheKey::new().digest(
                        &part.image_url,
                        &runtime.prompt,
                        &runtime.model,
                    )
                });
                let cached = match (cache_bounds, &key) {
                    (Some((ttl, entries)), Some(key)) => {
                        crate::bridge_cache::with_shared(ttl, entries, f64::INFINITY, |cache| {
                            cache.get_entry(key, now_ms()).map(|entry| entry.value)
                        })
                    }
                    _ => None,
                };
                let cache_hit = cached.is_some();
                let description = match cached {
                    Some(description) => description,
                    None => {
                        let description = call_vision_model(
                            host,
                            catalog,
                            &part.image_url,
                            &runtime.model,
                            prompt,
                            runtime.timeout_ms,
                        )
                        .await?;
                        if let (Some((ttl, entries)), Some(key)) = (cache_bounds, &key) {
                            let entry = crate::bridge_cache::CacheEntry {
                                value: description.clone(),
                                producer_model: None,
                                metadata: None,
                            };
                            crate::bridge_cache::with_shared(
                                ttl,
                                entries,
                                f64::INFINITY,
                                |cache| {
                                    cache.set_entry(key, entry, now_ms());
                                },
                            );
                        }
                        description
                    }
                };
                crate::modality_bridge::record_bridge_use(
                    crate::modality_bridge::Modality::Vision,
                    crate::modality_bridge::BridgeUse {
                        cache_hit,
                        ..Default::default()
                    },
                );
                let max_chars = runtime.max_chars;
                let capped = if max_chars > 0.0 && utf16_len(&description) as f64 > max_chars {
                    format!("{}…", utf16_prefix(&description, max_chars as usize))
                } else {
                    description
                };
                Ok::<String, String>(format!("[Image {}]: {capped}", index + 1))
            }
        }))
        .await;
    let mut descriptions: Vec<Option<String>> = results
        .into_iter()
        .enumerate()
        .map(|(index, result)| match result {
            Ok(description) => Some(description),
            Err(error) => {
                eprintln!(
                    "VISION-BRIDGE failed to get description for image {}: {error}",
                    index + 1
                );
                crate::modality_bridge::record_bridge_use(
                    crate::modality_bridge::Modality::Vision,
                    crate::modality_bridge::BridgeUse {
                        failure: true,
                        ..Default::default()
                    },
                );
                None
            }
        })
        .collect();
    if descriptions.iter().all(Option::is_none)
        && matches!(
            decision,
            Some(ComboDecision::Process | ComboDecision::NoVision)
        )
    {
        for (index, description) in descriptions.iter_mut().enumerate() {
            *description = Some(format!(
                "[Image {}]: (unavailable — no vision-capable provider connected)",
                index + 1
            ));
        }
    }
    // Nothing described: every image stays, the body is untouched.
    let modified = descriptions.iter().any(Option::is_some);
    if modified {
        replace_image_parts(body, &descriptions);
    }
    VisionOutcome::Described {
        parts: descriptions.len(),
        model: runtime.model.clone(),
        modified,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ORACLE: &str = include_str!("vision_bridge_oracle.json");

    fn path_json(path: &[PathStep]) -> Value {
        Value::Array(
            path.iter()
                .map(|step| match step {
                    PathStep::Key(key) => json!(key),
                    PathStep::Index(index) => json!(index),
                })
                .collect(),
        )
    }

    // scripts/legacy-oracle/oracles/vision-bridge-oracle.mjs
    #[test]
    fn image_parts_are_extracted_and_replaced_like_the_legacy() {
        let oracle: Value = serde_json::from_str(ORACLE).unwrap();
        let sets: [Vec<Option<&str>>; 4] = [
            vec![],
            vec![Some("[Image 1]: one")],
            vec![Some("[Image 1]: one"), None, Some("[Image 3]: three")],
            ["a", "b", "c", "d", "e", "f"].map(Some).to_vec(),
        ];
        for case in oracle["extract"].as_array().unwrap() {
            let body = &case["body"];
            let messages = body
                .get("messages")
                .or_else(|| body.get("input"))
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let parts: Vec<Value> = extract_image_parts(&messages)
                .into_iter()
                .map(|part| {
                    let mut out = json!({
                        "messageIndex": part.message_index,
                        "partIndex": part.part_index,
                        "imageUrl": part.image_url,
                        "imageType": part.image_type,
                    });
                    if let Some(path) = &part.path {
                        out["path"] = path_json(path);
                    }
                    out
                })
                .collect();
            assert_eq!(Value::Array(parts), case["messages"]["ok"], "{body}");
            for (set, expected) in sets.iter().zip(case["replaced"].as_array().unwrap()) {
                let mut replaced = body.clone();
                let descriptions: Vec<Option<String>> =
                    set.iter().map(|d| d.map(str::to_owned)).collect();
                replace_image_parts(&mut replaced, &descriptions);
                assert_eq!(replaced, expected["ok"], "{body} {set:?}");
            }
        }
    }

    #[test]
    fn prompts_forced_models_wire_formats_and_cache_keys_match_the_legacy() {
        let oracle: Value = serde_json::from_str(ORACLE).unwrap();
        for case in oracle["prompts"].as_array().unwrap() {
            let out = compose_vision_prompt(
                case["base"].as_str().unwrap(),
                case["text"].as_str(),
                case["taskAware"].as_bool().unwrap(),
            );
            assert_eq!(out, case["out"].as_str().unwrap());
        }
        for case in oracle["models"].as_array().unwrap() {
            let model = case["model"].as_str().unwrap();
            assert_eq!(
                is_forced_model(model),
                case["forced"].as_bool().unwrap(),
                "{model}"
            );
        }
        let wire: Vec<&str> = oracle["claudeWire"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        assert_eq!(wire, CLAUDE_WIRE_PROVIDERS);
        for case in oracle["claudeWireModels"].as_array().unwrap() {
            let model = case["model"].as_str().unwrap();
            assert_eq!(
                is_claude_wire_model(model),
                case["claude"].as_bool().unwrap(),
                "{model}"
            );
        }
        for case in oracle["cacheKeys"].as_array().unwrap() {
            let mut key = crate::bridge_cache::CacheKey::new();
            if let Some(options) = case["options"].as_object() {
                for (name, value) in options {
                    match name.as_str() {
                        "kind" => key = key.kind(value.as_str().unwrap()),
                        "analysisMode" => key = key.analysis_mode(value.as_str().unwrap()),
                        other => {
                            let name = Box::leak(other.to_owned().into_boxed_str());
                            key = key.option(name, value.clone());
                        }
                    }
                }
            }
            let digest = key.digest(
                case["ref"].as_str().unwrap(),
                case["prompt"].as_str().unwrap(),
                case["model"].as_str().unwrap(),
            );
            assert_eq!(digest, case["key"].as_str().unwrap(), "{case}");
        }
    }

    #[test]
    fn describe_answers_parse_like_the_legacy() {
        let oracle: Value = serde_json::from_str(ORACLE).unwrap();
        for case in oracle["answers"].as_array().unwrap() {
            let raw = case["raw"].as_str().unwrap();
            let expected = match case["extracted"].get("ok") {
                Some(text) => Ok(text.as_str().unwrap().to_owned()),
                None => Err(case["extracted"]["error"].as_str().unwrap().to_owned()),
            };
            assert_eq!(describe_answer(raw), expected, "{raw}");
        }
    }

    type Answer = Result<(u16, String), String>;
    type Scripted<'a> = (&'a str, Result<(u16, &'a str), &'a str>);
    type Row<'a> = (&'a str, Option<bool>, Option<&'a [&'a str]>);

    struct FakeHost {
        answers: Mutex<Vec<(String, Answer)>>,
        calls: Mutex<Vec<Value>>,
    }

    impl FakeHost {
        fn new(answers: Vec<Scripted>) -> Self {
            Self {
                answers: Mutex::new(
                    answers
                        .into_iter()
                        .map(|(model, answer)| {
                            (
                                model.to_owned(),
                                answer
                                    .map(|(status, text)| (status, text.to_owned()))
                                    .map_err(str::to_owned),
                            )
                        })
                        .collect(),
                ),
                calls: Mutex::new(Vec::new()),
            }
        }
    }

    impl VisionHost for FakeHost {
        async fn complete(&self, body: Value) -> Result<(u16, String), String> {
            let model = body["model"].as_str().unwrap_or_default().to_owned();
            self.calls.lock().unwrap().push(body);
            self.answers
                .lock()
                .unwrap()
                .iter()
                .find(|(answering, _)| *answering == model)
                .map(|(_, answer)| answer.clone())
                .unwrap_or_else(|| Err("no answer".to_owned()))
        }

        async fn fetch_image(&self, url: &str) -> Result<(Vec<u8>, String), String> {
            if url.ends_with(".png") {
                Ok((vec![1, 2, 3], "image/png; charset=binary".to_owned()))
            } else {
                Err("blocked".to_owned())
            }
        }
    }

    fn catalog(principal: &str, rows: &[Row]) -> VisionCatalog {
        VisionCatalog {
            principal: principal.to_owned(),
            rows: Some(
                rows.iter()
                    .map(|(id, vision, members)| CatalogRow {
                        id: (*id).to_owned(),
                        vision: *vision,
                        audio: None,
                        video: None,
                        members: members
                            .map(|members| members.iter().map(|m| (*m).to_owned()).collect()),
                    })
                    .collect(),
            ),
        }
    }

    fn settings(rows: Value) -> ModalityBridgeSettings {
        serde_json::from_value(rows).unwrap()
    }

    fn image_request(model: &str) -> Value {
        json!({
            "model": model,
            "messages": [{"role": "user", "content": [
                {"type": "text", "text": "What is in the picture?"},
                {"type": "image_url", "image_url": {"url": "https://example.com/cat.png"}},
                {"type": "image_url", "image_url": {"url": "data:image/jpeg;base64,abc"}},
            ]}],
        })
    }

    #[tokio::test]
    async fn a_mixed_combo_gets_descriptions_from_the_configured_model() {
        let catalog = catalog(
            "key-describe",
            &[
                ("team", None, Some(&["zai/glm-5", "openai/gpt-4o"][..])),
                ("zai/glm-5", Some(false), None),
                ("openai/gpt-4o", Some(true), None),
                ("openai/gpt-4o-mini", Some(true), None),
            ],
        );
        let host = FakeHost::new(vec![(
            "openai/gpt-4o-mini",
            Ok((
                200,
                r#"{"choices":[{"message":{"content":" A cat on a mat. "}}]}"#,
            )),
        )]);
        let settings = settings(
            json!({"modalityBridgeCacheEnabled": false, "modalityBridgeVisionMaxChars": 100}),
        );
        let mut body = image_request("team");
        let outcome = run(&mut body, &settings, &catalog, &host).await;
        assert_eq!(
            outcome.header_segment().as_deref(),
            Some("image->text;model=openai/gpt-4o-mini;parts=2")
        );
        assert!(outcome.modified());
        let content = &body["messages"][0]["content"];
        assert_eq!(
            content[1],
            json!({"type": "text", "text": "[Image 1]: A cat on a mat."})
        );
        assert_eq!(
            content[2],
            json!({"type": "text", "text": "[Image 2]: A cat on a mat."})
        );
        assert_eq!(body["model"], "team");
        let calls = host.calls.lock().unwrap();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0]["stream"], false);
        assert_eq!(calls[0]["max_tokens"], 300);
        assert_eq!(
            calls[0]["messages"][0]["content"][0]["image_url"]["detail"],
            "high"
        );
        let prompt = calls[0]["messages"][0]["content"][1]["text"]
            .as_str()
            .unwrap();
        assert!(prompt.ends_with("The user asked: \"What is in the picture?\". Focus your description on what is relevant to answering this, and transcribe any text visible in the image."));
    }

    #[tokio::test]
    async fn a_text_only_model_is_rerouted_unless_its_key_can_use_it() {
        let rows: &[Row] = &[
            ("deepseek/deepseek-chat", Some(false), None),
            ("zai/glm-4.5v", Some(true), None),
            ("gemini/gemini-2.5-flash", Some(true), None),
        ];
        // The key can use the text-only model: the auto mode keeps it and
        // describes with the best seeing model, as the configured one is not
        // listed for the key.
        let host = FakeHost::new(vec![(
            "gemini/gemini-2.5-flash",
            Ok((
                200,
                "data: {\"choices\":[{\"delta\":{\"content\":\"A cat\"}}]}\n\ndata: [DONE]",
            )),
        )]);
        let mut kept = image_request("deepseek/deepseek-chat");
        let outcome = run(
            &mut kept,
            &settings(json!({"modalityBridgeVisionModel": "missing/model"})),
            &catalog("key-keep", rows),
            &host,
        )
        .await;
        assert!(matches!(
            outcome,
            VisionOutcome::Described { modified: true, .. }
        ));
        assert_eq!(kept["model"], "deepseek/deepseek-chat");
        assert_eq!(
            kept["messages"][0]["content"][2]["text"],
            "[Image 2]: A cat"
        );
        // The reroute mode skips that guard: gemini outranks zai.
        let mut rerouted = image_request("deepseek/deepseek-chat");
        let outcome = run(
            &mut rerouted,
            &settings(json!({"modalityBridgeVisionMode": "reroute"})),
            &catalog("key-reroute", rows),
            &host,
        )
        .await;
        assert_eq!(outcome, VisionOutcome::Rerouted);
        assert_eq!(rerouted["model"], "gemini/gemini-2.5-flash");
        // A configured Claude-wire target inlines the remote image.
        let mut inlined = image_request("deepseek/deepseek-chat");
        run(
            &mut inlined,
            &settings(json!({"modalityBridgeVisionMode": "reroute", "visionBridgeModel": " zai/glm-4.5v "})),
            &catalog("key-inline", rows),
            &host,
        )
        .await;
        assert_eq!(inlined["model"], "zai/glm-4.5v");
        assert_eq!(
            inlined["messages"][0]["content"][1]["image_url"],
            json!({"url": "data:image/png;base64,AQID"})
        );
    }

    #[test]
    fn a_combo_with_members_of_unknown_capability_is_not_blind() {
        let catalog = catalog(
            "key-unknown",
            &[
                ("mixed", None, Some(&["acme/one", "openai/gpt-4o"][..])),
                ("unknown", None, Some(&["acme/one", "acme/two"][..])),
                ("blind", None, Some(&["acme/two"][..])),
                ("acme/one", None, None),
                ("acme/two", Some(false), None),
                ("openai/gpt-4o", Some(true), None),
            ],
        );
        assert_eq!(combo_decision("mixed", &catalog), ComboDecision::Process);
        assert_eq!(
            combo_decision("combo/unknown", &catalog),
            ComboDecision::NotCombo
        );
        assert_eq!(combo_decision("blind", &catalog), ComboDecision::NoVision);
        assert_eq!(
            combo_decision("acme/one", &catalog),
            ComboDecision::NotCombo
        );
    }

    #[tokio::test]
    async fn a_combo_without_seeing_members_gets_stubs_when_describing_fails() {
        let catalog = catalog(
            "key-stub",
            &[
                ("blind", None, Some(&["deepseek/deepseek-chat"][..])),
                ("deepseek/deepseek-chat", Some(false), None),
            ],
        );
        let host = FakeHost::new(vec![]);
        let mut body = image_request("blind");
        let outcome = run(&mut body, &settings(json!({})), &catalog, &host).await;
        assert!(matches!(
            outcome,
            VisionOutcome::Described { modified: true, .. }
        ));
        assert_eq!(
            body["messages"][0]["content"][1]["text"],
            "[Image 1]: (unavailable — no vision-capable provider connected)"
        );
    }

    #[tokio::test]
    async fn seeing_models_and_disabled_bridges_are_left_alone() {
        let catalog = catalog("key-skip", &[("openai/gpt-4o", Some(true), None)]);
        let host = FakeHost::new(vec![]);
        let mut body = image_request("openai/gpt-4o");
        let original = body.clone();
        assert_eq!(
            run(&mut body, &settings(json!({})), &catalog, &host).await,
            VisionOutcome::Unchanged
        );
        let off = settings(json!({"visionBridgeEnabled": false}));
        let mut body = image_request("deepseek/deepseek-chat");
        assert!(!wants(&body, &off));
        assert_eq!(
            run(&mut body, &off, &catalog, &host).await,
            VisionOutcome::Unchanged
        );
        assert_eq!(body["messages"], original["messages"]);
        assert!(host.calls.lock().unwrap().is_empty());
    }

    #[test]
    fn the_last_user_text_skips_blank_turns() {
        let messages = vec![
            json!({"role": "user", "content": "first"}),
            json!({"role": "user", "content": [{"type": "input_image"}, {"type": "input_text", "text": " second "}]}),
            json!({"role": "assistant", "content": "answer"}),
            json!({"role": "user", "content": "   "}),
        ];
        assert_eq!(last_user_text(&messages), Some(" second "));
    }
}
