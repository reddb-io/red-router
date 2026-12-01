//! The token accounting of prompt compression, ported from the legacy
//! `estimateCompressionTokens` and `createCompressionStats`
//! (`open-sse/services/compression/stats.ts`, with `jsonSize.ts` and the
//! omniglyph vision formulas it calls) and `formatCompressionAnnotation`
//! (`planResolution.ts`), which appends `tokens=…; rules: …` to the
//! `X-OmniRoute-Compression` response header.
//!
//! The estimate is the legacy heuristic: the length of `JSON.stringify(body)`
//! in UTF-16 code units, with `data:image/…;base64,…` URIs removed from
//! strings, divided by four and rounded up; a base64 PNG image block counts
//! its vision tokens from the dimensions in its header instead of its text.
//! Divergence: for a Codex model the legacy counts the text with the exact
//! o200k tokenizer (`js-tiktoken`) when the body is at most 50,000
//! characters; the daemon has no tokenizer and keeps the heuristic there too.
//! Pinned to `compression_stats_oracle.json`, generated from the legacy
//! modules.

use regex::Regex;
use serde_json::Value;
use std::sync::OnceLock;

const CHARS_PER_TOKEN: usize = 4;
/// Legacy `DEFAULT_IMAGE_TOKEN_ESTIMATE`: an image block that cannot be
/// decoded, or that is not a PNG.
const DEFAULT_IMAGE_TOKEN_ESTIMATE: i64 = 1200;
/// omniglyph `ANTHROPIC_IMAGE_BLOCK_OVERHEAD_TOKENS`.
const ANTHROPIC_IMAGE_BLOCK_OVERHEAD_TOKENS: i64 = 4;
/// Legacy `MAX_COMPRESSION_ANNOTATION_BYTES`.
const MAX_ANNOTATION_BYTES: usize = 768;

/// Legacy `BASE64_DATA_URI_RE` (`/data:image\/[a-z0-9.+-]+;base64,[A-Za-z0-9+/=]+/gi`),
/// with the ASCII-only case folding of a JavaScript regex without `u`.
fn data_uri() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| {
        Regex::new(
            "[dD][aA][tT][aA]:[iI][mM][aA][gG][eE]/[a-zA-Z0-9.+-]+;[bB][aA][sS][eE]64,[A-Za-z0-9+/=]+",
        )
        .expect("data URI pattern")
    })
}

/// The JSON-encoded length of a string in UTF-16 code units, quotes included
/// (legacy `encodedStringLength`).
fn string_length(text: &str, strip: bool) -> usize {
    let text: std::borrow::Cow<str> = if strip {
        data_uri().replace_all(text, "")
    } else {
        std::borrow::Cow::Borrowed(text)
    };
    2 + text
        .encode_utf16()
        .map(|unit| match unit {
            0x22 | 0x5c | 0x08 | 0x09 | 0x0a | 0x0c | 0x0d => 2,
            unit if unit < 0x20 => 6,
            _ => 1,
        })
        .sum::<usize>()
}

fn number_length(number: &serde_json::Number) -> usize {
    match (number.as_i64(), number.as_u64()) {
        (Some(value), _) => value.to_string().len(),
        (_, Some(value)) => value.to_string().len(),
        _ => crate::response_cache::js_number(number.as_f64().unwrap_or_default()).len(),
    }
}

/// Legacy `jsonLength` / `jsonLengthStrippingBase64DataUris`: exactly
/// `JSON.stringify(value).length`, data URIs removed from string values when
/// `strip` is set (keys are never stripped).
pub(crate) fn json_length(value: &Value, strip: bool) -> usize {
    match value {
        Value::Null => 4,
        Value::Bool(true) => 4,
        Value::Bool(false) => 5,
        Value::Number(number) => number_length(number),
        Value::String(text) => string_length(text, strip),
        Value::Array(items) => {
            2 + items.len().saturating_sub(1)
                + items
                    .iter()
                    .map(|item| json_length(item, strip))
                    .sum::<usize>()
        }
        Value::Object(object) => {
            // A key starting with NUL is internal bookkeeping (the legacy
            // kept it under a symbol, which JSON.stringify skips).
            let entries: Vec<(&String, &Value)> = object
                .iter()
                .filter(|(key, _)| !key.starts_with('\u{0}'))
                .collect();
            2 + entries.len().saturating_sub(1)
                + entries
                    .iter()
                    .map(|(key, item)| string_length(key, false) + 1 + json_length(item, strip))
                    .sum::<usize>()
        }
    }
}

fn ceil_tokens(length: usize) -> i64 {
    i64::try_from(length.div_ceil(CHARS_PER_TOKEN)).unwrap_or(i64::MAX)
}

/// Legacy `charTokensOf`: a string counts its raw length without data URIs,
/// anything else its stripped JSON length.
fn char_tokens(value: &Value) -> i64 {
    match value {
        Value::Null => 0,
        Value::String(text) => ceil_tokens(data_uri().replace_all(text, "").encode_utf16().count()),
        value => ceil_tokens(json_length(value, true)),
    }
}

/// Node `Buffer.from(text, "base64")` for a short prefix: the standard and
/// URL-safe alphabets, stopping at padding and skipping anything else.
fn decode_base64(text: &str) -> Vec<u8> {
    let mut bytes = Vec::new();
    let (mut buffer, mut bits) = (0_u32, 0_u32);
    for c in text.chars() {
        let value = match c {
            'A'..='Z' => c as u32 - 'A' as u32,
            'a'..='z' => c as u32 - 'a' as u32 + 26,
            '0'..='9' => c as u32 - '0' as u32 + 52,
            '+' | '-' => 62,
            '/' | '_' => 63,
            '=' => break,
            _ => continue,
        };
        buffer = (buffer << 6) | value;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            bytes.push((buffer >> bits) as u8);
            buffer &= (1 << bits) - 1;
        }
    }
    bytes
}

/// Legacy `decodePngDimensions`: the IHDR width and height of the first 64
/// base64 characters, `None` for anything that is not a PNG header.
fn png_dimensions(base64: &str) -> Option<(f64, f64)> {
    let units: Vec<u16> = base64.encode_utf16().take(64).collect();
    let bytes = decode_base64(&String::from_utf16_lossy(&units));
    if bytes.len() < 24 || bytes[..8] != [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a] {
        return None;
    }
    let read =
        |at: usize| u32::from_be_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]);
    let (width, height) = (read(16), read(20));
    (width > 0 && height > 0).then_some((f64::from(width), f64::from(height)))
}

/// Legacy `pngDimensionsFromDataUrl`.
fn png_dimensions_of_url(url: &str) -> Option<(f64, f64)> {
    let marker = ";base64,";
    url.find(marker)
        .and_then(|at| png_dimensions(&url[at + marker.len()..]))
}

/// JavaScript `Math.round`.
fn js_round(value: f64) -> f64 {
    (value + 0.5).floor()
}

/// omniglyph `anthropicImageTokens` on the standard tier (the legacy
/// estimator always uses it): 28 px patches after the largest
/// aspect-preserving resize within 1568 px and 1568 patches.
fn anthropic_image_tokens(width: f64, height: f64) -> i64 {
    const PATCH: f64 = 28.0;
    const LONG_EDGE_MAX: f64 = 1568.0;
    const TOKEN_CAP: f64 = 1568.0;
    let patches = |w: f64, h: f64| (w / PATCH).ceil() * (h / PATCH).ceil();
    if width.max(height) <= LONG_EDGE_MAX && patches(width, height) <= TOKEN_CAP {
        return patches(width, height) as i64;
    }
    let long = width.max(height);
    let short = width.min(height);
    let tokens_at = |edge: f64| patches(edge, js_round(short * edge / long));
    let (mut low, mut high) = (PATCH, LONG_EDGE_MAX.min(long));
    while low < high {
        let middle = ((low + high + 1.0) / 2.0).ceil();
        if tokens_at(middle) <= TOKEN_CAP {
            low = middle;
        } else {
            high = middle - 1.0;
        }
    }
    tokens_at(low) as i64
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum VisionCost {
    Patch { multiplier: f64, cap: f64 },
    Tile { base: f64, per_tile: f64 },
}

/// omniglyph `resolveModelProfile(model).vision` over its built-in table
/// (the `OMNIGLYPH_MODEL_PROFILES` environment override is not read).
fn vision_cost(model: &str) -> VisionCost {
    let model = model.to_lowercase();
    let after = |prefix: &str| model.strip_prefix(prefix);
    // `gpt-5`, `gpt-5.<digits>` or `gpt-4.1`, then `-mini` or `-nano`.
    let mini_nano = |model: &str| {
        let rest = model
            .strip_prefix("gpt-5")
            .map(|rest| match rest.strip_prefix('.') {
                Some(digits) if digits.starts_with(|c: char| c.is_ascii_digit()) => {
                    digits.trim_start_matches(|c: char| c.is_ascii_digit())
                }
                _ => rest,
            })
            .or_else(|| model.strip_prefix("gpt-4.1"));
        rest.is_some_and(|rest| rest.starts_with("-mini") || rest.starts_with("-nano"))
    };
    let point_release = |rest: Option<&str>, digits: &[char]| {
        rest.and_then(|rest| rest.strip_prefix('.'))
            .and_then(|rest| rest.chars().next())
            .is_some_and(|c| digits.contains(&c))
    };
    const ALL_DIGITS: [char; 10] = ['0', '1', '2', '3', '4', '5', '6', '7', '8', '9'];
    let codex_mini = after("gpt-5").is_some_and(|rest| {
        let rest = match rest.strip_prefix('.') {
            Some(digits) if digits.starts_with(|c: char| c.is_ascii_digit()) => {
                digits.trim_start_matches(|c: char| c.is_ascii_digit())
            }
            _ => rest,
        };
        rest.starts_with("-codex-mini")
    });
    if mini_nano(&model) && model.contains("nano") {
        VisionCost::Patch {
            multiplier: 2.46,
            cap: 1536.0,
        }
    } else if mini_nano(&model) {
        VisionCost::Patch {
            multiplier: 1.62,
            cap: 1536.0,
        }
    } else if model.starts_with("o4-mini") {
        VisionCost::Patch {
            multiplier: 1.72,
            cap: 1536.0,
        }
    } else if codex_mini {
        VisionCost::Patch {
            multiplier: 1.62,
            cap: 1536.0,
        }
    } else if model.starts_with("gpt-4o-mini") {
        VisionCost::Tile {
            base: 2833.0,
            per_tile: 5667.0,
        }
    } else if model.starts_with("gpt-5.6") || point_release(after("gpt-5"), &['4', '5']) {
        VisionCost::Patch {
            multiplier: 1.0,
            cap: 10000.0,
        }
    } else if point_release(after("gpt-5"), &ALL_DIGITS) {
        VisionCost::Patch {
            multiplier: 1.0,
            cap: 1536.0,
        }
    } else if model.starts_with("gpt-5") {
        VisionCost::Tile {
            base: 70.0,
            per_tile: 140.0,
        }
    } else if model.starts_with("o1") || model.starts_with("o3") {
        VisionCost::Tile {
            base: 75.0,
            per_tile: 150.0,
        }
    } else {
        VisionCost::Tile {
            base: 85.0,
            per_tile: 170.0,
        }
    }
}

/// omniglyph `openAIVisionTokens`.
fn openai_vision_tokens(model: &str, width: f64, height: f64) -> i64 {
    match vision_cost(model) {
        VisionCost::Patch { multiplier, cap } => {
            let patches = cap.min((width / 32.0).ceil() * (height / 32.0).ceil());
            (patches * multiplier).ceil() as i64
        }
        VisionCost::Tile { base, per_tile } => {
            let (mut w, mut h) = (width, height);
            if w.max(h) > 2048.0 {
                let ratio = 2048.0 / w.max(h);
                w = (w * ratio).floor();
                h = (h * ratio).floor();
            }
            if w.min(h) > 768.0 {
                let ratio = 768.0 / w.min(h);
                w = (w * ratio).floor();
                h = (h * ratio).floor();
            }
            (base + per_tile * ((w / 512.0).ceil() * (h / 512.0).ceil())) as i64
        }
    }
}

fn is_inline_image_url(value: Option<&Value>) -> bool {
    // Legacy `INLINE_BASE64_IMAGE_RE`: `^data:image\/[a-zA-Z0-9.+-]+;base64,`.
    value.and_then(Value::as_str).is_some_and(|url| {
        url.strip_prefix("data:image/").is_some_and(|rest| {
            let end = rest
                .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '.' | '+' | '-')))
                .unwrap_or(rest.len());
            end > 0 && rest[end..].starts_with(";base64,")
        })
    })
}

/// Legacy `isInlineBase64ImageBlock` (the OpenAI, AI SDK, Claude and Gemini
/// shapes).
fn is_inline_image_block(block: &Value) -> bool {
    let image_url = block.get("image_url");
    let openai = is_inline_image_url(image_url)
        || image_url.is_some_and(|url| url.is_object() && is_inline_image_url(url.get("url")));
    let image = block.get("type").and_then(Value::as_str) == Some("image");
    let ai_sdk = image && is_inline_image_url(block.get("image"));
    let claude = image
        && block.get("source").is_some_and(|source| {
            source.get("type").and_then(Value::as_str) == Some("base64")
                && source.get("data").is_some_and(Value::is_string)
        });
    let gemini = block
        .get("inlineData")
        .filter(|data| !data.is_null())
        .or_else(|| block.get("inline_data"))
        .is_some_and(|data| data.get("data").is_some_and(Value::is_string));
    openai || ai_sdk || claude || gemini
}

/// One content array of legacy `blankImageBlocksAndSumImageTokens`; `None`
/// when a `null` block makes the legacy walk throw.
fn blank_content(content: &mut [Value], model: &str, tokens: &mut i64) -> Option<()> {
    for block in content.iter_mut() {
        if block.is_null() {
            return None;
        }
        let kind = block.get("type").and_then(Value::as_str);
        let source = block.get("source").filter(|source| source.is_object());
        let anthropic_png = kind == Some("image")
            && source.is_some_and(|source| {
                source.get("type").and_then(Value::as_str) == Some("base64")
                    && source.get("media_type").and_then(Value::as_str) == Some("image/png")
                    && source.get("data").is_some_and(Value::is_string)
            });
        if anthropic_png {
            let data = block["source"]["data"].as_str().unwrap_or_default();
            *tokens += match png_dimensions(data) {
                Some((width, height)) => {
                    anthropic_image_tokens(width, height) + ANTHROPIC_IMAGE_BLOCK_OVERHEAD_TOKENS
                }
                None => DEFAULT_IMAGE_TOKEN_ESTIMATE,
            };
            block["source"]["data"] = Value::from("");
            continue;
        }
        let chat_png = kind == Some("image_url")
            && block
                .get("image_url")
                .filter(|image| image.is_object())
                .and_then(|image| image.get("url"))
                .and_then(Value::as_str)
                .is_some_and(|url| url.starts_with("data:image/png;base64,"));
        if chat_png {
            let url = block["image_url"]["url"].as_str().unwrap_or_default();
            *tokens += match png_dimensions_of_url(url) {
                Some((width, height)) => openai_vision_tokens(model, width, height),
                None => DEFAULT_IMAGE_TOKEN_ESTIMATE,
            };
            block["image_url"]["url"] = Value::from("");
            continue;
        }
        let responses_png = kind == Some("input_image")
            && block
                .get("image_url")
                .and_then(Value::as_str)
                .is_some_and(|url| url.starts_with("data:image/png;base64,"));
        if responses_png {
            let url = block["image_url"].as_str().unwrap_or_default();
            *tokens += match png_dimensions_of_url(url) {
                Some((width, height)) => openai_vision_tokens(model, width, height),
                None => DEFAULT_IMAGE_TOKEN_ESTIMATE,
            };
            block["image_url"] = Value::from("");
            continue;
        }
        if block.is_object() && is_inline_image_block(block) {
            *tokens += DEFAULT_IMAGE_TOKEN_ESTIMATE;
            block["image"] = Value::from("");
        }
    }
    Some(())
}

/// Legacy `blankImageBlocksAndSumImageTokens`: a copy with the recognized
/// image payloads blanked and their vision tokens.
fn blank_images(body: &serde_json::Map<String, Value>) -> Option<(Value, i64)> {
    let model = body
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let mut clone = body.clone();
    let mut tokens = 0;
    for key in ["messages", "input"] {
        if let Some(Value::Array(items)) = clone.get_mut(key) {
            for item in items.iter_mut() {
                if let Some(Value::Array(content)) = item.get_mut("content") {
                    blank_content(content, model, &mut tokens)?;
                }
            }
        }
    }
    if let Some(Value::Array(system)) = clone.get_mut("system") {
        blank_content(system, model, &mut tokens)?;
    }
    Some((Value::Object(clone), tokens))
}

/// Legacy `estimateCompressionTokens`: a Codex body (by its `provider` or
/// `model`) is counted exactly with the o200k tokenizer while it is short
/// enough, anything else by its length.
pub(crate) fn estimate_tokens(body: &Value) -> i64 {
    let max = crate::codex_tokens::MAX_EXACT_TOKEN_COUNT_CHARS;
    let exact = |value: &Value| {
        crate::codex_tokens::count_text_tokens(&crate::codex_tokens::js_stringify(value))
    };
    match body {
        Value::Null | Value::Bool(false) => 0,
        Value::String(text) if text.is_empty() => 0,
        Value::Number(number) if number.as_f64() == Some(0.0) => 0,
        Value::Object(object) => {
            let codex = crate::codex_tokens::codex_context(object);
            match blank_images(object) {
                Some((clone, tokens)) if tokens > 0 => {
                    if codex && json_length(&clone, false) <= max {
                        exact(&clone) + tokens
                    } else {
                        char_tokens(&clone) + tokens
                    }
                }
                _ if codex && json_length(body, false) <= max => exact(body),
                _ => char_tokens(body),
            }
        }
        body => char_tokens(body),
    }
}

/// The `savingsPercent` of legacy `createCompressionStats`: two decimals,
/// 0 for an empty original. Neither the header nor the analytics read it;
/// it is pinned for the engines that will.
#[cfg(test)]
fn savings_percent(original: i64, compressed: i64) -> f64 {
    if original <= 0 {
        return 0.0;
    }
    js_round((original - compressed) as f64 / original as f64 * 10000.0) / 100.0
}

/// The CLDR root collation order of a printable ASCII character, which is
/// what `String.prototype.localeCompare` sorts by: spaces, punctuation and
/// symbols, digits, then letters with case ignored.
fn collation_weight(c: char) -> usize {
    const SYMBOLS: &str = " _-,;:!?.'\"()[]{}@*/\\&#%`^+<=>|~$0123456789abcdefghijklmnopqrstuvwxyz";
    SYMBOLS
        .find(c.to_ascii_lowercase())
        .unwrap_or(SYMBOLS.len() + c as usize)
}

/// `localeCompare` for the sanitized (printable ASCII) rule names: the
/// primary weights first, then lowercase before uppercase.
fn locale_compare(left: &str, right: &str) -> std::cmp::Ordering {
    left.chars()
        .map(collation_weight)
        .cmp(right.chars().map(collation_weight))
        .then_with(|| {
            left.chars()
                .map(|c| c.is_ascii_uppercase())
                .cmp(right.chars().map(|c| c.is_ascii_uppercase()))
        })
}

/// Legacy `formatCompressionAnnotation`: `tokens=<orig>-><comp>; rules:
/// <name>x<count>, …`, most frequent first, at most 768 bytes, empty without
/// rules. Characters outside printable ASCII become `?` (one per UTF-16
/// code unit), since the value goes into a header.
pub(crate) fn annotation(original: i64, compressed: i64, rules: &[String]) -> String {
    if rules.is_empty() {
        return String::new();
    }
    let mut counts: Vec<(String, usize)> = Vec::new();
    for rule in rules {
        let safe: String = rule
            .chars()
            .flat_map(|c| {
                let printable = (' '..='~').contains(&c);
                std::iter::repeat_n(
                    if printable { c } else { '?' },
                    if printable { 1 } else { c.len_utf16() },
                )
            })
            .collect();
        match counts.iter_mut().find(|(name, _)| *name == safe) {
            Some((_, count)) => *count += 1,
            None => counts.push((safe, 1)),
        }
    }
    counts.sort_by(|(a, a_count), (b, b_count)| {
        b_count.cmp(a_count).then_with(|| locale_compare(a, b))
    });
    let prefix = format!("tokens={original}->{compressed}; rules: ");
    let suffix = ", ...";
    let mut parts: Vec<String> = Vec::new();
    let mut bytes = prefix.len();
    for (name, count) in counts {
        let part = format!("{name}x{count}");
        let separator = if parts.is_empty() { 0 } else { 2 };
        if bytes + separator + part.len() > MAX_ANNOTATION_BYTES - suffix.len() {
            if parts.is_empty() {
                return String::new();
            }
            return format!("{prefix}{}{suffix}", parts.join(", "));
        }
        bytes += separator + part.len();
        parts.push(part);
    }
    format!("{prefix}{}", parts.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn oracle() -> Value {
        serde_json::from_str(include_str!("compression_stats_oracle.json")).unwrap()
    }

    #[test]
    fn token_estimates_match_the_legacy_estimator() {
        let oracle = oracle();
        for (number, case) in oracle["estimateCases"]
            .as_array()
            .unwrap()
            .iter()
            .enumerate()
        {
            assert_eq!(
                Value::from(estimate_tokens(&case["body"])),
                case["tokens"],
                "case {number}: {}",
                case["body"]
            );
        }
    }

    #[test]
    fn savings_and_annotations_match_the_legacy_helpers() {
        let oracle = oracle();
        for case in oracle["savingsCases"].as_array().unwrap() {
            let (original, compressed) = (
                case["original"].as_i64().unwrap(),
                case["compressed"].as_i64().unwrap(),
            );
            assert_eq!(
                savings_percent(original, compressed),
                case["savingsPercent"].as_f64().unwrap(),
                "{case}"
            );
        }
        for (number, case) in oracle["annotationCases"]
            .as_array()
            .unwrap()
            .iter()
            .enumerate()
        {
            let rules: Vec<String> = serde_json::from_value(case["rules"].clone()).unwrap();
            assert_eq!(
                annotation(
                    case["original"].as_i64().unwrap(),
                    case["compressed"].as_i64().unwrap(),
                    &rules
                ),
                case["annotation"].as_str().unwrap(),
                "case {number}"
            );
        }
    }

    #[test]
    fn json_lengths_follow_json_stringify() {
        let value = serde_json::json!({"a": [1, 2.5, null, true, false], "é": "x\"\n\u{1}🙂"});
        // {"a":[1,2.5,null,true,false],"é":"x\"\n\u0001🙂"}
        assert_eq!(json_length(&value, false), 49);
        assert_eq!(
            json_length(&Value::from("a data:image/png;base64,AAAA b"), true),
            json_length(&Value::from("a  b"), false)
        );
        assert_eq!(
            vision_cost("gpt-5.1-codex-mini"),
            VisionCost::Patch {
                multiplier: 1.62,
                cap: 1536.0
            }
        );
        assert_eq!(
            vision_cost("gpt-5-codex"),
            VisionCost::Tile {
                base: 70.0,
                per_tile: 140.0
            }
        );
    }
}
