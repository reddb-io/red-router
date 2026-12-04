use super::*;
use crate::usage_store::{transaction, Dialect, Query, Session};

pub(super) const CREATE: &str = "CREATE TABLE IF NOT EXISTS redrouter_provider_model_rules (provider_id TEXT PRIMARY KEY, tenant_id TEXT NOT NULL, patterns_json TEXT NOT NULL, revision BIGINT NOT NULL)";

#[derive(Clone, Debug)]
pub(crate) struct StoredProviderRules {
    pub provider_id: String,
    pub tenant_id: String,
    pub patterns: Vec<String>,
    pub revision: i64,
}

fn mutation_scope(provider_id: &str) -> String {
    format!("provider-model-rules:{provider_id}")
}

impl Database {
    pub(crate) fn supports_provider_model_rules(&self) -> bool {
        matches!(self, Self::Sql(_) | Self::Remote(_))
    }

    pub(crate) async fn provider_model_rules(
        &self,
    ) -> Result<Vec<StoredProviderRules>, &'static str> {
        if !self.supports_provider_model_rules() {
            return Ok(Vec::new());
        }
        let mut db = Session::read(self).await?;
        let rows = Query::new("SELECT provider_id,tenant_id,patterns_json,revision FROM redrouter_provider_model_rules ORDER BY provider_id")
            .fetch_all(&mut db).await.map_err(|_| "cannot read provider model rules")?;
        rows.iter()
            .map(|row| {
                let json: String = row.get("patterns_json")?;
                Ok(StoredProviderRules {
                    provider_id: row.get("provider_id")?,
                    tenant_id: row.get("tenant_id")?,
                    patterns: serde_json::from_str(&json)
                        .map_err(|_| "invalid provider model rules")?,
                    revision: row.get("revision")?,
                })
            })
            .collect()
    }

    pub(crate) async fn save_provider_model_rules(
        &self,
        entry: &StoredProviderRules,
        provider_revision: i64,
        expected: Option<i64>,
    ) -> Result<(), &'static str> {
        let json =
            serde_json::to_string(&entry.patterns).map_err(|_| "invalid provider model rules")?;
        let scope = mutation_scope(&entry.provider_id);
        transaction!(self, &scope, async |db| {
            let provider_sql = if db.dialect() == Dialect::Postgres {
                "SELECT revision FROM redrouter_control_providers WHERE id=$1 FOR UPDATE"
            } else {
                "SELECT revision FROM redrouter_control_providers WHERE id=$1"
            };
            let provider = Query::new(provider_sql)
                .bind(&entry.provider_id)
                .fetch_optional(db)
                .await?;
            let Some(provider) = provider else {
                return Err("provider changed; reload and retry");
            };
            if provider.get::<i64>("revision")? != provider_revision {
                return Err("provider changed; reload and retry");
            }
            let owner = Query::new(
                "SELECT tenant_id,revision FROM redrouter_control_provider_ownership WHERE provider_id=$1",
            )
            .bind(&entry.provider_id)
            .fetch_optional(db)
            .await?;
            let valid_owner = match owner {
                Some(owner) => {
                    owner.get::<String>("tenant_id")? == entry.tenant_id
                        && owner.get::<i64>("revision")? == provider_revision
                }
                None => entry.tenant_id == "red",
            };
            if !valid_owner {
                return Err("provider changed; reload and retry");
            }

            let query = if let Some(expected) = expected {
                Query::new("UPDATE redrouter_provider_model_rules SET patterns_json=$1,revision=$2 WHERE provider_id=$3 AND tenant_id=$4 AND revision=$5")
                    .bind(json).bind(entry.revision).bind(&entry.provider_id).bind(&entry.tenant_id).bind(expected)
            } else {
                Query::new("INSERT INTO redrouter_provider_model_rules(provider_id,tenant_id,patterns_json,revision) VALUES ($1,$2,$3,$4) ON CONFLICT(provider_id) DO NOTHING")
                    .bind(&entry.provider_id).bind(&entry.tenant_id).bind(json).bind(entry.revision)
            };
            if query.execute(db).await? != 1 {
                return Err("provider model rules changed; reload and retry");
            }
            Ok(())
        }).await
    }

    pub(super) async fn delete_provider_with_model_rules(
        &self,
        id: &str,
    ) -> Result<(), &'static str> {
        // The rules writer shares this lock. It either finishes before purge
        // deletes its row, or sees that the provider was removed.
        let scope = mutation_scope(id);
        transaction!(self, &scope, async |db| {
            for sql in [
                DELETE_PROVIDER,
                DELETE_PROVIDER_OWNERSHIP,
                "DELETE FROM redrouter_provider_model_rules WHERE provider_id=$1",
            ] {
                Query::new(sql).bind(id).execute(db).await?;
            }
            Ok(())
        })
        .await
        .map_err(|_| "cannot delete provider configuration")
    }
}
