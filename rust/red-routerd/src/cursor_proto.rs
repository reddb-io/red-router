//! The Cursor agent.v1 protobuf codec and Connect framing, ported from the
//! legacy `open-sse/utils/cursorAgentProtobuf.ts` (and its `wire.ts`,
//! `execResults.ts`, `extraExec.ts`, `pi.ts` and
//! `requestedModelParameters.ts` modules) and the built-in exec rejections of
//! `executors/cursor/execRejections.ts`. Hand-rolled like the legacy: the
//! schema is Cursor's private agent.v1 and only the fields the legacy reads or
//! writes are modeled. Pinned by `cursor_oracle.json`.

use crate::kiro_eventstream::JsJson;

const WT_VARINT: u64 = 0;
const WT_LEN: u64 = 2;

// ─── Encoders ───────────────────────────────────────────────────────────────

fn varint(out: &mut Vec<u8>, mut value: u64) {
    while value > 0x7f {
        out.push((value & 0x7f) as u8 | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

fn tag(out: &mut Vec<u8>, field: u64, wire_type: u64) {
    varint(out, (field << 3) | wire_type);
}

pub(crate) fn bytes_field(field: u64, value: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(value.len() + 6);
    tag(&mut out, field, WT_LEN);
    varint(&mut out, value.len() as u64);
    out.extend_from_slice(value);
    out
}

pub(crate) fn string_field(field: u64, value: &str) -> Vec<u8> {
    bytes_field(field, value.as_bytes())
}

pub(crate) fn message(field: u64, parts: &[Vec<u8>]) -> Vec<u8> {
    bytes_field(field, &parts.concat())
}

pub(crate) fn uint_field(field: u64, value: u64) -> Vec<u8> {
    let mut out = Vec::new();
    tag(&mut out, field, WT_VARINT);
    varint(&mut out, value);
    out
}

fn bool_field(field: u64, value: bool) -> Vec<u8> {
    uint_field(field, u64::from(value))
}

/// Legacy `wrapConnectFrame` (uncompressed): flag byte and big-endian length.
pub(crate) fn connect_frame(payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len() + 5);
    out.push(0);
    out.extend_from_slice(
        &u32::try_from(payload.len())
            .unwrap_or(u32::MAX)
            .to_be_bytes(),
    );
    out.extend_from_slice(payload);
    out
}

// ─── Decoders ───────────────────────────────────────────────────────────────

#[derive(Clone, Copy, Debug)]
pub(crate) enum Field<'a> {
    Varint(u64, u64),
    Len(u64, &'a [u8]),
}

impl Field<'_> {
    fn number(&self) -> u64 {
        match self {
            Field::Varint(number, _) | Field::Len(number, _) => *number,
        }
    }
}

fn read_varint(buf: &[u8], mut pos: usize) -> Result<(u64, usize), ()> {
    let mut result = 0_u64;
    let mut shift = 0_u32;
    while pos < buf.len() {
        let byte = buf[pos];
        pos += 1;
        if shift < 64 {
            result |= u64::from(byte & 0x7f) << shift;
        }
        if byte & 0x80 == 0 {
            return Ok((result, pos));
        }
        shift += 7;
    }
    Err(())
}

fn checked_len(length: u64, pos: usize, buf: &[u8]) -> Result<usize, ()> {
    usize::try_from(length)
        .ok()
        .filter(|length| *length <= buf.len().saturating_sub(pos))
        .ok_or(())
}

/// Legacy `decodeFields`: varint and length-delimited fields, fixed-width
/// fields skipped, other wire types rejected.
pub(crate) fn fields(buf: &[u8]) -> Result<Vec<Field<'_>>, ()> {
    let mut out = Vec::new();
    let mut pos = 0;
    while pos < buf.len() {
        let (key, next) = read_varint(buf, pos)?;
        pos = next;
        let number = key >> 3;
        match key & 7 {
            0 => {
                let (value, next) = read_varint(buf, pos)?;
                pos = next;
                out.push(Field::Varint(number, value));
            }
            2 => {
                let (length, next) = read_varint(buf, pos)?;
                let length = checked_len(length, next, buf)?;
                out.push(Field::Len(number, &buf[next..next + length]));
                pos = next + length;
            }
            5 => pos += 4,
            1 => pos += 8,
            _ => return Err(()),
        }
    }
    Ok(out)
}

fn find<'a>(fields: &[Field<'a>], number: u64) -> Option<Field<'a>> {
    fields
        .iter()
        .copied()
        .find(|field| field.number() == number)
}

fn find_len<'a>(fields: &[Field<'a>], number: u64) -> Option<&'a [u8]> {
    match find(fields, number) {
        Some(Field::Len(_, bytes)) => Some(bytes),
        _ => None,
    }
}

fn utf8(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// Legacy `decodeStringField`.
fn string_of(buf: &[u8], number: u64) -> Result<String, ()> {
    Ok(find_len(&fields(buf)?, number)
        .map(utf8)
        .unwrap_or_default())
}

/// Legacy `decodeVarintField`.
fn varint_of(buf: &[u8], number: u64) -> Result<u64, ()> {
    Ok(match find(&fields(buf)?, number) {
        Some(Field::Varint(_, value)) => value,
        _ => 0,
    })
}

// ─── Protobuf Value ─────────────────────────────────────────────────────────

/// The payload of a length-delimited Value member (none for another wire type).
fn len_payload(buf: &[u8], pos: usize, wire: u64) -> Result<Option<&[u8]>, ()> {
    if wire != WT_LEN {
        return Ok(None);
    }
    let (length, after) = read_varint(buf, pos)?;
    let length = checked_len(length, after, buf)?;
    Ok(Some(&buf[after..after + length]))
}

/// Legacy `decodeProtobufValue`.
pub(crate) fn decode_value(buf: &[u8]) -> Result<JsJson, ()> {
    let mut pos = 0;
    while pos < buf.len() {
        let (key, next) = read_varint(buf, pos)?;
        pos = next;
        let wire = key & 7;
        match key >> 3 {
            1 => {
                if wire == WT_VARINT {
                    read_varint(buf, pos)?;
                }
                return Ok(JsJson::Null);
            }
            2 => {
                return Ok(JsJson::Number(if wire == 1 && pos + 8 <= buf.len() {
                    f64::from_le_bytes(buf[pos..pos + 8].try_into().map_err(|_| ())?)
                } else {
                    0.0
                }))
            }
            3 => {
                return Ok(JsJson::String(
                    len_payload(buf, pos, wire)?.map(utf8).unwrap_or_default(),
                ))
            }
            4 => {
                if wire != WT_VARINT {
                    return Ok(JsJson::Bool(false));
                }
                return Ok(JsJson::Bool(read_varint(buf, pos)?.0 != 0));
            }
            5 => {
                let mut members: Vec<(String, JsJson)> = Vec::new();
                if let Some(payload) = len_payload(buf, pos, wire)? {
                    for field in fields(payload)? {
                        let Field::Len(1, entry) = field else {
                            continue;
                        };
                        let entry = fields(entry)?;
                        let key = find_len(&entry, 1).map(utf8).unwrap_or_default();
                        let Some(value) = find_len(&entry, 2) else {
                            continue;
                        };
                        if key.is_empty() {
                            continue;
                        }
                        let value = decode_value(value)?;
                        match members.iter_mut().find(|(name, _)| *name == key) {
                            Some(member) => member.1 = value,
                            None => members.push((key, value)),
                        }
                    }
                }
                return Ok(JsJson::Object(members));
            }
            6 => {
                let mut items = Vec::new();
                if let Some(payload) = len_payload(buf, pos, wire)? {
                    for field in fields(payload)? {
                        if let Field::Len(1, item) = field {
                            items.push(decode_value(item)?);
                        }
                    }
                }
                return Ok(JsJson::Array(items));
            }
            _ => {
                pos = match wire {
                    0 => read_varint(buf, pos)?.1,
                    2 => {
                        let (length, after) = read_varint(buf, pos)?;
                        after + checked_len(length, after, buf)?
                    }
                    1 => pos + 8,
                    5 => pos + 4,
                    _ => pos,
                };
            }
        }
    }
    Ok(JsJson::Null)
}

// ─── Model id translation ───────────────────────────────────────────────────

const EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];
const GPT_LEVELS: [&str; 6] = ["none", "low", "medium", "high", "xhigh", "max"];

type Parameters = Vec<(String, String)>;

fn param(id: &str, value: &str) -> (String, String) {
    (id.to_owned(), value.to_owned())
}

/// Legacy `normalizeCursorModelId`.
fn normalize_model(model: &str) -> String {
    let id = model.trim();
    let alias = match id.to_lowercase().as_str() {
        "" | "composer-2-5" | "composer-2.5-sdk" | "composer-latest" => Some("composer-2.5"),
        "composer-2-5-fast" | "composer-2.5-sdk-fast" | "composer-latest-fast" => {
            Some("composer-2.5-fast")
        }
        "grok-4.5-medium" => Some("cursor-grok-4.5-medium"),
        "grok-4.5-fast-medium" => Some("cursor-grok-4.5-medium-fast"),
        "grok-4.5-high" => Some("cursor-grok-4.5-high"),
        "grok-4.5-fast-high" => Some("cursor-grok-4.5-high-fast"),
        "grok-4.5-xhigh" => Some("cursor-grok-4.5-xhigh"),
        "grok-4.5-fast-xhigh" => Some("cursor-grok-4.5-xhigh-fast"),
        _ => None,
    };
    alias.map_or_else(|| id.to_owned(), str::to_owned)
}

fn split_effort(normalized: &str, prefix: &str, id: &str) -> Option<(String, Parameters)> {
    if !normalized.starts_with(prefix) {
        return None;
    }
    EFFORTS.iter().find_map(|suffix| {
        let marker = format!("-{suffix}");
        (normalized.ends_with(&marker) && normalized.len() > prefix.len() + marker.len()).then(
            || {
                (
                    normalized[..normalized.len() - marker.len()].to_owned(),
                    vec![param(id, suffix)],
                )
            },
        )
    })
}

fn grok_model(normalized: &str) -> Option<(String, Parameters)> {
    let prefix = if normalized.starts_with("cursor-grok-") {
        "cursor-grok-"
    } else if normalized.starts_with("grok-") {
        "grok-"
    } else {
        return None;
    };
    let mut id = normalized;
    let mut extra = Vec::new();
    if id.ends_with("-fast") && id.len() > prefix.len() + "-fast".len() {
        id = &id[..id.len() - "-fast".len()];
        extra.push(param("fast", "true"));
    }
    if let Some((model, mut parameters)) = split_effort(id, prefix, "effort") {
        parameters.extend(extra);
        return Some((model, parameters));
    }
    (!extra.is_empty()).then(|| (id.to_owned(), extra))
}

/// Legacy `resolveOneMillionContextModel`.
fn one_million_model(normalized: &str) -> Option<(String, Parameters)> {
    let legacy = normalized.strip_suffix("-1m")?;
    for family in ["gpt-5.6-sol-", "gpt-5.6-terra-", "gpt-5.6-luna-"] {
        if let Some(reasoning) = legacy.strip_prefix(family) {
            if GPT_LEVELS.contains(&reasoning) {
                return Some((
                    family.trim_end_matches('-').to_owned(),
                    vec![
                        param("context", "1m"),
                        param("reasoning", reasoning),
                        param("fast", "false"),
                    ],
                ));
            }
        }
    }
    // (legacy prefix, wire id, supports fast, trailing thinking)
    for (prefix, model, supports_fast, trailing) in [
        ("claude-fable-5-1", "claude-fable-5-1", false, false),
        ("claude-opus-5", "claude-opus-5", true, false),
        ("claude-opus-4-8", "claude-opus-4-8", true, false),
        ("claude-sonnet-5", "claude-sonnet-5", false, false),
        ("claude-4.6-sonnet", "claude-sonnet-4-6", false, true),
    ] {
        let Some(mut variant) = legacy.strip_prefix(&format!("{prefix}-")) else {
            continue;
        };
        let fast = variant.ends_with("-fast");
        if fast {
            variant = &variant[..variant.len() - "-fast".len()];
            if !supports_fast {
                continue;
            }
        }
        let trailing_thinking = trailing && variant.ends_with("-thinking");
        let leading_thinking = !trailing && variant.starts_with("thinking-");
        if trailing_thinking {
            variant = &variant[..variant.len() - "-thinking".len()];
        }
        if leading_thinking {
            variant = &variant["thinking-".len()..];
        }
        if !EFFORTS.contains(&variant) {
            continue;
        }
        let mut parameters = vec![
            param(
                "thinking",
                if trailing_thinking || leading_thinking {
                    "true"
                } else {
                    "false"
                },
            ),
            param("context", "1m"),
            param("effort", variant),
        ];
        if supports_fast {
            parameters.push(param("fast", if fast { "true" } else { "false" }));
        }
        return Some((model.to_owned(), parameters));
    }
    None
}

/// Legacy `resolveRequestedModel` without a live catalog (the native daemon
/// does not sync Cursor's AvailableModels).
pub(crate) fn resolve_model(model: &str) -> (String, Parameters) {
    let normalized = normalize_model(model);
    if normalized == "auto" {
        return ("default".to_owned(), Vec::new());
    }
    for level in ["cost", "balance", "intelligence"] {
        if normalized == format!("auto-{level}") {
            return ("default".to_owned(), vec![param("optimization", level)]);
        }
    }
    if let Some(resolved) = one_million_model(&normalized) {
        return resolved;
    }
    if normalized.starts_with("composer-") && normalized.ends_with("-fast") {
        return (
            normalized[..normalized.len() - "-fast".len()].to_owned(),
            vec![param("fast", "true")],
        );
    }
    grok_model(&normalized)
        .or_else(|| split_effort(&normalized, "claude-", "effort"))
        .or_else(|| split_effort(&normalized, "gpt-", "reasoning"))
        .unwrap_or((normalized, Vec::new()))
}

/// Legacy `applyCursorReasoningEffort`.
pub(crate) fn apply_effort(
    (model, mut parameters): (String, Parameters),
    effort: Option<&str>,
) -> (String, Parameters) {
    let Some(effort) = effort.filter(|effort| !effort.is_empty()) else {
        return (model, parameters);
    };
    if parameters
        .iter()
        .any(|(id, _)| id == "effort" || id == "reasoning")
    {
        return (model, parameters);
    }
    let grok = model.starts_with("grok-") || model.starts_with("cursor-grok-");
    let claude = ["claude-opus-", "claude-sonnet-", "claude-fable-"]
        .iter()
        .any(|prefix| model.starts_with(prefix));
    let gpt = model.starts_with("gpt-5.");
    let levels: &[&str] = if gpt { &GPT_LEVELS } else { &EFFORTS };
    if !levels.contains(&effort) || !(grok || claude || gpt) {
        return (model, parameters);
    }
    if GPT_LEVELS.iter().any(|tier| {
        model.ends_with(&format!("-{tier}")) || model.ends_with(&format!("-{tier}-fast"))
    }) {
        return (model, parameters);
    }
    parameters.push(param(if gpt { "reasoning" } else { "effort" }, effort));
    (model, parameters)
}

// ─── Request ────────────────────────────────────────────────────────────────

/// Legacy `buildAgentRequestBody` for a turn without images, tools or a system
/// prompt blob: the AgentClientMessage run request in one Connect frame.
pub(crate) fn run_request(
    model: &str,
    effort: Option<&str>,
    user_text: &str,
    conversation_id: &str,
    message_id: &str,
) -> Vec<u8> {
    let (model, parameters) = apply_effort(resolve_model(model), effort);
    let user_message = message(
        1,
        &[
            string_field(1, user_text),
            string_field(2, message_id),
            message(3, &[]),
            uint_field(4, 1),
        ],
    );
    let action = message(2, &[message(1, &[user_message])]);
    let mut requested = vec![string_field(1, &model)];
    for (id, value) in &parameters {
        requested.push(message(3, &[string_field(1, id), string_field(2, value)]));
    }
    let request = message(
        1,
        &[
            message(1, &[]),
            action,
            message(
                3,
                &[
                    string_field(1, &model),
                    string_field(3, &model),
                    string_field(4, &model),
                ],
            ),
            message(4, &[]),
            string_field(5, conversation_id),
            message(9, &requested),
            uint_field(12, 0),
            string_field(16, conversation_id),
        ],
    );
    connect_frame(&request)
}

// ─── Server messages ────────────────────────────────────────────────────────

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct TurnUsage {
    pub(crate) input: Option<u64>,
    pub(crate) output: Option<u64>,
    pub(crate) cache_read: Option<u64>,
    pub(crate) cache_write: Option<u64>,
    pub(crate) reasoning: Option<u64>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Delta {
    Text(String),
    Thinking(String),
    ThinkingComplete,
    TokenDelta(u64),
    TurnEnded(Option<TurnUsage>),
    Heartbeat,
    ToolCallStarted,
    ToolCallCompleted,
    KvServerMessage,
    Unknown(u64),
}

/// Legacy `decodeAgentServerMessage` (native todo-write completions are a
/// tool bridge and stay with the tool calls).
pub(crate) fn decode_updates(payload: &[u8]) -> Result<Vec<Delta>, ()> {
    let mut out = Vec::new();
    for top in fields(payload)? {
        match top {
            Field::Len(4, _) => out.push(Delta::KvServerMessage),
            Field::Len(1, updates) => {
                for update in fields(updates)? {
                    out.push(match update {
                        Field::Len(1, bytes) => Delta::Text(string_of(bytes, 1)?),
                        Field::Len(4, bytes) => Delta::Thinking(string_of(bytes, 1)?),
                        Field::Len(8, bytes) => Delta::TokenDelta(varint_of(bytes, 1)?),
                        Field::Varint(1 | 4 | 8, _) => continue,
                        field => match field.number() {
                            5 => Delta::ThinkingComplete,
                            2 => Delta::ToolCallStarted,
                            3 => Delta::ToolCallCompleted,
                            13 => Delta::Heartbeat,
                            14 => Delta::TurnEnded(match field {
                                Field::Len(_, bytes) => turn_usage(bytes)?,
                                Field::Varint(..) => None,
                            }),
                            number => Delta::Unknown(number),
                        },
                    });
                }
            }
            _ => {}
        }
    }
    Ok(out)
}

fn turn_usage(bytes: &[u8]) -> Result<Option<TurnUsage>, ()> {
    let fields = fields(bytes)?;
    let read = |number: u64| {
        fields
            .iter()
            .find_map(|field| match field {
                Field::Varint(n, value) if *n == number => Some(*value),
                _ => None,
            })
            .filter(|value| *value < 1_u64 << 53)
    };
    let usage = TurnUsage {
        input: read(1),
        output: read(2),
        cache_read: read(3),
        cache_write: read(4),
        reasoning: read(5),
    };
    Ok((usage != TurnUsage::default()).then_some(usage))
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum KvEvent {
    GetBlob {
        id: u64,
        blob: Vec<u8>,
        metadata: Option<Vec<u8>>,
    },
    SetBlob {
        id: u64,
        blob: Vec<u8>,
        data: Vec<u8>,
        metadata: Option<Vec<u8>>,
    },
}

/// Legacy `decodeKvServerEvent`.
pub(crate) fn decode_kv(payload: &[u8]) -> Result<Option<KvEvent>, ()> {
    let Some(top) = (match find(&fields(payload)?, 4) {
        Some(Field::Len(_, bytes)) => Some(bytes),
        _ => None,
    }) else {
        return Ok(None);
    };
    let fields = fields(top)?;
    let id = match find(&fields, 1) {
        Some(Field::Varint(_, id)) => id,
        _ => 0,
    };
    let metadata = find_len(&fields, 4).map(<[u8]>::to_vec);
    if let Some(args) = find_len(&fields, 2) {
        let args = self::fields(args)?;
        return Ok(Some(KvEvent::GetBlob {
            id,
            blob: find_len(&args, 1).unwrap_or_default().to_vec(),
            metadata,
        }));
    }
    let Some(args) = find_len(&fields, 3) else {
        return Ok(None);
    };
    let args = self::fields(args)?;
    Ok(Some(KvEvent::SetBlob {
        id,
        blob: find_len(&args, 1).unwrap_or_default().to_vec(),
        data: find_len(&args, 2).unwrap_or_default().to_vec(),
        metadata,
    }))
}

fn kv_frame(id: u64, result: Vec<u8>, metadata: Option<&[u8]>) -> Vec<u8> {
    let mut parts = Vec::new();
    if id != 0 {
        parts.push(uint_field(1, id));
    }
    parts.push(result);
    if let Some(metadata) = metadata.filter(|metadata| !metadata.is_empty()) {
        parts.push(bytes_field(4, metadata));
    }
    connect_frame(&message(3, &parts))
}

/// Legacy `encodeKvGetBlobResult` / `encodeKvSetBlobResult`.
pub(crate) fn kv_answer(event: &KvEvent, stored: Option<&[u8]>) -> Vec<u8> {
    match event {
        KvEvent::GetBlob { id, metadata, .. } => kv_frame(
            *id,
            message(2, &[bytes_field(1, stored.unwrap_or_default())]),
            metadata.as_deref(),
        ),
        KvEvent::SetBlob { id, metadata, .. } => {
            kv_frame(*id, message(3, &[]), metadata.as_deref())
        }
    }
}

/// One ExecServerMessage the server sent: its kind and what answering it needs.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ExecEvent {
    pub(crate) kind: &'static str,
    pub(crate) id: u64,
    pub(crate) exec_id: String,
    pub(crate) variant: u64,
    variant_bytes: Vec<u8>,
}

const EXTRA_KINDS: [(u64, &str); 18] = [
    (18, "exec_read_mcp_resource"),
    (21, "exec_record_screen"),
    (22, "exec_computer_use"),
    (27, "exec_execute_hook"),
    (28, "exec_subagent"),
    (29, "exec_redacted_read"),
    (30, "exec_force_background_shell"),
    (31, "exec_force_background_subagent"),
    (37, "exec_subagent_await"),
    (38, "exec_smart_mode_classifier"),
    (40, "exec_canvas_diagnostics"),
    (41, "exec_shell_allowlist_precheck"),
    (42, "exec_mcp_allowlist_precheck"),
    (43, "exec_web_fetch_allowlist_precheck"),
    (44, "exec_git_diff"),
    (53, "exec_conversation_search"),
    (54, "exec_agent_store_conflict"),
    (56, "exec_adopt"),
];

const PI_KINDS: [&str; 7] = [
    "exec_pi_read",
    "exec_pi_bash",
    "exec_pi_edit",
    "exec_pi_write",
    "exec_pi_grep",
    "exec_pi_find",
    "exec_pi_ls",
];

fn exec_kind(variant: u64) -> Option<&'static str> {
    Some(match variant {
        10 => "exec_request_context",
        7 => "exec_read",
        3 => "exec_write",
        4 => "exec_delete",
        8 => "exec_ls",
        5 => "exec_grep",
        9 => "exec_diagnostics",
        2 => "exec_shell",
        14 => "exec_shell_stream",
        16 => "exec_bg_shell",
        52 => "exec_mini_swe_bash",
        20 => "exec_fetch",
        23 => "exec_write_shell_stdin",
        11 => "exec_mcp",
        17 => "exec_list_mcp_resources",
        36 => "exec_mcp_state",
        45..=51 => PI_KINDS[usize::try_from(variant - 45).ok()?],
        _ => EXTRA_KINDS
            .iter()
            .find(|(field, _)| *field == variant)
            .map(|(_, kind)| *kind)?,
    })
}

/// Legacy `decodeExecServerEvent`.
pub(crate) fn decode_exec(payload: &[u8]) -> Result<Option<ExecEvent>, ()> {
    let Some(Field::Len(_, top)) = find(&fields(payload)?, 2) else {
        return Ok(None);
    };
    let fields = fields(top)?;
    let id = match find(&fields, 1) {
        Some(Field::Varint(_, id)) => id,
        _ => 0,
    };
    let variant = fields
        .iter()
        .find_map(|field| match field {
            Field::Len(number, bytes) if exec_kind(*number).is_some() => Some((*number, *bytes)),
            _ => None,
        })
        .or_else(|| {
            fields.iter().find_map(|field| match field {
                Field::Len(number, bytes) if !matches!(number, 15 | 19 | 57) => {
                    Some((*number, *bytes))
                }
                _ => None,
            })
        });
    let Some((variant, variant_bytes)) = variant else {
        return Ok(None);
    };
    let event = ExecEvent {
        kind: exec_kind(variant).unwrap_or("exec_unknown"),
        id,
        exec_id: find_len(&fields, 15).map(utf8).unwrap_or_default(),
        variant,
        variant_bytes: variant_bytes.to_vec(),
    };
    // The legacy decoders read their arguments eagerly: a malformed argument
    // message fails the frame.
    if matches!(
        event.kind,
        "exec_read"
            | "exec_write"
            | "exec_delete"
            | "exec_ls"
            | "exec_grep"
            | "exec_shell"
            | "exec_shell_stream"
            | "exec_bg_shell"
            | "exec_mini_swe_bash"
            | "exec_fetch"
            | "exec_mcp"
            | "exec_mcp_state"
            | "exec_read_mcp_resource"
            | "exec_subagent"
            | "exec_redacted_read"
            | "exec_subagent_await"
            | "exec_canvas_diagnostics"
            | "exec_git_diff"
            | "exec_adopt"
    ) || PI_KINDS.contains(&event.kind)
    {
        self::fields(&event.variant_bytes)?;
    }
    if event.kind == "exec_mcp" {
        event.mcp_call()?;
    }
    if event.kind == "exec_execute_hook" {
        event.hook_field()?;
    }
    Ok(Some(event))
}

impl ExecEvent {
    /// Legacy `exec_execute_hook.hookField`: the hook variant of the request.
    pub(crate) fn hook_field(&self) -> Result<u64, ()> {
        let request = fields(&self.variant_bytes)?
            .into_iter()
            .find_map(|field| match field {
                Field::Len(1, bytes) => Some(bytes),
                _ => None,
            });
        let Some(request) = request else { return Ok(0) };
        Ok(fields(request)?
            .into_iter()
            .find_map(|field| match field {
                Field::Len(number, _) if matches!(number, 1..=9 | 11) => Some(number),
                _ => None,
            })
            .unwrap_or(0))
    }

    /// `mcp_state` server identifiers.
    pub(crate) fn server_identifiers(&self) -> Result<Vec<String>, ()> {
        Ok(fields(&self.variant_bytes)?
            .into_iter()
            .filter_map(|field| match field {
                Field::Len(1, bytes) => Some(utf8(bytes)),
                _ => None,
            })
            .collect())
    }

    /// `exec_mcp`: the tool name and its decoded arguments.
    pub(crate) fn mcp_call(&self) -> Result<(String, JsJson), ()> {
        let fields = fields(&self.variant_bytes)?;
        let name = find_len(&fields, 5)
            .or_else(|| find_len(&fields, 1))
            .map(utf8)
            .unwrap_or_default();
        let mut args: Vec<(String, JsJson)> = Vec::new();
        for field in &fields {
            let Field::Len(2, entry) = field else {
                continue;
            };
            let entry = self::fields(entry)?;
            let key = find_len(&entry, 1).map(utf8).unwrap_or_default();
            let Some(value) = find_len(&entry, 2) else {
                continue;
            };
            if key.is_empty() {
                continue;
            }
            let value = decode_value(value)?;
            match args.iter_mut().find(|(name, _)| *name == key) {
                Some(member) => member.1 = value,
                None => args.push((key, value)),
            }
        }
        Ok((name, JsJson::Object(args)))
    }

    fn string(&self, number: u64) -> String {
        string_of(&self.variant_bytes, number).unwrap_or_default()
    }

    fn envelope(&self, result_field: u64, result: Vec<u8>) -> Vec<u8> {
        connect_frame(&message(
            2,
            &[
                uint_field(1, self.id),
                string_field(15, &self.exec_id),
                message(result_field, &[result]),
            ],
        ))
    }

    /// Legacy `encodeRequestContextResponse` without tools.
    pub(crate) fn request_context_answer(&self) -> Vec<u8> {
        self.envelope(10, message(1, &[message(1, &[])]))
    }

    /// Legacy `encodeMcpStateResponse` declaring one server without tools.
    pub(crate) fn mcp_state_answer(&self, server: &str) -> Vec<u8> {
        let server = message(
            1,
            &[
                string_field(1, server),
                string_field(2, server),
                string_field(7, "ready"),
            ],
        );
        self.envelope(36, message(1, &[server]))
    }

    /// Legacy `encodeExecListMcpResourcesResult`.
    pub(crate) fn list_mcp_resources_answer(&self) -> Vec<u8> {
        self.envelope(17, message(1, &[]))
    }

    /// Legacy `buildExecRejection`: the fail-closed answer to a built-in exec
    /// when no client tool can take it.
    pub(crate) fn rejection(&self) -> Option<Vec<u8>> {
        const REASON: &str =
            "Tool not available in this environment. Use the MCP tools provided instead.";
        let path = |field| {
            message(
                field,
                &[string_field(1, &self.string(1)), string_field(2, REASON)],
            )
        };
        let shell = |field| {
            message(
                field,
                &[
                    string_field(1, &self.string(1)),
                    string_field(2, &self.string(2)),
                    string_field(3, REASON),
                ],
            )
        };
        if let Some(index) = PI_KINDS.iter().position(|kind| *kind == self.kind) {
            return Some(self.envelope(46 + index as u64, message(2, &[string_field(1, REASON)])));
        }
        Some(match self.kind {
            "exec_read" => self.envelope(7, path(3)),
            "exec_write" => self.envelope(3, path(6)),
            "exec_delete" => self.envelope(4, path(6)),
            "exec_ls" => self.envelope(8, path(3)),
            "exec_grep" => self.envelope(5, message(2, &[string_field(1, REASON)])),
            "exec_diagnostics" => self.envelope(9, Vec::new()),
            "exec_shell" => self.envelope(2, shell(4)),
            "exec_mini_swe_bash" => self.envelope(55, shell(4)),
            "exec_shell_stream" => {
                let mut frame = self.envelope(14, shell(5));
                frame.extend(connect_frame(&message(
                    5,
                    &[message(1, &[uint_field(1, self.id)])],
                )));
                frame
            }
            "exec_bg_shell" => self.envelope(16, shell(3)),
            "exec_fetch" => self.envelope(
                20,
                message(
                    2,
                    &[string_field(1, &self.string(1)), string_field(2, REASON)],
                ),
            ),
            "exec_write_shell_stdin" => self.envelope(23, message(2, &[string_field(1, REASON)])),
            _ => return self.extra_rejection(),
        })
    }

    /// Legacy `encodeExtraExecResult`.
    fn extra_rejection(&self) -> Option<Vec<u8>> {
        let hook = if self.kind == "exec_execute_hook" {
            self.hook_field().unwrap_or(0)
        } else {
            0
        };
        if self.kind == "exec_git_diff" || (self.kind == "exec_execute_hook" && hook == 0) {
            return Some(connect_frame(&message(
                5,
                &[message(
                    2,
                    &[
                        uint_field(1, self.id),
                        string_field(2, "This Cursor operation is unavailable in this client"),
                    ],
                )],
            )));
        }
        let unavailable = |field, text: &str| message(field, &[string_field(1, text)]);
        let result = match self.kind {
            "exec_read_mcp_resource" => message(4, &[string_field(1, &self.string(2))]),
            "exec_record_screen" => {
                unavailable(4, "Screen recording is unavailable in this client")
            }
            "exec_computer_use" => unavailable(2, "Computer use is unavailable in this client"),
            "exec_execute_hook" => message(1, &[message(hook, &[])]),
            "exec_subagent" => message(
                2,
                &[
                    string_field(1, &self.string(6)),
                    string_field(2, "Subagents are unavailable in this client"),
                ],
            ),
            "exec_force_background_shell" | "exec_force_background_subagent" => uint_field(1, 2),
            "exec_subagent_await" => message(3, &[string_field(1, &self.string(1))]),
            "exec_redacted_read" => message(
                3,
                &[
                    string_field(1, &self.string(1)),
                    string_field(2, "Redacted file reads are unavailable in this client"),
                ],
            ),
            "exec_canvas_diagnostics" => message(
                2,
                &[
                    string_field(1, &self.string(1)),
                    string_field(2, "Canvas diagnostics are unavailable in this client"),
                ],
            ),
            "exec_shell_allowlist_precheck"
            | "exec_mcp_allowlist_precheck"
            | "exec_web_fetch_allowlist_precheck" => bool_field(1, false),
            "exec_adopt" => [
                string_field(1, &self.string(1)),
                string_field(5, "Adopting a subagent is unavailable in this client"),
            ]
            .concat(),
            "exec_smart_mode_classifier"
            | "exec_conversation_search"
            | "exec_agent_store_conflict" => {
                unavailable(2, "This Cursor tool is unavailable in this client")
            }
            _ => return None,
        };
        Some(self.envelope(self.variant, result))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn oracle() -> serde_json::Value {
        serde_json::from_str(include_str!("cursor_oracle.json")).unwrap()
    }

    fn unhex(value: &serde_json::Value) -> Vec<u8> {
        hex::decode(value.as_str().unwrap()).unwrap()
    }

    #[test]
    fn run_requests_match_the_legacy_encoder() {
        for case in oracle()["requests"].as_array().unwrap() {
            let frame = run_request(
                case["modelId"].as_str().unwrap(),
                case["reasoningEffort"].as_str(),
                case["userText"].as_str().unwrap(),
                case["conversationId"].as_str().unwrap(),
                case["messageId"].as_str().unwrap(),
            );
            assert_eq!(
                hex::encode(frame),
                case["frame"].as_str().unwrap(),
                "{case}"
            );
        }
    }

    #[test]
    fn exec_events_are_answered_as_the_legacy() {
        for case in oracle()["exec"].as_array().unwrap() {
            let event = decode_exec(&unhex(&case["payload"])).unwrap();
            assert_eq!(
                event.as_ref().map(|event| event.kind),
                case["kind"].as_str(),
                "{case}"
            );
            let Some(event) = event else { continue };
            if let Some(variant) = case["variant"].as_u64() {
                assert_eq!(event.variant, variant);
            }
            if let Some(hook) = case["hookField"].as_u64() {
                assert_eq!(event.hook_field().unwrap(), hook);
            }
            let answer = match event.kind {
                "exec_request_context" => Some(event.request_context_answer()),
                "exec_list_mcp_resources" => Some(event.list_mcp_resources_answer()),
                "exec_mcp_state" => {
                    let identifiers = event.server_identifiers().unwrap();
                    let server = identifiers
                        .iter()
                        .find(|id| !id.trim().is_empty())
                        .map_or("omniroute", String::as_str);
                    Some(event.mcp_state_answer(server))
                }
                "exec_mcp" | "exec_unknown" => None,
                _ => event.rejection(),
            };
            assert_eq!(
                answer.map(hex::encode).as_deref(),
                case["answer"].as_str(),
                "{case}"
            );
        }
    }

    #[test]
    fn kv_events_are_answered_as_the_legacy() {
        for case in oracle()["kv"].as_array().unwrap() {
            let event = decode_kv(&unhex(&case["payload"])).unwrap();
            let kind = event.as_ref().map(|event| match event {
                KvEvent::GetBlob { .. } => "kv_get_blob",
                KvEvent::SetBlob { .. } => "kv_set_blob",
            });
            assert_eq!(kind, case["kind"].as_str(), "{case}");
            let answer = event.map(|event| {
                let stored = match &event {
                    KvEvent::GetBlob { blob, .. } if blob == &[0xab, 0x01] => {
                        Some(b"stored-blob".as_slice())
                    }
                    _ => None,
                };
                hex::encode(kv_answer(&event, stored))
            });
            assert_eq!(answer.as_deref(), case["answer"].as_str(), "{case}");
        }
    }

    #[test]
    fn interaction_updates_decode_as_the_legacy() {
        for case in oracle()["updates"].as_array().unwrap() {
            let deltas = decode_updates(&unhex(&case["payload"])).unwrap();
            let rendered: Vec<serde_json::Value> = deltas
                .iter()
                .map(|delta| match delta {
                    Delta::Text(text) => serde_json::json!({"kind":"text","text":text}),
                    Delta::Thinking(text) => serde_json::json!({"kind":"thinking","text":text}),
                    Delta::ThinkingComplete => serde_json::json!({"kind":"thinking_complete"}),
                    Delta::TokenDelta(tokens) => {
                        serde_json::json!({"kind":"token_delta","tokens":tokens})
                    }
                    Delta::TurnEnded(usage) => {
                        let mut value = serde_json::json!({"kind":"turn_ended"});
                        if let Some(usage) = usage {
                            let mut map = serde_json::Map::new();
                            for (key, field) in [
                                ("inputTokens", usage.input),
                                ("outputTokens", usage.output),
                                ("cacheReadTokens", usage.cache_read),
                                ("cacheWriteTokens", usage.cache_write),
                                ("reasoningTokens", usage.reasoning),
                            ] {
                                if let Some(field) = field {
                                    map.insert(key.to_owned(), field.into());
                                }
                            }
                            value["usage"] = serde_json::Value::Object(map);
                        }
                        value
                    }
                    Delta::Heartbeat => serde_json::json!({"kind":"heartbeat"}),
                    Delta::ToolCallStarted => serde_json::json!({"kind":"tool_call_started"}),
                    Delta::ToolCallCompleted => serde_json::json!({"kind":"tool_call_completed"}),
                    Delta::KvServerMessage => serde_json::json!({"kind":"kv_server_message"}),
                    Delta::Unknown(field) => serde_json::json!({"kind":"unknown","field":field}),
                })
                .collect();
            assert_eq!(serde_json::Value::Array(rendered), case["deltas"], "{case}");
        }
    }

    #[test]
    fn protobuf_values_and_malformed_fields_decode_as_the_legacy() {
        // Struct { "b": List [1.5, "x"], "a": true } built by hand.
        let list = message(
            6,
            &[
                message(
                    1,
                    &[{
                        let mut v = vec![0x11];
                        v.extend_from_slice(&1.5_f64.to_le_bytes());
                        v
                    }],
                ),
                message(1, &[string_field(3, "x")]),
            ],
        );
        let entry =
            |key: &str, value: Vec<u8>| message(1, &[string_field(1, key), message(2, &[value])]);
        let value = message(
            5,
            &[
                entry("b", list),
                entry("a", uint_field(4, 1)),
                entry("b", uint_field(1, 0)),
            ],
        );
        assert_eq!(
            decode_value(&value).unwrap().stringify(),
            r#"{"b":null,"a":true}"#
        );
        assert!(fields(&[0x0a, 0x05, 0x01]).is_err());
        assert!(fields(&[0x0b]).is_err());
    }
}
