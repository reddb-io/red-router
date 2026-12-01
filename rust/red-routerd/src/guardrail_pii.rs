//! The PII masker guardrail, ported from the legacy
//! `src/lib/guardrails/piiMasker.ts` with its pattern modules
//! `src/shared/utils/inputSanitizer.ts` (`processPII`, the request patterns)
//! and `src/lib/piiSanitizer.ts` (`sanitizePII`, `sanitizePIIResponse`, the
//! answer patterns with their checksums).
//!
//! Requests: every text a person wrote (`system`, `messages`, `input`,
//! `prompt`, nested tool results) is scanned; with `PII_REDACTION_ENABLED`
//! the matches are replaced. Answers: with `PII_RESPONSE_SANITIZATION`, every
//! string of a complete JSON answer outside the metadata keys is scanned and,
//! in `redact` mode, masked; `warn` changes nothing, and `block` throws inside
//! the legacy guardrail, which the registry fails open, so a non-streaming
//! answer passes unchanged.
//!
//! Offsets are UTF-16 code units, as the legacy computes them; the zero-width
//! and bidirectional formatting characters are ignored while matching so they
//! cannot split a value. Pinned to `guardrail_pii_oracle.json`.

use serde_json::Value;
use std::sync::OnceLock;

/// Legacy `piiSanitizer.ts` `PII_PATTERNS`: name, source, flags,
/// replacement, severity.
const RESPONSE_PATTERNS: &[(&str, &str, &str, &str, &str)] = &[
    (
        "email",
        r"(?<=^|[^A-Za-z0-9])[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}(?=$|[^A-Za-z0-9])",
        "",
        "[EMAIL_REDACTED]",
        "medium",
    ),
    (
        "ssn",
        r"(?<=^|[^A-Za-z0-9])\d{3}-\d{2}-\d{4}(?=$|[^A-Za-z0-9])",
        "",
        "[SSN_REDACTED]",
        "high",
    ),
    (
        "credit_card",
        r"(?<=^|[^A-Za-z0-9])(?:\d{4}[-\s]?\d{4}[-\s]?\d{4}[-\s]?\d{4}|\d{4}[-\s]?\d{6}[-\s]?\d{4,5})(?=$|[^A-Za-z0-9])",
        "",
        "[CC_REDACTED]",
        "high",
    ),
    (
        "phone_us",
        r"(?<=^|[^A-Za-z0-9])(?:\+?1[-.\s]?)?\(?\d{3}\)?[-.\s]?\d{3}[-.\s]?\d{4}(?=$|[^A-Za-z0-9])",
        "",
        "[PHONE_REDACTED]",
        "medium",
    ),
    (
        "phone_br",
        r"(?<=^|[^A-Za-z0-9])(?:\+?55[-.\s]?)?\(?\d{2}\)?[-.\s]?(?:9\d{4}|[2-5]\d{3})[-.\s]?\d{4}(?=$|[^A-Za-z0-9])",
        "",
        "[PHONE_REDACTED]",
        "medium",
    ),
    (
        "cpf",
        r"(?<=^|[^A-Za-z0-9])\d{3}\.?\d{3}\.?\d{3}-?\d{2}(?=$|[^A-Za-z0-9])",
        "",
        "[CPF_REDACTED]",
        "high",
    ),
    (
        "cnpj",
        r"(?<=^|[^A-Za-z0-9])\d{2}\.?\d{3}\.?\d{3}\/?\d{4}-?\d{2}(?=$|[^A-Za-z0-9])",
        "",
        "[CNPJ_REDACTED]",
        "high",
    ),
    (
        "ip_address",
        r"(?<=^|[^A-Za-z0-9])(?:\d{1,3}\.){3}\d{1,3}(?=$|[^A-Za-z0-9])",
        "",
        "[IP_REDACTED]",
        "low",
    ),
    (
        "ipv6_address",
        r"(?<=^|[^A-Za-z0-9:])(?:[0-9a-fA-F]{1,4}(?::[0-9a-fA-F]{1,4}){7}|(?:[0-9a-fA-F]{1,4}:){1,7}:|::(?:[0-9a-fA-F]{1,4}:){0,6}[0-9a-fA-F]{1,4}|::|[0-9a-fA-F]{1,4}::(?:[0-9a-fA-F]{1,4}:){0,5}[0-9a-fA-F]{1,4}|(?:[0-9a-fA-F]{1,4}:){2}:(?:[0-9a-fA-F]{1,4}:){0,4}[0-9a-fA-F]{1,4}|(?:[0-9a-fA-F]{1,4}:){3}:(?:[0-9a-fA-F]{1,4}:){0,3}[0-9a-fA-F]{1,4}|(?:[0-9a-fA-F]{1,4}:){4}:(?:[0-9a-fA-F]{1,4}:){0,2}[0-9a-fA-F]{1,4}|(?:[0-9a-fA-F]{1,4}:){5}:(?:[0-9a-fA-F]{1,4}:){0,1}[0-9a-fA-F]{1,4}|(?:[0-9a-fA-F]{1,4}:){6}:[0-9a-fA-F]{1,4})(?=$|[^A-Za-z0-9])(?!:[0-9a-fA-F:])",
        "",
        "[IP_REDACTED]",
        "low",
    ),
    (
        "aws_key",
        r"(?<=^|[^A-Za-z0-9])AKIA[0-9A-Z]{16}(?=$|[^A-Za-z0-9])",
        "",
        "[AWS_KEY_REDACTED]",
        "high",
    ),
    (
        "api_key_generic",
        r"(?<=^|[^A-Za-z0-9])(?:sk|pk|api|key|token)[_-][a-zA-Z0-9]{20,}(?=$|[^A-Za-z0-9])",
        "i",
        "[API_KEY_REDACTED]",
        "high",
    ),
];

/// Legacy `inputSanitizer.ts` `PII_PATTERNS`: name, source, replacement.
const REQUEST_PATTERNS: &[(&str, &str, &str)] = &[
    (
        "email",
        r"\b[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Z|a-z]{2,}\b",
        "[EMAIL_REDACTED]",
    ),
    ("cpf", r"\b\d{3}\.\d{3}\.\d{3}-\d{2}\b", "[CPF_REDACTED]"),
    (
        "cnpj",
        r"\b\d{2}\.\d{3}\.\d{3}\/\d{4}-\d{2}\b",
        "[CNPJ_REDACTED]",
    ),
    (
        "credit_card",
        r"\b(?:\d{4}[-\s]?){3}\d{4}\b",
        "[CARD_REDACTED]",
    ),
    (
        "phone_br",
        r"\b\(?\d{2}\)?\s?\d{4,5}-?\d{4}\b",
        "[PHONE_REDACTED]",
    ),
    ("ssn_us", r"\b\d{3}-\d{2}-\d{4}\b", "[SSN_REDACTED]"),
];

fn compile(source: &str, flags: &str) -> regress::Regex {
    regress::Regex::with_flags(source, flags).expect("legacy PII pattern")
}

fn response_patterns() -> &'static [regress::Regex] {
    static COMPILED: OnceLock<Vec<regress::Regex>> = OnceLock::new();
    COMPILED.get_or_init(|| {
        RESPONSE_PATTERNS
            .iter()
            .map(|(_, source, flags, _, _)| compile(source, flags))
            .collect()
    })
}

fn request_patterns() -> &'static [regress::Regex] {
    static COMPILED: OnceLock<Vec<regress::Regex>> = OnceLock::new();
    COMPILED.get_or_init(|| {
        REQUEST_PATTERNS
            .iter()
            .map(|(_, source, _)| compile(source, ""))
            .collect()
    })
}

/// `String.prototype.replace` of a global pattern with a literal replacement.
fn replace_all(regex: &regress::Regex, text: &str, replacement: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    for found in regex.find_iter(text) {
        out.push_str(&text[last..found.start()]);
        out.push_str(replacement);
        last = found.end();
    }
    out.push_str(&text[last..]);
    out
}

/// Legacy `processPII`: per pattern, the matches in the original text are
/// counted and, when redacting, replaced in the text so far.
pub(crate) fn process_pii(text: &str, redact: bool) -> (String, Vec<(&'static str, usize)>) {
    let mut detections = Vec::new();
    let mut processed = text.to_owned();
    for ((name, _, replacement), regex) in REQUEST_PATTERNS.iter().zip(request_patterns()) {
        let count = regex.find_iter(text).count();
        if count > 0 {
            detections.push((*name, count));
            if redact {
                processed = replace_all(regex, &processed, replacement);
            }
        }
    }
    (processed, detections)
}

/// Legacy `PiiDetection` count for the guardrail meta and the text.
struct RequestMask {
    redact: bool,
    detections: usize,
    modified: bool,
}

impl RequestMask {
    fn string(&mut self, text: &mut String) {
        let (processed, detections) = process_pii(text, self.redact);
        self.detections += detections.len();
        if processed != *text {
            self.modified = true;
            *text = processed;
        }
    }

    /// Legacy `applyToContentValue`.
    fn content(&mut self, value: &mut Value) {
        match value {
            Value::String(text) => self.string(text),
            Value::Array(entries) => {
                for entry in entries {
                    match entry {
                        Value::String(text) => self.string(text),
                        Value::Object(record) => {
                            if let Some(Value::String(text)) = record.get_mut("text") {
                                self.string(text);
                            }
                            if let Some(content) = record.get_mut("content") {
                                self.content(content);
                            }
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }

    /// Legacy `sanitizeMessageLikeList`.
    fn list(&mut self, value: &mut Value) {
        let Value::Array(entries) = value else { return };
        for entry in entries {
            match entry {
                Value::String(text) => self.string(text),
                Value::Object(record) => {
                    if let Some(content) = record.get_mut("content") {
                        self.content(content);
                    }
                    if let Some(Value::String(text)) = record.get_mut("text") {
                        self.string(text);
                    }
                }
                _ => {}
            }
        }
    }
}

/// The request meta and whether the request changed.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct RequestOutcome {
    pub(crate) detections: usize,
    pub(crate) modified: bool,
}

/// Legacy `cloneAndMaskRequestPayload` over the request in place (the
/// legacy builds a copy; the result is the same body).
pub(crate) fn mask_request(payload: &mut Value, redact: bool) -> RequestOutcome {
    let mut mask = RequestMask {
        redact,
        detections: 0,
        modified: false,
    };
    if let Value::Object(record) = payload {
        match record.get_mut("system") {
            Some(Value::String(text)) => mask.string(text),
            Some(system @ Value::Array(_)) => mask.list(system),
            _ => {}
        }
        if let Some(messages @ Value::Array(_)) = record.get_mut("messages") {
            mask.list(messages);
        }
        match record.get_mut("input") {
            Some(input @ Value::Array(_)) => mask.list(input),
            Some(Value::String(text)) => mask.string(text),
            _ => {}
        }
        match record.get_mut("prompt") {
            Some(Value::String(text)) => mask.string(text),
            Some(prompt @ Value::Array(_)) => mask.list(prompt),
            _ => {}
        }
    }
    RequestOutcome {
        detections: mask.detections,
        modified: mask.modified,
    }
}

/// Legacy `IGNORED_CHARS`: zero-width and invisible formatting characters.
fn ignored(ch: char) -> bool {
    matches!(
        ch,
        '\u{200B}'
            | '\u{200C}'
            | '\u{200D}'
            | '\u{200E}'
            | '\u{200F}'
            | '\u{FEFF}'
            | '\u{2060}'
            | '\u{00AD}'
            | '\u{202A}'
            | '\u{202B}'
            | '\u{202C}'
            | '\u{202D}'
            | '\u{202E}'
            | '\u{2066}'
            | '\u{2067}'
            | '\u{2068}'
            | '\u{2069}'
    )
}

/// One `[pattern, count, severity]` answer detection.
pub(crate) type Detection = (&'static str, usize, &'static str);

/// Legacy `SanitizeResult`.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Sanitized {
    pub(crate) text: String,
    pub(crate) detections: Vec<Detection>,
    pub(crate) redacted: bool,
    /// UTF-16 offset of the first match touching the end of a streaming buffer.
    pub(crate) end_match_index: Option<usize>,
}

/// The legacy `[PII] Blocked response due to PII detection` throw.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct PiiBlocked;

/// Legacy `sanitizePII` with the response switch on and `mode`.
pub(crate) fn sanitize(
    text: &str,
    streaming: bool,
    mode: crate::guardrails::PiiResponseMode,
) -> Result<Sanitized, PiiBlocked> {
    use crate::guardrails::PiiResponseMode;
    if text.is_empty() {
        return Ok(Sanitized {
            text: String::new(),
            detections: Vec::new(),
            redacted: false,
            end_match_index: None,
        });
    }
    // Clean text, the UTF-16 offset of each clean code unit in the original,
    // and the UTF-16 offset of each clean byte boundary.
    let mut clean = String::with_capacity(text.len());
    let mut clean_to_orig: Vec<usize> = Vec::with_capacity(text.len() + 1);
    let mut orig = 0usize;
    for ch in text.chars() {
        if !ignored(ch) {
            for unit in 0..ch.len_utf16() {
                clean_to_orig.push(orig + unit);
            }
            clean.push(ch);
        }
        orig += ch.len_utf16();
    }
    clean_to_orig.push(orig);
    let mut unit_at_byte = vec![0usize; clean.len() + 1];
    let mut units = 0;
    for (byte, ch) in clean.char_indices() {
        unit_at_byte[byte] = units;
        units += ch.len_utf16();
    }
    unit_at_byte[clean.len()] = units;
    let clean_units = units;

    // (start, end, replacement, pattern) in original UTF-16 offsets.
    let mut ranges: Vec<(usize, usize, &'static str, &'static str)> = Vec::new();
    let mut end_match_index: Option<usize> = None;
    for ((name, _, _, replacement, _), regex) in RESPONSE_PATTERNS.iter().zip(response_patterns()) {
        for found in regex.find_iter(&clean) {
            let matched = &clean[found.start()..found.end()];
            let clean_start = unit_at_byte[found.start()];
            let clean_end = unit_at_byte[found.end()];
            let start = clean_to_orig[clean_start];
            let end = clean_to_orig[clean_end];
            let valid = match *name {
                "credit_card" => valid_luhn(
                    &matched
                        .chars()
                        .filter(|ch| *ch != '-' && !js_whitespace(*ch))
                        .collect::<String>(),
                ),
                "cpf" => valid_cpf(matched),
                "cnpj" => valid_cnpj(matched),
                _ => true,
            };
            if !valid {
                continue;
            }
            if streaming && clean_end == clean_units {
                // A variable-length value touching the end of a streaming
                // buffer waits for more text (at most 100 units).
                if clean_end - clean_start < 100
                    && end_match_index.is_none_or(|index| start < index)
                {
                    end_match_index = Some(start);
                }
            } else {
                ranges.push((start, end, *replacement, *name));
            }
        }
    }

    let mut detections: Vec<Detection> = Vec::new();
    for (_, _, _, name) in &ranges {
        match detections
            .iter_mut()
            .find(|(pattern, _, _)| pattern == name)
        {
            Some(entry) => entry.1 += 1,
            None => {
                let severity = RESPONSE_PATTERNS
                    .iter()
                    .find(|(pattern, ..)| pattern == name)
                    .map_or("medium", |(.., severity)| *severity);
                detections.push((*name, 1, severity));
            }
        }
    }
    if !detections.is_empty() && mode == PiiResponseMode::Block {
        return Err(PiiBlocked);
    }
    let redacting = mode == PiiResponseMode::Redact;
    let mut sanitized = text.to_owned();
    if redacting && !ranges.is_empty() {
        // Right to left (a stable sort, as the legacy), merging overlaps.
        ranges.sort_by_key(|range| std::cmp::Reverse(range.0));
        let mut merged: Vec<(usize, usize, &'static str)> = Vec::new();
        for (start, end, replacement, _) in ranges {
            match merged.last_mut() {
                Some(last) if end >= last.0 => {
                    last.0 = last.0.min(start);
                    last.1 = last.1.max(end);
                }
                _ => merged.push((start, end, replacement)),
            }
        }
        let mut units: Vec<u16> = text.encode_utf16().collect();
        for (start, end, replacement) in merged {
            units.splice(start..end, replacement.encode_utf16());
        }
        sanitized = String::from_utf16_lossy(&units);
    }
    Ok(Sanitized {
        text: sanitized,
        redacted: redacting && !detections.is_empty(),
        detections,
        end_match_index,
    })
}

/// JavaScript `\s`.
fn js_whitespace(ch: char) -> bool {
    ch.is_whitespace() || ch == '\u{feff}'
}

fn digits(text: &str) -> Vec<u32> {
    text.chars().filter_map(|ch| ch.to_digit(10)).collect()
}

/// Legacy `isValidLuhn` over the digits (a non-digit reads as `NaN`, which
/// fails the check).
fn valid_luhn(value: &str) -> bool {
    let mut sum = 0u32;
    let mut double = false;
    for ch in value.chars().rev() {
        let Some(mut digit) = ch.to_digit(10) else {
            return false;
        };
        if double {
            digit *= 2;
            if digit > 9 {
                digit -= 9;
            }
        }
        sum += digit;
        double = !double;
    }
    sum.is_multiple_of(10)
}

/// Legacy `isValidCPF`.
fn valid_cpf(value: &str) -> bool {
    let digits = digits(value);
    if digits.len() != 11 || digits.iter().all(|digit| *digit == digits[0]) {
        return false;
    }
    let check = |count: usize| {
        let sum: u32 = (0..count)
            .map(|index| digits[index] * (count as u32 + 1 - index as u32))
            .sum();
        let rev = 11 - (sum % 11);
        if rev >= 10 {
            0
        } else {
            rev
        }
    };
    check(9) == digits[9] && check(10) == digits[10]
}

/// Legacy `isValidCNPJ`.
fn valid_cnpj(value: &str) -> bool {
    let digits = digits(value);
    if digits.len() != 14 || digits.iter().all(|digit| *digit == digits[0]) {
        return false;
    }
    let check = |size: usize| {
        let mut sum = 0u32;
        let mut pos = size as u32 - 7;
        for digit in digits.iter().take(size) {
            sum += digit * pos;
            pos -= 1;
            if pos < 2 {
                pos = 9;
            }
        }
        if sum % 11 < 2 {
            0
        } else {
            11 - (sum % 11)
        }
    };
    check(12) == digits[12] && check(13) == digits[13]
}

/// Legacy `sanitizePIIResponse` skips these metadata keys.
const METADATA_KEYS: &[&str] = &[
    "id",
    "model",
    "object",
    "created",
    "finish_reason",
    "finishReason",
    "role",
    "type",
    "index",
    "stop_reason",
];

/// Why the deep walk stopped.
enum WalkError {
    Blocked,
    TooDeep,
}

/// Legacy `deepSanitize` (in place, as the legacy mutates its clone).
fn deep_sanitize(
    value: &mut Value,
    depth: usize,
    mode: crate::guardrails::PiiResponseMode,
) -> Result<(), WalkError> {
    if depth > 100 {
        return Err(WalkError::TooDeep);
    }
    match value {
        Value::String(text) if !text.is_empty() => {
            let result = sanitize(text, false, mode).map_err(|_| WalkError::Blocked)?;
            if mode == crate::guardrails::PiiResponseMode::Warn && !result.detections.is_empty() {
                let found: Vec<String> = result
                    .detections
                    .iter()
                    .map(|(pattern, count, _)| format!("{pattern}({count})"))
                    .collect();
                eprintln!("[PII] Detected PII in response: {}", found.join(", "));
            }
            *text = result.text;
        }
        Value::Array(items) => {
            for item in items {
                deep_sanitize(item, depth + 1, mode)?;
            }
        }
        Value::Object(record) => {
            for (key, entry) in record.iter_mut() {
                if !METADATA_KEYS.contains(&key.as_str()) {
                    deep_sanitize(entry, depth + 1, mode)?;
                }
            }
        }
        _ => {}
    }
    Ok(())
}

/// Legacy `maskResponsesOutput`.
fn mask_responses_output(
    response: &mut serde_json::Map<String, Value>,
    mode: crate::guardrails::PiiResponseMode,
) -> Result<(), PiiBlocked> {
    let mask = |value: &mut Value| -> Result<(), PiiBlocked> {
        if let Value::String(text) = value {
            let result = sanitize(text, false, mode)?;
            if result.redacted {
                *text = result.text;
            }
        }
        Ok(())
    };
    if let Some(text) = response.get_mut("output_text") {
        mask(text)?;
    }
    if let Some(Value::Array(items)) = response.get_mut("output") {
        for item in items {
            if let Some(Value::Array(parts)) = item.get_mut("content") {
                for part in parts {
                    if let Some(text) = part.get_mut("text") {
                        mask(text)?;
                    }
                }
            }
        }
    }
    Ok(())
}

/// Legacy `PIIMaskerGuardrail.postCall` with the response switch on:
/// `Ok(true)` when the answer changed; `Err` when the legacy guardrail
/// threw (block mode, or a failed fallback), which the registry fails open.
pub(crate) fn mask_response(
    response: &mut Value,
    mode: crate::guardrails::PiiResponseMode,
) -> Result<bool, PiiBlocked> {
    if !response.is_object() {
        return Ok(false);
    }
    let mut cloned = response.clone();
    match deep_sanitize(&mut cloned, 0, mode) {
        Ok(()) => {}
        Err(WalkError::Blocked) => return Err(PiiBlocked),
        Err(WalkError::TooDeep) => {
            // Fail secure: sanitize the serialized answer instead.
            let serialized = serde_json::to_string(&cloned).map_err(|_| PiiBlocked)?;
            let text = sanitize(&serialized, false, mode)?.text;
            cloned = serde_json::from_str(&text).map_err(|_| PiiBlocked)?;
        }
    }
    if let Value::Object(record) = &mut cloned {
        mask_responses_output(record, mode)?;
    }
    if cloned == *response {
        return Ok(false);
    }
    *response = cloned;
    Ok(true)
}

/// Legacy `FieldCategory` (`sseTextTransform.ts`).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Field {
    Content = 0,
    Reasoning = 1,
    ToolArgs = 2,
    PartialJson = 3,
}

/// Legacy `METADATA_KEYS` of `sseTextTransform.ts`.
const STREAM_METADATA_KEYS: &[&str] = &[
    "id",
    "model",
    "object",
    "created",
    "finish_reason",
    "finishReason",
    "native_finish_reason",
    "role",
    "type",
    "index",
    "stop_reason",
    "stop_sequence",
    "system_fingerprint",
    "service_tier",
    "usage",
    "prompt_tokens",
    "completion_tokens",
    "total_tokens",
    "input_tokens",
    "output_tokens",
    "logprobs",
    "refusal",
    "name",
    "event",
    "provider",
    "format",
];

/// Legacy `classifyField`.
fn classify_field(key: &str, parent: &str) -> Option<Field> {
    match key {
        "reasoning" | "thinking" | "reasoning_content" => Some(Field::Reasoning),
        "arguments" => Some(Field::ToolArgs),
        "partial_json" => Some(Field::PartialJson),
        "text" if parent == "reasoning_details" => Some(Field::Reasoning),
        _ if STREAM_METADATA_KEYS.contains(&key) => None,
        _ => Some(Field::Content),
    }
}

/// JavaScript truthiness of a JSON value.
fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(number)) => number.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
        Some(Value::String(text)) => !text.is_empty(),
        Some(_) => true,
    }
}

const STOP_EVENT_TYPES: &[&str] = &[
    "response.done",
    "response.completed",
    "response.cancelled",
    "response.failed",
];

/// Legacy `checkIfStopSignal`.
fn stop_signal(json: &Value) -> bool {
    let any = |key: &str, flag: &str| {
        json.get(key)
            .and_then(Value::as_array)
            .is_some_and(|items| items.iter().any(|item| truthy(item.get(flag))))
    };
    let kind = json.get("type").and_then(Value::as_str);
    any("choices", "finish_reason")
        || any("candidates", "finishReason")
        || matches!(kind, Some("content_block_stop" | "message_stop"))
        || (kind == Some("message_delta")
            && truthy(json.get("delta").and_then(|delta| delta.get("stop_reason"))))
        || kind.is_some_and(|kind| STOP_EVENT_TYPES.contains(&kind))
}

/// Legacy `checkIfSnapshot`.
fn snapshot_event(json: &Value) -> bool {
    json.get("type")
        .and_then(Value::as_str)
        .is_some_and(|kind| {
            kind.ends_with(".done")
                || kind.ends_with(".completed")
                || STOP_EVENT_TYPES.contains(&kind)
        })
}

/// JavaScript `String(number)` for a choice or tool index.
fn js_number(value: f64) -> String {
    if value.is_finite() && value.fract() == 0.0 && value.abs() < 1e15 {
        format!("{}", value as i64)
    } else {
        format!("{value}")
    }
}

/// JavaScript `parseInt(text, 10) || 0` over the composite key prefix.
fn js_parse_int(text: &str) -> i64 {
    let digits: String = text
        .chars()
        .enumerate()
        .take_while(|(at, ch)| ch.is_ascii_digit() || (*at == 0 && *ch == '-'))
        .map(|(_, ch)| ch)
        .collect();
    digits.parse().unwrap_or(0)
}

/// Legacy `createPiiSseTransform` over `createSseTextTransform`: answer
/// text is held back by a window (`PII_WINDOW_SIZE`, at least 200 UTF-16
/// units) and while a value touches the end of the buffer, so a value split
/// across events is still masked; a stop signal, `[DONE]` or the end of the
/// stream flushes what is left into one more event. Tool arguments pass
/// through. Re-encoded events carry the same fields; JSON keys come out in
/// sorted order.
pub(crate) struct PiiStream {
    mode: crate::guardrails::PiiResponseMode,
    window: usize,
    buffers: Vec<(String, [String; 4])>,
    pending_bytes: Vec<u8>,
    line_buffer: String,
    last_prefix: &'static str,
    last_json: Option<Value>,
    last_content_json: Option<Value>,
    is_json_stream: bool,
    flushed: bool,
    failed: bool,
    current_event_line: String,
    last_event_line: String,
    pending_event_line: String,
}

impl PiiStream {
    pub(crate) fn new(mode: crate::guardrails::PiiResponseMode) -> Self {
        let window = std::env::var("PII_WINDOW_SIZE")
            .ok()
            .and_then(|value| value.trim().parse::<usize>().ok())
            .filter(|value| *value > 0)
            .unwrap_or(200)
            .max(200);
        Self {
            mode,
            window,
            buffers: Vec::new(),
            pending_bytes: Vec::new(),
            line_buffer: String::new(),
            last_prefix: "data: ",
            last_json: None,
            last_content_json: None,
            is_json_stream: false,
            flushed: false,
            failed: false,
            current_event_line: String::new(),
            last_event_line: String::new(),
            pending_event_line: String::new(),
        }
    }

    fn buffer(&mut self, key: &str) -> usize {
        match self.buffers.iter().position(|(name, _)| name == key) {
            Some(index) => index,
            None => {
                self.buffers.push((key.to_owned(), Default::default()));
                self.buffers.len() - 1
            }
        }
    }

    /// Legacy `processor` of `createPiiSseTransform`.
    fn process(
        &mut self,
        text: &str,
        field: Field,
        stop: bool,
        key: &str,
        snapshot: bool,
    ) -> Result<String, PiiBlocked> {
        if matches!(field, Field::ToolArgs | Field::PartialJson) {
            return Ok(text.to_owned());
        }
        if snapshot {
            return Ok(sanitize(text, false, self.mode)?.text);
        }
        let index = self.buffer(key);
        let slot = &mut self.buffers[index].1[field as usize];
        slot.push_str(text);
        let result = sanitize(slot, !stop, self.mode)?;
        let units: Vec<u16> = result.text.encode_utf16().collect();
        let mut emit = if stop {
            units.len()
        } else {
            units.len().saturating_sub(self.window)
        };
        if let Some(end) = result.end_match_index.filter(|end| !stop && emit > *end) {
            emit = end;
        }
        if emit > 0 && emit < units.len() && (0xd800..=0xdbff).contains(&units[emit - 1]) {
            emit -= 1;
        }
        *slot = String::from_utf16_lossy(&units[emit..]);
        Ok(String::from_utf16_lossy(&units[..emit]))
    }

    /// Legacy `sanitizeObject`; returns whether any text field was seen.
    fn sanitize_object(
        &mut self,
        value: &mut Value,
        choice: f64,
        tool: f64,
        parent: &str,
        stop: bool,
        snapshot: bool,
    ) -> Result<bool, PiiBlocked> {
        let (mut choice, mut tool) = (choice, tool);
        if let Value::Object(record) = &*value {
            if let Some(index) = record.get("index").and_then(Value::as_f64) {
                if truthy(record.get("delta"))
                    || truthy(record.get("message"))
                    || truthy(record.get("finish_reason"))
                {
                    choice = index;
                } else if truthy(record.get("function"))
                    || truthy(record.get("id"))
                    || record.get("type").and_then(Value::as_str) == Some("function")
                {
                    tool = index;
                } else {
                    choice = index;
                }
            }
        }
        let key = format!("{}_{}", js_number(choice), js_number(tool));
        let mut matched = false;
        let is_array = value.is_array();
        let entries: Vec<(String, &mut Value)> = match value {
            Value::Object(record) => record.iter_mut().map(|(k, v)| (k.clone(), v)).collect(),
            Value::Array(items) => items
                .iter_mut()
                .enumerate()
                .map(|(at, v)| (at.to_string(), v))
                .collect(),
            _ => return Ok(false),
        };
        for (name, entry) in entries {
            match entry {
                Value::String(text) => {
                    let Some(field) = classify_field(&name, parent) else {
                        continue;
                    };
                    matched = true;
                    if matches!(field, Field::ToolArgs | Field::PartialJson) {
                        continue;
                    }
                    *text = self.process(text, field, stop, &key, snapshot)?;
                }
                Value::Object(_) | Value::Array(_) => {
                    let next_parent = if is_array { parent } else { name.as_str() };
                    matched |=
                        self.sanitize_object(entry, choice, tool, next_parent, stop, snapshot)?;
                }
                _ => {}
            }
        }
        Ok(matched)
    }

    fn emit_flush(&mut self, value: Option<Value>, text: Option<String>, out: &mut String) {
        let payload = match (value, text) {
            (Some(value), _) => value.to_string(),
            (None, Some(text)) => text,
            (None, None) => return,
        };
        if !self.last_event_line.is_empty() {
            out.push_str(&self.last_event_line);
            out.push('\n');
        }
        out.push_str(self.last_prefix);
        out.push_str(&payload);
        out.push_str("\n\n");
    }

    fn take_pending_event(&mut self, out: &mut String) {
        if !self.pending_event_line.is_empty() {
            out.push_str(&self.pending_event_line);
            out.push('\n');
            self.pending_event_line.clear();
        }
    }

    /// Legacy `handleLine`.
    fn handle_line(&mut self, line: &str, out: &mut String) -> Result<(), PiiBlocked> {
        let trimmed = line.trim_matches(js_whitespace);
        if trimmed.is_empty() || line.starts_with(':') {
            if trimmed.is_empty() {
                self.current_event_line.clear();
            }
            self.take_pending_event(out);
            out.push_str(line);
            out.push('\n');
            return Ok(());
        }
        let Some(rest) = line.strip_prefix("data:") else {
            if line.starts_with("event:") {
                if !self.pending_event_line.is_empty() {
                    out.push_str(&self.pending_event_line);
                    out.push('\n');
                }
                self.current_event_line = line.to_owned();
                self.pending_event_line = line.to_owned();
            } else {
                self.take_pending_event(out);
                out.push_str(line);
                out.push('\n');
            }
            return Ok(());
        };
        let (prefix, segment) = match rest.strip_prefix(' ') {
            Some(segment) => ("data: ", segment),
            None => ("data:", rest),
        };
        self.last_prefix = prefix;
        if segment == "[DONE]" {
            if !self.flushed {
                let (value, text) = self.on_flush(None, None)?;
                self.emit_flush(value, text, out);
                self.flushed = true;
            }
            self.take_pending_event(out);
            out.push_str(line);
            out.push('\n');
            return Ok(());
        }
        let trimmed_segment = segment.trim_matches(js_whitespace);
        if trimmed_segment.starts_with('{') || trimmed_segment.starts_with('[') {
            let Ok(mut json) = serde_json::from_str::<Value>(trimmed_segment) else {
                // A malformed JSON event is dropped, never passed through.
                self.pending_event_line.clear();
                return Ok(());
            };
            self.is_json_stream = true;
            let stop = stop_signal(&json);
            let snapshot = snapshot_event(&json);
            if self.sanitize_object(&mut json, 0.0, 0.0, "", stop, snapshot)? {
                self.last_content_json = Some(json.clone());
            }
            if stop && !self.flushed {
                let last = self.last_json.clone().unwrap_or_else(|| json.clone());
                let content = self
                    .last_content_json
                    .clone()
                    .or_else(|| self.last_json.clone())
                    .unwrap_or_else(|| json.clone());
                let (value, text) = self.on_flush(Some(last), Some(content))?;
                self.emit_flush(value, text, out);
                self.flushed = true;
            }
            if !stop && !snapshot {
                self.last_event_line = self.current_event_line.clone();
            }
            let encoded = json.to_string();
            self.last_json = Some(json);
            self.take_pending_event(out);
            out.push_str(prefix);
            out.push_str(&encoded);
            out.push('\n');
        } else {
            self.last_event_line = self.current_event_line.clone();
            let processed = self.process(segment, Field::Content, false, "0_0", false)?;
            self.take_pending_event(out);
            out.push_str(prefix);
            out.push_str(&processed);
            out.push('\n');
        }
        Ok(())
    }

    /// Legacy `onFlush`: the held-back text as one more event (a JSON value
    /// or, for a text stream, the raw text). `last`/`content` default to the
    /// stream's last JSON events.
    fn on_flush(
        &mut self,
        last: Option<Value>,
        content: Option<Value>,
    ) -> Result<(Option<Value>, Option<String>), PiiBlocked> {
        let last = last.or_else(|| self.last_json.clone());
        let content = content.or_else(|| self.last_content_json.clone());
        for (_, buffers) in &mut self.buffers {
            for slot in buffers.iter_mut().filter(|slot| !slot.is_empty()) {
                *slot = sanitize(slot, false, self.mode)?.text;
            }
        }
        if self
            .buffers
            .iter()
            .all(|(_, buffers)| buffers.iter().all(String::is_empty))
        {
            return Ok((None, None));
        }
        let take = |stream: &mut Self, key: &str, field: Field| {
            let index = stream.buffer(key);
            std::mem::take(&mut stream.buffers[index].1[field as usize])
        };
        let Some(mut last) = last else {
            let remaining = take(self, "0_0", Field::Content);
            if remaining.is_empty() {
                return Ok((None, None));
            }
            return Ok(if self.is_json_stream {
                (
                    Some(serde_json::json!({"choices": [{"delta": {"content": remaining}}]})),
                    None,
                )
            } else {
                (None, Some(remaining))
            });
        };
        let kind = last.get("type").and_then(Value::as_str).map(str::to_owned);
        // 1. Claude.
        if kind
            .as_deref()
            .is_some_and(|kind| kind.starts_with("message") || kind.starts_with("content_block"))
        {
            let mut delta = serde_json::Map::new();
            delta.insert("type".into(), Value::from("text_delta"));
            for (field, name) in [
                (Field::Content, "text"),
                (Field::Reasoning, "thinking"),
                (Field::PartialJson, "partial_json"),
            ] {
                let text = take(self, "0_0", field);
                if !text.is_empty() {
                    delta.insert(name.into(), Value::from(text));
                }
            }
            if delta.len() == 1 {
                return Ok((None, None));
            }
            let index = last
                .get("index")
                .filter(|index| index.is_number())
                .cloned()
                .unwrap_or(Value::from(0));
            return Ok((
                Some(
                    serde_json::json!({"type": "content_block_delta", "index": index, "delta": delta}),
                ),
                None,
            ));
        }
        // 2. OpenAI chat completions.
        if let Some(Value::Array(_)) = last.get("choices") {
            let mut present: Vec<f64> = last["choices"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|choice| choice.get("index").and_then(Value::as_f64))
                .collect();
            let mut extra = Vec::new();
            for (key, buffers) in &self.buffers {
                let index = js_parse_int(key.split('_').next().unwrap_or("0")) as f64;
                if !present.contains(&index)
                    && (!buffers[0].is_empty() || !buffers[1].is_empty() || !buffers[2].is_empty())
                {
                    extra.push(serde_json::json!({"index": index as i64, "delta": {}}));
                    present.push(index);
                }
            }
            let mut choices = last
                .get_mut("choices")
                .and_then(Value::as_array_mut)
                .map(std::mem::take)
                .unwrap_or_default();
            choices.extend(extra);
            for choice in choices.iter_mut().filter(|choice| choice.is_object()) {
                let index = choice.get("index").and_then(Value::as_f64).unwrap_or(0.0);
                let prefix = format!("{}_", js_number(index));
                let own = format!("{prefix}0");
                let tool_entries: Vec<String> = self
                    .buffers
                    .iter()
                    .map(|(key, _)| key.clone())
                    .filter(|key| key.starts_with(&prefix) && *key != own)
                    .collect();
                let content = take(self, &own, Field::Content);
                let reasoning = take(self, &own, Field::Reasoning);
                let tool_args = take(self, &own, Field::ToolArgs);
                if !truthy(choice.get("delta")) {
                    choice["delta"] = serde_json::json!({});
                }
                let delta = &mut choice["delta"];
                for (name, text) in [("content", content), ("reasoning_content", reasoning)] {
                    match delta.as_object_mut() {
                        Some(record) if !text.is_empty() => {
                            record.insert(name.into(), Value::from(text));
                        }
                        Some(record) => {
                            record.remove(name);
                        }
                        None => {}
                    }
                }
                if !tool_args.is_empty() || !tool_entries.is_empty() {
                    if !truthy(delta.get("tool_calls")) {
                        delta["tool_calls"] = serde_json::json!([]);
                    }
                    let mut calls = Vec::new();
                    if !tool_args.is_empty() {
                        calls.push(
                            serde_json::json!({"index": 0, "function": {"arguments": tool_args}}),
                        );
                    }
                    for key in tool_entries {
                        let args = take(self, &key, Field::ToolArgs);
                        if !args.is_empty() {
                            let tool = js_parse_int(key.split('_').nth(1).unwrap_or("0"));
                            calls.push(
                                serde_json::json!({"index": tool, "function": {"arguments": args}}),
                            );
                        }
                    }
                    if let Some(list) = delta.get_mut("tool_calls").and_then(Value::as_array_mut) {
                        list.extend(calls);
                    }
                } else if let Some(record) = delta.as_object_mut() {
                    record.remove("tool_calls");
                }
            }
            last["choices"] = Value::Array(choices);
            return Ok((Some(last), None));
        }
        // 3. Responses API.
        if kind
            .as_deref()
            .is_some_and(|kind| kind.starts_with("response."))
        {
            let index = last
                .get("output_index")
                .and_then(Value::as_f64)
                .unwrap_or(0.0);
            let key = format!("{}_0", js_number(index));
            let content = take(self, &key, Field::Content);
            let tool_args = take(self, &key, Field::ToolArgs);
            if !content.is_empty() {
                last["delta"] = Value::from(content);
            }
            if !tool_args.is_empty() {
                last["item"] = serde_json::json!({"arguments": tool_args});
            }
            return Ok((Some(last), None));
        }
        // 4. Gemini.
        if let Some(Value::Array(candidates)) = last.get_mut("candidates") {
            let mut candidates = std::mem::take(candidates);
            for candidate in candidates
                .iter_mut()
                .filter(|candidate| candidate.is_object())
            {
                let index = candidate
                    .get("index")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0);
                let text = take(self, &format!("{}_0", js_number(index)), Field::Content);
                if !truthy(candidate.get("content")) {
                    candidate["content"] = serde_json::json!({});
                }
                let mut parts = Vec::new();
                if !text.is_empty() {
                    parts.push(serde_json::json!({"text": text}));
                }
                candidate["content"]["parts"] = Value::Array(parts);
            }
            last["candidates"] = Value::Array(candidates);
            return Ok((Some(last), None));
        }
        // 5. Generic: the last content event with its text fields refilled.
        let mut template = content.unwrap_or(last);
        clear_deltas(&mut template, "");
        self.populate(&mut template, 0.0, 0.0, "");
        for (_, buffers) in &mut self.buffers {
            for slot in buffers.iter_mut() {
                slot.clear();
            }
        }
        Ok((Some(template), None))
    }

    /// Legacy `populateRemaining`.
    fn populate(&mut self, value: &mut Value, choice: f64, tool: f64, parent: &str) {
        let (mut choice, mut tool) = (choice, tool);
        if let Value::Object(record) = &*value {
            if let Some(index) = record.get("index").and_then(Value::as_f64) {
                if truthy(record.get("delta"))
                    || truthy(record.get("message"))
                    || truthy(record.get("finish_reason"))
                {
                    choice = index;
                } else if truthy(record.get("function"))
                    || truthy(record.get("id"))
                    || record.get("type").and_then(Value::as_str) == Some("function")
                {
                    tool = index;
                } else {
                    choice = index;
                }
            }
        }
        let key = format!("{}_{}", js_number(choice), js_number(tool));
        let is_array = value.is_array();
        let entries: Vec<(String, &mut Value)> = match value {
            Value::Object(record) => record.iter_mut().map(|(k, v)| (k.clone(), v)).collect(),
            Value::Array(items) => items
                .iter_mut()
                .enumerate()
                .map(|(at, v)| (at.to_string(), v))
                .collect(),
            _ => return,
        };
        for (name, entry) in entries {
            match entry {
                Value::String(text) => {
                    let Some(field) = classify_field(&name, parent) else {
                        continue;
                    };
                    let index = self.buffer(&key);
                    let slot = &mut self.buffers[index].1[field as usize];
                    if !slot.is_empty() {
                        text.push_str(slot);
                        slot.clear();
                    }
                }
                Value::Object(_) | Value::Array(_) => {
                    let next_parent = if is_array {
                        parent.to_owned()
                    } else {
                        name.clone()
                    };
                    self.populate(entry, choice, tool, &next_parent);
                }
                _ => {}
            }
        }
    }

    /// Decode the next bytes as `TextDecoder` with `stream: true` does.
    fn decode(&mut self, bytes: &[u8], last: bool) -> String {
        self.pending_bytes.extend_from_slice(bytes);
        let mut out = String::new();
        let mut rest: &[u8] = &self.pending_bytes;
        loop {
            match std::str::from_utf8(rest) {
                Ok(text) => {
                    out.push_str(text);
                    rest = &[];
                    break;
                }
                Err(error) => {
                    let valid = error.valid_up_to();
                    out.push_str(std::str::from_utf8(&rest[..valid]).unwrap_or_default());
                    match error.error_len() {
                        Some(len) => {
                            out.push('\u{FFFD}');
                            rest = &rest[valid + len..];
                        }
                        None if last => {
                            out.push('\u{FFFD}');
                            rest = &[];
                            break;
                        }
                        None => {
                            rest = &rest[valid..];
                            break;
                        }
                    }
                }
            }
        }
        self.pending_bytes = rest.to_vec();
        out
    }

    /// One upstream chunk in, the bytes for the client out.
    pub(crate) fn push(&mut self, bytes: &[u8]) -> Result<Vec<u8>, PiiBlocked> {
        if self.failed {
            return Err(PiiBlocked);
        }
        let text = self.decode(bytes, false);
        self.line_buffer.push_str(&text);
        let mut out = String::new();
        while let Some(end) = self.line_buffer.find('\n') {
            let mut line: String = self.line_buffer.drain(..=end).collect();
            line.pop();
            if line.ends_with('\r') {
                line.pop();
            }
            if let Err(blocked) = self.handle_line(&line, &mut out) {
                self.failed = true;
                self.line_buffer.clear();
                return Err(blocked);
            }
        }
        Ok(out.into_bytes())
    }

    /// The end of the upstream stream (legacy `flush`).
    pub(crate) fn finish(&mut self) -> Result<Vec<u8>, PiiBlocked> {
        if self.failed {
            return Err(PiiBlocked);
        }
        // Legacy `decoder.decode() + lineBuffer`.
        let mut remaining = self.decode(&[], true);
        remaining.push_str(&std::mem::take(&mut self.line_buffer));
        let mut out = String::new();
        if !remaining.is_empty() {
            self.handle_line(&remaining, &mut out)?;
        }
        self.take_pending_event(&mut out);
        if !self.flushed {
            let (value, text) = self.on_flush(None, None)?;
            self.emit_flush(value, text, &mut out);
        }
        Ok(out.into_bytes())
    }
}

/// Legacy `clearDeltas` of the generic flush.
fn clear_deltas(value: &mut Value, parent: &str) {
    match value {
        Value::Object(record) => {
            for (name, entry) in record.iter_mut() {
                match entry {
                    Value::String(text) => {
                        if classify_field(name, parent).is_some() {
                            text.clear();
                        }
                    }
                    Value::Object(_) | Value::Array(_) => clear_deltas(entry, name),
                    _ => {}
                }
            }
        }
        Value::Array(items) => {
            for (at, entry) in items.iter_mut().enumerate() {
                match entry {
                    Value::String(text) => {
                        if classify_field(&at.to_string(), parent).is_some() {
                            text.clear();
                        }
                    }
                    Value::Object(_) | Value::Array(_) => clear_deltas(entry, parent),
                    _ => {}
                }
            }
        }
        _ => {}
    }
}

/// Wrap a successful event-stream answer in the PII stream masker (legacy
/// `assembleStreamingPipeline` with `PII_RESPONSE_SANITIZATION`). A block
/// ends the stream with an error, as the legacy `controller.error`.
pub(crate) fn wrap_stream(
    response: axum::response::Response,
    mode: Option<crate::guardrails::PiiResponseMode>,
) -> axum::response::Response {
    use futures_util::StreamExt;
    let Some(mode) = mode else {
        return response;
    };
    let event_stream = response
        .headers()
        .get(axum::http::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .is_some_and(|media| media.trim().eq_ignore_ascii_case("text/event-stream"));
    if !response.status().is_success() || !event_stream {
        return response;
    }
    let (mut parts, body) = response.into_parts();
    parts.headers.remove(axum::http::header::CONTENT_LENGTH);
    let state = std::sync::Arc::new(std::sync::Mutex::new(PiiStream::new(mode)));
    let tail = state.clone();
    let blocked = || std::io::Error::other("[PII] Blocked response due to PII detection");
    let stream = body
        .into_data_stream()
        .map(move |chunk| {
            let chunk = chunk.map_err(std::io::Error::other)?;
            let mut stream = state.lock().map_err(|_| blocked())?;
            stream
                .push(&chunk)
                .map(axum::body::Bytes::from)
                .map_err(|_| blocked())
        })
        .chain(futures_util::stream::once(async move {
            let mut stream = tail.lock().map_err(|_| blocked())?;
            stream
                .finish()
                .map(axum::body::Bytes::from)
                .map_err(|_| blocked())
        }));
    axum::response::Response::from_parts(parts, axum::body::Body::from_stream(stream))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::guardrails::PiiResponseMode;
    use serde_json::json;

    fn oracle() -> Value {
        serde_json::from_str(include_str!("guardrail_pii_oracle.json")).unwrap()
    }

    fn sanitized_json(result: &Sanitized) -> Value {
        let mut value = json!({
            "text": result.text,
            "detections": result
                .detections
                .iter()
                .map(|(pattern, count, severity)| json!({"pattern": pattern, "count": count, "severity": severity}))
                .collect::<Vec<_>>(),
            "redacted": result.redacted,
        });
        if let Some(index) = result.end_match_index {
            value["endMatchIndex"] = json!(index);
        }
        value
    }

    #[test]
    fn request_pii_matches_the_legacy_process_pii() {
        let oracle = oracle();
        for (key, redact) in [("process_pii", true), ("detect_only", false)] {
            for case in oracle[key].as_array().unwrap() {
                let text = case[0].as_str().unwrap();
                let (processed, detections) = process_pii(text, redact);
                let detections: Vec<Value> = detections
                    .iter()
                    .map(|(kind, count)| json!({"type": kind, "count": count}))
                    .collect();
                assert_eq!(
                    json!({"text": processed, "detections": detections}),
                    case[1],
                    "{text}"
                );
            }
        }
    }

    #[test]
    fn answer_pii_matches_the_legacy_sanitizer() {
        let oracle = oracle();
        for case in oracle["sanitize"].as_array().unwrap() {
            let text = case[0].as_str().unwrap();
            let streaming = case[1].as_bool().unwrap();
            let result = sanitize(text, streaming, PiiResponseMode::Redact).unwrap();
            assert_eq!(
                sanitized_json(&result),
                case[2],
                "{text} streaming={streaming}"
            );
        }
        for case in oracle["modes"].as_array().unwrap() {
            let mode = PiiResponseMode::legacy(case[0].as_str().unwrap());
            let text = case[1].as_str().unwrap();
            match sanitize(text, false, mode) {
                Ok(result) => assert_eq!(sanitized_json(&result), case[2], "{mode:?} {text}"),
                Err(PiiBlocked) => assert!(case[2]["thrown"].is_string(), "{mode:?} {text}"),
            }
        }
    }

    #[test]
    fn the_guardrail_masks_requests_and_answers_like_the_legacy() {
        let oracle = oracle();
        for case in oracle["pre"].as_array().unwrap() {
            let redact = case[0] == "true";
            let mut payload = case[1].clone();
            let outcome = mask_request(&mut payload, redact);
            let expected = &case[2];
            if outcome.modified {
                assert_eq!(
                    json!({"block": false, "meta": {"detections": outcome.detections, "redacted": true}, "modifiedPayload": payload}),
                    *expected
                );
            } else {
                assert_eq!(payload, case[1]);
                let meta = if outcome.detections > 0 {
                    json!({"detections": outcome.detections})
                } else {
                    Value::Null
                };
                assert_eq!(
                    json!({"block": false, "meta": meta}),
                    *expected,
                    "{}",
                    case[1]
                );
            }
        }
        for case in oracle["post"].as_array().unwrap() {
            let mode = PiiResponseMode::legacy(case[0].as_str().unwrap());
            let mut response = case[1].clone();
            match mask_response(&mut response, mode) {
                Ok(true) => assert_eq!(
                    json!({"block": false, "meta": {"redacted": true}, "modifiedResponse": response}),
                    case[2]
                ),
                Ok(false) => {
                    assert_eq!(response, case[1]);
                    assert_eq!(case[2], json!({"block": false}), "{}", case[1]);
                }
                Err(PiiBlocked) => assert!(case[2]["thrown"].is_string()),
            }
        }
    }

    /// Compare SSE outputs line by line, JSON events by value (the daemon
    /// writes object keys sorted).
    fn same_events(actual: &str, expected: &str) -> bool {
        let lines = |text: &str| text.split('\n').map(str::to_owned).collect::<Vec<_>>();
        let (actual, expected) = (lines(actual), lines(expected));
        actual.len() == expected.len()
            && actual.iter().zip(&expected).all(|(left, right)| {
                let json = |line: &str| {
                    line.strip_prefix("data: ")
                        .filter(|data| data.starts_with('{') || data.starts_with('['))
                        .and_then(|data| serde_json::from_str::<Value>(data).ok())
                };
                match (json(left), json(right)) {
                    (Some(left), Some(right)) => left == right,
                    _ => left == right,
                }
            })
    }

    #[test]
    fn streamed_answers_are_masked_like_the_legacy_transform() {
        let oracle: Value =
            serde_json::from_str(include_str!("guardrail_pii_oracle_stream.json")).unwrap();
        for case in oracle["stream"].as_array().unwrap() {
            let mode = PiiResponseMode::legacy(case[0].as_str().unwrap());
            let size = case[2].as_u64().unwrap() as usize;
            let input = case[3].as_str().unwrap().as_bytes();
            let mut stream = PiiStream::new(mode);
            let mut output = Vec::new();
            let mut failed = false;
            for chunk in input.chunks(size) {
                match stream.push(chunk) {
                    Ok(bytes) => output.extend(bytes),
                    Err(PiiBlocked) => {
                        failed = true;
                        break;
                    }
                }
            }
            if !failed {
                match stream.finish() {
                    Ok(bytes) => output.extend(bytes),
                    Err(PiiBlocked) => failed = true,
                }
            }
            let expected = &case[4];
            assert_eq!(
                failed,
                expected["error"].is_string(),
                "{} {} {size}",
                case[0],
                case[1]
            );
            if !failed {
                let output = String::from_utf8(output).unwrap();
                assert!(
                    same_events(&output, expected["output"].as_str().unwrap()),
                    "{} {} {size}:\n{output}\n---\n{}",
                    case[0],
                    case[1],
                    expected["output"].as_str().unwrap()
                );
            }
        }
    }
}
