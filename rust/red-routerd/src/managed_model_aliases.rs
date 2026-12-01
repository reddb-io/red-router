//! Managed model aliases, ported from the legacy model sync
//! (`syncManagedAvailableModelAliases` in
//! `src/lib/providerModels/managedAvailableModels.ts`, called by
//! `importManagedModels` in sync mode).
//!
//! When an OpenRouter or OpenAI-compatible node account publishes a new model
//! inventory, every visible chat model of that inventory gets a public alias
//! (its last path segment, then `<prefix>-<base>`, then numbered variants,
//! `resolveManagedModelAlias`), and the aliases this sync generated earlier
//! that point at a model of the provider no longer in the inventory are
//! pruned. Only aliases the sync itself created are ever pruned: their names
//! are kept in `redrouter_managed_model_aliases`, which the cutover fills from
//! the legacy `managedModelAliasNames` and an operator delete clears.
use super::*;
use crate::storage::StoredModelAlias;
use std::sync::LazyLock;

/// Provenance of the aliases the sync generated, per organization.
const CREATE_MARKERS: &str = "CREATE TABLE IF NOT EXISTS redrouter_managed_model_aliases (tenant_id TEXT NOT NULL, alias TEXT NOT NULL, PRIMARY KEY (tenant_id, alias))";

/// Legacy alias store limit, shared with the alias API.
const MAX_ALIASES: usize = 10_000;

#[derive(Deserialize)]
struct RetiredSnapshot {
    retired: Vec<String>,
}

/// The `status: "retired"` ids of the legacy `config/quality/model-lifecycle.json`
/// snapshot, lower-cased.
static RETIRED: LazyLock<HashSet<String>> = LazyLock::new(|| {
    serde_json::from_str::<RetiredSnapshot>(include_str!("vendor_retired_models.json"))
        .expect("built-in retired model snapshot")
        .retired
        .into_iter()
        .collect()
});

/// Legacy `isVendorRetiredId`: the id or its last `vendor/` segment is retired.
fn is_vendor_retired(model_id: &str) -> bool {
    if model_id.is_empty() {
        return false;
    }
    let lower = model_id.to_lowercase();
    RETIRED.contains(&lower)
        || lower
            .rfind('/')
            .is_some_and(|slash| RETIRED.contains(&lower[slash + 1..]))
}

/// One model of a published inventory, as the alias sync reads it.
#[derive(Clone, Copy, Debug)]
pub(super) struct InventoryModel<'a> {
    pub id: &'a str,
    pub model_type: Option<&'a str>,
    pub supported_endpoints: Option<&'a [String]>,
}

/// The model ids a sync assigns aliases to, or none when the sync does not
/// touch aliases. Legacy `importManagedModels`: lifecycle-selectable models
/// (`filterSelectableModels`; the dated records are scoped to the `openai`
/// provider, so only the retired snapshot applies here), of which the chat
/// selectable ones are imported; the connection inventory keeps those and the
/// decision models, and the alias sync runs over it only when the chat
/// import is not empty.
fn alias_targets(legacy_provider: &str, models: &[InventoryModel<'_>]) -> Option<Vec<String>> {
    let selectable: Vec<&InventoryModel<'_>> = models
        .iter()
        .filter(|model| !is_vendor_retired(model.id))
        .collect();
    let chat: HashSet<&str> = selectable
        .iter()
        .filter(|model| {
            crate::model_endpoint_policy::is_chat_selectable_model(
                Some(legacy_provider),
                model.id,
                model.supported_endpoints,
                model.model_type,
            )
        })
        .map(|model| model.id)
        .collect();
    if chat.is_empty() {
        return None;
    }
    Some(
        selectable
            .iter()
            .filter(|model| model.model_type == Some("decision") || chat.contains(model.id))
            .map(|model| model.id.to_owned())
            .collect(),
    )
}

/// Legacy `getDefaultModelAliasBase`: the last non-empty path segment.
fn default_alias_base(model_id: &str) -> String {
    let trimmed = model_id.trim();
    trimmed
        .split('/')
        .map(str::trim)
        .rfind(|segment| !segment.is_empty())
        .unwrap_or(trimmed)
        .to_owned()
}

/// The organization's aliases as the legacy sync's `workingAliases`: name to
/// `provider/model`, in record order.
#[derive(Default)]
struct WorkingAliases {
    order: Vec<String>,
    values: HashMap<String, String>,
}

impl WorkingAliases {
    fn insert(&mut self, alias: String, value: String) {
        if self.values.insert(alias.clone(), value).is_none() {
            self.order.push(alias);
        }
    }

    fn remove(&mut self, alias: &str) {
        if self.values.remove(alias).is_some() {
            self.order.retain(|name| name != alias);
        }
    }

    /// Free for `full_model`: absent, or already pointing at it.
    fn free_for(&self, candidate: &str, full_model: &str) -> bool {
        self.values
            .get(candidate)
            .is_none_or(|value| value == full_model)
    }
}

/// Legacy `resolveManagedModelAlias`.
fn resolve_managed_alias(
    model_id: &str,
    full_model: &str,
    display_prefix: &str,
    existing: &WorkingAliases,
) -> Option<String> {
    let base = default_alias_base(model_id);
    if base.is_empty() {
        return None;
    }
    if let Some(alias) = existing
        .order
        .iter()
        .find(|alias| existing.values.get(*alias).map(String::as_str) == Some(full_model))
    {
        return Some(alias.clone());
    }
    let display = display_prefix.trim();
    let mut candidates = vec![base.clone()];
    if !display.is_empty() && format!("{display}-{base}") != base {
        candidates.push(format!("{display}-{base}"));
    }
    if let Some(candidate) = candidates
        .into_iter()
        .find(|candidate| existing.free_for(candidate, full_model))
    {
        return Some(candidate);
    }
    for suffix in 2..=5000 {
        if !display.is_empty() {
            let prefixed = format!("{display}-{base}-{suffix}");
            if existing.free_for(&prefixed, full_model) {
                return Some(prefixed);
            }
        }
        let fallback = format!("{base}-{suffix}");
        if existing.free_for(&fallback, full_model) {
            return Some(fallback);
        }
    }
    None
}

/// The alias writes one sync makes.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct ManagedAliasPlan {
    /// New aliases: name and upstream model of the provider.
    pub create: Vec<(String, String)>,
    /// Managed aliases to delete.
    pub delete: Vec<String>,
}

/// Legacy `syncManagedAvailableModelAliases` in sync mode, over the
/// organization's aliases (`name`, `provider`, `model`, in record order).
/// `reserved` names cannot become aliases (a combo holds them); the legacy
/// store would shadow such an alias, so no alias is created for that model.
fn plan_managed_aliases(
    provider: &str,
    model_ids: &[String],
    existing: &[(String, String, String)],
    managed: &HashSet<String>,
    reserved: &HashSet<String>,
) -> ManagedAliasPlan {
    let mut working = WorkingAliases::default();
    for (alias, alias_provider, model) in existing {
        working.insert(alias.clone(), format!("{alias_provider}/{model}"));
    }
    let mut managed = managed.clone();
    let mut targets = Vec::new();
    let mut seen = HashSet::new();
    for id in model_ids {
        let id = id.trim();
        if !id.is_empty() && seen.insert(id.to_owned()) {
            targets.push(id.to_owned());
        }
    }
    let prefix = format!("{provider}/");
    let target_full: HashSet<String> = targets.iter().map(|id| format!("{prefix}{id}")).collect();
    let mut plan = ManagedAliasPlan::default();
    // Prune pass (#11836): only names the sync generated.
    let stale: Vec<String> = working
        .order
        .iter()
        .filter(|alias| {
            managed.contains(*alias)
                && working
                    .values
                    .get(*alias)
                    .is_some_and(|value| value.starts_with(&prefix) && !target_full.contains(value))
        })
        .cloned()
        .collect();
    for alias in stale {
        working.remove(&alias);
        managed.remove(&alias);
        plan.delete.push(alias);
    }
    let mut count = working.values.len();
    for id in &targets {
        let full = format!("{prefix}{id}");
        let Some(alias) = resolve_managed_alias(id, &full, provider, &working) else {
            continue;
        };
        if working.values.get(&alias) == Some(&full) {
            continue;
        }
        if reserved.contains(&alias)
            || count >= MAX_ALIASES
            || !model_aliases::valid_model_name(&alias)
            || alias.starts_with("combo/")
            || alias.starts_with("model-alias-")
            || !model_aliases::valid_model_name(id)
        {
            continue;
        }
        working.insert(alias.clone(), full);
        managed.insert(alias.clone());
        plan.create.push((alias, id.clone()));
        count += 1;
    }
    plan
}

/// Whether the legacy sync manages this account's aliases
/// (`usesManagedAvailableModels`: OpenRouter and compatible nodes).
fn uses_managed_aliases(provider: &StoredProvider) -> bool {
    provider.provider == "openrouter" || provider.node_id.is_some()
}

async fn ensure_markers(pool: &sqlx::AnyPool) -> Result<(), &'static str> {
    sqlx::query(CREATE_MARKERS)
        .execute(pool)
        .await
        .map_err(|_| "cannot write managed alias state")?;
    Ok(())
}

/// Clear the managed marker of an alias an operator deleted (legacy
/// `unmarkManagedModelAlias`), so a later alias of that name is never pruned.
pub(super) async fn unmark(
    database: &crate::storage::Database,
    tenant_id: &str,
    alias: &str,
) -> Result<(), &'static str> {
    let Some(pool) = database.sql_pool() else {
        return Ok(());
    };
    if !database.is_sqlite().await {
        return Ok(());
    }
    ensure_markers(pool).await?;
    sqlx::query("DELETE FROM redrouter_managed_model_aliases WHERE tenant_id=$1 AND alias=$2")
        .bind(tenant_id)
        .bind(alias)
        .execute(pool)
        .await
        .map_err(|_| "cannot write managed alias state")?;
    Ok(())
}

impl ControlPlane {
    /// Reconcile the managed aliases of an account that just published its
    /// inventory. The caller holds the management mutation lock.
    pub(super) async fn sync_managed_aliases_locked(
        &self,
        provider: &StoredProvider,
        models: &[InventoryModel<'_>],
    ) -> Result<(), &'static str> {
        if !uses_managed_aliases(provider) || !self.0.database.is_sqlite().await {
            return Ok(());
        }
        let legacy_provider = provider.node_id.as_deref().unwrap_or(&provider.provider);
        let Some(targets) = alias_targets(legacy_provider, models) else {
            return Ok(());
        };
        let tenant = provider.tenant_id.as_str();
        // An eye-hidden model keeps no managed alias (#3782).
        let hidden: HashSet<String> = self
            .0
            .database
            .provider_models()
            .await?
            .into_iter()
            .filter(|model| {
                model.hidden
                    && !model.headers_only
                    && model.tenant_id == tenant
                    && model.provider == provider.provider
            })
            .map(|model| model.metadata.id)
            .collect();
        let targets: Vec<String> = targets
            .into_iter()
            .filter(|id| !hidden.contains(id))
            .collect();
        let pool = self
            .0
            .database
            .sql_pool()
            .ok_or("cannot read managed alias state")?;
        ensure_markers(pool).await?;
        let managed: HashSet<String> = sqlx::query_scalar::<_, String>(
            "SELECT alias FROM redrouter_managed_model_aliases WHERE tenant_id=$1",
        )
        .bind(tenant)
        .fetch_all(pool)
        .await
        .map_err(|_| "cannot read managed alias state")?
        .into_iter()
        .collect();
        let rows: Vec<StoredModelAlias> = self
            .0
            .database
            .model_aliases()
            .await?
            .into_iter()
            .filter(|row| row.tenant_id == tenant)
            .collect();
        let existing: Vec<(String, String, String)> = rows
            .iter()
            .map(|row| (row.alias.clone(), row.provider.clone(), row.model.clone()))
            .collect();
        let reserved: HashSet<String> = self
            .0
            .database
            .combos()
            .await?
            .into_iter()
            .filter(|combo| combo.tenant_id == tenant)
            .map(|combo| combo.id)
            .collect();
        let plan =
            plan_managed_aliases(&provider.provider, &targets, &existing, &managed, &reserved);
        if plan.create.is_empty() && plan.delete.is_empty() {
            return Ok(());
        }
        for alias in &plan.delete {
            let row = rows
                .iter()
                .find(|row| row.alias == *alias)
                .ok_or("Model alias changed; reload and retry")?;
            self.0
                .database
                .delete_model_alias(&row.id, tenant, row.revision)
                .await?;
            sqlx::query(
                "DELETE FROM redrouter_managed_model_aliases WHERE tenant_id=$1 AND alias=$2",
            )
            .bind(tenant)
            .bind(alias)
            .execute(pool)
            .await
            .map_err(|_| "cannot write managed alias state")?;
        }
        let created_revision = revision()?;
        for (alias, model) in &plan.create {
            let row = StoredModelAlias {
                id: model_aliases::record_id(tenant, alias),
                tenant_id: tenant.to_owned(),
                provider: provider.provider.clone(),
                alias: alias.clone(),
                model: model.clone(),
                protocol: "openai".to_owned(),
                enabled: true,
                revision: created_revision,
            };
            model_aliases::validate(&row)?;
            self.0.database.upsert_model_alias(&row, None).await?;
            sqlx::query("INSERT INTO redrouter_managed_model_aliases (tenant_id,alias) VALUES ($1,$2) ON CONFLICT (tenant_id,alias) DO NOTHING")
                .bind(tenant)
                .bind(alias)
                .execute(pool)
                .await
                .map_err(|_| "cannot write managed alias state")?;
        }
        self.refresh_model_aliases().await?;
        if let Err(error) = self.refresh_routes().await {
            *self.0.current.write().await = None;
            *self.0.routes.write().await = RouteSnapshot::Unavailable;
            return Err(error);
        }
        self.record_audit_event(
            AuditContext {
                action: "model.alias.managed_sync",
                actor: "model-sync",
                tenant_id: tenant,
                target: &provider.id,
                resource_type: "model_alias",
            },
            None,
            Some(&serde_json::json!({
                "assigned": plan.create.iter().map(|(alias, _)| alias).collect::<Vec<_>>(),
                "removed": plan.delete,
            })),
        )
        .await;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_owned()).collect()
    }

    fn aliases(rows: &[(&str, &str, &str)]) -> Vec<(String, String, String)> {
        rows.iter()
            .map(|(alias, provider, model)| {
                (
                    (*alias).to_owned(),
                    (*provider).to_owned(),
                    (*model).to_owned(),
                )
            })
            .collect()
    }

    fn names(values: &[&str]) -> HashSet<String> {
        values.iter().map(|value| (*value).to_owned()).collect()
    }

    fn working(rows: &[(&str, &str)]) -> WorkingAliases {
        let mut working = WorkingAliases::default();
        for (alias, value) in rows {
            working.insert((*alias).to_owned(), (*value).to_owned());
        }
        working
    }

    // tests/unit/provider-model-aliases.test.ts semantics.
    #[test]
    fn managed_alias_names_follow_the_legacy_resolver() {
        assert_eq!(default_alias_base(" openai/gpt-4o "), "gpt-4o");
        assert_eq!(default_alias_base("a//b/ "), "b");
        assert_eq!(default_alias_base("gpt"), "gpt");
        let full = "openrouter/openai/gpt-4o";
        // Free base name.
        assert_eq!(
            resolve_managed_alias("openai/gpt-4o", full, "openrouter", &working(&[])),
            Some("gpt-4o".into())
        );
        // An alias already pointing at the model is reused, whatever its name.
        assert_eq!(
            resolve_managed_alias(
                "openai/gpt-4o",
                full,
                "openrouter",
                &working(&[("mine", full), ("gpt-4o", "other/gpt-4o")])
            ),
            Some("mine".into())
        );
        // A taken base falls back to the prefixed name, then numbered ones.
        assert_eq!(
            resolve_managed_alias(
                "openai/gpt-4o",
                full,
                "openrouter",
                &working(&[("gpt-4o", "other/gpt-4o")])
            ),
            Some("openrouter-gpt-4o".into())
        );
        assert_eq!(
            resolve_managed_alias(
                "openai/gpt-4o",
                full,
                "openrouter",
                &working(&[
                    ("gpt-4o", "a/gpt-4o"),
                    ("openrouter-gpt-4o", "b/gpt-4o"),
                    ("openrouter-gpt-4o-2", "c/gpt-4o")
                ])
            ),
            Some("gpt-4o-2".into())
        );
        assert_eq!(
            resolve_managed_alias(
                "openai/gpt-4o",
                full,
                "",
                &working(&[("gpt-4o", "a/gpt-4o")])
            ),
            Some("gpt-4o-2".into())
        );
        assert_eq!(resolve_managed_alias(" ", full, "x", &working(&[])), None);
    }

    #[test]
    fn retired_vendor_ids_match_by_id_or_last_segment() {
        assert!(is_vendor_retired("claude-2.1"));
        assert!(is_vendor_retired("anthropic/Claude-2.1"));
        assert!(!is_vendor_retired("anthropic/claude-sonnet-4-6"));
        assert!(!is_vendor_retired(""));
    }

    #[test]
    fn alias_targets_keep_chat_and_decision_models_of_the_selectable_set() {
        let image = vec!["images-generations".to_owned()];
        let models = [
            InventoryModel {
                id: "openai/gpt-4o",
                model_type: None,
                supported_endpoints: None,
            },
            InventoryModel {
                id: "anthropic/claude-2.1",
                model_type: None,
                supported_endpoints: None,
            },
            InventoryModel {
                id: "vendor/painter",
                model_type: None,
                supported_endpoints: Some(&image),
            },
            InventoryModel {
                id: "vendor/judge",
                model_type: Some("decision"),
                supported_endpoints: None,
            },
        ];
        assert_eq!(
            alias_targets("my-node", &models),
            Some(ids(&["openai/gpt-4o", "vendor/judge"]))
        );
        // Without a chat model the sync leaves aliases alone.
        assert_eq!(alias_targets("my-node", &models[2..]), None);
    }

    #[test]
    fn the_sync_assigns_new_aliases_and_prunes_only_its_own() {
        let existing = aliases(&[
            ("gpt-4o", "openrouter", "openai/gpt-4o"),
            ("old", "openrouter", "vendor/old"),
            ("hand", "openrouter", "vendor/gone"),
            ("other", "cloudflare-ai", "vendor/old"),
            ("mini", "other", "x/mini"),
        ]);
        let plan = plan_managed_aliases(
            "openrouter",
            &ids(&["openai/gpt-4o", " openai/mini ", "openai/mini", "team"]),
            &existing,
            &names(&["gpt-4o", "old", "other"]),
            &names(&["team"]),
        );
        assert_eq!(
            plan,
            ManagedAliasPlan {
                // The hand-made alias and the other provider's survive.
                delete: vec!["old".into()],
                // `mini` is taken by another provider's alias; `team` is a combo.
                create: vec![("openrouter-mini".into(), "openai/mini".into())],
            }
        );
        // A second run with the same inventory changes nothing.
        let mut after = existing.clone();
        after.retain(|(alias, _, _)| alias != "old");
        after.push((
            "openrouter-mini".into(),
            "openrouter".into(),
            "openai/mini".into(),
        ));
        assert_eq!(
            plan_managed_aliases(
                "openrouter",
                &ids(&["openai/gpt-4o", "openai/mini", "team"]),
                &after,
                &names(&["gpt-4o", "other", "openrouter-mini"]),
                &names(&["team"]),
            ),
            ManagedAliasPlan::default()
        );
    }
}
