//! The legacy `relevance` engine (`engines/relevance`): every user message of
//! more than one sentence keeps the sentences that overlap the last user
//! query (word-set Jaccard less a boilerplate penalty), up to a character
//! budget, plus every sentence carrying numbers, URLs, errors, paths, stack
//! frames or assignments. The legacy stacked runner gives it no settings, so
//! it always runs with the defaults.

use crate::compression_caveman::JsRegex;
use serde_json::Value;
use std::collections::HashSet;
use std::sync::OnceLock;

/// Legacy `resolveRelevanceConfig` defaults.
const OVERLAP_THRESHOLD: f64 = 0.1;
const BUDGET_PERCENT: f64 = 0.5;
const BOILERPLATE_WEIGHT: f64 = 0.5;

/// The options of one run (legacy `RelevanceConfig`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct RelevanceOptions {
    pub(crate) overlap_threshold: f64,
    pub(crate) budget_percent: f64,
    pub(crate) boilerplate_weight: f64,
}

impl Default for RelevanceOptions {
    fn default() -> Self {
        Self {
            overlap_threshold: OVERLAP_THRESHOLD,
            budget_percent: BUDGET_PERCENT,
            boilerplate_weight: BOILERPLATE_WEIGHT,
        }
    }
}

/// Legacy `BOILERPLATE_TOKENS`.
const BOILERPLATE: &[&str] = &[
    "please",
    "note",
    "important",
    "indeed",
    "certainly",
    "basically",
    "essentially",
    "obviously",
    "clearly",
    "simply",
    "just",
    "really",
    "actually",
    "honestly",
    "conclusion",
    "summary",
    "hope",
    "understand",
    "thing",
    "things",
    "something",
];

/// Legacy `SENTENCE_PRESERVE_RE`.
fn preserve() -> &'static JsRegex {
    static PATTERN: OnceLock<JsRegex> = OnceLock::new();
    PATTERN.get_or_init(|| {
        JsRegex::new(
            r"\d|https?:\/\/|(?:Error|Exception|TypeError|RangeError|SyntaxError|ReferenceError|Traceback):|```|^\s*at\s|\/[\w.-]+\/|\w+=\S",
            "i",
        )
        .expect("relevance preserve pattern")
    })
}

fn units(text: &str) -> usize {
    text.encode_utf16().count()
}

/// A JavaScript `\s` character.
fn js_space(c: char) -> bool {
    (c.is_whitespace() && c != '\u{85}') || c == '\u{feff}'
}

/// Legacy `splitSentences`: `split(/(?<=[.!?]\s)/)` without blank pieces.
fn sentences(text: &str) -> Vec<&str> {
    let mut pieces = Vec::new();
    let mut start = 0;
    let mut previous: [Option<char>; 2] = [None, None];
    for (at, c) in text.char_indices() {
        if at > start
            && previous[1].is_some_and(js_space)
            && matches!(previous[0], Some('.' | '!' | '?'))
        {
            pieces.push(&text[start..at]);
            start = at;
        }
        previous = [previous[1], Some(c)];
    }
    pieces.push(&text[start..]);
    pieces
        .into_iter()
        .filter(|piece| !piece.trim_matches(js_space).is_empty())
        .collect()
}

/// Legacy `tokenize`: runs of ASCII letters and digits of the lowercased
/// text.
fn tokens(text: &str) -> Vec<String> {
    text.to_lowercase()
        .split(|c: char| !(c.is_ascii_lowercase() || c.is_ascii_digit()))
        .filter(|token| !token.is_empty())
        .map(str::to_owned)
        .collect()
}

fn jaccard(left: &HashSet<String>, right: &HashSet<String>) -> f64 {
    if left.is_empty() || right.is_empty() {
        return 0.0;
    }
    let shared = left.iter().filter(|token| right.contains(*token)).count();
    let union = left.len() + right.len() - shared;
    if union == 0 {
        0.0
    } else {
        shared as f64 / union as f64
    }
}

/// Legacy `scoreSentences`.
fn scores(pieces: &[&str], query: &str, options: &RelevanceOptions) -> Vec<f64> {
    let query: HashSet<String> = tokens(query).into_iter().collect();
    pieces
        .iter()
        .map(|piece| {
            let words = tokens(piece);
            if words.is_empty() {
                return 0.0;
            }
            let boilerplate = words
                .iter()
                .filter(|word| BOILERPLATE.contains(&word.as_str()))
                .count() as f64
                / words.len() as f64;
            let set: HashSet<String> = words.into_iter().collect();
            (jaccard(&set, &query) - boilerplate * options.boilerplate_weight).max(0.0)
        })
        .collect()
}

/// Legacy `applyRelevanceToText`: the kept sentences when any was dropped.
fn relevant(text: &str, query: &str, options: &RelevanceOptions) -> Option<String> {
    let pieces = sentences(text);
    if pieces.len() <= 1 {
        return None;
    }
    let scored = scores(&pieces, query, options);
    let budget = (units(text) as f64 * options.budget_percent).floor();
    let mut order: Vec<usize> = (0..pieces.len()).collect();
    // A stable sort, like `Array.prototype.sort`.
    order.sort_by(|left, right| scored[*right].total_cmp(&scored[*left]));
    let mut keep: Vec<bool> = pieces.iter().map(|piece| preserve().test(piece)).collect();
    let mut kept = 0_usize;
    for &index in &order {
        if keep[index] {
            continue;
        }
        if kept as f64 >= budget {
            break;
        }
        if scored[index] >= options.overlap_threshold {
            keep[index] = true;
            kept += units(pieces[index]) + 1;
        }
    }
    if !keep.contains(&true) {
        keep[order[0]] = true;
    }
    if keep.iter().all(|kept| *kept) {
        return None;
    }
    let result: String = pieces
        .iter()
        .zip(&keep)
        .filter(|(_, kept)| **kept)
        .map(|(piece, _)| *piece)
        .collect();
    (result != text).then_some(result)
}

/// JavaScript `String(value)` of a block's `text`.
fn js_string(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => "null".to_owned(),
        Value::Bool(value) => value.to_string(),
        Value::Number(number) => number
            .as_f64()
            .map(crate::response_cache::js_number)
            .unwrap_or_default(),
        Value::Array(items) => items
            .iter()
            .map(|item| match item {
                Value::Null => String::new(),
                item => js_string(item),
            })
            .collect::<Vec<_>>()
            .join(","),
        Value::Object(_) => "[object Object]".to_owned(),
    }
}

/// Legacy `extractText`.
fn query_text(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(blocks)) => blocks
            .iter()
            .map(|block| block.get("text").map(js_string).unwrap_or_default())
            .collect::<Vec<_>>()
            .join(" "),
        _ => String::new(),
    }
}

/// Legacy `relevanceEngine.apply`: the messages when a user message lost a
/// sentence.
pub(crate) fn compress(messages: &[Value], options: &RelevanceOptions) -> Option<Vec<Value>> {
    let query = messages
        .iter()
        .rev()
        .find(|message| message.get("role").and_then(Value::as_str) == Some("user"))
        .map(|message| {
            query_text(message.get("content"))
                .trim_matches(js_space)
                .to_owned()
        })
        .unwrap_or_default();
    if query.is_empty() {
        return None;
    }
    let mut changed = false;
    let out = messages
        .iter()
        .map(|message| {
            if message.get("role").and_then(Value::as_str) != Some("user") {
                return message.clone();
            }
            let mut next = message.clone();
            match next.get_mut("content") {
                Some(Value::String(text)) => {
                    if let Some(result) = relevant(text, &query, options) {
                        *text = result;
                        changed = true;
                    }
                }
                Some(Value::Array(blocks)) => {
                    let texts: Vec<usize> = blocks
                        .iter()
                        .enumerate()
                        .filter(|(_, block)| block.get("text").is_some())
                        .map(|(index, _)| index)
                        .collect();
                    if let [index] = texts[..] {
                        let text = js_string(&blocks[index]["text"]);
                        if let Some(result) = relevant(&text, &query, options) {
                            blocks[index]["text"] = Value::String(result);
                            changed = true;
                        }
                    }
                }
                _ => {}
            }
            next
        })
        .collect();
    changed.then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relevance_extracts_like_the_legacy_engine() {
        let oracle: Value = serde_json::from_str(include_str!("relevance_oracle.json")).unwrap();
        let lists = oracle["lists"].as_array().unwrap();
        for case in oracle["cases"].as_array().unwrap() {
            let config = &case["config"];
            let options = RelevanceOptions {
                overlap_threshold: config["overlapThreshold"]
                    .as_f64()
                    .unwrap_or(OVERLAP_THRESHOLD),
                budget_percent: config["budgetPercent"].as_f64().unwrap_or(BUDGET_PERCENT),
                boilerplate_weight: config["boilerplateWeight"]
                    .as_f64()
                    .unwrap_or(BOILERPLATE_WEIGHT),
            };
            let messages = lists[case["messages"].as_u64().unwrap() as usize]
                .as_array()
                .unwrap();
            let result = compress(messages, &options);
            assert_eq!(result.is_some(), case["compressed"] == true, "{case}");
            assert_eq!(
                Value::Array(result.unwrap_or_else(|| messages.clone())),
                case["out"],
                "{config} on list {}",
                case["messages"]
            );
        }
    }
}
