//! Legacy `POST /v1/web/fetch` (`src/app/api/v1/web/fetch/route.ts`, its
//! `nineRouterCompat.ts` and `open-sse/handlers/webFetch.ts` with the
//! provider executors in `open-sse/executors/*-fetch.ts`).
//!
//! A web fetch account is an ordinary provider record of a search-only
//! provider (`search_providers`): its API key and its provider's API base.
//! The route follows the legacy order: an explicit provider never falls back,
//! auto-select walks the legacy pool order and skips a provider whose
//! accounts are all cooling down, and a 429 (or a 402/403 from the quota
//! signalling providers) moves on to the next configured provider. Like the
//! legacy route there is no guardrail, injection guard or usage pricing, and
//! the provider call goes direct (the legacy route sets no proxy context);
//! its host is resolved, checked and pinned like a proxy subscription fetch.
use super::proxy_subscriptions::{address_blocked, fetch_url_allowed};
use super::*;
use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use serde_json::{json, Value};

/// Legacy `WEB_FETCH_PROVIDERS`, in the auto-select pool order.
pub(crate) const PROVIDERS: [&str; 9] = [
    "firecrawl",
    "jina-reader",
    "tavily-search",
    "tinyfish",
    "anysearch-search",
    "context7",
    "nimble-search",
    "exa-search",
    "ollama-cloud",
];
/// Legacy `EXPLICIT_ONLY_WEB_FETCH_PROVIDERS`: never auto-selected.
const EXPLICIT_ONLY: [&str; 1] = ["context7"];
/// Legacy `QUOTA_STATUS_PROVIDERS`: a 402 or 403 from these is exhaustion.
const QUOTA_STATUS_PROVIDERS: [&str; 3] = ["firecrawl", "tavily-search", "tinyfish"];
const FIRECRAWL_DEFAULT_BASE_URL: &str = "https://api.firecrawl.dev";
const FIRECRAWL_DEFAULT_TIMEOUT_MS: f64 = 30_000.0;
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);
const EXA_TIMEOUT: Duration = Duration::from_secs(15);
/// Legacy exa `MAX_RESPONSE_BYTES` and `MAX_CHARACTERS`.
const EXA_MAX_RESPONSE_BYTES: usize = 2 * 1024 * 1024;
const EXA_MAX_CHARACTERS: usize = 100_000;
/// The legacy executors read other answers whole; this bounds them.
const MAX_RESPONSE_BYTES: usize = 16 * 1024 * 1024;
/// Legacy nimble `META_MAX_CHARS`.
const META_MAX_CHARS: usize = 500;
const NIMBLE_CLIENT_SOURCE: &str = "omniroute";
/// `encodeURIComponent`: everything but `A-Z a-z 0-9 - _ . ! ~ * ' ( )`.
const URI_COMPONENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'!')
    .remove(b'~')
    .remove(b'*')
    .remove(b'\'')
    .remove(b'(')
    .remove(b')');

/// A requested output format (`v1WebFetchSchema.format`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Format {
    Text,
    Markdown,
    Html,
    Links,
    Screenshot,
}

impl Format {
    fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "text" => Self::Text,
            "markdown" => Self::Markdown,
            "html" => Self::Html,
            "links" => Self::Links,
            "screenshot" => Self::Screenshot,
            _ => return None,
        })
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Markdown => "markdown",
            Self::Html => "html",
            Self::Links => "links",
            Self::Screenshot => "screenshot",
        }
    }

    /// 9router's text format travels as markdown.
    fn transport(self) -> Self {
        match self {
            Self::Text => Self::Markdown,
            other => other,
        }
    }
}

/// A body `v1WebFetchSchema` accepts, with its defaults.
#[derive(Debug, PartialEq)]
pub(crate) struct FetchRequest {
    pub(crate) url: String,
    pub(crate) model: Option<String>,
    pub(crate) provider: Option<String>,
    pub(crate) format: Format,
    pub(crate) max_characters: u64,
    pub(crate) depth: u8,
    pub(crate) wait_for_selector: Option<String>,
    pub(crate) include_metadata: bool,
}

/// The JavaScript `length` of a string (UTF-16 code units).
fn js_length(text: &str) -> usize {
    text.encode_utf16().count()
}

/// `text.slice(0, units)` in UTF-16 code units; a cut inside a surrogate pair
/// keeps the text before the pair.
fn js_prefix(text: &str, units: usize) -> &str {
    let mut seen = 0;
    for (index, character) in text.char_indices() {
        seen += character.len_utf16();
        if seen > units {
            return &text[..index];
        }
    }
    text
}

/// A JSON number zod's `int()` accepts (a safe integer).
fn js_integer(value: &Value) -> Option<f64> {
    let number = value.as_f64()?;
    (number.is_finite() && number.fract() == 0.0 && number.abs() <= 9_007_199_254_740_991.0)
        .then_some(number)
}

/// Legacy `v1WebFetchSchema` (any failure is the route's `Invalid request`).
pub(crate) fn parse_request(body: &Value) -> Option<FetchRequest> {
    let object = body.as_object()?;
    let optional_string = |name: &str| -> Result<Option<String>, ()> {
        match object.get(name) {
            None => Ok(None),
            Some(Value::String(value)) => Ok(Some(value.clone())),
            Some(_) => Err(()),
        }
    };
    let url = match object.get("url") {
        Some(Value::String(url)) if reqwest::Url::parse(url).is_ok() => url.clone(),
        _ => return None,
    };
    let model = optional_string("model").ok()?;
    if model
        .as_deref()
        .is_some_and(|model| !(1..=128).contains(&js_length(model)))
    {
        return None;
    }
    let provider = optional_string("provider").ok()?;
    if provider
        .as_deref()
        .is_some_and(|provider| canonical_provider(provider).is_none())
    {
        return None;
    }
    let format = match object.get("format") {
        None => Format::Markdown,
        Some(Value::String(format)) => Format::parse(format)?,
        Some(_) => return None,
    };
    let max_characters = match object.get("max_characters") {
        None => 0,
        Some(value) => {
            let number = js_integer(value).filter(|number| *number >= 0.0)?;
            number as u64
        }
    };
    let depth = match object.get("depth") {
        None => 0,
        Some(value) => match js_integer(value)? {
            number if number == 0.0 => 0,
            number if number == 1.0 => 1,
            number if number == 2.0 => 2,
            _ => return None,
        },
    };
    let wait_for_selector = optional_string("wait_for_selector").ok()?;
    if wait_for_selector
        .as_deref()
        .is_some_and(|selector| js_length(selector) > 256)
    {
        return None;
    }
    let include_metadata = match object.get("include_metadata") {
        None => false,
        Some(Value::Bool(value)) => *value,
        Some(_) => return None,
    };
    Some(FetchRequest {
        url,
        model,
        provider,
        format,
        max_characters,
        depth,
        wait_for_selector,
        include_metadata,
    })
}

/// A web fetch provider id, or one of 9router's provider names
/// (`LEGACY_PROVIDER_ALIASES`).
fn canonical_provider(name: &str) -> Option<&'static str> {
    PROVIDERS
        .iter()
        .find(|provider| **provider == name)
        .copied()
        .or(match name {
            "exa" => Some("exa-search"),
            "jina" => Some("jina-reader"),
            "ollama" => Some("ollama-cloud"),
            "tavily" => Some("tavily-search"),
            _ => None,
        })
}

/// Legacy `LEGACY_PROVIDER_NAMES`.
fn nine_router_name(provider: &str) -> &str {
    match provider {
        "exa-search" => "exa",
        "ollama-cloud" => "ollama",
        "tavily-search" => "tavily",
        other => other,
    }
}

/// Legacy `WebFetchModelResolution` when `ok`.
#[derive(Debug, PartialEq)]
pub(crate) struct Resolution {
    pub(crate) provider: Option<&'static str>,
    pub(crate) legacy_response: bool,
}

/// Legacy `resolveWebFetchModel`: none is the 400 `Unknown or conflicting
/// web-fetch model`.
pub(crate) fn resolve_model(
    provider: Option<&str>,
    model: Option<&str>,
    legacy_header: Option<&str>,
) -> Option<Resolution> {
    let resolved = match provider {
        Some(provider) => Some(canonical_provider(provider)?),
        None => None,
    };
    let Some(model) = model.filter(|model| !model.is_empty()) else {
        return Some(Resolution {
            provider: resolved,
            legacy_response: legacy_header == Some("1")
                || provider.is_some_and(|provider| Some(provider) != resolved),
        });
    };
    if model == "fetch-combo" {
        return provider.is_none().then_some(Resolution {
            provider: None,
            legacy_response: true,
        });
    }
    let found = canonical_provider(model.strip_suffix("/fetch").unwrap_or(model))?;
    if resolved.is_some_and(|resolved| resolved != found) {
        return None;
    }
    Some(Resolution {
        provider: Some(found),
        legacy_response: true,
    })
}

/// Legacy `WebFetchResponse.metadata`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Metadata {
    pub(crate) title: Option<String>,
    pub(crate) description: Option<String>,
    pub(crate) truncated: bool,
}

/// Legacy `WebFetchResponse`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Fetched {
    pub(crate) provider: &'static str,
    pub(crate) url: String,
    pub(crate) content: String,
    pub(crate) links: Vec<String>,
    pub(crate) metadata: Option<Metadata>,
    pub(crate) screenshot_url: Option<String>,
}

impl Fetched {
    pub(crate) fn to_json(&self) -> Value {
        let metadata = self.metadata.as_ref().map(|metadata| {
            let mut value = json!({"title":metadata.title,"description":metadata.description});
            if metadata.truncated {
                value["truncated"] = Value::Bool(true);
            }
            value
        });
        json!({
            "provider":self.provider,
            "url":self.url,
            "content":self.content,
            "links":self.links,
            "metadata":metadata,
            "screenshot_url":self.screenshot_url,
        })
    }

    /// Legacy `limitWebFetchContent`: a zero limit keeps everything.
    pub(crate) fn limit(mut self, max_characters: u64) -> Self {
        let max = usize::try_from(max_characters).unwrap_or(usize::MAX);
        if max == 0 || js_length(&self.content) <= max {
            return self;
        }
        self.content = js_prefix(&self.content, max).to_owned();
        if let Some(metadata) = self.metadata.as_mut() {
            metadata.truncated = true;
        }
        self
    }

    /// Legacy `toNineRouterWebFetchResponse`.
    pub(crate) fn nine_router(&self, format: &str, response_ms: u64, upstream_ms: u64) -> Value {
        json!({
            "provider":nine_router_name(self.provider),
            "url":self.url,
            "title":self.metadata.as_ref().and_then(|metadata| metadata.title.clone()),
            "content":{"format":format,"text":self.content,"length":js_length(&self.content)},
            "links":self.links,
            "metadata":{"author":null,"published_at":null,"language":null},
            "usage":{"fetch_cost_usd":null},
            "metrics":{"response_time_ms":response_ms,"upstream_latency_ms":upstream_ms},
        })
    }
}

/// Legacy `WebFetchResult`: the answer, or the status and public message.
#[derive(Debug, PartialEq)]
pub(crate) enum Outcome {
    Fetched(Fetched),
    Failed(u16, String),
}

/// `buildErrorBody(status, sanitizeErrorMessage(message)).error.message`.
fn failure(status: u16, message: &str) -> Outcome {
    let sanitized = crate::error_sanitization::sanitize_error_message(message);
    let body = crate::public_error::build_error_body(
        status,
        &sanitized,
        None,
        &crate::public_error::Classification::default(),
    );
    let message = body["error"]["message"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    Outcome::Failed(status, message)
}

/// JavaScript `String(value)` of a JSON value.
fn js_string(value: &Value) -> String {
    match value {
        Value::Null => "null".to_owned(),
        Value::Bool(value) => value.to_string(),
        Value::Number(number) => js_number(number),
        Value::String(text) => text.clone(),
        Value::Array(items) => items
            .iter()
            .map(|item| match item {
                Value::Null => String::new(),
                other => js_string(other),
            })
            .collect::<Vec<_>>()
            .join(","),
        Value::Object(_) => "[object Object]".to_owned(),
    }
}

fn js_number(number: &serde_json::Number) -> String {
    if number.is_i64() || number.is_u64() {
        return number.to_string();
    }
    let value = number.as_f64().unwrap_or_default();
    if value.fract() == 0.0 && value.abs() < 1e21 {
        format!("{value:.0}")
    } else {
        value.to_string()
    }
}

/// A present, non-null property (`value?.[key]` that is not nullish).
fn field<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    value.as_object()?.get(key).filter(|value| !value.is_null())
}

/// `value != null ? String(value) : null`.
fn optional_text(value: Option<&Value>) -> Option<String> {
    value.map(js_string)
}

/// `Array.isArray(value) ? value.map(String) : []`.
fn string_list(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|items| items.iter().map(js_string).collect())
        .unwrap_or_default()
}

/// One executor call: the transport format (never `text`) and its options.
pub(crate) struct Call<'a> {
    pub(crate) url: &'a str,
    pub(crate) format: Format,
    pub(crate) depth: u8,
    pub(crate) wait_for_selector: Option<&'a str>,
    pub(crate) include_metadata: bool,
}

/// A provider request ready to send.
#[derive(Debug)]
pub(crate) struct Prepared {
    pub(crate) post: bool,
    pub(crate) url: String,
    pub(crate) headers: Vec<(&'static str, String)>,
    pub(crate) body: Option<Value>,
    pub(crate) timeout: Duration,
}

/// What an executor does before any network call.
#[derive(Debug)]
pub(crate) enum Plan {
    Send(Prepared),
    Done(Outcome),
}

fn firecrawl_timeout_ms() -> f64 {
    std::env::var("FIRECRAWL_TIMEOUT_MS")
        .ok()
        .and_then(|raw| raw.trim().parse::<f64>().ok())
        .filter(|value| value.is_finite() && *value > 0.0)
        .unwrap_or(FIRECRAWL_DEFAULT_TIMEOUT_MS)
}

fn js_float(value: f64) -> String {
    if value.fract() == 0.0 && value.abs() < 1e21 {
        format!("{value:.0}")
    } else {
        value.to_string()
    }
}

/// Legacy `getFirecrawlBaseUrl`: `FIRECRAWL_BASE_URL` wins over the account.
fn firecrawl_base(account_base: &str) -> String {
    match std::env::var("FIRECRAWL_BASE_URL") {
        Ok(base) if !base.trim().is_empty() => base.trim().trim_end_matches('/').to_owned(),
        _ => account_base.trim().trim_end_matches('/').to_owned(),
    }
}

fn post(url: String, headers: Vec<(&'static str, String)>, body: Value) -> Plan {
    Plan::Send(Prepared {
        post: true,
        url,
        headers,
        body: Some(body),
        timeout: DEFAULT_TIMEOUT,
    })
}

/// The executor's checks and request (`firecrawlFetch`, `jinaReaderFetch`,
/// `tavilyFetch`, `tinyfishFetch`, `anysearchFetch`, `nimbleFetch`,
/// `exaFetch`). `base` is the account's API base.
pub(crate) fn prepare(provider: &str, call: &Call<'_>, base: &str, api_key: Option<&str>) -> Plan {
    let base = base.trim_end_matches('/');
    let key = api_key.filter(|key| !key.is_empty());
    let json_type = ("Content-Type", "application/json".to_owned());
    let bearer = |key: &str| ("Authorization", format!("Bearer {key}"));
    match provider {
        "firecrawl" => {
            let base = firecrawl_base(base);
            if base == FIRECRAWL_DEFAULT_BASE_URL && key.is_none() {
                return Plan::Done(failure(401, "Firecrawl API key required"));
            }
            let format = match call.format {
                Format::Html => "html",
                Format::Links => "links",
                Format::Screenshot => "screenshot",
                Format::Markdown | Format::Text => "markdown",
            };
            let mut body = json!({"url":call.url,"formats":[format]});
            if call.depth > 0 {
                body["maxDepth"] = json!(call.depth);
            }
            if let Some(selector) = call.wait_for_selector.filter(|value| !value.is_empty()) {
                body["waitFor"] = json!(selector);
            }
            let mut headers = vec![json_type];
            if let Some(key) = key {
                headers.push(bearer(key));
            }
            let timeout = Duration::from_secs_f64(firecrawl_timeout_ms() / 1000.0);
            Plan::Send(Prepared {
                post: true,
                url: format!("{base}/v1/scrape"),
                headers,
                body: Some(body),
                timeout,
            })
        }
        "jina-reader" => {
            let Some(key) = key else {
                return Plan::Done(failure(401, "Jina Reader API key required"));
            };
            let mut headers = vec![
                bearer(key),
                ("Accept", "application/json".to_owned()),
                (
                    "X-Return-Format",
                    if call.format == Format::Html {
                        "html"
                    } else {
                        "markdown"
                    }
                    .to_owned(),
                ),
            ];
            if call.include_metadata {
                headers.push(("X-With-Generated-Alt", "true".to_owned()));
            }
            if call.format == Format::Links {
                headers.push(("X-Gather-All-Links-At-The-End", "true".to_owned()));
            }
            Plan::Send(Prepared {
                post: false,
                url: format!("{base}/{}", utf8_percent_encode(call.url, URI_COMPONENT)),
                headers,
                body: None,
                timeout: DEFAULT_TIMEOUT,
            })
        }
        "tavily-search" => {
            let Some(key) = key else {
                return Plan::Done(failure(401, "Tavily API key required"));
            };
            post(
                format!("{base}/extract"),
                vec![json_type, bearer(key)],
                json!({"api_key":key,"urls":[call.url],"extract_depth":"basic"}),
            )
        }
        "tinyfish" => {
            let Some(key) = key else {
                return Plan::Done(failure(401, "TinyFish API key required"));
            };
            let format = if call.format == Format::Html {
                "html"
            } else {
                "markdown"
            };
            post(
                base.to_owned(),
                vec![json_type, ("X-API-Key", key.to_owned())],
                json!({"urls":[call.url],"format":format,"ttl":0}),
            )
        }
        "anysearch-search" => {
            let mut headers = vec![json_type];
            if let Some(key) = key {
                headers.push(bearer(key));
            }
            post(
                format!("{base}/v1/extract"),
                headers,
                json!({"url":call.url}),
            )
        }
        "nimble-search" => {
            let Some(key) = key else {
                return Plan::Done(failure(401, "Nimble API key required"));
            };
            let requested = nimble_format(call.format);
            let mut formats = vec![requested];
            for extra in ["links", "html"] {
                if (extra == "links" || call.include_metadata) && !formats.contains(&extra) {
                    formats.push(extra);
                }
            }
            post(
                format!("{base}/v1/extract"),
                vec![
                    json_type,
                    bearer(key),
                    ("X-Client-Source", NIMBLE_CLIENT_SOURCE.to_owned()),
                ],
                json!({"url":call.url,"formats":formats,"render":"auto"}),
            )
        }
        "exa-search" => {
            let Some(key) = key else {
                return Plan::Done(failure(401, "Exa API key required"));
            };
            if call.format != Format::Markdown {
                return Plan::Done(failure(400, "Exa fetch supports only markdown text"));
            }
            match reqwest::Url::parse(call.url) {
                Ok(target) if matches!(target.scheme(), "http" | "https") => {}
                Ok(_) => {
                    return Plan::Done(failure(400, "Exa fetch requires an HTTP or HTTPS URL"))
                }
                Err(_) => return Plan::Done(failure(400, "Exa fetch requires a valid URL")),
            }
            Plan::Send(Prepared {
                post: true,
                url: format!("{base}/contents"),
                headers: vec![json_type, ("x-api-key", key.to_owned())],
                body: Some(json!({"ids":[call.url],"text":true})),
                timeout: EXA_TIMEOUT,
            })
        }
        other => Plan::Done(failure(
            400,
            &format!("Unknown web fetch provider: {other}"),
        )),
    }
}

fn nimble_format(format: Format) -> &'static str {
    match format {
        Format::Html => "html",
        Format::Links => "links",
        Format::Screenshot => "screenshot",
        Format::Markdown | Format::Text => "markdown",
    }
}

/// The executor's failure when its timer fires.
pub(crate) fn timed_out(provider: &str) -> Outcome {
    match provider {
        "firecrawl" => failure(
            502,
            &format!(
                "firecrawl-fetch timeout after {}ms",
                js_float(firecrawl_timeout_ms())
            ),
        ),
        "jina-reader" => failure(504, "Jina Reader request timed out"),
        "tavily-search" => failure(502, "tavily-fetch timeout after 30000ms"),
        "tinyfish" => failure(502, "tinyfish-fetch timeout after 30000ms"),
        "anysearch-search" => failure(502, "anysearch-fetch timeout after 30000ms"),
        "nimble-search" => failure(504, "Nimble request timed out"),
        "exa-search" => failure(504, "Exa fetch failed"),
        _ => failure(502, "fetch failed"),
    }
}

/// The executor's failure when the call itself fails (Node's `fetch failed`).
pub(crate) fn transport_failed(provider: &str) -> Outcome {
    match provider {
        "exa-search" => failure(502, "Exa fetch failed"),
        _ => failure(502, "fetch failed"),
    }
}

fn upstream_label(provider: &str) -> &'static str {
    match provider {
        "firecrawl" => "Firecrawl",
        "jina-reader" => "Jina Reader",
        "tavily-search" => "Tavily",
        "tinyfish" => "TinyFish",
        "anysearch-search" => "AnySearch",
        _ => "Nimble",
    }
}

/// `response.json()` of a successful answer.
fn parse_json(body: &[u8]) -> Result<Value, Outcome> {
    serde_json::from_slice(body).map_err(|_| {
        failure(
            502,
            if body.is_empty() {
                "Unexpected end of JSON input"
            } else {
                "Invalid JSON response"
            },
        )
    })
}

/// A property read on `null` throws in the legacy executor.
fn null_read(key: &str) -> Outcome {
    failure(
        502,
        &format!("Cannot read properties of null (reading '{key}')"),
    )
}

fn resolve_provider_name(provider: &str) -> &'static str {
    PROVIDERS
        .iter()
        .find(|known| **known == provider)
        .copied()
        .unwrap_or("firecrawl")
}

/// The executor's reading of the provider's answer.
pub(crate) fn interpret(
    provider: &str,
    call: &Call<'_>,
    status: u16,
    content_type: &str,
    body: &[u8],
) -> Outcome {
    let name = resolve_provider_name(provider);
    if !(200..300).contains(&status) {
        if provider == "exa-search" {
            return failure(status, &format!("Exa fetch returned HTTP {status}"));
        }
        let raw = String::from_utf8_lossy(body);
        let message = crate::error_sanitization::sanitize_error_message(&format!(
            "{} error {status}: {raw}",
            upstream_label(provider)
        ));
        return failure(status, &message);
    }
    let metadata = |title: Option<String>, description: Option<String>| {
        call.include_metadata.then_some(Metadata {
            title,
            description,
            truncated: false,
        })
    };
    let fetched = |content: String,
                   links: Vec<String>,
                   metadata: Option<Metadata>,
                   screenshot_url: Option<String>| {
        Outcome::Fetched(Fetched {
            provider: name,
            url: call.url.to_owned(),
            content,
            links,
            metadata,
            screenshot_url,
        })
    };
    match provider {
        "jina-reader" if !content_type.contains("application/json") => fetched(
            String::from_utf8_lossy(body).into_owned(),
            Vec::new(),
            None,
            None,
        ),
        "jina-reader" => {
            let json = match parse_json(body) {
                Ok(Value::Null) => return null_read("data"),
                Ok(json) => json,
                Err(outcome) => return outcome,
            };
            let data = field(&json, "data").cloned().unwrap_or_else(|| json!({}));
            let content = field(&data, "content")
                .or_else(|| field(&data, "text"))
                .map(js_string)
                .unwrap_or_default();
            let links = if call.format == Format::Links {
                string_list(field(&data, "links"))
            } else {
                Vec::new()
            };
            fetched(
                content,
                links,
                metadata(
                    optional_text(field(&data, "title")),
                    optional_text(field(&data, "description")),
                ),
                None,
            )
        }
        "exa-search" => {
            if body.len() > EXA_MAX_RESPONSE_BYTES {
                return failure(502, "Exa fetch failed");
            }
            let Ok(json) = std::str::from_utf8(body)
                .map_err(|_| ())
                .and_then(|text| serde_json::from_str::<Value>(text).map_err(|_| ()))
            else {
                return failure(502, "Exa fetch failed");
            };
            let first = json
                .get("results")
                .and_then(Value::as_array)
                .and_then(|results| results.first());
            let valid = json
                .get("results")
                .and_then(Value::as_array)
                .is_some_and(|results| {
                    !results.is_empty()
                        && results.iter().all(|result| {
                            result.is_object()
                                && result.get("text").is_some_and(Value::is_string)
                                && result
                                    .get("title")
                                    .is_none_or(|title| title.is_null() || title.is_string())
                        })
                });
            let Some(first) = first.filter(|_| valid) else {
                return failure(502, "Exa fetch returned an invalid result");
            };
            let text = first["text"].as_str().unwrap_or_default();
            let title = first
                .get("title")
                .and_then(Value::as_str)
                .filter(|title| !title.is_empty())
                .map(str::to_owned);
            fetched(
                js_prefix(text, EXA_MAX_CHARACTERS).to_owned(),
                Vec::new(),
                metadata(title, None),
                None,
            )
        }
        _ => {
            let json = match parse_json(body) {
                Ok(json) => json,
                Err(outcome) => return outcome,
            };
            interpret_json(provider, call, &json, &metadata, &fetched)
        }
    }
}

type MetadataFn<'a> = &'a dyn Fn(Option<String>, Option<String>) -> Option<Metadata>;
type FetchedFn<'a> = &'a dyn Fn(String, Vec<String>, Option<Metadata>, Option<String>) -> Outcome;

fn interpret_json(
    provider: &str,
    call: &Call<'_>,
    json: &Value,
    metadata: MetadataFn<'_>,
    fetched: FetchedFn<'_>,
) -> Outcome {
    let empty = json!({});
    match provider {
        "firecrawl" => {
            if json.is_null() {
                return null_read("data");
            }
            let scraped = field(json, "data").unwrap_or(&empty);
            let content = match call.format {
                Format::Html => field(scraped, "html").map(js_string).unwrap_or_default(),
                Format::Links => match field(scraped, "links") {
                    Some(links) => serde_json::to_string(links).unwrap_or_default(),
                    None => "[]".to_owned(),
                },
                _ => field(scraped, "markdown")
                    .or_else(|| field(scraped, "content"))
                    .map(js_string)
                    .unwrap_or_default(),
            };
            let meta = field(scraped, "metadata");
            let screenshot = if call.format == Format::Screenshot {
                optional_text(field(scraped, "screenshot"))
            } else {
                None
            };
            fetched(
                content,
                string_list(field(scraped, "links")),
                metadata(
                    optional_text(meta.and_then(|meta| field(meta, "title"))),
                    optional_text(meta.and_then(|meta| field(meta, "description"))),
                ),
                screenshot,
            )
        }
        "tavily-search" => {
            if json.is_null() {
                return null_read("results");
            }
            let first = field(json, "results")
                .and_then(Value::as_array)
                .and_then(|results| results.first())
                .filter(|first| !first.is_null())
                .unwrap_or(&empty);
            let content = field(first, "raw_content")
                .or_else(|| field(first, "content"))
                .map(js_string)
                .unwrap_or_default();
            fetched(
                content,
                string_list(field(first, "links")),
                metadata(optional_text(field(first, "title")), None),
                None,
            )
        }
        "tinyfish" => {
            if json.is_null() {
                return null_read("results");
            }
            let result = field(json, "results")
                .and_then(Value::as_array)
                .and_then(|results| results.first())
                .filter(|result| js_truthy(result));
            let Some(result) = result else {
                let entry = field(json, "errors")
                    .and_then(Value::as_array)
                    .and_then(|errors| errors.first());
                let message = entry
                    .and_then(|entry| field(entry, "message").or_else(|| field(entry, "error")))
                    .map(js_string)
                    .unwrap_or_else(|| "TinyFish could not fetch the requested URL".to_owned());
                let message = crate::error_sanitization::sanitize_error_message(&message);
                return failure(502, &message);
            };
            fetched(
                field(result, "text").map(js_string).unwrap_or_default(),
                Vec::new(),
                metadata(
                    optional_text(field(result, "title")),
                    optional_text(field(result, "description")),
                ),
                None,
            )
        }
        "anysearch-search" => {
            if json.is_null() {
                return null_read("data");
            }
            let envelope = field(json, "data")
                .filter(|data| data.is_object())
                .unwrap_or(json);
            let code = json.get("code").filter(|code| code.is_number());
            if let Some(code) = code.filter(|code| code.as_f64() != Some(0.0)) {
                let error = field(json, "error_code")
                    .or_else(|| field(json, "message"))
                    .map(js_string)
                    .unwrap_or_else(|| js_string(code));
                let lowered = error.to_lowercase();
                let quota = ["quota", "exceed", "limit", "balance", "credit", "exhaust"]
                    .iter()
                    .any(|word| lowered.contains(word));
                let message = crate::error_sanitization::sanitize_error_message(&format!(
                    "AnySearch extract failed: {error}"
                ));
                return failure(if quota { 402 } else { 422 }, &message);
            }
            fetched(
                field(envelope, "content")
                    .map(js_string)
                    .unwrap_or_default(),
                Vec::new(),
                metadata(optional_text(field(envelope, "title")), None),
                None,
            )
        }
        _ => interpret_nimble(call, json, metadata, fetched),
    }
}

/// JavaScript truthiness of a JSON value.
fn js_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(number) => number.as_f64().is_some_and(|value| value != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

fn interpret_nimble(
    call: &Call<'_>,
    payload: &Value,
    metadata: MetadataFn<'_>,
    fetched: FetchedFn<'_>,
) -> Outcome {
    if payload.is_null() {
        return null_read("status");
    }
    let task_status = payload
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let task_code = payload.get("status_code").and_then(Value::as_f64);
    if (!task_status.is_empty() && task_status != "success")
        || task_code.is_some_and(|code| code >= 400.0)
    {
        let detail = if task_status.is_empty() {
            format!(
                "status {}",
                payload
                    .get("status_code")
                    .map(js_string)
                    .unwrap_or_default()
            )
        } else {
            task_status.to_owned()
        };
        let message = crate::error_sanitization::sanitize_error_message(&format!(
            "Nimble extraction did not succeed: {detail}"
        ));
        return failure(502, &message);
    }
    let empty = json!({});
    let data = field(payload, "data").unwrap_or(&empty);
    let read = |key: &str| field(data, key).map(js_string).unwrap_or_default();
    let links = string_list(field(data, "links"));
    let screenshot = read("screenshot");
    let screenshot_url = (call.format == Format::Screenshot && !screenshot.is_empty()).then(|| {
        if screenshot.starts_with("data:") {
            screenshot.clone()
        } else {
            format!("data:image/png;base64,{screenshot}")
        }
    });
    let requested = nimble_format(call.format);
    if !data
        .as_object()
        .is_some_and(|object| object.contains_key(requested))
    {
        let message = crate::error_sanitization::sanitize_error_message(&format!(
            "Nimble returned no {requested} content for the request"
        ));
        return failure(502, &message);
    }
    let content = match call.format {
        Format::Html => read("html"),
        Format::Links => serde_json::to_string(&links).unwrap_or_default(),
        Format::Screenshot => String::new(),
        Format::Markdown | Format::Text => read("markdown"),
    };
    let (title, description) = html_metadata(&read("html"));
    fetched(content, links, metadata(title, description), screenshot_url)
}

fn nimble_patterns() -> &'static [regex::Regex; 3] {
    static PATTERNS: std::sync::OnceLock<[regex::Regex; 3]> = std::sync::OnceLock::new();
    PATTERNS.get_or_init(|| {
        [
            regex::Regex::new(r"(?i)<title[^>]{0,200}>([^<]*)</title>").expect("static pattern"),
            regex::Regex::new(
                r#"(?i)<meta[^>]{0,200}name=["']description["'][^>]{0,200}content="([^"]*)""#,
            )
            .expect("static pattern"),
            regex::Regex::new(
                r#"(?i)<meta[^>]{0,200}name=["']description["'][^>]{0,200}content='([^']*)'"#,
            )
            .expect("static pattern"),
        ]
    })
}

/// Legacy nimble `parseHtmlMetadata`.
fn html_metadata(html: &str) -> (Option<String>, Option<String>) {
    if html.is_empty() {
        return (None, None);
    }
    let [title, double, single] = nimble_patterns();
    let capture = |pattern: &regex::Regex| {
        pattern
            .captures(html)
            .and_then(|captures| captures.get(1))
            .map(|found| found.as_str().to_owned())
    };
    let clean = |value: Option<String>| {
        value
            .map(|value| js_prefix(value.trim(), META_MAX_CHARS).to_owned())
            .filter(|value| !value.is_empty())
    };
    (
        clean(capture(title)),
        clean(capture(double).or_else(|| capture(single))),
    )
}

/// The account a provider call uses: its API base and key.
pub(crate) struct Account {
    base_url: String,
    api_key: Zeroizing<String>,
}

/// Legacy `getProviderCredentialsWithQuotaPreflight` for a web fetch
/// provider: credentials, the all-rate-limited stub, or nothing configured.
pub(crate) enum Lookup {
    Ready(Account),
    RateLimited(u64),
    Missing,
}

/// The authenticated caller of the route.
struct Caller {
    tenant_id: String,
    allowed_provider_ids: Vec<String>,
}

impl Caller {
    fn may_use(&self, provider_id: &str) -> bool {
        self.allowed_provider_ids.is_empty()
            || self
                .allowed_provider_ids
                .iter()
                .any(|allowed| allowed == provider_id)
    }
}

impl ControlPlane {
    /// The first usable account of a web fetch provider in the caller's
    /// tenant, in pool order. An account with a terminal status is skipped;
    /// one cooling down makes the provider rate limited when no other is free.
    async fn web_fetch_account(
        &self,
        caller: &Caller,
        provider: &str,
    ) -> Result<Lookup, &'static str> {
        if !crate::search_providers::is_search_only(provider) {
            return Ok(Lookup::Missing);
        }
        let accounts = {
            let snapshot = self.0.routes.read().await;
            let pools = match &*snapshot {
                RouteSnapshot::Legacy(pools) | RouteSnapshot::Current(_, pools) => pools,
                RouteSnapshot::Unavailable => return Err("provider route snapshot unavailable"),
            };
            pools
                .get(&(caller.tenant_id.clone(), provider.to_owned()))
                .cloned()
                .unwrap_or_default()
        };
        let now = u64::try_from(unix_time_ms()?).unwrap_or_default();
        let mut earliest: Option<u64> = None;
        for account in accounts
            .iter()
            .filter(|account| account.record.enabled && caller.may_use(&account.record.id))
        {
            let status = self
                .availability_for(&account.record.id)
                .await
                .status()
                .await
                .ok();
            if status
                .as_ref()
                .is_some_and(|status| status.terminal_status.is_some())
            {
                continue;
            }
            if let Some(until) = status
                .map(|status| status.connection_cooldown_until_unix_ms)
                .filter(|until| *until > now)
            {
                earliest = Some(earliest.map_or(until, |earliest| earliest.min(until)));
                continue;
            }
            let api_key = decrypt_async(
                &account.record.credential_ciphertext,
                &account.record.id,
                self.0.encryption_key.as_str(),
            )
            .await?;
            return Ok(Lookup::Ready(Account {
                base_url: account.record.upstream_url.clone(),
                api_key,
            }));
        }
        Ok(earliest.map_or(Lookup::Missing, Lookup::RateLimited))
    }
}

/// Send a prepared provider request to its resolved, checked and pinned host.
async fn send(provider: &str, call: &Call<'_>, prepared: Prepared, allow_local: bool) -> Outcome {
    let Ok(url) = reqwest::Url::parse(&prepared.url) else {
        return transport_failed(provider);
    };
    // A literal loopback base (a self-hosted Firecrawl) is allowed like a
    // literal loopback chat upstream.
    let allow_local = allow_local
        || match url.host() {
            Some(::url::Host::Ipv4(ip)) => ip.is_loopback(),
            Some(::url::Host::Ipv6(ip)) => ip.is_loopback(),
            _ => false,
        };
    if !fetch_url_allowed(&url, allow_local) {
        return transport_failed(provider);
    }
    let mut builder = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .connect_timeout(Duration::from_secs(10))
        .timeout(prepared.timeout);
    if let Some(::url::Host::Domain(domain)) = url.host() {
        let port = url.port_or_known_default().unwrap_or(443);
        let addresses: Vec<std::net::SocketAddr> = match tokio::time::timeout(
            Duration::from_secs(5),
            tokio::net::lookup_host((domain, port)),
        )
        .await
        {
            Ok(Ok(found)) => found.collect(),
            _ => return transport_failed(provider),
        };
        if addresses.is_empty()
            || addresses
                .iter()
                .any(|address| address_blocked(address.ip(), allow_local))
        {
            return transport_failed(provider);
        }
        builder = builder.resolve_to_addrs(domain, &addresses);
    }
    let Ok(client) = builder.build() else {
        return transport_failed(provider);
    };
    let mut request = if prepared.post {
        client.post(url)
    } else {
        client.get(url)
    };
    for (name, value) in &prepared.headers {
        request = request.header(*name, value);
    }
    if let Some(body) = &prepared.body {
        request = request.body(body.to_string());
    }
    let mut response = match request.send().await {
        Ok(response) => response,
        Err(error) if error.is_timeout() => return timed_out(provider),
        Err(_) => return transport_failed(provider),
    };
    let status = response.status().as_u16();
    let content_type = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    let limit = if provider == "exa-search" {
        EXA_MAX_RESPONSE_BYTES
    } else {
        MAX_RESPONSE_BYTES
    };
    let mut body = Vec::new();
    loop {
        match response.chunk().await {
            Ok(Some(chunk)) => {
                if body.len() + chunk.len() > limit {
                    return transport_failed(provider);
                }
                body.extend_from_slice(&chunk);
            }
            Ok(None) => break,
            Err(error) if error.is_timeout() => return timed_out(provider),
            Err(_) => return transport_failed(provider),
        }
    }
    interpret(provider, call, status, &content_type, &body)
}

/// Legacy `handleWebFetch` for one provider and account.
async fn execute(provider: &str, call: &Call<'_>, account: &Account, allow_local: bool) -> Outcome {
    match prepare(
        provider,
        call,
        &account.base_url,
        Some(account.api_key.as_str()),
    ) {
        Plan::Done(outcome) => outcome,
        Plan::Send(prepared) => send(provider, call, prepared, allow_local).await,
    }
}

/// Legacy `isRetryableWebFetchStatus`.
fn retryable(provider: &str, status: u16) -> bool {
    status == 429 || (matches!(status, 402 | 403) && QUOTA_STATUS_PROVIDERS.contains(&provider))
}

fn with_cors(mut response: Response) -> Response {
    let headers = response.headers_mut();
    headers.insert(
        "access-control-allow-methods",
        HeaderValue::from_static("POST, OPTIONS"),
    );
    headers.insert(
        "access-control-allow-headers",
        HeaderValue::from_static("*"),
    );
    response
}

/// Legacy `formatRetryAfter` of a remaining time.
fn retry_after_human(remaining_ms: u64) -> String {
    let total = remaining_ms.div_ceil(1000);
    let (hours, minutes, seconds) = (total / 3600, (total % 3600) / 60, total % 60);
    let mut parts = Vec::new();
    if hours > 0 {
        parts.push(format!("{hours}h"));
    }
    if minutes > 0 {
        parts.push(format!("{minutes}m"));
    }
    if seconds > 0 || parts.is_empty() {
        parts.push(format!("{seconds}s"));
    }
    format!("reset after {}", parts.join(" "))
}

/// Legacy `rateLimitedProviderResponse` (`unavailableResponse` 429 with the
/// earliest account reset).
fn rate_limited(provider: &str, until_ms: u64) -> Response {
    let now = u64::try_from(unix_time_ms().unwrap_or_default()).unwrap_or_default();
    let remaining = until_ms.saturating_sub(now);
    let message = crate::error_sanitization::sanitize_error_message(&format!(
        "[{provider}] All accounts rate limited ({})",
        retry_after_human(remaining)
    ));
    let mut error = json!({"message":message});
    let mut retry_after = 1;
    if remaining > 0 {
        retry_after = remaining.div_ceil(1000).max(1);
        error["retry_after"] = json!(retry_after);
        error["reset_at"] = json!(chrono::DateTime::from_timestamp_millis(
            i64::try_from(until_ms).unwrap_or_default()
        )
        .unwrap_or_default()
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true));
    }
    let mut response =
        (StatusCode::TOO_MANY_REQUESTS, Json(json!({"error":error}))).into_response();
    response
        .headers_mut()
        .insert(header::RETRY_AFTER, HeaderValue::from(retry_after));
    response
}

/// Legacy `unavailableResponse(429, ...)` once every provider is exhausted.
fn pool_exhausted() -> Response {
    let mut response = (
        StatusCode::TOO_MANY_REQUESTS,
        Json(json!({"error":{
            "message":"All configured web-fetch providers are rate limited or quota-exhausted"
        }})),
    )
        .into_response();
    response
        .headers_mut()
        .insert(header::RETRY_AFTER, HeaderValue::from_static("1"));
    response
}

/// Why a caller was refused.
enum CallerRefusal {
    PolicyUnavailable,
    InvalidKey,
    CategoryDenied,
}

impl CallerRefusal {
    fn response(&self) -> Response {
        match self {
            Self::PolicyUnavailable => crate::error(
                StatusCode::SERVICE_UNAVAILABLE,
                "Client key policy unavailable",
            ),
            Self::InvalidKey => crate::error(StatusCode::UNAUTHORIZED, "Invalid API key"),
            Self::CategoryDenied => crate::legacy_error_response(
                StatusCode::FORBIDDEN,
                "Endpoint category \"web-fetch\" is not allowed for this API key",
            ),
        }
    }
}

/// The client key of a request, with the legacy `web-fetch` endpoint
/// allowlist (no schedule, budget or rate limit, like the files routes).
async fn caller(
    control: &ControlPlane,
    state: &ProxyState,
    headers: &HeaderMap,
) -> Result<Caller, CallerRefusal> {
    let policies = control
        .client_policies()
        .await
        .map_err(|_| CallerRefusal::PolicyUnavailable)?;
    let clients = policies.as_deref().unwrap_or(state.clients.as_ref());
    let policy = clients
        .authenticate(headers, ProviderProtocol::OpenAi)
        .ok_or(CallerRefusal::InvalidKey)?;
    if !policy.endpoint_category_allowed("web-fetch") {
        return Err(CallerRefusal::CategoryDenied);
    }
    Ok(Caller {
        tenant_id: policy.identity().map_or_else(
            || "red".to_owned(),
            |identity| identity.tenant_id.to_string(),
        ),
        allowed_provider_ids: policy.allowed_provider_ids().to_vec(),
    })
}

/// Legacy `OPTIONS /v1/web/fetch`.
pub async fn web_fetch_options() -> Response {
    with_cors(StatusCode::OK.into_response())
}

/// Legacy `POST /v1/web/fetch`.
pub async fn web_fetch(State(state): State<ProxyState>, request: Request) -> Response {
    let Some(control) = state.control_plane.clone() else {
        return crate::error(StatusCode::NOT_FOUND, "Management API is disabled");
    };
    let caller = match caller(&control, &state, request.headers()).await {
        Ok(caller) => caller,
        Err(refusal) => return refusal.response(),
    };
    let legacy_header = request
        .headers()
        .get("x-9router-compat")
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    let Some((_, bytes)) = crate::read_route_body(&state, request).await else {
        return crate::error(StatusCode::PAYLOAD_TOO_LARGE, "Request body too large");
    };
    let Ok(body) = serde_json::from_slice::<Value>(&bytes) else {
        return crate::legacy_error_response(StatusCode::BAD_REQUEST, "Invalid JSON body");
    };
    let Some(fetch) = parse_request(&body) else {
        return crate::legacy_error_response(StatusCode::BAD_REQUEST, "Invalid request");
    };
    let Some(resolution) = resolve_model(
        fetch.provider.as_deref(),
        fetch.model.as_deref(),
        legacy_header.as_deref(),
    ) else {
        return crate::legacy_error_response(
            StatusCode::BAD_REQUEST,
            "Unknown or conflicting web-fetch model",
        );
    };
    let lookup = |provider: &'static str| {
        let control = control.clone();
        let caller = &caller;
        async move { control.web_fetch_account(caller, provider).await }
    };
    // Resolve the provider and its account (explicit never falls back).
    let mut tried: Vec<&'static str> = Vec::new();
    let (mut provider, mut account, explicit) = match resolution.provider {
        Some(provider) => match lookup(provider).await {
            Err(_) => return route_unavailable(),
            Ok(Lookup::RateLimited(until)) => return rate_limited(provider, until),
            Ok(Lookup::Missing) => {
                return crate::legacy_error_response(
                    StatusCode::BAD_REQUEST,
                    &format!(
                        "No credentials configured for web-fetch provider: {provider}. Add an API key for \"{provider}\" in the dashboard."
                    ),
                )
            }
            Ok(Lookup::Ready(account)) => (provider, account, true),
        },
        None => {
            let mut first_limited = None;
            let mut selected = None;
            for provider in PROVIDERS {
                if EXPLICIT_ONLY.contains(&provider) {
                    continue;
                }
                match lookup(provider).await {
                    Err(_) => return route_unavailable(),
                    Ok(Lookup::RateLimited(until)) => {
                        if first_limited.is_none() {
                            first_limited = Some((provider, until));
                        }
                    }
                    Ok(Lookup::Missing) => {}
                    Ok(Lookup::Ready(account)) => {
                        selected = Some((provider, account));
                        break;
                    }
                }
            }
            match (selected, first_limited) {
                (Some((provider, account)), _) => (provider, account, false),
                (None, Some((provider, until))) => return rate_limited(provider, until),
                (None, None) => {
                    return crate::legacy_error_response(
                        StatusCode::BAD_REQUEST,
                        &format!(
                            "No credentials configured for any web-fetch provider. Add an API key for one of: {}.",
                            PROVIDERS.join(", ")
                        ),
                    )
                }
            }
        }
    };
    tried.push(provider);
    let call = Call {
        url: &fetch.url,
        format: fetch.format.transport(),
        depth: fetch.depth,
        wait_for_selector: fetch.wait_for_selector.as_deref(),
        // 9router exposes the page title by default.
        include_metadata: fetch.include_metadata || resolution.legacy_response,
    };
    let allow_local = control.0.allow_private;
    let started = Instant::now();
    let mut outcome = execute(provider, &call, &account, allow_local).await;
    // Legacy executeWithFallback: walk the rest of the pool on a retryable
    // failure; an explicit provider surfaces its own error.
    loop {
        let retry = matches!(&outcome, Outcome::Failed(status, _) if !explicit && retryable(provider, *status));
        if !retry {
            break;
        }
        let mut next = None;
        for candidate in PROVIDERS {
            if EXPLICIT_ONLY.contains(&candidate) || tried.contains(&candidate) {
                continue;
            }
            tried.push(candidate);
            match lookup(candidate).await {
                Err(_) => return route_unavailable(),
                Ok(Lookup::Ready(found)) => {
                    next = Some((candidate, found));
                    break;
                }
                Ok(_) => {}
            }
        }
        let Some((candidate, found)) = next else {
            return pool_exhausted();
        };
        provider = candidate;
        account = found;
        outcome = execute(provider, &call, &account, allow_local).await;
    }
    let upstream_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    let fetched = match outcome {
        Outcome::Failed(status, message) => {
            let status = StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY);
            return with_cors(
                (
                    status,
                    Json(json!({"error":{"message":message,"type":"web_fetch_error"}})),
                )
                    .into_response(),
            );
        }
        Outcome::Fetched(fetched) => fetched.limit(fetch.max_characters),
    };
    let body = if resolution.legacy_response {
        let response_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        fetched.nine_router(fetch.format.as_str(), response_ms, upstream_ms)
    } else {
        fetched.to_json()
    };
    with_cors((StatusCode::OK, Json(body)).into_response())
}

fn route_unavailable() -> Response {
    crate::error(
        StatusCode::SERVICE_UNAVAILABLE,
        "Provider routes are unavailable",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn oracle() -> Value {
        serde_json::from_str(include_str!("web_fetch_oracle.json")).unwrap()
    }

    fn outcome_json(outcome: &Outcome) -> Value {
        match outcome {
            Outcome::Fetched(fetched) => json!({"success":true,"data":fetched.to_json()}),
            Outcome::Failed(status, message) => {
                json!({"success":false,"status":status,"error":message})
            }
        }
    }

    #[test]
    fn the_route_schema_follows_the_legacy_zod_schema() {
        for case in oracle()["schema"].as_array().unwrap() {
            let parsed = parse_request(&case["body"]);
            assert_eq!(parsed.is_some(), case["ok"].as_bool().unwrap(), "{case}");
            let (Some(parsed), Some(data)) = (parsed, case["data"].as_object()) else {
                continue;
            };
            assert_eq!(parsed.url, data["url"].as_str().unwrap());
            assert_eq!(parsed.format.as_str(), data["format"].as_str().unwrap());
            assert_eq!(
                parsed.max_characters,
                data["max_characters"].as_u64().unwrap()
            );
            assert_eq!(u64::from(parsed.depth), data["depth"].as_u64().unwrap());
            assert_eq!(
                parsed.include_metadata,
                data["include_metadata"].as_bool().unwrap()
            );
            assert_eq!(
                parsed.provider.as_deref(),
                data.get("provider").and_then(Value::as_str)
            );
            assert_eq!(
                parsed.model.as_deref(),
                data.get("model").and_then(Value::as_str)
            );
            assert_eq!(
                parsed.wait_for_selector.as_deref(),
                data.get("wait_for_selector").and_then(Value::as_str)
            );
        }
    }

    #[test]
    fn nine_router_models_resolve_like_the_legacy_compat_layer() {
        for case in oracle()["resolution"].as_array().unwrap() {
            let resolved = resolve_model(
                case["provider"].as_str(),
                case["model"].as_str(),
                case["header"].as_str(),
            );
            let expected = &case["out"];
            match resolved {
                None => assert_eq!(expected["ok"], false, "{case}"),
                Some(resolution) => {
                    assert_eq!(expected["ok"], true, "{case}");
                    assert_eq!(
                        resolution.provider,
                        expected.get("provider").and_then(Value::as_str),
                        "{case}"
                    );
                    assert_eq!(
                        Value::Bool(resolution.legacy_response),
                        expected["legacyResponse"],
                        "{case}"
                    );
                }
            }
        }
    }

    fn sample(provider: &str, content: &str, metadata: &Value) -> Fetched {
        Fetched {
            provider: resolve_provider_name(provider),
            url: "https://example.com/page".to_owned(),
            content: content.to_owned(),
            links: vec!["https://example.com/a".to_owned()],
            metadata: metadata.as_object().map(|object| Metadata {
                title: object
                    .get("title")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                description: object
                    .get("description")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                truncated: object.get("truncated") == Some(&Value::Bool(true)),
            }),
            screenshot_url: None,
        }
    }

    #[test]
    fn responses_are_limited_and_adapted_like_the_legacy_route() {
        let oracle = oracle();
        for case in oracle["nine_router"].as_array().unwrap() {
            let fetched = sample(
                case["provider"].as_str().unwrap(),
                "héllo wörld",
                &case["metadata"],
            );
            assert_eq!(
                fetched.nine_router(case["format"].as_str().unwrap(), 12, 7),
                case["out"],
                "{case}"
            );
        }
        for case in oracle["limits"].as_array().unwrap() {
            let fetched = sample(
                "firecrawl",
                case["content"].as_str().unwrap(),
                &case["metadata"],
            )
            .limit(case["max"].as_u64().unwrap());
            assert_eq!(fetched.to_json(), case["out"], "{case}");
        }
        assert_eq!(js_prefix("a😀b", 2), "a");
        assert_eq!(js_prefix("a😀b", 3), "a😀");
    }

    #[test]
    fn executors_send_and_read_like_the_legacy_executors() {
        let oracle = oracle();
        let mut checked = 0;
        for case in oracle["executors"].as_array().unwrap() {
            let provider = case["provider"].as_str().unwrap();
            if !crate::search_providers::is_search_only(provider) {
                continue;
            }
            let request = &case["request"];
            let url = request["url"]
                .as_str()
                .unwrap_or("https://example.com/page");
            let format = Format::parse(request["format"].as_str().unwrap()).unwrap();
            let call = Call {
                url,
                format,
                depth: request["depth"].as_u64().unwrap_or(0) as u8,
                wait_for_selector: request["wait_for_selector"].as_str(),
                include_metadata: request["include_metadata"].as_bool().unwrap_or(false),
            };
            let credentials = &case["credentials"];
            let base = credentials["baseUrl"]
                .as_str()
                .or_else(|| credentials["providerSpecificData"]["baseUrl"].as_str())
                .map(|base| crate::search_providers::normalize_base_url(base).unwrap())
                .unwrap_or_else(|| {
                    crate::search_providers::default_base_url(provider)
                        .unwrap()
                        .to_owned()
                });
            let plan = prepare(provider, &call, &base, credentials["apiKey"].as_str());
            let outcome = match (plan, case["sent"].as_object()) {
                (Plan::Done(outcome), None) => outcome,
                (Plan::Send(prepared), Some(sent)) => {
                    assert_eq!(
                        reqwest::Url::parse(&prepared.url).unwrap(),
                        reqwest::Url::parse(sent["url"].as_str().unwrap()).unwrap(),
                        "{case}"
                    );
                    assert_eq!(
                        if prepared.post { "POST" } else { "GET" },
                        sent["method"].as_str().unwrap(),
                        "{case}"
                    );
                    let mut headers: Vec<(String, String)> = prepared
                        .headers
                        .iter()
                        .map(|(name, value)| (name.to_ascii_lowercase(), value.clone()))
                        .collect();
                    headers.sort();
                    let mut expected: Vec<(String, String)> = sent["headers"]
                        .as_object()
                        .unwrap()
                        .iter()
                        .map(|(name, value)| {
                            (
                                name.to_ascii_lowercase(),
                                value.as_str().unwrap().to_owned(),
                            )
                        })
                        .collect();
                    expected.sort();
                    assert_eq!(headers, expected, "{case}");
                    assert_eq!(prepared.body.unwrap_or(Value::Null), sent["body"], "{case}");
                    let upstream = &case["upstream"];
                    interpret(
                        provider,
                        &call,
                        upstream["status"].as_u64().unwrap() as u16,
                        upstream["contentType"].as_str().unwrap(),
                        upstream["body"].as_str().unwrap().as_bytes(),
                    )
                }
                (plan, _) => panic!("{case}: unexpected plan {plan:?}"),
            };
            assert_eq!(outcome_json(&outcome), case["result"], "{case}");
            checked += 1;
        }
        assert!(checked > 50, "{checked}");
    }

    #[test]
    fn exa_text_is_cut_at_its_character_limit() {
        let call = Call {
            url: "https://example.com/page",
            format: Format::Markdown,
            depth: 0,
            wait_for_selector: None,
            include_metadata: false,
        };
        let body = json!({"results":[{"text":"t".repeat(EXA_MAX_CHARACTERS + 10)}]}).to_string();
        let Outcome::Fetched(fetched) = interpret(
            "exa-search",
            &call,
            200,
            "application/json",
            body.as_bytes(),
        ) else {
            panic!("exa answer refused");
        };
        assert_eq!(fetched.content.len(), EXA_MAX_CHARACTERS);
    }

    #[test]
    fn rate_limited_answers_carry_the_legacy_reset() {
        assert_eq!(retry_after_human(0), "reset after 0s");
        assert_eq!(retry_after_human(1), "reset after 1s");
        assert_eq!(retry_after_human(3_661_000), "reset after 1h 1m 1s");
        assert_eq!(retry_after_human(120_000), "reset after 2m");
        assert!(retryable("firecrawl", 402));
        assert!(retryable("jina-reader", 429));
        assert!(!retryable("jina-reader", 403));
    }
}
