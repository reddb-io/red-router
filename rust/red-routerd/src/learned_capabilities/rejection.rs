//! Never infer an enum by searching a whole provider response: many 4xx
//! envelopes echo the request, including prompts, tool schemas and secrets.
use super::{rank, Tier, TIERS};
use regex::Regex;
use serde_json::Value;
use std::sync::LazyLock;

static RANGE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\bthinking_?budget\b[^\d-]{0,96}\brange\b[^\d-]{0,24}\[\s*(-?\d+)\s*,\s*(\d+)\s*\]",
    )
    .unwrap()
});
static ENUM: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\b(?:expected one of|supported (?:types|values) are|please use)[:\s]+([^\r\n.]+)",
    )
    .unwrap()
});
static SEPARATOR: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i),|\||\b(?:and|or)\b|&").unwrap());
static EFFORT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(?:reasoning[_ .]effort|output_config\.effort)\b").unwrap()
});
static VARIANT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?i)\bunknown variant\s+[\x60'"]?([a-z]+)\b"#).unwrap());
static OPAQUE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(?:streaming response failed:\s*\[(?:400|422)\]\s*)?invalid request(?: parameters)?[.!]?$").unwrap()
});

#[derive(PartialEq)]
enum Field {
    Effort,
    Budget,
    Unspecified,
}

pub(super) struct Diagnostic {
    field: Field,
    message: String,
}

fn field_path(value: &Value) -> Option<String> {
    if let Some(s) = value.as_str() {
        return Some(s.to_ascii_lowercase());
    }
    let path = value
        .as_array()?
        .iter()
        .map(Value::as_str)
        .collect::<Option<Vec<_>>>()?;
    Some(path.join(".").to_ascii_lowercase())
}

fn field_of(root: &Value, detail: &Value) -> Option<Field> {
    let mut found = Field::Unspecified;
    for node in [root, detail] {
        for name in ["param", "field", "loc"] {
            let Some(value) = node.get(name).filter(|value| !value.is_null()) else {
                continue;
            };
            let path = field_path(value)?;
            let path = path.strip_prefix("body.").unwrap_or(&path);
            let field = match path {
                "" => continue,
                "reasoning_effort" | "reasoning.effort" | "output_config.effort" => Field::Effort,
                "thinkingbudget"
                | "thinking_budget"
                | "generationconfig.thinkingconfig.thinkingbudget"
                | "generationconfig.thinkingconfig.thinking_budget"
                | "request.generationconfig.thinkingconfig.thinkingbudget"
                | "request.generationconfig.thinkingconfig.thinking_budget" => Field::Budget,
                _ => return None,
            };
            if found != Field::Unspecified && found != field {
                return None;
            }
            found = field;
        }
    }
    Some(found)
}

impl Diagnostic {
    pub(super) fn read(error: &[u8]) -> Option<Self> {
        let text = std::str::from_utf8(error).ok()?.trim();
        let (field, message) = if text.starts_with('{') {
            let root: Value = serde_json::from_str(text).ok()?;
            let mut detail = root
                .get("error")
                .or_else(|| root.get("detail"))
                .unwrap_or(&root);
            if let Some(items) = detail.as_array() {
                // Multiple validation failures cannot be attributed to one parameter.
                if items.len() != 1 {
                    return None;
                }
                detail = &items[0];
            }
            let msg = detail
                .as_str()
                .or_else(|| detail.get("message")?.as_str())
                .or_else(|| detail.get("msg")?.as_str())?;
            (field_of(&root, detail)?, msg.trim().to_owned())
        } else {
            if text.starts_with('[') || text.contains(['<', '>', '{', '}']) {
                return None;
            }
            (Field::Unspecified, text.to_owned())
        };
        if message.is_empty() || message.len() > 4096 || message.contains(['\n', '\r']) {
            return None;
        }
        Some(Self { field, message })
    }

    pub(super) fn budget_max(&self) -> Option<u64> {
        if self.field == Field::Effort {
            return None;
        }
        let range = RANGE.captures(&self.message)?;
        let min: i64 = range[1].parse().ok()?;
        let max: i64 = range[2].parse().ok()?;
        (min <= max).then_some(max as u64)
    }

    pub(super) fn tiers(&self, sent: Tier) -> Option<Vec<Tier>> {
        if self.field == Field::Budget {
            return None;
        }
        let captures = ENUM.captures(&self.message)?;
        let prefix = self.message[..captures.get(0)?.start()].trim();
        let variant = VARIANT.captures(prefix);
        if let Some(v) = &variant {
            if !v[1].eq_ignore_ascii_case(sent) {
                return None;
            }
        }
        // Preserve bare, canonical legacy diagnostics, but do not interpret an
        // enum for quality, verbosity, tool_choice, etc. as reasoning effort.
        let suffix = &self.message[captures.get(0)?.start()..];
        let canonical = prefix.is_empty()
            || prefix.eq_ignore_ascii_case("invalid option:")
            || prefix.eq_ignore_ascii_case(
                "this model always engages in thinking and cannot be disabled;",
            )
            || variant
                .as_ref()
                .is_some_and(|v| v.get(0).is_some_and(|m| m.start() == 0));
        if !canonical
            && !EFFORT.is_match(prefix)
            && !EFFORT.is_match(suffix)
            && self.field != Field::Effort
        {
            return None;
        }
        if suffix.contains(" at ") && !EFFORT.is_match(suffix) {
            return None;
        }
        let mut accepted = Vec::new();
        let list = captures[1].split(" at ").next()?;
        for part in SEPARATOR.split(list) {
            let token = part.split('(').next()?.trim().trim_matches(|c: char| {
                c.is_ascii_whitespace() || matches!(c, '\x60' | '"' | '\'' | '[' | ']')
            });
            if let Some(index) = rank(token) {
                if !accepted.contains(&TIERS[index]) {
                    accepted.push(TIERS[index]);
                }
            }
        }
        (!accepted.is_empty()).then_some(accepted)
    }

    pub(super) fn opaque(&self) -> bool {
        self.field != Field::Budget && OPAQUE.is_match(&self.message)
    }
}
