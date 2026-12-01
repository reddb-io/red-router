//! The Kiro (Amazon Q Developer / AWS CodeWhisperer) OAuth account (legacy
//! registry `kiro`, `open-sse/executors/kiro.ts`,
//! `open-sse/services/kiroRegion.ts`, `open-sse/services/kiroExternalIdp.ts`,
//! `open-sse/services/tokenRefresh/providers/kiro.ts`,
//! `open-sse/translator/request/openai-to-kiro.ts` and chatCore's
//! `open-sse/utils/kiroSanitizer.ts`).
//!
//! A Kiro account calls `generateAssistantResponse` on the CodeWhisperer
//! runtime of its profile's region (the region of the `profileArn`, else a
//! stored profile region, else us-east-1) and answers an AWS EventStream that
//! [`crate::kiro_stream`] translates to OpenAI chunks. A us-east-1 account that
//! is not an API key, IAM Identity Center or External IdP login tries the
//! branded `runtime.us-east-1.kiro.dev` gateway first and falls back to the
//! CodeWhisperer host on 401, 403, 404 or the gateway's "profileArn is
//! required" 400. External IdP tokens carry `TokenType: EXTERNAL_IDP`.
//!
//! Its session refreshes three ways: an External IdP login with a public
//! client `refresh_token` grant at its allow-listed IdP token endpoint, an
//! AWS SSO OIDC login (Builder ID or Identity Center: a client id and secret)
//! at `oidc.{region}.amazonaws.com/token` (re-registering the OIDC client once
//! when its credentials were refused), and any other login at the Kiro social
//! refresh endpoint.
//!
//! The request translation is the legacy translator: system, user and
//! assistant turns merged into the alternating CodeWhisperer history, tool
//! specifications (an oversized description relocated into the prompt),
//! history tool calls and tool results (orphans on either side dropped or
//! inlined as text, assistant text inside an open tool batch deferred),
//! images on Claude models, reasoning effort (the adaptive-thinking envelope
//! and prompt directive, or GPT-5.6 native reasoning), the inference settings
//! and the stable conversation id. chatCore's tool sanitizer then strips the
//! schema keywords Kiro rejects and hash-truncates long tool names, which the
//! answer maps back.

use axum::http::{HeaderMap, HeaderName, HeaderValue};
use serde_json::{json, Map, Value};

use crate::kiro_eventstream::JsJson;

/// The us-east-1 CodeWhisperer runtime (legacy registry `baseUrl`).
pub(crate) const US_EAST_1_URL: &str =
    "https://codewhisperer.us-east-1.amazonaws.com/generateAssistantResponse";
const US_EAST_1_HOST: &str = "codewhisperer.us-east-1.amazonaws.com";
/// The Kiro IDE's branded gateway, tried first where it serves the account.
pub(crate) const BRANDED_GATEWAY_URL: &str =
    "https://runtime.us-east-1.kiro.dev/generateAssistantResponse";
/// Legacy registry `oauth.tokenUrl` (the social refresh endpoint).
pub(crate) const SOCIAL_REFRESH_URL: &str =
    "https://prod.us-east-1.auth.desktop.kiro.dev/refreshToken";
const PROFILE_ARN_REQUIRED: &str = "profileArn is required for this request";
const EXTERNAL_IDP: &str = "external_idp";
const PROFILE_REGIONS: [&str; 2] = ["us-east-1", "eu-central-1"];
const SDK_USER_AGENT: &str = "AWS-SDK-JS/3.0.0 kiro-ide/1.0.0";
const AMZ_USER_AGENT: &str = "aws-sdk-js/3.0.0 kiro-ide/1.0.0";
const STREAMING_TARGET: &str = "AmazonCodeWhispererStreamingService.GenerateAssistantResponse";
const CONVERSATION_NAMESPACE: &str = "34f7193f-561d-4050-bc84-9547d953d6bf";
const DEFAULT_LIFETIME_SECONDS: i64 = 3_600;

/// Identity Center registration of a fresh OIDC client (legacy re-registration).
pub(crate) const OIDC_ISSUER_URL: &str =
    "https://identitycenter.amazonaws.com/ssoins-722374e8c3c8e6c6";

const ALLOWED_IDP_HOST_SUFFIXES: [&str; 16] = [
    "login.microsoftonline.com",
    "login.microsoftonline.us",
    "login.partner.microsoftonline.cn",
    "login.microsoft.com",
    "login.windows.net",
    "sts.windows.net",
    ".okta.com",
    ".oktapreview.com",
    ".okta-emea.com",
    ".auth0.com",
    ".onelogin.com",
    ".pingidentity.com",
    ".pingone.com",
    "accounts.google.com",
    "oauth2.googleapis.com",
    ".amazoncognito.com",
];

fn js_trim(value: &str) -> &str {
    value.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}')
}

fn normalize_string(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_str)
        .map(|value| js_trim(value).to_owned())
        .unwrap_or_default()
}

/// Legacy `AWS_REGION_PATTERN` (`^[a-z]{2}-[a-z]+-\d{1,2}$`): the SSRF guard
/// on a region interpolated into an upstream host.
pub(crate) fn valid_region(region: &str) -> bool {
    let mut parts = region.split('-');
    let (Some(area), Some(name), Some(number), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    area.len() == 2
        && area.bytes().all(|byte| byte.is_ascii_lowercase())
        && !name.is_empty()
        && name.bytes().all(|byte| byte.is_ascii_lowercase())
        && (1..=2).contains(&number.len())
        && number.bytes().all(|byte| byte.is_ascii_digit())
}

/// Legacy `kiroRuntimeHost`.
pub(crate) fn runtime_host(region: &str) -> String {
    if region == "us-east-1" {
        "https://codewhisperer.us-east-1.amazonaws.com".to_owned()
    } else {
        format!("https://q.{region}.amazonaws.com")
    }
}

/// Legacy `regionFromKiroProfileArn`.
pub(crate) fn region_from_profile_arn(profile_arn: Option<&Value>) -> Option<String> {
    let arn = profile_arn?.as_str()?.to_lowercase();
    let rest = arn.strip_prefix("arn:aws:codewhisperer:")?;
    let (region, _) = rest.split_once(':')?;
    (!region.is_empty()
        && region
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-'))
    .then(|| region.to_owned())
}

/// Legacy `resolveKiroRuntimeRegion`: the profile ARN's region, else a stored
/// Q Developer profile region, else us-east-1.
pub(crate) fn resolve_runtime_region(
    profile_arn: Option<&Value>,
    region: Option<&Value>,
) -> String {
    if let Some(region) = region_from_profile_arn(profile_arn) {
        return region;
    }
    let stored = region
        .and_then(Value::as_str)
        .map(|value| js_trim(value).to_lowercase())
        .unwrap_or_default();
    if PROFILE_REGIONS.contains(&stored.as_str()) {
        return stored;
    }
    "us-east-1".to_owned()
}

/// Legacy `isExternalIdpAuthMethod`.
pub(crate) fn is_external_idp(auth_method: Option<&Value>) -> bool {
    normalize_string(auth_method).to_lowercase() == EXTERNAL_IDP
}

/// Legacy `validateExternalIdpTokenEndpoint`: an https URL on an allow-listed
/// identity provider host, normalized.
pub(crate) fn validate_token_endpoint(endpoint: Option<&Value>) -> Result<String, String> {
    let endpoint = normalize_string(endpoint);
    if endpoint.is_empty() {
        return Err("tokenEndpoint is required for external_idp".to_owned());
    }
    let parsed =
        url::Url::parse(&endpoint).map_err(|_| "tokenEndpoint must be a valid URL".to_owned())?;
    if parsed.scheme() != "https" {
        return Err("tokenEndpoint must use https".to_owned());
    }
    let host = parsed.host_str().unwrap_or_default().to_lowercase();
    let allowed = ALLOWED_IDP_HOST_SUFFIXES.iter().any(|suffix| {
        if suffix.starts_with('.') {
            host.ends_with(suffix)
        } else {
            host == *suffix
        }
    });
    if !allowed {
        return Err(format!(
            "tokenEndpoint host is not an allowed identity provider: {host}"
        ));
    }
    Ok(parsed.to_string())
}

/// Legacy `normalizeScope`.
pub(crate) fn normalize_scope(scope: Option<&Value>) -> String {
    match scope {
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| normalize_string(Some(item)))
            .filter(|item| !item.is_empty())
            .collect::<Vec<_>>()
            .join(" "),
        other => normalize_string(other),
    }
}

/// Legacy `buildExternalIdpRefreshParams`: the token endpoint and the form
/// body of the public-client refresh grant.
pub(crate) fn external_idp_refresh(
    refresh_token: &str,
    session: &Map<String, Value>,
) -> Result<(String, String), String> {
    let client_id = normalize_string(
        session
            .get("clientId")
            .filter(|value| !value.is_null())
            .or(session.get("client_id")),
    );
    let endpoint = validate_token_endpoint(
        session
            .get("tokenEndpoint")
            .filter(|value| !value.is_null())
            .or(session.get("token_endpoint")),
    )?;
    let scope = normalize_scope(
        session
            .get("scope")
            .filter(|value| !value.is_null())
            .or(session.get("scopes")),
    );
    if refresh_token.is_empty() {
        return Err("refresh token is required for external_idp refresh".to_owned());
    }
    if client_id.is_empty() {
        return Err("clientId is required for external_idp refresh".to_owned());
    }
    if scope.is_empty() {
        return Err("scope is required for external_idp refresh".to_owned());
    }
    let body = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("grant_type", "refresh_token")
        .append_pair("client_id", &client_id)
        .append_pair("refresh_token", refresh_token)
        .append_pair("scope", &scope)
        .finish();
    Ok((endpoint, body))
}

/// How a Kiro session refreshes.
#[derive(Debug, PartialEq)]
pub(crate) enum RefreshPlan {
    /// The form body for the IdP token endpoint.
    ExternalIdp { endpoint: String, body: String },
    /// AWS SSO OIDC at the token region with the session's client.
    AwsOidc {
        region: String,
        client_id: String,
        client_secret: String,
    },
    /// The Kiro social refresh endpoint.
    Social,
}

/// Legacy `refreshKiroToken` branch selection.
pub(crate) fn refresh_plan(
    refresh_token: &str,
    session: &Map<String, Value>,
) -> Result<RefreshPlan, String> {
    let auth_method = session.get("authMethod");
    if is_external_idp(auth_method) {
        let (endpoint, body) = external_idp_refresh(refresh_token, session)?;
        return Ok(RefreshPlan::ExternalIdp { endpoint, body });
    }
    let text = |key: &str| {
        session
            .get(key)
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
    };
    if let (Some(client_id), Some(client_secret)) = (text("clientId"), text("clientSecret")) {
        if auth_method.and_then(Value::as_str) != Some("imported") {
            let region = text("region").unwrap_or("us-east-1");
            if !valid_region(region) {
                return Err("invalid Kiro token region".to_owned());
            }
            return Ok(RefreshPlan::AwsOidc {
                region: region.to_owned(),
                client_id: client_id.to_owned(),
                client_secret: client_secret.to_owned(),
            });
        }
    }
    Ok(RefreshPlan::Social)
}

/// The AWS SSO OIDC refresh grant (JSON, camelCase).
pub(crate) fn oidc_refresh_body(
    client_id: &str,
    client_secret: &str,
    refresh_token: &str,
) -> Value {
    json!({
        "clientId": client_id,
        "clientSecret": client_secret,
        "refreshToken": refresh_token,
        "grantType": "refresh_token",
    })
}

/// The legacy OIDC client re-registration body.
pub(crate) fn oidc_register_body() -> Value {
    json!({
        "clientName": "kiro-oauth-client",
        "clientType": "public",
        "scopes": ["codewhisperer:completions", "codewhisperer:analysis", "codewhisperer:conversations"],
        "grantTypes": ["urn:ietf:params:oauth:grant-type:device_code", "refresh_token"],
        "issuerUrl": OIDC_ISSUER_URL,
    })
}

/// A refreshed Kiro session.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Refreshed {
    pub(crate) access_token: String,
    pub(crate) refresh_token: String,
    pub(crate) expires_at_unix: i64,
}

/// A refresh answer: snake_case for an External IdP, camelCase otherwise; a
/// missing rotation keeps the current refresh token and a missing lifetime
/// is an hour.
pub(crate) fn parse_refresh(
    value: &Value,
    external_idp: bool,
    refresh_token: &str,
    now: i64,
) -> Option<Refreshed> {
    let (access, refresh, lifetime) = if external_idp {
        ("access_token", "refresh_token", "expires_in")
    } else {
        ("accessToken", "refreshToken", "expiresIn")
    };
    let access_token = value
        .get(access)
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())?;
    let refresh_token = value
        .get(refresh)
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .unwrap_or(refresh_token);
    let lifetime = value
        .get(lifetime)
        .and_then(Value::as_f64)
        .filter(|seconds| *seconds > 0.0 && *seconds <= 31_536_000.0)
        .map_or(DEFAULT_LIFETIME_SECONDS, |seconds| seconds as i64);
    Some(Refreshed {
        access_token: access_token.to_owned(),
        refresh_token: refresh_token.to_owned(),
        expires_at_unix: now.saturating_add(lifetime),
    })
}

/// Legacy terminal refresh errors: `invalid_grant`/`invalid_client` from an
/// IdP, `InvalidGrantException`/`ExpiredTokenException`/`invalid_grant`
/// (`__type`, else `error`) from AWS or Kiro.
pub(crate) fn terminal_refresh_error(value: &Value, external_idp: bool) -> Option<String> {
    let code = if external_idp {
        value.get("error").and_then(Value::as_str)
    } else {
        value
            .get("__type")
            .and_then(Value::as_str)
            .filter(|code| !code.is_empty())
            .or_else(|| value.get("error").and_then(Value::as_str))
    }?;
    let terminal = if external_idp {
        matches!(code, "invalid_grant" | "invalid_client")
    } else {
        matches!(
            code,
            "InvalidGrantException" | "ExpiredTokenException" | "invalid_grant"
        )
    };
    terminal.then(|| code.to_owned())
}

/// The account settings a Kiro request needs (from its session).
#[derive(Clone, Debug, Default)]
pub(crate) struct KiroAccount {
    pub(crate) auth_method: Option<String>,
    pub(crate) profile_arn: Option<String>,
}

impl KiroAccount {
    /// The account of a native Kiro session (`{"kiro": {…}}`).
    pub(crate) fn from_session(session: &Value) -> Self {
        let kiro = session.get("kiro");
        let text = |key: &str| {
            kiro.and_then(|kiro| kiro.get(key))
                .and_then(Value::as_str)
                .map(str::to_owned)
        };
        KiroAccount {
            auth_method: text("authMethod"),
            profile_arn: text("profileArn").filter(|value| !value.is_empty()),
        }
    }

    fn external_idp(&self) -> bool {
        self.auth_method
            .as_deref()
            .is_some_and(|method| js_trim(method).eq_ignore_ascii_case(EXTERNAL_IDP))
    }

    /// API key, Identity Center and External IdP logins only reach the
    /// CodeWhisperer host (the branded gateway refuses their tokens).
    fn codewhisperer_only(&self) -> bool {
        matches!(self.auth_method.as_deref(), Some("api_key" | "idc")) || self.external_idp()
    }

    /// The branded gateway to try before `upstream`, when it serves the
    /// account (a us-east-1 CodeWhisperer upstream).
    pub(crate) fn gateway_before(&self, upstream: &url::Url) -> Option<url::Url> {
        (upstream.host_str() == Some(US_EAST_1_HOST) && !self.codewhisperer_only())
            .then(|| url::Url::parse(BRANDED_GATEWAY_URL).ok())
            .flatten()
    }

    /// Legacy `buildHeaders` without the authorization (the stored bearer).
    pub(crate) fn headers(&self, invocation_id: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        let mut set = |name: &'static str, value: &str| {
            if let Ok(value) = HeaderValue::from_str(value) {
                headers.insert(HeaderName::from_static(name), value);
            }
        };
        set("content-type", "application/json");
        set("accept", "application/vnd.amazon.eventstream");
        set("x-amz-target", STREAMING_TARGET);
        set("user-agent", SDK_USER_AGENT);
        set("x-amz-user-agent", AMZ_USER_AGENT);
        set("amz-sdk-request", "attempt=1; max=3");
        set("amz-sdk-invocation-id", invocation_id);
        set("x-amzn-bedrock-cache-control", "enable");
        set("anthropic-beta", "prompt-caching-2024-07-31");
        if self.auth_method.as_deref() == Some("api_key") {
            set("tokentype", "API_KEY");
        } else if self.external_idp() {
            set("tokentype", "EXTERNAL_IDP");
        }
        headers
    }
}

/// Statuses on which the next candidate endpoint may serve the request.
pub(crate) fn fallback_status(status: u16) -> bool {
    matches!(status, 401 | 403 | 404)
}

/// The branded gateway's "profileArn is required" rejection.
pub(crate) fn profile_arn_rejection(status: u16, body: &[u8]) -> bool {
    status == 400 && String::from_utf8_lossy(body).contains(PROFILE_ARN_REQUIRED)
}

// ── Request translation ──

const UNSUPPORTED_CONTEXT_1M: &str = "[kr/*] '[1m]' suffix is not supported by Kiro upstream. Kiro is AWS Bedrock-backed and does not honor Anthropic's context-1m beta. Use a direct-Anthropic provider for 1M-context routing.";
const UNSUPPORTED_AGENTIC: &str = "Kiro agentic aliases are not supported. The '-agentic' suffix did not change the upstream request; select a real Kiro model instead.";
const UNSUPPORTED_THINKING: &str = "This Kiro model does not support the '-thinking' alias. Use a model returned by Kiro's live catalog with Thinking capability.";
const REMOVED_AUTO_ALIAS: &str =
    "'auto-kiro' is not a real Kiro upstream model. Select a model returned by the live catalog.";
const INVALID_MESSAGE: &str = "Invalid Kiro request message";
const INVALID_TOOL: &str = "Invalid Kiro request tool";
const TOOL_USE_NAMESPACE: &str = "a1b2c3d4-e5f6-7890-abcd-ef1234567890";
/// Kiro rejects a `toolSpecification.description` longer than this (UTF-16).
const TOOL_DESCRIPTION_MAX: usize = 10_000;
/// Kiro rejects a tool name longer than this (UTF-16).
const TOOL_NAME_MAX: usize = 64;
/// JSON-Schema keywords Kiro rejects anywhere in a tool schema (chatCore's
/// `sanitizeKiroTools`).
const STRIPPED_SCHEMA_KEYS: [&str; 17] = [
    "additionalProperties",
    "anyOf",
    "oneOf",
    "allOf",
    "not",
    "$schema",
    "$id",
    "$ref",
    "$defs",
    "definitions",
    "if",
    "then",
    "else",
    "unevaluatedProperties",
    "unevaluatedItems",
    "contentEncoding",
    "contentMediaType",
];

fn adaptive_thinking(model: &str) -> bool {
    matches!(model, "claude-opus-5" | "claude-sonnet-5")
}

fn native_reasoning(model: &str) -> bool {
    matches!(model, "gpt-5.6-sol" | "gpt-5.6-terra" | "gpt-5.6-luna")
}

/// `capMaxOutputTokens`/`capThinkingBudget` for a bare Kiro model id: the
/// static model spec's `maxOutputTokens` and `thinkingBudgetCap` (only the
/// adaptive-thinking models reach them).
fn model_caps(model: &str) -> Option<(f64, f64)> {
    adaptive_thinking(model).then_some((128_000.0, 120_000.0))
}

/// Legacy `resolveKiroModelAlias` (after the `[1m]` refusal): the upstream
/// model id and whether the `-thinking` alias asked for reasoning.
pub(crate) fn resolve_model(model: &str) -> Result<(String, bool), &'static str> {
    if model.to_lowercase().contains("[1m]") {
        return Err(UNSUPPORTED_CONTEXT_1M);
    }
    if model.ends_with("-agentic") {
        return Err(UNSUPPORTED_AGENTIC);
    }
    if model == "auto-kiro" {
        return Err(REMOVED_AUTO_ALIAS);
    }
    let thinking = model.ends_with("-thinking");
    let base = model.strip_suffix("-thinking").unwrap_or(model);
    let dotted = regex::Regex::new(r"^(claude-(?:opus|sonnet|haiku|3-\d+)-\d+)-(\d{1,2})$")
        .ok()
        .and_then(|pattern| {
            pattern
                .captures(base)
                .map(|captures| format!("{}.{}", &captures[1], &captures[2]))
        })
        .unwrap_or_else(|| base.to_owned());
    if thinking && !adaptive_thinking(&dotted) {
        return Err(UNSUPPORTED_THINKING);
    }
    Ok((dotted, thinking))
}

/// `Number(value)` for a JSON value.
fn js_to_number(value: &Value) -> f64 {
    match value {
        Value::Null => 0.0,
        Value::Bool(value) => f64::from(u8::from(*value)),
        Value::Number(number) => number.as_f64().unwrap_or(f64::NAN),
        Value::String(text) => {
            let text = js_trim(text);
            if text.is_empty() {
                0.0
            } else {
                text.parse::<f64>()
                    .ok()
                    .filter(|_| !text.contains(['i', 'I', 'n', 'N']))
                    .unwrap_or(f64::NAN)
            }
        }
        Value::Array(items) if items.is_empty() => 0.0,
        Value::Array(items) if items.len() == 1 => js_to_number(&items[0]),
        _ => f64::NAN,
    }
}

/// Legacy `resolveKiroEffort`.
fn requested_effort(body: &Value) -> String {
    let mut effort = body
        .get("reasoning_effort")
        .and_then(Value::as_str)
        .map(str::to_lowercase)
        .unwrap_or_default();
    if effort.is_empty() {
        if let Some(value) = body
            .get("output_config")
            .and_then(|config| config.get("effort"))
            .and_then(Value::as_str)
        {
            effort = value.to_lowercase();
        }
    }
    if effort.is_empty() {
        if let Some(thinking) = body.get("thinking").filter(|value| value.is_object()) {
            match thinking.get("type").and_then(Value::as_str) {
                Some("enabled") => {
                    let budget = thinking
                        .get("budget_tokens")
                        .map(js_to_number)
                        .filter(|budget| !budget.is_nan())
                        .unwrap_or(0.0);
                    effort = if budget >= 32_000.0 {
                        "high"
                    } else if budget >= 16_000.0 {
                        "medium"
                    } else if budget > 0.0 {
                        "low"
                    } else {
                        ""
                    }
                    .to_owned();
                }
                Some("adaptive") => effort = "high".to_owned(),
                _ => {}
            }
        }
    }
    if effort == "minimal" {
        effort = "low".to_owned();
    }
    if matches!(effort.as_str(), "low" | "medium" | "high" | "xhigh" | "max") {
        effort
    } else {
        String::new()
    }
}

/// Legacy `thinkingLengthForEffort`.
fn thinking_length(effort: &str) -> f64 {
    match effort {
        "max" => 120_000.0,
        "xhigh" => 64_000.0,
        "high" => 32_000.0,
        "medium" => 16_000.0,
        _ => 8_000.0,
    }
}

fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(value)) => *value,
        Some(Value::Number(number)) => number.as_f64().is_some_and(|value| value != 0.0),
        Some(Value::String(text)) => !text.is_empty(),
        Some(_) => true,
    }
}

/// `a || b || …`: the first truthy operand, else the last one.
fn js_or<'a>(operands: &[Option<&'a Value>]) -> Option<&'a Value> {
    operands
        .iter()
        .copied()
        .find(|operand| truthy(*operand))
        .unwrap_or_else(|| operands.last().copied().flatten())
}

/// `String(value)` (`undefined` for a missing value).
fn js_string(value: Option<&Value>) -> String {
    match value {
        None => "undefined".to_owned(),
        Some(Value::Null) => "null".to_owned(),
        Some(Value::Bool(value)) => value.to_string(),
        Some(Value::Number(number)) => number
            .as_f64()
            .map(crate::response_cache::js_number)
            .unwrap_or_default(),
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| match item {
                Value::Null => String::new(),
                other => js_string(Some(other)),
            })
            .collect::<Vec<_>>()
            .join(","),
        Some(Value::Object(_)) => "[object Object]".to_owned(),
    }
}

/// `part.text || ""`.
fn part_text(part: &Value) -> String {
    let text = part.get("text");
    if truthy(text) {
        js_string(text)
    } else {
        String::new()
    }
}

/// `part.text` as `Array.prototype.join` renders it.
fn joined_text(part: &Value) -> String {
    match part.get("text") {
        None | Some(Value::Null) => String::new(),
        other => js_string(other),
    }
}

fn kind(part: &Value) -> Option<&str> {
    part.get("type").and_then(Value::as_str)
}

/// `String(value)` of an order-preserving value.
fn js_display(value: &JsJson) -> String {
    match value {
        JsJson::Null => "null".to_owned(),
        JsJson::Bool(value) => value.to_string(),
        JsJson::Number(value) => crate::response_cache::js_number(*value),
        JsJson::String(text) => text.clone(),
        JsJson::Array(items) => items
            .iter()
            .map(|item| match item {
                JsJson::Null => String::new(),
                other => js_display(other),
            })
            .collect::<Vec<_>>()
            .join(","),
        JsJson::Object(_) => "[object Object]".to_owned(),
    }
}

/// Legacy `serializeToolResultContent` (on the client's member order, which
/// `JSON.stringify` of an unknown block keeps).
fn serialize_tool_result(content: Option<&JsJson>) -> String {
    const NO_OUTPUT: &str = "(no output)";
    let blocks = match content {
        None | Some(JsJson::Null) => return NO_OUTPUT.to_owned(),
        Some(JsJson::String(text)) if text.is_empty() => return NO_OUTPUT.to_owned(),
        Some(JsJson::String(text)) => return text.clone(),
        Some(JsJson::Array(blocks)) => blocks,
        Some(other) => return other.stringify(),
    };
    let mut parts: Vec<String> = Vec::new();
    for block in blocks {
        if !block.is_object_like() {
            continue;
        }
        let kind = block.get("type").and_then(JsJson::as_str);
        match (kind, block.get("text")) {
            (Some("text"), Some(JsJson::String(text))) => {
                if !text.is_empty() {
                    parts.push(text.clone());
                }
            }
            (Some("image" | "image_url"), _) => {
                let nullish = |value: &&JsJson| !matches!(value, JsJson::Null);
                let media_type = block
                    .get("source")
                    .and_then(|source| source.get("media_type"))
                    .filter(nullish)
                    .or_else(|| block.get("media_type").filter(nullish))
                    .map_or_else(|| "image".to_owned(), js_display);
                parts.push(format!("[image: {media_type}]"));
            }
            _ => {
                let text = block.stringify();
                if text != "{}" {
                    parts.push(text);
                }
            }
        }
    }
    let joined = parts.join("\n");
    if joined.is_empty() {
        NO_OUTPUT.to_owned()
    } else {
        joined
    }
}

/// The order-preserving copy of a value: the client's own bytes when given,
/// else the (key-sorted) value itself.
fn ordered_or(ordered: Option<&JsJson>, value: Option<&Value>) -> Option<JsJson> {
    if let Some(ordered) = ordered {
        return Some(ordered.clone());
    }
    value.map(|value| serde::Deserialize::deserialize(value).unwrap_or(JsJson::Null))
}

fn js_index(value: Option<&JsJson>, index: usize) -> Option<&JsJson> {
    match value? {
        JsJson::Array(items) => items.get(index),
        _ => None,
    }
}

/// Legacy `parseToolInput`.
fn parse_tool_input(value: Option<&Value>) -> Value {
    match value {
        Some(object @ Value::Object(_)) => object.clone(),
        Some(Value::String(text)) => match serde_json::from_str::<Value>(js_trim(text)) {
            Ok(object @ Value::Object(_)) => object,
            _ => json!({}),
        },
        _ => json!({}),
    }
}

/// Legacy `normalizeKiroToolSchema`: drops `additionalProperties` and empty
/// `required` arrays at every depth.
fn normalize_tool_schema(schema: &Value) -> Value {
    let Some(source) = schema.as_object() else {
        return json!({"type": "object", "properties": {}});
    };
    let mut result = Map::new();
    for (key, value) in source {
        if key == "required" && value.as_array().is_some_and(Vec::is_empty) {
            continue;
        }
        if key == "additionalProperties" {
            continue;
        }
        let normalized = match value {
            Value::Object(properties) if key == "properties" => Value::Object(
                properties
                    .iter()
                    .map(|(name, property)| (name.clone(), normalize_tool_schema(property)))
                    .collect(),
            ),
            Value::Object(_) => normalize_tool_schema(value),
            Value::Array(items) => Value::Array(
                items
                    .iter()
                    .map(|item| {
                        if item.is_object() {
                            normalize_tool_schema(item)
                        } else {
                            item.clone()
                        }
                    })
                    .collect(),
            ),
            other => other.clone(),
        };
        result.insert(key.clone(), normalized);
    }
    Value::Object(result)
}

/// Legacy `buildKiroToolSpecs`: the tool specifications and the
/// documentation of the tools whose description was too long to keep.
fn build_tool_specs(tools: &[Value]) -> Result<(Vec<Value>, String), &'static str> {
    let mut docs: Vec<String> = Vec::new();
    let mut specs = Vec::with_capacity(tools.len());
    for tool in tools {
        if tool.is_null() {
            return Err(INVALID_TOOL);
        }
        let function = tool.get("function");
        let name = js_or(&[function.and_then(|f| f.get("name")), tool.get("name")]);
        let label = js_string(name);
        let mut description = match [
            function.and_then(|f| f.get("description")),
            tool.get("description"),
        ]
        .into_iter()
        .find(|value| truthy(*value))
        {
            None => String::new(),
            Some(Some(Value::String(text))) => text.clone(),
            Some(_) => return Err(INVALID_TOOL),
        };
        if js_trim(&description).is_empty() {
            description = format!("Tool: {label}");
        }
        if description.encode_utf16().count() > TOOL_DESCRIPTION_MAX {
            docs.push(format!("## Tool: {label}\n\n{description}"));
            description = format!("[Full documentation in system prompt under '## Tool: {label}']");
        }
        let schema = [
            function.and_then(|f| f.get("parameters")),
            tool.get("parameters"),
            tool.get("input_schema"),
        ]
        .into_iter()
        .find(|value| truthy(*value))
        .flatten()
        .map_or_else(|| json!({}), normalize_tool_schema);
        let mut spec = Map::new();
        if let Some(name) = name {
            spec.insert("name".to_owned(), name.clone());
        }
        spec.insert("description".to_owned(), Value::String(description));
        spec.insert("inputSchema".to_owned(), json!({"json": schema}));
        specs.push(json!({"toolSpecification": spec}));
    }
    Ok((specs, docs.join("\n\n---\n\n")))
}

/// Legacy tool schema synthesis: without declared tools, the names of the
/// history's tool calls become minimal tools.
fn synthesize_tools(messages: &[Value]) -> Vec<Value> {
    let mut names: Vec<String> = Vec::new();
    let mut push = |name: Option<&Value>| {
        if let Some(Value::String(name)) = name {
            if !name.is_empty() && !names.contains(name) {
                names.push(name.clone());
            }
        }
    };
    for message in messages {
        if message.get("role").and_then(Value::as_str) != Some("assistant") {
            continue;
        }
        if let Some(calls) = message.get("tool_calls").and_then(Value::as_array) {
            for call in calls {
                push(js_or(&[
                    call.get("function").and_then(|f| f.get("name")),
                    call.get("name"),
                ]));
            }
        }
        if let Some(parts) = message.get("content").and_then(Value::as_array) {
            for part in parts {
                if kind(part) == Some("tool_use") {
                    push(part.get("name"));
                }
            }
        }
    }
    names
        .into_iter()
        .map(|name| {
            json!({
                "type": "function",
                "function": {
                    "name": name,
                    "description": format!("Tool: {name}"),
                    "parameters": {"type": "object", "properties": {}, "required": []},
                }
            })
        })
        .collect()
}

/// `!msg.tool_calls || msg.tool_calls.length === 0`.
fn no_tool_calls(message: &Value) -> bool {
    match message.get("tool_calls") {
        value if !truthy(value) => true,
        Some(Value::Array(calls)) => calls.is_empty(),
        _ => false,
    }
}

fn has_part(message: &Value, wanted: &str) -> bool {
    message
        .get("content")
        .and_then(Value::as_array)
        .is_some_and(|parts| parts.iter().any(|part| kind(part) == Some(wanted)))
}

/// A text-only assistant message (no tool calls, no `tool_use` blocks).
fn text_only_assistant(message: &Value) -> bool {
    message.get("role").and_then(Value::as_str) == Some("assistant")
        && no_tool_calls(message)
        && !has_part(message, "tool_use")
}

/// Legacy `hasFollowingToolResult` (issue #8903): is the text-only assistant
/// message at `index` inside a tool-result batch that continues after it?
fn has_following_tool_result(messages: &[Value], index: usize) -> bool {
    for next in &messages[index + 1..] {
        match next.get("role").and_then(Value::as_str) {
            Some("tool") => return true,
            Some("user") => {
                let empty = Vec::new();
                let blocks = next
                    .get("content")
                    .and_then(Value::as_array)
                    .unwrap_or(&empty);
                if blocks
                    .iter()
                    .any(|block| kind(block) == Some("tool_result"))
                {
                    let has_text = blocks.iter().any(|block| {
                        (kind(block) == Some("text") || truthy(block.get("text")))
                            && block
                                .get("text")
                                .and_then(Value::as_str)
                                .is_some_and(|text| !js_trim(text).is_empty())
                    });
                    if !has_text {
                        return true;
                    }
                }
                return false;
            }
            Some("assistant") if text_only_assistant(next) => continue,
            _ => return false,
        }
    }
    false
}

#[derive(Default)]
struct UserTurn {
    content: String,
    images: Vec<Value>,
    tool_results: Option<Vec<Value>>,
    tools: Option<Vec<Value>>,
    synthetic: bool,
}

impl UserTurn {
    fn text(content: &str, synthetic: bool) -> Self {
        UserTurn {
            content: content.to_owned(),
            synthetic,
            ..UserTurn::default()
        }
    }

    /// The `userInputMessageContext`, when it has members.
    fn context(&self) -> Option<Value> {
        let mut context = Map::new();
        if let Some(results) = &self.tool_results {
            context.insert("toolResults".to_owned(), Value::Array(results.clone()));
        }
        if let Some(tools) = &self.tools {
            context.insert("tools".to_owned(), Value::Array(tools.clone()));
        }
        (!context.is_empty()).then_some(Value::Object(context))
    }

    /// Orphaned tool results (no preceding assistant tool uses) become text.
    fn inline_tool_results(&mut self) {
        let Some(results) = self.tool_results.take() else {
            return;
        };
        let texts = results
            .iter()
            .map(|result| {
                let text = result
                    .get("content")
                    .and_then(Value::as_array)
                    .map(|parts| parts.iter().map(part_text).collect::<Vec<_>>().join("\n"))
                    .unwrap_or_default();
                let id = result.get("toolUseId");
                if truthy(id) {
                    format!("[Tool Result ({})]\n{text}", js_string(id))
                } else {
                    format!("[Tool Result]\n{text}")
                }
            })
            .collect::<Vec<_>>()
            .join("\n\n");
        self.content = if self.content.is_empty() {
            texts
        } else {
            format!("{}\n\n{texts}", self.content)
        };
    }
}

struct AssistantTurn {
    content: String,
    tool_uses: Option<Vec<Value>>,
}

impl AssistantTurn {
    fn has_tool_uses(&self) -> bool {
        self.tool_uses.as_ref().is_some_and(|uses| !uses.is_empty())
    }
}

enum Turn {
    User(UserTurn),
    Assistant(AssistantTurn),
}

/// Which turn carries the relocated tool documentation.
#[derive(Clone, Copy, PartialEq)]
enum DocsCarrier {
    History(usize),
    Current,
}

/// The legacy `convertMessages` state.
struct Converter<'a> {
    messages: &'a [Value],
    ordered: Option<&'a JsJson>,
    specs: Option<&'a (Vec<Value>, String)>,
    supports_images: bool,
    history: Vec<Turn>,
    pending_user: Vec<String>,
    pending_assistant: Vec<String>,
    pending_results: Vec<Value>,
    deferred: Vec<String>,
    pending_images: Vec<Value>,
    /// `None` is the legacy `null` role; a non-string role has a sentinel.
    current: Option<String>,
    tools_attached: bool,
    tool_docs: String,
    carrier: Option<DocsCarrier>,
}

/// What `convertMessages` returns.
struct Conversation {
    history: Vec<Turn>,
    current: UserTurn,
    tool_docs: String,
}

fn joined_trimmed(parts: &[String]) -> String {
    js_trim(&parts.join("\n\n")).to_owned()
}

impl Converter<'_> {
    fn flush(&mut self) {
        match self.current.as_deref() {
            Some("user") => {
                let text = joined_trimmed(&self.pending_user);
                let has_context =
                    !self.pending_results.is_empty() || !self.pending_images.is_empty();
                let content = if !text.is_empty() {
                    text
                } else if has_context {
                    String::new()
                } else {
                    "(empty)".to_owned()
                };
                let mut turn = UserTurn {
                    content,
                    images: std::mem::take(&mut self.pending_images),
                    tool_results: (!self.pending_results.is_empty())
                        .then(|| std::mem::take(&mut self.pending_results)),
                    ..UserTurn::default()
                };
                if let Some((specs, docs)) = self.specs.filter(|_| !self.tools_attached) {
                    turn.tools = Some(specs.clone());
                    if !docs.is_empty() {
                        self.tool_docs = docs.clone();
                        self.carrier = Some(DocsCarrier::History(self.history.len()));
                    }
                    self.tools_attached = true;
                }
                self.history.push(Turn::User(turn));
                self.pending_user.clear();
                if !self.deferred.is_empty() {
                    let content = joined_trimmed(&self.deferred);
                    self.history.push(Turn::Assistant(AssistantTurn {
                        content: if content.is_empty() {
                            "(empty)".to_owned()
                        } else {
                            content
                        },
                        tool_uses: None,
                    }));
                    self.deferred.clear();
                }
            }
            Some("assistant") => {
                let content = joined_trimmed(&self.pending_assistant);
                self.history.push(Turn::Assistant(AssistantTurn {
                    content: if content.is_empty() {
                        "(empty)".to_owned()
                    } else {
                        content
                    },
                    tool_uses: None,
                }));
                self.pending_assistant.clear();
            }
            _ => {}
        }
    }

    /// The images of a user content block (Claude models only).
    fn read_image(&mut self, block: &Value) {
        if !self.supports_images {
            return;
        }
        let from_data_url = |url: &str| -> Option<Value> {
            if !url.starts_with("data:") {
                return None;
            }
            let mut pieces = url.split(',');
            let header = pieces.next().unwrap_or_default();
            let bytes = pieces.next().filter(|bytes| !bytes.is_empty())?;
            let media_type = header
                .split(';')
                .next()
                .unwrap_or_default()
                .replacen("data:", "", 1);
            let format = media_type
                .split('/')
                .nth(1)
                .filter(|format| !format.is_empty())
                .unwrap_or("jpeg");
            Some(json!({"format": format, "source": {"bytes": bytes}}))
        };
        let image = match kind(block) {
            Some("image_url") => block
                .get("image_url")
                .and_then(|image| image.get("url"))
                .and_then(Value::as_str)
                .and_then(from_data_url),
            Some("image")
                if block
                    .get("source")
                    .and_then(|source| source.get("type"))
                    .and_then(Value::as_str)
                    == Some("base64") =>
            {
                let source = &block["source"];
                let media_type = source
                    .get("media_type")
                    .and_then(Value::as_str)
                    .filter(|media| !media.is_empty())
                    .unwrap_or("image/jpeg");
                let format = media_type
                    .split('/')
                    .nth(1)
                    .filter(|format| !format.is_empty())
                    .unwrap_or("jpeg");
                truthy(source.get("data"))
                    .then(|| json!({"format": format, "source": {"bytes": source["data"].clone()}}))
            }
            Some("image") => block
                .get("image")
                .and_then(Value::as_str)
                .and_then(from_data_url),
            _ => None,
        };
        if let Some(image) = image {
            self.pending_images.push(image);
        }
    }

    fn user_message(&mut self, index: usize, message: &Value) {
        let role = message.get("role").and_then(Value::as_str);
        let ordered_content = self
            .ordered
            .and_then(|ordered| ordered.get("messages"))
            .and_then(|messages| js_index(Some(messages), index))
            .and_then(|message| message.get("content"));
        let mut content = String::new();
        match message.get("content") {
            Some(Value::String(text)) => content = text.clone(),
            Some(Value::Array(parts)) => {
                content = parts
                    .iter()
                    .filter(|part| kind(part) == Some("text") || truthy(part.get("text")))
                    .map(part_text)
                    .collect::<Vec<_>>()
                    .join("\n");
                for part in parts {
                    self.read_image(part);
                }
                for (position, part) in parts.iter().enumerate() {
                    if kind(part) != Some("tool_result") {
                        continue;
                    }
                    let ordered =
                        js_index(ordered_content, position).and_then(|block| block.get("content"));
                    let text =
                        serialize_tool_result(ordered_or(ordered, part.get("content")).as_ref());
                    let mut result = Map::new();
                    if let Some(id) = part.get("tool_use_id") {
                        result.insert("toolUseId".to_owned(), id.clone());
                    }
                    let status = if truthy(part.get("is_error")) {
                        "error"
                    } else {
                        "success"
                    };
                    result.insert("status".to_owned(), json!(status));
                    result.insert("content".to_owned(), json!([{"text": text}]));
                    self.pending_results.push(Value::Object(result));
                }
            }
            _ => {}
        }
        if role == Some("tool") {
            let text =
                serialize_tool_result(ordered_or(ordered_content, message.get("content")).as_ref());
            let mut result = Map::new();
            if let Some(id) = message.get("tool_call_id") {
                result.insert("toolUseId".to_owned(), id.clone());
            }
            result.insert("status".to_owned(), json!("success"));
            result.insert("content".to_owned(), json!([{"text": text}]));
            self.pending_results.push(Value::Object(result));
        } else if !content.is_empty() {
            self.pending_user.push(if role == Some("system") {
                format!("<system-reminder>\n{content}\n</system-reminder>")
            } else {
                content
            });
        }
    }

    fn assistant_message(&mut self, message: &Value) -> Result<(), &'static str> {
        let mut text = String::new();
        let mut tool_uses: Vec<&Value> = Vec::new();
        match message.get("content") {
            Some(Value::Array(parts)) => {
                text = js_trim(
                    &parts
                        .iter()
                        .filter(|part| kind(part) == Some("text"))
                        .map(joined_text)
                        .collect::<Vec<_>>()
                        .join("\n"),
                )
                .to_owned();
                tool_uses = parts
                    .iter()
                    .filter(|part| kind(part) == Some("tool_use"))
                    .collect();
            }
            Some(Value::String(content)) => text = js_trim(content).to_owned(),
            _ => {}
        }
        match message.get("tool_calls") {
            Some(Value::Array(calls)) if !calls.is_empty() => tool_uses = calls.iter().collect(),
            Some(Value::String(calls)) if !calls.is_empty() => return Err(INVALID_MESSAGE),
            _ => {}
        }
        if !text.is_empty() {
            self.pending_assistant.push(text);
        }
        if tool_uses.is_empty() {
            return Ok(());
        }
        self.flush();
        let uses = tool_uses
            .iter()
            .enumerate()
            .map(|(index, call)| tool_use(call, index))
            .collect::<Result<Vec<_>, _>>()?;
        if let Some(Turn::Assistant(last)) = self.history.last_mut() {
            last.tool_uses = Some(uses);
        }
        self.current = None;
        Ok(())
    }

    fn convert(mut self) -> Result<Conversation, &'static str> {
        let messages = self.messages;
        for (index, message) in messages.iter().enumerate() {
            let original = message.get("role").and_then(Value::as_str);
            let role = match (message.get("role"), original) {
                (_, Some("system" | "tool")) => "user".to_owned(),
                (_, Some(role)) => role.to_owned(),
                (None, None) => "\0undefined".to_owned(),
                (Some(other), None) => format!("\0{other}"),
            };
            let interrupts = text_only_assistant(message)
                && self.current.as_deref() == Some("user")
                && !self.pending_results.is_empty()
                && has_following_tool_result(messages, index);
            if interrupts {
                let text = match message.get("content") {
                    Some(Value::String(text)) => js_trim(text).to_owned(),
                    Some(Value::Array(parts)) => js_trim(
                        &parts
                            .iter()
                            .filter(|part| kind(part) == Some("text") || truthy(part.get("text")))
                            .map(part_text)
                            .collect::<Vec<_>>()
                            .join("\n"),
                    )
                    .to_owned(),
                    _ => String::new(),
                };
                if !text.is_empty() {
                    self.deferred.push(text);
                }
                continue;
            }
            if !self.deferred.is_empty()
                && self.current.as_deref() == Some("user")
                && original != Some("tool")
                && !has_part(message, "tool_result")
            {
                self.flush();
                self.current = None;
            }
            if self.current.is_some() && self.current.as_deref() != Some(role.as_str()) {
                self.flush();
            }
            self.current = Some(role.clone());
            if role == "user" {
                self.user_message(index, message);
            } else if role == "assistant" {
                self.assistant_message(message)?;
            }
        }
        if self.current.is_some() {
            self.flush();
        }
        let mut history = std::mem::take(&mut self.history);
        let mut current = if matches!(history.last(), Some(Turn::User(_))) {
            if self.carrier == Some(DocsCarrier::History(history.len() - 1)) {
                self.carrier = Some(DocsCarrier::Current);
            }
            match history.pop() {
                Some(Turn::User(turn)) => turn,
                _ => UserTurn::text("...", false),
            }
        } else {
            UserTurn::text("...", false)
        };
        if current.tools.is_none() {
            current.tools = history.iter().find_map(|turn| match turn {
                Turn::User(turn) => turn.tools.clone(),
                Turn::Assistant(_) => None,
            });
        }
        if let Some((specs, docs)) = self.specs {
            if !self.tools_attached && current.tools.is_none() {
                current.tools = Some(specs.clone());
                if !docs.is_empty() {
                    self.tool_docs = docs.clone();
                    self.carrier = Some(DocsCarrier::Current);
                }
            }
        }
        if !self.tool_docs.is_empty() {
            if let Some(DocsCarrier::History(index)) = self.carrier {
                if let Some(Turn::User(turn)) = history.get_mut(index) {
                    turn.content = format!(
                        "# Tool Documentation\n\n{}\n\n---\n\n{}",
                        self.tool_docs, turn.content
                    );
                }
                self.tool_docs.clear();
            }
        }
        for turn in &mut history {
            if let Turn::User(turn) = turn {
                turn.tools = None;
            }
        }
        let mut merged: Vec<Turn> = Vec::new();
        for turn in history {
            let same_role = matches!(
                (merged.last(), &turn),
                (Some(Turn::User(_)), Turn::User(_))
                    | (Some(Turn::Assistant(_)), Turn::Assistant(_))
            );
            if !same_role {
                merged.push(turn);
                continue;
            }
            match (merged.last_mut(), turn) {
                (Some(Turn::User(previous)), Turn::User(item)) => {
                    previous.content = if previous.content.is_empty() {
                        item.content
                    } else {
                        format!("{}\n\n{}", previous.content, item.content)
                    };
                    previous.tool_results = match (previous.tool_results.take(), item.tool_results)
                    {
                        (Some(mut existing), Some(more)) => {
                            existing.extend(more);
                            Some(existing)
                        }
                        (existing, None) => existing,
                        (None, more) => more,
                    };
                }
                (Some(Turn::Assistant(previous)), Turn::Assistant(item)) => {
                    previous.content = if previous.content.is_empty() {
                        item.content
                    } else {
                        format!("{}\n\n{}", previous.content, item.content)
                    };
                    if let Some(more) = item.tool_uses {
                        previous.tool_uses.get_or_insert_with(Vec::new).extend(more);
                    }
                }
                _ => {}
            }
        }
        if matches!(merged.first(), Some(Turn::Assistant(_))) {
            merged.insert(0, Turn::User(UserTurn::text("(empty)", true)));
        }
        // Whether the turn before each one advertises tool uses.
        let preceded_by_uses: Vec<bool> = std::iter::once(false)
            .chain(
                merged
                    .iter()
                    .map(|turn| matches!(turn, Turn::Assistant(turn) if turn.has_tool_uses())),
            )
            .collect();
        for (turn, answered) in merged.iter_mut().zip(preceded_by_uses) {
            if let Turn::User(turn) = turn {
                if turn.tool_results.is_some() && !answered {
                    turn.inline_tool_results();
                }
            }
        }
        if current.tool_results.is_some()
            && !matches!(merged.last(), Some(Turn::Assistant(last)) if last.has_tool_uses())
        {
            current.inline_tool_results();
        }
        let mut answered: Vec<Value> = Vec::new();
        let results = merged
            .iter()
            .filter_map(|turn| match turn {
                Turn::User(turn) => turn.tool_results.as_ref(),
                Turn::Assistant(_) => None,
            })
            .chain(current.tool_results.as_ref());
        for result in results.flatten() {
            if let Some(id) = result.get("toolUseId").filter(|id| truthy(Some(*id))) {
                answered.push(id.clone());
            }
        }
        for turn in &mut merged {
            if let Turn::Assistant(turn) = turn {
                if let Some(uses) = turn.tool_uses.take() {
                    let total = uses.len();
                    let kept: Vec<Value> = uses
                        .into_iter()
                        .filter(|tool_use| {
                            tool_use
                                .get("toolUseId")
                                .is_some_and(|id| truthy(Some(id)) && answered.contains(id))
                        })
                        .collect();
                    turn.tool_uses = if kept.len() == total {
                        Some(kept)
                    } else {
                        (!kept.is_empty()).then_some(kept)
                    };
                }
            }
        }
        let mut alternating: Vec<Turn> = Vec::new();
        for turn in merged {
            if matches!(turn, Turn::User(_)) && matches!(alternating.last(), Some(Turn::User(_))) {
                alternating.push(Turn::Assistant(AssistantTurn {
                    content: "(empty)".to_owned(),
                    tool_uses: None,
                }));
            }
            alternating.push(turn);
        }
        Ok(Conversation {
            history: alternating,
            current,
            tool_docs: self.tool_docs,
        })
    }
}

/// A history tool call or `tool_use` block as a Kiro `toolUse`.
fn tool_use(call: &Value, index: usize) -> Result<Value, &'static str> {
    if call.is_null() {
        return Err(INVALID_MESSAGE);
    }
    let (name, input) = match call.get("function").filter(|f| truthy(Some(*f))) {
        Some(function) => (function.get("name"), function.get("arguments")),
        None => (call.get("name"), call.get("input")),
    };
    let id = match call.get("id").filter(|id| truthy(Some(*id))) {
        Some(id) => id.clone(),
        None => Value::String(uuid_v5(
            TOOL_USE_NAMESPACE,
            &format!("{}:{index}", js_string(name)),
        )),
    };
    let mut entry = Map::new();
    entry.insert("toolUseId".to_owned(), id);
    if let Some(name) = name {
        entry.insert("name".to_owned(), name.clone());
    }
    entry.insert("input".to_owned(), parse_tool_input(input));
    Ok(Value::Object(entry))
}

/// `new Date(ms).toISOString()`.
fn iso_timestamp(now_ms: i64) -> String {
    let seconds = now_ms.div_euclid(1000);
    let millis = now_ms.rem_euclid(1000);
    let time = time::OffsetDateTime::from_unix_timestamp(seconds)
        .unwrap_or(time::OffsetDateTime::UNIX_EPOCH);
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{millis:03}Z",
        time.year(),
        u8::from(time.month()),
        time.day(),
        time.hour(),
        time.minute(),
        time.second()
    )
}

/// `text.substring(0, units)` (UTF-16 units; a split pair is left out).
fn utf16_prefix(text: &str, units: usize) -> &str {
    let mut used = 0;
    for (index, character) in text.char_indices() {
        used += character.len_utf16();
        if used > units {
            return &text[..index];
        }
    }
    text
}

/// SHA-1 (RFC 3174), for UUID v5.
fn sha1(data: &[u8]) -> [u8; 20] {
    let mut state: [u32; 5] = [
        0x6745_2301,
        0xefcd_ab89,
        0x98ba_dcfe,
        0x1032_5476,
        0xc3d2_e1f0,
    ];
    let mut message = data.to_vec();
    let bit_length = (data.len() as u64).wrapping_mul(8);
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&bit_length.to_be_bytes());
    for block in message.chunks(64) {
        let mut words = [0u32; 80];
        for (index, word) in block.chunks(4).enumerate() {
            words[index] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
        }
        for index in 16..80 {
            words[index] =
                (words[index - 3] ^ words[index - 8] ^ words[index - 14] ^ words[index - 16])
                    .rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = state;
        for (index, word) in words.iter().enumerate() {
            let (f, k) = match index {
                0..=19 => ((b & c) | (!b & d), 0x5a82_7999),
                20..=39 => (b ^ c ^ d, 0x6ed9_eba1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8f1b_bcdc),
                _ => (b ^ c ^ d, 0xca62_c1d6),
            };
            let next = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(*word);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = next;
        }
        for (slot, value) in state.iter_mut().zip([a, b, c, d, e]) {
            *slot = slot.wrapping_add(value);
        }
    }
    let mut digest = [0u8; 20];
    for (index, value) in state.iter().enumerate() {
        digest[index * 4..index * 4 + 4].copy_from_slice(&value.to_be_bytes());
    }
    digest
}

/// UUID v5 of `name` in `namespace`.
fn uuid_v5(namespace: &str, name: &str) -> String {
    let namespace = hex::decode(namespace.replace('-', "")).unwrap_or_default();
    let mut input = namespace;
    input.extend_from_slice(name.as_bytes());
    let digest = sha1(&input);
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&digest[..16]);
    bytes[6] = (bytes[6] & 0x0f) | 0x50;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex = hex::encode(bytes);
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

/// Legacy `buildKiroPayload`. `original` is the client's request before
/// compression (the conversation id seed); `ordered` is `body` with its
/// members in the client's order (tool result blocks are re-serialized as
/// `JSON.stringify` writes them).
pub(crate) fn build_payload(
    body: &Value,
    model: &str,
    profile_arn: Option<&str>,
    now_ms: i64,
    original: Option<&Value>,
    ordered: Option<&JsJson>,
) -> Result<Value, &'static str> {
    let (model, alias_thinking) = resolve_model(model)?;
    let empty = Vec::new();
    let messages = match body.get("messages") {
        None | Some(Value::Null) => &empty,
        Some(Value::Array(messages)) => messages,
        Some(_) => return Err("Invalid Kiro request messages"),
    };
    for message in messages {
        if !message.is_object()
            || message
                .get("content")
                .and_then(Value::as_array)
                .is_some_and(|parts| parts.iter().any(Value::is_null))
        {
            return Err(INVALID_MESSAGE);
        }
    }
    let tools = match body.get("tools") {
        Some(Value::Array(tools)) if !tools.is_empty() => tools.clone(),
        Some(Value::String(tools)) if !tools.is_empty() => return Err(INVALID_TOOL),
        Some(value @ (Value::Object(_) | Value::Number(_) | Value::Bool(true)))
            if truthy(Some(value)) =>
        {
            Vec::new()
        }
        _ => synthesize_tools(messages),
    };
    let specs = if tools.is_empty() {
        None
    } else {
        Some(build_tool_specs(&tools)?)
    };
    let conversation = Converter {
        messages,
        ordered,
        specs: specs.as_ref(),
        supports_images: model.to_lowercase().contains("claude"),
        history: Vec::new(),
        pending_user: Vec::new(),
        pending_assistant: Vec::new(),
        pending_results: Vec::new(),
        deferred: Vec::new(),
        pending_images: Vec::new(),
        current: None,
        tools_attached: false,
        tool_docs: String::new(),
        carrier: None,
    }
    .convert()?;
    let Conversation {
        history,
        current,
        tool_docs,
    } = conversation;
    let mut final_content = format!(
        "[Context: Current time is {}]\n\n{}",
        iso_timestamp(now_ms),
        current.content
    );
    if !tool_docs.is_empty() {
        final_content = format!("# Tool Documentation\n\n{tool_docs}\n\n---\n\n{final_content}");
    }
    let seed = original
        .and_then(|original| original.get("messages"))
        .and_then(Value::as_array)
        .and_then(|messages| {
            messages
                .iter()
                .find(|message| message.get("role").and_then(Value::as_str) == Some("user"))
        })
        .map(|message| match message.get("content") {
            Some(Value::String(text)) => text.clone(),
            Some(Value::Array(parts)) => parts
                .iter()
                .filter(|part| kind(part) == Some("text"))
                .map(part_text)
                .collect::<Vec<_>>()
                .join(" "),
            _ => String::new(),
        })
        .filter(|seed| !seed.is_empty())
        .or_else(|| {
            history.iter().find_map(|turn| match turn {
                Turn::User(turn) if !turn.synthetic && !turn.content.is_empty() => {
                    Some(turn.content.clone())
                }
                _ => None,
            })
        })
        .unwrap_or_else(|| final_content.clone());
    let conversation_id = uuid_v5(CONVERSATION_NAMESPACE, utf16_prefix(&seed, 4000));
    let history: Vec<Value> = history
        .into_iter()
        .map(|turn| match turn {
            Turn::User(turn) => {
                let mut message = Map::new();
                message.insert("content".to_owned(), json!(turn.content));
                message.insert("modelId".to_owned(), json!(model));
                message.insert("origin".to_owned(), json!("AI_EDITOR"));
                if !turn.images.is_empty() {
                    message.insert("images".to_owned(), Value::Array(turn.images.clone()));
                }
                if let Some(context) = turn.context() {
                    message.insert("userInputMessageContext".to_owned(), context);
                }
                json!({"userInputMessage": message})
            }
            Turn::Assistant(turn) => {
                let mut message = Map::new();
                message.insert("content".to_owned(), json!(turn.content));
                if let Some(uses) = turn.tool_uses {
                    message.insert("toolUses".to_owned(), Value::Array(uses));
                }
                json!({"assistantResponseMessage": message})
            }
        })
        .collect();
    let mut current_message = Map::new();
    current_message.insert("content".to_owned(), json!(final_content));
    current_message.insert("modelId".to_owned(), json!(model));
    current_message.insert("origin".to_owned(), json!("AI_EDITOR"));
    if !current.images.is_empty() {
        current_message.insert("images".to_owned(), Value::Array(current.images.clone()));
    }
    if let Some(context) = current.context() {
        current_message.insert("userInputMessageContext".to_owned(), context);
    }
    let mut payload = json!({
        "conversationState": {
            "chatTriggerType": "MANUAL",
            "conversationId": conversation_id,
            "currentMessage": {"userInputMessage": current_message},
            "history": history,
        }
    });
    if let Some(arn) = profile_arn.filter(|arn| !arn.is_empty()) {
        payload["profileArn"] = Value::String(arn.to_owned());
    }
    let max_tokens = match body.get("max_tokens") {
        None | Some(Value::Null) => match body.get("max_completion_tokens") {
            None | Some(Value::Null) => json!(32_000),
            Some(value) => value.clone(),
        },
        Some(value) => value.clone(),
    };
    let temperature = body.get("temperature");
    let top_p = body.get("top_p");
    if truthy(Some(&max_tokens)) || temperature.is_some() || top_p.is_some() {
        let mut config = Map::new();
        if truthy(Some(&max_tokens)) {
            config.insert("maxTokens".to_owned(), max_tokens.clone());
        }
        if let Some(value) = temperature {
            config.insert("temperature".to_owned(), value.clone());
        }
        if let Some(value) = top_p {
            config.insert("topP".to_owned(), value.clone());
        }
        payload["inferenceConfig"] = Value::Object(config);
    }
    let mut effort = requested_effort(body);
    if effort.is_empty() && alias_thinking {
        effort = "high".to_owned();
    }
    let native = native_reasoning(&model);
    let adaptive = adaptive_thinking(&model);
    if !effort.is_empty() && (native || adaptive) {
        let mut fields = if native {
            json!({"reasoning": {"effort": effort}})
        } else {
            json!({
                "output_config": {"effort": effort},
                "thinking": {"type": "adaptive", "display": "summarized"},
            })
        };
        if let Some((output_cap, thinking_cap)) = model_caps(&model) {
            let length = thinking_length(&effort).min(thinking_cap);
            let content =
                &mut payload["conversationState"]["currentMessage"]["userInputMessage"]["content"];
            *content = Value::String(format!(
                "<thinking_mode>enabled</thinking_mode><max_thinking_length>{}</max_thinking_length>\n\n{}",
                crate::response_cache::js_number(length),
                content.as_str().unwrap_or_default()
            ));
            if js_to_number(&max_tokens) > 0.0 {
                let capped = max_tokens
                    .as_f64()
                    .filter(|value| value.is_finite())
                    .map_or(output_cap, |value| value.min(output_cap));
                fields["max_tokens"] = json!(capped.floor().max(1024.0) as u64);
            }
        }
        payload["additionalModelRequestFields"] = fields;
        let emptied = payload
            .get_mut("inferenceConfig")
            .and_then(Value::as_object_mut)
            .is_some_and(|config| {
                config.remove("temperature");
                config.remove("topP");
                config.is_empty()
            });
        if emptied {
            if let Some(payload) = payload.as_object_mut() {
                payload.remove("inferenceConfig");
            }
        }
    }
    Ok(payload)
}

/// chatCore's `sanitizeKiroTools` on the current message's tools: strips the
/// JSON-Schema keywords Kiro rejects, keeps a top-level `required` and
/// hash-truncates names over 64 UTF-16 units. Returns the truncated names
/// with their originals, for the answer's tool calls.
pub(crate) fn sanitize_tools(payload: &mut Value) -> Vec<(String, String)> {
    let mut names = Vec::new();
    let Some(tools) = payload
        .pointer_mut(
            "/conversationState/currentMessage/userInputMessage/userInputMessageContext/tools",
        )
        .and_then(Value::as_array_mut)
    else {
        return names;
    };
    for tool in tools {
        let Some(spec) = tool
            .get_mut("toolSpecification")
            .filter(|spec| truthy(Some(&**spec)))
        else {
            continue;
        };
        let Some(spec) = spec.as_object_mut() else {
            continue;
        };
        let long_name = spec
            .get("name")
            .and_then(Value::as_str)
            .filter(|name| name.encode_utf16().count() > TOOL_NAME_MAX)
            .map(str::to_owned);
        if let Some(name) = long_name {
            use sha2::Digest;
            let digest = hex::encode(sha2::Sha256::digest(name.as_bytes()));
            let truncated = format!("{}_{}", utf16_prefix(&name, 56), &digest[..7]);
            spec.insert("name".to_owned(), Value::String(truncated.clone()));
            names.push((truncated, name));
        }
        let schema = spec
            .get("inputSchema")
            .and_then(|schema| schema.get("json"))
            .filter(|schema| schema.is_object());
        if let Some(schema) = schema {
            let mut cleaned = strip_schema_keys(schema);
            if let Some(cleaned) = cleaned.as_object_mut() {
                if !truthy(cleaned.get("required")) {
                    cleaned.insert("required".to_owned(), json!([]));
                }
            }
            spec.insert("inputSchema".to_owned(), json!({"json": cleaned}));
        }
    }
    names
}

/// The recursive key strip of `sanitizeKiroTools`.
fn strip_schema_keys(value: &Value) -> Value {
    match value {
        Value::Array(items) => Value::Array(items.iter().map(strip_schema_keys).collect()),
        Value::Object(members) => Value::Object(
            members
                .iter()
                .filter(|(key, value)| {
                    !STRIPPED_SCHEMA_KEYS.contains(&key.as_str())
                        && !(key.as_str() == "required"
                            && value.as_array().is_some_and(Vec::is_empty))
                })
                .map(|(key, value)| (key.clone(), strip_schema_keys(value)))
                .collect(),
        ),
        other => other.clone(),
    }
}

/// Whether a translated request enabled inline thinking.
pub(crate) fn thinking_expected(payload: &Value) -> bool {
    payload["conversationState"]["currentMessage"]["userInputMessage"]["content"]
        .as_str()
        .is_some_and(|content| content.contains("<thinking_mode>enabled</thinking_mode>"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn oracle() -> Value {
        serde_json::from_str(include_str!("kiro_oracle.json")).unwrap()
    }

    #[test]
    fn runtime_regions_resolve_as_the_legacy() {
        let oracle = oracle();
        for case in oracle["regions"].as_array().unwrap() {
            let arn = (!case[0].is_null()).then_some(&case[0]);
            let region = (!case[1].is_null()).then_some(&case[1]);
            assert_eq!(
                resolve_runtime_region(arn, region),
                case[2].as_str().unwrap(),
                "{case}"
            );
        }
        for case in oracle["hosts"].as_array().unwrap() {
            assert_eq!(
                runtime_host(case[0].as_str().unwrap()),
                case[1].as_str().unwrap()
            );
        }
        for region in ["us-east-1", "eu-central-1", "ap-southeast-12"] {
            assert!(valid_region(region), "{region}");
        }
        for region in [
            "",
            "us-east",
            "US-east-1",
            "us-east-123",
            "evil.com/x",
            "us-east-1-a",
        ] {
            assert!(!valid_region(region), "{region}");
        }
    }

    #[test]
    fn external_idp_helpers_match_the_legacy() {
        let oracle = oracle();
        for case in oracle["authMethods"].as_array().unwrap() {
            let method = (!case[0].is_null()).then_some(&case[0]);
            assert_eq!(
                is_external_idp(method),
                case[1].as_bool().unwrap(),
                "{case}"
            );
        }
        for case in oracle["endpoints"].as_array().unwrap() {
            let endpoint = (!case[0].is_null()).then_some(&case[0]);
            match validate_token_endpoint(endpoint) {
                Ok(url) => assert_eq!(Some(url.as_str()), case[1].as_str(), "{case}"),
                Err(message) => assert_eq!(Some(message.as_str()), case[2].as_str(), "{case}"),
            }
        }
        for case in oracle["scopes"].as_array().unwrap() {
            let scope = (!case[0].is_null()).then_some(&case[0]);
            assert_eq!(normalize_scope(scope), case[1].as_str().unwrap(), "{case}");
        }
        for case in oracle["refreshParams"].as_array().unwrap() {
            let session = case[1].as_object().unwrap();
            match external_idp_refresh(case[0].as_str().unwrap(), session) {
                Ok((endpoint, body)) => {
                    assert_eq!(Some(endpoint.as_str()), case[2].as_str(), "{case}");
                    assert_eq!(Some(body.as_str()), case[3].as_str(), "{case}");
                }
                Err(message) => assert_eq!(Some(message.as_str()), case[4].as_str(), "{case}"),
            }
        }
    }

    /// The oracle's request bodies with their members in the client's order.
    fn ordered_bodies() -> Vec<JsJson> {
        let ordered: JsJson = serde_json::from_str(include_str!("kiro_oracle.json")).unwrap();
        let Some(JsJson::Array(cases)) = ordered.get("payloads") else {
            panic!("the oracle has no payloads");
        };
        cases
            .iter()
            .map(|case| case.get("body").cloned().unwrap_or(JsJson::Null))
            .collect()
    }

    #[test]
    fn requests_translate_as_the_legacy() {
        let oracle = oracle();
        let now = oracle["now"].as_i64().unwrap();
        let cases = oracle["payloads"].as_array().unwrap();
        let ordered = ordered_bodies();
        assert_eq!(cases.len(), ordered.len());
        let mut mismatches = Vec::new();
        for (index, (case, ordered)) in cases.iter().zip(&ordered).enumerate() {
            let original = case["preCompression"]
                .as_bool()
                .unwrap()
                .then_some(&case["body"]);
            let payload = build_payload(
                &case["body"],
                case["model"].as_str().unwrap(),
                case["profileArn"].as_str(),
                now,
                original,
                Some(ordered),
            );
            match payload {
                Ok(payload) if payload == case["payload"] => {}
                other => mismatches.push(format!(
                    "case {index} ({}): {}\n  got:      {}\n  expected: {}",
                    case["model"],
                    case["body"],
                    other.map_or_else(|error| error.to_owned(), |payload| payload.to_string()),
                    case["payload"]
                )),
            }
        }
        assert!(mismatches.is_empty(), "{}", mismatches.join("\n\n"));
        for case in oracle["modelErrors"].as_array().unwrap() {
            let body = json!({"messages": [{"role": "user", "content": "hello"}]});
            assert_eq!(
                build_payload(&body, case[0].as_str().unwrap(), None, now, None, None).err(),
                case[1].as_str()
            );
        }
    }

    #[test]
    fn tool_results_without_the_client_order_still_translate() {
        let body = json!({"messages": [
            {"role": "user", "content": "q"},
            {"role": "assistant", "content": null, "tool_calls": [{"id": "c", "function": {"name": "f", "arguments": "{}"}}]},
            {"role": "tool", "tool_call_id": "c", "content": {"b": 1, "a": 2}},
        ]});
        let payload = build_payload(&body, "glm-5", None, 0, None, None).unwrap();
        let current = &payload["conversationState"]["currentMessage"]["userInputMessage"];
        assert_eq!(
            current["userInputMessageContext"]["toolResults"][0]["content"][0]["text"],
            r#"{"a":2,"b":1}"#
        );
        assert_eq!(
            payload["conversationState"]["history"][1]["assistantResponseMessage"]["toolUses"][0]
                ["toolUseId"],
            "c"
        );
    }

    #[test]
    fn malformed_requests_are_refused() {
        for (body, message) in [
            (json!({"messages": [null]}), INVALID_MESSAGE),
            (
                json!({"messages": [{"role": "user", "content": [null]}]}),
                INVALID_MESSAGE,
            ),
            (
                json!({"messages": [{"role": "assistant", "content": "", "tool_calls": "x"}]}),
                INVALID_MESSAGE,
            ),
            (
                json!({"messages": [{"role": "assistant", "content": "", "tool_calls": [null]}]}),
                INVALID_MESSAGE,
            ),
            (
                json!({"messages": [{"role": "user", "content": "x"}], "tools": "x"}),
                INVALID_TOOL,
            ),
            (
                json!({"messages": [{"role": "user", "content": "x"}], "tools": [null]}),
                INVALID_TOOL,
            ),
            (
                json!({"messages": [], "tools": [{"description": 7}]}),
                INVALID_TOOL,
            ),
            (json!({"messages": {}}), "Invalid Kiro request messages"),
        ] {
            assert_eq!(
                build_payload(&body, "claude-sonnet-5", None, 0, None, None),
                Err(message),
                "{body}"
            );
        }
        let opaque = build_payload(
            &json!({"messages": [{"role": "assistant", "content": null, "tool_calls": [{"id": "1", "function": {"name": "f"}}]}], "tools": {}}),
            "glm-5",
            None,
            0,
            None,
            None,
        )
        .unwrap();
        assert!(
            opaque["conversationState"]["currentMessage"]["userInputMessage"]
                .get("userInputMessageContext")
                .is_none()
        );
    }

    #[test]
    fn tools_sanitize_as_chat_core() {
        let oracle = oracle();
        for case in oracle["sanitizerCases"].as_array().unwrap() {
            let mut payload = json!({"conversationState": {"currentMessage": {"userInputMessage": {
                "userInputMessageContext": {"tools": case["tools"].clone()}
            }}}});
            let names = sanitize_tools(&mut payload);
            assert_eq!(
                payload["conversationState"]["currentMessage"]["userInputMessage"]
                    ["userInputMessageContext"]["tools"],
                case["sanitized"],
                "{}",
                case["tools"]
            );
            let expected: Vec<(String, String)> = case["nameMap"]
                .as_array()
                .unwrap()
                .iter()
                .map(|pair| {
                    (
                        pair[0].as_str().unwrap().to_owned(),
                        pair[1].as_str().unwrap().to_owned(),
                    )
                })
                .collect();
            assert_eq!(names, expected);
        }
        assert!(sanitize_tools(&mut json!({"conversationState": {}})).is_empty());
    }

    #[test]
    fn accounts_pick_endpoints_and_headers_as_the_executor() {
        let upstream = url::Url::parse(US_EAST_1_URL).unwrap();
        let regional =
            url::Url::parse("https://q.eu-central-1.amazonaws.com/generateAssistantResponse")
                .unwrap();
        let social = KiroAccount {
            auth_method: Some("imported".to_owned()),
            profile_arn: None,
        };
        assert_eq!(
            social.gateway_before(&upstream).unwrap().as_str(),
            BRANDED_GATEWAY_URL
        );
        assert!(social.gateway_before(&regional).is_none());
        for method in ["idc", "api_key", " External_IdP "] {
            let account = KiroAccount {
                auth_method: Some(method.to_owned()),
                profile_arn: None,
            };
            assert!(account.gateway_before(&upstream).is_none(), "{method}");
        }
        let idp = KiroAccount {
            auth_method: Some("external_idp".to_owned()),
            profile_arn: None,
        };
        assert_eq!(idp.headers("id")["tokentype"], "EXTERNAL_IDP");
        let headers = social.headers("invocation");
        assert!(headers.get("tokentype").is_none());
        assert_eq!(headers["accept"], "application/vnd.amazon.eventstream");
        assert_eq!(headers["amz-sdk-invocation-id"], "invocation");
        assert!(fallback_status(403) && !fallback_status(400));
        assert!(profile_arn_rejection(
            400,
            br#"{"message":"profileArn is required for this request.","reason":null}"#
        ));
        assert!(!profile_arn_rejection(
            403,
            b"profileArn is required for this request"
        ));
    }

    #[test]
    fn refresh_plans_and_answers_follow_the_legacy() {
        let session = |value: Value| value.as_object().unwrap().clone();
        assert_eq!(
            refresh_plan(
                "r",
                &session(
                    json!({"authMethod": "idc", "clientId": "c", "clientSecret": "s", "region": "eu-north-1"})
                )
            ),
            Ok(RefreshPlan::AwsOidc {
                region: "eu-north-1".to_owned(),
                client_id: "c".to_owned(),
                client_secret: "s".to_owned()
            })
        );
        assert_eq!(
            refresh_plan(
                "r",
                &session(json!({"authMethod": "imported", "clientId": "c", "clientSecret": "s"}))
            ),
            Ok(RefreshPlan::Social)
        );
        assert_eq!(
            refresh_plan("r", &session(json!({"clientId": "c"}))),
            Ok(RefreshPlan::Social)
        );
        assert!(refresh_plan(
            "r",
            &session(json!({"clientId": "c", "clientSecret": "s", "region": "x.evil"}))
        )
        .is_err());
        assert!(matches!(
            refresh_plan(
                "r",
                &session(
                    json!({"authMethod": "external_idp", "clientId": "c", "scope": "s", "tokenEndpoint": "https://login.microsoftonline.com/t/token"})
                )
            ),
            Ok(RefreshPlan::ExternalIdp { .. })
        ));
        let now = 1_000;
        assert_eq!(
            parse_refresh(
                &json!({"accessToken": "a", "expiresIn": 60}),
                false,
                "old",
                now
            ),
            Some(Refreshed {
                access_token: "a".to_owned(),
                refresh_token: "old".to_owned(),
                expires_at_unix: 1_060
            })
        );
        assert_eq!(
            parse_refresh(
                &json!({"access_token": "a", "refresh_token": "new"}),
                true,
                "old",
                now
            )
            .map(|r| (r.refresh_token, r.expires_at_unix)),
            Some(("new".to_owned(), 4_600))
        );
        assert_eq!(
            parse_refresh(&json!({"accessToken": ""}), false, "old", now),
            None
        );
        assert_eq!(
            terminal_refresh_error(&json!({"__type": "InvalidGrantException"}), false).as_deref(),
            Some("InvalidGrantException")
        );
        assert_eq!(
            terminal_refresh_error(&json!({"error": "invalid_client"}), true).as_deref(),
            Some("invalid_client")
        );
        assert_eq!(
            terminal_refresh_error(&json!({"error": "invalid_client"}), false),
            None
        );
    }

    #[test]
    fn sha1_and_uuid_v5_match_the_references() {
        assert_eq!(
            hex::encode(sha1(b"abc")),
            "a9993e364706816aba3e25717850c26c9cd0d89d"
        );
        assert_eq!(
            hex::encode(sha1(b"")),
            "da39a3ee5e6b4b0d3255bfef95601890afd80709"
        );
        assert_eq!(
            hex::encode(sha1(
                b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"
            )),
            "84983e441c3bd26ebaae4aa1f95129e5e54670f1"
        );
        // RFC 4122 DNS namespace example (uuid.uuid5(NAMESPACE_DNS, "python.org")).
        assert_eq!(
            uuid_v5("6ba7b810-9dad-11d1-80b4-00c04fd430c8", "python.org"),
            "886313e1-3b8a-5372-9b90-0c9aee199e5d"
        );
    }
}
