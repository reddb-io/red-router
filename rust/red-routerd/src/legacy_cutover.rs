//! One-shot offline migration coordinator for the legacy Next.js SQLite store.
//!
//! The individual importers remain deliberately strict. This coordinator adds
//! a durable rollback boundary around them so a later unsupported slice cannot
//! leave an operator with a partially migrated Rust database.
use crate::{
    legacy_a2a, legacy_aliases, legacy_archive, legacy_batches, legacy_capability_overrides,
    legacy_cli_tokens, legacy_fallback_chains, legacy_keys, legacy_log_exports, legacy_mcp,
    legacy_memories, legacy_models, legacy_oidc, legacy_payload_rules, legacy_preflight,
    legacy_prometheus, legacy_provider_nodes, legacy_providers, legacy_proxy_registry,
    legacy_quota_pools, legacy_registered_keys, legacy_relay, legacy_routing,
    legacy_session_leases, legacy_settings, legacy_skills, legacy_tables, legacy_tenant_users,
    legacy_usage_sinks, legacy_video_jobs, legacy_webhooks,
};
use serde::Serialize;
use std::path::{Path, PathBuf};

#[derive(Serialize)]
pub struct CutoverReport {
    pub version: u8,
    pub source: String,
    pub destination: String,
    pub rollback_copy: String,
    pub preflight: legacy_preflight::LegacyPreflight,
    pub pricing: legacy_preflight::PricingImport,
    pub keys: legacy_keys::KeyImport,
    pub provider_nodes: legacy_provider_nodes::ProviderNodeImport,
    pub custom_models: legacy_models::ModelImport,
    pub model_aliases: legacy_aliases::AliasImport,
    pub fallback_chains: legacy_fallback_chains::FallbackChainImport,
    pub payload_rules: legacy_payload_rules::PayloadRulesImport,
    pub capability_overrides: legacy_capability_overrides::CapabilityOverrideImport,
    pub webhooks: legacy_webhooks::WebhookImport,
    pub log_exports: legacy_log_exports::LogExportImport,
    pub radar: crate::legacy_radar::RadarImport,
    pub quota_pools: legacy_quota_pools::QuotaPoolImport,
    pub routing: legacy_routing::RoutingImport,
    pub tenant_users: legacy_tenant_users::TenantUserImport,
    pub cli_tokens: legacy_cli_tokens::CliTokenImport,
    pub registered_keys: legacy_registered_keys::RegisteredKeyImport,
    pub proxy_registry: legacy_proxy_registry::ProxyRegistryImport,
    pub skills: legacy_skills::SkillImport,
    pub batches: legacy_batches::BatchImport,
    pub video_jobs: legacy_video_jobs::VideoJobImport,
    pub session_leases: legacy_session_leases::SessionLeaseImport,
    pub relay: legacy_relay::RelayImport,
    pub memories: legacy_memories::MemoryImport,
    pub a2a_tasks: legacy_a2a::A2aImport,
    pub cloud_agents: crate::legacy_cloud_agents::CloudAgentImport,
    pub mcp: legacy_mcp::McpImport,
    pub plugins: crate::legacy_plugins::PluginImport,
    pub settings: legacy_settings::SettingsImport,
    pub prometheus: legacy_prometheus::PrometheusImport,
    pub usage_sinks: legacy_usage_sinks::UsageSinkStage,
    pub oidc: legacy_oidc::OidcStage,
    pub providers: legacy_providers::ProviderStage,
    pub synced_models: legacy_preflight::SyncedModelStage,
    pub usage_archive: legacy_archive::ArchiveReport,
    pub activation_required: bool,
    pub follow_up: Vec<&'static str>,
}

fn sidecars(path: &Path) -> [PathBuf; 3] {
    let value = path.as_os_str().to_string_lossy();
    [
        PathBuf::from(format!("{value}-wal")),
        PathBuf::from(format!("{value}-shm")),
        PathBuf::from(format!("{value}-journal")),
    ]
}

fn canonical_new_file(path: &Path) -> Result<PathBuf, String> {
    if path.exists() {
        return Err("rollback copy already exists; choose a new path".into());
    }
    let name = path
        .file_name()
        .filter(|name| !name.is_empty())
        .ok_or("invalid rollback copy path")?;
    let parent = path.parent().ok_or("invalid rollback copy path")?;
    let parent = std::fs::canonicalize(parent)
        .map_err(|_| "rollback copy directory does not exist".to_owned())?;
    Ok(parent.join(name))
}

fn reject_live_sidecars(path: &Path, label: &str) -> Result<(), String> {
    if sidecars(path).iter().any(|sidecar| sidecar.exists()) {
        return Err(format!(
            "{label} has a live SQLite sidecar; stop both servers and checkpoint the database"
        ));
    }
    Ok(())
}

fn restore(destination: &Path, rollback: &Path, step: &str, error: &str) -> String {
    for sidecar in sidecars(destination) {
        if sidecar.exists() && std::fs::remove_file(&sidecar).is_err() {
            return format!(
                "migration failed during {step}: {error}; automatic rollback could not remove {}; restore {} manually",
                sidecar.display(),
                rollback.display()
            );
        }
    }
    match std::fs::copy(rollback, destination) {
        Ok(_) => format!(
            "migration failed during {step}: {error}; destination restored and rollback copy retained at {}",
            rollback.display()
        ),
        Err(_) => format!(
            "migration failed during {step}: {error}; automatic rollback failed; restore {} manually",
            rollback.display()
        ),
    }
}

/// The settings slice writes through the native storage layer, which owns the
/// runtime settings schema; the connection is closed before the next slice.
async fn import_settings(
    source: &Path,
    destination: &Path,
    storage_key: &str,
) -> Result<
    (
        legacy_settings::SettingsImport,
        crate::legacy_radar::RadarImport,
    ),
    &'static str,
> {
    let file = url::Url::from_file_path(destination).map_err(|_| "invalid destination path")?;
    let url = format!("{}?mode=rw", file.as_str().replacen("file:", "sqlite:", 1));
    let database = crate::storage::Database::connect(crate::storage::Backend::Sqlite, &url)
        .await
        .map_err(|_| "cannot open destination database")?;
    let result = async {
        let settings = legacy_settings::import(source, &database).await?;
        let radar = crate::legacy_radar::import(source, &database, storage_key).await?;
        Ok((settings, radar))
    }
    .await;
    database
        .close()
        .await
        .map_err(|_| "cannot close destination database")?;
    result
}

/// Run every lossless generic migration slice against one quiescent source.
///
/// Provider and client-key records remain disabled. OAuth adoption and quota
/// reconciliation require explicit, account-specific operator decisions after
/// this command succeeds.
pub async fn migrate(
    source: &Path,
    destination: &Path,
    rollback: &Path,
    storage_key: &str,
) -> Result<CutoverReport, String> {
    let source =
        std::fs::canonicalize(source).map_err(|_| "legacy database does not exist".to_owned())?;
    let destination = std::fs::canonicalize(destination)
        .map_err(|_| "destination database does not exist".to_owned())?;
    if source == destination {
        return Err("legacy and destination databases must be different files".into());
    }
    if !(16..=512).contains(&storage_key.len()) {
        return Err("invalid storage encryption key".into());
    }
    reject_live_sidecars(&source, "legacy database")?;
    reject_live_sidecars(&destination, "destination database")?;
    let rollback = canonical_new_file(rollback)?;
    if rollback == source || rollback == destination {
        return Err("rollback copy must be a separate file".into());
    }

    let preflight = legacy_preflight::inspect(&source)
        .await
        .map_err(str::to_owned)?;
    // Every legacy table with rows needs an accepting decision: no table is
    // left behind silently.
    if let Some(reason) = legacy_tables::refusal(&source)
        .await
        .map_err(str::to_owned)?
    {
        return Err(format!("{reason}; nothing migrated"));
    }
    std::fs::copy(&destination, &rollback).map_err(|_| "cannot create rollback copy".to_owned())?;

    let pricing = match legacy_preflight::import_pricing(&source, &destination).await {
        Ok(report) => report,
        Err(error) => return Err(restore(&destination, &rollback, "pricing", error)),
    };
    let keys = match legacy_keys::import(&source, &destination).await {
        Ok(report) => report,
        Err(error) => return Err(restore(&destination, &rollback, "client keys", error)),
    };
    let provider_nodes =
        match legacy_provider_nodes::import(&source, &destination, storage_key).await {
            Ok(report) => report,
            Err(error) => {
                return Err(restore(
                    &destination,
                    &rollback,
                    "provider definitions",
                    error,
                ))
            }
        };
    // Provider definitions must exist before model namespaces can be resolved.
    // A later error restores the complete destination from the rollback copy.
    let custom_models =
        match legacy_models::import_with_key(&source, &destination, Some(storage_key)).await {
            Ok(report) => report,
            Err(error) => return Err(restore(&destination, &rollback, "custom models", error)),
        };
    let model_aliases = match legacy_aliases::import(&source, &destination).await {
        Ok(report) => report,
        Err(error) => return Err(restore(&destination, &rollback, "model aliases", error)),
    };
    let fallback_chains = match legacy_fallback_chains::import(&source, &destination).await {
        Ok(report) => report,
        Err(error) => return Err(restore(&destination, &rollback, "fallback chains", error)),
    };
    let payload_rules = match legacy_payload_rules::import(&source, &destination).await {
        Ok(report) => report,
        Err(error) => return Err(restore(&destination, &rollback, "payload rules", error)),
    };
    let capability_overrides =
        match legacy_capability_overrides::import(&source, &destination).await {
            Ok(report) => report,
            Err(error) => {
                return Err(restore(
                    &destination,
                    &rollback,
                    "model capability overrides",
                    error,
                ))
            }
        };
    let webhooks = match legacy_webhooks::import(&source, &destination, storage_key).await {
        Ok(report) => report,
        Err(error) => return Err(restore(&destination, &rollback, "webhooks", error)),
    };
    let log_exports = match legacy_log_exports::import(&source, &destination, storage_key).await {
        Ok(report) => report,
        Err(error) => return Err(restore(&destination, &rollback, "log exports", error)),
    };
    let quota_pools = match legacy_quota_pools::import(&source, &destination).await {
        Ok(report) => report,
        Err(error) => return Err(restore(&destination, &rollback, "quota pools", error)),
    };
    let routing = match legacy_routing::import(&source, &destination).await {
        Ok(report) => report,
        Err(error) => return Err(restore(&destination, &rollback, "routing policy", error)),
    };
    let tenant_users = match legacy_tenant_users::import(&source, &destination).await {
        Ok(report) => report,
        Err(error) => return Err(restore(&destination, &rollback, "tenant users", error)),
    };
    let cli_tokens = match legacy_cli_tokens::import(&source, &destination).await {
        Ok(report) => report,
        Err(error) => return Err(restore(&destination, &rollback, "CLI access tokens", error)),
    };
    let registered_keys = match legacy_registered_keys::import(&source, &destination).await {
        Ok(report) => report,
        Err(error) => return Err(restore(&destination, &rollback, "registered keys", error)),
    };
    let proxy_registry =
        match legacy_proxy_registry::import(&source, &destination, storage_key).await {
            Ok(report) => report,
            Err(error) => return Err(restore(&destination, &rollback, "proxy registry", error)),
        };
    let skills = match legacy_skills::import(&source, &destination).await {
        Ok(report) => report,
        Err(error) => return Err(restore(&destination, &rollback, "skills", error)),
    };
    let batches = match legacy_batches::import(&source, &destination).await {
        Ok(report) => report,
        Err(error) => return Err(restore(&destination, &rollback, "batches", error)),
    };
    let video_jobs = match legacy_video_jobs::import(&source, &destination).await {
        Ok(report) => report,
        Err(error) => return Err(restore(&destination, &rollback, "video jobs", error)),
    };
    let session_leases = match legacy_session_leases::import(&source, &destination).await {
        Ok(report) => report,
        Err(error) => return Err(restore(&destination, &rollback, "session leases", error)),
    };
    let relay = match legacy_relay::import(&source, &destination).await {
        Ok(report) => report,
        Err(error) => return Err(restore(&destination, &rollback, "relay tokens", error)),
    };
    let memories = match legacy_memories::import(&source, &destination).await {
        Ok(report) => report,
        Err(error) => return Err(restore(&destination, &rollback, "memories", error)),
    };
    let a2a_tasks = match legacy_a2a::import(&source, &destination).await {
        Ok(report) => report,
        Err(error) => return Err(restore(&destination, &rollback, "A2A tasks", error)),
    };
    let cloud_agents =
        match crate::legacy_cloud_agents::import(&source, &destination, storage_key).await {
            Ok(report) => report,
            Err(error) => return Err(restore(&destination, &rollback, "cloud agents", error)),
        };
    let mcp = match legacy_mcp::import(&source, &destination).await {
        Ok(report) => report,
        Err(error) => {
            return Err(restore(
                &destination,
                &rollback,
                "MCP audit and CCR blocks",
                error,
            ))
        }
    };
    let plugins = match crate::legacy_plugins::import(&source, &destination).await {
        Ok(report) => report,
        Err(error) => return Err(restore(&destination, &rollback, "plugins", error)),
    };
    let (settings, radar) = match import_settings(&source, &destination, storage_key).await {
        Ok(report) => report,
        Err(error) => return Err(restore(&destination, &rollback, "settings", error)),
    };
    let prometheus = match legacy_prometheus::import(&source, &destination, storage_key).await {
        Ok(report) => report,
        Err(error) => {
            return Err(restore(
                &destination,
                &rollback,
                "Prometheus metrics",
                error,
            ))
        }
    };
    let usage_sinks = match legacy_usage_sinks::stage(&source, &destination, storage_key).await {
        Ok(report) => report,
        Err(error) => return Err(restore(&destination, &rollback, "usage sinks", error)),
    };
    let oidc = match legacy_oidc::stage(&source, &destination, storage_key).await {
        Ok(report) => report,
        Err(error) => return Err(restore(&destination, &rollback, "OIDC settings", error)),
    };
    let providers =
        match legacy_providers::stage_for_cutover(&source, &destination, storage_key).await {
            Ok(report) => report,
            Err(error) => return Err(restore(&destination, &rollback, "providers", error)),
        };
    let synced_models = match legacy_preflight::stage_synced_models(&source, &destination).await {
        Ok(report) => report,
        Err(error) => return Err(restore(&destination, &rollback, "synced models", error)),
    };
    let usage_archive = match legacy_archive::archive(&source, &destination).await {
        Ok(report) => report,
        Err(error) => return Err(restore(&destination, &rollback, "usage archive", error)),
    };

    reject_live_sidecars(&destination, "destination database")
        .map_err(|error| restore(&destination, &rollback, "final verification", &error))?;

    let mut report = CutoverReport {
        version: 5,
        source: source.to_string_lossy().into_owned(),
        destination: destination.to_string_lossy().into_owned(),
        rollback_copy: rollback.to_string_lossy().into_owned(),
        preflight,
        pricing,
        keys,
        provider_nodes,
        custom_models,
        model_aliases,
        fallback_chains,
        payload_rules,
        capability_overrides,
        webhooks,
        log_exports,
        radar,
        quota_pools,
        routing,
        tenant_users,
        cli_tokens,
        registered_keys,
        proxy_registry,
        skills,
        batches,
        video_jobs,
        session_leases,
        relay,
        memories,
        a2a_tasks,
        cloud_agents,
        mcp,
        plugins,
        settings,
        prometheus,
        usage_sinks,
        oidc,
        providers,
        synced_models,
        usage_archive,
        activation_required: true,
        follow_up: vec![
            "adopt staged OAuth providers with their provider-specific command",
            "import compatible-provider accounts by id to bind their reusable definitions",
            "migrate and verify legacy aliases and remaining model compatibility settings",
            "adopt and verify staged per-connection synced model inventories after provider migration",
            "adopt the archived legacy combos once their providers are adopted",
            "adopt the staged legacy usage sinks as usage exports",
            "adopt the staged legacy OIDC settings online (discovery and issuer check)",
            "adopt the staged Antigravity MITM aliases once the MITM proxy is ported",
            "adopt quota state with explicit reservation bounds",
            "verify providers, policies, counters and historical usage",
            "enable migrated providers and client keys only after verification",
        ],
    };
    if !report.providers.keyless_disabled.is_empty() {
        report.follow_up.push(
            "review provider destinations and connection grants before enabling keyless accounts",
        );
    }
    if !report.providers.keyless_review.is_empty() {
        report.follow_up.push(
            "review keyless provider conflicts and speech calls without an identifiable owner",
        );
    }
    Ok(report)
}
