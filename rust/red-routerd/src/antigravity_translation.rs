//! OpenAI Chat Completions served by an Antigravity (Cloud Code) account.
//!
//! Ports of the legacy `openaiToAntigravityRequest` (the Cloud Code envelope
//! around the Gemini body `gemini_translation` builds), the Antigravity side
//! of `geminiToOpenAIResponse` (streams, through the shared stream state) and
//! the SSE collector of the Antigravity executor (`sseCollect.ts`, whole
//! answers), pinned by `antigravity_translation_oracle.json`. Antigravity
//! answers are always Cloud Code SSE, also for a non-streaming caller.
//!
//! A request is refused only where the legacy translator throws; an OpenAI
//! field the legacy drops is dropped.
//!
//! Deliberate differences from the legacy:
//! - A tool call the upstream gave no id is named `call_agy_<random>_<n>`;
//!   the legacy `<name>-<ms>-<n>` can collide in the signature store.
//! - A streamed answer reports the routed model, and its usage is a separate
//!   chunk sent on `stream_options.include_usage`; the legacy puts the
//!   upstream `modelVersion` and the usage on the finish chunk.
//! - A stream that ends before a finish reason is an error: the accounted
//!   path settles on the terminal usage frame.
//! - A whole answer keeps `reasoning_content`, the cached token count and the
//!   thought signatures of its tool calls; the legacy collector drops them.
//! - Account session ids prefer the account email, then the encrypted
//!   imported identity digest, then the connection id.
use crate::{
    accounting::ChatUsage,
    control_plane::ControlPlane,
    gemini_translation::{
        self, count, decode_frame, finish_reason, frame_end, id_str, nullish, number,
        strip_zero_width_value, truthy, usage_value, whole_textual_tool_call, CallIds,
        RequestOptions, Signatureless, StreamState, ToolNames, MAX_BUFFER,
    },
    usage_stream::UsageContext,
    ProviderLoadGuard, HEADER_TIMEOUT,
};
use axum::body::{Body, Bytes};
use futures_util::{stream, Stream, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    io,
    pin::Pin,
    time::{SystemTime, UNIX_EPOCH},
};
use tokio::sync::{mpsc, OwnedSemaphorePermit};

pub(crate) const MAX_TOOL_CALLS: usize = 128;
const MAX_SIGNATURE_BYTES: usize = 65_536;
/// Legacy `ANTIGRAVITY_DEFAULT_SYSTEM`.
const DEFAULT_SYSTEM: &str = "You are Antigravity, a powerful agentic AI coding assistant designed by the Google Deepmind team working on Advanced Agentic Coding.\nYou are pair programming with a USER to solve their coding task. The task may require creating a new codebase, modifying or debugging an existing codebase, or simply answering a question.\n**Absolute paths only**\n**Proactiveness**";
/// Legacy `ANTIGRAVITY_CLAUDE_MAX_OUTPUT_TOKENS`: the output cap observed on
/// the Antigravity wrapper around Claude models.
const CLAUDE_MAX_OUTPUT_TOKENS: f64 = 16_384.0;
/// Legacy `GEMINI_BUILTIN_TOOL_NAMES`: Cloud Code refuses a built-in tool
/// name among the function declarations.
const BUILTIN_TOOL_NAMES: [&str; 4] = ["google_search", "web_search", "search_web", "googleSearch"];
type Source = Pin<Box<dyn Stream<Item = Result<Bytes, reqwest::Error>> + Send>>;

// Keep Messages signatures out of the raw Chat/Responses tool-id namespace.
const MESSAGE_KEY_PREFIX: &str = "rr:messages:v1:";

/// A tool call id the signature store accepts as a key.
fn storable_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 512
        && !id.chars().any(char::is_control)
        && !id.starts_with(MESSAGE_KEY_PREFIX)
}

/// The legacy Gemini-to-Claude translator stores each thought signature
/// under the same tool_use id it issues. The Chat pivot can otherwise turn
/// both "fc.a" and "fc/a" into "fc_a". Issue a fresh Messages-safe id before
/// either storage or delivery, independently for each answering attempt.
struct MessagesTurn {
    namespace: String,
    nonce: String,
    sequence: u64,
}

impl MessagesTurn {
    fn new(tenant: &str) -> Result<Self, ()> {
        if tenant.is_empty() {
            return Err(());
        }
        Ok(Self {
            namespace: format!(
                "{MESSAGE_KEY_PREFIX}{}:",
                hex::encode(Sha256::digest(tenant.as_bytes()))
            ),
            nonce: random_hex(16)?,
            sequence: 0,
        })
    }

    fn key(&self, id: &str) -> String {
        format!("{}{id}", self.namespace)
    }

    fn issue_ids(&mut self, chunks: &mut [Value], signatures: &mut Vec<(String, String)>) {
        let mut issued = HashMap::new();
        for chunk in chunks {
            for choice in chunk["choices"].as_array_mut().into_iter().flatten() {
                let field = if choice.get("delta").is_some() {
                    "delta"
                } else {
                    "message"
                };
                let Some(calls) = choice
                    .get_mut(field)
                    .and_then(|part| part.get_mut("tool_calls"))
                    .and_then(Value::as_array_mut)
                else {
                    continue;
                };
                for call in calls {
                    let Some(Value::String(id)) = call.get_mut("id") else {
                        continue;
                    };
                    let next = format!("toolu_{}_{}", self.nonce, self.sequence);
                    self.sequence += 1;
                    let original = std::mem::replace(id, next.clone());
                    // Two upstream calls with exactly the same id in one
                    // payload cannot be paired unambiguously. Sign neither.
                    issued
                        .entry(original)
                        .and_modify(|wire| *wire = None)
                        .or_insert(Some(next));
                }
            }
        }
        signatures.retain_mut(|(id, _)| {
            let Some(Some(wire)) = issued.remove(id) else {
                return false;
            };
            *id = wire;
            true
        });
    }
}

/// The account whose stored thought signatures a conversation replays.
pub(crate) struct SignatureContext {
    control: ControlPlane,
    provider_id: String,
    messages: Option<MessagesTurn>,
}

impl SignatureContext {
    pub(crate) fn new(
        control: ControlPlane,
        provider_id: String,
        messages_tenant: Option<&str>,
    ) -> Result<Self, ()> {
        Ok(Self {
            control,
            provider_id,
            messages: messages_tenant.map(MessagesTurn::new).transpose()?,
        })
    }

    pub(crate) fn issue_ids(
        &mut self,
        chunks: &mut [Value],
        signatures: &mut Vec<(String, String)>,
    ) {
        if let Some(turn) = self.messages.as_mut() {
            turn.issue_ids(chunks, signatures);
        }
    }

    pub(crate) async fn load(
        &self,
        ids: &[String],
    ) -> Result<HashMap<String, String>, &'static str> {
        let Some(turn) = &self.messages else {
            return self
                .control
                .antigravity_thought_signatures(&self.provider_id, ids)
                .await;
        };
        let keys: Vec<_> = ids.iter().map(|id| turn.key(id)).collect();
        let mut stored = self
            .control
            .antigravity_thought_signatures(&self.provider_id, &keys)
            .await?;
        Ok(ids
            .iter()
            .zip(keys)
            .filter_map(|(id, key)| stored.remove(&key).map(|signature| (id.clone(), signature)))
            .collect())
    }

    /// Keep the signatures of the tool calls an answer made; what the store
    /// would refuse as a key or a value is left out.
    pub(crate) async fn store(&self, signatures: &[(String, String)]) -> Result<(), ()> {
        let storable: Vec<(String, String)> = signatures
            .iter()
            .filter(|(id, signature)| {
                storable_id(id) && !signature.is_empty() && signature.len() <= MAX_SIGNATURE_BYTES
            })
            .take(MAX_TOOL_CALLS)
            .map(|(id, signature)| {
                (
                    self.messages
                        .as_ref()
                        .map_or_else(|| id.clone(), |turn| turn.key(id)),
                    signature.clone(),
                )
            })
            .collect();
        if storable.is_empty() {
            return Ok(());
        }
        self.control
            .store_antigravity_thought_signatures(&self.provider_id, &storable)
            .await
            .map_err(|_| ())
    }
}

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "invalid or unsupported Antigravity stream",
    )
}

fn random_hex(bytes: usize) -> Result<String, ()> {
    let mut value = vec![0u8; bytes];
    getrandom::fill(&mut value).map_err(|_| ())?;
    Ok(hex::encode(value))
}

fn now_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis())
}

/// The ids of the tool calls in the history whose stored thought signatures
/// the request may replay: every id the store accepts as a key, once.
pub(crate) fn historical_tool_call_ids(
    input: &Value,
    messages_client: bool,
) -> Result<Vec<String>, ()> {
    let mut ids: Vec<String> = Vec::new();
    let mut ambiguous = HashSet::new();
    let messages = input
        .get("messages")
        .and_then(Value::as_array)
        .into_iter()
        .flatten();
    for message in messages {
        let calls = message
            .get("tool_calls")
            .and_then(Value::as_array)
            .into_iter()
            .flatten();
        for call in calls {
            let Some(id) = call.get("id").and_then(Value::as_str) else {
                continue;
            };
            if messages_client {
                // Do not guess which prior turn owns a reused id or attempt
                // to unsanitize old ids from an unrelated provider.
                if !id.starts_with("toolu_") || id.len() > 64 || !storable_id(id) {
                    continue;
                }
                if ids.iter().any(|seen| seen == id) {
                    ambiguous.insert(id);
                    continue;
                }
            }
            if ids.len() < MAX_TOOL_CALLS && storable_id(id) && !ids.iter().any(|seen| seen == id) {
                ids.push(id.to_owned());
            }
        }
    }
    ids.retain(|id| !ambiguous.contains(id.as_str()));
    Ok(ids)
}

/// Legacy `SignatureCacheMode` (`antigravitySignatureCacheMode`): the stored
/// thought signature, or under a bypass mode a valid one the client resent.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SignatureCacheMode {
    #[default]
    Enabled,
    Bypass,
    BypassStrict,
}

impl SignatureCacheMode {
    /// Legacy `normalizeSignatureCacheMode`: anything else is enabled.
    pub(crate) fn normalize(value: &Value) -> Self {
        match value.as_str() {
            Some("bypass") => Self::Bypass,
            Some("bypass-strict") => Self::BypassStrict,
            _ => Self::Enabled,
        }
    }
}

/// The stored signatures of a conversation and the mode that picks between
/// them and the client's.
#[derive(Clone, Copy)]
pub(crate) struct Signatures<'a> {
    pub(crate) stored: &'a HashMap<String, String>,
    pub(crate) mode: SignatureCacheMode,
}

/// Legacy `decodeSignature`: an `R`/`E`-prefixed canonical base64 payload.
fn decode_signature(signature: &str) -> Option<Vec<u8>> {
    use base64::Engine as _;
    let payload = signature
        .strip_prefix('R')
        .or_else(|| signature.strip_prefix('E'))?;
    let body = payload.trim_end_matches('=');
    if payload.is_empty()
        || payload.len() - body.len() > 2
        || payload.len() % 4 == 1
        || !body
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'/'))
    {
        return None;
    }
    let decoded = base64::engine::general_purpose::STANDARD_NO_PAD
        .decode(body)
        .ok()
        .filter(|decoded| !decoded.is_empty())?;
    let canonical = base64::engine::general_purpose::STANDARD_NO_PAD.encode(&decoded);
    (canonical == body).then_some(decoded)
}

/// Legacy `readVarint`.
fn read_varint(buffer: &[u8], start: usize) -> Option<(usize, usize)> {
    let mut result = 0_usize;
    let mut shift = 0;
    let mut offset = start;
    while offset < buffer.len() && shift < 35 {
        let byte = buffer[offset];
        result |= usize::from(byte & 0x7f) << shift;
        offset += 1;
        if byte & 0x80 == 0 {
            return Some((offset, result));
        }
        shift += 7;
    }
    None
}

/// Legacy `isValidBasicGeminiThoughtSignature`.
pub(crate) fn is_valid_basic_thought_signature(signature: &str) -> bool {
    decode_signature(signature).is_some_and(|decoded| decoded[0] == 0x12)
}

/// Legacy `isValidFullGeminiThoughtSignature`: the nested protobuf lengths
/// account for every byte.
pub(crate) fn is_valid_full_thought_signature(signature: &str) -> bool {
    let Some(decoded) = decode_signature(signature).filter(|decoded| decoded[0] == 0x12) else {
        return false;
    };
    let Some((start, length)) = read_varint(&decoded, 1) else {
        return false;
    };
    if start.saturating_add(length) != decoded.len() {
        return false;
    }
    let inner = &decoded[start..];
    if inner.first() != Some(&0x0a) {
        return false;
    }
    read_varint(inner, 1).is_some_and(|(next, length)| next.saturating_add(length) == inner.len())
}

/// Legacy `extractClientThoughtSignature`: the signature a client resent
/// on a tool call or its function.
fn client_thought_signature(call: &Value) -> Option<&str> {
    let function = call.get("function");
    [
        call.get("thoughtSignature"),
        call.get("thought_signature"),
        function.and_then(|function| function.get("thoughtSignature")),
        function.and_then(|function| function.get("thought_signature")),
    ]
    .into_iter()
    .find(|value| truthy(*value))?
    .and_then(Value::as_str)
}

/// Legacy `resolveGeminiThoughtSignature`: the signature a historical tool
/// call is replayed with. Without a store nothing is replayed.
pub(crate) fn resolve_signature<'a>(
    signatures: Option<Signatures<'a>>,
    id: Option<&str>,
    call: &'a Value,
) -> Option<&'a str> {
    let signatures = signatures?;
    let stored = id
        .and_then(|id| signatures.stored.get(id))
        .map(String::as_str)
        .filter(|signature| !signature.is_empty() && signature.len() <= MAX_SIGNATURE_BYTES);
    let client =
        client_thought_signature(call).filter(|signature| signature.len() <= MAX_SIGNATURE_BYTES);
    match (client, signatures.mode) {
        (Some(client), SignatureCacheMode::Bypass) if is_valid_basic_thought_signature(client) => {
            Some(client)
        }
        (Some(client), SignatureCacheMode::BypassStrict)
            if is_valid_full_thought_signature(client) =>
        {
            Some(client)
        }
        _ => stored,
    }
}

/// Legacy `ensureHistoryEndsWithUser`: Cloud Code refuses a history that
/// ends on a model turn. A trailing tool call gets a result per call, any
/// other model turn a user turn, each saying `Continue.`.
fn end_with_user(contents: &mut Vec<Value>) {
    let Some(last) = contents.last().filter(|last| last["role"] == "model") else {
        return;
    };
    let responses: Vec<Value> = last["parts"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|part| part.get("functionCall"))
        .map(|call| {
            let mut response = json!({
                "name": id_str(call.get("name")).unwrap_or("tool"),
                "response": {"result": "Continue."},
            });
            if let Some(id) = call.get("id").filter(|id| truthy(Some(*id))) {
                response["id"] = id.clone();
            }
            json!({"functionResponse": response})
        })
        .collect();
    let parts = if responses.is_empty() {
        vec![json!({"text": "Continue."})]
    } else {
        responses
    };
    contents.push(json!({"role": "user", "parts": parts}));
}

/// Legacy antigravityIdentity.ts: signed 64-bit FNV-1a over UTF-8. Keys come
/// from the selected account, never the project, token or a Chat field.
#[derive(Clone, Copy)]
pub(crate) struct AccountSession(i64);

impl AccountSession {
    /// No additional raw identity has to leave the encrypted legacy record.
    pub(crate) fn imported_key(
        data: &serde_json::Map<String, Value>,
    ) -> Result<Option<i64>, &'static str> {
        let mut key = None;
        for field in ["email", "accountId"] {
            let Some(value) = data.get(field).filter(|v| !v.is_null()) else {
                continue;
            };
            let id = value
                .as_str()
                .ok_or("invalid legacy Antigravity account identity")?;
            if key.is_none() {
                key = Self::derive(Some(id)).map(|session| session.0);
            }
        }
        Ok(key)
    }

    pub(crate) fn resolve(
        provider: &str,
        email: Option<&str>,
        imported: Option<i64>,
    ) -> Option<Self> {
        if !matches!(provider, "agy" | "antigravity") {
            return None;
        }
        Self::derive(email).or_else(|| imported.map(Self))
    }

    pub(crate) fn derive(account_key: Option<&str>) -> Option<Self> {
        let key = account_key.map(str::trim).filter(|key| !key.is_empty())?;
        let mut hash = -3_750_763_034_362_895_579_i64;
        for byte in key.bytes() {
            hash = (hash ^ i64::from(byte)).wrapping_mul(1_099_511_628_211);
        }
        Some(Self(hash))
    }
}

fn session_id(account: Option<AccountSession>) -> Result<String, ()> {
    if let Some(AccountSession(hash)) = account {
        return Ok(hash.to_string());
    }
    // Legacy generateAntigravitySessionId rejects the partial final bucket.
    const RANGE: u64 = 9_000_000_000_000_000_000;
    const LIMIT: u64 = u64::MAX - u64::MAX % RANGE;
    loop {
        let mut bytes = [0; 8];
        getrandom::fill(&mut bytes).map_err(|_| ())?;
        let value = u64::from_be_bytes(bytes);
        if value < LIMIT {
            return Ok(format!("-{}", value % RANGE));
        }
    }
}

/// The native Cloud Code executor honors an explicit nonempty session first,
/// including one already assigned by translation or a previous billing retry.
pub(crate) fn ensure_session(
    envelope: &mut Value,
    account: Option<AccountSession>,
) -> Result<(), ()> {
    let Some(request) = envelope.get_mut("request").and_then(Value::as_object_mut) else {
        return Ok(());
    };
    if let Some(Value::String(explicit)) = request.get_mut("sessionId") {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() {
            if trimmed.len() != explicit.len() {
                *explicit = trimmed.to_owned();
            }
            return Ok(());
        }
    }
    request.insert("sessionId".to_owned(), Value::String(session_id(account)?));
    Ok(())
}

/// Legacy `openaiToAntigravityRequest`: the Cloud Code envelope of an
/// OpenAI chat body for the connection selected by this attempt.
pub(crate) fn routed_request(
    input: &Value,
    model: &str,
    project: Option<&str>,
    signatures: Option<Signatures<'_>>,
    account: Option<AccountSession>,
) -> Result<Value, ()> {
    let translated = gemini_translation::request(
        input,
        model,
        RequestOptions {
            strip_function_call_id: false,
            cloud_code: true,
            // With the bypass sentinel every call is sent natively.
            signatureless: Signatureless::Native,
            signatures,
        },
    )?;
    let body = input.as_object().ok_or(())?;
    let Value::Object(mut inner) = translated.body else {
        return Err(());
    };
    let claude = model.to_lowercase().contains("claude");
    let requested = nullish(body.get("max_tokens"), body.get("max_completion_tokens"));
    let mut config = match inner.remove("generationConfig") {
        Some(Value::Object(config)) => config,
        _ => Map::new(),
    };
    if claude {
        let tokens = requested
            .and_then(Value::as_f64)
            .filter(|tokens| tokens.is_finite() && *tokens >= 1.0)
            .map_or(CLAUDE_MAX_OUTPUT_TOKENS, |tokens| {
                tokens.floor().min(CLAUDE_MAX_OUTPUT_TOKENS)
            });
        config.insert("maxOutputTokens".to_owned(), number(tokens));
    }
    // Legacy applyAntigravityGenerationDefaults: the sampling defaults, and
    // room for the answer past the thinking budget.
    config.entry("topK").or_insert_with(|| json!(40));
    config.entry("topP").or_insert_with(|| json!(1));
    let budget = config
        .get("thinkingConfig")
        .and_then(|thinking| thinking.get("thinkingBudget"))
        .and_then(Value::as_f64)
        .filter(|budget| budget.is_finite() && *budget > 0.0);
    if let Some(budget) = budget {
        let room = config
            .get("maxOutputTokens")
            .and_then(Value::as_f64)
            .is_some_and(|maximum| maximum.is_finite() && maximum > budget);
        if !room {
            config.insert("maxOutputTokens".to_owned(), number(budget.floor() + 1.0));
        }
    }
    // The server picks the output limit unless the client named one; Claude
    // keeps the room made for its budget, and takes no Gemini thinking config.
    if requested.is_none() && !(claude && budget.is_some()) {
        config.remove("maxOutputTokens");
    }
    if claude {
        config.remove("thinkingConfig");
    }

    let mut contents = match inner.remove("contents") {
        Some(Value::Array(contents)) => contents,
        _ => Vec::new(),
    };
    end_with_user(&mut contents);
    // Only the default prompt stays a system instruction: Cloud Code answers
    // an oversized one with 429. The client's leads the first turn instead.
    let client_parts = match inner.remove("systemInstruction") {
        Some(Value::Object(mut instruction)) => match instruction.remove("parts") {
            Some(Value::Array(parts)) => parts,
            _ => Vec::new(),
        },
        _ => Vec::new(),
    };
    if !client_parts.is_empty() {
        let mut leading = client_parts;
        let first = contents
            .first_mut()
            .and_then(|first| first.get_mut("parts"))
            .and_then(Value::as_array_mut);
        match first {
            Some(parts) => {
                leading.append(parts);
                *parts = leading;
            }
            None => contents.insert(0, json!({"role": "user", "parts": leading})),
        }
    }

    let mut tools = match inner.remove("tools") {
        Some(Value::Array(tools)) => tools,
        _ => Vec::new(),
    };
    for tool in &mut tools {
        if let Some(declarations) = tool
            .get_mut("functionDeclarations")
            .and_then(Value::as_array_mut)
        {
            declarations.retain(|declaration| {
                !declaration
                    .get("name")
                    .and_then(Value::as_str)
                    .is_some_and(|name| BUILTIN_TOOL_NAMES.contains(&name))
            });
        }
    }
    let declared = |tool: &Value| {
        tool.get("functionDeclarations")
            .and_then(Value::as_array)
            .map(Vec::len)
    };
    tools.retain(|tool| declared(tool) != Some(0));
    let custom = tools.iter().any(|tool| declared(tool).is_some());

    let mut request = json!({
        "sessionId": session_id(account)?,
        "contents": contents,
        "systemInstruction": {"role": "system", "parts": [{"text": DEFAULT_SYSTEM}]},
        "generationConfig": config,
    });
    if custom {
        request["toolConfig"] = inner
            .remove("toolConfig")
            .unwrap_or_else(|| json!({"functionCallingConfig": {"mode": "VALIDATED"}}));
    }
    if !tools.is_empty() {
        request["tools"] = Value::Array(tools);
    }
    if let Some(safety) = inner.remove("safetySettings") {
        request["safetySettings"] = safety;
    }
    Ok(json!({
        "project": project.unwrap_or(""),
        "requestId": format!("agent/{}/{}", now_ms(), random_hex(4)?),
        "requestType": "agent",
        "userAgent": "antigravity",
        "model": model.rsplit('/').next().unwrap_or(model),
        "request": request,
    }))
}

/// The Cloud Code request of an OpenAI chat body for `model`.
pub(crate) fn request(
    input: &Value,
    model: &str,
    project: Option<&str>,
    signatures: Option<Signatures<'_>>,
) -> Result<Value, ()> {
    routed_request(input, model, project, signatures, None)
}

/// The tool names `request` renames for this body, for the answer.
pub(crate) fn tool_names(input: &Value, model: &str) -> ToolNames {
    gemini_translation::tool_names(input, model, true)
}

pub(crate) struct CollectedResponse {
    pub(crate) value: Value,
    signatures: Vec<(String, String)>,
}

impl CollectedResponse {
    pub(crate) async fn persist(
        mut self,
        context: Option<&mut SignatureContext>,
    ) -> Result<Value, ()> {
        if let Some(context) = context {
            context.issue_ids(std::slice::from_mut(&mut self.value), &mut self.signatures);
            context.store(&self.signatures).await?;
        }
        Ok(self.value)
    }
}

/// Legacy `AntigravityCollectedStream`: a whole answer gathered from the
/// Cloud Code SSE.
struct Collected<'a> {
    names: &'a ToolNames,
    call_prefix: &'a str,
    text: String,
    reasoning: String,
    calls: Vec<Value>,
    finish: String,
    usage: Option<Value>,
    pending_signature: Option<String>,
    signatures: Vec<(String, String)>,
    seen: bool,
}

impl<'a> Collected<'a> {
    fn new(names: &'a ToolNames, call_prefix: &'a str) -> Self {
        Self {
            names,
            call_prefix,
            text: String::new(),
            reasoning: String::new(),
            calls: Vec::new(),
            finish: "stop".to_owned(),
            usage: None,
            pending_signature: None,
            signatures: Vec::new(),
            seen: false,
        }
    }

    fn call(&mut self, name: &str, id: Option<&str>, args: Value) {
        if self.calls.len() >= MAX_TOOL_CALLS {
            return;
        }
        let index = self.calls.len();
        let id = id.filter(|id| storable_id(id)).map_or_else(
            || format!("call_agy_{}_{index}", self.call_prefix),
            str::to_owned,
        );
        if let Some(signature) = self.pending_signature.take() {
            self.signatures.push((id.clone(), signature));
        }
        let args = if truthy(Some(&args)) { args } else { json!({}) };
        self.calls.push(json!({
            "id": id,
            "index": index,
            "type": "function",
            "function": {"name": self.names.restore(name), "arguments": args.to_string()},
        }));
    }

    /// Legacy `processAntigravitySSEPayload`: one `data:` line.
    fn payload(&mut self, payload: &str) {
        if payload.is_empty() || payload == "[DONE]" {
            return;
        }
        let Ok(parsed) = serde_json::from_str::<Value>(payload) else {
            return;
        };
        self.seen = true;
        let response = parsed.get("response");
        let markdown = match parsed.get("markdown") {
            Some(Value::String(markdown)) => Some(markdown.as_str()),
            _ => response
                .and_then(|response| response.get("markdown"))
                .and_then(Value::as_str),
        };
        self.text.push_str(markdown.unwrap_or_default());
        let candidate = response.and_then(|response| response.pointer("/candidates/0"));
        let parts = candidate
            .and_then(|candidate| candidate.pointer("/content/parts"))
            .and_then(Value::as_array)
            .into_iter()
            .flatten();
        for part in parts {
            if let Some(signature) = id_str(nullish(
                part.get("thoughtSignature"),
                part.get("thought_signature"),
            )) {
                self.pending_signature = Some(signature.to_owned());
            }
            let call = part.get("functionCall").and_then(|call| {
                let name = call.get("name")?.as_str()?;
                Some((call, name))
            });
            if let Some((call, name)) = call {
                let args = call.get("args").filter(|args| !args.is_null());
                let args = strip_zero_width_value(args.cloned().unwrap_or_else(|| json!({})));
                self.call(name, id_str(call.get("id")), args);
                continue;
            }
            let Some(text) = part.get("text").and_then(Value::as_str) else {
                continue;
            };
            if truthy(part.get("thought")) {
                self.reasoning.push_str(text);
            } else if let Some((name, args)) = whole_textual_tool_call(text) {
                self.call(&name, None, args);
            } else {
                self.text.push_str(text);
            }
        }
        let reason = candidate
            .and_then(|candidate| candidate.get("finishReason"))
            .filter(|reason| truthy(Some(*reason)));
        if let Some(reason) = reason.filter(|_| self.calls.is_empty()) {
            self.finish = finish_reason(Some(reason));
        }
        let usage = response
            .and_then(|response| response.get("usageMetadata"))
            .and_then(Value::as_object);
        if let Some(usage) = usage {
            let thoughts = count(usage, "thoughtsTokenCount");
            self.usage = Some(usage_value(
                count(usage, "promptTokenCount"),
                count(usage, "candidatesTokenCount") + thoughts,
                count(usage, "totalTokenCount"),
                count(usage, "cachedContentTokenCount"),
                thoughts,
            ));
        }
    }

    /// The chat completion the legacy executor assembles.
    fn completion(self, id: String, created: u64, model: &str) -> CollectedResponse {
        let has_calls = !self.calls.is_empty();
        let content = if has_calls && self.text.is_empty() {
            Value::Null
        } else {
            Value::String(self.text)
        };
        let mut message = json!({"role": "assistant", "content": content});
        if !self.reasoning.is_empty() {
            message["reasoning_content"] = Value::String(self.reasoning);
        }
        let finish = if has_calls {
            message["tool_calls"] = Value::Array(self.calls);
            "tool_calls".to_owned()
        } else {
            self.finish
        };
        let mut value = json!({
            "id": id,
            "object": "chat.completion",
            "created": created,
            "model": model,
            "choices": [{"index": 0, "message": message, "finish_reason": finish}],
        });
        if let Some(usage) = self.usage {
            value["usage"] = usage;
        }
        CollectedResponse {
            value,
            signatures: self.signatures,
        }
    }
}

/// Legacy `processAntigravitySSEText`: every `data:` line is one payload.
fn collect<'a>(text: &str, names: &'a ToolNames, call_prefix: &'a str) -> Option<Collected<'a>> {
    let mut collected = Collected::new(names, call_prefix);
    for line in text.split('\n') {
        if let Some(payload) = line.trim().strip_prefix("data:") {
            collected.payload(payload.trim());
        }
    }
    collected.seen.then_some(collected)
}

/// A whole Cloud Code SSE answer as one chat completion.
pub(crate) fn response(
    bytes: &[u8],
    model: &str,
    names: &ToolNames,
) -> Result<CollectedResponse, ()> {
    if bytes.is_empty() || bytes.len() > MAX_BUFFER {
        return Err(());
    }
    let text = std::str::from_utf8(bytes).map_err(|_| ())?;
    let call_prefix = random_hex(8)?;
    let collected = collect(text, names, &call_prefix).ok_or(())?;
    let now = now_ms();
    let id = format!("chatcmpl-{now}-{}", random_hex(4)?);
    let created = u64::try_from(now / 1000).map_err(|_| ())?;
    Ok(collected.completion(id, created, model))
}

/// What a streamed answer is translated with.
pub(crate) struct StreamOptions {
    pub(crate) model: String,
    pub(crate) include_usage: bool,
    pub(crate) signature_context: Option<SignatureContext>,
    pub(crate) tool_names: ToolNames,
}

struct State {
    pending: VecDeque<Bytes>,
    inner: StreamState,
    model: String,
    include_usage: bool,
    signatures: Vec<(String, String)>,
    signature_context: Option<SignatureContext>,
    /// The finish chunk and `[DONE]` are out.
    done: bool,
    /// The stream ended on an upstream error frame.
    failed: bool,
}

impl State {
    fn new(options: StreamOptions) -> Self {
        let call_prefix = random_hex(8).unwrap_or_else(|_| "unavailable".to_owned());
        Self {
            pending: VecDeque::new(),
            inner: StreamState::new(options.tool_names, CallIds::Prefixed(call_prefix)),
            model: options.model,
            include_usage: options.include_usage,
            signatures: Vec::new(),
            signature_context: options.signature_context,
            done: false,
            failed: false,
        }
    }

    fn publish(&mut self, chunk: &Value) {
        self.pending
            .push_back(Bytes::from(format!("data: {chunk}\n\n")));
    }

    /// One Cloud Code frame through the shared Gemini stream state.
    fn event(&mut self, event: &Value) -> io::Result<()> {
        if self.done {
            return Err(invalid());
        }
        let mut chunks = match self.inner.event(event) {
            Ok(chunks) => chunks,
            // Legacy `formatTranslatedStreamError`: the public `{error}`
            // chunk and `[DONE]`, and the stream ends.
            Err(failure) => {
                let text = crate::stream_error_format::format_translated_stream_error(
                    &failure,
                    Some("openai"),
                    now_ms(),
                );
                self.pending.push_back(Bytes::from(text));
                self.done = true;
                self.failed = true;
                return Ok(());
            }
        };
        let mut signatures = self.inner.take_signatures();
        if let Some(context) = self.signature_context.as_mut() {
            context.issue_ids(&mut chunks, &mut signatures);
        }
        for mut chunk in chunks {
            chunk["model"] = json!(self.model);
            let usage = chunk
                .as_object_mut()
                .and_then(|chunk| chunk.remove("usage"));
            let finished = chunk
                .pointer("/choices/0/finish_reason")
                .is_some_and(Value::is_string);
            self.publish(&chunk);
            if !finished {
                continue;
            }
            if let Some(usage) = usage.filter(|_| self.include_usage) {
                chunk["choices"] = json!([]);
                chunk["usage"] = usage;
                self.publish(&chunk);
            }
            self.pending
                .push_back(Bytes::from_static(b"data: [DONE]\n\n"));
            self.done = true;
        }
        self.signatures.extend(signatures);
        Ok(())
    }

    async fn persist_signatures(&mut self) -> io::Result<()> {
        if self.signatures.is_empty() {
            return Ok(());
        }
        let signatures = std::mem::take(&mut self.signatures);
        let Some(context) = self.signature_context.as_ref() else {
            return Ok(());
        };
        context
            .store(&signatures)
            .await
            .map_err(|_| io::Error::other("Antigravity thought signature persistence unavailable"))
    }
}

/// Translate a Cloud Code SSE answer into Chat Completions SSE.
pub(crate) fn translate(
    response: reqwest::Response,
    options: StreamOptions,
) -> impl Stream<Item = io::Result<Bytes>> {
    let source: Source = response.bytes_stream().boxed();
    let start = (State::new(options), source, Vec::<u8>::new());
    stream::try_unfold(start, |(mut state, mut source, mut buffer)| async move {
        loop {
            if let Some(bytes) = state.pending.pop_front() {
                return Ok(Some((bytes, (state, source, buffer))));
            }
            if state.done {
                return Ok(None);
            }
            if let Some(end) = frame_end(&buffer) {
                let frame: Vec<u8> = buffer.drain(..end).collect();
                // Comments, keep-alives and frames that are not JSON are
                // skipped as the legacy line reader skips them.
                if let Ok(event) = decode_frame(&frame) {
                    state.event(&event)?;
                    state.persist_signatures().await?;
                }
                continue;
            }
            match source.next().await {
                Some(Ok(bytes)) => {
                    if buffer.len().saturating_add(bytes.len()) > MAX_BUFFER {
                        return Err(invalid());
                    }
                    buffer.extend_from_slice(&bytes);
                }
                Some(Err(_)) => return Err(io::Error::other("Antigravity stream failed")),
                None => {
                    // A last frame may lack its blank line.
                    let rest = std::mem::take(&mut buffer);
                    if let Ok(event) = decode_frame(&rest) {
                        state.event(&event)?;
                        state.persist_signatures().await?;
                    }
                    if state.done {
                        continue;
                    }
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "Antigravity stream ended before a finish reason",
                    ));
                }
            }
        }
    })
}

/// Translate and settle an Antigravity stream while retaining the upstream
/// after a downstream disconnect. The final translated frame is published
/// only after durable quota settlement succeeds.
pub(crate) fn forward_accounted(
    response: reqwest::Response,
    options: StreamOptions,
    usage_context: UsageContext,
    permits: (OwnedSemaphorePermit, Option<OwnedSemaphorePermit>),
    provider_load: Option<ProviderLoadGuard>,
) -> Body {
    let (sender, receiver) = mpsc::channel::<Result<Bytes, io::Error>>(8);
    tokio::spawn(async move {
        let _permits = permits;
        let _provider_load = provider_load;
        let mut usage_context = Some(usage_context);
        let mut source = response.bytes_stream();
        let mut pending = Vec::new();
        let mut connected = true;
        let mut complete = false;
        let mut state = State::new(options);
        'source: loop {
            let chunk = match tokio::time::timeout(HEADER_TIMEOUT, source.next()).await {
                Ok(Some(Ok(chunk))) => chunk,
                _ => break,
            };
            if pending.len().saturating_add(chunk.len()) > MAX_BUFFER {
                break;
            }
            pending.extend_from_slice(&chunk);
            while let Some(end) = frame_end(&pending) {
                if end > MAX_BUFFER {
                    break 'source;
                }
                let frame: Vec<u8> = pending.drain(..end).collect();
                let Ok(event) = decode_frame(&frame) else {
                    continue;
                };
                let response = event.get("response").unwrap_or(&event);
                let terminal_usage = if response.get("usageMetadata").is_some()
                    && response
                        .get("candidates")
                        .and_then(Value::as_array)
                        .is_some_and(|candidates| {
                            !candidates.is_empty()
                                && candidates.iter().all(|candidate| {
                                    candidate
                                        .get("finishReason")
                                        .and_then(Value::as_str)
                                        .is_some_and(|reason| !reason.is_empty())
                                })
                        }) {
                    ChatUsage::from_gemini_response(response).ok()
                } else {
                    None
                };
                if state.event(&event).is_err() {
                    break 'source;
                }
                if state.persist_signatures().await.is_err() {
                    break 'source;
                }
                if let Some(usage) = terminal_usage {
                    let Some(context) = usage_context.take() else {
                        break 'source;
                    };
                    if context.record(&usage).await.is_err() {
                        break 'source;
                    }
                    complete = true;
                }
                while let Some(output) = state.pending.pop_front() {
                    if connected && sender.send(Ok(output)).await.is_err() {
                        connected = false;
                    }
                }
                if complete || state.failed {
                    break 'source;
                }
            }
        }
        // An upstream error frame already told the client why it ended.
        if !complete && !state.failed && connected {
            let _ = sender
                .send(Err(io::Error::other(
                    "Antigravity stream ended without recorded usage",
                )))
                .await;
        }
    });
    Body::from_stream(stream::unfold(receiver, |mut receiver| async move {
        receiver.recv().await.map(|item| (item, receiver))
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIGNATURE_BYPASS: &str = "skip_thought_signature_validator";

    fn oracle() -> Value {
        serde_json::from_str(include_str!("antigravity_translation_oracle.json")).unwrap()
    }

    fn stored(case: &Value) -> HashMap<String, String> {
        case["signatures"]
            .as_object()
            .unwrap()
            .iter()
            .map(|(id, signature)| (id.clone(), signature.as_str().unwrap().to_owned()))
            .collect()
    }

    #[test]
    fn antigravity_sessions_match_legacy_signed_utf8_hashes_for_the_selected_connection() {
        // getAntigravitySessionId({ connectionId }) from antigravityIdentity.ts.
        let chat = json!({
            "messages": [{"role":"user", "content":"hello"}],
            "sessionId": "not-native",
        });
        let translate = |connection, project| {
            routed_request(
                &chat,
                "gemini-2.5-pro",
                Some(project),
                None,
                AccountSession::derive(Some(connection)),
            )
            .unwrap()
        };
        let first = translate("conn_123", "one");
        let next = translate(" conn_123 ", "two");
        assert_eq!(first["request"]["sessionId"], "-5764421864206458320");
        assert_eq!(next["request"]["sessionId"], first["request"]["sessionId"]);
        assert_ne!(first["requestId"], next["requestId"]);
        assert!(!first.to_string().contains("conn_123"));
        assert_eq!(
            translate("agy-demo", "one")["request"]["sessionId"],
            "4921014264364415268"
        );
        assert_eq!(
            translate("☁️-ação", "one")["request"]["sessionId"],
            "2416760639598784949"
        );
    }

    #[test]
    fn antigravity_sessions_follow_account_precedence_without_persisting_raw_identity() {
        let data = json!({"email":" agy-demo ", "accountId":"conn_123", "projectId":"other"});
        let fallback = AccountSession::imported_key(data.as_object().unwrap()).unwrap();
        assert_eq!(fallback, Some(4_921_014_264_364_415_268));
        let primary = AccountSession::resolve("agy", Some(" ☁️-ação "), fallback);
        assert_eq!(session_id(primary).unwrap(), "2416760639598784949");
        let nested = AccountSession::resolve("antigravity", Some(" "), fallback);
        assert_eq!(session_id(nested).unwrap(), "4921014264364415268");
        assert!(AccountSession::resolve("gemini", Some("agy-demo"), fallback).is_none());
        let data = json!({"email":" ", "accountId":"conn_123"});
        let fallback = AccountSession::imported_key(data.as_object().unwrap()).unwrap();
        assert_eq!(fallback, Some(-5_764_421_864_206_458_320));
        let missing = json!({"accessToken":"invalid", "projectId":"private"});
        assert_eq!(
            AccountSession::imported_key(missing.as_object().unwrap()).unwrap(),
            None
        );
        let invalid = json!({"accountId":{"bad":"value"}});
        assert!(AccountSession::imported_key(invalid.as_object().unwrap()).is_err());
    }

    #[test]
    fn antigravity_sessions_without_a_binding_use_fresh_legacy_random_ids() {
        let first = session_id(AccountSession::derive(None)).unwrap();
        let second = session_id(AccountSession::derive(Some("  "))).unwrap();
        assert_ne!(first, second);
        for id in [first, second] {
            let number = id.strip_prefix('-').unwrap().parse::<u64>().unwrap();
            assert!(number < 9_000_000_000_000_000_000);
        }
    }

    #[test]
    fn requests_follow_the_legacy_translator() {
        let oracle = oracle();
        let mut failures = Vec::new();
        for case in oracle["requests"].as_array().unwrap() {
            let stored = stored(case);
            let signatures = Signatures {
                stored: &stored,
                mode: SignatureCacheMode::normalize(&case["mode"]),
            };
            let model = case["model"].as_str().unwrap();
            match request(&case["body"], model, Some("project-1"), Some(signatures)) {
                Ok(mut body) => {
                    // Generated per request.
                    assert!(body["requestId"].as_str().unwrap().starts_with("agent/"));
                    assert!(body["request"]["sessionId"]
                        .as_str()
                        .unwrap()
                        .starts_with('-'));
                    body.as_object_mut().unwrap().remove("requestId");
                    body["request"].as_object_mut().unwrap().remove("sessionId");
                    if body != case["output"] {
                        failures.push(format!("{}: {body} != {}", case["name"], case["output"]));
                    }
                }
                Err(()) => failures.push(format!("{}: refused", case["name"])),
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    #[test]
    fn whole_answers_follow_the_legacy_collector() {
        let oracle = oracle();
        let names = ToolNames::default();
        let arguments = |call: &Value| {
            serde_json::from_str::<Value>(call["function"]["arguments"].as_str().unwrap()).unwrap()
        };
        let mut failures = Vec::new();
        for case in oracle["answers"].as_array().unwrap() {
            let name = &case["name"];
            let expected = &case["output"];
            let Some(collected) = collect(case["sse"].as_str().unwrap(), &names, "test") else {
                failures.push(format!("{name}: nothing collected"));
                continue;
            };
            let value = collected.completion("id".to_owned(), 0, "model").value;
            let choice = &value["choices"][0];
            if choice["message"]["content"] != expected["message"]["content"] {
                failures.push(format!("{name}: content {}", choice["message"]["content"]));
            }
            if choice["finish_reason"] != expected["finish_reason"] {
                failures.push(format!("{name}: finish {}", choice["finish_reason"]));
            }
            // A missing usage is `null` in the oracle and absent here.
            if value.get("usage").unwrap_or(&Value::Null) != &expected["usage"] {
                failures.push(format!("{name}: usage {:?}", value.get("usage")));
            }
            let empty = Vec::new();
            let calls = choice["message"]["tool_calls"].as_array().unwrap_or(&empty);
            let wanted = expected["message"]["tool_calls"]
                .as_array()
                .unwrap_or(&empty);
            if calls.len() != wanted.len() {
                failures.push(format!("{name}: {} tool calls", calls.len()));
                continue;
            }
            for (index, (call, wanted)) in calls.iter().zip(wanted).enumerate() {
                let function = wanted["function"]["name"].as_str().unwrap();
                // The legacy names a call the upstream gave no id by the
                // clock; this port by a random prefix.
                let generated = wanted["id"] == format!("{function}-0-{index}");
                let id = if generated {
                    json!(format!("call_agy_test_{index}"))
                } else {
                    wanted["id"].clone()
                };
                if call["id"] != id
                    || call["index"] != wanted["index"]
                    || call["type"] != wanted["type"]
                    || call["function"]["name"] != wanted["function"]["name"]
                    || arguments(call) != arguments(wanted)
                {
                    failures.push(format!("{name}: tool call {call} != {wanted}"));
                }
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    #[test]
    fn a_request_is_not_refused_for_what_the_legacy_drops() {
        let body = json!({
            "model": "alias",
            "n": 2,
            "user": "u",
            "seed": 1,
            "metadata": {"a": "b"},
            "max_tokens": 10,
            "max_completion_tokens": 20,
            "messages": [
                {"role": "user", "content": [{"type": "image_url", "image_url": {"url": "data:image/png;base64,AAAA"}}]},
                {"role": "assistant", "name": "bot", "refusal": null, "content": ""},
                {"role": "tool", "tool_call_id": "missing", "content": "value"},
                {"role": "system", "content": "late"}
            ]
        });
        let request = request(&body, "gemini-2.5-pro", None, None).unwrap();
        assert_eq!(request["project"], "");
        assert_eq!(
            request["request"]["contents"][0]["parts"],
            json!([{"text": "late"}, {"inlineData": {"mimeType": "image/png", "data": "AAAA"}}])
        );
        // What the legacy translator throws on is still refused.
        for refused in [
            json!({"messages": ["text"]}),
            json!({"messages": [{"role": "user", "content": "hi"}], "tools": "weather"}),
            json!({"messages": [{"role": "assistant", "tool_calls": [{"id": 5, "type": "function", "function": {"name": "t", "arguments": "{}"}}]}]}),
        ] {
            assert!(super::request(&refused, "gemini-2.5-pro", None, None).is_err());
        }
    }

    #[test]
    fn historical_tool_call_ids_are_the_storable_ones_once() {
        let long = "x".repeat(600);
        let body = json!({"messages": [
            {"role": "assistant", "tool_calls": [{"id": "a"}, {"id": "b"}, {"id": "a"}, {"id": ""}, {"id": 5}, {"id": long}, {"id": "bad\nid"}, {}]},
            {"role": "assistant", "tool_calls": "junk"},
            "junk"
        ]});
        assert_eq!(
            historical_tool_call_ids(&body, false),
            Ok(vec!["a".to_owned(), "b".to_owned()])
        );
        assert_eq!(historical_tool_call_ids(&json!({}), false), Ok(Vec::new()));
    }

    #[test]
    fn messages_do_not_guess_ambiguous_or_cross_protocol_signature_ids() {
        let mut turn = MessagesTurn::new("tenant-one").unwrap();
        let mut answer =
            json!({"choices":[{"message":{"tool_calls":[{"id":"dup"},{"id":"dup"}]}}]});
        let mut signatures = vec![("dup".to_owned(), "opaque".to_owned())];
        turn.issue_ids(std::slice::from_mut(&mut answer), &mut signatures);
        let calls = &answer["choices"][0]["message"]["tool_calls"];
        assert_ne!(calls[0]["id"], calls[1]["id"]);
        assert!(signatures.is_empty());
        let private_key = turn.key(calls[0]["id"].as_str().unwrap());
        let history = json!({"messages":[{"role":"assistant","tool_calls":[
            calls[0], calls[0], calls[1], {"id":"fc_a"}, {"id":private_key}
        ]}]});
        let ids = historical_tool_call_ids(&history, true).unwrap();
        assert_eq!(ids, vec![calls[1]["id"].as_str().unwrap().to_owned()]);
        assert!(!historical_tool_call_ids(&history, false)
            .unwrap()
            .contains(&private_key));
    }

    #[tokio::test]
    async fn messages_replay_antigravity_signatures_in_json_and_sse_only_for_the_issuing_account() {
        use crate::messages_client_translation as messages;
        use crate::storage::{Backend, Database};
        use std::sync::Arc;

        let dir = tempfile::tempdir().unwrap();
        let file = url::Url::from_file_path(dir.path().join("messages-signatures.sqlite")).unwrap();
        let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
        let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
        let control = ControlPlane::new(
            database,
            "fixture-admin-key-1234567890-abcdef",
            "fixture-storage-key-1234567890",
            false,
        )
        .await
        .unwrap();
        let context = |tenant: &str, account: &str| {
            SignatureContext::new(control.clone(), account.to_owned(), Some(tenant)).unwrap()
        };
        let event = json!({"response":{
            "responseId":"signed-response",
            "candidates":[{"content":{"role":"model","parts":[
                {"thoughtSignature":"opaque-signature-a","functionCall":{"id":"fc.a","name":"lookup","args":{}}},
                {"thoughtSignature":"opaque-signature-b","functionCall":{"id":"fc/a","name":"lookup","args":{}}}
            ]},"finishReason":"STOP"}],
            "usageMetadata":{"promptTokenCount":5,"candidatesTokenCount":4,"totalTokenCount":9}
        }});
        let mut seen = HashSet::new();
        for streaming in [false, true] {
            let mut issuer = context("one", "account");
            let calls: Vec<Value> = if streaming {
                let mut state = stream_state(true);
                state.signature_context = Some(issuer);
                state.event(&event).unwrap();
                state.persist_signatures().await.unwrap();
                let mut stream = messages::MessagesStream::new(Some(false), Vec::new());
                let mut blocks = Vec::new();
                for frame in drain(&mut state) {
                    assert!(!frame.contains("opaque-signature"));
                    let data = frame.trim().strip_prefix("data: ").unwrap();
                    if data == "[DONE]" {
                        break;
                    }
                    let chunk: Value = serde_json::from_str(data).unwrap();
                    for item in stream.push(Some(&chunk)) {
                        if item["content_block"]["type"] == "tool_use" {
                            blocks.push(item["content_block"].clone());
                        }
                    }
                }
                blocks
            } else {
                let answer = response(
                    format!("data: {event}\n\n").as_bytes(),
                    "gemini-2.5-pro",
                    &ToolNames::from_pairs(vec![]),
                )
                .unwrap();
                let chat = answer.persist(Some(&mut issuer)).await.unwrap();
                let whole = messages::chat_response_to_message(&chat, &[], Some(false), 1).unwrap();
                assert!(!whole.to_string().contains("opaque-signature"));
                whole["content"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter(|b| b["type"] == "tool_use")
                    .cloned()
                    .collect()
            };
            assert_eq!(calls.len(), 2);
            for call in &calls {
                assert!(seen.insert(call["id"].as_str().unwrap().to_owned()));
            }
            let followup = json!({"messages":[
                {"role":"user","content":"run"},
                {"role":"assistant","content":calls},
                {"role":"user","content":[
                    {"type":"tool_result","tool_use_id":calls[0]["id"],"content":"a"},
                    {"type":"tool_result","tool_use_id":calls[1]["id"],"content":"b"}
                ]}
            ]});
            let chat = messages::request_to_chat(
                "gemini-2.5-pro",
                &followup,
                streaming,
                Default::default(),
            );
            let ids = historical_tool_call_ids(&chat, true).unwrap();
            assert_eq!(ids.len(), 2);
            let stored = context("one", "account").load(&ids).await.unwrap();
            assert!(context("two", "account")
                .load(&ids)
                .await
                .unwrap()
                .is_empty());
            assert!(context("one", "other-account")
                .load(&ids)
                .await
                .unwrap()
                .is_empty());
            let payload = request(
                &chat,
                "gemini-2.5-pro",
                None,
                Some(Signatures {
                    stored: &stored,
                    mode: SignatureCacheMode::Enabled,
                }),
            )
            .unwrap();
            let parts = &payload["request"]["contents"][1]["parts"];
            assert_eq!(parts[0]["thoughtSignature"], "opaque-signature-a");
            assert_eq!(parts[1]["thoughtSignature"], "opaque-signature-b");
        }
    }

    // Ported from tests/unit/signature-cache-bypass.test.ts.
    #[test]
    fn client_thought_signatures_are_used_only_under_a_bypass_mode() {
        use base64::Engine as _;
        let signature = |bytes: &[u8]| {
            format!(
                "R{}",
                base64::engine::general_purpose::STANDARD.encode(bytes)
            )
        };
        let basic = signature(&[0x12, 0x00]);
        let strict = signature(&[0x12, 0x02, 0x0a, 0x00]);
        let invalid = signature(&[0x13, 0x00]);
        assert!(is_valid_basic_thought_signature(&basic));
        assert!(!is_valid_basic_thought_signature(&invalid));
        assert!(!is_valid_basic_thought_signature("not-base64"));
        assert!(is_valid_full_thought_signature(&strict));
        assert!(!is_valid_full_thought_signature(&basic));
        assert!(!is_valid_full_thought_signature(&invalid));
        assert_eq!(
            SignatureCacheMode::normalize(&json!("bypass-strict")),
            SignatureCacheMode::BypassStrict
        );
        assert_eq!(
            SignatureCacheMode::normalize(&json!("other")),
            SignatureCacheMode::Enabled
        );

        let stored = HashMap::from([("call-1".to_owned(), "stored-signature".to_owned())]);
        let sent = |client: &str, mode: SignatureCacheMode, id: &str| {
            let body = json!({
                "model": "gemini-2.5-pro",
                "messages": [
                    {"role": "user", "content": "hi"},
                    {"role": "assistant", "content": null, "tool_calls": [{
                        "id": id,
                        "type": "function",
                        "thought_signature": client,
                        "function": {"name": "weather", "arguments": "{}"}
                    }]},
                    {"role": "tool", "tool_call_id": id, "content": "sunny"}
                ]
            });
            let request = request(
                &body,
                "gemini-2.5-pro",
                None,
                Some(Signatures {
                    stored: &stored,
                    mode,
                }),
            )
            .unwrap();
            request["request"]["contents"][1]["parts"][0]["thoughtSignature"].clone()
        };
        use SignatureCacheMode::{Bypass, BypassStrict, Enabled};
        assert_eq!(sent(&strict, Enabled, "call-1"), "stored-signature");
        assert_eq!(sent(&strict, Enabled, "missing-call"), SIGNATURE_BYPASS);
        assert_eq!(sent(&basic, Bypass, "call-1"), basic.as_str());
        assert_eq!(sent(&invalid, Bypass, "call-1"), "stored-signature");
        assert_eq!(sent(&strict, BypassStrict, "call-1"), strict.as_str());
        assert_eq!(sent(&basic, BypassStrict, "call-1"), "stored-signature");
    }

    #[test]
    fn response_keeps_thought_signatures_server_side() {
        let event = json!({
            "response": {
                "responseId": "response-1",
                "candidates": [{
                    "content": {"parts": [
                        {"thought": true, "text": "planning"},
                        {
                            "thoughtSignature": "opaque-upstream-signature",
                            "functionCall": {"name": "bash", "args": {"city": "SP"}}
                        }
                    ]},
                    "finishReason": "STOP"
                }],
                "usageMetadata": {
                    "promptTokenCount": 2,
                    "candidatesTokenCount": 3,
                    "totalTokenCount": 9,
                    "thoughtsTokenCount": 4,
                    "cachedContentTokenCount": 1
                }
            }
        });
        let bytes = format!("data: {event}\n\n");
        let names = ToolNames::from_pairs(vec![("Bash".to_owned(), "Bash".to_owned())]);
        let collected = response(bytes.as_bytes(), "gemini-3-pro", &names).unwrap();
        let message = &collected.value["choices"][0]["message"];
        let call_id = message["tool_calls"][0]["id"].as_str().unwrap();
        assert!(call_id.starts_with("call_agy_"));
        // The client hears the name it sent, whatever case the upstream used.
        assert_eq!(message["tool_calls"][0]["function"]["name"], "Bash");
        assert_eq!(message["reasoning_content"], "planning");
        assert_eq!(collected.value["choices"][0]["finish_reason"], "tool_calls");
        assert_eq!(
            collected.value["usage"],
            json!({
                "prompt_tokens": 2,
                "completion_tokens": 7,
                "total_tokens": 9,
                "prompt_tokens_details": {"cached_tokens": 1},
                "completion_tokens_details": {"reasoning_tokens": 4}
            })
        );
        assert!(!collected
            .value
            .to_string()
            .contains("opaque-upstream-signature"));
        assert_eq!(
            collected.signatures,
            vec![(call_id.to_owned(), "opaque-upstream-signature".to_owned())]
        );
        assert!(response(b"", "gemini-3-pro", &names).is_err());
        assert!(response(b": nothing\n\n", "gemini-3-pro", &names).is_err());
    }

    fn stream_state(include_usage: bool) -> State {
        State::new(StreamOptions {
            model: "routed-model".to_owned(),
            include_usage,
            signature_context: None,
            tool_names: ToolNames::from_pairs(vec![("Bash".to_owned(), "Bash".to_owned())]),
        })
    }

    fn drain(state: &mut State) -> Vec<String> {
        state
            .pending
            .drain(..)
            .map(|bytes| String::from_utf8(bytes.to_vec()).unwrap())
            .collect()
    }

    #[test]
    fn a_stream_reports_the_routed_model_and_usage_on_request() {
        let event = json!({"response": {
            "responseId": "agy-1",
            "modelVersion": "upstream-model",
            "candidates": [{
                "content": {"parts": [
                    {"text": "calling"},
                    {"thoughtSignature": "opaque", "functionCall": {"name": "bash", "args": {}}}
                ]},
                "finishReason": "STOP"
            }],
            "usageMetadata": {"promptTokenCount": 5, "candidatesTokenCount": 4, "totalTokenCount": 9}
        }});
        let mut state = stream_state(true);
        state.event(&event).unwrap();
        let frames = drain(&mut state);
        assert_eq!(frames.len(), 6, "{frames:?}");
        assert!(frames
            .iter()
            .take(5)
            .all(|frame| frame.contains("\"model\":\"routed-model\"")));
        assert!(frames[2].contains("\"name\":\"Bash\""));
        assert!(frames[2].contains("call_agy_"));
        assert!(frames[3].contains("\"finish_reason\":\"tool_calls\""));
        assert!(!frames[3].contains("usage"));
        assert!(frames[4].contains("\"choices\":[]"));
        assert!(frames[4].contains("\"total_tokens\":9"));
        assert_eq!(frames[5], "data: [DONE]\n\n");
        assert!(!frames.concat().contains("opaque"));
        assert_eq!(state.signatures.len(), 1);
        assert_eq!(state.signatures[0].1, "opaque");
        assert!(state.done && !state.failed);
        // Nothing follows the finish.
        assert!(state.event(&event).is_err());

        let mut quiet = stream_state(false);
        quiet.event(&event).unwrap();
        let frames = drain(&mut quiet);
        assert_eq!(frames.len(), 5, "{frames:?}");
        assert!(!frames.concat().contains("total_tokens"));
    }

    #[test]
    fn a_stream_ends_on_a_safety_block_or_an_upstream_error() {
        let mut blocked = stream_state(false);
        blocked
            .event(&json!({"response": {"promptFeedback": {"blockReason": "SAFETY"}}}))
            .unwrap();
        let frames = drain(&mut blocked);
        assert!(frames
            .concat()
            .contains("\"finish_reason\":\"content_filter\""));
        assert_eq!(frames.last().unwrap(), "data: [DONE]\n\n");

        for failure in [
            json!({"error": {"code": 503, "message": "overloaded", "status": "UNAVAILABLE"}}),
            json!({"response": {"error": {"code": 429, "message": "exhausted", "status": "RESOURCE_EXHAUSTED"}}}),
        ] {
            let mut state = stream_state(false);
            state
                .event(&json!({"response": {"candidates": [{"content": {"parts": [{"text": "partial"}]}}]}}))
                .unwrap();
            state.event(&failure).unwrap();
            let text = drain(&mut state).concat();
            assert!(text.contains("partial"), "{text}");
            assert!(text.contains("\"error\""), "{text}");
            assert!(text.ends_with("data: [DONE]\n\n"), "{text}");
            assert!(state.done && state.failed);
        }
    }
}
