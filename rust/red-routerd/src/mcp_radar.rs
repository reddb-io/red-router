//! Management-only Radar. Catalog reads are offline, with a signed cache over
//! the legacy free-model baseline. See src/lib/radar/index.ts and the
//! scripts/legacy-oracle/oracles/mcp-radar-catalog.mjs projection fixtures.
use super::*;
use crate::cursor_proto::js_trim;
use crate::skill_injection::locale_compare;
use serde::Serialize;
use serde_json::Number;

#[path = "radar_auxiliary.rs"]
mod auxiliary;
#[path = "radar_feed.rs"]
mod feed;
#[path = "radar_local.rs"]
pub(crate) mod local;
#[path = "radar_store.rs"]
mod store;
#[path = "radar_sync.rs"]
mod sync;
use auxiliary::Channel;
pub(crate) use store::{encrypt_radar_supporter_key, valid_radar_supporter_key, CREATE_RADAR};
use store::{mutate, read_catalog, read_settings, record};
pub use store::{radar_settings, update_radar_settings};
pub use sync::{
    radar_intel, radar_offers, radar_referrals, sync_radar, sync_radar_all, sync_radar_intel,
    sync_radar_offers,
};

const BASELINE: &str = include_str!("mcp_radar_baseline.json");
const PATH: &str = "/api/radar/catalog";
pub(super) const NAME: &str = "omniroute_radar_catalog";

async fn authorize<'a>(
    state: &'a ProxyState,
    headers: &HeaderMap,
) -> Result<&'a ControlPlane, Response> {
    let Some(control) = state.control_plane.as_ref() else {
        return Err(no_store(error(
            StatusCode::NOT_FOUND,
            "Management API is disabled",
        )));
    };
    if !control.feature_enabled("RADAR_ENABLED").await {
        return Err(no_store(error(StatusCode::NOT_FOUND, "Not found")));
    }
    if control.authorized_admin_actor(headers).await.is_none() {
        return Err(no_store(error(StatusCode::UNAUTHORIZED, "Unauthorized")));
    }
    Ok(control)
}

fn error(status: StatusCode, message: &'static str) -> Response {
    let body = crate::public_error::build_error_body(
        status.as_u16(),
        message,
        None,
        &crate::public_error::Classification::default(),
    );
    (status, Json(body)).into_response()
}

/// Legacy GET /api/radar/catalog. The feature flag gates even the auth
/// challenge. This path never starts a sync or reads private provider state.
pub async fn radar_catalog(State(state): State<ProxyState>, headers: HeaderMap) -> Response {
    let control = match authorize(&state, &headers).await {
        Ok(control) => control,
        Err(response) => return response,
    };
    no_store(match read_catalog(control).await {
        Ok(catalog) => Json(catalog).into_response(),
        Err(_) => error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Failed to read Radar catalog",
        ),
    })
}

fn no_store(mut response: Response) -> Response {
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

pub(super) const RADAR_CATALOG_TOOL: Tool = Tool {
    name: NAME,
    description: "Reads the local Radar catalog with optional provider and curated-family filters. Returns the bundled baseline without a feed. Never syncs or writes data.",
    scopes: &["read:radar"],
    source_endpoints: &[PATH],
    schema: || object_schema(
        json!({
            "provider": {"type":"string","minLength":1,"maxLength":100,"description":"Filter by provider id"},
            "familyId": {"type":"string","minLength":1,"maxLength":120,"description":"Filter by curated family id"},
            "enabledOnly": {"type":"boolean","default":true,"description":"Exclude models disabled by the Radar feed"}
        }),
        &[],
    ),
    validate: |args| RadarCatalogInput::parse(args).is_some(),
};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RadarCatalogInput<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    provider: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    family_id: Option<&'a str>,
    enabled_only: bool,
}

impl<'a> RadarCatalogInput<'a> {
    // z.object strips extra fields, rejects explicit nulls, and counts
    // UTF-16 units after trimming provider and familyId.
    fn parse(args: &'a Args) -> Option<Self> {
        let text = |name: &str, max: usize| match args.get(name) {
            None => Some(None),
            Some(value) => {
                let value = js_trim(value.as_str()?);
                (1..=max)
                    .contains(&value.encode_utf16().count())
                    .then_some(Some(value))
            }
        };
        Some(Self {
            provider: text("provider", 100)?,
            family_id: text("familyId", 120)?,
            enabled_only: match args.get("enabledOnly") {
                None => true,
                Some(value) => value.as_bool()?,
            },
        })
    }
}

#[derive(Serialize)]
struct RadarCatalogOutput<'a> {
    meta: Option<Meta<'a>>,
    models: Vec<Model<'a>>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Meta<'a> {
    version: &'a str,
    tier: &'a str,
    fetched_at: &'a str,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Model<'a> {
    provider: &'a str,
    model_id: &'a str,
    display_name: &'a str,
    family_id: Option<&'a str>,
    quota: Quota<'a>,
    capabilities: Option<Capabilities>,
    enabled: bool,
    origin: &'a str,
    disabled_by: Option<&'static str>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Quota<'a> {
    monthly_tokens: Number,
    credit_tokens: Number,
    free_type: &'a str,
    limits: Option<Limits>,
}

#[derive(Serialize)]
struct Limits {
    rpm: Option<Number>,
    rpd: Option<Number>,
    tpm: Option<Number>,
    tpd: Option<Number>,
}

#[derive(Serialize)]
struct Capabilities {
    tools: bool,
    vision: bool,
    thinking: bool,
}

fn number(value: &Value) -> Option<Number> {
    value
        .as_number()
        .filter(|n| n.as_f64().is_some_and(|v| v.is_finite() && v >= 0.))
        .cloned()
}

fn normalize_meta(raw: &Value) -> Option<Meta<'_>> {
    Some(Meta {
        version: raw["version"].as_str()?,
        tier: raw["tier"].as_str()?,
        fetched_at: raw["fetchedAt"].as_str()?,
    })
}

/// Project an untrusted entry field by field. In particular setup, local
/// overrides, pool identifiers and unknown capability fields stay private.
fn normalize_entry(raw: &Value) -> Option<Model<'_>> {
    let provider = js_trim(raw["provider"].as_str()?);
    let model_id = js_trim(raw["modelId"].as_str()?);
    if provider.is_empty() || model_id.is_empty() {
        return None;
    }
    let populated = |value: &Value| value.as_object().is_some_and(|obj| !obj.is_empty());
    let limits = &raw["limits"];
    let capabilities = &raw["capabilities"];
    Some(Model {
        provider,
        model_id,
        display_name: raw["displayName"].as_str().unwrap_or(model_id),
        family_id: raw["familyId"].as_str(),
        quota: Quota {
            monthly_tokens: number(&raw["monthlyTokens"]).unwrap_or_else(|| 0.into()),
            credit_tokens: number(&raw["creditTokens"]).unwrap_or_else(|| 0.into()),
            free_type: raw["freeType"].as_str().unwrap_or("unknown"),
            limits: populated(limits).then(|| Limits {
                rpm: number(&limits["rpm"]),
                rpd: number(&limits["rpd"]),
                tpm: number(&limits["tpm"]),
                tpd: number(&limits["tpd"]),
            }),
        },
        capabilities: populated(capabilities).then(|| Capabilities {
            tools: capabilities["tools"] == true,
            vision: capabilities["vision"] == true,
            thinking: capabilities["thinking"] == true,
        }),
        enabled: raw["enabled"] != false,
        origin: match raw["origin"].as_str() {
            Some("radar") => "radar",
            Some("local") => "local",
            _ => "baseline",
        },
        disabled_by: (raw["disabledBy"] == "radar").then_some("radar"),
    })
}

fn project<'a>(raw: &'a Value, input: &RadarCatalogInput<'_>) -> RadarCatalogOutput<'a> {
    let provider = input.provider.map(str::to_lowercase);
    let family = input.family_id.map(str::to_lowercase);
    let mut models: Vec<_> = raw["entries"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(normalize_entry)
        .filter(|model| !input.enabled_only || model.enabled)
        .filter(|model| {
            provider
                .as_ref()
                .is_none_or(|p| model.provider.to_lowercase() == *p)
        })
        .filter(|model| {
            family
                .as_ref()
                .is_none_or(|f| model.family_id.is_some_and(|id| id.to_lowercase() == *f))
        })
        .collect();
    models.sort_by(|a, b| {
        locale_compare(a.provider, b.provider).then_with(|| locale_compare(a.model_id, b.model_id))
    });
    RadarCatalogOutput {
        meta: normalize_meta(&raw["meta"]),
        models,
    }
}

pub(super) async fn get_mcp_radar_catalog(context: &ToolContext, args: &Args) -> Outcome {
    let Some(input) = RadarCatalogInput::parse(args) else {
        return proxied(Err("Invalid Radar catalog arguments".to_owned()));
    };
    // A transport-only key cannot gain management access through the
    // environment fallback used by the router's in-process HTTP client.
    let caller = &context.caller;
    let read = if caller.key_id.is_some()
        && !caller.scopes.iter().any(|scope| {
            matches!(
                scope.as_str(),
                crate::self_service::MANAGE_SCOPE | crate::self_service::ADMIN_SCOPE
            )
        }) {
        let enabled = match &context.state.control_plane {
            Some(control) => control.feature_enabled("RADAR_ENABLED").await,
            None => false,
        };
        Err(if enabled {
            "RedRouter API error [401]: Unauthorized".to_owned()
        } else {
            "RedRouter API error [404]: Not found".to_owned()
        })
    } else {
        api(
            context,
            axum::http::Method::GET,
            PATH,
            None,
            MANAGEMENT_TIMEOUT,
        )
        .await
    };
    let outcome = match read {
        Ok(raw) => {
            let result = project(&raw, &input);
            let count = result.models.len();
            proxied(
                serde_json::to_value(result).map_err(|_| "Failed to read Radar catalog".to_owned()),
            )
            .audit_output(json!({"modelCount":count}))
        }
        Err(message) => proxied(Err(crate::error_sanitization::sanitize_error_message(
            &message,
        ))),
    };
    outcome.audit_input(json!(input))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn radar_tool_schema_and_scope_match_legacy() {
        let tool = served_tools().find(|tool| tool.name == NAME).unwrap();
        assert_eq!(tool.scopes, ["read:radar"]);
        assert_eq!(tool.source_endpoints, ["/api/radar/catalog"]);
        assert!(is_key_scope("read:radar"));
        assert!(scope_matches("read:*", tool.scopes[0]));
        assert!(!scope_matches("read:models", tool.scopes[0]));
        let schema = tool.listing();
        let fields = &schema["inputSchema"]["properties"];
        assert_eq!(fields["enabledOnly"]["default"], true);
        assert_eq!(fields["provider"]["maxLength"], 100);
        assert_eq!(fields["familyId"]["maxLength"], 120);
        for args in [
            json!({}),
            json!({"provider":"  groq  ", "enabledOnly":false}),
            json!({"provider":"😀".repeat(50),"familyId":"😀".repeat(60)}),
        ] {
            assert!((tool.validate)(args.as_object().unwrap()), "{args}");
        }
        for args in [
            json!({"provider":null}),
            json!({"familyId":null}),
            json!({"provider":false}),
            json!({"provider":"\u{feff} \t "}),
            json!({"provider":"😀".repeat(51)}),
            json!({"familyId":"😀".repeat(61)}),
            json!({"familyId":""}),
            json!({"enabledOnly":"false"}),
            json!({"enabledOnly":null}),
        ] {
            assert!(!(tool.validate)(args.as_object().unwrap()), "{args}");
        }
        let raw = json!({"provider":"\u{feff} groq ", "apiKeyId":"ignored", "url":"ignored"});
        let parsed = RadarCatalogInput::parse(raw.as_object().unwrap()).unwrap();
        assert_eq!(json!(parsed), json!({"provider":"groq","enabledOnly":true}));
    }

    #[test]
    fn radar_projection_matches_the_typescript_oracle() {
        let oracle: Value = serde_json::from_str(include_str!("mcp_radar_oracle.json")).unwrap();
        for case in oracle["cases"].as_array().unwrap() {
            let args = RadarCatalogInput::parse(case["args"].as_object().unwrap()).unwrap();
            let actual = json!(project(&case["raw"], &args));
            assert_eq!(actual, case["expected"]);
            assert!(!actual.to_string().contains("secret.example"));
        }
    }

    #[test]
    fn radar_bundled_catalog_matches_the_legacy_budget_source_and_sort_order() {
        let oracle: Value = serde_json::from_str(include_str!("mcp_radar_oracle.json")).unwrap();
        let source =
            include_str!("../../../open-sse/config/freeModelCatalog.data.ts").replace("\r\n", "\n");
        assert_eq!(
            oracle["sourceHash"],
            hash_input(&Value::String(source)),
            "run node scripts/legacy-oracle/oracles/mcp-radar-catalog.mjs"
        );
        let raw: Value = serde_json::from_str(BASELINE).unwrap();
        assert!(raw["meta"].is_null());
        let all = project(&raw, &RadarCatalogInput::parse(&Args::new()).unwrap());
        assert_eq!(oracle["count"], all.models.len());
        let ids: Vec<_> = all
            .models
            .iter()
            .map(|m| [m.provider, m.model_id])
            .collect();
        assert_eq!(oracle["idsHash"], hash_input(&json!(ids)));
        let args = json!({"provider":"  GROQ  "});
        let filter = RadarCatalogInput::parse(args.as_object().unwrap()).unwrap();
        assert_eq!(json!(project(&raw, &filter)), oracle["groq"]);
    }
}
