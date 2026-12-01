//! The request-time output-token budget, ported from the legacy
//! `enforceOutputTokenBudget` (`open-sse/handlers/chatCore/outputTokenBudget.ts`)
//! and the step of `handleChatCore` that runs it right before translation.
//!
//! Each concrete target is checked against its context window: a prompt the
//! window cannot hold (or one above the model's input cap) is refused locally
//! with the legacy `context_length_exceeded` answer instead of reaching an
//! upstream that would derive a negative output budget, and the client's
//! `max_tokens`, `max_completion_tokens` and `max_output_tokens` are capped
//! to the room left (and to the model's own output cap), invalid numeric
//! values dropped. A combo skips a target the budget refuses and tries the
//! next one, so only a request no target can hold is refused.
//!
//! The input estimate is the legacy `estimateFinalInputTokens`
//! (`chatCore/contextEstimation.ts` over `contextManager.estimateTokens`):
//! characters of the serialized messages, tools, system and instructions
//! divided by four, with inline base64 images and documents counted as a
//! fixed 1200 tokens each. The context limit follows the legacy
//! `getTokenLimit` chain: the `CONTEXT_LENGTH_<PROVIDER>` and
//! `CONTEXT_LENGTH_DEFAULT` environment overrides, the model's context window,
//! the provider registry default, the model-name heuristic and the generic
//! defaults.
//!
//! The checks can be turned off with the `context_window_checks_disabled`
//! global setting or, when it is unset, the legacy
//! `DISABLE_CONTEXT_WINDOW_CHECKS` variable; the model's output cap still
//! applies then, as in the legacy handler.
//!
//! Divergence: the legacy default output of an OpenAI request translated for
//! a Claude target is the legacy translator default (64000); the native
//! translator sends 4096 when the client sets no limit, so that is the
//! default the budget reserves (`translation::DEFAULT_MAX_TOKENS`).

use serde_json::{Map, Value};

/// Legacy `OUTPUT_TOKEN_FIELDS`.
pub(crate) const OUTPUT_TOKEN_FIELDS: [&str; 3] =
    ["max_tokens", "max_completion_tokens", "max_output_tokens"];

/// Legacy `CHARS_PER_TOKEN`.
const CHARS_PER_TOKEN: usize = 4;
/// Legacy `IMAGE_TOKEN_ESTIMATE` (and `DOCUMENT_TOKEN_ESTIMATE`).
const IMAGE_TOKEN_ESTIMATE: u64 = 1200;
/// Legacy `DEFAULT_LIMITS.default`: the window of a model nothing describes.
const DEFAULT_CONTEXT_LIMIT: u64 = 128_000;
/// JavaScript `Number.MAX_SAFE_INTEGER`, the window of a disabled check.
pub(crate) const UNCHECKED_CONTEXT_LIMIT: u64 = 9_007_199_254_740_991;

/// One output field change: the capped value, or `None` to drop the field.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Adjustment {
    pub(crate) field: &'static str,
    pub(crate) value: Option<u64>,
}

/// A prompt the target cannot hold (legacy `{ ok: false }`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Rejection {
    pub(crate) estimated_input_tokens: u64,
    pub(crate) context_limit: u64,
    /// Set when the input cap, not the window, refused the prompt.
    pub(crate) max_input_tokens: Option<u64>,
}

impl Rejection {
    /// The legacy client message for `provider/model`.
    pub(crate) fn message(&self, provider: &str, model: &str) -> String {
        match self.max_input_tokens {
            Some(cap) => format!(
                "Input exceeds maximum input tokens for {provider}/{model}: estimated {} input tokens, max input {cap}. Reduce the prompt or route to a model with a larger input limit.",
                self.estimated_input_tokens
            ),
            None => format!(
                "Input exceeds context window for {provider}/{model}: estimated {} input tokens, limit {}. Reduce the prompt or route to a model with a larger context window.",
                self.estimated_input_tokens, self.context_limit
            ),
        }
    }
}

/// The legacy `OutputTokenBudgetResult`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Budget {
    Accepted {
        adjustments: Vec<Adjustment>,
        available_output_tokens: u64,
    },
    Rejected(Rejection),
}

/// Legacy `getOutputTokenAdjustment`: only JSON numbers are judged; a
/// non-positive one is dropped, a fractional or oversized one floored and
/// capped.
fn adjustment(field: &'static str, value: Option<&Value>, cap: u64) -> Option<Adjustment> {
    let number = value?.as_f64()?;
    if !number.is_finite() || number <= 0.0 {
        return Some(Adjustment { field, value: None });
    }
    let capped = number.floor().min(cap as f64);
    (capped != number).then_some(Adjustment {
        field,
        value: Some(capped as u64),
    })
}

/// Legacy `hasTranslatorOutputTokenLimit`.
fn has_translator_limit(body: &Map<String, Value>) -> bool {
    ["max_tokens", "max_completion_tokens"].iter().any(|field| {
        body.get(*field)
            .and_then(Value::as_f64)
            .is_some_and(|value| value.is_finite() && value > 0.0)
    })
}

/// Legacy `enforceOutputTokenBudget`. `default_output_tokens` is what the
/// translator sends when the client sets no limit; `output_cap` bounds only
/// the adjusted fields, never the accept decision, and `input_cap` refuses a
/// prompt above it whatever room the window has. Absent or zero caps leave
/// the result as without them.
pub(crate) fn enforce(
    body: Option<&Map<String, Value>>,
    estimated_input_tokens: u64,
    context_limit: u64,
    default_output_tokens: u64,
    output_cap: Option<u64>,
    input_cap: Option<u64>,
) -> Budget {
    let input = estimated_input_tokens;
    let context_limit = context_limit.max(1);
    let rejected = |max_input_tokens| {
        Budget::Rejected(Rejection {
            estimated_input_tokens: input,
            context_limit,
            max_input_tokens,
        })
    };
    if let Some(cap) = input_cap.filter(|cap| *cap > 0) {
        if input > cap {
            return rejected(Some(cap));
        }
    }
    if context_limit <= input {
        return rejected(None);
    }
    let available = context_limit - input;
    let effective_cap = output_cap
        .filter(|cap| *cap > 0)
        .map_or(available, |cap| cap.min(available));
    let Some(body) = body else {
        if default_output_tokens > available {
            return rejected(None);
        }
        return Budget::Accepted {
            adjustments: Vec::new(),
            available_output_tokens: available,
        };
    };
    if default_output_tokens > available && !has_translator_limit(body) {
        return rejected(None);
    }
    Budget::Accepted {
        adjustments: OUTPUT_TOKEN_FIELDS
            .iter()
            .filter_map(|field| adjustment(field, body.get(*field), effective_cap))
            .collect(),
        available_output_tokens: available,
    }
}

/// Write the accepted adjustments into the attempt body.
pub(crate) fn apply(body: &mut Value, adjustments: &[Adjustment]) {
    let Some(body) = body.as_object_mut() else {
        return;
    };
    for adjustment in adjustments {
        match adjustment.value {
            Some(value) => {
                body.insert(adjustment.field.to_owned(), Value::from(value));
            }
            None => {
                body.remove(adjustment.field);
            }
        }
    }
}

/// JavaScript truthiness of a JSON value (`undefined` is `None`).
fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) | Some(Value::Bool(false)) => false,
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Number(number)) => number.as_f64().is_some_and(|value| value != 0.0),
        Some(_) => true,
    }
}

/// `^data:image/[a-zA-Z0-9.+-]+;base64,`
fn inline_image_url(value: Option<&Value>) -> bool {
    let Some(rest) = value
        .and_then(Value::as_str)
        .and_then(|text| text.strip_prefix("data:image/"))
    else {
        return false;
    };
    let subtype = rest
        .bytes()
        .take_while(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'+' | b'-'))
        .count();
    subtype > 0 && rest[subtype..].starts_with(";base64,")
}

/// `^data:[^;,]+;base64,`
fn inline_data_url(value: Option<&Value>) -> bool {
    let Some(rest) = value
        .and_then(Value::as_str)
        .and_then(|text| text.strip_prefix("data:"))
    else {
        return false;
    };
    let media = rest
        .bytes()
        .take_while(|byte| !matches!(byte, b';' | b','))
        .count();
    media > 0 && rest[media..].starts_with(";base64,")
}

fn base64_source(node: &Map<String, Value>) -> bool {
    node.get("source")
        .and_then(Value::as_object)
        .is_some_and(|source| {
            source.get("type").and_then(Value::as_str) == Some("base64")
                && source.get("data").is_some_and(Value::is_string)
        })
}

fn node_type(node: &Map<String, Value>) -> Option<&str> {
    node.get("type").and_then(Value::as_str)
}

/// Legacy `isInlineBase64ImageBlock`: the OpenAI `image_url`, AI SDK
/// `image`, Claude base64 `source` and Gemini `inlineData` shapes.
fn image_block(node: &Map<String, Value>) -> bool {
    let image_url = node.get("image_url");
    if inline_image_url(image_url)
        || image_url
            .and_then(Value::as_object)
            .is_some_and(|url| inline_image_url(url.get("url")))
    {
        return true;
    }
    if node_type(node) == Some("image")
        && (inline_image_url(node.get("image")) || base64_source(node))
    {
        return true;
    }
    node.get("inlineData")
        .filter(|data| !data.is_null())
        .or_else(|| node.get("inline_data"))
        .and_then(Value::as_object)
        .is_some_and(|data| data.get("data").is_some_and(Value::is_string))
}

/// Legacy `isInlineBase64DocumentBlock`: OpenAI `file` / Responses
/// `input_file` data URLs and Claude base64 documents.
fn document_block(node: &Map<String, Value>) -> bool {
    match node_type(node) {
        Some("input_file") => inline_data_url(node.get("file_data")),
        Some("file") => node
            .get("file")
            .and_then(Value::as_object)
            .is_some_and(|file| {
                inline_data_url(file.get("file_data")) || inline_data_url(file.get("data"))
            }),
        Some("document") => base64_source(node),
        _ => false,
    }
}

fn has_media(value: &Value) -> bool {
    match value {
        Value::Array(items) => items.iter().any(has_media),
        Value::Object(node) => {
            image_block(node) || document_block(node) || node.values().any(has_media)
        }
        _ => false,
    }
}

/// Legacy `extractImageTokens`: media blocks replaced by their placeholder,
/// with their fixed token cost.
fn replace_media(value: &Value, tokens: &mut u64) -> Value {
    match value {
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| replace_media(item, tokens))
                .collect(),
        ),
        Value::Object(node) if image_block(node) => {
            *tokens += IMAGE_TOKEN_ESTIMATE;
            serde_json::json!({ "__image_token_estimate__": IMAGE_TOKEN_ESTIMATE })
        }
        Value::Object(node) if document_block(node) => {
            *tokens += IMAGE_TOKEN_ESTIMATE;
            serde_json::json!({ "__document_token_estimate__": IMAGE_TOKEN_ESTIMATE })
        }
        Value::Object(node) => Value::Object(
            node.iter()
                .map(|(key, item)| (key.clone(), replace_media(item, tokens)))
                .collect(),
        ),
        other => other.clone(),
    }
}

fn ceil_tokens(length: usize) -> u64 {
    u64::try_from(length.div_ceil(CHARS_PER_TOKEN)).unwrap_or(u64::MAX)
}

/// Legacy `contextManager.estimateTokens`.
pub(crate) fn estimate_tokens(value: Option<&Value>) -> u64 {
    if !truthy(value) {
        return 0;
    }
    let Some(value) = value else { return 0 };
    if let Value::String(text) = value {
        return ceil_tokens(text.encode_utf16().count());
    }
    if !has_media(value) {
        return ceil_tokens(crate::compression_stats::json_length(value, false));
    }
    let mut tokens = 0;
    let replaced = replace_media(value, &mut tokens);
    ceil_tokens(crate::compression_stats::json_length(&replaced, false)) + tokens
}

/// Legacy `estimateFinalInputTokens`: the messages (a Responses `input`
/// mapped onto messages like the compression adapter, else Gemini
/// `contents`, an envelope's `request.contents` or the raw `input`), tools,
/// system and instructions.
pub(crate) fn estimate_final_input_tokens(body: &Value) -> u64 {
    let Some(object) = body.as_object() else {
        return 0;
    };
    let adapted = crate::compression_body::adapt(body).map(|adapted| adapted.body);
    let source = adapted
        .as_ref()
        .and_then(Value::as_object)
        .unwrap_or(object);
    let empty = Value::Array(Vec::new());
    let messages = [
        source.get("messages"),
        object.get("contents"),
        object
            .get("request")
            .and_then(Value::as_object)
            .and_then(|request| request.get("contents")),
    ]
    .into_iter()
    .find(|candidate| truthy(*candidate))
    .flatten()
    .or_else(|| {
        object
            .get("input")
            .filter(|input| input.is_array() || input.is_object())
    })
    .unwrap_or(&empty);
    estimate_tokens(Some(messages))
        + object
            .get("tools")
            .filter(|tools| tools.is_array())
            .map_or(0, |tools| estimate_tokens(Some(tools)))
        + estimate_tokens(object.get("system"))
        + estimate_tokens(object.get("instructions"))
}

/// Legacy `parseInt(value, 10)` accepted when positive.
fn positive_int(value: &str) -> Option<u64> {
    let trimmed = value.trim_start();
    let (negative, digits) = match trimmed.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, trimmed.strip_prefix('+').unwrap_or(trimmed)),
    };
    let end = digits.bytes().take_while(u8::is_ascii_digit).count();
    let parsed = digits[..end].parse::<u64>().ok()?;
    (!negative && parsed > 0).then_some(parsed)
}

/// Legacy `getEnvOverride`: `CONTEXT_LENGTH_<PROVIDER>` (non-alphanumerics
/// as `_`), then `CONTEXT_LENGTH_DEFAULT`.
fn env_override(provider: &str, env: &dyn Fn(&str) -> Option<String>) -> Option<u64> {
    let key: String = provider
        .to_uppercase()
        .chars()
        .map(|c| {
            if c.is_ascii_uppercase() || c.is_ascii_digit() {
                c
            } else {
                '_'
            }
        })
        .collect();
    [
        format!("CONTEXT_LENGTH_{key}"),
        "CONTEXT_LENGTH_DEFAULT".to_owned(),
    ]
    .iter()
    .find_map(|name| {
        env(name)
            .filter(|value| !value.is_empty())
            .and_then(|value| positive_int(&value))
    })
}

/// The legacy provider registry `defaultContextLength`, by provider id.
fn registry_default_context(provider: &str) -> Option<u64> {
    Some(match provider {
        "typesafe-ai" => 64_000,
        "mlx-gemma" | "mlx-qwen" => 32_768,
        "trae" => 272_000,
        "codex" | "codex-app-server" => 400_000,
        "gemini" | "kimi-coding" | "kimi-coding-apikey" => 1_048_576,
        "deepseek" | "hyperagent" => 1_000_000,
        "anthropic" | "auggie" | "bedrock" | "claude" | "command-code" | "cursor"
        | "cursor-api" | "dahl" | "devin-cli" | "devin-cli-agentic" | "devin-desktop" | "dit"
        | "glm" | "glm-cn" | "glmt" | "kiro" | "muse-code" | "opencode" | "opencode-go"
        | "opencode-zen" => 200_000,
        "agentrouter" | "api-airforce" | "bluesminds" | "byteplus" | "chenzk" | "dgrid"
        | "freeaiapikey" | "freemodel-dev" | "freetheai" | "ghe-copilot" | "github"
        | "gitlab-duo" | "kie" | "maxai" | "openadapter" | "openai" | "openrouter"
        | "orcarouter" | "qianfan" | "qiniu" | "sumopod" | "token-kiosk" | "tokenrouter" | "uc"
        | "uc-direct" | "x5lab" | "zenmux" => 128_000,
        _ => return None,
    })
}

/// Legacy `resolveTokenLimit`: the environment override, the model's
/// context window, the registry default, the model-name heuristic, the
/// per-provider default, then 128000.
pub(crate) fn context_limit(
    provider: &str,
    model: &str,
    context_window: Option<u64>,
    env: &dyn Fn(&str) -> Option<String>,
) -> u64 {
    if let Some(limit) = env_override(provider, env) {
        return limit;
    }
    if let Some(window) = context_window.filter(|window| *window > 0) {
        return window;
    }
    if let Some(limit) = registry_default_context(provider) {
        return limit;
    }
    let lower = model.to_lowercase();
    if lower.contains("claude") {
        return 200_000;
    }
    if lower.contains("gemini") {
        return 1_000_000;
    }
    if ["gpt", "o1", "o3", "o4", "codex"]
        .iter()
        .any(|hint| lower.contains(hint))
    {
        return 400_000;
    }
    match provider {
        "claude" => 200_000,
        "openai" => 128_000,
        "gemini" | "hyperagent" | "ha" => 1_000_000,
        "codex" => 400_000,
        _ => DEFAULT_CONTEXT_LIMIT,
    }
}

/// What the request path knows about one target's model limits.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ModelLimits {
    /// The model's context window from the target or catalog (legacy synced
    /// `limit_context`).
    pub(crate) catalog_context: Option<u64>,
    /// The catalog's input limit (legacy synced `limit_input`).
    pub(crate) catalog_input: Option<u64>,
    /// The catalog's output limit (legacy synced `limit_output`).
    pub(crate) catalog_output: Option<u64>,
    /// An operator `max_input_tokens` override.
    pub(crate) input_override: Option<u64>,
    /// An operator `max_output_tokens` override.
    pub(crate) output_override: Option<u64>,
    /// An operator `context_length` override (legacy `model_context_overrides`).
    pub(crate) context_override: Option<u64>,
    /// Whether the target is a combo member (legacy `isCombo`): its context
    /// override is then its input cap.
    pub(crate) combo_target: bool,
}

/// The per-target figures `enforce` reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TargetBudget {
    pub(crate) context_limit: u64,
    pub(crate) input_cap: Option<u64>,
    pub(crate) output_cap: Option<u64>,
}

/// Legacy `getResolvedModelCapabilities().contextWindow`: the operator's
/// context override, the authoritative static window, the catalog, the
/// model specification.
fn context_window(provider: &str, model: &str, limits: &ModelLimits) -> Option<u64> {
    limits
        .context_override
        .or_else(|| crate::model_specs::authoritative_provider_context_window(provider, model))
        .or_else(|| crate::model_specs::authoritative_context_window(model))
        .or(limits.catalog_context)
        .or_else(|| crate::model_specs::model_spec(model).and_then(|spec| spec.context_window))
}

/// The legacy limits of one target: `getTokenLimit` for the window
/// (`UNCHECKED_CONTEXT_LIMIT` when the checks are off),
/// `resolveInputTokenCapForGate` for the input cap (none when off) and
/// `getExplicitModelOutputCap` for the output cap.
pub(crate) fn target_budget(
    provider: &str,
    model: &str,
    limits: &ModelLimits,
    checks_disabled: bool,
    env: &dyn Fn(&str) -> Option<String>,
) -> TargetBudget {
    let output_cap = limits
        .output_override
        .or(limits.catalog_output)
        .or_else(|| crate::model_specs::model_spec(model).and_then(|spec| spec.max_output_tokens))
        .filter(|cap| *cap > 0);
    if checks_disabled {
        return TargetBudget {
            context_limit: UNCHECKED_CONTEXT_LIMIT,
            input_cap: None,
            output_cap,
        };
    }
    let window = context_window(provider, model, limits);
    let input_cap = limits
        .input_override
        .or(limits.context_override.filter(|_| limits.combo_target))
        .or_else(|| {
            let candidate =
                crate::model_specs::authoritative_provider_context_window(provider, model)
                    .or_else(|| crate::model_specs::authoritative_context_window(model))
                    .or(limits.catalog_input)
                    .or(window)?;
            Some(window.map_or(candidate, |window| candidate.min(window)))
        });
    TargetBudget {
        context_limit: context_limit(provider, model, window, env),
        input_cap: input_cap.filter(|cap| *cap > 0),
        output_cap,
    }
}

/// Whether the context checks are off: the native setting, or when unset
/// the legacy `DISABLE_CONTEXT_WINDOW_CHECKS` flag (`true`, `1`, `yes`).
pub(crate) fn checks_disabled(setting: Option<bool>, env: &dyn Fn(&str) -> Option<String>) -> bool {
    setting.unwrap_or_else(|| {
        env("DISABLE_CONTEXT_WINDOW_CHECKS")
            .is_some_and(|value| matches!(value.as_str(), "true" | "1" | "yes"))
    })
}

/// The process environment, as the request path reads it.
pub(crate) fn process_env(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn run(
        body: Value,
        input: u64,
        context: u64,
        default: u64,
        output_cap: Option<u64>,
        input_cap: Option<u64>,
    ) -> (Budget, Value) {
        let budget = enforce(
            body.as_object(),
            input,
            context,
            default,
            output_cap,
            input_cap,
        );
        let mut adjusted = body;
        if let Budget::Accepted { adjustments, .. } = &budget {
            apply(&mut adjusted, adjustments);
        }
        (budget, adjusted)
    }

    fn accepted(budget: &Budget) -> (Vec<&'static str>, u64) {
        match budget {
            Budget::Accepted {
                adjustments,
                available_output_tokens,
            } => (
                adjustments
                    .iter()
                    .map(|adjustment| adjustment.field)
                    .collect(),
                *available_output_tokens,
            ),
            Budget::Rejected(rejection) => panic!("rejected: {rejection:?}"),
        }
    }

    fn rejection(budget: Budget) -> Rejection {
        match budget {
            Budget::Rejected(rejection) => rejection,
            Budget::Accepted { .. } => panic!("accepted"),
        }
    }

    // Oracle values from the legacy enforceOutputTokenBudget, run on the
    // same inputs (fractional inputs normalized as the legacy does first).
    #[test]
    fn output_fields_are_capped_and_invalid_values_dropped_like_the_legacy_budget() {
        let (budget, body) = run(json!({"max_tokens": 1000}), 100, 4096, 0, None, None);
        assert_eq!(accepted(&budget), (vec![], 3996));
        assert_eq!(body, json!({"max_tokens": 1000}));

        let (budget, body) = run(json!({"max_tokens": 5000}), 100, 4096, 0, None, None);
        assert_eq!(accepted(&budget), (vec!["max_tokens"], 3996));
        assert_eq!(body, json!({"max_tokens": 3996}));

        let (budget, body) = run(
            json!({"max_tokens": 0, "max_completion_tokens": -5, "max_output_tokens": 10.7}),
            100,
            4096,
            0,
            None,
            None,
        );
        assert_eq!(
            accepted(&budget),
            (
                vec!["max_tokens", "max_completion_tokens", "max_output_tokens"],
                3996
            )
        );
        assert_eq!(body, json!({"max_output_tokens": 10}));

        let (budget, body) = run(json!({"max_tokens": "100"}), 100, 4096, 0, None, None);
        assert_eq!(accepted(&budget), (vec![], 3996));
        assert_eq!(body, json!({"max_tokens": "100"}));

        let (budget, body) = run(
            json!({"max_tokens": 9000, "max_completion_tokens": 2000, "max_output_tokens": 9000}),
            1000,
            8192,
            0,
            None,
            None,
        );
        assert_eq!(
            accepted(&budget),
            (vec!["max_tokens", "max_output_tokens"], 7192)
        );
        assert_eq!(
            body,
            json!({"max_tokens": 7192, "max_completion_tokens": 2000, "max_output_tokens": 7192})
        );
        // Legacy ceil(100.2) input and floor(4096.9) window.
        let (budget, body) = run(json!({"max_tokens": 99999}), 101, 4096, 0, None, None);
        assert_eq!(accepted(&budget), (vec!["max_tokens"], 3995));
        assert_eq!(body, json!({"max_tokens": 3995}));
    }

    #[test]
    fn the_output_cap_bounds_only_the_adjusted_fields() {
        let (budget, body) = run(json!({"max_tokens": 1000}), 100, 4096, 0, Some(500), None);
        assert_eq!(accepted(&budget), (vec!["max_tokens"], 3996));
        assert_eq!(body, json!({"max_tokens": 500}));
        let (budget, body) = run(json!({"messages": []}), 100, 4096, 0, Some(500), None);
        assert_eq!(accepted(&budget), (vec![], 3996));
        assert_eq!(body, json!({"messages": []}));
        // A zero (legacy sub-token) cap is absent.
        let (budget, _) = run(json!({"max_tokens": 1000}), 100, 4096, 0, Some(0), None);
        assert_eq!(accepted(&budget), (vec![], 3996));
        // Checks off: the unchecked window, the cap still applies.
        let (budget, body) = run(
            json!({"max_tokens": 1_000_000_000}),
            5_000_000,
            UNCHECKED_CONTEXT_LIMIT,
            0,
            Some(128_000),
            None,
        );
        assert_eq!(
            accepted(&budget),
            (vec!["max_tokens"], 9_007_199_249_740_991)
        );
        assert_eq!(body, json!({"max_tokens": 128_000}));
    }

    #[test]
    fn prompts_the_window_or_input_cap_cannot_hold_are_refused() {
        let full = rejection(run(json!({"max_tokens": 10}), 4096, 4096, 0, None, None).0);
        assert_eq!(
            full,
            Rejection {
                estimated_input_tokens: 4096,
                context_limit: 4096,
                max_input_tokens: None
            }
        );
        assert_eq!(
            full.message("openai", "gpt-4o"),
            "Input exceeds context window for openai/gpt-4o: estimated 4096 input tokens, limit 4096. Reduce the prompt or route to a model with a larger context window."
        );
        let capped = rejection(run(json!({"max_tokens": 10}), 3000, 4096, 0, None, Some(2000)).0);
        assert_eq!(
            capped,
            Rejection {
                estimated_input_tokens: 3000,
                context_limit: 4096,
                max_input_tokens: Some(2000)
            }
        );
        assert_eq!(
            capped.message("codex", "gpt-5"),
            "Input exceeds maximum input tokens for codex/gpt-5: estimated 3000 input tokens, max input 2000. Reduce the prompt or route to a model with a larger input limit."
        );
        let (budget, _) = run(json!({"max_tokens": 10}), 2000, 4096, 0, None, Some(2000));
        assert_eq!(accepted(&budget), (vec![], 2096));
    }

    #[test]
    fn the_translator_default_output_must_fit_without_a_client_limit() {
        let refused = rejection(run(json!({"messages": []}), 100, 32000, 64000, None, None).0);
        assert_eq!(refused.context_limit, 32000);
        assert_eq!(refused.max_input_tokens, None);
        let (budget, _) = run(json!({"max_tokens": 1000}), 100, 32000, 64000, None, None);
        assert_eq!(accepted(&budget), (vec![], 31900));
        // max_output_tokens is not a limit the translator reads.
        rejection(
            run(
                json!({"max_output_tokens": 1000}),
                100,
                32000,
                64000,
                None,
                None,
            )
            .0,
        );
        // Without a body.
        rejection(enforce(None, 100, 32000, 64000, None, None));
        assert_eq!(
            enforce(None, 100, 32000, 0, None, None),
            Budget::Accepted {
                adjustments: vec![],
                available_output_tokens: 31900
            }
        );
    }

    // Oracle values from the legacy estimateFinalInputTokenBreakdown totals.
    #[test]
    fn the_input_estimate_matches_the_legacy_estimator() {
        let image = format!("data:image/png;base64,{}", "A".repeat(4000));
        let cases = [
            (
                json!({
                    "model": "gpt-4o",
                    "system": "be brief",
                    "messages": [
                        {"role": "system", "content": "You are helpful."},
                        {"role": "user", "content": "Hello there, how are you doing today?"}
                    ],
                    "tools": [{"type": "function", "function": {"name": "lookup", "parameters": {"type": "object"}}}],
                    "max_tokens": 100
                }),
                52,
            ),
            (
                json!({"messages": [{"role": "user", "content": [
                    {"type": "text", "text": "what is this"},
                    {"type": "image_url", "image_url": {"url": image}},
                    {"type": "image_url", "image_url": "https://example.com/a.png"}
                ]}]}),
                1241,
            ),
            (
                json!({"model": "gpt-5", "input": "Summarize the plan", "instructions": "Be terse."}),
                15,
            ),
            (
                json!({
                    "input": [
                        {"type": "message", "role": "user", "content": [{"type": "input_text", "text": "run it"}]},
                        {"type": "function_call", "call_id": "c1", "name": "shell", "arguments": "{\"cmd\":\"ls\"}"},
                        {"type": "function_call_output", "call_id": "c1", "output": "a.txt\nb.txt"},
                        {"type": "reasoning", "summary": []}
                    ],
                    "tools": [{"type": "function", "name": "shell"}]
                }),
                36,
            ),
            (
                json!({"input": [{"type": "function_call", "call_id": "c1", "name": "shell", "arguments": "{}"}]}),
                19,
            ),
            (
                json!({
                    "contents": [{"role": "user", "parts": [
                        {"text": "describe"},
                        {"inlineData": {"mimeType": "image/png", "data": "QUJD"}}
                    ]}],
                    "systemInstruction": {"parts": [{"text": "ignored"}]}
                }),
                1221,
            ),
            (
                json!({
                    "system": [{"type": "text", "text": "System prompt here"}],
                    "messages": [{"role": "user", "content": [
                        {"type": "document", "source": {"type": "base64", "media_type": "application/pdf", "data": "JVBERi0="}},
                        {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "iVBOR"}},
                        {"type": "text", "text": "héllo 😀 wörld"}
                    ]}]
                }),
                2447,
            ),
            (
                json!({"messages": [{"role": "user", "content": [
                    {"type": "file", "file": {"file_data": "data:application/pdf;base64,JVBE"}},
                    {"type": "input_file", "file_data": "data:text/csv;base64,YSxi"},
                    {"type": "image", "image": "data:image/jpeg;base64,/9j/"},
                    {"inline_data": {"data": "QUJD"}}
                ]}]}),
                4843,
            ),
            (
                json!({"request": {"contents": [{"role": "user", "parts": [{"text": "hi from agy"}]}]}, "model": "x"}),
                13,
            ),
            (
                json!({"input": {"role": "user", "content": "object input"}}),
                10,
            ),
            (json!({}), 1),
            (json!({"messages": "not an array"}), 3),
            (
                json!({"messages": [{"role": "user", "content": "日本語のテキスト😀😀"}]}),
                11,
            ),
        ];
        for (body, expected) in cases {
            assert_eq!(estimate_final_input_tokens(&body), expected, "{body}");
        }
    }

    #[test]
    fn the_context_limit_follows_the_legacy_resolution_chain() {
        let none = |_: &str| -> Option<String> { None };
        assert_eq!(
            context_limit("openai", "gpt-x", Some(64_000), &none),
            64_000
        );
        assert_eq!(context_limit("codex", "anything", None, &none), 400_000);
        assert_eq!(
            context_limit("agy", "claude-sonnet-x", None, &none),
            200_000
        );
        assert_eq!(context_limit("agy", "gemini-x", None, &none), 1_000_000);
        assert_eq!(context_limit("agy", "o3-mini", None, &none), 400_000);
        assert_eq!(context_limit("ha", "fable", None, &none), 1_000_000);
        assert_eq!(context_limit("my-node", "llama", None, &none), 128_000);
        let env = |name: &str| match name {
            "CONTEXT_LENGTH_MY_NODE" => Some("32000tokens".to_owned()),
            "CONTEXT_LENGTH_DEFAULT" => Some("50000".to_owned()),
            _ => None,
        };
        assert_eq!(context_limit("my-node", "llama", Some(8_000), &env), 32_000);
        assert_eq!(context_limit("openai", "gpt", Some(8_000), &env), 50_000);
        let invalid = |name: &str| (name == "CONTEXT_LENGTH_DEFAULT").then(|| "-5".to_owned());
        assert_eq!(context_limit("openai", "gpt", Some(8_000), &invalid), 8_000);
    }

    #[test]
    fn target_limits_prefer_overrides_and_clamp_the_input_cap_to_the_window() {
        let none = |_: &str| -> Option<String> { None };
        let limits = ModelLimits {
            catalog_context: Some(100_000),
            catalog_input: Some(150_000),
            catalog_output: Some(8_000),
            ..ModelLimits::default()
        };
        assert_eq!(
            target_budget("my-node", "custom-model", &limits, false, &none),
            TargetBudget {
                context_limit: 100_000,
                input_cap: Some(100_000),
                output_cap: Some(8_000)
            }
        );
        let overridden = ModelLimits {
            input_override: Some(300_000),
            output_override: Some(2_000),
            ..limits
        };
        assert_eq!(
            target_budget("my-node", "custom-model", &overridden, false, &none),
            TargetBudget {
                context_limit: 100_000,
                input_cap: Some(300_000),
                output_cap: Some(2_000)
            }
        );
        assert_eq!(
            target_budget("my-node", "custom-model", &overridden, true, &none),
            TargetBudget {
                context_limit: UNCHECKED_CONTEXT_LIMIT,
                input_cap: None,
                output_cap: Some(2_000)
            }
        );
        // Nothing describes the model: the heuristic window, no input cap.
        assert_eq!(
            target_budget(
                "my-node",
                "custom-model",
                &ModelLimits::default(),
                false,
                &none
            ),
            TargetBudget {
                context_limit: 128_000,
                input_cap: None,
                output_cap: None
            }
        );
    }

    #[test]
    fn a_context_override_is_the_window_and_a_combo_targets_input_cap() {
        let none = |_: &str| -> Option<String> { None };
        let limits = ModelLimits {
            catalog_context: Some(100_000),
            catalog_input: Some(60_000),
            context_override: Some(200_000),
            ..ModelLimits::default()
        };
        assert_eq!(
            target_budget("my-node", "custom-model", &limits, false, &none),
            TargetBudget {
                context_limit: 200_000,
                input_cap: Some(60_000),
                output_cap: None
            }
        );
        let combo = ModelLimits {
            combo_target: true,
            ..limits
        };
        assert_eq!(
            target_budget("my-node", "custom-model", &combo, false, &none),
            TargetBudget {
                context_limit: 200_000,
                input_cap: Some(200_000),
                output_cap: None
            }
        );
        // An explicit input cap is never bypassed by the context override.
        let capped = ModelLimits {
            input_override: Some(50_000),
            ..combo
        };
        assert_eq!(
            target_budget("my-node", "custom-model", &capped, false, &none).input_cap,
            Some(50_000)
        );
    }

    #[test]
    fn the_checks_switch_falls_back_to_the_legacy_flag() {
        let on = |_: &str| Some("yes".to_owned());
        let off = |_: &str| Some("on".to_owned());
        assert!(checks_disabled(None, &on));
        assert!(!checks_disabled(None, &off));
        assert!(!checks_disabled(Some(false), &on));
        assert!(checks_disabled(Some(true), &|_: &str| -> Option<String> {
            None
        }));
    }
}
