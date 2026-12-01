//! The legacy `ultra` engine, tier A (`ultra.ts` `ultraCompressHeuristic`
//! and `ultraHeuristic.ts`): every message above the size floor has its prose
//! pruned of low-value tokens (stopwords and short words first) down to the
//! keep rate, while code, URLs, math and instruction envelopes stay verbatim.
//! The local SLM tier (llmlingua over ONNX) is not ported; the daemon always
//! runs the heuristic, as the legacy does when no model is available.

use serde_json::Value;

const MARKER: &str = "[COMPRESSED:";

/// Legacy `STOPWORDS`.
const STOPWORDS: &[&str] = &[
    "a",
    "an",
    "the",
    "is",
    "are",
    "was",
    "were",
    "be",
    "been",
    "being",
    "have",
    "has",
    "had",
    "will",
    "would",
    "could",
    "may",
    "might",
    "shall",
    "dare",
    "ought",
    "used",
    "i",
    "we",
    "you",
    "he",
    "she",
    "it",
    "they",
    "me",
    "us",
    "him",
    "her",
    "them",
    "my",
    "our",
    "your",
    "his",
    "its",
    "their",
    "this",
    "that",
    "these",
    "those",
    "and",
    "but",
    "or",
    "for",
    "yet",
    "so",
    "as",
    "at",
    "by",
    "in",
    "of",
    "on",
    "to",
    "up",
    "via",
    "with",
    "from",
    "into",
    "onto",
    "upon",
    "about",
    "just",
    "very",
    "really",
    "quite",
    "rather",
    "also",
    "too",
    "even",
    "still",
    "already",
    "often",
    "usually",
    "sometimes",
    "here",
    "there",
];

/// Legacy `POLARITY_WORDS`: negation and modality, never pruned.
const POLARITY: &[&str] = &[
    "never",
    "always",
    "no",
    "not",
    "nor",
    "must",
    "shall",
    "shall not",
    "do",
    "does",
    "did",
    "don't",
    "doesn't",
    "didn't",
    "can",
    "cannot",
    "can't",
    "should",
    "shouldn't",
    "need",
    "needs",
    "mustn't",
    "won't",
    "wouldn't",
    "could",
    "couldn't",
];

/// The options of one run (legacy `UltraConfig` with `preserveSystemPrompt`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct UltraOptions {
    pub(crate) compression_rate: f64,
    pub(crate) min_score_threshold: f64,
    pub(crate) max_tokens_per_message: usize,
    pub(crate) preserve_system_prompt: bool,
}

impl Default for UltraOptions {
    fn default() -> Self {
        Self {
            compression_rate: 0.5,
            min_score_threshold: 0.3,
            max_tokens_per_message: 0,
            preserve_system_prompt: true,
        }
    }
}

fn units(text: &str) -> usize {
    text.encode_utf16().count()
}

/// A JavaScript `\s` character.
fn js_space(c: char) -> bool {
    (c.is_whitespace() && c != '\u{85}') || c == '\u{feff}'
}

/// Legacy `FORCE_PRESERVE_RE`
/// (`/\d|https?:\/\/|[._\/\\]|Error:|Exception:|```/i`).
fn force_preserve(token: &str) -> bool {
    let lower = token.to_ascii_lowercase();
    token
        .chars()
        .any(|c| c.is_ascii_digit() || matches!(c, '.' | '_' | '/' | '\\'))
        || lower.contains("http://")
        || lower.contains("https://")
        || lower.contains("error:")
        || lower.contains("exception:")
        || token.contains("```")
}

/// Legacy `scoreToken`: 0 (prune first) to 1 (keep).
pub(crate) fn score_token(token: &str) -> f64 {
    if force_preserve(token) {
        return 1.0;
    }
    let lower = token.to_lowercase();
    if POLARITY.contains(&lower.as_str()) {
        return 1.0;
    }
    if STOPWORDS.contains(&lower.as_str()) {
        return 0.1;
    }
    let length = units(token);
    if length <= 2 {
        return 0.2;
    }
    if token.starts_with(|c: char| c.is_ascii_uppercase()) {
        return 0.8;
    }
    if length >= 6 {
        return 0.7;
    }
    0.5
}

/// Legacy `text.split(/(\s+)/)`: the words (possibly empty at either end)
/// and the whitespace runs between them.
fn split_words(text: &str) -> (Vec<&str>, Vec<&str>) {
    let mut words = Vec::new();
    let mut spaces = Vec::new();
    let mut start = 0;
    let mut chars = text.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        if !js_space(c) {
            continue;
        }
        let mut end = at + c.len_utf8();
        while let Some(&(next, c)) = chars.peek() {
            if !js_space(c) {
                break;
            }
            end = next + c.len_utf8();
            chars.next();
        }
        words.push(&text[start..at]);
        spaces.push(&text[at..end]);
        start = end;
    }
    words.push(&text[start..]);
    (words, spaces)
}

/// Legacy `.replace(/[ \t]{2,}/g, " ")`.
fn collapse_blanks(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut run = String::new();
    for c in text.chars() {
        if c == ' ' || c == '\t' {
            run.push(c);
            continue;
        }
        out.push_str(if run.chars().count() >= 2 { " " } else { &run });
        run.clear();
        out.push(c);
    }
    out.push_str(if run.chars().count() >= 2 { " " } else { &run });
    out
}

/// Legacy `pruneByScore`: the lowest-scoring words under `min_score` are
/// dropped until `keep_rate` of the words remain.
pub(crate) fn prune_by_score(text: &str, keep_rate: f64, min_score: f64) -> String {
    if text.is_empty() || keep_rate >= 1.0 {
        return text.to_owned();
    }
    let (words, spaces) = split_words(text);
    let count = words.len();
    let target_keep = (count as f64 * keep_rate).ceil();
    let mut scored: Vec<(usize, f64)> = words
        .iter()
        .enumerate()
        .map(|(index, word)| (index, score_token(word)))
        .collect();
    // A stable sort, like `Array.prototype.sort`.
    scored.sort_by(|left, right| left.1.total_cmp(&right.1));
    let mut pruned = vec![false; count];
    let mut dropped = 0_usize;
    for (index, score) in scored {
        if dropped as f64 >= count as f64 - target_keep {
            break;
        }
        if score < min_score {
            pruned[index] = true;
            dropped += 1;
        }
    }
    let mut rebuilt = String::with_capacity(text.len());
    for (index, word) in words.iter().enumerate() {
        if !pruned[index] {
            rebuilt.push_str(word);
        }
        if let Some(space) = spaces.get(index) {
            rebuilt.push_str(space);
        }
    }
    collapse_blanks(&rebuilt).trim_matches(js_space).to_owned()
}

/// Legacy `pruneProseOnly`: prose is pruned between the preserved blocks,
/// which come back verbatim.
fn prune_prose_only(text: &str, rate: f64, min_score: f64) -> String {
    let preserved = crate::compression_caveman::extract_preserved(text, &[]);
    if preserved.blocks.is_empty() {
        return prune_by_score(text, rate, min_score);
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = preserved.text.as_str();
    loop {
        let next = preserved
            .blocks
            .iter()
            .filter_map(|(placeholder, content)| {
                rest.find(placeholder.as_str())
                    .map(|at| (at, placeholder, content))
            })
            .min_by_key(|(at, _, _)| *at);
        match next {
            Some((at, placeholder, content)) => {
                out.push_str(&prune_by_score(&rest[..at], rate, min_score));
                out.push_str(content);
                rest = &rest[at + placeholder.len()..];
            }
            None => {
                out.push_str(&prune_by_score(rest, rate, min_score));
                return out;
            }
        }
    }
}

/// Legacy `isTextBlock`.
fn text_block(part: &Value) -> bool {
    part.get("text").is_some_and(Value::is_string)
        && match part.get("type") {
            None => true,
            Some(kind) => kind == "text" || kind == "input_text",
        }
}

/// Legacy `extractTextContent`.
fn text_content(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(parts)) => parts
            .iter()
            .filter(|part| text_block(part))
            .filter_map(|part| part.get("text").and_then(Value::as_str))
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// The result of a run (legacy `UltraCompressResult`).
#[derive(Debug)]
pub(crate) struct UltraResult {
    pub(crate) messages: Vec<Value>,
    /// The legacy stats tokens, which the oracle test pins; the plan counts
    /// the whole bodies instead.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) original_tokens: i64,
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) compressed_tokens: i64,
    pub(crate) savings_percent: f64,
}

/// Legacy `ultraCompressHeuristic`.
pub(crate) fn compress(messages: &[Value], options: &UltraOptions) -> UltraResult {
    let mut original = 0_usize;
    let mut compressed = 0_usize;
    let messages = messages
        .iter()
        .map(|message| {
            if options.preserve_system_prompt
                && message.get("role").and_then(Value::as_str) == Some("system")
            {
                return message.clone();
            }
            let text = text_content(message.get("content"));
            if text.is_empty()
                || text.starts_with(MARKER)
                || (options.max_tokens_per_message > 0
                    && units(&text).div_ceil(4) <= options.max_tokens_per_message)
            {
                return message.clone();
            }
            let mut prune = |part: &str| -> Option<String> {
                if part.is_empty() || part.starts_with(MARKER) {
                    return None;
                }
                original += units(part);
                let pruned =
                    prune_prose_only(part, options.compression_rate, options.min_score_threshold);
                compressed += units(&pruned);
                Some(pruned)
            };
            let mut next = message.clone();
            match next.get_mut("content") {
                Some(Value::String(content)) => {
                    if let Some(pruned) = prune(content) {
                        *content = pruned;
                    }
                }
                Some(Value::Array(parts)) => {
                    for part in parts.iter_mut().filter(|part| text_block(part)) {
                        if let Some(Value::String(content)) = part.get_mut("text") {
                            if let Some(pruned) = prune(content) {
                                *content = pruned;
                            }
                        }
                    }
                }
                _ => {}
            }
            next
        })
        .collect();
    let original_tokens = original.div_ceil(4) as i64;
    let compressed_tokens = compressed.div_ceil(4) as i64;
    let savings_percent = if original_tokens > 0 {
        let ratio = (original_tokens - compressed_tokens) as f64 / original_tokens as f64;
        (ratio * 100.0 * 10.0 + 0.5).floor() / 10.0
    } else {
        0.0
    };
    UltraResult {
        messages,
        original_tokens,
        compressed_tokens,
        savings_percent,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ultra_prunes_like_the_legacy_heuristic() {
        let oracle: Value = serde_json::from_str(include_str!("ultra_oracle.json")).unwrap();
        for case in oracle["scoreCases"].as_array().unwrap() {
            let token = case["token"].as_str().unwrap();
            assert_eq!(
                score_token(token),
                case["score"].as_f64().unwrap(),
                "score of {token:?}"
            );
        }
        for case in oracle["pruneCases"].as_array().unwrap() {
            let text = case["text"].as_str().unwrap();
            let keep = case["keepRate"].as_f64().unwrap();
            let min = case["minScore"].as_f64().unwrap();
            assert_eq!(
                prune_by_score(text, keep, min),
                case["out"].as_str().unwrap(),
                "prune {text:?} at {keep}/{min}"
            );
        }
        let lists = oracle["lists"].as_array().unwrap();
        for case in oracle["cases"].as_array().unwrap() {
            let config = &case["config"];
            let options = UltraOptions {
                compression_rate: config["compressionRate"].as_f64().unwrap_or(0.5),
                min_score_threshold: config["minScoreThreshold"].as_f64().unwrap_or(0.3),
                max_tokens_per_message: config["maxTokensPerMessage"].as_u64().unwrap_or(0)
                    as usize,
                preserve_system_prompt: config["preserveSystemPrompt"] != false,
            };
            let messages = lists[case["messages"].as_u64().unwrap() as usize]
                .as_array()
                .unwrap();
            let result = compress(messages, &options);
            assert_eq!(
                Value::Array(result.messages),
                case["out"],
                "messages for {config}"
            );
            assert_eq!(
                result.original_tokens,
                case["originalTokens"].as_i64().unwrap()
            );
            assert_eq!(
                result.compressed_tokens,
                case["compressedTokens"].as_i64().unwrap()
            );
            assert_eq!(
                result.savings_percent,
                case["savingsPercent"].as_f64().unwrap(),
                "savings for {config}"
            );
        }
    }
}
