//! Online adoption of the legacy usage sinks the cutover staged
//! (`legacy_usage_sinks`): each becomes a native usage export of the same
//! transport, name, mode, window, key filter and switch, created through the
//! ordinary usage export path (validation, encryption of its credentials
//! under the export's own context, audit). Legacy sinks are global, so they
//! adopt into the default tenant.
use super::*;

const LEGACY_SINK_TENANT: &str = "red";

#[derive(Debug, Deserialize)]
struct StagedSink {
    id: String,
    name: String,
    #[serde(rename = "type")]
    sink_type: String,
    mode: String,
    window_sec: Option<i64>,
    api_key_ids: Vec<String>,
    enabled: bool,
    config: serde_json::Value,
}

#[derive(Debug, Serialize)]
struct StagedSinkView {
    legacy_id: String,
    name: String,
    #[serde(rename = "type")]
    sink_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    adopted_export_id: Option<String>,
}

/// One staged row: legacy id, name, transport, encrypted record and the
/// export it adopted as.
type StagedRow = (String, String, String, String, Option<String>);

enum SinkAdoptionError {
    Unavailable,
    NotFound,
    Tenant,
    Adopted,
    Refused(&'static str),
    Runtime,
}

impl ControlPlane {
    async fn staged_sink_rows(&self) -> Result<Vec<StagedRow>, SinkAdoptionError> {
        if !self.0.database.is_sqlite().await {
            return Err(SinkAdoptionError::Unavailable);
        }
        let pool = self
            .0
            .database
            .sql_pool()
            .ok_or(SinkAdoptionError::Unavailable)?;
        let present: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='redrouter_legacy_usage_sinks_staged'",
        )
        .fetch_one(pool)
        .await
        .map_err(|_| SinkAdoptionError::Unavailable)?;
        if present != 1 {
            return Err(SinkAdoptionError::Unavailable);
        }
        let rows = sqlx::query("SELECT sink_id, name, sink_type, encrypted_record, adopted_export_id FROM redrouter_legacy_usage_sinks_staged ORDER BY sink_id")
            .fetch_all(pool)
            .await
            .map_err(|_| SinkAdoptionError::Unavailable)?;
        rows.iter()
            .map(|row| {
                Ok((
                    row.try_get("sink_id")
                        .map_err(|_| SinkAdoptionError::Unavailable)?,
                    row.try_get("name")
                        .map_err(|_| SinkAdoptionError::Unavailable)?,
                    row.try_get("sink_type")
                        .map_err(|_| SinkAdoptionError::Unavailable)?,
                    row.try_get("encrypted_record")
                        .map_err(|_| SinkAdoptionError::Unavailable)?,
                    row.try_get("adopted_export_id")
                        .map_err(|_| SinkAdoptionError::Unavailable)?,
                ))
            })
            .collect()
    }

    async fn adopt_legacy_usage_sink(
        &self,
        legacy_id: &str,
        scope: &ManagementScope,
    ) -> Result<serde_json::Value, SinkAdoptionError> {
        if scope
            .tenant_id
            .as_deref()
            .is_some_and(|tenant| tenant != LEGACY_SINK_TENANT)
        {
            return Err(SinkAdoptionError::Tenant);
        }
        let rows = self.staged_sink_rows().await?;
        let (_, _, _, encrypted, adopted) = rows
            .into_iter()
            .find(|(id, _, _, _, _)| id == legacy_id)
            .ok_or(SinkAdoptionError::NotFound)?;
        if adopted.is_some() {
            return Err(SinkAdoptionError::Adopted);
        }
        let plaintext = decrypt_async(
            &encrypted,
            &crate::legacy_usage_sinks::staged_aad(legacy_id),
            self.0.encryption_key.as_str(),
        )
        .await
        .map_err(|_| SinkAdoptionError::Runtime)?;
        let staged: StagedSink = serde_json::from_str(plaintext.as_str())
            .map_err(|_| SinkAdoptionError::Refused("invalid staged usage sink"))?;
        if staged.id != legacy_id {
            return Err(SinkAdoptionError::Refused("invalid staged usage sink"));
        }
        let config: UsageExportConfigInput =
            serde_json::from_value(staged.config).map_err(|_| {
                SinkAdoptionError::Refused("legacy usage sink configuration requires migration")
            })?;
        let view = self
            .create_usage_export_as(
                UsageExportCreateInput {
                    name: staged.name,
                    tenant_id: Some(LEGACY_SINK_TENANT.to_owned()),
                    export_type: staged.sink_type,
                    mode: staged.mode,
                    window_sec: staged.window_sec.filter(|window| *window > 0),
                    api_key_ids: staged.api_key_ids,
                    config,
                    enabled: staged.enabled,
                },
                &scope.actor,
                scope.tenant_id.as_deref(),
            )
            .await
            .map_err(|error| {
                if is_runtime_error(error) {
                    SinkAdoptionError::Runtime
                } else {
                    SinkAdoptionError::Refused(error)
                }
            })?;
        let export_id = view
            .get("id")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_owned();
        if let Some(pool) = self.0.database.sql_pool() {
            sqlx::query(
                "UPDATE redrouter_legacy_usage_sinks_staged SET adopted_export_id=$1 WHERE sink_id=$2",
            )
            .bind(&export_id)
            .bind(legacy_id)
            .execute(pool)
            .await
            .map_err(|_| SinkAdoptionError::Runtime)?;
        }
        Ok(view)
    }
}

fn sink_failure(error: SinkAdoptionError) -> Response {
    match error {
        SinkAdoptionError::Unavailable => api_error_code(
            StatusCode::NOT_FOUND,
            "No staged legacy usage sinks",
            "legacy_unavailable",
        ),
        SinkAdoptionError::NotFound => api_error_code(
            StatusCode::NOT_FOUND,
            "Legacy usage sink not found",
            "legacy_usage_sink_not_found",
        ),
        SinkAdoptionError::Tenant => api_error_code(
            StatusCode::FORBIDDEN,
            "Legacy usage sinks belong to the default tenant",
            "legacy_usage_sink_tenant",
        ),
        SinkAdoptionError::Adopted => api_error_code(
            StatusCode::CONFLICT,
            "This legacy usage sink is already adopted",
            "legacy_usage_sink_adopted",
        ),
        SinkAdoptionError::Refused(reason) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(serde_json::json!({
                "error":"Legacy usage sink requires migration",
                "code":"legacy_usage_sink_refused",
                "reason":reason,
            })),
        )
            .into_response(),
        SinkAdoptionError::Runtime => api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Usage export storage unavailable",
        ),
    }
}

/// `GET /api/admin/legacy-usage-sinks`: the staged sinks (never their
/// credentials) and the export each adopted as.
pub async fn list(State(state): State<ProxyState>, headers: HeaderMap) -> Response {
    let Some(control) = &state.control_plane else {
        return api_error(StatusCode::NOT_FOUND, "Management API is disabled");
    };
    let Some(scope) = control.management_scope(&headers).await else {
        return api_error(StatusCode::UNAUTHORIZED, "Invalid admin key");
    };
    if scope
        .tenant_id
        .as_deref()
        .is_some_and(|tenant| tenant != LEGACY_SINK_TENANT)
    {
        return sink_failure(SinkAdoptionError::Tenant);
    }
    match control.staged_sink_rows().await {
        Ok(rows) => (
            [(header::CACHE_CONTROL, "no-store")],
            Json(serde_json::json!({
                "sinks": rows
                    .into_iter()
                    .map(|(legacy_id, name, sink_type, _, adopted_export_id)| StagedSinkView {
                        legacy_id,
                        name,
                        sink_type,
                        adopted_export_id,
                    })
                    .collect::<Vec<_>>()
            })),
        )
            .into_response(),
        Err(error) => sink_failure(error),
    }
}

/// `POST /api/admin/legacy-usage-sinks/{id}/adopt`: create the native usage
/// export of one staged sink.
pub async fn adopt(
    State(state): State<ProxyState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let Some(control) = &state.control_plane else {
        return api_error(StatusCode::NOT_FOUND, "Management API is disabled");
    };
    let Some(scope) = control.management_scope(&headers).await else {
        return api_error(StatusCode::UNAUTHORIZED, "Invalid admin key");
    };
    if id.is_empty() || id.len() > 128 || id.chars().any(char::is_control) {
        return sink_failure(SinkAdoptionError::NotFound);
    }
    match control.adopt_legacy_usage_sink(&id, &scope).await {
        Ok(view) => Json(serde_json::json!({"legacy_id": id, "export": view})).into_response(),
        Err(error) => sink_failure(error),
    }
}
