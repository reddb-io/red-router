//! Legacy `/v1/search` (`src/app/api/v1/search/route.ts`, its
//! `nineRouterCompat.ts`, `open-sse/config/searchRegistry.ts`,
//! `open-sse/services/searchCache.ts` and `open-sse/handlers/search.ts`).
//!
//! The route keeps the legacy order: the prompt injection guard, the
//! `v1SearchSchema` checks with the first field's message, the 9router model,
//! the `search` endpoint category, then the provider. An explicit provider
//! uses its own credentials; auto-select takes the cheapest provider that
//! serves the search type and has an account, then the cheapest other one as
//! the failover for a retriable failure. Answers are cached per query,
//! provider and options for the provider's TTL, with concurrent identical
//! requests sharing one provider call, and a provider answer is accounted as
//! one search unit at the registry's per-query cost. The provider call goes
//! through the account's registry proxy, like the legacy `resolveSearchProxy`.
//!
//! Served providers: serper-search, brave-search, exa-search, tavily-search,
//! nimble-search, linkup-search, searchapi-search and youcom-search. The
//! others answer like a provider without an account.
use super::proxy_subscriptions::{address_blocked, fetch_url_allowed};
use super::*;
use serde_json::{json, Map, Value};

/// Legacy `GLOBAL_TIMEOUT_MS`: the primary and failover share it.
const GLOBAL_TIMEOUT: Duration = Duration::from_secs(15);
/// Legacy `NON_RETRIABLE`: these never move to the failover provider.
const NON_RETRIABLE: [u16; 4] = [400, 401, 403, 404];
/// Legacy `MAX_CACHE_ENTRIES`.
const MAX_CACHE_ENTRIES: usize = 500;
const MAX_RESPONSE_BYTES: usize = 8 * 1024 * 1024;

/// One entry of the legacy `SEARCH_PROVIDERS` registry.
#[derive(Debug)]
pub(crate) struct SearchProvider {
    pub(crate) id: &'static str,
    pub(crate) name: &'static str,
    pub(crate) cost_per_query: f64,
    pub(crate) search_types: &'static [&'static str],
    pub(crate) max_max_results: u64,
    pub(crate) timeout_ms: u64,
    pub(crate) cache_ttl_ms: u64,
    pub(crate) fallback_only: bool,
    pub(crate) auth_none: bool,
    pub(crate) disabled: bool,
    /// Whether this daemon has the provider's request builder.
    pub(crate) served: bool,
}

const WEB: &[&str] = &["web"];
const WEB_NEWS: &[&str] = &["web", "news"];
const X: &[&str] = &["x"];

macro_rules! provider {
    ($id:literal, $name:literal, $cost:expr, $types:expr, $max:expr, $timeout:expr, $ttl:expr, $fallback:expr, $none:expr, $served:expr) => {
        SearchProvider {
            id: $id,
            name: $name,
            cost_per_query: $cost,
            search_types: $types,
            max_max_results: $max,
            timeout_ms: $timeout,
            cache_ttl_ms: $ttl,
            fallback_only: $fallback,
            auth_none: $none,
            disabled: false,
            served: $served,
        }
    };
}

/// Legacy `SEARCH_PROVIDERS`, in registry order.
pub(crate) static PROVIDERS: [SearchProvider; 21] = [
    provider!(
        "serper-search",
        "Serper Search",
        0.001,
        WEB_NEWS,
        100,
        10_000,
        300_000,
        false,
        false,
        true
    ),
    provider!(
        "brave-search",
        "Brave Search",
        0.005,
        WEB_NEWS,
        20,
        10_000,
        300_000,
        false,
        false,
        true
    ),
    provider!(
        "perplexity-search",
        "Perplexity Search",
        0.005,
        WEB,
        20,
        10_000,
        300_000,
        false,
        false,
        false
    ),
    provider!(
        "exa-search",
        "Exa Search",
        0.007,
        WEB_NEWS,
        100,
        10_000,
        300_000,
        false,
        false,
        true
    ),
    provider!(
        "tavily-search",
        "Tavily Search",
        0.008,
        WEB_NEWS,
        20,
        10_000,
        300_000,
        false,
        false,
        true
    ),
    provider!(
        "nimble-search",
        "Nimble Search",
        0.005,
        WEB_NEWS,
        100,
        10_000,
        300_000,
        false,
        false,
        true
    ),
    provider!(
        "firecrawl",
        "Firecrawl",
        0.002,
        WEB_NEWS,
        100,
        30_000,
        300_000,
        false,
        false,
        false
    ),
    provider!(
        "google-pse-search",
        "Google Programmable Search",
        0.005,
        WEB_NEWS,
        10,
        10_000,
        300_000,
        false,
        false,
        false
    ),
    provider!(
        "linkup-search",
        "Linkup Search",
        0.005,
        WEB,
        50,
        10_000,
        300_000,
        false,
        false,
        true
    ),
    provider!(
        "searchapi-search",
        "SearchAPI",
        0.004,
        WEB_NEWS,
        100,
        10_000,
        300_000,
        false,
        false,
        true
    ),
    provider!(
        "youcom-search",
        "You.com Search",
        0.005,
        WEB_NEWS,
        100,
        10_000,
        300_000,
        false,
        false,
        true
    ),
    provider!(
        "searxng-search",
        "SearXNG Search",
        0.0,
        WEB_NEWS,
        50,
        10_000,
        180_000,
        true,
        true,
        false
    ),
    provider!(
        "ollama-search",
        "Ollama Search",
        0.0,
        WEB,
        10,
        10_000,
        300_000,
        false,
        false,
        false
    ),
    provider!(
        "zai-search",
        "Z.AI Coding Plan Search",
        0.0,
        WEB,
        50,
        10_000,
        300_000,
        false,
        false,
        false
    ),
    provider!(
        "glm-search",
        "GLM Coding Plan Search",
        0.0,
        WEB,
        50,
        10_000,
        300_000,
        true,
        false,
        false
    ),
    provider!(
        "jina-search",
        "Jina Search (s.jina.ai)",
        0.002,
        WEB,
        50,
        15_000,
        300_000,
        false,
        false,
        false
    ),
    provider!(
        "context7",
        "Context7 (library docs)",
        0.0,
        WEB,
        20,
        10_000,
        300_000,
        true,
        true,
        false
    ),
    provider!(
        "duckduckgo-free",
        "DuckDuckGo (free)",
        0.0,
        WEB,
        25,
        10_000,
        300_000,
        true,
        true,
        false
    ),
    provider!(
        "x-search",
        "X Search (Grok)",
        0.0,
        X,
        20,
        60_000,
        300_000,
        false,
        false,
        false
    ),
    provider!(
        "xquik-search",
        "Xquik X Search",
        0.0,
        X,
        100,
        10_000,
        60_000,
        true,
        false,
        false
    ),
    provider!(
        "anysearch-search",
        "AnySearch",
        0.0,
        WEB,
        10,
        10_000,
        300_000,
        true,
        false,
        false
    ),
];

/// Legacy `SEARCH_PROVIDER_ALIASES` (request-only).
fn alias(id: &str) -> &str {
    match id {
        "jina-ai" | "jina" => "jina-search",
        "brave" => "brave-search",
        "serper" => "serper-search",
        "perplexity" => "perplexity-search",
        "exa" => "exa-search",
        "tavily" => "tavily-search",
        "google-pse" | "gpse" => "google-pse-search",
        "linkup" => "linkup-search",
        "ollama" => "ollama-search",
        "searchapi" => "searchapi-search",
        "youcom" => "youcom-search",
        "searxng" => "searxng-search",
        "zai" => "zai-search",
        "glm" => "glm-search",
        "duckduckgo" => "duckduckgo-free",
        "ctx7" | "c7" => "context7",
        "x_search" | "x" => "x-search",
        "xquik" | "xquik_search" => "xquik-search",
        "anysearch" | "anysearch_search" => "anysearch-search",
        other => other,
    }
}

/// Legacy `resolveSearchProvider`.
pub(crate) fn resolve_provider(id: &str) -> Option<&'static SearchProvider> {
    let id = alias(id);
    PROVIDERS.iter().find(|provider| provider.id == id)
}

fn supports(provider: &SearchProvider, search_type: &str) -> bool {
    provider.search_types.contains(&search_type)
}

/// Legacy `selectProvider` without an explicit provider: the cheapest
/// provider (registry order on ties) that is not fallback-only.
pub(crate) fn cheapest(search_type: &str) -> Option<&'static SearchProvider> {
    by_cost(search_type, false).into_iter().next()
}

/// Providers serving the type, by cost (a stable sort, like the legacy one).
fn by_cost(search_type: &str, fallback_only: bool) -> Vec<&'static SearchProvider> {
    let mut providers: Vec<_> = PROVIDERS
        .iter()
        .filter(|provider| {
            provider.fallback_only == fallback_only && supports(provider, search_type)
        })
        .collect();
    providers.sort_by(|a, b| a.cost_per_query.total_cmp(&b.cost_per_query));
    providers
}

/// Legacy `resolveNineRouterSearchModel`: the provider, or the 400 reason.
pub(crate) fn resolve_model(
    model: Option<&str>,
    provider: Option<&str>,
) -> Result<Option<String>, &'static str> {
    let Some(model) = model.filter(|model| !model.is_empty()) else {
        return Ok(provider.map(str::to_owned));
    };
    if model == "search-combo" {
        return Err("Configured search-combo routing is not available");
    }
    let found = resolve_provider(model.strip_suffix("/search").unwrap_or(model));
    let requested = provider.map(resolve_provider);
    match (found, requested) {
        (None, _) => Err("Unknown or conflicting search model"),
        (Some(found), Some(requested)) if requested.map(|r| r.id) != Some(found.id) => {
            Err("Unknown or conflicting search model")
        }
        (Some(found), _) => Ok(Some(found.id.to_owned())),
    }
}

/// `content` of the request after the schema defaults.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ContentOptions {
    pub(crate) snippet: bool,
    pub(crate) full_page: bool,
    pub(crate) format: String,
    pub(crate) max_characters: Option<u64>,
}

/// `filters` of the request.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Filters {
    pub(crate) include_domains: Option<Vec<String>>,
    pub(crate) exclude_domains: Option<Vec<String>>,
    pub(crate) safe_search: Option<String>,
}

/// A body `v1SearchSchema` accepts, with its defaults.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct SearchRequest {
    pub(crate) query: String,
    pub(crate) provider: Option<String>,
    pub(crate) model: Option<String>,
    pub(crate) max_results: u64,
    pub(crate) search_type: String,
    pub(crate) offset: u64,
    pub(crate) country: Option<String>,
    pub(crate) language: Option<String>,
    pub(crate) time_range: Option<String>,
    pub(crate) content: Option<ContentOptions>,
    pub(crate) filters: Option<Filters>,
    pub(crate) provider_options: Option<Map<String, Value>>,
    pub(crate) strict_filters: bool,
}

/// The JavaScript `length` of a string (UTF-16 code units).
fn js_length(text: &str) -> usize {
    text.encode_utf16().count()
}

/// Zod's name for the type it received.
fn received(value: Option<&Value>) -> &'static str {
    match value {
        None => "undefined",
        Some(Value::Null) => "null",
        Some(Value::Bool(_)) => "boolean",
        Some(Value::Number(_)) => "number",
        Some(Value::String(_)) => "string",
        Some(Value::Array(_)) => "array",
        Some(Value::Object(_)) => "object",
    }
}

fn expected(field: &str, kind: &str, value: Option<&Value>) -> String {
    format!(
        "{field}: Invalid input: expected {kind}, received {}",
        received(value)
    )
}

/// JavaScript whitespace for `String.prototype.trim`.
fn js_space(character: char) -> bool {
    character.is_whitespace() || character == '\u{feff}'
}

/// JavaScript `Number(value)` for a JSON value.
fn js_number(value: &Value) -> f64 {
    match value {
        Value::Null => 0.0,
        Value::Bool(value) => f64::from(u8::from(*value)),
        Value::Number(number) => number.as_f64().unwrap_or(f64::NAN),
        Value::String(text) => string_number(text),
        Value::Array(items) => match items.as_slice() {
            [] => 0.0,
            [single] if !single.is_array() && !single.is_object() => match single {
                Value::Null => 0.0,
                other => string_number(&match other {
                    Value::String(text) => text.clone(),
                    other => other.to_string(),
                }),
            },
            _ => f64::NAN,
        },
        Value::Object(_) => f64::NAN,
    }
}

fn string_number(text: &str) -> f64 {
    let text = text.trim_matches(js_space);
    if text.is_empty() {
        return 0.0;
    }
    for (prefix, radix) in [
        ("0x", 16),
        ("0X", 16),
        ("0o", 8),
        ("0O", 8),
        ("0b", 2),
        ("0B", 2),
    ] {
        if let Some(digits) = text.strip_prefix(prefix) {
            return u64::from_str_radix(digits, radix).map_or(f64::NAN, |value| value as f64);
        }
    }
    match text {
        "Infinity" | "+Infinity" => return f64::INFINITY,
        "-Infinity" => return f64::NEG_INFINITY,
        _ => {}
    }
    let numeric = text
        .trim_start_matches(['+', '-'])
        .chars()
        .all(|character| {
            character.is_ascii_digit() || matches!(character, '.' | 'e' | 'E' | '+' | '-')
        });
    if !numeric || text.contains("..") {
        return f64::NAN;
    }
    text.parse::<f64>().unwrap_or(f64::NAN)
}

/// `z.coerce.number().int().min(min).max(max)`.
fn coerced_int(field: &str, value: &Value, min: f64, max: Option<f64>) -> Result<u64, String> {
    let number = js_number(value);
    if number.is_nan() {
        return Err(format!(
            "{field}: Invalid input: expected number, received NaN"
        ));
    }
    if !number.is_finite() || number.fract() != 0.0 {
        return Err(format!(
            "{field}: Invalid input: expected int, received number"
        ));
    }
    if number < min {
        return Err(format!("{field}: Too small: expected number to be >={min}"));
    }
    if let Some(max) = max.filter(|max| number > *max) {
        return Err(format!("{field}: Too big: expected number to be <={max}"));
    }
    Ok(number as u64)
}

fn option_list(options: &[&str]) -> String {
    options
        .iter()
        .map(|option| format!("\"{option}\""))
        .collect::<Vec<_>>()
        .join("|")
}

/// An optional `z.enum`: absent is none.
fn enumerated(
    field: &str,
    value: Option<&Value>,
    options: &[&str],
) -> Result<Option<String>, String> {
    match value {
        None => Ok(None),
        Some(Value::String(text)) if options.contains(&text.as_str()) => Ok(Some(text.clone())),
        Some(_) => Err(format!(
            "{field}: Invalid option: expected one of {}",
            option_list(options)
        )),
    }
}

/// An optional string with length bounds (UTF-16 units).
fn bounded_string(
    field: &str,
    value: Option<&Value>,
    min: usize,
    max: Option<usize>,
) -> Result<Option<String>, String> {
    match value {
        None => Ok(None),
        Some(Value::String(text)) => {
            let length = js_length(text);
            if length < min {
                return Err(format!(
                    "{field}: Too small: expected string to have >={min} characters"
                ));
            }
            if let Some(max) = max.filter(|max| length > *max) {
                return Err(format!(
                    "{field}: Too big: expected string to have <={max} characters"
                ));
            }
            Ok(Some(text.clone()))
        }
        Some(other) => Err(expected(field, "string", Some(other))),
    }
}

fn boolean(field: &str, value: Option<&Value>, default: bool) -> Result<bool, String> {
    match value {
        None => Ok(default),
        Some(Value::Bool(value)) => Ok(*value),
        Some(other) => Err(expected(field, "boolean", Some(other))),
    }
}

fn domains(field: &str, value: Option<&Value>) -> Result<Option<Vec<String>>, String> {
    let Some(value) = value else {
        return Ok(None);
    };
    let Value::Array(items) = value else {
        return Err(expected(field, "array", Some(value)));
    };
    let mut domains = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        let element = format!("{field}.{index}");
        domains.push(bounded_string(&element, Some(item), 0, Some(253))?.unwrap_or_default());
    }
    if items.len() > 20 {
        return Err(format!(
            "{field}: Too big: expected array to have <=20 items"
        ));
    }
    Ok(Some(domains))
}

fn object<'a>(
    field: &str,
    value: Option<&'a Value>,
) -> Result<Option<&'a Map<String, Value>>, String> {
    match value {
        None => Ok(None),
        Some(Value::Object(object)) => Ok(Some(object)),
        Some(other) => Err(expected(field, "object", Some(other))),
    }
}

/// Legacy `v1SearchSchema` (with its provider preprocessing) and
/// `formatValidationMessage`: the request, or the first issue's message.
pub(crate) fn parse_request(body: &Value) -> Result<SearchRequest, String> {
    let Value::Object(raw) = body else {
        return Err(format!(
            "Invalid input: expected object, received {}",
            received(Some(body))
        ));
    };
    let mut raw = raw.clone();
    let provider_alias = match raw.get("provider").and_then(Value::as_str) {
        Some("x_search") => Some("x-search"),
        Some("xquik" | "xquik_search") => Some("xquik-search"),
        Some("anysearch" | "anysearch_search") => Some("anysearch-search"),
        _ => None,
    };
    if let Some(provider) = provider_alias {
        raw.insert("provider".to_owned(), json!(provider));
    }
    if matches!(
        raw.get("provider").and_then(Value::as_str),
        Some("x-search" | "xquik-search")
    ) {
        raw.insert("search_type".to_owned(), json!("x"));
    }
    let query = match raw.get("query") {
        Some(Value::String(query)) => {
            let query = query.trim_matches(js_space);
            if js_length(query) < 1 {
                return Err("query: Query is required".to_owned());
            }
            if js_length(query) > 500 {
                return Err("query: Query must be 500 characters or fewer".to_owned());
            }
            query.to_owned()
        }
        other => return Err(expected("query", "string", other)),
    };
    let provider = bounded_string("provider", raw.get("provider"), 1, None)?;
    let model = bounded_string("model", raw.get("model"), 1, Some(128))?;
    let max_results = match raw.get("max_results") {
        None => 5,
        Some(value) => coerced_int("max_results", value, 1.0, Some(100.0))?,
    };
    let search_type = enumerated("search_type", raw.get("search_type"), &["web", "news", "x"])?
        .unwrap_or_else(|| "web".to_owned());
    let offset = match raw.get("offset") {
        None => 0,
        Some(value) => coerced_int("offset", value, 0.0, None)?,
    };
    let country = bounded_string("country", raw.get("country"), 0, Some(2))?
        .map(|country| country.to_uppercase());
    let language = bounded_string("language", raw.get("language"), 2, Some(5))?;
    let time_range = enumerated(
        "time_range",
        raw.get("time_range"),
        &["any", "hour", "day", "week", "month", "year"],
    )?;
    let content = match object("content", raw.get("content"))? {
        None => None,
        Some(content) => Some(ContentOptions {
            snippet: boolean("content.snippet", content.get("snippet"), true)?,
            full_page: boolean("content.full_page", content.get("full_page"), false)?,
            format: enumerated(
                "content.format",
                content.get("format"),
                &["text", "markdown"],
            )?
            .unwrap_or_else(|| "text".to_owned()),
            max_characters: content
                .get("max_characters")
                .map(|value| coerced_int("content.max_characters", value, 100.0, Some(100_000.0)))
                .transpose()?,
        }),
    };
    let filters = match object("filters", raw.get("filters"))? {
        None => None,
        Some(filters) => Some(Filters {
            include_domains: domains("filters.include_domains", filters.get("include_domains"))?,
            exclude_domains: domains("filters.exclude_domains", filters.get("exclude_domains"))?,
            safe_search: enumerated(
                "filters.safe_search",
                filters.get("safe_search"),
                &["off", "moderate", "strict"],
            )?,
        }),
    };
    if let Some(synthesis) = object("synthesis", raw.get("synthesis"))? {
        enumerated(
            "synthesis.strategy",
            synthesis.get("strategy"),
            &["none", "auto", "provider", "internal"],
        )?;
        bounded_string("synthesis.model", synthesis.get("model"), 0, None)?;
        if let Some(tokens) = synthesis.get("max_tokens") {
            coerced_int("synthesis.max_tokens", tokens, 1.0, Some(4000.0))?;
        }
    }
    let provider_options = match raw.get("provider_options") {
        None => None,
        Some(Value::Object(options)) => Some(options.clone()),
        Some(other) => return Err(expected("provider_options", "record", Some(other))),
    };
    let strict_filters = boolean("strict_filters", raw.get("strict_filters"), false)?;
    Ok(SearchRequest {
        query,
        provider,
        model,
        max_results,
        search_type,
        offset,
        country,
        language,
        time_range,
        content,
        filters,
        provider_options,
        strict_filters,
    })
}

/// Legacy `sanitizeQuery`.
pub(crate) fn sanitize_query(query: &str) -> Result<String, &'static str> {
    if query.chars().any(|character| {
        matches!(character, '\u{0}'..='\u{8}' | '\u{b}' | '\u{c}' | '\u{e}'..='\u{1f}' | '\u{7f}')
    }) {
        return Err("Query contains invalid control characters");
    }
    use unicode_normalization::UnicodeNormalization;
    let normalized: String = query.nfkc().collect();
    let clean = normalized
        .trim_matches(js_space)
        .split(js_space)
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if clean.is_empty() {
        return Err("Query is empty after normalization");
    }
    Ok(clean)
}

/// Legacy `buildDomainFilter` then `parseDomainFilter`: included and
/// excluded domains.
fn domain_filter(filters: Option<&Filters>) -> (Vec<String>, Vec<String>) {
    let Some(filters) = filters else {
        return (Vec::new(), Vec::new());
    };
    let mut parts: Vec<String> = filters.include_domains.clone().unwrap_or_default();
    parts.extend(
        filters
            .exclude_domains
            .iter()
            .flatten()
            .map(|domain| format!("-{domain}")),
    );
    let includes = parts
        .iter()
        .filter(|domain| !domain.starts_with('-'))
        .cloned()
        .collect();
    let excludes = parts
        .iter()
        .filter_map(|domain| domain.strip_prefix('-').map(str::to_owned))
        .collect();
    (includes, excludes)
}

/// The request parameters of one provider call.
pub(crate) struct Params<'a> {
    pub(crate) query: &'a str,
    pub(crate) search_type: &'a str,
    pub(crate) max_results: u64,
    pub(crate) token: Option<&'a str>,
    pub(crate) country: Option<&'a str>,
    pub(crate) language: Option<&'a str>,
    pub(crate) includes: &'a [String],
    pub(crate) excludes: &'a [String],
    pub(crate) offset: u64,
    pub(crate) time_range: Option<&'a str>,
    pub(crate) content: Option<&'a ContentOptions>,
    pub(crate) provider_options: Option<&'a Map<String, Value>>,
    /// The clock Linkup's date window is computed from.
    pub(crate) now_unix_ms: i64,
}

/// Legacy `getProviderSettingString` from the request's provider options.
fn provider_setting<'a>(params: &Params<'a>, key: &str) -> Option<&'a str> {
    params
        .provider_options?
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

/// Legacy `toSearchPageNumber`.
fn page_number(offset: u64, max_results: u64) -> Option<u64> {
    (offset > 0 && max_results > 0).then(|| offset / max_results + 1)
}

/// Linkup's `fromDate` for a time range, from `toDate`.
fn linkup_from(today: chrono::NaiveDate, time_range: &str) -> chrono::NaiveDate {
    match time_range {
        "day" => today - chrono::Days::new(1),
        "week" => today - chrono::Days::new(7),
        "month" => today
            .checked_sub_months(chrono::Months::new(1))
            .unwrap_or(today),
        "year" => today
            .checked_sub_months(chrono::Months::new(12))
            .unwrap_or(today),
        _ => today,
    }
}

/// A provider request ready to send.
#[derive(Debug)]
pub(crate) struct Prepared {
    pub(crate) post: bool,
    pub(crate) url: String,
    pub(crate) headers: Vec<(&'static str, String)>,
    pub(crate) body: Option<Value>,
}

/// `URLSearchParams` serialization (`application/x-www-form-urlencoded`).
fn form_query(pairs: &[(&str, String)]) -> String {
    ::url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(pairs.iter().map(|(name, value)| (*name, value.as_str())))
        .finish()
}

/// The legacy request builder of a served provider (`buildSerperRequest`,
/// `buildBraveRequest`, `buildExaRequest`, `buildTavilyRequest`); `base` is
/// the account's API base.
pub(crate) fn build_request(provider: &str, base: &str, params: &Params<'_>) -> Option<Prepared> {
    let base = base.trim_end_matches('/');
    let json_type = ("Content-Type", "application/json".to_owned());
    Some(match provider {
        "serper-search" => {
            let endpoint = if params.search_type == "news" {
                "/news"
            } else {
                "/search"
            };
            let mut body = json!({"q":params.query,"num":params.max_results});
            if let Some(country) = params.country.filter(|value| !value.is_empty()) {
                body["gl"] = json!(country.to_lowercase());
            }
            if let Some(language) = params.language.filter(|value| !value.is_empty()) {
                body["hl"] = json!(language);
            }
            let mut headers = vec![json_type];
            if let Some(token) = params.token {
                headers.push(("X-API-Key", token.to_owned()));
            }
            Prepared {
                post: true,
                url: format!("{base}{endpoint}"),
                headers,
                body: Some(body),
            }
        }
        "brave-search" => {
            let endpoint = if params.search_type == "news" {
                "/news/search"
            } else {
                "/web/search"
            };
            let mut pairs = vec![
                ("q", params.query.to_owned()),
                ("count", params.max_results.to_string()),
            ];
            if let Some(country) = params.country.filter(|value| !value.is_empty()) {
                pairs.push(("country", country.to_owned()));
            }
            if let Some(language) = params.language.filter(|value| !value.is_empty()) {
                pairs.push(("search_lang", language.to_owned()));
            }
            let mut headers = vec![("Accept", "application/json".to_owned())];
            if let Some(token) = params.token {
                headers.push(("X-Subscription-Token", token.to_owned()));
            }
            Prepared {
                post: false,
                url: format!("{base}{endpoint}?{}", form_query(&pairs)),
                headers,
                body: None,
            }
        }
        "exa-search" => {
            let mut body = json!({
                "query":params.query,"numResults":params.max_results,"type":"auto",
                "contents":{"text":true,"highlights":true}
            });
            if !params.includes.is_empty() {
                body["includeDomains"] = json!(params.includes);
            }
            if !params.excludes.is_empty() {
                body["excludeDomains"] = json!(params.excludes);
            }
            if params.search_type == "news" {
                body["category"] = json!("news");
            }
            let mut headers = vec![json_type];
            if let Some(token) = params.token {
                headers.push(("x-api-key", token.to_owned()));
            }
            Prepared {
                post: true,
                url: format!("{base}/search"),
                headers,
                body: Some(body),
            }
        }
        "tavily-search" => {
            let topic = if params.search_type == "news" {
                "news"
            } else {
                "general"
            };
            let mut body =
                json!({"query":params.query,"max_results":params.max_results,"topic":topic});
            if !params.includes.is_empty() {
                body["include_domains"] = json!(params.includes);
            }
            if !params.excludes.is_empty() {
                body["exclude_domains"] = json!(params.excludes);
            }
            if let Some(country) = params.country.filter(|value| !value.is_empty()) {
                body["country"] = json!(country);
            }
            Prepared {
                post: true,
                url: format!("{base}/search"),
                headers: vec![
                    json_type,
                    (
                        "Authorization",
                        format!("Bearer {}", params.token.unwrap_or("undefined")),
                    ),
                ],
                body: Some(body),
            }
        }
        "nimble-search" => {
            let focus = if params.search_type == "news" {
                "news"
            } else {
                "general"
            };
            let mut body = json!({
                "query":params.query,"max_results":params.max_results.min(100),
                "search_depth":"lite","output_format":"plain_text","focus":focus
            });
            if let Some(country) = params.country.filter(|value| !value.is_empty()) {
                body["country"] = json!(country.to_uppercase());
            }
            if let Some(language) = params.language.filter(|value| !value.is_empty()) {
                body["locale"] = json!(language);
            }
            if let Some(range) = params
                .time_range
                .filter(|range| !range.is_empty() && *range != "any")
            {
                body["time_range"] = json!(range);
            }
            if !params.includes.is_empty() {
                body["include_domains"] =
                    json!(params.includes.iter().take(50).collect::<Vec<_>>());
            }
            if !params.excludes.is_empty() {
                body["exclude_domains"] =
                    json!(params.excludes.iter().take(50).collect::<Vec<_>>());
            }
            Prepared {
                post: true,
                url: format!("{base}/v1/search"),
                headers: vec![
                    json_type,
                    (
                        "Authorization",
                        format!("Bearer {}", params.token.unwrap_or("undefined")),
                    ),
                    ("X-Client-Source", "omniroute".to_owned()),
                ],
                body: Some(body),
            }
        }
        "linkup-search" => {
            let depth = provider_setting(params, "depth")
                .filter(|depth| ["fast", "standard", "deep"].contains(depth))
                .unwrap_or("standard");
            let mut body = json!({
                "q":params.query,"depth":depth,"outputType":"searchResults",
                "maxResults":params.max_results
            });
            if !params.includes.is_empty() {
                body["includeDomains"] = json!(params.includes);
            }
            if !params.excludes.is_empty() {
                body["excludeDomains"] = json!(params.excludes);
            }
            if let Some(range) = params
                .time_range
                .filter(|range| !range.is_empty() && *range != "any")
            {
                let today = chrono::DateTime::from_timestamp_millis(params.now_unix_ms)
                    .unwrap_or_default()
                    .date_naive();
                body["fromDate"] = json!(linkup_from(today, range).format("%Y-%m-%d").to_string());
                body["toDate"] = json!(today.format("%Y-%m-%d").to_string());
            }
            Prepared {
                post: true,
                url: format!("{base}/search"),
                headers: vec![
                    json_type,
                    (
                        "Authorization",
                        format!("Bearer {}", params.token.unwrap_or("undefined")),
                    ),
                ],
                body: Some(body),
            }
        }
        "searchapi-search" => {
            let engine = if params.search_type == "news" {
                "google_news"
            } else {
                "google"
            };
            let mut pairs = vec![
                ("engine", engine.to_owned()),
                ("q", params.query.to_owned()),
                ("api_key", params.token.unwrap_or("undefined").to_owned()),
            ];
            if let Some(country) = params.country.filter(|value| !value.is_empty()) {
                pairs.push(("gl", country.to_lowercase()));
            }
            if let Some(language) = params.language.filter(|value| !value.is_empty()) {
                pairs.push(("hl", language.to_owned()));
            }
            if let Some(page) = page_number(params.offset, params.max_results) {
                pairs.push(("page", page.to_string()));
            }
            Prepared {
                post: false,
                url: format!("{base}/search?{}", form_query(&pairs)),
                headers: vec![("Accept", "application/json".to_owned())],
                body: None,
            }
        }
        "youcom-search" => {
            let mut pairs = vec![
                ("query", params.query.to_owned()),
                ("count", params.max_results.min(100).to_string()),
            ];
            if let Some(range) = params
                .time_range
                .filter(|range| !range.is_empty() && *range != "any")
            {
                pairs.push(("freshness", range.to_owned()));
            }
            if params.offset > 0 && params.max_results > 0 {
                pairs.push((
                    "offset",
                    (params.offset / params.max_results).min(9).to_string(),
                ));
            }
            if let Some(country) = params.country.filter(|value| !value.is_empty()) {
                pairs.push(("country", country.to_owned()));
            }
            if let Some(language) = params.language.filter(|value| !value.is_empty()) {
                pairs.push(("language", language.to_owned()));
            }
            if !params.includes.is_empty() {
                pairs.push(("include_domains", params.includes.join(",")));
            }
            if !params.excludes.is_empty() {
                pairs.push(("exclude_domains", params.excludes.join(",")));
            }
            if let Some(content) = params.content.filter(|content| content.full_page) {
                let crawl = if params.search_type == "news" {
                    "news"
                } else {
                    "web"
                };
                pairs.push(("livecrawl", crawl.to_owned()));
                let format = if content.format == "markdown" {
                    "markdown"
                } else {
                    "html"
                };
                pairs.push(("livecrawl_formats", format.to_owned()));
            }
            Prepared {
                post: false,
                url: format!("{base}/search?{}", form_query(&pairs)),
                headers: vec![
                    ("Accept", "application/json".to_owned()),
                    ("X-API-Key", params.token.unwrap_or("undefined").to_owned()),
                ],
                body: None,
            }
        }
        _ => return None,
    })
}

/// A non-empty string property (`item.x || fallback`).
fn text<'a>(item: &'a Value, key: &str) -> Option<&'a str> {
    item.get(key)
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
}

/// The fields `makeResult` reads.
#[derive(Default)]
struct Item<'a> {
    title: Option<&'a str>,
    url: Option<&'a str>,
    snippet: Option<String>,
    score: Option<f64>,
    published_at: Option<&'a str>,
    favicon_url: Option<&'a str>,
    author: Option<&'a str>,
    image_url: Option<&'a str>,
    full_text: Option<&'a str>,
    source_type: Option<&'a str>,
    text_format: Option<&'a str>,
}

/// Legacy `makeResult`.
fn make_result(provider: &str, item: Item<'_>, index: usize, now: &str) -> Value {
    let url = item.url.unwrap_or_default();
    let display_url = (!url.is_empty()).then(|| {
        let mut rest = url;
        for scheme in ["https://", "http://"] {
            if let Some(stripped) = rest.strip_prefix(scheme) {
                rest = stripped;
                break;
            }
        }
        if url != rest {
            rest = rest.strip_prefix("www.").unwrap_or(rest);
        }
        rest.split('?').next().unwrap_or_default().to_owned()
    });
    let mut result = json!({
        "title":item.title.unwrap_or_default(),
        "url":url,
        "snippet":item.snippet.unwrap_or_default(),
        "position":index + 1,
        "score":item.score.map(|score| js_value(score.clamp(0.0, 1.0))),
        "published_at":item.published_at,
        "favicon_url":item.favicon_url,
        "content":item.full_text.map(|text| json!({
            "format":item.text_format.unwrap_or("text"),"text":text,"length":js_length(text)
        })),
        "metadata":{
            "author":item.author,"language":null,"source_type":item.source_type,
            "image_url":item.image_url
        },
        "citation":{"provider":provider,"retrieved_at":now,"rank":index + 1},
        "provider_raw":null,
    });
    if let Some(display_url) = display_url {
        result["display_url"] = json!(display_url);
    }
    result
}

/// `string.slice(0, units)` in UTF-16 code units.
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

/// The legacy normalizer of a served provider: the results and the total
/// the provider reports.
pub(crate) fn normalize(
    provider: &str,
    data: &Value,
    search_type: &str,
    now: &str,
) -> (Vec<Value>, Option<f64>) {
    let items = match provider {
        "serper-search" => data.get(if search_type == "news" {
            "news"
        } else {
            "organic"
        }),
        "brave-search" => {
            let container = if search_type == "news" {
                data.get("news")
                    .filter(|news| js_truthy(news))
                    .unwrap_or(data)
            } else {
                data.get("web").unwrap_or(&Value::Null)
            };
            container.get("results")
        }
        "searchapi-search" => data
            .get("organic_results")
            .filter(|items| items.is_array())
            .or_else(|| data.get("top_stories")),
        "youcom-search" => data
            .get("results")
            .filter(|container| container.is_object() || container.is_array())
            .and_then(|container| {
                container
                    .get(if search_type == "news" { "news" } else { "web" })
                    .filter(|section| js_truthy(section))
            }),
        _ => data.get("results"),
    };
    let Some(items) = items.and_then(Value::as_array) else {
        let total = match provider {
            "linkup-search" | "youcom-search" => Some(0.0),
            "searchapi-search" => Some(searchapi_total(data).unwrap_or(0.0)),
            _ => None,
        };
        return (Vec::new(), total);
    };
    let results: Vec<Value> = items
        .iter()
        .enumerate()
        .map(|(index, item)| {
            let fields = match provider {
                "serper-search" => Item {
                    title: text(item, "title"),
                    url: text(item, "link"),
                    snippet: text(item, "snippet")
                        .or_else(|| text(item, "description"))
                        .map(str::to_owned),
                    published_at: text(item, "date"),
                    ..Item::default()
                },
                "brave-search" => Item {
                    title: text(item, "title"),
                    url: text(item, "url"),
                    snippet: text(item, "description").map(str::to_owned),
                    published_at: text(item, "page_age").or_else(|| text(item, "age")),
                    favicon_url: item
                        .get("meta_url")
                        .and_then(|meta| text(meta, "favicon"))
                        .or_else(|| text(item, "favicon")),
                    ..Item::default()
                },
                "exa-search" => Item {
                    title: text(item, "title"),
                    url: text(item, "url"),
                    snippet: item
                        .get("highlights")
                        .and_then(Value::as_array)
                        .and_then(|highlights| highlights.first())
                        .and_then(Value::as_str)
                        .filter(|value| !value.is_empty())
                        .map(str::to_owned)
                        .or_else(|| text(item, "text").map(|full| js_prefix(full, 300).to_owned())),
                    score: item.get("score").and_then(Value::as_f64),
                    published_at: text(item, "publishedDate"),
                    favicon_url: text(item, "favicon"),
                    author: text(item, "author"),
                    image_url: text(item, "image"),
                    full_text: text(item, "text"),
                    ..Item::default()
                },
                "nimble-search" => Item {
                    title: text(item, "title"),
                    url: text(item, "url"),
                    snippet: text(item, "description").map(str::to_owned).or_else(|| {
                        text(item, "content").map(|full| js_prefix(full, 300).to_owned())
                    }),
                    full_text: text(item, "content"),
                    ..Item::default()
                },
                "linkup-search" => Item {
                    title: text(item, "name").or_else(|| text(item, "title")),
                    url: text(item, "url"),
                    snippet: text(item, "content")
                        .or_else(|| text(item, "snippet"))
                        .map(str::to_owned),
                    source_type: Some(text(item, "type").unwrap_or("web")),
                    image_url: text(item, "image_url").or_else(|| text(item, "imageUrl")),
                    full_text: text(item, "content"),
                    ..Item::default()
                },
                "searchapi-search" => Item {
                    title: text(item, "title"),
                    url: text(item, "link"),
                    snippet: text(item, "snippet")
                        .or_else(|| text(item, "description"))
                        .map(str::to_owned),
                    published_at: text(item, "date").or_else(|| text(item, "published_at")),
                    favicon_url: text(item, "favicon"),
                    author: text(item, "source"),
                    image_url: text(item, "thumbnail"),
                    ..Item::default()
                },
                "youcom-search" => {
                    let first = item
                        .get("snippets")
                        .and_then(Value::as_array)
                        .and_then(|snippets| snippets.iter().find_map(Value::as_str));
                    let markdown = item.get("markdown").and_then(Value::as_str);
                    let crawled = markdown.or_else(|| item.get("html").and_then(Value::as_str));
                    Item {
                        title: text(item, "title"),
                        url: text(item, "url"),
                        snippet: first
                            .or_else(|| item.get("description").and_then(Value::as_str))
                            .map(str::to_owned),
                        published_at: text(item, "page_age"),
                        favicon_url: text(item, "favicon_url"),
                        image_url: text(item, "thumbnail_url"),
                        source_type: Some(search_type),
                        full_text: crawled.filter(|value| !value.is_empty()),
                        text_format: crawled.map(|_| {
                            if markdown.is_some() {
                                "markdown"
                            } else {
                                "html"
                            }
                        }),
                        ..Item::default()
                    }
                }
                _ => Item {
                    title: text(item, "title"),
                    url: text(item, "url"),
                    snippet: text(item, "content").map(str::to_owned),
                    score: item.get("score").and_then(Value::as_f64),
                    published_at: text(item, "published_date"),
                    full_text: text(item, "raw_content"),
                    ..Item::default()
                },
            };
            make_result(provider, fields, index, now)
        })
        .collect();
    let total = match provider {
        "serper-search" => data
            .get("searchParameters")
            .and_then(|parameters| parameters.get("totalResults"))
            .and_then(Value::as_f64),
        "brave-search" => {
            let container = if search_type == "news" {
                data.get("news")
                    .filter(|news| js_truthy(news))
                    .unwrap_or(data)
            } else {
                data.get("web").unwrap_or(&Value::Null)
            };
            container.get("totalCount").and_then(Value::as_f64)
        }
        "nimble-search" => Some(
            data.get("total_results")
                .and_then(Value::as_f64)
                .unwrap_or(results.len() as f64),
        ),
        "searchapi-search" => Some(searchapi_total(data).unwrap_or(results.len() as f64)),
        _ => Some(results.len() as f64),
    };
    (results, total)
}

/// SearchAPI's reported total: a number, or a numeric string.
fn searchapi_total(data: &Value) -> Option<f64> {
    let total = data.get("search_information")?.get("total_results")?;
    let number = match total {
        Value::Number(number) => number.as_f64()?,
        Value::String(text) => string_number(text),
        _ => return None,
    };
    number.is_finite().then_some(number)
}

/// A JavaScript number as JSON: an integral value prints without a fraction.
fn js_value(number: f64) -> Value {
    if number.fract() == 0.0 && number.abs() < 9_007_199_254_740_992.0 {
        json!(number as i64)
    } else {
        json!(number)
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

/// The ISO instant the normalizers stamp on each citation.
fn now_iso() -> String {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis());
    chrono::DateTime::from_timestamp_millis(i64::try_from(millis).unwrap_or_default())
        .unwrap_or_default()
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

/// A provider failure: the status and the legacy message.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Failure {
    pub(crate) status: u16,
    pub(crate) message: String,
    /// The provider's error body, when it answered with an error status.
    pub(crate) upstream: Option<String>,
}

fn failed(status: u16, message: String) -> Failure {
    Failure {
        status,
        message,
        upstream: None,
    }
}

/// The account a search uses: its id, provider, API base and key.
pub(crate) struct Account {
    id: String,
    provider: String,
    base_url: String,
    api_key: Zeroizing<String>,
}

/// Credentials, the all-rate-limited stub, or nothing configured.
pub(crate) enum Lookup {
    Ready(Account),
    RateLimited(u64),
    Missing,
}

/// The authenticated caller of the route.
struct Caller {
    tenant_id: String,
    allowed_provider_ids: Vec<String>,
    identity: Option<crate::policy::ClientIdentity>,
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
    /// The first usable account of a served search provider in the caller's
    /// tenant, in pool order (a terminal status skips the account, a
    /// cooldown rate limits it).
    async fn search_account(
        &self,
        caller: &Caller,
        provider: &str,
    ) -> Result<Lookup, &'static str> {
        if !resolve_provider(provider).is_some_and(|provider| provider.served)
            || !crate::search_providers::is_search_only(provider)
        {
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
                id: account.record.id.clone(),
                provider: account.record.provider.clone(),
                base_url: account.record.upstream_url.clone(),
                api_key,
            }));
        }
        Ok(earliest.map_or(Lookup::Missing, Lookup::RateLimited))
    }
}

/// A cached provider answer: the search result before the route's envelope.
#[derive(Clone)]
struct Cached {
    result: Value,
    expires_at: Instant,
}

/// A provider call concurrent identical requests share.
type Inflight = Arc<tokio::sync::OnceCell<Result<Value, Failure>>>;

/// The legacy search cache with in-flight coalescing (`getOrCoalesce`).
#[derive(Default)]
struct SearchCache {
    entries: StdMutex<HashMap<String, Cached>>,
    order: StdMutex<std::collections::VecDeque<String>>,
    inflight: StdMutex<HashMap<String, Inflight>>,
}

fn search_cache() -> &'static SearchCache {
    static CACHE: std::sync::OnceLock<SearchCache> = std::sync::OnceLock::new();
    CACHE.get_or_init(SearchCache::default)
}

impl SearchCache {
    fn get(&self, key: &str) -> Option<Value> {
        let entries = self.entries.lock().ok()?;
        entries
            .get(key)
            .filter(|entry| entry.expires_at > Instant::now())
            .map(|entry| entry.result.clone())
    }

    fn put(&self, key: String, result: Value, ttl: Duration) {
        let (Ok(mut entries), Ok(mut order)) = (self.entries.lock(), self.order.lock()) else {
            return;
        };
        let now = Instant::now();
        entries.retain(|_, entry| entry.expires_at > now);
        order.retain(|existing| entries.contains_key(existing));
        while entries.len() >= MAX_CACHE_ENTRIES {
            let Some(oldest) = order.pop_front() else {
                break;
            };
            entries.remove(&oldest);
        }
        order.retain(|existing| existing != &key);
        order.push_back(key.clone());
        entries.insert(
            key,
            Cached {
                result,
                expires_at: now + ttl,
            },
        );
    }

    /// The cached answer, a concurrent identical request's answer, or a new
    /// provider call; `true` marks an answer that did not call the provider.
    async fn get_or_coalesce<F>(
        &self,
        key: &str,
        ttl: Duration,
        call: F,
    ) -> (Result<Value, Failure>, bool)
    where
        F: std::future::Future<Output = Result<Value, Failure>>,
    {
        if ttl.is_zero() {
            return (call.await, false);
        }
        if let Some(result) = self.get(key) {
            return (Ok(result), true);
        }
        // The lock is released before any await.
        let slot = match self.inflight.lock() {
            Ok(mut inflight) => Some(match inflight.get(key) {
                Some(cell) => (cell.clone(), false),
                None => {
                    let cell: Inflight = Arc::new(tokio::sync::OnceCell::new());
                    inflight.insert(key.to_owned(), cell.clone());
                    (cell, true)
                }
            }),
            Err(_) => None,
        };
        let Some((cell, leader)) = slot else {
            return (call.await, false);
        };
        // A follower waits for the leader's call; when the leader went away
        // before answering, the follower makes the call itself.
        let ran = std::sync::atomic::AtomicBool::new(false);
        let result = cell
            .get_or_init(|| {
                ran.store(true, std::sync::atomic::Ordering::Relaxed);
                call
            })
            .await
            .clone();
        let ran = ran.load(std::sync::atomic::Ordering::Relaxed);
        if ran {
            if let Ok(value) = &result {
                self.put(key.to_owned(), value.clone(), ttl);
            }
        }
        if ran || leader {
            if let Ok(mut inflight) = self.inflight.lock() {
                if inflight
                    .get(key)
                    .is_some_and(|current| Arc::ptr_eq(current, &cell))
                {
                    inflight.remove(key);
                }
            }
        }
        (result, !ran)
    }
}

/// The cache key of a request: everything that changes the answer.
fn cache_key(request: &SearchRequest, provider: &str, max_results: u64) -> String {
    use unicode_normalization::UnicodeNormalization;
    let normalized: String = request.query.nfkc().collect::<String>().to_lowercase();
    let normalized = normalized
        .split(js_space)
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let payload = json!({
        "q":normalized,"p":provider,"t":request.search_type,"n":max_results,
        "c":request.country,"l":request.language,
        "f":{
            "filters":request.filters.as_ref().map(|filters| json!({
                "include_domains":filters.include_domains,
                "exclude_domains":filters.exclude_domains,
                "safe_search":filters.safe_search,
            })),
            "offset":request.offset,
            "time_range":request.time_range,
            "content":request.content.as_ref().map(|content| json!({
                "snippet":content.snippet,"full_page":content.full_page,
                "format":content.format,"max_characters":content.max_characters,
            })),
            "provider_options":request.provider_options,
        },
        "s":request.strict_filters,
    });
    hex::encode(Sha256::digest(payload.to_string().as_bytes()))
}

/// What one search request's provider attempts share: the request, its
/// sanitized query, the shared time budget and its request log identity.
struct SearchContext<'a> {
    control: &'a ControlPlane,
    request: &'a SearchRequest,
    query: &'a str,
    started: Instant,
    request_id: String,
    tenant_id: String,
    key_id: String,
    attempts: std::sync::atomic::AtomicI64,
}

impl SearchContext<'_> {
    /// One request log row (legacy `saveCallLog` with `requestType: "search"`).
    fn log(&self, provider: &str, account: &str, status: u16, error: &str, duration: Duration) {
        let attempt = self
            .attempts
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            + 1;
        let Ok(id) = random_token(16) else {
            return;
        };
        self.control
            .record_request_attempt(crate::request_log::Attempt {
                id: format!("search_{id}"),
                created_at_unix_ms: unix_time_ms().unwrap_or_default(),
                request_id: self.request_id.clone(),
                attempt,
                tenant_id: self.tenant_id.clone(),
                key_id: self.key_id.clone(),
                protocol: "search",
                requested_model: provider.to_owned(),
                model: provider.to_owned(),
                provider: provider.to_owned(),
                provider_id: account.to_owned(),
                status,
                error: error.to_owned(),
                duration_ms: i64::try_from(duration.as_millis()).unwrap_or(i64::MAX),
                stream: false,
                usage_event_id: String::new(),
                ttft_ms: None,
            });
    }
}

/// Legacy `shouldCoolDownSearchConnection`.
pub(crate) fn should_cool_down(status: u16, error: &str) -> bool {
    if matches!(status, 402 | 408 | 429 | 432 | 500 | 502 | 503 | 504) {
        return true;
    }
    let lower = error.to_lowercase();
    ["insufficient credits", "out of credits"]
        .iter()
        .any(|phrase| lower.contains(phrase))
        || crate::quota_text_cooldowns::is_subscription_quota_text(&lower, None)
}

/// A provider attempt with its request log row and the account's health:
/// an error answer the legacy search cools down parks the connection (a 429
/// on the cooldown profile, any other for a minute), a success clears it.
async fn call_provider(
    context: &SearchContext<'_>,
    provider: &SearchProvider,
    account: &Account,
    max_results: u64,
) -> Result<Value, Failure> {
    let attempt_started = Instant::now();
    let result = send_to_provider(
        context.control,
        provider,
        account,
        context.request,
        context.query,
        max_results,
        context.started,
    )
    .await;
    let (status, error) = match &result {
        Ok(_) => (200, String::new()),
        Err(failure) => (
            failure.status,
            failure
                .upstream
                .clone()
                .unwrap_or_else(|| failure.message.clone()),
        ),
    };
    context.log(
        provider.id,
        &account.id,
        status,
        &error,
        attempt_started.elapsed(),
    );
    let availability = context.control.availability_for(&account.id).await;
    if let Ok(crate::availability::AvailabilityDecision::Permit(permit)) =
        availability.try_acquire("web-search").await
    {
        let _ = match &result {
            Ok(_) => availability.record_success(permit, "web-search").await,
            Err(failure)
                if failure
                    .upstream
                    .as_deref()
                    .is_some_and(|text| should_cool_down(failure.status, text)) =>
            {
                match StatusCode::from_u16(failure.status) {
                    Ok(StatusCode::TOO_MANY_REQUESTS) => {
                        availability
                            .record_connection_failure(permit, StatusCode::TOO_MANY_REQUESTS, None)
                            .await
                    }
                    Ok(status) => {
                        availability
                            .record_fixed_connection_cooldown(permit, status, 60_000)
                            .await
                    }
                    Err(_) => Ok(()),
                }
            }
            Err(_) => Ok(()),
        };
    }
    result
}

/// One provider call through the account's registry proxy, or direct with
/// its host resolved, checked and pinned.
async fn send_to_provider(
    control: &ControlPlane,
    provider: &SearchProvider,
    account: &Account,
    request: &SearchRequest,
    query: &str,
    max_results: u64,
    started: Instant,
) -> Result<Value, Failure> {
    let token = (!account.api_key.is_empty()).then(|| account.api_key.as_str());
    if !provider.auth_none && token.is_none() {
        return Err(failed(
            401,
            format!("No credentials for search provider: {}", provider.id),
        ));
    }
    let (includes, excludes) = domain_filter(request.filters.as_ref());
    let params = Params {
        query,
        search_type: &request.search_type,
        max_results,
        token,
        country: request.country.as_deref(),
        language: request.language.as_deref(),
        includes: &includes,
        excludes: &excludes,
        offset: request.offset,
        time_range: request.time_range.as_deref(),
        content: request.content.as_ref(),
        provider_options: request.provider_options.as_ref(),
        now_unix_ms: unix_time_ms().unwrap_or_default(),
    };
    let Some(prepared) = build_request(provider.id, &account.base_url, &params) else {
        return Err(failed(
            400,
            format!("Invalid search configuration for provider: {}", provider.id),
        ));
    };
    let remaining = GLOBAL_TIMEOUT.saturating_sub(started.elapsed());
    let timeout =
        Duration::from_millis(provider.timeout_ms).min(remaining.max(Duration::from_secs(1)));
    let transport = |timed_out: bool| {
        failed(
            if timed_out { 504 } else { 502 },
            format!(
                "Search provider {} {}: fetch failed",
                provider.id,
                if timed_out { "timeout" } else { "error" }
            ),
        )
    };
    let Ok(url) = reqwest::Url::parse(&prepared.url) else {
        return Err(transport(false));
    };
    let client = match control
        .account_proxy(&account.id, Some(account.provider.as_str()))
        .await
    {
        super::proxy_registry::AccountProxy::Blocked => {
            return Err(failed(
                502,
                format!("Search provider {} error: proxy unavailable", provider.id),
            ))
        }
        super::proxy_registry::AccountProxy::Via(client, _) => client,
        super::proxy_registry::AccountProxy::Direct => direct_client(&url, control.0.allow_private)
            .await
            .ok_or_else(|| transport(false))?,
    };
    let mut builder = if prepared.post {
        client.post(url)
    } else {
        client.get(url)
    };
    builder = builder.timeout(timeout);
    for (name, value) in &prepared.headers {
        builder = builder.header(*name, value);
    }
    if let Some(body) = &prepared.body {
        builder = builder.body(body.to_string());
    }
    let mut response = builder
        .send()
        .await
        .map_err(|error| transport(error.is_timeout()))?;
    let status = response.status().as_u16();
    let mut body = Vec::new();
    loop {
        match response.chunk().await {
            Ok(Some(chunk)) => {
                if body.len() + chunk.len() > MAX_RESPONSE_BYTES {
                    return Err(transport(false));
                }
                body.extend_from_slice(&chunk);
            }
            Ok(None) => break,
            Err(error) => return Err(transport(error.is_timeout())),
        }
    }
    if !(200..300).contains(&status) {
        return Err(Failure {
            status,
            message: format!("Search provider {} returned {status}", provider.id),
            upstream: Some(String::from_utf8_lossy(&body).into_owned()),
        });
    }
    let data: Value = serde_json::from_slice(&body).map_err(|_| transport(false))?;
    let (mut results, total) = normalize(provider.id, &data, &request.search_type, &now_iso());
    results.truncate(usize::try_from(max_results).unwrap_or(usize::MAX));
    let duration = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    Ok(json!({
        "provider":provider.id,
        "query":query,
        "results":results,
        "answer":null,
        "usage":{"queries_used":1,"search_cost_usd":js_value(provider.cost_per_query)},
        "metrics":{
            "response_time_ms":duration,"upstream_latency_ms":duration,
            "total_results_available":total.map(js_value),
        },
        "errors":[],
    }))
}

/// A direct client pinned to the provider host's checked addresses (a
/// literal loopback base is allowed like a literal loopback chat upstream).
async fn direct_client(url: &reqwest::Url, allow_private: bool) -> Option<reqwest::Client> {
    let allow_local = allow_private
        || match url.host() {
            Some(::url::Host::Ipv4(ip)) => ip.is_loopback(),
            Some(::url::Host::Ipv6(ip)) => ip.is_loopback(),
            _ => false,
        };
    if !fetch_url_allowed(url, allow_local) {
        return None;
    }
    let mut builder = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .connect_timeout(Duration::from_secs(10));
    if let Some(::url::Host::Domain(domain)) = url.host() {
        let port = url.port_or_known_default().unwrap_or(443);
        let addresses: Vec<std::net::SocketAddr> = tokio::time::timeout(
            Duration::from_secs(5),
            tokio::net::lookup_host((domain, port)),
        )
        .await
        .ok()?
        .ok()?
        .collect();
        if addresses.is_empty()
            || addresses
                .iter()
                .any(|address| address_blocked(address.ip(), allow_local))
        {
            return None;
        }
        builder = builder.resolve_to_addrs(domain, &addresses);
    }
    builder.build().ok()
}

fn with_cors(mut response: Response) -> Response {
    let headers = response.headers_mut();
    headers.insert(
        "access-control-allow-methods",
        HeaderValue::from_static("GET, POST, OPTIONS"),
    );
    headers.insert(
        "access-control-allow-headers",
        HeaderValue::from_static("*"),
    );
    response
}

/// Legacy `toJsonErrorPayload(message, ...)` of a plain message.
fn search_error(status: u16, message: &str) -> Response {
    let status = StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY);
    with_cors(
        (
            status,
            Json(json!({"error":{
                "message":message.trim(),"type":"upstream_error","code":"upstream_error"
            }})),
        )
            .into_response(),
    )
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

/// Legacy `rateLimitedProviderResponse`.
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
                "Endpoint category \"search\" is not allowed for this API key",
            ),
        }
    }
}

/// The client key of a request, with the legacy `search` endpoint allowlist.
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
    if !policy.endpoint_category_allowed("search") {
        return Err(CallerRefusal::CategoryDenied);
    }
    Ok(Caller {
        tenant_id: policy.identity().map_or_else(
            || "red".to_owned(),
            |identity| identity.tenant_id.to_string(),
        ),
        allowed_provider_ids: policy.allowed_provider_ids().to_vec(),
        identity: policy.identity().cloned(),
    })
}

/// Legacy `OPTIONS /v1/search`.
pub async fn search_options() -> Response {
    with_cors(StatusCode::OK.into_response())
}

/// Legacy `GET /v1/search`: the provider catalog.
pub async fn list_search_providers() -> Response {
    let created = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs());
    let data: Vec<Value> = PROVIDERS
        .iter()
        .filter(|provider| !provider.disabled)
        .map(|provider| {
            json!({
                "id":provider.id,"object":"search_provider","created":created,
                "name":provider.name,"search_types":provider.search_types,
            })
        })
        .collect();
    with_cors(Json(json!({"object":"list","data":data})).into_response())
}

/// Legacy `POST /v1/search`.
pub async fn search(State(state): State<ProxyState>, request: Request) -> Response {
    let Some(control) = state.control_plane.clone() else {
        return crate::error(StatusCode::NOT_FOUND, "Management API is disabled");
    };
    let caller = match caller(&control, &state, request.headers()).await {
        Ok(caller) => caller,
        Err(refusal) => return refusal.response(),
    };
    let Some((_, bytes)) = crate::read_route_body(&state, request).await else {
        return crate::error(StatusCode::PAYLOAD_TOO_LARGE, "Request body too large");
    };
    let parsed = serde_json::from_slice::<Value>(&bytes);
    // Legacy withInjectionGuard: a body that is not JSON passes the guard.
    if let Ok(body) = &parsed {
        if let Some(blocked) = crate::media_injection_guard(&state, body).await {
            return blocked;
        }
    }
    let Ok(body) = parsed else {
        return crate::legacy_error_response(StatusCode::BAD_REQUEST, "Invalid JSON body");
    };
    let mut request = match parse_request(&body) {
        Ok(request) => request,
        Err(message) => return crate::legacy_error_response(StatusCode::BAD_REQUEST, &message),
    };
    match resolve_model(request.model.as_deref(), request.provider.as_deref()) {
        Ok(provider) => request.provider = provider,
        Err(reason) => return crate::legacy_error_response(StatusCode::BAD_REQUEST, reason),
    }
    if request.provider.as_deref() == Some("x_search") {
        request.provider = Some("x-search".to_owned());
    }
    if matches!(
        request.provider.as_deref(),
        Some("x-search" | "xquik-search")
    ) {
        request.search_type = "x".to_owned();
    }
    let lookup = |provider: &'static str| {
        let control = control.clone();
        let caller = &caller;
        async move { control.search_account(caller, provider).await }
    };
    let mut alternate: Option<(&'static SearchProvider, Account)> = None;
    let (provider, account) = if let Some(requested) = request.provider.clone() {
        let Some(provider) = resolve_provider(&requested) else {
            return crate::legacy_error_response(
                StatusCode::BAD_REQUEST,
                &format!("Unknown search provider: {requested}"),
            );
        };
        if !supports(provider, &request.search_type) {
            return crate::legacy_error_response(
                StatusCode::BAD_REQUEST,
                &format!(
                    "Search provider {requested} does not support search_type: {}",
                    request.search_type
                ),
            );
        }
        match lookup(provider.id).await {
            Err(_) => return route_unavailable(),
            Ok(Lookup::RateLimited(until)) => return rate_limited(provider.id, until),
            Ok(Lookup::Missing) => {
                return crate::legacy_error_response(
                    StatusCode::BAD_REQUEST,
                    &format!(
                        "No credentials configured for search provider: {id}. Add an API key for \"{id}\" in the dashboard.",
                        id = provider.id
                    ),
                )
            }
            Ok(Lookup::Ready(account)) => (provider, account),
        }
    } else {
        let Some(first) = cheapest(&request.search_type) else {
            return crate::legacy_error_response(
                StatusCode::BAD_REQUEST,
                "No search providers available",
            );
        };
        // The cheapest provider first, then the others by cost, then the
        // fallback-only ones; the first rate limited one answers if none has
        // an account.
        let mut candidates = vec![first];
        candidates.extend(
            by_cost(&request.search_type, false)
                .into_iter()
                .filter(|provider| provider.id != first.id),
        );
        candidates.extend(by_cost(&request.search_type, true));
        let mut first_limited = None;
        let mut selected = None;
        for candidate in candidates {
            match lookup(candidate.id).await {
                Err(_) => return route_unavailable(),
                Ok(Lookup::RateLimited(until)) => {
                    if first_limited.is_none() && !candidate.fallback_only {
                        first_limited = Some((candidate.id, until));
                    }
                }
                Ok(Lookup::Missing) => {}
                Ok(Lookup::Ready(account)) => {
                    selected = Some((candidate, account));
                    break;
                }
            }
        }
        let Some((provider, account)) = selected else {
            if let Some((provider, until)) = first_limited {
                return rate_limited(provider, until);
            }
            let ids: Vec<&str> = PROVIDERS.iter().map(|provider| provider.id).collect();
            return crate::legacy_error_response(
                StatusCode::BAD_REQUEST,
                &format!(
                    "No credentials configured for any search provider. Add an API key for a search provider ({}) in the dashboard.",
                    ids.join(", ")
                ),
            );
        };
        // Legacy failover: the cheapest other non-fallback provider with an
        // account, then a fallback-only one.
        for candidate in by_cost(&request.search_type, false)
            .into_iter()
            .chain(by_cost(&request.search_type, true))
            .filter(|candidate| candidate.id != provider.id)
        {
            if let Ok(Lookup::Ready(found)) = lookup(candidate.id).await {
                alternate = Some((candidate, found));
                break;
            }
        }
        (provider, account)
    };
    let max_results = request.max_results.min(provider.max_max_results);
    let key = cache_key(&request, provider.id, max_results);
    let ttl = Duration::from_millis(provider.cache_ttl_ms);
    let query = match sanitize_query(&request.query) {
        Ok(query) => query,
        Err(message) => return search_error(400, message),
    };
    let started = Instant::now();
    let context = SearchContext {
        control: &control,
        request: &request,
        query: &query,
        started,
        request_id: format!("search_{}", random_token(16).unwrap_or_default()),
        tenant_id: caller.tenant_id.clone(),
        key_id: caller
            .identity
            .as_ref()
            .map_or_else(String::new, |identity| identity.id.to_string()),
        attempts: std::sync::atomic::AtomicI64::new(0),
    };
    let call = async {
        let primary = call_provider(&context, provider, &account, max_results).await;
        match (primary, &alternate) {
            (Err(failure), Some((alternate, account)))
                if !NON_RETRIABLE.contains(&failure.status)
                    && started.elapsed() < GLOBAL_TIMEOUT =>
            {
                let max = request.max_results.min(alternate.max_max_results);
                call_provider(&context, alternate, account, max)
                    .await
                    .map_err(|_| failure)
            }
            (result, _) => result,
        }
    };
    let (result, cached) = search_cache().get_or_coalesce(&key, ttl, call).await;
    let mut result = match result {
        Ok(result) => result,
        Err(failure) => return search_error(failure.status, &failure.message),
    };
    let served_by = result["provider"]
        .as_str()
        .unwrap_or(provider.id)
        .to_owned();
    if cached {
        // A cache hit never reaches the provider, so it logs its own row.
        context.log(provider.id, "", 200, "", started.elapsed());
    } else if let Some(identity) = caller.identity.as_ref() {
        record_search_usage(&control, identity, &served_by).await;
    }
    let Some(object) = result.as_object_mut() else {
        return search_error(500, "Internal search error");
    };
    if cached {
        object.insert(
            "usage".to_owned(),
            json!({"queries_used":0,"search_cost_usd":0}),
        );
    }
    object.insert("cached".to_owned(), json!(cached));
    let id = format!(
        "search-{}",
        crate::request_uuid_v4()
            .unwrap_or_else(|_| "00000000-0000-4000-8000-000000000000".to_owned())
    );
    let mut answer = Map::new();
    answer.insert("id".to_owned(), json!(id));
    answer.extend(object.clone());
    with_cors((StatusCode::OK, Json(Value::Object(answer))).into_response())
}

/// One search unit at the registry's per-query cost in the native ledger
/// (legacy `recordCost` with `search_cost_usd`); a ledger failure never fails
/// the answer, like the legacy cost recording.
async fn record_search_usage(
    control: &ControlPlane,
    identity: &crate::policy::ClientIdentity,
    provider: &str,
) {
    let Some(entry) = resolve_provider(provider) else {
        return;
    };
    let price = crate::native_usage::UnitPrice {
        per_unit: entry.cost_per_query,
        source: "search-registry",
    };
    let attribution = crate::native_usage::UsageAttribution::default();
    let Ok((event_id, price)) = control
        .begin_priced_unit_usage(
            identity,
            (provider, "web-search"),
            Some(price),
            &attribution,
        )
        .await
    else {
        return;
    };
    let _ = control
        .record_native_unit_usage(
            &event_id,
            identity,
            NativeUnitUsageRecord {
                kind: crate::native_usage::UsageKind::Search,
                provider,
                model: "web-search",
                units: 1,
                price: price.as_ref(),
                attribution: &attribution,
            },
        )
        .await;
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
        serde_json::from_str(include_str!("search_oracle.json")).unwrap()
    }

    #[test]
    fn the_registry_matches_the_legacy_search_providers() {
        let oracle = oracle();
        let providers = oracle["providers"].as_object().unwrap();
        assert_eq!(providers.len(), PROVIDERS.len());
        for provider in &PROVIDERS {
            let legacy = &providers[provider.id];
            let id = provider.id;
            assert_eq!(provider.name, legacy["name"].as_str().unwrap(), "{id}");
            assert_eq!(
                provider.cost_per_query,
                legacy["costPerQuery"].as_f64().unwrap(),
                "{id}"
            );
            assert_eq!(json!(provider.search_types), legacy["searchTypes"], "{id}");
            assert_eq!(
                provider.max_max_results,
                legacy["maxMaxResults"].as_u64().unwrap(),
                "{id}"
            );
            assert_eq!(
                provider.timeout_ms,
                legacy["timeoutMs"].as_u64().unwrap(),
                "{id}"
            );
            assert_eq!(
                provider.cache_ttl_ms,
                legacy["cacheTTLMs"].as_u64().unwrap(),
                "{id}"
            );
            assert_eq!(
                provider.fallback_only,
                legacy["fallbackOnly"].as_bool().unwrap_or(false),
                "{id}"
            );
            assert_eq!(provider.auth_none, legacy["authType"] == "none", "{id}");
            assert_eq!(
                provider.disabled,
                legacy["disabled"].as_bool().unwrap_or(false),
                "{id}"
            );
        }
        for (alias_name, target) in oracle["aliases"].as_object().unwrap() {
            assert_eq!(alias(alias_name), target.as_str().unwrap(), "{alias_name}");
        }
        for case in oracle["selection"].as_array().unwrap() {
            let search_type = case["search_type"].as_str().unwrap_or("web");
            assert_eq!(
                cheapest(search_type).map(|provider| provider.id),
                case["out"].as_str(),
                "{case}"
            );
        }
    }

    #[test]
    fn the_route_schema_answers_the_first_legacy_issue() {
        for case in oracle()["schema"].as_array().unwrap() {
            let parsed = parse_request(&case["body"]);
            if !case["ok"].as_bool().unwrap() {
                assert_eq!(parsed.err().as_deref(), case["message"].as_str(), "{case}");
                continue;
            }
            let parsed = parsed.unwrap_or_else(|message| panic!("{case}: {message}"));
            let data = &case["data"];
            assert_eq!(parsed.query, data["query"].as_str().unwrap(), "{case}");
            assert_eq!(
                parsed.provider.as_deref(),
                data["provider"].as_str(),
                "{case}"
            );
            assert_eq!(parsed.model.as_deref(), data["model"].as_str(), "{case}");
            assert_eq!(parsed.max_results, data["max_results"].as_u64().unwrap());
            assert_eq!(parsed.search_type, data["search_type"].as_str().unwrap());
            assert_eq!(parsed.offset, data["offset"].as_u64().unwrap());
            assert_eq!(
                parsed.country.as_deref(),
                data["country"].as_str(),
                "{case}"
            );
            assert_eq!(
                parsed.language.as_deref(),
                data["language"].as_str(),
                "{case}"
            );
            assert_eq!(parsed.time_range.as_deref(), data["time_range"].as_str());
            assert_eq!(
                parsed.strict_filters,
                data["strict_filters"].as_bool().unwrap()
            );
            match (&parsed.content, data.get("content")) {
                (None, None) => {}
                (Some(content), Some(expected)) => {
                    assert_eq!(content.snippet, expected["snippet"].as_bool().unwrap());
                    assert_eq!(content.full_page, expected["full_page"].as_bool().unwrap());
                    assert_eq!(content.format, expected["format"].as_str().unwrap());
                    assert_eq!(content.max_characters, expected["max_characters"].as_u64());
                }
                other => panic!("{case}: {other:?}"),
            }
            assert_eq!(
                parsed.filters.as_ref().map(|filters| json!({
                    "include_domains":filters.include_domains,
                    "exclude_domains":filters.exclude_domains,
                    "safe_search":filters.safe_search,
                })),
                data.get("filters").map(|filters| json!({
                    "include_domains":filters.get("include_domains"),
                    "exclude_domains":filters.get("exclude_domains"),
                    "safe_search":filters.get("safe_search"),
                })),
                "{case}"
            );
        }
    }

    #[test]
    fn nine_router_models_resolve_like_the_legacy_compat_layer() {
        for case in oracle()["resolution"].as_array().unwrap() {
            let resolved = resolve_model(case["model"].as_str(), case["provider"].as_str());
            let expected = &case["out"];
            match resolved {
                Ok(provider) => {
                    assert_eq!(expected["ok"], true, "{case}");
                    assert_eq!(provider.as_deref(), expected["provider"].as_str(), "{case}");
                }
                Err(reason) => {
                    assert_eq!(expected["ok"], false, "{case}");
                    assert_eq!(reason, expected["reason"].as_str().unwrap(), "{case}");
                }
            }
        }
    }

    #[test]
    fn queries_requests_and_answers_follow_the_legacy_handler() {
        let oracle = oracle();
        for case in oracle["queries"].as_array().unwrap() {
            let out = &case["out"];
            match sanitize_query(case["query"].as_str().unwrap()) {
                Ok(clean) => assert_eq!(clean, out["clean"].as_str().unwrap(), "{case}"),
                Err(error) => assert_eq!(error, out["error"].as_str().unwrap(), "{case}"),
            }
        }
        for case in oracle["builders"].as_array().unwrap() {
            let provider = case["provider"].as_str().unwrap();
            let params = &case["params"];
            let filter: Vec<String> = params["domainFilter"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|domain| domain.as_str().unwrap().to_owned())
                .collect();
            let includes: Vec<String> = filter
                .iter()
                .filter(|domain| !domain.starts_with('-'))
                .cloned()
                .collect();
            let excludes: Vec<String> = filter
                .iter()
                .filter_map(|domain| domain.strip_prefix('-').map(str::to_owned))
                .collect();
            let base = crate::search_providers::default_base_url(provider).unwrap();
            let content = params["contentOptions"]
                .as_object()
                .map(|content| ContentOptions {
                    snippet: true,
                    full_page: content["full_page"].as_bool().unwrap_or(false),
                    format: content["format"].as_str().unwrap_or("text").to_owned(),
                    max_characters: None,
                });
            let prepared = build_request(
                provider,
                base,
                &Params {
                    query: params["query"].as_str().unwrap(),
                    search_type: params["searchType"].as_str().unwrap(),
                    max_results: params["maxResults"].as_u64().unwrap(),
                    token: params["token"].as_str(),
                    country: params["country"].as_str(),
                    language: params["language"].as_str(),
                    includes: &includes,
                    excludes: &excludes,
                    offset: params["offset"].as_u64().unwrap_or(0),
                    time_range: params["timeRange"].as_str(),
                    content: content.as_ref(),
                    provider_options: params["providerOptions"].as_object(),
                    // 2026-12-01T00:00:00Z, the oracle's clock.
                    now_unix_ms: 1_796_083_200_000,
                },
            )
            .unwrap();
            assert_eq!(prepared.url, case["url"].as_str().unwrap(), "{case}");
            assert_eq!(
                if prepared.post { "POST" } else { "GET" },
                case["method"].as_str().unwrap()
            );
            let headers: Map<String, Value> = prepared
                .headers
                .iter()
                .map(|(name, value)| ((*name).to_owned(), json!(value)))
                .collect();
            assert_eq!(Value::Object(headers), case["headers"], "{case}");
            assert_eq!(prepared.body.unwrap_or(Value::Null), case["body"], "{case}");
        }
        for case in oracle["normalized"].as_array().unwrap() {
            let (results, total) = normalize(
                case["provider"].as_str().unwrap(),
                &case["data"],
                case["search_type"].as_str().unwrap(),
                "2026-12-01T00:00:00.000Z",
            );
            assert_eq!(
                json!({"results":results,"totalResults":total.map(js_value)}),
                case["out"],
                "{case}"
            );
        }
    }

    #[tokio::test]
    async fn identical_requests_share_one_provider_call() {
        let cache = SearchCache::default();
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let call = |calls: Arc<std::sync::atomic::AtomicUsize>| async move {
            calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            tokio::time::sleep(Duration::from_millis(50)).await;
            Ok::<_, Failure>(json!({"provider":"serper-search"}))
        };
        let ttl = Duration::from_secs(60);
        let (first, second) = tokio::join!(
            cache.get_or_coalesce("k", ttl, call(calls.clone())),
            cache.get_or_coalesce("k", ttl, call(calls.clone()))
        );
        assert!(first.0.is_ok() && second.0.is_ok());
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_ne!(first.1, second.1);
        let (third, cached) = cache.get_or_coalesce("k", ttl, call(calls.clone())).await;
        assert!(third.is_ok() && cached);
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        let (failed_once, _) = cache
            .get_or_coalesce("fail", ttl, async {
                Err::<Value, _>(failed(500, "x".to_owned()))
            })
            .await;
        assert!(failed_once.is_err());
        let (retried, cached) = cache
            .get_or_coalesce("fail", ttl, call(calls.clone()))
            .await;
        assert!(retried.is_ok() && !cached);
    }

    #[test]
    fn provider_failures_cool_down_like_the_legacy_search() {
        for status in [402, 408, 429, 432, 500, 502, 503, 504] {
            assert!(should_cool_down(status, ""), "{status}");
        }
        assert!(!should_cool_down(400, "bad query"));
        assert!(should_cool_down(400, "Insufficient credits"));
        assert!(should_cool_down(403, "Usage limit reached for this plan"));
        assert!(!should_cool_down(401, "invalid key"));
    }
}
