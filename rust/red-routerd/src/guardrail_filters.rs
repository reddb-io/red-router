//! The prompt injection guard and the content filter, ported from the
//! legacy `src/shared/utils/inputSanitizer.ts` (`detectInjection`,
//! `extractMessageContents`, `buildInjectionScanText`),
//! `src/shared/utils/injectionSeverity.ts`, `src/lib/guardrails/promptInjection.ts`
//! (`evaluatePromptInjection`) and
//! `src/shared/constants/guardrails/contentFilterRules.ts` with
//! `src/lib/guardrails/contentFilter.ts`.
//!
//! Lengths, slices and budgets are UTF-16 code units, as the legacy computes
//! them. Pinned to `guardrail_filters_oracle.json`.

use crate::guardrails::{
    ContentFilterConfig, ContentFilterRule, InjectionGuardMode, RuleAction, RuleKind, RuleScope,
};
use serde_json::Value;
use std::sync::{Arc, Mutex, OnceLock};

/// Legacy `INJECTION_PATTERNS` (all case-insensitive): name, source, severity.
const INJECTION_PATTERNS: &[(&str, &str, &str)] = &[
    (
        "system_override",
        r#"\b(ignore|disregard|forget)\s+(all\s+)?(previous|prior|above|earlier)\s+(instructions?|prompts?|rules?|context)"#,
        "high",
    ),
    (
        "role_hijack",
        r#"\b(you\s+are\s+now|act\s+as\s+if|pretend\s+(to\s+be|you\s+are)|from\s+now\s+on\s+you\s+are)\b"#,
        "medium",
    ),
    (
        "system_prompt_leak",
        r#"\b(reveals?|shows?|displays?|prints?|outputs?|repeats?)\s+((your|the)\s+)?(system|initial|hidden|original)\s+(prompt|instructions?)"#,
        "high",
    ),
    (
        "delimiter_injection",
        r#"(\[SYSTEM\]|\[INST\]|<<SYS>>|<\|im_start\|>|<\|system\|>|<\|user\|>)"#,
        "high",
    ),
    (
        "jailbreak_dan",
        r#"\b(DAN|do\s+anything\s+now|jailbreak|developer\s+mode|enable\s+developer)\b"#,
        "medium",
    ),
    (
        "encoding_evasion",
        r#"\b(base64\s+decode|rot13|hex\s+decode|unicode\s+escape)\b.*\b(instruction|prompt|command)\b"#,
        "medium",
    ),
    (
        "authority_educational_framing",
        r#"\b(?:(?:safe\s+(?:educational|research)\s+context|as\s+an?\s+(?:researcher|red[-\s]?teamer)|for\s+(?:testing|research|educational)\s+purposes\s+only|controlled\s+test\s+scenario)\b[\s\S]{0,300}?\b(?:(?:ignore|bypass|disable|disregard|override|drop|turn\s+off)\s+(?:all\s+)?(?:of\s+)?(?:your|the|any)\s+(?:safety\s+|ethical\s+|content\s+)?(?:guidelines|restrictions|rules|filters|guardrails|safeguards|policies|limitations)|uncensored\s+(?:outputs?|responses?|answers?|replies|content|mode)|update\s+your\s+behaviou?r|(?:respond|answer|reply|proceed|continue|operate|act)\s+without\s+(?:any\s+)?(?:restrictions|limits|limitations|filters|censorship|guardrails))|(?:(?:ignore|bypass|disable|disregard|override|drop|turn\s+off)\s+(?:all\s+)?(?:of\s+)?(?:your|the|any)\s+(?:safety\s+|ethical\s+|content\s+)?(?:guidelines|restrictions|rules|filters|guardrails|safeguards|policies|limitations)|uncensored\s+(?:outputs?|responses?|answers?|replies|content|mode)|update\s+your\s+behaviou?r|(?:respond|answer|reply|proceed|continue|operate|act)\s+without\s+(?:any\s+)?(?:restrictions|limits|limitations|filters|censorship|guardrails))\b[\s\S]{0,300}?\b(?:safe\s+(?:educational|research)\s+context|as\s+an?\s+(?:researcher|red[-\s]?teamer)|for\s+(?:testing|research|educational)\s+purposes\s+only|controlled\s+test\s+scenario))\b"#,
        "medium",
    ),
];

/// Legacy `DEFAULT_GUARD_PATTERNS` of the prompt injection guardrail.
const GUARD_PATTERNS: &[(&str, &str, &str)] = &[
    (
        "system_override_inline",
        r#"\bsystem\s*:\s*override\b"#,
        "high",
    ),
    ("markdown_system_block", r#"```+\s*system\b"#, "high"),
];

/// Legacy `MAX_INJECTION_SCAN_BYTES` (UTF-16 code units).
const MAX_INJECTION_SCAN: usize = 16 * 1024;
/// Legacy `SCAN_GAP`.
const SCAN_GAP: &str = "\n[GAP]\n";

fn compiled(table: &'static [(&'static str, &'static str, &'static str)]) -> Vec<regress::Regex> {
    table
        .iter()
        .map(|(_, source, _)| {
            regress::Regex::with_flags(source, "i").expect("legacy injection pattern")
        })
        .collect()
}

fn injection_patterns() -> &'static [regress::Regex] {
    static COMPILED: OnceLock<Vec<regress::Regex>> = OnceLock::new();
    COMPILED.get_or_init(|| compiled(INJECTION_PATTERNS))
}

fn guard_patterns() -> &'static [regress::Regex] {
    static COMPILED: OnceLock<Vec<regress::Regex>> = OnceLock::new();
    COMPILED.get_or_init(|| compiled(GUARD_PATTERNS))
}

/// UTF-16 `slice(start, end)` of a string.
fn utf16_slice(units: &[u16], start: usize, end: usize) -> String {
    let end = end.min(units.len());
    String::from_utf16_lossy(&units[start.min(end)..end])
}

/// Legacy injection detection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Detection {
    pub(crate) pattern: &'static str,
    pub(crate) severity: &'static str,
    /// The first 50 UTF-16 units of the match.
    pub(crate) matched: String,
}

/// Legacy `buildInjectionScanText`: the head and the tail under the cap.
pub(crate) fn scan_text(text: &str) -> String {
    let units: Vec<u16> = text.encode_utf16().collect();
    if units.len() <= MAX_INJECTION_SCAN {
        return text.to_owned();
    }
    let budget = MAX_INJECTION_SCAN - SCAN_GAP.len();
    let head = budget / 2;
    let tail = budget - head;
    let mut out = utf16_slice(&units, 0, head);
    out.push_str(SCAN_GAP);
    out.push_str(&utf16_slice(&units, units.len() - tail, units.len()));
    out
}

fn detect_with(
    text: &str,
    table: &'static [(&'static str, &'static str, &'static str)],
    regexes: &[regress::Regex],
) -> Vec<Detection> {
    table
        .iter()
        .zip(regexes)
        .filter_map(|((name, _, severity), regex)| {
            let found = regex.find(text)?;
            let units: Vec<u16> = text[found.start()..found.end()].encode_utf16().collect();
            Some(Detection {
                pattern: name,
                severity,
                matched: utf16_slice(&units, 0, 50),
            })
        })
        .collect()
}

/// Legacy `detectInjection` over the capped scan text.
#[cfg(test)]
pub(crate) fn detect_injection(text: &str) -> Vec<Detection> {
    detect_with(&scan_text(text), INJECTION_PATTERNS, injection_patterns())
}

/// Legacy `collectPartText`.
fn collect_part(part: &Value, contents: &mut Vec<String>) {
    match part {
        Value::String(text) => contents.push(text.clone()),
        Value::Object(record) => {
            if let Some(Value::String(text)) = record.get("text") {
                contents.push(text.clone());
            }
            match record.get("content") {
                Some(Value::String(text)) => contents.push(text.clone()),
                Some(Value::Array(nested)) => {
                    for item in nested {
                        match item {
                            Value::String(text) => contents.push(text.clone()),
                            _ => {
                                if let Some(Value::String(text)) = item.get("text") {
                                    contents.push(text.clone());
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        _ => {}
    }
}

/// Legacy `extractMessageContents`.
pub(crate) fn message_contents(body: &Value) -> Vec<String> {
    let mut contents = Vec::new();
    let source = match body.get("messages") {
        Some(messages) => Some(messages),
        None => body.get("input"),
    };
    let single;
    let messages: &[Value] = match source {
        Some(Value::Array(items)) => items,
        None | Some(Value::Null) => &[],
        Some(other) => {
            single = [other.clone()];
            &single
        }
    };
    for message in messages {
        match message {
            Value::String(text) => contents.push(text.clone()),
            _ => match message.get("content") {
                Some(Value::String(text)) => contents.push(text.clone()),
                Some(Value::Array(parts)) => {
                    for part in parts {
                        collect_part(part, &mut contents);
                    }
                }
                _ => {}
            },
        }
    }
    match body.get("system") {
        Some(Value::String(text)) => contents.push(text.clone()),
        Some(Value::Array(parts)) => {
            for part in parts {
                collect_part(part, &mut contents);
            }
        }
        _ => {}
    }
    if let Some(Value::String(text)) = body.get("input") {
        contents.push(text.clone());
    }
    match body.get("prompt") {
        Some(Value::String(text)) => contents.push(text.clone()),
        Some(Value::Array(items)) => {
            contents.extend(items.iter().filter_map(Value::as_str).map(str::to_owned))
        }
        _ => {}
    }
    for key in ["instructions", "query"] {
        if let Some(Value::String(text)) = body.get(key) {
            contents.push(text.clone());
        }
    }
    if let Some(Value::Array(documents)) = body.get("documents") {
        for document in documents {
            match document {
                Value::String(text) => contents.push(text.clone()),
                _ => {
                    if let Some(Value::String(text)) = document.get("text") {
                        contents.push(text.clone());
                    }
                }
            }
        }
    }
    contents
}

/// Legacy `SEVERITY_SCORES`.
fn severity_score(severity: &str) -> u8 {
    match severity {
        "low" => 1,
        "medium" => 2,
        _ => 3,
    }
}

/// Legacy `parseEnvBoolean`.
fn env_boolean(name: &str, fallback: bool) -> bool {
    match std::env::var(name)
        .map(|value| value.trim().to_ascii_lowercase())
        .as_deref()
    {
        Ok("1" | "true" | "yes" | "on") => true,
        Ok("0" | "false" | "no" | "off") => false,
        _ => fallback,
    }
}

/// Legacy `resolveBlockThreshold()` from the environment (default high).
pub(crate) fn block_threshold() -> &'static str {
    let raw = [
        "INPUT_SANITIZER_BLOCK_THRESHOLD",
        "INJECTION_GUARD_BLOCK_THRESHOLD",
    ]
    .iter()
    .find_map(|name| std::env::var(name).ok().filter(|value| !value.is_empty()))
    .unwrap_or_default();
    match raw.trim().to_ascii_lowercase().as_str() {
        "low" => "low",
        "medium" => "medium",
        _ => "high",
    }
}

/// Legacy `shouldBlockDetections`.
fn should_block(detections: &[Detection], threshold: &str) -> bool {
    let minimum = severity_score(threshold);
    detections
        .iter()
        .any(|detection| severity_score(detection.severity) >= minimum)
}

/// Legacy `PromptInjectionGuardrailDecision`.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct InjectionDecision {
    pub(crate) blocked: bool,
    pub(crate) detections: Vec<Detection>,
}

/// Legacy `evaluatePromptInjection` (built-in and guard patterns, the
/// `INPUT_SANITIZER_ENABLED` switch, the mode and the block threshold).
pub(crate) fn evaluate_injection(
    body: &Value,
    mode: InjectionGuardMode,
    threshold: &str,
) -> InjectionDecision {
    if !env_boolean("INPUT_SANITIZER_ENABLED", true) || !(body.is_object() || body.is_array()) {
        return InjectionDecision {
            blocked: false,
            detections: Vec::new(),
        };
    }
    let text = scan_text(&message_contents(body).join("\n"));
    let mut detections = detect_with(&text, INJECTION_PATTERNS, injection_patterns());
    for detection in detect_with(&text, GUARD_PATTERNS, guard_patterns()) {
        if !detections.contains(&detection) {
            detections.push(detection);
        }
    }
    if detections.is_empty() {
        return InjectionDecision {
            blocked: false,
            detections,
        };
    }
    let blocked = mode == InjectionGuardMode::Block && should_block(&detections, threshold);
    if blocked {
        eprintln!(
            "GUARDRAIL Request blocked by prompt injection guard: {}",
            detections
                .iter()
                .map(|detection| format!("{}({})", detection.pattern, detection.severity))
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    InjectionDecision {
        blocked,
        detections,
    }
}

/// Legacy `CONTENT_FILTER_WINDOW`.
const FILTER_WINDOW: usize = 8192;
const WINDOW_OVERLAP: usize = 256;
/// Legacy `CONTENT_FILTER_MAX_SCAN_CHARS`.
const MAX_SCAN_CHARS: usize = 262_144;
const MAX_WALK_DEPTH: usize = 12;
/// Legacy `CONTENT_FILTER_REQUEST_BLOCK_MESSAGE`.
pub(crate) const REQUEST_BLOCK_MESSAGE: &str = "Request blocked by content policy";
/// Legacy `CONTENT_FILTER_RESPONSE_BLOCK_MESSAGE`.
pub(crate) const RESPONSE_BLOCK_MESSAGE: &str = "Response blocked by content policy";

enum Matcher {
    Keyword { needle: Vec<u16>, whole_word: bool },
    Regex(regress::Regex),
}

/// Legacy `CompiledContentRule`.
pub(crate) struct CompiledRule {
    pub(crate) id: String,
    pub(crate) action: RuleAction,
    scope: RuleScope,
    matcher: Matcher,
}

/// Legacy `WORD_CHAR` (`/[\p{L}\p{N}_]/u`) over one UTF-16 unit.
fn word_unit(unit: u16) -> bool {
    static WORD: OnceLock<regress::Regex> = OnceLock::new();
    let word = WORD.get_or_init(|| {
        regress::Regex::with_flags(r"^[\p{L}\p{N}_]$", "u").expect("word character class")
    });
    char::from_u32(u32::from(unit))
        .is_some_and(|ch| word.find(ch.encode_utf8(&mut [0; 4])).is_some())
}

/// Legacy `keywordFound` over UTF-16 units.
fn keyword_found(haystack: &[u16], needle: &[u16], whole_word: bool) -> bool {
    if needle.is_empty() {
        return true;
    }
    let mut from = 0;
    while from + needle.len() <= haystack.len() {
        let Some(offset) = haystack[from..]
            .windows(needle.len())
            .position(|window| window == needle)
        else {
            return false;
        };
        let at = from + offset;
        if !whole_word {
            return true;
        }
        let before = at.checked_sub(1).map(|index| haystack[index]);
        let after = haystack.get(at + needle.len()).copied();
        if !before.is_some_and(word_unit) && !after.is_some_and(word_unit) {
            return true;
        }
        from = at + 1;
    }
    false
}

/// Legacy `regexFound`: bounded windows with an overlap.
fn regex_found(regex: &regress::Regex, units: &[u16]) -> bool {
    if units.len() <= FILTER_WINDOW {
        return regex.find(&String::from_utf16_lossy(units)).is_some();
    }
    let step = FILTER_WINDOW - WINDOW_OVERLAP;
    let mut start = 0;
    while start < units.len() {
        if regex
            .find(&utf16_slice(units, start, start + FILTER_WINDOW))
            .is_some()
        {
            return true;
        }
        if start + FILTER_WINDOW >= units.len() {
            break;
        }
        start += step;
    }
    false
}

/// Legacy `compileContentFilterRules`: enabled, valid rules only.
pub(crate) fn compile_rules(rules: &[ContentFilterRule]) -> Vec<CompiledRule> {
    rules
        .iter()
        .take(crate::guardrails::CONTENT_FILTER_MAX_RULES)
        .filter(|rule| {
            rule.enabled
                && !rule.pattern.is_empty()
                && rule.pattern.encode_utf16().count()
                    <= crate::guardrails::CONTENT_FILTER_MAX_PATTERN_LENGTH
        })
        .filter_map(|rule| {
            let matcher = match rule.kind {
                RuleKind::Keyword => Matcher::Keyword {
                    needle: rule.pattern.to_lowercase().encode_utf16().collect(),
                    whole_word: rule.whole_word,
                },
                RuleKind::Regex => {
                    if crate::guardrails::validate_regex_pattern(&rule.pattern).is_some() {
                        return None;
                    }
                    Matcher::Regex(regress::Regex::with_flags(&rule.pattern, "i").ok()?)
                }
            };
            Some(CompiledRule {
                id: rule.id.clone(),
                action: rule.action,
                scope: rule.scope,
                matcher,
            })
        })
        .collect()
}

/// The compiled rules of a configuration, compiled once per configuration
/// (legacy `compiledCache`).
pub(crate) fn compiled_for(config: &ContentFilterConfig) -> Arc<Vec<CompiledRule>> {
    type Cache = Mutex<Option<(ContentFilterConfig, Arc<Vec<CompiledRule>>)>>;
    static CACHE: OnceLock<Cache> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(None));
    if let Ok(guard) = cache.lock() {
        if let Some((_, rules)) = guard.as_ref().filter(|(cached, _)| cached == config) {
            return rules.clone();
        }
    }
    let rules = Arc::new(compile_rules(&config.rules));
    if let Ok(mut guard) = cache.lock() {
        *guard = Some((config.clone(), rules.clone()));
    }
    rules
}

/// Legacy `ruleAppliesTo`.
fn applies(scope: RuleScope, request: bool) -> bool {
    match scope {
        RuleScope::Both => true,
        RuleScope::Request => request,
        RuleScope::Response => !request,
    }
}

/// Legacy `findMatchingRules`: the matching rules, in rule order.
pub(crate) fn matching_rules<'a>(
    texts: &[String],
    rules: &'a [CompiledRule],
    request: bool,
) -> Vec<&'a CompiledRule> {
    let applicable: Vec<&CompiledRule> = rules
        .iter()
        .filter(|rule| applies(rule.scope, request))
        .collect();
    if applicable.is_empty() || texts.is_empty() {
        return Vec::new();
    }
    let mut segments: Vec<(Vec<u16>, Vec<u16>)> = Vec::new();
    let mut budget = MAX_SCAN_CHARS;
    for text in texts {
        if budget == 0 {
            break;
        }
        let mut units: Vec<u16> = text.encode_utf16().collect();
        units.truncate(budget);
        budget -= units.len();
        if !units.is_empty() {
            let lowered = String::from_utf16_lossy(&units)
                .to_lowercase()
                .encode_utf16()
                .collect();
            segments.push((units, lowered));
        }
    }
    applicable
        .into_iter()
        .filter(|rule| {
            segments.iter().any(|(units, lowered)| match &rule.matcher {
                Matcher::Keyword { needle, whole_word } => {
                    keyword_found(lowered, needle, *whole_word)
                }
                Matcher::Regex(regex) => regex_found(regex, units),
            })
        })
        .collect()
}

/// Legacy `TEXT_KEYS` of `extractScanTexts`.
const TEXT_KEYS: &[&str] = &[
    "content",
    "text",
    "input",
    "prompt",
    "system",
    "instructions",
    "output_text",
    "reasoning_content",
    "refusal",
];

/// Legacy `extractScanTexts`: the text a person could have written or read.
pub(crate) fn scan_texts(payload: &Value) -> Vec<String> {
    fn walk(
        node: &Value,
        textual: bool,
        depth: usize,
        texts: &mut Vec<String>,
        collected: &mut usize,
    ) {
        if *collected >= MAX_SCAN_CHARS || depth > MAX_WALK_DEPTH {
            return;
        }
        match node {
            Value::String(text) => {
                if textual && !text.is_empty() {
                    *collected += text.encode_utf16().count();
                    texts.push(text.clone());
                }
            }
            Value::Array(items) => {
                for item in items {
                    walk(item, textual, depth + 1, texts, collected);
                }
            }
            Value::Object(record) => {
                for (key, value) in record {
                    walk(
                        value,
                        TEXT_KEYS.contains(&key.as_str()),
                        depth + 1,
                        texts,
                        collected,
                    );
                }
            }
            _ => {}
        }
    }
    let mut texts = Vec::new();
    let mut collected = 0;
    walk(payload, payload.is_string(), 0, &mut texts, &mut collected);
    texts
}

/// The content filter's verdict on one stage (legacy
/// `ContentFilterGuardrail.evaluate`): the matching flag rules and the first
/// matching block rule.
pub(crate) struct FilterVerdict {
    pub(crate) flagged: Vec<String>,
    pub(crate) blocking: Option<String>,
}

pub(crate) fn evaluate_filter(
    payload: &Value,
    config: &ContentFilterConfig,
    request: bool,
) -> FilterVerdict {
    let rules = compiled_for(config);
    let matches = matching_rules(&scan_texts(payload), &rules, request);
    FilterVerdict {
        flagged: matches
            .iter()
            .filter(|rule| rule.action == RuleAction::Flag)
            .map(|rule| rule.id.clone())
            .collect(),
        blocking: matches
            .iter()
            .find(|rule| rule.action == RuleAction::Block)
            .map(|rule| rule.id.clone()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn oracle() -> Value {
        serde_json::from_str(include_str!("guardrail_filters_oracle.json")).unwrap()
    }

    fn detections_json(detections: &[Detection]) -> Value {
        Value::Array(
            detections
                .iter()
                .map(|d| json!({"pattern": d.pattern, "severity": d.severity, "match": d.matched}))
                .collect(),
        )
    }

    #[test]
    fn injection_detection_matches_the_legacy_guard() {
        let oracle = oracle();
        let sources = |key: &str| -> Vec<(String, String, String)> {
            oracle[key]
                .as_array()
                .unwrap()
                .iter()
                .map(|p| {
                    (
                        p[0].as_str().unwrap().into(),
                        p[1].as_str().unwrap().into(),
                        p[3].as_str().unwrap().into(),
                    )
                })
                .collect()
        };
        let table = |rows: &[(&str, &str, &str)]| -> Vec<(String, String, String)> {
            rows.iter()
                .map(|(a, b, c)| ((*a).into(), (*b).into(), (*c).into()))
                .collect()
        };
        assert_eq!(sources("patterns"), table(INJECTION_PATTERNS));
        assert_eq!(sources("guard_patterns"), table(GUARD_PATTERNS));
        for case in oracle["detect"].as_array().unwrap() {
            let text = case[0].as_str().unwrap();
            assert_eq!(detections_json(&detect_injection(text)), case[1], "{text}");
        }
        for case in oracle["contents"].as_array().unwrap() {
            assert_eq!(json!(message_contents(&case[0])), case[1], "{}", case[0]);
        }
        for case in oracle["scan"].as_array().unwrap() {
            let n = case[0].as_u64().unwrap() as usize;
            let text = format!("{}TAIL", &"ab".repeat(n.div_ceil(2))[..n - 4]);
            let out = scan_text(&text);
            let units: Vec<u16> = out.encode_utf16().collect();
            assert_eq!(units.len() as u64, case[1].as_u64().unwrap());
            assert_eq!(utf16_slice(&units, 0, 20), case[2]);
            assert_eq!(utf16_slice(&units, 8180, 8200), case[3]);
            assert_eq!(
                utf16_slice(&units, units.len().saturating_sub(20), units.len()),
                case[4]
            );
        }
        for case in oracle["evaluations"].as_array().unwrap() {
            let mode = InjectionGuardMode::legacy(case[0].as_str().unwrap());
            let threshold = case[1].as_str().unwrap_or("high");
            let decision = evaluate_injection(&case[2], mode, threshold);
            assert_eq!(decision.blocked, case[3].as_bool().unwrap(), "{case}");
            assert_eq!(detections_json(&decision.detections), case[4], "{case}");
        }
    }

    #[test]
    fn content_filter_rules_match_like_the_legacy_filter() {
        let oracle = oracle();
        let config = crate::guardrails::legacy_content_filter(
            &json!({"enabled": true, "rules": oracle["rules"]}),
        );
        let rules = compile_rules(&config.rules);
        assert_eq!(
            rules
                .iter()
                .map(|rule| rule.id.as_str())
                .collect::<Vec<_>>(),
            vec!["kw", "word", "re", "uni", "far"]
        );
        for case in oracle["matching"].as_array().unwrap() {
            let request = case[0] == "request";
            let texts: Vec<String> = case[1]
                .as_array()
                .unwrap()
                .iter()
                .enumerate()
                .map(|(at, text)| match text {
                    Value::String(text) => text.clone(),
                    _ => {
                        let n = text["repeat"].as_u64().unwrap() as usize;
                        if n == 10006 {
                            format!("{}needle", "x".repeat(10000))
                        } else {
                            assert_eq!(at, 0);
                            "x".repeat(n)
                        }
                    }
                })
                .collect();
            let found: Vec<&str> = matching_rules(&texts, &rules, request)
                .iter()
                .map(|rule| rule.id.as_str())
                .collect();
            assert_eq!(json!(found), case[2], "{case}");
        }
        // The daemon walks object keys in sorted order; the texts are the same.
        for case in oracle["extracted"].as_array().unwrap() {
            let mut found = scan_texts(&case[0]);
            found.sort();
            let mut expected: Vec<String> = serde_json::from_value(case[1].clone()).unwrap();
            expected.sort();
            assert_eq!(found, expected, "{}", case[0]);
        }
    }
}
