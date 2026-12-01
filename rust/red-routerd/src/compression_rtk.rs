//! The `rtk` engine of the legacy built-in stacked pipeline, ported from
//! `open-sse/services/compression/engines/rtk/` (`applyRtkCompression`,
//! `processRtkText`, the command detector, the built-in filter packs and
//! their line filter, the repeated-line dedup and the priority-preserving
//! truncation).
//!
//! RTK compresses tool output: a shell tool result is matched to a command
//! (from the assistant tool call or the first lines of the output) and its
//! filter strips noise, keeps the lines that matter and caps the length,
//! always keeping severity lines (errors, failures, panics…). The detectors
//! and the 55 built-in filters are data (`rtk_tables.json`, exported from the
//! legacy modules in their loader order); their patterns are JavaScript
//! regular expressions run on `regress`. Not ported, and refused by the
//! cutover when configured: the opt-in renderers, line grouping, code-block
//! stripping and raw-output retention. Custom filter files (the legacy
//! `DATA_DIR/rtk/filters.*` and a project `.rtk/` directory) are not read:
//! they live on disk, outside the store the cutover imports. Pinned to
//! `rtk_oracle.json`, generated from the legacy modules.

use crate::compression_caveman::JsRegex;
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum RtkIntensity {
    #[default]
    Minimal,
    Standard,
    Aggressive,
}

impl RtkIntensity {
    pub(crate) fn parse(value: &str) -> Option<Self> {
        match value {
            "minimal" => Some(Self::Minimal),
            "standard" => Some(Self::Standard),
            "aggressive" => Some(Self::Aggressive),
            _ => None,
        }
    }
}

/// The merged legacy `RtkConfig`, as far as the ported stages read it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct RtkOptions {
    pub(crate) intensity: RtkIntensity,
    pub(crate) apply_to_tool_results: bool,
    pub(crate) apply_to_assistant_messages: bool,
    pub(crate) enabled_filters: Vec<String>,
    pub(crate) disabled_filters: Vec<String>,
    pub(crate) max_lines_per_result: usize,
    pub(crate) max_chars_per_result: usize,
    pub(crate) deduplicate_threshold: usize,
}

impl Default for RtkOptions {
    fn default() -> Self {
        Self {
            intensity: RtkIntensity::Minimal,
            apply_to_tool_results: true,
            apply_to_assistant_messages: false,
            enabled_filters: Vec::new(),
            disabled_filters: Vec::new(),
            max_lines_per_result: 120,
            max_chars_per_result: 12000,
            deduplicate_threshold: 3,
        }
    }
}

#[derive(Deserialize)]
struct Pattern {
    source: String,
    flags: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DetectorData {
    #[serde(rename = "type")]
    kind: String,
    command_patterns: Vec<Pattern>,
    content_patterns: Vec<Pattern>,
}

#[derive(Deserialize)]
struct ReplaceRule {
    pattern: String,
    replacement: String,
}

#[derive(Deserialize)]
struct MatchOutputRule {
    pattern: String,
    message: String,
    #[serde(default)]
    unless: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FilterData {
    id: String,
    command_types: Vec<String>,
    command_patterns: Vec<String>,
    match_patterns: Vec<String>,
    strip_patterns: Vec<String>,
    keep_patterns: Vec<String>,
    priority_patterns: Vec<String>,
    collapse_patterns: Vec<String>,
    strip_ansi: bool,
    replace: Vec<ReplaceRule>,
    match_output: Vec<MatchOutputRule>,
    truncate_line_at: usize,
    on_empty: String,
    filter_stderr: bool,
    deduplicate: bool,
    max_lines: usize,
    preserve_head: usize,
    preserve_tail: usize,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TablesData {
    command_prefixes: Vec<String>,
    detectors: Vec<DetectorData>,
    filters: Vec<FilterData>,
}

/// Tool call id to tool name and shell command.
type ToolLookup = HashMap<String, (String, Option<String>)>;

/// A match-output rule: its pattern, the pattern that cancels it, the message.
type MatchOutput = (JsRegex, Option<JsRegex>, String);

struct Detector {
    kind: String,
    command_patterns: Vec<JsRegex>,
    content_patterns: Vec<JsRegex>,
}

struct Filter {
    id: String,
    command_types: Vec<String>,
    command_patterns: Vec<JsRegex>,
    match_patterns: Vec<JsRegex>,
    strip: Vec<JsRegex>,
    keep: Vec<JsRegex>,
    priority: Vec<JsRegex>,
    /// The priority pattern strings, recompiled by the engine hard cap.
    priority_sources: Vec<String>,
    collapse: Vec<JsRegex>,
    strip_ansi: bool,
    replace: Vec<(JsRegex, String)>,
    match_output: Vec<MatchOutput>,
    truncate_line_at: usize,
    on_empty: String,
    filter_stderr: bool,
    deduplicate: bool,
    max_lines: usize,
    preserve_head: usize,
    preserve_tail: usize,
}

struct Tables {
    command_prefix: JsRegex,
    detectors: Vec<Detector>,
    filters: Vec<Filter>,
    severity: JsRegex,
    error_markers: JsRegex,
    shell_tool: JsRegex,
    ansi: JsRegex,
    stderr_prefix: JsRegex,
    dollar_prompt: JsRegex,
}

/// Legacy `cachedRegExp`: an invalid pattern is skipped.
fn compile_all(patterns: &[String], flags: &str) -> Vec<JsRegex> {
    patterns
        .iter()
        .filter_map(|pattern| JsRegex::new(pattern, flags).ok())
        .collect()
}

/// The shared severity vocabulary (`severityVocabulary.ts`).
const SEVERITY: &str = "error|failed|failure|exception|traceback|fail|ts\\d{4}|✖|panic|fatal|critical|severe|oomkilled|out of memory|denied|timeout|timed out|unreachable|refused|aborted|rollback|corrupt|deadlock";

fn tables() -> &'static Tables {
    static TABLES: OnceLock<Tables> = OnceLock::new();
    TABLES.get_or_init(|| {
        let data: TablesData =
            serde_json::from_str(include_str!("rtk_tables.json")).expect("rtk tables");
        let compile = |pattern: &Pattern| {
            JsRegex::new(&pattern.source, &pattern.flags).expect("legacy rtk detector")
        };
        Tables {
            command_prefix: JsRegex::new(
                &format!("^(?:{})\\b", data.command_prefixes.join("|")),
                "",
            )
            .expect("command prefixes"),
            detectors: data
                .detectors
                .iter()
                .map(|detector| Detector {
                    kind: detector.kind.clone(),
                    command_patterns: detector.command_patterns.iter().map(compile).collect(),
                    content_patterns: detector.content_patterns.iter().map(compile).collect(),
                })
                .collect(),
            filters: data
                .filters
                .into_iter()
                .map(|filter| Filter {
                    command_types: filter.command_types,
                    command_patterns: compile_all(&filter.command_patterns, "im"),
                    match_patterns: compile_all(&filter.match_patterns, "im"),
                    strip: compile_all(&filter.strip_patterns, "i"),
                    keep: compile_all(&filter.keep_patterns, "i"),
                    priority: compile_all(&filter.priority_patterns, "i"),
                    priority_sources: filter.priority_patterns,
                    collapse: compile_all(&filter.collapse_patterns, "i"),
                    strip_ansi: filter.strip_ansi,
                    replace: filter
                        .replace
                        .into_iter()
                        .filter_map(|rule| {
                            JsRegex::new(&rule.pattern, "g")
                                .ok()
                                .map(|regex| (regex, rule.replacement))
                        })
                        .collect(),
                    match_output: filter
                        .match_output
                        .into_iter()
                        .filter_map(|rule| {
                            let pattern = JsRegex::new(&rule.pattern, "im").ok()?;
                            let unless = rule
                                .unless
                                .and_then(|unless| JsRegex::new(&unless, "im").ok());
                            Some((pattern, unless, rule.message))
                        })
                        .collect(),
                    truncate_line_at: filter.truncate_line_at,
                    on_empty: filter.on_empty,
                    filter_stderr: filter.filter_stderr,
                    deduplicate: filter.deduplicate,
                    max_lines: filter.max_lines,
                    preserve_head: filter.preserve_head,
                    preserve_tail: filter.preserve_tail,
                    id: filter.id,
                })
                .collect(),
            severity: JsRegex::new(SEVERITY, "i").expect("severity"),
            error_markers: JsRegex::new(
                r"Error:|Exception:|Traceback \(most recent call last\):",
                "",
            )
            .expect("error markers"),
            shell_tool: JsRegex::new(
                r"\b(bash|shell|terminal|run_command|execute_command|exec|command)\b",
                "",
            )
            .expect("shell tools"),
            ansi: JsRegex::new(r"\u001b\[[0-?]*[ -/]*[@-~]", "g").expect("ansi"),
            stderr_prefix: JsRegex::new(r"^\s*(?:stderr|err)\s*(?:\||:)\s*", "i")
                .expect("stderr prefix"),
            dollar_prompt: JsRegex::new(r"^\$\s+", "").expect("prompt"),
        }
    })
}

/// A JavaScript `\s` character.
fn js_space(c: char) -> bool {
    (c.is_whitespace() && c != '\u{85}') || c == '\u{feff}'
}

fn js_trim(text: &str) -> &str {
    text.trim_matches(js_space)
}

fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// `text.split(/\r?\n/)`.
fn split_lines(text: &str) -> Vec<String> {
    text.split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line).to_owned())
        .collect()
}

/// Legacy `lastCommandSegment`: the last top-level `&&`, `||` or `;`
/// segment, outside quotes and subshells.
pub(crate) fn last_command_segment(command: &str) -> String {
    if command.is_empty() {
        return String::new();
    }
    let chars: Vec<(usize, char)> = command.char_indices().collect();
    let next_is = |index: usize, c: char| chars.get(index + 1).is_some_and(|(_, next)| *next == c);
    let mut segments: Vec<&str> = Vec::new();
    let mut current = 0;
    let (mut depth, mut single, mut double, mut backtick) = (0_usize, false, false, false);
    let mut index = 0;
    while index < chars.len() {
        let (at, c) = chars[index];
        if single {
            if c == '\'' {
                single = false;
            }
        } else if backtick {
            if c == '`' {
                backtick = false;
            }
        } else if double {
            if c == '"' {
                double = false;
            }
            if c == '$' && next_is(index, '(') {
                depth += 1;
                index += 1;
            }
        } else if depth > 0 {
            if c == '(' {
                depth += 1;
            } else if c == ')' {
                depth -= 1;
            }
        } else if c == '\'' {
            single = true;
        } else if c == '"' {
            double = true;
        } else if c == '`' {
            backtick = true;
        } else if c == '$' && next_is(index, '(') {
            depth += 1;
            index += 1;
        } else if c == '(' {
            depth += 1;
        } else if (c == '&' && next_is(index, '&')) || (c == '|' && next_is(index, '|')) {
            segments.push(&command[current..at]);
            index += 1;
            current = at + 2;
        } else if c == ';' {
            segments.push(&command[current..at]);
            current = at + 1;
        }
        index += 1;
    }
    segments.push(&command[current.min(command.len())..]);
    if segments.len() == 1 {
        return command.to_owned();
    }
    segments
        .iter()
        .rev()
        .map(|segment| js_trim(segment))
        .find(|segment| !segment.is_empty())
        .unwrap_or(command)
        .to_owned()
}

/// Legacy `detectCommandFromText`: a known command on one of the first
/// four lines, a leading `$ ` prompt removed.
fn command_from_text(text: &str) -> Option<String> {
    let tables = tables();
    for line in split_lines(text).iter().take(4) {
        let trimmed = tables.dollar_prompt.replace(js_trim(line), "");
        if trimmed.is_empty() {
            continue;
        }
        if tables.command_prefix.test(&trimmed) {
            return Some(last_command_segment(&trimmed));
        }
    }
    None
}

/// Legacy `detectCommandType`: the output type with the best confidence and
/// the command it ran.
pub(crate) fn detect(text: &str, command: Option<&str>) -> (String, Option<String>) {
    let given = command.map(js_trim).filter(|command| !command.is_empty());
    let raw = match given {
        Some(command) => command.to_owned(),
        None => command_from_text(text).unwrap_or_default(),
    };
    let detected = Some(last_command_segment(&raw)).filter(|command| !command.is_empty());
    let mut best: Option<(&str, f64)> = None;
    for detector in &tables().detectors {
        let command_matched = detected.as_deref().is_some_and(|command| {
            detector
                .command_patterns
                .iter()
                .any(|pattern| pattern.test(command))
        });
        let content = detector
            .content_patterns
            .iter()
            .filter(|pattern| pattern.test(text))
            .count();
        if !command_matched && content == 0 {
            continue;
        }
        let confidence = f64::min(
            1.0,
            if command_matched { 0.55 } else { 0.0 } + content as f64 * 0.25,
        );
        if best.is_none_or(|(_, best)| confidence > best) {
            best = Some((&detector.kind, confidence));
        }
    }
    (
        best.map_or("unknown", |(kind, _)| kind).to_owned(),
        detected,
    )
}

/// Legacy `matchRtkFilter` over the built-in filters.
fn match_filter(text: &str, command: Option<&str>) -> Option<&'static Filter> {
    let (kind, detected) = detect(text, command);
    let detected = detected
        .or_else(|| command.map(str::to_owned))
        .unwrap_or_default();
    let filters = &tables().filters;
    filters
        .iter()
        .find(|filter| filter.command_types.contains(&kind))
        .or_else(|| {
            (!detected.is_empty())
                .then(|| {
                    filters.iter().find(|filter| {
                        filter
                            .command_patterns
                            .iter()
                            .any(|pattern| pattern.test(&detected))
                    })
                })
                .flatten()
        })
        .or_else(|| {
            filters.iter().find(|filter| {
                filter
                    .match_patterns
                    .iter()
                    .any(|pattern| pattern.test(text))
            })
        })
        .or_else(|| {
            filters.iter().find(|filter| {
                filter
                    .command_types
                    .iter()
                    .any(|kind| kind == "generic-output")
            })
        })
}

/// Legacy `deduplicateRepeatedLines`.
fn dedup_lines(text: &str, threshold: usize) -> (String, usize) {
    let threshold = threshold.max(2);
    let lines = split_lines(text);
    let mut output: Vec<String> = Vec::new();
    let mut collapsed = 0;
    let mut index = 0;
    while index < lines.len() {
        let line = &lines[index];
        let mut run = 1;
        while index + run < lines.len() && lines[index + run] == *line {
            run += 1;
        }
        if !js_trim(line).is_empty() && run >= threshold {
            output.push(line.clone());
            output.push(format!("[line repeated {}x]", run - 1));
            output.push(format!("[rtk:dropped {} repeated lines]", run - 1));
            collapsed += run - 1;
            index += run;
            continue;
        }
        output.push(line.clone());
        index += 1;
    }
    (output.join("\n"), collapsed)
}

fn utf16_slice(text: &str, start: usize, end: usize) -> String {
    let units: Vec<u16> = text.encode_utf16().collect();
    let end = end.min(units.len());
    String::from_utf16_lossy(&units[start.min(end)..end])
}

struct Truncate<'p> {
    max_lines: usize,
    max_chars: usize,
    head: usize,
    tail: usize,
    priority: &'p [&'p JsRegex],
}

/// Legacy `smartTruncate`: the head, the priority lines and the tail, then a
/// character budget that reserves room for the priority lines.
fn smart_truncate(text: &str, options: &Truncate<'_>) -> Option<String> {
    let lines = split_lines(text);
    let over_lines = options.max_lines > 0 && lines.len() > options.max_lines;
    let over_chars = options.max_chars > 0 && utf16_len(text) > options.max_chars;
    if !over_lines && !over_chars {
        return None;
    }
    let priority_lines: Vec<&String> = lines
        .iter()
        .filter(|line| options.priority.iter().any(|pattern| pattern.test(line)))
        .collect();
    let head: Vec<&String> = lines.iter().take(options.head).collect();
    let tail_len = options.tail.min(lines.len());
    let tail_start = lines.len() - tail_len;
    let mut selected: Vec<&String> = head.clone();
    for line in priority_lines {
        if !selected.contains(&line) {
            selected.push(line);
        }
    }
    for (offset, line) in lines[tail_start..].iter().enumerate() {
        if tail_start + offset >= options.head && !selected.contains(&line) {
            selected.push(line);
        }
    }
    let dropped = lines.len().saturating_sub(selected.len());
    let mut parts: Vec<String> = selected[..head.len()]
        .iter()
        .map(|line| (*line).clone())
        .collect();
    parts.push(format!("[rtk:truncated {dropped} lines]"));
    parts.extend(selected[head.len()..].iter().map(|line| (*line).clone()));
    let mut result = parts.join("\n");
    let max_chars = options.max_chars;
    if max_chars > 0 && utf16_len(&result) > max_chars {
        let marker = "\n[rtk:truncated by chars]\n";
        let marker_len = utf16_len(marker);
        let budget = max_chars.saturating_sub(marker_len);
        if budget == 0 {
            return Some(utf16_slice(marker, 0, max_chars));
        }
        let result_lines = split_lines(&result);
        let mut ranked: Vec<(&JsRegex, usize)> = Vec::new();
        for pattern in options.priority {
            let hits = result_lines
                .iter()
                .filter(|line| pattern.test(line))
                .count();
            if hits > 0 && hits * 2 <= result_lines.len() {
                ranked.push((pattern, hits));
            }
        }
        ranked.sort_by_key(|(_, hits)| *hits);
        let forced_cap = budget / 2;
        let mut seen: Vec<&String> = Vec::new();
        let mut forced: Vec<&String> = Vec::new();
        let mut forced_len = 0;
        for (pattern, _) in &ranked {
            for line in &result_lines {
                if seen.contains(&line) || !pattern.test(line) {
                    continue;
                }
                let cost = utf16_len(line) + 1;
                if cost > forced_cap.saturating_sub(forced_len) {
                    continue;
                }
                seen.push(line);
                forced.push(line);
                forced_len += cost;
            }
        }
        let rest = budget.saturating_sub(forced_len);
        let head_chars = (rest as f64 * 0.55).ceil() as usize;
        let tail_chars = rest.saturating_sub(head_chars);
        let total = utf16_len(&result);
        let head_text = if rest > 0 {
            utf16_slice(&result, 0, head_chars)
        } else {
            String::new()
        };
        let tail_text = if tail_chars > 0 {
            utf16_slice(&result, total.saturating_sub(tail_chars), total)
        } else {
            String::new()
        };
        let forced_text = forced
            .iter()
            .filter(|line| !head_text.contains(line.as_str()) && !tail_text.contains(line.as_str()))
            .map(|line| line.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        result = format!(
            "{head_text}{marker}{}{tail_text}",
            if forced_text.is_empty() {
                String::new()
            } else {
                format!("{forced_text}\n")
            }
        );
        if utf16_len(&result) > max_chars {
            result = utf16_slice(&result, 0, max_chars);
        }
    }
    Some(result)
}

/// Legacy `truncateUnicodeSafe`.
fn truncate_line(line: &str, max: usize) -> String {
    let chars: Vec<char> = line.chars().collect();
    if max == 0 || chars.len() <= max {
        return line.to_owned();
    }
    if max <= 3 {
        return chars[..max].iter().collect();
    }
    format!("{}...", chars[..max - 3].iter().collect::<String>())
}

/// Legacy `applyLineFilter` for a built-in (JSON) filter.
fn line_filter(text: &str, filter: &Filter, max_lines: usize, rules: &mut Vec<String>) -> String {
    let tables = tables();
    let mut lines = split_lines(text);
    let original = lines.len();
    let id = &filter.id;
    if filter.strip_ansi {
        let stripped: Vec<String> = lines
            .iter()
            .map(|line| tables.ansi.replace(line, ""))
            .collect();
        if stripped != lines {
            rules.push(format!("{id}:strip-ansi"));
        }
        lines = stripped;
    }
    if filter.filter_stderr {
        let normalized: Vec<String> = lines
            .iter()
            .map(|line| tables.stderr_prefix.replace(line, ""))
            .collect();
        if normalized != lines {
            rules.push(format!("{id}:filter-stderr"));
        }
        lines = normalized;
    }
    for (pattern, replacement) in &filter.replace {
        let replaced: Vec<String> = lines
            .iter()
            .map(|line| pattern.replace(line, replacement))
            .collect();
        if replaced != lines {
            rules.push(format!("{id}:replace"));
        }
        lines = replaced;
    }
    if !filter.match_output.is_empty() {
        let blob = lines.join("\n");
        for (pattern, unless, message) in &filter.match_output {
            if !pattern.test(&blob) || unless.as_ref().is_some_and(|unless| unless.test(&blob)) {
                continue;
            }
            rules.push(format!("{id}:match-output"));
            return message.clone();
        }
    }
    if !filter.strip.is_empty() {
        lines.retain(|line| !filter.strip.iter().any(|pattern| pattern.test(line)));
        if lines.len() != original {
            rules.push(format!("{id}:strip"));
        }
    }
    if !filter.keep.is_empty() {
        let kept: Vec<String> = lines
            .iter()
            .filter(|line| {
                filter.keep.iter().any(|pattern| pattern.test(line)) || tables.severity.test(line)
            })
            .cloned()
            .collect();
        if !kept.is_empty() {
            lines = kept;
            rules.push(format!("{id}:keep"));
        }
    }
    if !filter.collapse.is_empty() {
        let mut seen: Vec<String> = Vec::new();
        lines.retain(|line| {
            if !filter.collapse.iter().any(|pattern| pattern.test(line)) {
                return true;
            }
            let key = js_trim(line).to_owned();
            if seen.contains(&key) {
                return false;
            }
            seen.push(key);
            true
        });
        rules.push(format!("{id}:collapse"));
    }
    if filter.truncate_line_at > 0 {
        let truncated: Vec<String> = lines
            .iter()
            .map(|line| truncate_line(line, filter.truncate_line_at))
            .collect();
        if truncated != lines {
            lines = truncated;
            rules.push(format!("{id}:truncate-line"));
        }
    }
    if filter.deduplicate {
        let (deduped, collapsed) = dedup_lines(&lines.join("\n"), 3);
        if collapsed > 0 {
            lines = split_lines(&deduped);
            rules.push(format!("{id}:deduplicate"));
        }
    }
    let joined = lines.join("\n");
    let priority: Vec<&JsRegex> = filter.priority.iter().collect();
    let truncated = smart_truncate(
        &joined,
        &Truncate {
            max_lines,
            max_chars: 0,
            head: filter.preserve_head,
            tail: filter.preserve_tail,
            priority: &priority,
        },
    );
    if truncated.is_some() {
        rules.push(format!("{id}:truncate"));
    }
    let output = truncated.unwrap_or(joined);
    if js_trim(&output).is_empty() && !filter.on_empty.is_empty() {
        filter.on_empty.clone()
    } else {
        output
    }
}

/// Legacy `effectiveMaxLines`.
fn effective_max_lines(base: usize, intensity: RtkIntensity) -> usize {
    let factor = match intensity {
        RtkIntensity::Aggressive => 0.5,
        RtkIntensity::Minimal => 1.5,
        RtkIntensity::Standard => 1.0,
    };
    ((base as f64 * factor + 0.5).floor() as usize).max(1)
}

/// What `processRtkText` did to one text.
pub(crate) struct TextResult {
    pub(crate) text: String,
    pub(crate) compressed: bool,
    pub(crate) rules: Vec<String>,
}

fn collect(result: &TextResult, rules: &mut Vec<String>) {
    for rule in &result.rules {
        push_unique(rules, rule.clone());
    }
}

fn push_unique(rules: &mut Vec<String>, rule: String) {
    if !rules.contains(&rule) {
        rules.push(rule);
    }
}

/// Legacy `processRtkText`.
pub(crate) fn process_text(
    text: &str,
    command: Option<&str>,
    options: &RtkOptions,
    skip_filters: bool,
) -> TextResult {
    let tables = tables();
    let estimate = |text: &str| crate::compression_stats::estimate_tokens(&Value::from(text));
    let original_tokens = estimate(text);
    let mut rules: Vec<String> = Vec::new();
    let mut result = text.to_owned();
    let (kind, detected) = detect(text, command);
    let document_like = kind == "unknown" && detected.is_none() && !tables.error_markers.test(text);
    let mut filter_priority: Vec<String> = Vec::new();
    if !skip_filters && !document_like {
        // The legacy matches with the detected command.
        if let Some(filter) = match_filter(text, detected.as_deref()) {
            if !options.disabled_filters.contains(&filter.id)
                && (options.enabled_filters.is_empty()
                    || options.enabled_filters.contains(&filter.id))
            {
                let base = if filter.max_lines > 0 {
                    filter.max_lines
                } else {
                    options.max_lines_per_result
                };
                let mut applied = Vec::new();
                result = line_filter(
                    &result,
                    filter,
                    effective_max_lines(base, options.intensity),
                    &mut applied,
                );
                for rule in applied {
                    push_unique(&mut rules, rule);
                }
                filter_priority = filter.priority_sources.clone();
            }
        }
    }
    if !skip_filters {
        let (deduped, collapsed) = dedup_lines(&result, options.deduplicate_threshold);
        if collapsed > 0 {
            result = deduped;
            push_unique(&mut rules, "rtk:dedup".to_owned());
        }
    }
    if !document_like {
        let compiled = compile_all(&filter_priority, "i");
        let mut priority: Vec<&JsRegex> = vec![&tables.severity];
        priority.extend(compiled.iter());
        let edge = if options.intensity == RtkIntensity::Aggressive {
            16
        } else {
            24
        };
        if let Some(truncated) = smart_truncate(
            &result,
            &Truncate {
                max_lines: effective_max_lines(options.max_lines_per_result, options.intensity),
                max_chars: options.max_chars_per_result,
                head: edge,
                tail: edge,
                priority: &priority,
            },
        ) {
            result = truncated;
            push_unique(&mut rules, "rtk:truncate".to_owned());
        }
    }
    let compressed = estimate(&result) < original_tokens;
    TextResult {
        text: result,
        compressed,
        rules,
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

fn cache_marked(part: &Value) -> bool {
    part.get("cache_control")
        .is_some_and(|marker| !marker.is_null())
}

fn tool_result(part: &Value) -> bool {
    part.get("type").and_then(Value::as_str) == Some("tool_result")
}

/// The command and whether filters are skipped for a tool result (legacy
/// `resolveToolMeta`): an unknown call runs filters with text detection, a
/// non-shell tool skips them.
fn tool_meta(id: Option<&str>, lookup: &ToolLookup) -> (Option<String>, bool) {
    match id.and_then(|id| lookup.get(id)) {
        None => (None, false),
        Some((name, command)) if tables().shell_tool.test(&name.to_lowercase()) => {
            (command.clone(), false)
        }
        Some(_) => (None, true),
    }
}

fn command_of(arguments: &Value) -> Option<String> {
    arguments
        .get("command")
        .and_then(Value::as_str)
        .or_else(|| arguments.get("cmd").and_then(Value::as_str))
        .map(str::to_owned)
}

/// The tool calls of the assistant messages (OpenAI `tool_calls` and
/// Anthropic `tool_use` blocks): id to tool name and shell command.
fn tool_lookup(messages: &[Value]) -> ToolLookup {
    let mut lookup = HashMap::new();
    for message in messages {
        if message.get("role").and_then(Value::as_str) != Some("assistant") {
            continue;
        }
        for call in message
            .get("tool_calls")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let Some(id) = call.get("id").and_then(Value::as_str) else {
                continue;
            };
            let Some(function) = call.get("function").filter(|function| function.is_object())
            else {
                continue;
            };
            let name = function
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let command = function
                .get("arguments")
                .and_then(Value::as_str)
                .and_then(|arguments| serde_json::from_str::<Value>(arguments).ok())
                .and_then(|arguments| command_of(&arguments));
            lookup.insert(id.to_owned(), (name.to_owned(), command));
        }
        for part in message
            .get("content")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if part.get("type").and_then(Value::as_str) != Some("tool_use") {
                continue;
            }
            let Some(id) = part.get("id").and_then(Value::as_str) else {
                continue;
            };
            let name = part.get("name").and_then(Value::as_str).unwrap_or_default();
            let command = part
                .get("input")
                .filter(|input| input.is_object())
                .and_then(command_of);
            lookup.insert(id.to_owned(), (name.to_owned(), command));
        }
    }
    lookup
}

/// The result of an rtk run on a body.
pub(crate) struct RtkResult {
    pub(crate) body: Value,
    pub(crate) compressed: bool,
    pub(crate) original_tokens: i64,
    pub(crate) compressed_tokens: i64,
    pub(crate) rules: Vec<String>,
}

/// Legacy `applyRtkCompression` on a `messages[]` body; `None` when no
/// message changed (the legacy returns no stats then).
pub(crate) fn compress(body: &Value, options: &RtkOptions) -> Option<RtkResult> {
    let messages = body.get("messages").and_then(Value::as_array)?;
    if messages.is_empty() {
        return None;
    }
    let lookup = tool_lookup(messages);
    let mut rules: Vec<String> = Vec::new();
    let mut changed = false;
    let mut out = Vec::with_capacity(messages.len());
    for message in messages {
        let role = message.get("role").and_then(Value::as_str);
        let content = message.get("content");
        let has_tool_results = content
            .and_then(Value::as_array)
            .is_some_and(|parts| parts.iter().any(tool_result));
        let eligible = (options.apply_to_tool_results && has_tool_results)
            || (role == Some("tool") && options.apply_to_tool_results)
            || (role == Some("assistant") && options.apply_to_assistant_messages);
        if !eligible {
            out.push(message.clone());
            continue;
        }
        if has_tool_results {
            // Legacy `processToolResultBlocks`: only the inner text changes; a
            // block (or text sub-block) with `cache_control` is kept as it is.
            let parts = content
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let mut compressed = false;
            let next: Vec<Value> = parts
                .iter()
                .map(|part| {
                    if !tool_result(part) || cache_marked(part) {
                        return part.clone();
                    }
                    let id = part.get("tool_use_id").and_then(Value::as_str);
                    let (command, skip) = tool_meta(id, &lookup);
                    match part.get("content") {
                        Some(Value::String(inner)) if !inner.is_empty() => {
                            let result = process_text(inner, command.as_deref(), options, skip);
                            collect(&result, &mut rules);
                            if !result.compressed {
                                return part.clone();
                            }
                            compressed = true;
                            let mut part = part.clone();
                            part["content"] = Value::from(result.text);
                            part
                        }
                        Some(Value::Array(inner)) => {
                            let mut block_changed = false;
                            let inner: Vec<Value> = inner
                                .iter()
                                .map(|sub| {
                                    let text =
                                        sub.get("text").and_then(Value::as_str).unwrap_or_default();
                                    if !text_block(sub) || text.is_empty() || cache_marked(sub) {
                                        return sub.clone();
                                    }
                                    let result =
                                        process_text(text, command.as_deref(), options, skip);
                                    collect(&result, &mut rules);
                                    if !result.compressed {
                                        return sub.clone();
                                    }
                                    block_changed = true;
                                    let mut sub = sub.clone();
                                    sub["text"] = Value::from(result.text);
                                    sub
                                })
                                .collect();
                            if !block_changed {
                                return part.clone();
                            }
                            compressed = true;
                            let mut part = part.clone();
                            part["content"] = Value::Array(inner);
                            part
                        }
                        _ => part.clone(),
                    }
                })
                .collect();
            if compressed {
                changed = true;
                let mut message = message.clone();
                message["content"] = Value::Array(next);
                out.push(message);
            } else {
                out.push(message.clone());
            }
            continue;
        }
        let (command, skip) = if role == Some("tool") {
            tool_meta(message.get("tool_call_id").and_then(Value::as_str), &lookup)
        } else {
            (None, false)
        };
        // Legacy `processRtkContent`.
        let next = match content {
            Some(Value::String(text)) if !text.is_empty() => {
                let result = process_text(text, command.as_deref(), options, skip);
                collect(&result, &mut rules);
                result.compressed.then(|| Value::from(result.text))
            }
            Some(Value::Array(parts)) => {
                let mut compressed = false;
                let next: Vec<Value> = parts
                    .iter()
                    .map(|part| {
                        let text = part.get("text").and_then(Value::as_str).unwrap_or_default();
                        if !text_block(part) || text.is_empty() {
                            return part.clone();
                        }
                        let result = process_text(text, command.as_deref(), options, skip);
                        collect(&result, &mut rules);
                        if !result.compressed {
                            return part.clone();
                        }
                        compressed = true;
                        let mut part = part.clone();
                        part["text"] = Value::from(result.text);
                        part
                    })
                    .collect();
                compressed.then_some(Value::Array(next))
            }
            _ => None,
        };
        match next {
            Some(content) => {
                changed = true;
                let mut message = message.clone();
                message["content"] = content;
                out.push(message);
            }
            None => out.push(message.clone()),
        }
    }
    if !changed {
        return None;
    }
    let mut compressed_body = body.clone();
    compressed_body["messages"] = Value::Array(out);
    let original_tokens = crate::compression_stats::estimate_tokens(body);
    let compressed_tokens = crate::compression_stats::estimate_tokens(&compressed_body);
    Some(RtkResult {
        body: compressed_body,
        compressed: compressed_tokens < original_tokens,
        original_tokens,
        compressed_tokens,
        rules,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn oracle() -> Value {
        serde_json::from_str(include_str!("rtk_oracle.json")).unwrap()
    }

    fn options(config: &Value) -> RtkOptions {
        let defaults = RtkOptions::default();
        let strings = |key: &str| -> Vec<String> {
            config[key]
                .as_array()
                .map(|items| {
                    items
                        .iter()
                        .map(|item| item.as_str().unwrap().to_owned())
                        .collect()
                })
                .unwrap_or_default()
        };
        let number = |key: &str, default: usize| {
            config[key].as_u64().map_or(default, |value| value as usize)
        };
        RtkOptions {
            intensity: config["intensity"]
                .as_str()
                .and_then(RtkIntensity::parse)
                .unwrap_or_default(),
            apply_to_tool_results: config["applyToToolResults"] != false,
            apply_to_assistant_messages: config["applyToAssistantMessages"] == true,
            enabled_filters: strings("enabledFilters"),
            disabled_filters: strings("disabledFilters"),
            max_lines_per_result: number("maxLinesPerResult", defaults.max_lines_per_result),
            max_chars_per_result: number("maxCharsPerResult", defaults.max_chars_per_result),
            deduplicate_threshold: number("deduplicateThreshold", defaults.deduplicate_threshold),
        }
    }

    #[test]
    fn commands_are_detected_and_split_like_the_legacy_detector() {
        let oracle = oracle();
        for case in oracle["splitCases"].as_array().unwrap() {
            assert_eq!(
                last_command_segment(case["command"].as_str().unwrap()),
                case["last"].as_str().unwrap(),
                "{case}"
            );
        }
        let texts = oracle["texts"].as_array().unwrap();
        for (number, case) in oracle["detectCases"].as_array().unwrap().iter().enumerate() {
            let text = texts[case["text"].as_u64().unwrap() as usize]
                .as_str()
                .unwrap();
            let (kind, detected) = detect(text, case["command"].as_str());
            assert_eq!(kind, case["type"].as_str().unwrap(), "case {number}");
            assert_eq!(
                detected.as_deref(),
                case["detected"].as_str(),
                "case {number}"
            );
        }
    }

    #[test]
    fn tool_output_is_compressed_like_the_legacy_engine() {
        let oracle = oracle();
        let texts = oracle["texts"].as_array().unwrap();
        for (number, case) in oracle["textCases"].as_array().unwrap().iter().enumerate() {
            let text = texts[case["text"].as_u64().unwrap() as usize]
                .as_str()
                .unwrap();
            let result = process_text(
                text,
                case["command"].as_str(),
                &options(&case["config"]),
                case["skipFilters"] == true,
            );
            let expected = case["out"].as_str().unwrap_or(text);
            assert_eq!(result.text, expected, "case {number}");
            assert_eq!(
                Value::from(result.compressed),
                case["compressed"],
                "case {number}"
            );
            assert_eq!(Value::from(result.rules), case["rules"], "case {number}");
        }
        let bodies = oracle["bodies"].as_array().unwrap();
        for (number, case) in oracle["bodyCases"].as_array().unwrap().iter().enumerate() {
            let body = &bodies[case["body"].as_u64().unwrap() as usize];
            // The Responses body goes through the plan's body adaptation.
            let Some(adapted) = crate::compression_body::adapt(body)
                .map(|adapted| adapted.body.clone())
                .or_else(|| body.get("messages").map(|_| body.clone()))
            else {
                continue;
            };
            let result = compress(&adapted, &options(&case["config"]));
            match (&result, &case["stats"]) {
                (None, Value::Null) => {}
                (Some(result), stats) => {
                    assert_eq!(
                        Value::from(result.original_tokens),
                        stats["originalTokens"],
                        "case {number}"
                    );
                    assert_eq!(
                        Value::from(result.compressed_tokens),
                        stats["compressedTokens"],
                        "case {number}"
                    );
                    assert_eq!(
                        Value::from(result.rules.clone()),
                        stats["rules"],
                        "case {number}"
                    );
                    assert_eq!(
                        Value::from(result.compressed),
                        case["compressed"],
                        "case {number}"
                    );
                    if body.get("messages").is_some() {
                        assert_eq!(result.body, case["out"], "case {number}");
                    }
                }
                (None, stats) => panic!("case {number}: expected {stats}"),
            }
        }
    }
}
