//! Global gateway settings without a dedicated schema, one JSON value per
//! key (see `global_settings` for the accepted keys). A missing row means the
//! key's default.
use super::*;

pub(super) const CREATE: &str = "CREATE TABLE IF NOT EXISTS redrouter_control_global_settings (setting_key TEXT PRIMARY KEY, value_json TEXT NOT NULL, revision BIGINT NOT NULL)";
const SELECT: &str = "SELECT setting_key, value_json FROM redrouter_control_global_settings";
const UPSERT: &str = "INSERT INTO redrouter_control_global_settings (setting_key, value_json, revision) VALUES ($1,$2,$3) ON CONFLICT (setting_key) DO UPDATE SET value_json = $2, revision = $3";

impl Database {
    /// Serialize read/modify/write of an operator-owned map on all replicas.
    /// The caller's in-process lock alone cannot protect another router.
    pub(crate) async fn update_model_setting(
        &self,
        key: &str,
        revision: i64,
        edit: impl FnOnce(Option<&serde_json::Value>) -> Result<serde_json::Value, &'static str> + Send,
    ) -> Result<(Option<serde_json::Value>, serde_json::Value), &'static str> {
        use crate::usage_store::{transaction, Query};
        let scope = format!("global-setting:{key}");
        transaction!(self, &scope, async |db| {
            let before = Query::new(
                "SELECT value_json FROM redrouter_control_global_settings WHERE setting_key = $1",
            )
            .bind(key)
            .fetch_optional(db)
            .await?
            .map(|row| {
                let raw: String = row.get("value_json")?;
                serde_json::from_str(&raw).map_err(|_| "invalid global setting")
            })
            .transpose()?;
            let value = crate::global_settings::validate(key, edit(before.as_ref())?)?;
            Query::new(UPSERT)
                .bind(key)
                .bind(value.to_string())
                .bind(revision)
                .execute(db)
                .await?;
            Ok((before, value))
        })
        .await
    }

    pub async fn global_settings(
        &self,
    ) -> Result<std::collections::BTreeMap<String, serde_json::Value>, &'static str> {
        let rows: Vec<(String, String)> = match self {
            Self::Sql(pool) => sqlx::query(SELECT)
                .fetch_all(pool)
                .await
                .map_err(|_| "cannot read global settings")?
                .iter()
                .map(|row| {
                    let invalid = |_| "invalid global setting";
                    Ok((
                        row.try_get("setting_key").map_err(invalid)?,
                        row.try_get("value_json").map_err(invalid)?,
                    ))
                })
                .collect::<Result<_, &'static str>>()?,
            Self::Remote(_) => reddb_rows(self.remote_query(SELECT, &[]).await?.rows)?,
            #[cfg(feature = "reddb-embedded")]
            Self::Embedded { db, .. } => reddb_rows(
                db.query(SELECT)
                    .await
                    .map_err(|_| "cannot read global settings")?
                    .rows,
            )?,
        };
        rows.into_iter()
            .map(|(key, raw)| {
                serde_json::from_str(&raw)
                    .map(|value| (key, value))
                    .map_err(|_| "invalid global setting")
            })
            .collect()
    }

    pub async fn upsert_global_setting(
        &self,
        key: &str,
        value: &serde_json::Value,
        revision: i64,
    ) -> Result<(), &'static str> {
        let json = serde_json::to_string(value).map_err(|_| "invalid global setting")?;
        let params = || {
            vec![
                reddb_client::Value::Text(key.to_owned()),
                reddb_client::Value::Text(json.clone()),
                reddb_client::Value::Int(revision),
            ]
        };
        match self {
            Self::Sql(pool) => {
                sqlx::query(UPSERT)
                    .bind(key)
                    .bind(&json)
                    .bind(revision)
                    .execute(pool)
                    .await
                    .map_err(|_| "cannot write global setting")?;
            }
            Self::Remote(_) => {
                self.remote_query(UPSERT, &params()).await?;
            }
            #[cfg(feature = "reddb-embedded")]
            Self::Embedded { db, .. } => {
                db.query_with(UPSERT, params())
                    .await
                    .map_err(|_| "cannot write global setting")?;
            }
        }
        Ok(())
    }
}

fn reddb_rows(rows: Vec<reddb_client::Row>) -> Result<Vec<(String, String)>, &'static str> {
    rows.iter()
        .map(|row| {
            let text = |name: &str| match row
                .iter()
                .find(|(column, _)| column.eq_ignore_ascii_case(name))
            {
                Some((_, reddb_client::ValueOut::String(value))) => Ok(value.clone()),
                _ => Err("invalid global setting"),
            };
            Ok((text("setting_key")?, text("value_json")?))
        })
        .collect()
}
