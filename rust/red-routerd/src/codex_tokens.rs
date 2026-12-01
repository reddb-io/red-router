//! Exact Codex token counts (legacy `tiktokenCounter.ts`): the o200k_base
//! encoding of `js-tiktoken`, over the text without inline base64 images,
//! falling back to a quarter of the length for long text or text carrying a
//! special token (which `js-tiktoken` refuses to encode).

use crate::compression_caveman::JsRegex;
use serde_json::Value;
use std::sync::OnceLock;

/// Legacy `MAX_EXACT_TOKEN_COUNT_CHARS`.
pub(crate) const MAX_EXACT_TOKEN_COUNT_CHARS: usize = 50_000;

/// The o200k_base special tokens `js-tiktoken` rejects in ordinary text.
const SPECIAL_TOKENS: [&str; 2] = ["<|endoftext|>", "<|endofprompt|>"];

/// The cl100k_base special tokens `js-tiktoken` rejects in ordinary text.
const CL100K_SPECIAL_TOKENS: [&str; 5] = [
    "<|endoftext|>",
    "<|fim_prefix|>",
    "<|fim_middle|>",
    "<|fim_suffix|>",
    "<|endofprompt|>",
];

/// Legacy `TokenizerEncoding`, chosen by `resolveTokenizerEncoding`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Encoding {
    Cl100k,
    O200k,
}

impl Encoding {
    /// Legacy `resolveTokenizerEncoding`: o200k_base for a Codex context,
    /// cl100k_base otherwise.
    pub(crate) fn for_context(codex: bool) -> Self {
        if codex {
            Self::O200k
        } else {
            Self::Cl100k
        }
    }
}

/// Legacy `BASE64_DATA_URI_RE`.
fn data_uri() -> &'static JsRegex {
    static PATTERN: OnceLock<JsRegex> = OnceLock::new();
    PATTERN.get_or_init(|| {
        JsRegex::new(r"data:image\/[a-z0-9.+-]+;base64,[A-Za-z0-9+/=]+", "gi")
            .expect("data URI pattern")
    })
}

fn quarter(units: usize) -> i64 {
    units.div_ceil(4) as i64
}

/// Legacy `countTextTokens(text, { provider: "codex" })`.
pub(crate) fn count_text_tokens(text: &str) -> i64 {
    count_text_tokens_in(text, Encoding::O200k)
}

/// Legacy `countTextTokens(text, context)` with the context's encoding.
pub(crate) fn count_text_tokens_in(text: &str, encoding: Encoding) -> i64 {
    if text.is_empty() {
        return 0;
    }
    let stripped = data_uri().replace(text, "");
    let units = stripped.encode_utf16().count();
    let special: &[&str] = match encoding {
        Encoding::O200k => &SPECIAL_TOKENS,
        Encoding::Cl100k => &CL100K_SPECIAL_TOKENS,
    };
    if units > MAX_EXACT_TOKEN_COUNT_CHARS || special.iter().any(|token| stripped.contains(token)) {
        return quarter(units);
    }
    let bpe = match encoding {
        Encoding::O200k => tiktoken_rs::o200k_base_singleton(),
        Encoding::Cl100k => tiktoken_rs::cl100k_base_singleton(),
    };
    bpe.encode_ordinary(&stripped).len() as i64
}

/// Legacy `isCodexTokenizerContext` of a body's `provider` and `model`.
pub(crate) fn codex_context(body: &serde_json::Map<String, Value>) -> bool {
    let field = |key: &str| {
        body.get(key)
            .and_then(Value::as_str)
            .map(|value| value.trim().to_lowercase())
            .unwrap_or_default()
    };
    let (provider, model) = (field("provider"), field("model"));
    provider == "codex"
        || provider == "cx"
        || model.starts_with("codex/")
        || model.starts_with("cx/")
        || model.contains("codex")
}

/// `JSON.stringify` of a body, without the NUL-prefixed keys that stand for
/// the legacy symbol keys. Object keys come in `serde_json` order (sorted),
/// where the legacy kept their written order.
pub(crate) fn js_stringify(value: &Value) -> String {
    let mut out = String::new();
    write(value, &mut out);
    out
}

fn write(value: &Value, out: &mut String) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(value) => out.push_str(if *value { "true" } else { "false" }),
        Value::Number(number) => match (number.as_i64(), number.as_u64()) {
            (Some(value), _) => out.push_str(&value.to_string()),
            (_, Some(value)) => out.push_str(&value.to_string()),
            _ => out.push_str(&crate::response_cache::js_number(
                number.as_f64().unwrap_or_default(),
            )),
        },
        Value::String(text) => out.push_str(&Value::from(text.as_str()).to_string()),
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write(item, out);
            }
            out.push(']');
        }
        Value::Object(entries) => {
            out.push('{');
            let mut first = true;
            for (key, item) in entries.iter().filter(|(key, _)| !key.starts_with('\0')) {
                if !first {
                    out.push(',');
                }
                first = false;
                out.push_str(&Value::from(key.as_str()).to_string());
                out.push(':');
                write(item, out);
            }
            out.push('}');
        }
    }
}

/// Legacy `countCodexTokensForBody`: the exact count of the serialized body,
/// or a quarter of its length without inline images when it is too long.
pub(crate) fn count_body_tokens(body: &Value) -> i64 {
    match body {
        Value::Null => 0,
        Value::String(text) => count_text_tokens(text),
        body if crate::compression_stats::json_length(body, false)
            > MAX_EXACT_TOKEN_COUNT_CHARS =>
        {
            quarter(crate::compression_stats::json_length(body, true))
        }
        body => count_text_tokens(&js_stringify(body)),
    }
}
