//! Operator pricing overrides (legacy `key_value` namespace `pricing`): one
//! JSON object of model price records per provider. SQLite keeps the legacy
//! namespace, which the cutover pricing import fills and the unit and token
//! price lookups read; Postgres and RedDB keep the same rows in their own
//! table.
use super::*;
use crate::usage_store::{Query, Session};

pub(super) const CREATE: &str = "CREATE TABLE IF NOT EXISTS redrouter_control_pricing (provider TEXT PRIMARY KEY, models_json TEXT NOT NULL)";
pub(super) const CREATE_SYNC: &str = "CREATE TABLE IF NOT EXISTS redrouter_synced_pricing (id TEXT PRIMARY KEY, generation BIGINT NOT NULL, prices_json TEXT NOT NULL, synced_unix_ms BIGINT NOT NULL, model_count BIGINT NOT NULL)";
const LIST: &str = "SELECT provider, models_json FROM redrouter_control_pricing";
const UPSERT: &str = "INSERT INTO redrouter_control_pricing (provider, models_json) VALUES ($1,$2) ON CONFLICT (provider) DO UPDATE SET models_json = $2";
const DELETE: &str = "DELETE FROM redrouter_control_pricing WHERE provider = $1";
const SQLITE_LIST: &str = "SELECT key AS provider, value AS models_json FROM key_value WHERE namespace = 'pricing' AND value IS NOT NULL";
const SQLITE_UPSERT: &str = "INSERT INTO key_value (namespace, key, value) VALUES ('pricing', $1, $2) ON CONFLICT (namespace, key) DO UPDATE SET value = $2";
const SQLITE_DELETE: &str = "DELETE FROM key_value WHERE namespace = 'pricing' AND key = $1";

pub(crate) struct PricingSyncState {
    pub generation: i64,
    pub synced_unix_ms: i64,
    pub model_count: i64,
}

impl Database {
    pub(crate) async fn legacy_pricing_layer(
        &self,
        namespace: &str,
        provider: Option<&str>,
    ) -> Result<Vec<(String, String)>, &'static str> {
        if !self.is_sqlite().await {
            return Ok(Vec::new());
        }
        let mut db = Session::read(self).await?;
        let all = "SELECT key AS provider, value AS models_json FROM key_value WHERE namespace=$1 AND value IS NOT NULL";
        let query = match provider {
            Some(provider) => Query::new(format!("{all} AND lower(key)=lower($2)"))
                .bind(namespace)
                .bind(provider),
            None => Query::new(all).bind(namespace),
        };
        query
            .fetch_all(&mut db)
            .await?
            .iter()
            .map(|row| Ok((row.get("provider")?, row.get("models_json")?)))
            .collect()
    }

    pub(crate) async fn pricing_sync_state(
        &self,
    ) -> Result<Option<PricingSyncState>, &'static str> {
        Query::new(
            "SELECT generation,synced_unix_ms,model_count FROM redrouter_synced_pricing WHERE id='litellm'",
        )
        .fetch_optional(&mut Session::read(self).await?)
        .await?
        .map(|row| {
            Ok(PricingSyncState {
                generation: row.get("generation")?,
                synced_unix_ms: row.get("synced_unix_ms")?,
                model_count: row.get("model_count")?,
            })
        })
        .transpose()
    }

    pub(crate) async fn synced_pricing_snapshot(
        &self,
    ) -> Result<Option<(i64, String)>, &'static str> {
        Query::new("SELECT generation,prices_json FROM redrouter_synced_pricing WHERE id='litellm'")
            .fetch_optional(&mut Session::read(self).await?)
            .await?
            .map(|row| Ok((row.get("generation")?, row.get("prices_json")?)))
            .transpose()
    }

    /// Publish the feed and its status in one statement. A sync started
    /// before a later publication or clear cannot restore an old snapshot.
    pub(crate) async fn publish_pricing_snapshot(
        &self,
        expected: Option<i64>,
        prices: &str,
        synced_unix_ms: i64,
        model_count: i64,
    ) -> Result<bool, &'static str> {
        let query = match expected {
            Some(generation) => Query::new("UPDATE redrouter_synced_pricing SET prices_json=$1,synced_unix_ms=$2,model_count=$3,generation=generation+1 WHERE id='litellm' AND generation=$4")
                .bind(prices).bind(synced_unix_ms).bind(model_count).bind(generation),
            None => Query::new("INSERT INTO redrouter_synced_pricing (id,prices_json,synced_unix_ms,model_count,generation) VALUES ('litellm',$1,$2,$3,1) ON CONFLICT (id) DO NOTHING")
                .bind(prices).bind(synced_unix_ms).bind(model_count),
        };
        Ok(query.execute(&mut Session::read(self).await?).await? == 1)
    }

    /// The stored overrides as `(provider, models JSON)` rows, by provider.
    pub(crate) async fn operator_pricing(&self) -> Result<Vec<(String, String)>, &'static str> {
        let mut rows: Vec<(String, String)> = match self {
            Self::Sql(pool) => {
                let list = if self.is_sqlite().await {
                    SQLITE_LIST
                } else {
                    LIST
                };
                sqlx::query(list)
                    .fetch_all(pool)
                    .await
                    .map_err(|_| "cannot read pricing")?
                    .iter()
                    .map(|row| {
                        let invalid = |_| "invalid pricing row";
                        Ok((
                            row.try_get("provider").map_err(invalid)?,
                            row.try_get("models_json").map_err(invalid)?,
                        ))
                    })
                    .collect::<Result<_, &'static str>>()?
            }
            Self::Remote(_) => pricing_rows(self.remote_query(LIST, &[]).await?.rows)?,
            #[cfg(feature = "reddb-embedded")]
            Self::Embedded { db, .. } => pricing_rows(
                db.query(LIST)
                    .await
                    .map_err(|_| "cannot read pricing")?
                    .rows,
            )?,
        };
        rows.sort_unstable_by(|left, right| left.0.cmp(&right.0));
        Ok(rows)
    }

    /// Write and delete provider rows; SQL stores apply them in one
    /// transaction.
    pub(crate) async fn write_operator_pricing(
        &self,
        upserts: &[(String, String)],
        deletes: &[String],
    ) -> Result<(), &'static str> {
        match self {
            Self::Sql(pool) => {
                let (upsert, delete) = if self.is_sqlite().await {
                    (SQLITE_UPSERT, SQLITE_DELETE)
                } else {
                    (UPSERT, DELETE)
                };
                let mut transaction = pool.begin().await.map_err(|_| "cannot write pricing")?;
                for provider in deletes {
                    sqlx::query(delete)
                        .bind(provider)
                        .execute(&mut *transaction)
                        .await
                        .map_err(|_| "cannot write pricing")?;
                }
                for (provider, models) in upserts {
                    sqlx::query(upsert)
                        .bind(provider)
                        .bind(models)
                        .execute(&mut *transaction)
                        .await
                        .map_err(|_| "cannot write pricing")?;
                }
                transaction
                    .commit()
                    .await
                    .map_err(|_| "cannot write pricing")?;
            }
            Self::Remote(_) => {
                for provider in deletes {
                    self.remote_query(DELETE, &[reddb_client::Value::Text(provider.clone())])
                        .await?;
                }
                for (provider, models) in upserts {
                    self.remote_query(
                        UPSERT,
                        &[
                            reddb_client::Value::Text(provider.clone()),
                            reddb_client::Value::Text(models.clone()),
                        ],
                    )
                    .await?;
                }
            }
            #[cfg(feature = "reddb-embedded")]
            Self::Embedded { db, .. } => {
                for provider in deletes {
                    db.query_with(DELETE, vec![reddb_client::Value::Text(provider.clone())])
                        .await
                        .map_err(|_| "cannot write pricing")?;
                }
                for (provider, models) in upserts {
                    db.query_with(
                        UPSERT,
                        vec![
                            reddb_client::Value::Text(provider.clone()),
                            reddb_client::Value::Text(models.clone()),
                        ],
                    )
                    .await
                    .map_err(|_| "cannot write pricing")?;
                }
            }
        }
        Ok(())
    }
}

fn pricing_rows(rows: Vec<reddb_client::Row>) -> Result<Vec<(String, String)>, &'static str> {
    rows.iter()
        .map(|row| {
            let text = |name: &str| match row
                .iter()
                .find(|(column, _)| column.eq_ignore_ascii_case(name))
            {
                Some((_, reddb_client::ValueOut::String(value))) => Ok(value.clone()),
                _ => Err("invalid pricing row"),
            };
            Ok((text("provider")?, text("models_json")?))
        })
        .collect()
}
