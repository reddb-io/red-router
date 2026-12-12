//! Legacy provider_param_filters. Operator policy is instance-wide. A 400
//! may add one model-specific field for the requesting tenant only. Never
//! store provider response text, a prompt, or a parameter's value.
use super::{api_error, ControlPlane, ProxyState};
use crate::global_settings::PROVIDER_PARAM_FILTERS as SETTING;
use axum::{
    body::{to_bytes, Body},
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{collections::BTreeMap, sync::LazyLock};

type Result<T> = std::result::Result<T, &'static str>;
pub(crate) type Filters = BTreeMap<String, Filter>;
const GLOBAL: &str = "__global__";
const INVALID: &str = "invalid provider parameter filters";
const MAX_RULES: usize = 500;
const LIMIT: usize = 1024 * 1024;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct Model {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    block: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    allow: Vec<String>,
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct Filter {
    block: Vec<String>,
    allow: Vec<String>,
    auto_learn: bool,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    models: BTreeMap<String, Model>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    learned: BTreeMap<String, BTreeMap<String, Vec<String>>>,
}

fn valid(s: &str) -> bool {
    !s.is_empty() && s.encode_utf16().count() <= 200 && !s.chars().any(char::is_control)
}
fn check_list(fields: &mut [String]) -> Result<()> {
    if fields.len() > MAX_RULES {
        return Err(INVALID);
    }
    for field in fields {
        *field = crate::cursor_proto::js_trim(field).to_owned();
        if !valid(field) {
            return Err(INVALID);
        }
    }
    Ok(())
}
impl Filter {
    fn normalize(&mut self) -> Result<()> {
        check_list(&mut self.block)?;
        check_list(&mut self.allow)?;
        for (k, mut m) in std::mem::take(&mut self.models) {
            let k = crate::cursor_proto::js_trim(&k);
            if !valid(k) {
                return Err(INVALID);
            }
            check_list(&mut m.block)?;
            check_list(&mut m.allow)?;
            if !m.block.is_empty() || !m.allow.is_empty() {
                self.models.insert(k.to_string(), m);
            }
        }
        for (tenant, models) in &mut self.learned {
            if !valid(tenant) {
                return Err(INVALID);
            }
            for (key, fields) in models {
                if !valid(key) {
                    return Err(INVALID);
                }
                check_list(fields)?;
                if fields.iter().any(|f| !learnable(f)) {
                    return Err(INVALID);
                }
            }
        }
        Ok(())
    }

    fn learned_fields(&self, tenant: &str, model: &str) -> &[String] {
        self.learned
            .get(tenant)
            .and_then(|m| m.get(model))
            .map_or(&[], Vec::as_slice)
    }
    fn blocks(&self, tenant: &str, model: &str, field: &str) -> bool {
        let contains = |keys: &[String]| keys.iter().any(|s| s == field);
        let specific = self.models.get(model);
        if specific.is_some_and(|m| contains(&m.allow)) {
            return false;
        }
        if specific.is_some_and(|m| contains(&m.block))
            || contains(self.learned_fields(tenant, model))
        {
            return true;
        }
        contains(&self.block) && !contains(&self.allow)
    }
    fn apply(&self, tenant: &str, model: &str, payload: &mut Vec<u8>) {
        if self.block.is_empty()
            && self.models.get(model).is_none_or(|m| m.block.is_empty())
            && self.learned_fields(tenant, model).is_empty()
        {
            return;
        }
        let Ok(Value::Object(mut obj)) = serde_json::from_slice(payload) else {
            return;
        };
        let len = obj.len();
        obj.retain(|key, _| !self.blocks(tenant, model, key));
        if obj.len() != len {
            if let Ok(bytes) = serde_json::to_vec(&obj) {
                *payload = bytes;
            }
        }
    }
    // The admin endpoint exposes effective model rules for the default
    // tenant, in the same shape as the TypeScript module.
    fn public(mut self) -> Self {
        if let Some(learned) = self.learned.remove("red") {
            for (id, fields) in learned {
                let block = &mut self.models.entry(id).or_default().block;
                for field in fields {
                    if !block.contains(&field) {
                        block.push(field);
                    }
                }
            }
        }
        self.learned.clear();
        self
    }
}

fn decode(value: Value) -> Result<Filters> {
    let mut filters: Filters = serde_json::from_value(value).map_err(|_| INVALID)?;
    for (provider, filter) in &mut filters {
        if !valid(provider) {
            return Err(INVALID);
        }
        filter.normalize()?;
    }
    Ok(filters)
}
pub(crate) fn normalize(value: Value) -> Result<Value> {
    let filters = decode(value)?;
    let value = serde_json::to_value(filters).map_err(|_| INVALID)?;
    if value.to_string().len() > LIMIT {
        return Err(INVALID);
    }
    Ok(value)
}

pub(crate) async fn import_value(source: &std::path::Path) -> Result<Option<Value>> {
    use sqlx::{sqlite::SqliteConnectOptions, ConnectOptions};
    let mut connection = SqliteConnectOptions::new()
        .filename(source)
        .read_only(true)
        .connect()
        .await
        .map_err(|_| "cannot open legacy database read-only")?;
    let exists: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='key_value'",
    )
    .fetch_one(&mut connection)
    .await
    .map_err(|_| "cannot inspect legacy schema")?;
    if exists == 0 {
        return Ok(None);
    }
    let rows: Vec<(String, String)> =
        sqlx::query_as("SELECT key,value FROM key_value WHERE namespace='provider_param_filters'")
            .fetch_all(&mut connection)
            .await
            .map_err(|_| "cannot read legacy parameter filters")?;
    if rows.is_empty() {
        return Ok(None);
    }
    let mut out = serde_json::Map::new();
    for (key, raw) in rows {
        let mut filter: Value = serde_json::from_str(&raw).map_err(|_| INVALID)?;
        filter.as_object_mut().ok_or(INVALID)?.remove("learned");
        if out.insert(key, filter).is_some() {
            return Err(INVALID);
        }
    }
    normalize(Value::Object(out)).map(Some)
}

fn learnable(name: &str) -> bool {
    valid(name)
        && name.bytes().all(|b| b == b'_' || b.is_ascii_alphanumeric())
        && !matches!(
            name.to_ascii_lowercase().as_str(),
            "model"
                | "messages"
                | "input"
                | "contents"
                | "system"
                | "stream"
                | "tools"
                | "tool_choice"
                | "functions"
                | "function_call"
                | "instructions"
                | "stream_options"
                | "response_format"
        )
}

pub(crate) fn detect_unsupported_param(body: &str) -> Option<&str> {
    use regex::Regex;
    static UNSUPPORTED: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?i)unsupported\s+parameter\w*(?:\s*\(s\))?[:\s]+["'\x60]?([A-Za-z0-9_]+)"#)
            .unwrap()
    });
    static DEPRECATED: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)\x60([A-Za-z0-9_]+)\x60\s+is\s+deprecated\b").unwrap());
    let cap = UNSUPPORTED
        .captures(body)
        .or_else(|| DEPRECATED.captures(body))?
        .get(1)?;
    if body[cap.end()..].starts_with(['.', '[', '-']) {
        return None;
    }
    learnable(cap.as_str()).then_some(cap.as_str())
}

fn rejected_name(error: &[u8]) -> Option<String> {
    if error.len() > 65536 {
        return None;
    }
    let text = std::str::from_utf8(error).ok()?;
    let parsed = serde_json::from_str::<Value>(text);
    let msg = match &parsed {
        Ok(v) => v["error"]["message"]
            .as_str()
            .or_else(|| v["message"].as_str())
            .or_else(|| v["error"].as_str())
            .or_else(|| v.as_str())?,
        Err(_) if text.trim_start().starts_with(['{', '[']) => return None,
        Err(_) => text,
    };
    detect_unsupported_param(msg).map(str::to_owned)
}

fn auto_learn(filters: &Filters, p: &str) -> bool {
    [GLOBAL, p]
        .iter()
        .any(|id| filters.get(*id).is_some_and(|f| f.auto_learn))
}

impl ControlPlane {
    pub(crate) async fn filter_unsupported_params(
        &self,
        tenant: &str,
        provider: &str,
        model: &str,
        payload: &mut Vec<u8>,
    ) {
        let snapshot = self.0.global_settings.read().await;
        if let Some(filter) = snapshot.param_filters.get(provider) {
            filter.apply(tenant, model, payload);
        }
    }

    pub(crate) async fn learn_unsupported_param(
        &self,
        tenant: &str,
        provider: &str,
        model: &str,
        payload: &mut Vec<u8>,
        error: &[u8],
    ) -> bool {
        if !valid(model)
            || !valid(tenant)
            || !valid(provider)
            || provider == GLOBAL
            || !auto_learn(&self.0.global_settings.read().await.param_filters, provider)
        {
            return false;
        }
        let Some(field) = rejected_name(error) else {
            return false;
        };
        let Ok(Value::Object(mut obj)) = serde_json::from_slice(payload) else {
            return false;
        };
        if obj.remove(&field).is_none() {
            return false;
        }
        let Ok(next) = serde_json::to_vec(&obj) else {
            return false;
        };
        // Recheck the current configuration under the write lock. An admin
        // may have revoked consent while the upstream request was in flight.
        let result = self
            .update_global_setting_as(SETTING, "provider-param-learning", |current| {
                let mut filters = decode(current.cloned().unwrap_or_else(|| json!({})))?;
                if !auto_learn(&filters, provider) {
                    return Err("parameter learning disabled");
                }
                let filter = filters.entry(provider.into()).or_default();
                if filter
                    .models
                    .get(model)
                    .is_some_and(|m| m.allow.contains(&field))
                {
                    return Err("parameter explicitly allowed");
                }
                let blocked = filter
                    .learned
                    .entry(tenant.into())
                    .or_default()
                    .entry(model.into())
                    .or_default();
                if !blocked.contains(&field) {
                    if blocked.len() >= MAX_RULES {
                        return Err(INVALID);
                    }
                    blocked.push(field);
                }
                serde_json::to_value(filters).map_err(|_| INVALID)
            })
            .await;
        if result.is_err() {
            return false;
        }
        *payload = next;
        true
    }
}

async fn admin<'a>(
    state: &'a ProxyState,
    headers: &HeaderMap,
    id: &str,
) -> std::result::Result<(&'a ControlPlane, String), Response> {
    let control = state
        .control_plane
        .as_ref()
        .ok_or_else(|| api_error(StatusCode::NOT_FOUND, "Management API is disabled"))?;
    let actor = control
        .authorized_admin_actor(headers)
        .await
        .ok_or_else(|| api_error(StatusCode::UNAUTHORIZED, "Invalid admin key"))?;
    if !valid(id) {
        return Err(api_error(StatusCode::BAD_REQUEST, INVALID));
    }
    Ok((control, actor))
}
pub(crate) async fn get_filters(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    let (control, _) = match admin(&state, &headers, &id).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let current = control.0.global_settings.read().await;
    Json(
        current
            .param_filters
            .get(&id)
            .cloned()
            .unwrap_or_default()
            .public(),
    )
    .into_response()
}
pub(crate) async fn put_filters(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    body: Body,
) -> Response {
    let (control, actor) = match admin(&state, &headers, &id).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let Ok(body) = to_bytes(body, LIMIT).await else {
        return api_error(StatusCode::PAYLOAD_TOO_LARGE, "Request body too large");
    };
    let Ok(mut value) = serde_json::from_slice::<Value>(&body) else {
        return api_error(StatusCode::BAD_REQUEST, "Invalid JSON body");
    };
    if let Some(obj) = value.as_object_mut() {
        obj.remove("learned");
    }
    let Ok(mut cfg) = serde_json::from_value::<Filter>(value) else {
        return api_error(StatusCode::BAD_REQUEST, INVALID);
    };
    if cfg.normalize().is_err() {
        return api_error(StatusCode::BAD_REQUEST, INVALID);
    }
    replace(control, &actor, id, Some(cfg)).await
}
pub(crate) async fn delete_filters(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    let (control, actor) = match admin(&state, &headers, &id).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    replace(control, &actor, id, None).await
}
async fn replace(control: &ControlPlane, actor: &str, id: String, cfg: Option<Filter>) -> Response {
    match control
        .update_global_setting_as(SETTING, actor, |old| {
            let mut filters = decode(old.cloned().unwrap_or_else(|| json!({})))?;
            match cfg {
                Some(filter) => {
                    filters.insert(id, filter);
                }
                None => {
                    filters.remove(&id);
                }
            }
            serde_json::to_value(filters).map_err(|_| INVALID)
        })
        .await
    {
        Ok(_) => Json(json!({"success":true})).into_response(),
        Err(INVALID) => api_error(StatusCode::BAD_REQUEST, INVALID),
        Err(_) => api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Cannot store provider parameter filters",
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn param_filters_replay_legacy_messages_and_precedence() {
        let cases: Value = serde_json::from_str(include_str!("model_parity_oracle.json")).unwrap();
        for row in cases["cases"].as_array().unwrap() {
            assert_eq!(
                detect_unsupported_param(row["message"].as_str().unwrap()),
                row["name"].as_str(),
                "{row}"
            );
        }
        for row in cases["filters"].as_array().unwrap() {
            let filter: Filter = serde_json::from_value(row["current"].clone()).unwrap();
            let mut payload = serde_json::to_vec(&row["before"]).unwrap();
            filter.apply("red", "m", &mut payload);
            assert_eq!(
                serde_json::from_slice::<Value>(&payload).unwrap(),
                row["after"],
                "{row}"
            );
        }
    }

    #[test]
    fn param_filters_never_learn_from_echoed_input_or_remove_tools() {
        for error in [
            r#"{"error":{"message":"validation failed"},"input":"Unsupported parameter: top_p"}"#,
            "Unsupported parameter: tools",
            "Unsupported parameter: instructions",
            "Unsupported parameter: nested.foo",
            "Unsupported parameter: tool_choice",
            "Unsupported parameter: functions",
            "Unsupported parameter: response_format",
        ] {
            assert_eq!(rejected_name(error.as_bytes()), None, "{error}");
        }
        let mut config: Filter =
            serde_json::from_value(json!({"learned":{"red":{"one":["top_p"]}}})).unwrap();
        config.normalize().unwrap();
        assert!(config.blocks("red", "one", "top_p"));
        assert!(!config.blocks("other", "one", "top_p"));
        assert!(!config.blocks("red", "two", "top_p"));
        assert!(!auto_learn(&Filters::new(), "p"));
        assert!(auto_learn(
            &decode(json!({"__global__":{"autoLearn":true}})).unwrap(),
            "p"
        ));
        assert!(normalize(json!({"p":{"block":[" ".repeat(3)]}})).is_err());
    }

    #[tokio::test]
    async fn param_filters_import_key_value_without_mutating_the_source() {
        use sqlx::{sqlite::SqliteConnectOptions, ConnectOptions, Connection};
        let dir = tempfile::TempDir::new().unwrap();
        let file = dir.path().join("legacy filters.sqlite");
        let mut db = SqliteConnectOptions::new()
            .filename(&file)
            .create_if_missing(true)
            .connect()
            .await
            .unwrap();
        sqlx::query("CREATE TABLE key_value(namespace TEXT,key TEXT,value TEXT)")
            .execute(&mut db)
            .await
            .unwrap();
        sqlx::query("INSERT INTO key_value VALUES('provider_param_filters','p',$1)")
            .bind(
                json!({"block":[" top_p "],"autoLearn":true,"models":{"m":{"allow":["top_p"]}}})
                    .to_string(),
            )
            .execute(&mut db)
            .await
            .unwrap();
        db.close().await.unwrap();
        let before = std::fs::read(&file).unwrap();
        let imported = decode(import_value(&file).await.unwrap().unwrap()).unwrap();
        assert!(auto_learn(&imported, "p"));
        assert!(imported["p"].blocks("red", "other", "top_p"));
        assert!(!imported["p"].blocks("red", "m", "top_p"));
        assert_eq!(std::fs::read(file).unwrap(), before);
    }
}
