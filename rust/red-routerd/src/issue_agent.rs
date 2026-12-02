//! The Issue Agent's recorded triage (legacy
//! `src/lib/issueAgent/{recordedTriage,githubExport,execution}.ts`) and the
//! request schemas of `/api/issue-agent/runs` and `/api/v1/issues/report`,
//! pinned to `issue_agent_oracle.json`.
//!
//! A run is derived from a GitHub issue or pull request URL and recorded
//! context only (never fetched): the run id hashes the issue, the context
//! is normalized, redacted and classified by intent, and a non-dry run asks
//! the chat completions route for a triage answer with the legacy prompt,
//! model and timeout resolution.
use regex::Regex;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::sync::LazyLock;
use std::time::Duration;

static GITHUB_ISSUE_URL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^https://(?:[^@/\s]+@)?github\.com/([^/\s]+)/([^/\s]+)/(?:issues|pull)/([0-9]+)(?:[/?#].*)?$")
        .expect("static pattern")
});
static URL_CREDENTIALS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^https://[^@/\s]+@github\.com/").expect("static pattern"));
static BUGFIX: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?-u:\b)(?:bug|fix|failing|regression|broken|patch)(?-u:\b)")
        .expect("static pattern")
});
static REVIEW: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?-u:\b)(?:review|pr|pull request|approve|merge)(?-u:\b)").expect("static pattern")
});
static QUESTION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?-u:\b)(?:question|why|how|what|help)(?-u:\b)").expect("static pattern")
});
static BOT_AUTHOR: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\[bot\]$").expect("static pattern"));

/// Legacy `RECORDED_TRIAGE_STEPS`.
const STEPS: [&str; 4] = [
    "load-recorded-github-context",
    "classify-mention-intent",
    "draft-safe-response-plan",
    "emit-audit-record",
];
const SYSTEM_PROMPT: &str = "You are the RedRouter Issue Agent. Analyze only the recorded GitHub context and produce a concise, actionable triage response. Do not claim to have accessed external state.";
const DEFAULT_MODEL: &str = "auto/quality";
const DEFAULT_TIMEOUT_MS: u64 = 60_000;
const MAX_TIMEOUT_MS: u64 = 120_000;

/// JavaScript whitespace for `trim` and `\s`.
fn js_space(c: char) -> bool {
    (c.is_whitespace() && c != '\u{85}') || c == '\u{feff}'
}

/// The first `max` UTF-16 units of a string (legacy `slice(0, max)`).
fn utf16_prefix(text: &str, max: usize) -> String {
    let mut units = 0;
    let mut out = String::new();
    for c in text.chars() {
        units += c.len_utf16();
        if units > max {
            break;
        }
        out.push(c);
    }
    out
}

/// Legacy `normalizeText`: trimmed, whitespace runs folded, capped.
fn normalize_text(value: Option<&Value>, max: usize) -> String {
    let Some(Value::String(text)) = value else {
        return String::new();
    };
    let mut folded = String::new();
    let mut space = false;
    for c in text.trim_matches(js_space).chars() {
        if js_space(c) {
            space = true;
        } else {
            if space {
                folded.push(' ');
                space = false;
            }
            folded.push(c);
        }
    }
    utf16_prefix(&folded, max)
}

fn classify_intent(text: &str) -> &'static str {
    let lower = text.to_lowercase();
    if BUGFIX.is_match(&lower) {
        "bugfix"
    } else if REVIEW.is_match(&lower) {
        "review"
    } else if QUESTION.is_match(&lower) {
        "question"
    } else {
        "unknown"
    }
}

/// Legacy `summarizeContext`.
fn summarize_context(input: Option<&Value>) -> Result<Value, String> {
    let empty = Vec::new();
    let comments: Vec<&Value> = input
        .and_then(|input| input.get("comments"))
        .and_then(Value::as_array)
        .unwrap_or(&empty)
        .iter()
        .take(50)
        .collect();
    if comments.iter().any(|comment| comment.is_null()) {
        return Err("Cannot read properties of null (reading 'body')".to_owned());
    }
    let title = normalize_text(input.and_then(|input| input.get("title")), 160);
    let body = normalize_text(input.and_then(|input| input.get("body")), 400);
    let mut parts: Vec<String> = Vec::new();
    for part in [title.clone(), body] {
        if !part.is_empty() {
            parts.push(part);
        }
    }
    for comment in &comments {
        let text = normalize_text(comment.get("body"), 200);
        if !text.is_empty() {
            parts.push(text);
        }
    }
    let digest = crate::log_redaction::redact_secrets(&parts.join("\n")).into_owned();
    let bots = comments
        .iter()
        .filter(|comment| comment.get("isBot") == Some(&Value::Bool(true)))
        .count();
    Ok(json!({
        "issueTitle": if title.is_empty() { Value::Null } else { json!(title) },
        "commentCount": comments.len(),
        "humanCommentCount": comments.len() - bots,
        "botCommentCount": bots,
        "intent": classify_intent(&digest),
        "redactedDigestSource": utf16_prefix(&digest, 1200),
    }))
}

/// Legacy `createRecordedTriageRun`.
pub(crate) fn triage_run(
    issue_url: Option<&Value>,
    dry_run: Option<&Value>,
    context: Option<&Value>,
) -> Result<Value, String> {
    let url = issue_url
        .and_then(Value::as_str)
        .map(|url| url.trim_matches(js_space))
        .unwrap_or_default();
    let captures = GITHUB_ISSUE_URL
        .captures(url)
        .ok_or_else(|| "Expected a GitHub issue or pull request URL".to_owned())?;
    let repository = format!("{}/{}", &captures[1], &captures[2]);
    let number: u64 = captures[3]
        .parse()
        .map_err(|_| "Expected a GitHub issue or pull request URL".to_owned())?;
    let digest = hex::encode(Sha256::digest(format!("{repository}#{number}").as_bytes()));
    Ok(json!({
        "accepted": true,
        "mode": "recorded-triage",
        "runner": "deterministic-recorded-triage",
        "runId": format!("issue-agent-recorded-triage-{}", &digest[..16]),
        "issueUrl": URL_CREDENTIALS.replace(url, "https://[REDACTED]@github.com/"),
        "repository": repository,
        "issueNumber": number,
        "dryRun": dry_run != Some(&Value::Bool(false)),
        "context": summarize_context(context)?,
        "steps": STEPS,
    }))
}

fn non_empty(value: Option<&Value>) -> Option<&str> {
    value
        .and_then(Value::as_str)
        .filter(|text| !text.trim_matches(js_space).is_empty())
}

fn normalize_comment(value: &Value) -> Value {
    let user = value.get("user").filter(|user| user.is_object());
    let author = non_empty(value.get("author"))
        .or_else(|| non_empty(value.get("user_login")))
        .or_else(|| non_empty(user.and_then(|user| user.get("login"))));
    let body = non_empty(value.get("body")).unwrap_or_default();
    let bot = match value.get("isBot") {
        Some(Value::Bool(flag)) => *flag,
        _ => {
            non_empty(user.and_then(|user| user.get("type")))
                .is_some_and(|kind| kind.to_lowercase() == "bot")
                || BOT_AUTHOR.is_match(author.unwrap_or_default())
        }
    };
    let mut comment = Map::new();
    if let Some(author) = author {
        comment.insert("author".to_owned(), json!(author));
    }
    comment.insert("body".to_owned(), json!(body));
    comment.insert("isBot".to_owned(), json!(bot));
    Value::Object(comment)
}

/// Legacy `normalizeGitHubIssueExport`: the issue URL and recorded context
/// of an exported issue or pull request.
pub(crate) fn normalize_export(value: &Value) -> Result<(String, Value), String> {
    let record = |value: Option<&Value>| value.filter(|value| value.is_object()).cloned();
    let root = record(Some(value)).unwrap_or_else(|| json!({}));
    let nested = ["issue", "pull_request", "pr"]
        .iter()
        .find_map(|key| root.get(*key).filter(|value| !value.is_null()));
    let issue = match nested {
        Some(nested) => record(Some(nested)).unwrap_or_else(|| json!({})),
        None => root.clone(),
    };
    let url = non_empty(issue.get("html_url"))
        .or_else(|| non_empty(issue.get("url")))
        .or_else(|| non_empty(root.get("html_url")))
        .or_else(|| non_empty(root.get("url")))
        .ok_or_else(|| "Recorded GitHub export must include html_url or url".to_owned())?
        .to_owned();
    let comments = root
        .get("comments")
        .and_then(Value::as_array)
        .or_else(|| issue.get("comments").and_then(Value::as_array))
        .map(|comments| {
            comments
                .iter()
                .take(100)
                .map(normalize_comment)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let mut context = Map::new();
    if let Some(title) = non_empty(issue.get("title")) {
        context.insert("title".to_owned(), json!(title));
    }
    if let Some(body) = non_empty(issue.get("body")) {
        context.insert("body".to_owned(), json!(body));
    }
    context.insert("comments".to_owned(), Value::Array(comments));
    Ok((url, Value::Object(context)))
}

/// Legacy `configuredString`: the explicit value when given (blank counts as
/// unset without falling back), else the environment.
fn configured(value: Option<&str>, env: Option<String>) -> Option<String> {
    let configured = match value {
        Some(value) => Some(value.to_owned()),
        None => env,
    }?;
    let trimmed = configured.trim_matches(js_space);
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

/// The environment the triage execution reads.
#[derive(Default)]
pub(crate) struct ExecutionEnv {
    pub model: Option<String>,
    pub provider: Option<String>,
    pub routing_policy: Option<String>,
    pub timeout_ms: Option<String>,
}

impl ExecutionEnv {
    pub(crate) fn from_process() -> Self {
        let var = |name: &str| std::env::var(name).ok();
        Self {
            model: var("OMNIROUTE_ISSUE_AGENT_MODEL"),
            provider: var("OMNIROUTE_ISSUE_AGENT_PROVIDER"),
            routing_policy: var("OMNIROUTE_ISSUE_AGENT_ROUTING_POLICY"),
            timeout_ms: var("OMNIROUTE_ISSUE_AGENT_TIMEOUT_MS"),
        }
    }
}

/// The chat completion a non-dry run sends.
#[derive(Debug, PartialEq)]
pub(crate) struct TriageRequest {
    pub body: Value,
    pub routing_policy: Option<String>,
    pub timeout: Duration,
}

/// JavaScript `Number(text)` for the timeout variable.
fn js_number(text: &str) -> Option<f64> {
    let trimmed = text.trim_matches(js_space);
    if trimmed.is_empty() {
        return Some(0.0);
    }
    trimmed.parse::<f64>().ok()
}

/// Legacy `executeRecordedTriageChatCompletion` request: the model (with the
/// provider prefix when the model has none), the prompt and the timeout.
pub(crate) fn triage_request(run: &Value, input: &Value, env: &ExecutionEnv) -> TriageRequest {
    let text = |key: &str| input.get(key).and_then(Value::as_str);
    let model =
        configured(text("model"), env.model.clone()).unwrap_or_else(|| DEFAULT_MODEL.to_owned());
    let provider = configured(text("provider"), env.provider.clone());
    let model = match provider {
        Some(provider) if !model.contains('/') => format!("{provider}/{model}"),
        _ => model,
    };
    let configured_timeout = match input.get("timeoutMs").and_then(Value::as_f64) {
        Some(timeout) => Some(timeout),
        None => env.timeout_ms.as_deref().and_then(js_number),
    };
    let timeout_ms = match configured_timeout {
        Some(timeout) if timeout.is_finite() && timeout > 0.0 => {
            (timeout.floor() as u64).min(MAX_TIMEOUT_MS)
        }
        _ => DEFAULT_TIMEOUT_MS,
    };
    let context = &run["context"];
    let user = [
        format!(
            "Issue: {}#{}",
            run["repository"].as_str().unwrap_or_default(),
            run["issueNumber"]
        ),
        format!("URL: {}", run["issueUrl"].as_str().unwrap_or_default()),
        format!("Intent: {}", context["intent"].as_str().unwrap_or_default()),
        format!(
            "Title: {}",
            context["issueTitle"].as_str().unwrap_or("(untitled)")
        ),
        "Recorded context:".to_owned(),
        context["redactedDigestSource"]
            .as_str()
            .filter(|text| !text.is_empty())
            .unwrap_or("(none)")
            .to_owned(),
    ]
    .join("\n");
    TriageRequest {
        body: json!({
            "model": model,
            "messages": [
                {"role": "system", "content": SYSTEM_PROMPT},
                {"role": "user", "content": user},
            ],
            "max_tokens": 1200,
            "temperature": 0,
            "stream": false,
        }),
        routing_policy: configured(text("routingPolicy"), env.routing_policy.clone()),
        timeout: Duration::from_millis(timeout_ms),
    }
}

/// A Zod-like field issue (`{field, message}`).
fn issue(field: &str, message: impl Into<String>) -> Value {
    json!({ "field": field, "message": message.into() })
}

fn received(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

fn check_string(
    issues: &mut Vec<Value>,
    object: &Map<String, Value>,
    key: &str,
    min: Option<usize>,
    max: Option<usize>,
    required: bool,
) {
    let value = match object.get(key) {
        None if required => {
            issues.push(issue(
                key,
                "Invalid input: expected string, received undefined",
            ));
            return;
        }
        None => return,
        Some(value) => value,
    };
    let Some(text) = value.as_str() else {
        issues.push(issue(
            key,
            format!(
                "Invalid input: expected string, received {}",
                received(value)
            ),
        ));
        return;
    };
    let length = text.encode_utf16().count();
    if let Some(min) = min.filter(|min| length < *min) {
        issues.push(issue(
            key,
            format!("Too small: expected string to have >={min} characters"),
        ));
    }
    if let Some(max) = max.filter(|max| length > *max) {
        issues.push(issue(
            key,
            format!("Too big: expected string to have <={max} characters"),
        ));
    }
}

fn root_object(body: &Value) -> Result<&Map<String, Value>, Vec<Value>> {
    body.as_object().ok_or_else(|| {
        vec![issue(
            "",
            format!(
                "Invalid input: expected object, received {}",
                received(body)
            ),
        )]
    })
}

/// The `/api/issue-agent/runs` body schema; the Zod issues when invalid.
pub(crate) fn validate_run(body: &Value) -> Result<(), Vec<Value>> {
    let object = root_object(body)?;
    let mut issues = Vec::new();
    check_string(&mut issues, object, "mode", None, None, false);
    check_string(&mut issues, object, "issueUrl", None, None, false);
    if let Some(value) = object.get("dryRun").filter(|value| !value.is_boolean()) {
        issues.push(issue(
            "dryRun",
            format!(
                "Invalid input: expected boolean, received {}",
                received(value)
            ),
        ));
    }
    check_string(&mut issues, object, "model", Some(1), Some(256), false);
    check_string(&mut issues, object, "provider", Some(1), Some(128), false);
    check_string(
        &mut issues,
        object,
        "routingPolicy",
        Some(1),
        Some(128),
        false,
    );
    if let Some(value) = object.get("timeoutMs") {
        match value.as_f64() {
            None => issues.push(issue(
                "timeoutMs",
                format!(
                    "Invalid input: expected number, received {}",
                    received(value)
                ),
            )),
            Some(number) if number.fract().abs() > 0.0 => issues.push(issue(
                "timeoutMs",
                "Invalid input: expected int, received number",
            )),
            Some(number) => {
                if number < 1.0 {
                    issues.push(issue("timeoutMs", "Too small: expected number to be >=1"));
                }
                if number > 120_000.0 {
                    issues.push(issue(
                        "timeoutMs",
                        "Too big: expected number to be <=120000",
                    ));
                }
            }
        }
    }
    if issues.is_empty() {
        Ok(())
    } else {
        Err(issues)
    }
}

/// The `/api/v1/issues/report` body schema; the Zod issues when invalid.
pub(crate) fn validate_report(body: &Value) -> Result<(), Vec<Value>> {
    let object = root_object(body)?;
    let mut issues = Vec::new();
    check_string(&mut issues, object, "title", Some(1), Some(300), true);
    check_string(&mut issues, object, "provider", None, Some(80), false);
    check_string(&mut issues, object, "accountId", None, Some(120), false);
    check_string(&mut issues, object, "requestId", None, Some(200), false);
    check_string(&mut issues, object, "errorCode", None, Some(100), false);
    if let Some(value) = object.get("details").filter(|value| !value.is_object()) {
        issues.push(issue(
            "details",
            format!(
                "Invalid input: expected record, received {}",
                received(value)
            ),
        ));
    }
    match object.get("labels") {
        None => {}
        Some(Value::Array(labels)) => {
            for (index, label) in labels.iter().enumerate() {
                let field = format!("labels.{index}");
                match label.as_str() {
                    None => issues.push(issue(
                        &field,
                        format!(
                            "Invalid input: expected string, received {}",
                            received(label)
                        ),
                    )),
                    Some(text) if text.encode_utf16().count() > 50 => issues.push(issue(
                        &field,
                        "Too big: expected string to have <=50 characters",
                    )),
                    Some(_) => {}
                }
            }
        }
        Some(other) => issues.push(issue(
            "labels",
            format!(
                "Invalid input: expected array, received {}",
                received(other)
            ),
        )),
    }
    if issues.is_empty() {
        Ok(())
    } else {
        Err(issues)
    }
}

/// The GitHub issue body of a report (legacy route; its blank lines are
/// filtered out with the missing fields).
pub(crate) fn report_body(report: &Value, reported_at: &str) -> String {
    let text = |key: &str| {
        report
            .get(key)
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
    };
    let mut lines: Vec<String> = vec![
        format!("## {}", text("errorCode").unwrap_or("Key Issuance Event")),
        "| Field | Value |".to_owned(),
        "|-------|-------|".to_owned(),
    ];
    for (label, key) in [
        ("Provider", "provider"),
        ("Account ID", "accountId"),
        ("Request ID", "requestId"),
        ("Error Code", "errorCode"),
    ] {
        if let Some(value) = text(key) {
            lines.push(format!("| {label} | `{value}` |"));
        }
    }
    lines.push(format!("| Reported At | {reported_at} |"));
    if let Some(details) = report.get("details").filter(|details| details.is_object()) {
        let pretty = serde_json::to_string_pretty(details).unwrap_or_default();
        lines.push(format!("### Details\n```json\n{pretty}\n```"));
    }
    lines.push("_Auto-reported by RedRouter Registered Key Issuer_".to_owned());
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn oracle() -> Value {
        serde_json::from_str(include_str!("issue_agent_oracle.json")).unwrap()
    }

    #[test]
    fn triage_runs_match_the_legacy_recorded_triage() {
        for case in oracle()["triage"].as_array().unwrap() {
            let input = &case["input"];
            let got = triage_run(
                input.get("issueUrl"),
                input.get("dryRun"),
                input.get("recordedContext"),
            );
            match (&got, case["output"].get("value")) {
                (Ok(run), Some(want)) => assert_eq!(run, want, "{input}"),
                (Err(error), None) => assert_eq!(error, &case["output"]["error"], "{input}"),
                _ => panic!("{input}: {got:?} vs {}", case["output"]),
            }
        }
    }

    #[test]
    fn github_exports_normalize_like_the_legacy() {
        for case in oracle()["exports"].as_array().unwrap() {
            let input = &case["input"];
            match (normalize_export(input), case["output"].get("value")) {
                (Ok((url, context)), Some(want)) => {
                    assert_eq!(url, want["issueUrl"], "{input}");
                    assert_eq!(context, want["recordedContext"], "{input}");
                }
                (Err(error), None) => assert_eq!(error, case["output"]["error"], "{input}"),
                (got, _) => panic!("{input}: {got:?} vs {}", case["output"]),
            }
        }
    }

    #[test]
    fn non_dry_runs_ask_the_chat_route_like_the_legacy() {
        let oracle = oracle();
        let input = &oracle["triage"][10]["input"];
        let run = triage_run(input.get("issueUrl"), None, input.get("recordedContext")).unwrap();
        for case in oracle["execution"].as_array().unwrap() {
            let env = ExecutionEnv {
                model: case["env"]["OMNIROUTE_ISSUE_AGENT_MODEL"]
                    .as_str()
                    .map(str::to_owned),
                provider: case["env"]["OMNIROUTE_ISSUE_AGENT_PROVIDER"]
                    .as_str()
                    .map(str::to_owned),
                routing_policy: case["env"]["OMNIROUTE_ISSUE_AGENT_ROUTING_POLICY"]
                    .as_str()
                    .map(str::to_owned),
                timeout_ms: case["env"]["OMNIROUTE_ISSUE_AGENT_TIMEOUT_MS"]
                    .as_str()
                    .map(str::to_owned),
            };
            let request = triage_request(&run, &case["input"], &env);
            assert_eq!(request.body, case["request"]["body"], "{case}");
            assert_eq!(
                request.routing_policy.as_deref(),
                case["request"]["headers"]["x-omniroute-mode"].as_str(),
                "{case}"
            );
            assert_eq!(
                request.timeout.as_millis() as u64,
                case["timeoutMs"].as_u64().unwrap(),
                "{case}"
            );
        }
    }

    #[test]
    fn request_bodies_validate_with_the_legacy_issues() {
        let oracle = oracle();
        type Check = fn(&Value) -> Result<(), Vec<Value>>;
        let sets: [(&str, Check); 2] = [("runs", validate_run), ("reports", validate_report)];
        for (set, validate) in sets {
            for case in oracle["validation"][set].as_array().unwrap() {
                let want = &case["output"];
                match validate(&case["input"]) {
                    Ok(()) => assert_eq!(want["success"], true, "{case}"),
                    Err(issues) => {
                        assert_eq!(want["success"], false, "{case}");
                        assert_eq!(Value::Array(issues), want["error"]["details"], "{case}");
                    }
                }
            }
        }
    }

    #[test]
    fn reports_render_the_legacy_issue_body() {
        let body = report_body(
            &json!({"title":"t","provider":"openai","errorCode":"QUOTA","details":{"a":1}}),
            "2026-01-01T00:00:00.000Z",
        );
        assert_eq!(
            body,
            "## QUOTA\n| Field | Value |\n|-------|-------|\n| Provider | `openai` |\n| Error Code | `QUOTA` |\n| Reported At | 2026-01-01T00:00:00.000Z |\n### Details\n```json\n{\n  \"a\": 1\n}\n```\n_Auto-reported by RedRouter Registered Key Issuer_"
        );
        let plain = report_body(&json!({"title":"t"}), "now");
        assert!(plain.starts_with("## Key Issuance Event\n"));
    }
}
