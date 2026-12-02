//! The Cursor agent.v1 protobuf codec and Connect framing, ported from the
//! legacy `open-sse/utils/cursorAgentProtobuf.ts` (and its `wire.ts`,
//! `execResults.ts`, `extraExec.ts`, `pi.ts` and
//! `requestedModelParameters.ts` modules) and the built-in exec rejections of
//! `executors/cursor/execRejections.ts`. Hand-rolled like the legacy: the
//! schema is Cursor's private agent.v1 and only the fields the legacy reads or
//! writes are modeled. Pinned by `cursor_oracle.json`.

use crate::kiro_eventstream::JsJson;

const WT_VARINT: u64 = 0;
const WT_FIXED64: u64 = 1;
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

/// Legacy `buildAgentRequestBody` without a system prompt blob: the
/// AgentClientMessage run request in one Connect frame, the declared tools in
/// `mcp_tools` and the turn's images (`SelectedImage` bodies) in the user
/// message's `selected_context`.
pub(crate) fn run_request(
    model: &str,
    effort: Option<&str>,
    user_text: &str,
    conversation_id: &str,
    message_id: &str,
    tools: &[McpTool],
    images: &[Vec<u8>],
) -> Vec<u8> {
    let (model, parameters) = apply_effort(resolve_model(model), effort);
    let selected: Vec<Vec<u8>> = images.iter().map(|image| bytes_field(1, image)).collect();
    let user_message = message(
        1,
        &[
            string_field(1, user_text),
            string_field(2, message_id),
            message(3, &selected),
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
            message(
                4,
                &tools
                    .iter()
                    .map(|tool| message(1, &[tool.body()]))
                    .collect::<Vec<_>>(),
            ),
            string_field(5, conversation_id),
            message(9, &requested),
            uint_field(12, 0),
            string_field(16, conversation_id),
        ],
    );
    connect_frame(&request)
}

// ─── Client tools ───────────────────────────────────────────────────────────

/// The MCP server name the legacy declares to Cursor for the client's tools
/// (`OMNIROUTE_MCP_SERVER_IDENTIFIER`).
pub(crate) const MCP_SERVER_IDENTIFIER: &str = "omniroute";

/// Legacy `encodeProtobufValue`: a JSON value as a google.protobuf.Value body.
pub(crate) fn encode_value(value: &JsJson) -> Vec<u8> {
    match value {
        JsJson::Null => uint_field(1, 0),
        JsJson::Number(number) => {
            let mut out = Vec::with_capacity(9);
            tag(&mut out, 2, WT_FIXED64);
            out.extend_from_slice(&number.to_le_bytes());
            out
        }
        JsJson::String(text) => string_field(3, text),
        JsJson::Bool(flag) => bool_field(4, *flag),
        JsJson::Array(items) => message(
            6,
            &items
                .iter()
                .map(|item| message(1, &[encode_value(item)]))
                .collect::<Vec<_>>(),
        ),
        JsJson::Object(_) => message(
            5,
            &value
                .entries()
                .into_iter()
                .map(|(key, item)| {
                    message(
                        1,
                        &[string_field(1, key), message(2, &[encode_value(item)])],
                    )
                })
                .collect::<Vec<_>>(),
        ),
    }
}

/// Legacy `McpToolDefinition` of a client tool (provider identifier
/// `omniroute`, tool name = name).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct McpTool {
    pub(crate) name: String,
    pub(crate) description: String,
    pub(crate) schema: Vec<u8>,
}

impl McpTool {
    /// Legacy `encodeMcpToolDefinitionBody`.
    pub(crate) fn body(&self) -> Vec<u8> {
        [
            string_field(1, &self.name),
            string_field(2, &self.description),
            bytes_field(3, &self.schema),
            string_field(4, MCP_SERVER_IDENTIFIER),
            string_field(5, &self.name),
        ]
        .concat()
    }
}

// ─── Held exec answers ──────────────────────────────────────────────────────

/// Legacy `wrapExecClientMessage`.
fn exec_answer(id: u64, exec_id: &str, result_field: u64, result: Vec<u8>) -> Vec<u8> {
    connect_frame(&message(
        2,
        &[
            uint_field(1, id),
            string_field(15, exec_id),
            message(result_field, &[result]),
        ],
    ))
}

/// `text.split("\n").length` of a non-empty text, 0 for an empty one.
fn line_count(text: &str) -> u64 {
    if text.is_empty() {
        0
    } else {
        text.matches('\n').count() as u64 + 1
    }
}

/// Legacy `encodeExecReadSuccess`.
pub(crate) fn read_success(id: u64, exec_id: &str, path: &str, content: &str) -> Vec<u8> {
    let success = message(
        1,
        &[
            string_field(1, path),
            string_field(2, content),
            uint_field(3, line_count(content)),
            uint_field(4, content.len() as u64),
        ],
    );
    exec_answer(id, exec_id, 7, success)
}

/// Legacy `encodeExecReadFileNotFound`.
pub(crate) fn read_not_found(id: u64, exec_id: &str, path: &str) -> Vec<u8> {
    exec_answer(id, exec_id, 7, message(4, &[string_field(1, path)]))
}

/// Legacy `encodeExecWriteSuccess`.
pub(crate) fn write_success(
    id: u64,
    exec_id: &str,
    path: &str,
    text: &str,
    content_after: bool,
) -> Vec<u8> {
    let mut parts = vec![
        string_field(1, path),
        uint_field(2, line_count(text)),
        uint_field(3, text.len() as u64),
    ];
    if content_after {
        parts.push(string_field(4, text));
    }
    exec_answer(id, exec_id, 3, message(1, &parts))
}

/// Legacy `encodeExecWriteError`.
pub(crate) fn write_error(id: u64, exec_id: &str, path: &str) -> Vec<u8> {
    let error = message(
        5,
        &[
            string_field(1, path),
            string_field(
                2,
                "Client write failed. Read the file and use Edit for existing content.",
            ),
        ],
    );
    exec_answer(id, exec_id, 3, error)
}

/// Legacy `encodeExecFetchSuccess`.
pub(crate) fn fetch_success(id: u64, exec_id: &str, url: &str, content: &str) -> Vec<u8> {
    let success = message(
        1,
        &[
            string_field(1, url),
            string_field(2, content),
            uint_field(3, 200),
            string_field(4, "text/plain"),
        ],
    );
    exec_answer(id, exec_id, 20, success)
}

/// Legacy `encodeExecShellSuccess` (`result_field` 2, or 55 for the mini SWE
/// agent's bash).
pub(crate) fn shell_success(
    id: u64,
    exec_id: &str,
    command: &str,
    working_dir: &str,
    stdout: &str,
    result_field: u64,
) -> Vec<u8> {
    let success = message(
        1,
        &[
            string_field(1, command),
            string_field(2, working_dir),
            uint_field(3, 0),
            string_field(5, stdout),
        ],
    );
    exec_answer(id, exec_id, result_field, success)
}

/// Legacy `encodeExecShellStreamResult`: start, stdout, exit and the stream
/// close.
pub(crate) fn shell_stream_result(
    id: u64,
    exec_id: &str,
    stdout: &str,
    working_dir: &str,
) -> Vec<u8> {
    let mut out = exec_answer(id, exec_id, 14, message(4, &[]));
    out.extend(exec_answer(
        id,
        exec_id,
        14,
        message(1, &[string_field(1, stdout)]),
    ));
    out.extend(exec_answer(
        id,
        exec_id,
        14,
        message(3, &[uint_field(1, 0), string_field(2, working_dir)]),
    ));
    out.extend(connect_frame(&message(
        5,
        &[message(1, &[uint_field(1, id)])],
    )));
    out
}

/// Legacy `encodeExecLsSuccess`.
pub(crate) fn ls_success(id: u64, exec_id: &str, path: &str, output: &str) -> Vec<u8> {
    let files: Vec<&str> = output
        .split('\n')
        .map(js_trim)
        .filter(|line| !line.is_empty() && !line.starts_with("Found ") && *line != "No files found")
        .map(|line| {
            let cut = line.rfind(['/', '\\']).map_or(0, |index| index + 1);
            &line[cut..]
        })
        .filter(|name| !name.is_empty())
        .collect();
    let mut node = vec![string_field(1, path)];
    node.extend(
        files
            .iter()
            .map(|file| message(3, &[string_field(1, file)])),
    );
    node.push(bool_field(4, true));
    node.push(uint_field(6, files.len() as u64));
    exec_answer(id, exec_id, 8, message(1, &[message(1, &node)]))
}

fn grep_error(id: u64, exec_id: &str, error: &str) -> Vec<u8> {
    exec_answer(id, exec_id, 5, message(2, &[string_field(1, error)]))
}

/// Legacy `lineNumber` of the grep result parser.
fn grep_line_number(value: &str) -> Option<u64> {
    if value.is_empty() || value.len() > 10 || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    value
        .parse::<u64>()
        .ok()
        .filter(|number| *number <= 0xffff_ffff)
}

type GrepFiles = Vec<(String, Vec<(u64, String)>)>;

/// `Map.set`: replaces the value in place, or appends.
fn grep_set(files: &mut GrepFiles, file: &str, matches: Vec<(u64, String)>) {
    match files.iter_mut().find(|(name, _)| name == file) {
        Some(entry) => entry.1 = matches,
        None => files.push((file.to_owned(), matches)),
    }
}

/// Legacy `encodeExecGrepSuccess`: the client's grep output parsed back into
/// Cursor's per-file results.
pub(crate) fn grep_success(
    id: u64,
    exec_id: &str,
    pattern: &str,
    path: &str,
    output: &str,
    output_mode: &str,
) -> Vec<u8> {
    let file_search = if output_mode.is_empty() {
        js_trim(pattern).is_empty()
    } else {
        output_mode == "files_with_matches"
    };
    let mode = if !output_mode.is_empty() {
        output_mode
    } else if file_search {
        "files_with_matches"
    } else {
        "content"
    };
    if !matches!(mode, "files_with_matches" | "content" | "count") {
        return grep_error(id, exec_id, "Unsupported grep output mode");
    }
    let mut by_file: GrepFiles = Vec::new();
    let mut current = String::new();
    let mut recognized = false;
    for raw in output.split('\n') {
        let line = js_trim(raw);
        if line.is_empty() {
            continue;
        }
        if line.starts_with("Found ") || line == "No matches found" || line == "No files found" {
            recognized = true;
            continue;
        }
        if let Some(rest) = line.strip_prefix("Line ").filter(|_| !current.is_empty()) {
            let numbered = rest
                .find(':')
                .and_then(|colon| grep_line_number(&rest[..colon]).map(|number| (colon, number)));
            if let Some((colon, number)) = numbered {
                if let Some(entry) = by_file.iter_mut().find(|(name, _)| *name == current) {
                    entry
                        .1
                        .push((number, js_trim_start(&rest[colon + 1..]).to_owned()));
                }
                recognized = true;
                continue;
            }
        }
        if let Some(file) = line
            .strip_suffix(':')
            .filter(|_| !line.starts_with("Line "))
        {
            current = file.to_owned();
            if !by_file.iter().any(|(name, _)| *name == current) {
                by_file.push((current.clone(), Vec::new()));
            }
            recognized = true;
            continue;
        }
        let colons: Vec<usize> = line.match_indices(':').map(|(index, _)| index).collect();
        for (position, colon) in colons.iter().enumerate() {
            let Some(next) = colons.get(position + 1) else {
                break;
            };
            let Some(number) = grep_line_number(&line[colon + 1..*next]) else {
                continue;
            };
            if *colon == 0 {
                continue;
            }
            let file = &line[..*colon];
            let mut matches = by_file
                .iter()
                .find(|(name, _)| name == file)
                .map(|(_, matches)| matches.clone())
                .unwrap_or_default();
            matches.push((number, line[next + 1..].to_owned()));
            grep_set(&mut by_file, file, matches);
            recognized = true;
            break;
        }
        if file_search && (line.starts_with('/') || !line.contains(' ')) {
            grep_set(&mut by_file, line, Vec::new());
            recognized = true;
        }
    }
    if !js_trim(output).is_empty() && !recognized {
        return grep_error(id, exec_id, "Unrecognized grep result format");
    }
    let matched: Vec<&(String, Vec<(u64, String)>)> = by_file
        .iter()
        .filter(|(_, matches)| !matches.is_empty())
        .collect();
    let total: u64 = matched
        .iter()
        .map(|(_, matches)| matches.len() as u64)
        .sum();
    let union = if file_search {
        let mut parts: Vec<Vec<u8>> = by_file
            .iter()
            .map(|(file, _)| string_field(1, file))
            .collect();
        parts.push(uint_field(2, by_file.len() as u64));
        message(2, &[parts.concat()])
    } else if mode == "count" {
        let mut parts: Vec<Vec<u8>> = matched
            .iter()
            .map(|(file, matches)| {
                message(
                    1,
                    &[[string_field(1, file), uint_field(2, matches.len() as u64)].concat()],
                )
            })
            .collect();
        parts.push(uint_field(2, matched.len() as u64));
        parts.push(uint_field(3, total));
        message(1, &[parts.concat()])
    } else {
        let mut parts: Vec<Vec<u8>> = matched
            .iter()
            .map(|(file, matches)| {
                let mut entry = vec![string_field(1, file)];
                entry.extend(matches.iter().map(|(line, text)| {
                    message(2, &[[uint_field(1, *line), string_field(2, text)].concat()])
                }));
                message(1, &[entry.concat()])
            })
            .collect();
        parts.push(uint_field(3, total));
        message(3, &[parts.concat()])
    };
    let key = if !path.is_empty() {
        path.to_owned()
    } else {
        by_file
            .first()
            .map(|(file, _)| match file.rfind('/') {
                Some(index) => file[..index].to_owned(),
                // `slice(0, -1)`: the last character dropped.
                None => {
                    let mut chars = file.chars();
                    chars.next_back();
                    chars.as_str().to_owned()
                }
            })
            .unwrap_or_default()
    };
    let workspace = message(4, &[[string_field(1, &key), message(2, &[union])].concat()]);
    let success = message(
        1,
        &[[
            string_field(1, pattern),
            string_field(2, path),
            string_field(3, mode),
            workspace,
        ]
        .concat()],
    );
    exec_answer(id, exec_id, 5, success)
}

/// Legacy `encodeExecMcpResult`.
pub(crate) fn mcp_result(id: u64, exec_id: &str, content: &str, is_error: bool) -> Vec<u8> {
    let mut success = vec![message(1, &[message(1, &[string_field(1, content)])])];
    if is_error {
        success.push(bool_field(2, true));
    }
    exec_answer(id, exec_id, 11, message(1, &success))
}

/// Legacy `encodePiExecResult` (`kind` is one of the PI exec kinds).
pub(crate) fn pi_result(
    kind: &str,
    id: u64,
    exec_id: &str,
    output: &str,
    is_error: bool,
) -> Vec<u8> {
    let index = PI_KINDS.iter().position(|pi| *pi == kind).unwrap_or(0) as u64;
    let result = message(if is_error { 2 } else { 1 }, &[string_field(1, output)]);
    exec_answer(id, exec_id, 46 + index, result)
}

/// Legacy `encodeCursorExecThrow`.
pub(crate) fn exec_throw(id: u64, reason: &str) -> Vec<u8> {
    connect_frame(&message(
        5,
        &[message(2, &[uint_field(1, id), string_field(2, reason)])],
    ))
}

/// One file of a textual `git diff`.
struct FilePatch {
    from: String,
    to: String,
    added: u64,
    removed: u64,
    hunks: Vec<Hunk>,
}

struct Hunk {
    content: String,
    lines: Vec<String>,
    old_start: u64,
    old_lines: u64,
    new_start: u64,
    new_lines: u64,
}

/// One to nine ASCII digits and the rest (`\d{1,9}` followed by a non-digit).
fn hunk_number(text: &str) -> Option<(u64, &str)> {
    let digits = text.bytes().take_while(u8::is_ascii_digit).count();
    if !(1..=9).contains(&digits) {
        return None;
    }
    Some((text[..digits].parse().ok()?, &text[digits..]))
}

/// A hunk count: `,N`, or 1 when absent.
fn hunk_count(text: &str) -> Option<(u64, &str)> {
    match text.strip_prefix(',') {
        Some(rest) => hunk_number(rest),
        None => Some((1, text)),
    }
}

/// `^@@ -(\d{1,9})(?:,(\d{1,9}))? \+(\d{1,9})(?:,(\d{1,9}))? @@`.
fn hunk_header(line: &str) -> Option<(u64, u64, u64, u64)> {
    let (old_start, rest) = hunk_number(line.strip_prefix("@@ -")?)?;
    let (old_lines, rest) = hunk_count(rest)?;
    let (new_start, rest) = hunk_number(rest.strip_prefix(" +")?)?;
    let (new_lines, rest) = hunk_count(rest)?;
    rest.starts_with(" @@")
        .then_some((old_start, old_lines, new_start, new_lines))
}

/// Legacy `parseGitDiff`: plain textual patches only.
fn parse_git_diff(output: &str) -> Result<Vec<FilePatch>, ()> {
    const UNSUPPORTED: [&str; 8] = [
        "old mode ",
        "new mode ",
        "new file mode ",
        "deleted file mode ",
        "rename from ",
        "rename to ",
        "copy from ",
        "copy to ",
    ];
    let trimmed = js_trim(output);
    if trimmed.is_empty() || trimmed == "(no output)" {
        return Ok(Vec::new());
    }
    let mut files: Vec<FilePatch> = Vec::new();
    let mut in_hunk = false;
    for line in output.split('\n') {
        if let Some(rest) = line.strip_prefix("diff --git a/") {
            let boundary = rest.find(" b/").ok_or(())?;
            files.push(FilePatch {
                from: rest[..boundary].to_owned(),
                to: rest[boundary + 3..].to_owned(),
                added: 0,
                removed: 0,
                hunks: Vec::new(),
            });
            in_hunk = false;
            continue;
        }
        let Some(file) = files.last_mut() else {
            if !line.is_empty() {
                return Err(());
            }
            continue;
        };
        if line.starts_with("Binary files ")
            || line == "GIT binary patch"
            || UNSUPPORTED.iter().any(|prefix| line.starts_with(prefix))
        {
            return Err(());
        }
        if let Some(from) = line.strip_prefix("--- ") {
            file.from = if from == "/dev/null" {
                String::new()
            } else {
                from.strip_prefix("a/").unwrap_or(from).to_owned()
            };
        } else if let Some(to) = line.strip_prefix("+++ ") {
            file.to = if to == "/dev/null" {
                String::new()
            } else {
                to.strip_prefix("b/").unwrap_or(to).to_owned()
            };
        } else if line.starts_with("@@ ") {
            let (old_start, old_lines, new_start, new_lines) = hunk_header(line).ok_or(())?;
            file.hunks.push(Hunk {
                content: line.to_owned(),
                lines: Vec::new(),
                old_start,
                old_lines,
                new_start,
                new_lines,
            });
            in_hunk = true;
        } else if in_hunk
            && (line.starts_with('+') || line.starts_with('-') || line.starts_with(' '))
        {
            if line.starts_with('+') {
                file.added += 1;
            }
            if line.starts_with('-') {
                file.removed += 1;
            }
            if let Some(hunk) = file.hunks.last_mut() {
                hunk.lines.push(line.to_owned());
                hunk.content.push('\n');
                hunk.content.push_str(line);
            }
        }
    }
    if files.is_empty() || files.iter().any(|file| file.hunks.is_empty()) {
        return Err(());
    }
    Ok(files)
}

/// Legacy `encodeGitDiffResult`: the client's `git diff` output as Cursor's
/// GetDiffResponse, or an exec throw when it is not a plain textual patch.
pub(crate) fn git_diff_result(id: u64, exec_id: &str, output: &str) -> Vec<u8> {
    let Ok(files) = parse_git_diff(output) else {
        return exec_throw(id, "Git diff output could not be decoded safely");
    };
    let mut diff: Vec<Vec<u8>> = files
        .iter()
        .map(|file| {
            let mut parts = vec![string_field(1, &file.from), string_field(2, &file.to)];
            for hunk in &file.hunks {
                let mut fields = vec![string_field(1, &hunk.content)];
                fields.extend(hunk.lines.iter().map(|line| string_field(2, line)));
                fields.extend([
                    uint_field(3, hunk.old_start),
                    uint_field(4, hunk.old_lines),
                    uint_field(5, hunk.new_start),
                    uint_field(6, hunk.new_lines),
                ]);
                parts.push(message(3, &fields));
            }
            parts.push(uint_field(4, file.added));
            parts.push(uint_field(5, file.removed));
            message(1, &parts)
        })
        .collect();
    // GitDiff.DIFF_TO_HEAD
    diff.push(uint_field(2, 1));
    exec_answer(
        id,
        exec_id,
        44,
        [message(1, &diff), bool_field(5, !files.is_empty())].concat(),
    )
}

/// Legacy `looksLikeFileNotFound`.
pub(crate) fn looks_like_file_not_found(content: &str) -> bool {
    let mut units = 0;
    let head: String = content
        .chars()
        .take_while(|ch| {
            units += ch.len_utf16();
            units <= 200
        })
        .collect();
    let head = head.to_lowercase();
    head.starts_with("file not found")
        || head.contains("enoent")
        || head.contains("no such file or directory")
}

/// `String.prototype.trim`.
pub(crate) fn js_trim(value: &str) -> &str {
    value.trim_matches(js_space)
}

/// `String.prototype.trimStart`.
pub(crate) fn js_trim_start(value: &str) -> &str {
    value.trim_start_matches(js_space)
}

fn js_space(ch: char) -> bool {
    (ch.is_whitespace() && ch != '\u{85}') || ch == '\u{feff}'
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
    Tokens(u64),
    TurnEnded(Option<TurnUsage>),
    Heartbeat,
    ToolCallStarted,
    ToolCallCompleted,
    /// Cursor's native TodoWrite completed (it precedes its
    /// `ToolCallCompleted`).
    TodoWrite(TodoWrite),
    KvServerMessage,
    Unknown(u64),
}

/// A native TodoWrite completion (legacy `NativeTodoWriteCompletion`).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct TodoWrite {
    pub(crate) id: String,
    pub(crate) merge: bool,
    /// Each item's content and status.
    pub(crate) todos: Vec<(String, &'static str)>,
}

/// The single member `number`, when it is length-delimited.
fn unique_len<'a>(fields: &[Field<'a>], number: u64) -> Option<&'a [u8]> {
    let mut matches = fields.iter().filter(|field| field.number() == number);
    match (matches.next(), matches.next()) {
        (Some(Field::Len(_, bytes)), None) => Some(bytes),
        _ => None,
    }
}

/// The single member `number`, when it is a varint.
fn unique_varint(fields: &[Field<'_>], number: u64) -> Option<u64> {
    let mut matches = fields.iter().filter(|field| field.number() == number);
    match (matches.next(), matches.next()) {
        (Some(Field::Varint(_, value)), None) => Some(*value),
        _ => None,
    }
}

fn non_empty_utf8(bytes: &[u8]) -> Option<String> {
    std::str::from_utf8(bytes)
        .ok()
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

/// Legacy `decodeNativeTodoWriteCompletion`: a ToolCallCompletedUpdate whose
/// tool call is a TodoWrite with well-formed items, else none (a malformed
/// message fails the frame, as the legacy decoder throws).
fn native_todo_write(payload: &[u8]) -> Result<Option<TodoWrite>, ()> {
    let completed = fields(payload)?;
    let (Some(id), Some(call)) = (unique_len(&completed, 1), unique_len(&completed, 2)) else {
        return Ok(None);
    };
    let Some(id) = non_empty_utf8(id) else {
        return Ok(None);
    };
    let Some(todo) = unique_len(&fields(call)?, 9) else {
        return Ok(None);
    };
    let Some(args) = unique_len(&fields(todo)?, 1) else {
        return Ok(None);
    };
    let args = fields(args)?;
    let merge = match args.iter().filter(|field| field.number() == 2).count() {
        0 => false,
        1 => match unique_varint(&args, 2) {
            Some(value) => value != 0,
            None => return Ok(None),
        },
        _ => return Ok(None),
    };
    let mut todos = Vec::new();
    for field in &args {
        if field.number() != 1 {
            continue;
        }
        let Field::Len(_, item) = field else {
            return Ok(None);
        };
        let item = fields(item)?;
        let (Some(content), Some(status)) = (unique_len(&item, 2), unique_varint(&item, 3)) else {
            return Ok(None);
        };
        let status = match status {
            1 => "pending",
            2 => "in_progress",
            3 => "completed",
            4 => "cancelled",
            _ => return Ok(None),
        };
        let Some(content) = non_empty_utf8(content) else {
            return Ok(None);
        };
        todos.push((content, status));
    }
    Ok(Some(TodoWrite { id, merge, todos }))
}

/// Legacy `decodeAgentServerMessage`.
pub(crate) fn decode_updates(payload: &[u8]) -> Result<Vec<Delta>, ()> {
    let mut out = Vec::new();
    for top in fields(payload)? {
        match top {
            Field::Len(4, _) => out.push(Delta::KvServerMessage),
            Field::Len(1, updates) => {
                for update in fields(updates)? {
                    if let Field::Len(3, bytes) = &update {
                        if let Some(todo) = native_todo_write(bytes)? {
                            out.push(Delta::TodoWrite(todo));
                        }
                    }
                    out.push(match update {
                        Field::Len(1, bytes) => Delta::Text(string_of(bytes, 1)?),
                        Field::Len(4, bytes) => Delta::Thinking(string_of(bytes, 1)?),
                        Field::Len(8, bytes) => Delta::Tokens(varint_of(bytes, 1)?),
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

    /// Legacy `decodeStringField` of the arguments.
    pub(crate) fn string(&self, number: u64) -> String {
        string_of(&self.variant_bytes, number).unwrap_or_default()
    }

    /// Legacy `decodeVarintField` of the arguments.
    pub(crate) fn varint(&self, number: u64) -> u64 {
        varint_of(&self.variant_bytes, number).unwrap_or(0)
    }

    /// The number of length-delimited members `number` (a repeated string).
    pub(crate) fn len_count(&self, number: u64) -> usize {
        fields(&self.variant_bytes)
            .unwrap_or_default()
            .into_iter()
            .filter(|field| matches!(field, Field::Len(n, _) if *n == number))
            .count()
    }

    /// Whether any member is numbered in `numbers`.
    pub(crate) fn has_any(&self, numbers: &[u64]) -> bool {
        fields(&self.variant_bytes)
            .unwrap_or_default()
            .iter()
            .any(|field| numbers.contains(&field.number()))
    }

    /// The last varint member `number` (the legacy decoders overwrite).
    fn last_varint(&self, number: u64) -> Option<u64> {
        fields(&self.variant_bytes)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|field| match field {
                Field::Varint(n, value) if n == number => Some(value),
                _ => None,
            })
            .next_back()
    }

    /// `ReadArgs` line range: `offset` (int32) and `limit` (uint32).
    pub(crate) fn read_range(&self) -> (Option<i64>, Option<u64>) {
        (
            self.last_varint(4)
                .map(|value| i64::from(value as u32 as i32)),
            self.last_varint(5).map(|value| u64::from(value as u32)),
        )
    }

    /// `ShellArgs` timeout and background flag.
    pub(crate) fn shell_flags(&self) -> (u64, bool) {
        (
            self.last_varint(3).unwrap_or(0),
            self.last_varint(11).is_some_and(|value| value != 0),
        )
    }

    /// `WriteArgs`: raw file bytes present, and the content asked back.
    pub(crate) fn write_flags(&self) -> (bool, bool) {
        let bytes = fields(&self.variant_bytes)
            .unwrap_or_default()
            .into_iter()
            .any(|field| matches!(field, Field::Len(5, bytes) if !bytes.is_empty()));
        (bytes, self.varint(4) != 0)
    }

    /// The PI edit list (`old_text`, `new_text`).
    pub(crate) fn pi_edits(&self) -> Vec<(String, String)> {
        fields(&self.variant_bytes)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|field| match field {
                Field::Len(2, bytes) => Some((
                    string_of(bytes, 1).unwrap_or_default(),
                    string_of(bytes, 2).unwrap_or_default(),
                )),
                _ => None,
            })
            .collect()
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

    /// Legacy `encodeRequestContextResponse`: the tools in
    /// `RequestContext.tools` and the MCP descriptor that makes them
    /// discoverable through Cursor's dynamic tool meta tools.
    pub(crate) fn request_context_answer(&self, tools: &[McpTool]) -> Vec<u8> {
        let mut parts: Vec<Vec<u8>> = Vec::new();
        if !tools.is_empty() {
            parts.extend(tools.iter().map(|tool| message(7, &[tool.body()])));
            let mut descriptor = vec![
                string_field(1, MCP_SERVER_IDENTIFIER),
                string_field(2, MCP_SERVER_IDENTIFIER),
            ];
            descriptor.extend(tools.iter().map(|tool| {
                message(
                    5,
                    &[
                        string_field(1, &tool.name),
                        string_field(3, &tool.description),
                        bytes_field(4, &tool.schema),
                    ],
                )
            }));
            parts.push(message(
                34,
                &[bool_field(1, true), message(2, &[descriptor.concat()])],
            ));
        }
        self.envelope(10, message(1, &[message(1, &parts)]))
    }

    /// Legacy `encodeMcpStateResponse`: one ready server exposing the tools.
    pub(crate) fn mcp_state_answer(&self, server: &str, tools: &[McpTool]) -> Vec<u8> {
        let mut parts = vec![string_field(1, server), string_field(2, server)];
        parts.extend(tools.iter().map(|tool| message(5, &[tool.body()])));
        parts.push(string_field(7, "ready"));
        self.envelope(36, message(1, &[message(1, &parts)]))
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
            return Some(exec_throw(
                self.id,
                "This Cursor operation is unavailable in this client",
            ));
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
                &[],
                &[],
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
                "exec_request_context" => Some(event.request_context_answer(&[])),
                "exec_list_mcp_resources" => Some(event.list_mcp_resources_answer()),
                "exec_mcp_state" => {
                    let identifiers = event.server_identifiers().unwrap();
                    let server = identifiers
                        .iter()
                        .find(|id| !id.trim().is_empty())
                        .map_or("omniroute", String::as_str);
                    Some(event.mcp_state_answer(server, &[]))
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
                    Delta::Tokens(tokens) => {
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
                    Delta::TodoWrite(todo) => serde_json::json!({"kind":"native_todo_write","toolCallId":todo.id,"merge":todo.merge,"todos":todo.todos.iter().map(|(content, status)| serde_json::json!({"content":content,"status":status})).collect::<Vec<_>>()}),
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
