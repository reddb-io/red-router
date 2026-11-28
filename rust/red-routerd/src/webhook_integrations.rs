//! Slack, Discord and Telegram webhook bodies: the legacy
//! `src/lib/webhooks/integrations/{slack,discord,telegram}.ts` and the event
//! descriptions of `src/lib/webhooks/eventDescriptions.ts` they read.
//!
//! Pinned to `webhook_integrations_oracle.json`, generated from the legacy
//! builders with a frozen clock (every event with fifteen data shapes, and
//! the bot token check).

use serde_json::{json, Value};

/// Legacy `EVENT_DESCRIPTIONS`: label, emoji and description of an event.
fn description(event: &str) -> (&'static str, &'static str, &'static str) {
    match event {
        "request.completed" => (
            "Request Completed",
            "✅",
            "Triggered when an upstream request completes successfully (HTTP 2xx).",
        ),
        "request.failed" => (
            "Request Failed",
            "🚨",
            "Triggered when a request fails after all retries and fallback combo targets.",
        ),
        "quota.exceeded" => (
            "Quota Exceeded",
            "📊",
            "A usage threshold (e.g. 95% of quota) was reached.",
        ),
        "budget.warning" => (
            "Budget Warning",
            "💸",
            "Triggered once per window when spend on a budget reaches its soft threshold. Carries ids and amounts only.",
        ),
        "provider.circuit_open" => (
            "Provider Circuit Open",
            "⛔",
            "Triggered when a provider circuit breaker opens and traffic to it is short-circuited. At most once per provider per 5 minutes. Carries the provider id and a reason code only.",
        ),
        "provider.circuit_closed" => (
            "Provider Circuit Closed",
            "🟢",
            "Triggered when a provider circuit breaker recovers to closed after having been open. At most once per provider per 5 minutes.",
        ),
        "connection.unavailable" => (
            "Connection Unavailable",
            "🔒",
            "Triggered once when a provider connection enters a terminal state (banned, expired or credits exhausted) that needs operator action. Carries ids and a reason code only, never credentials or account names.",
        ),
        "quota.low" => (
            "Quota Low",
            "📉",
            "Triggered once when a provider quota window drops to 10% remaining or less, and re-armed after it recovers above 15%.",
        ),
        "proxy.set_aside" => (
            "Proxy Set Aside",
            "🚧",
            "Triggered when a pool member is temporarily set aside after repeated refusals. Transition only, never per request.",
        ),
        "proxy.pool.exhausted" => (
            "Proxy Pool Exhausted",
            "🪫",
            "Triggered when every member of a pool scope is set aside and selection falls back to fail-closed serving.",
        ),
        _ => (
            "Test Ping",
            "🏓",
            "Manual test delivery to verify your webhook is reachable.",
        ),
    }
}

/// Legacy discord `EVENT_COLORS`, with its default.
fn discord_color(event: &str) -> u32 {
    match event {
        "request.completed" | "provider.circuit_closed" => 0x0022_c55e,
        "request.failed" | "provider.circuit_open" | "connection.unavailable" => 0x00ef_4444,
        "quota.exceeded" | "budget.warning" | "quota.low" => 0x00ea_b308,
        "test.ping" => 0x008b_5cf6,
        _ => 0x0063_66f1,
    }
}

/// A string field (`typeof value === "string"`).
fn text<'a>(data: &'a Value, key: &str) -> Option<&'a str> {
    data.get(key).and_then(Value::as_str)
}

/// A non-empty string field (a truthy JavaScript string).
fn filled<'a>(data: &'a Value, key: &str) -> Option<&'a str> {
    text(data, key).filter(|value| !value.is_empty())
}

/// Legacy `buildSlackPayload`.
pub(crate) fn slack_payload(event: &str, data: &Value, now_iso: &str) -> Value {
    let (label, emoji, _) = description(event);
    let model = filled(data, "model");
    let provider = filled(data, "provider");
    let mut title = format!("{emoji} *{label}*");
    if let Some(model) = model {
        title.push_str(&format!(" on `{model}`"));
    }
    let mut lines = vec![title];
    if let Some(error) = filled(data, "error") {
        lines.push(format!("*Error:* `{error}`"));
    }
    if let (Some(provider), None) = (provider, model) {
        lines.push(format!("*Provider:* {provider}"));
    }
    if let Some(state) = text(data, "state") {
        lines.push(format!("*State:* `{state}`"));
    }
    if let Some(reason) = text(data, "reason") {
        lines.push(format!("*Reason:* `{reason}`"));
    }
    let text = lines.join("\n");
    json!({
        "text": text,
        "blocks": [
            {"type": "section", "text": {"type": "mrkdwn", "text": text}},
            {"type": "context", "elements": [{"type": "mrkdwn", "text": format!("RedRouter · {now_iso}")}]}
        ]
    })
}

/// Legacy `buildDiscordPayload`.
pub(crate) fn discord_payload(event: &str, data: &Value, now_iso: &str) -> Value {
    let (label, emoji, description) = description(event);
    let model = filled(data, "model");
    let mut lines = Vec::new();
    if let (Some(provider), None) = (filled(data, "provider"), model) {
        lines.push(format!("**Provider:** `{provider}`"));
    }
    if let Some(state) = filled(data, "state") {
        lines.push(format!("**State:** `{state}`"));
    }
    if let Some(reason) = filled(data, "reason") {
        lines.push(format!("**Reason:** `{reason}`"));
    }
    if let Some(model) = model {
        lines.push(format!("**Model:** `{model}`"));
    }
    if let Some(error) = filled(data, "error") {
        lines.push(format!("**Error:** `{error}`"));
    }
    if lines.is_empty() {
        lines.push(description.to_owned());
    }
    json!({
        "embeds": [{
            "title": format!("{emoji} {label}"),
            "description": lines.join("\n"),
            "color": discord_color(event),
            "footer": {"text": format!("RedRouter · {now_iso}")}
        }]
    })
}

/// Legacy telegram `escapeMd` (Markdown v1).
fn escape_markdown(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for character in value.chars() {
        if matches!(character, '_' | '*' | '[' | ']' | '`') {
            out.push('\\');
        }
        out.push(character);
    }
    out
}

/// JavaScript `\s` (no U+0085, with U+FEFF), as `String#trim` removes it.
fn js_whitespace(character: char) -> bool {
    matches!(
        character,
        '\t' | '\n' | '\u{0B}' | '\u{0C}' | '\r' | ' ' | '\u{A0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200A}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202F}'
                | '\u{205F}'
                | '\u{3000}'
                | '\u{FEFF}'
    )
}

/// A JSON number as JavaScript prints it in a template string.
fn js_number(number: &serde_json::Number) -> String {
    match number.as_f64() {
        Some(value) if number.is_f64() && value.fract() == 0.0 && value.abs() < 1e21 => {
            format!("{value:.0}")
        }
        _ => number.to_string(),
    }
}

/// Legacy `buildTelegramUrl` token check: `^\d+:[A-Za-z0-9_-]{35,}$`.
pub(crate) fn telegram_url(bot_token: &str) -> Option<String> {
    let (id, secret) = bot_token.split_once(':')?;
    let valid = !id.is_empty()
        && id.bytes().all(|byte| byte.is_ascii_digit())
        && secret.len() >= 35
        && secret
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-');
    valid.then(|| format!("https://api.telegram.org/bot{bot_token}/sendMessage"))
}

/// Legacy `buildTelegramPayload`. `chat_id` is the webhook URL field.
pub(crate) fn telegram_payload(event: &str, data: &Value, chat_id: &str, now_iso: &str) -> Value {
    let (label, emoji, _) = description(event);
    let escaped = |key: &str| text(data, key).map(escape_markdown);
    let truthy = |key: &str| filled(data, key).map(escape_markdown);
    let number = |key: &str| data.get(key).and_then(Value::as_number).map(js_number);
    let account = text(data, "account")
        .filter(|account| !account.trim_matches(js_whitespace).is_empty())
        .map(escape_markdown);
    // Legacy getAccountDisplayName of a connection without a name.
    let account = account.or_else(|| {
        text(data, "accountId")
            .map(|id| id.trim_matches(js_whitespace))
            .filter(|id| !id.is_empty())
            .map(|id| {
                escape_markdown(&format!(
                    "Account #{}",
                    id.chars().take(6).collect::<String>()
                ))
            })
    });
    let mut lines = vec![format!("{emoji} *{label}*")];
    if let Some(model) = truthy("model") {
        lines.push(format!("Model: `{model}`"));
    }
    if let Some(provider) = truthy("provider") {
        lines.push(format!("Provider: `{provider}`"));
    }
    if let Some(account) = account {
        lines.push(format!("Account: `{account}`"));
    }
    if let Some(combo) = truthy("combo") {
        lines.push(format!("Combo: `{combo}`"));
    }
    if let Some(latency) = number("latencyMs") {
        lines.push(format!("Latency: `{latency}ms`"));
    }
    if let Some(fallbacks) = number("fallbackCount") {
        lines.push(format!("Fallbacks: `{fallbacks}`"));
    }
    if let Some(state) = escaped("state") {
        lines.push(format!("State: `{state}`"));
    }
    if let Some(reason) = escaped("reason") {
        lines.push(format!("Reason: `{reason}`"));
    }
    if let Some(error) = truthy("error") {
        lines.push(format!("Error: `{error}`"));
    }
    lines.push(format!("_OmniRoute · {now_iso}_"));
    json!({"chat_id": chat_id, "text": lines.join("\n"), "parse_mode": "Markdown"})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integration_bodies_match_the_legacy_builders() {
        let oracle: Value =
            serde_json::from_str(include_str!("webhook_integrations_oracle.json")).unwrap();
        let now = oracle["now"].as_str().unwrap();
        let cases = oracle["cases"].as_array().unwrap();
        assert_eq!(cases.len(), 165);
        for case in cases {
            let event = case["event"].as_str().unwrap();
            let data = &case["data"];
            assert_eq!(slack_payload(event, data, now), case["slack"], "{case}");
            assert_eq!(discord_payload(event, data, now), case["discord"], "{case}");
            assert_eq!(
                telegram_payload(event, data, "-100123", now),
                case["telegram"],
                "{case}"
            );
        }
        for row in oracle["urls"].as_array().unwrap() {
            assert_eq!(
                telegram_url(row["token"].as_str().unwrap()).as_deref(),
                row["url"].as_str(),
                "{row}"
            );
        }
    }
}
