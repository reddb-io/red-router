//! Connectionless providers with an existing native transport. This runs
//! inside the cutover transactions only. Never enable an account, copy an
//! upstream URL from history, or widen any client's connection allowlist.
use super::{KeylessReview, ProviderStage};
use crate::speech_providers::{self, EDGE_TTS, GTTS};
use sha2::{Digest, Sha256};
use sqlx::SqliteConnection;
use std::collections::BTreeSet;

const UNCLOSEAI: &str = "uncloseai";

/// Legacy enabledProviders.ts resolves aliases, trims and deduplicates.
/// Refuse unsupported entries even in a mixed list: a provider with its
/// own executor cannot safely become a generic, anonymous Chat account.
pub(crate) fn uncloseai_opt_in(raw: &str) -> Result<bool, &'static str> {
    let providers = serde_json::from_str::<Vec<String>>(raw)
        .map_err(|_| "invalid legacy enabledNoAuthProviders list")?;
    if providers
        .iter()
        .any(|id| !matches!(id.trim(), UNCLOSEAI | "unc"))
    {
        return Err("legacy enabledNoAuthProviders includes an unsupported anonymous transport");
    }
    Ok(!providers.is_empty())
}

/// The legacy audio route logs successful anonymous speech to call_logs.
/// Join only by the key id. Never reassign a deleted key's traffic to red.
async fn speech_accounts(
    source: &mut SqliteConnection,
    review: &mut KeylessReview,
) -> Result<BTreeSet<(String, String)>, &'static str> {
    let columns: Vec<String> =
        sqlx::query_scalar("SELECT name FROM pragma_table_info('call_logs')")
            .fetch_all(&mut *source)
            .await
            .map_err(|_| "cannot inspect legacy speech history")?;
    if !["method", "path", "status", "provider", "api_key_id"]
        .iter()
        .all(|required| columns.iter().any(|name| name == *required))
    {
        return Ok(BTreeSet::new());
    }
    let rows: Vec<(Option<String>, String, i64)> = sqlx::query_as(
        "SELECT CASE WHEN l.api_key_id IS NULL THEN 'red' ELSE k.tenant_id END,
                CASE l.provider WHEN 'google-tts' THEN 'gtts' ELSE l.provider END,
                COUNT(*)
         FROM call_logs l LEFT JOIN api_keys k ON k.id = l.api_key_id
         WHERE l.method = 'POST' AND l.path = '/v1/audio/speech' AND l.status = 200
           AND l.provider IN ('gtts', 'google-tts', 'edge-tts')
         GROUP BY 1, 2
         LIMIT 10001",
    )
    .fetch_all(source)
    .await
    .map_err(|_| "cannot read legacy speech history")?;
    if rows.len() > 10_000 {
        return Err("too many legacy speech accounts");
    }
    let mut accounts = BTreeSet::new();
    for (tenant, provider, calls) in rows {
        match tenant {
            Some(tenant) => {
                accounts.insert((tenant, provider));
            }
            None => review.unassigned_speech_calls += calls,
        }
    }
    Ok(accounts)
}

pub(super) async fn materialize(
    source: &mut SqliteConnection,
    target: &mut SqliteConnection,
    provider_columns: &[String],
    storage_key: &str,
    report: &mut ProviderStage,
) -> Result<(), &'static str> {
    let mut accounts = speech_accounts(source, &mut report.keyless_review).await?;
    let settings: Vec<String> = sqlx::query_scalar(
        "SELECT value FROM key_value WHERE namespace='settings'
         AND key='enabledNoAuthProviders' AND value IS NOT NULL LIMIT 2",
    )
    .fetch_all(&mut *source)
    .await
    .map_err(|_| "cannot read legacy anonymous provider settings")?;
    if settings.len() > 1 {
        return Err("ambiguous legacy enabledNoAuthProviders list");
    }
    // The global opt-in is not a grant to every tenant on the destination.
    if settings
        .first()
        .map(|raw| uncloseai_opt_in(raw))
        .transpose()?
        == Some(true)
    {
        accounts.insert(("red".to_owned(), UNCLOSEAI.to_owned()));
    }

    for (tenant, provider) in accounts {
        let (url, protocol, alias) = match provider.as_str() {
            GTTS | EDGE_TTS => (
                speech_providers::tts_url(&provider).ok_or("missing native speech endpoint")?,
                "openai-speech",
                if provider == GTTS {
                    "google-tts"
                } else {
                    EDGE_TTS
                },
            ),
            // open-sse/config/providers/registry/uncloseai/index.ts:
            // executor=default, format=openai, authType=optional.
            UNCLOSEAI => (
                "https://hermes.ai.unturf.com/v1/chat/completions",
                "openai",
                "unc",
            ),
            _ => return Err("unsupported legacy keyless provider"),
        };
        if provider_columns.iter().any(|column| column == "provider") {
            // Even a disabled or proxy-bound connection must be reviewed,
            // never bypassed with a new direct one.
            let tenant_column = provider_columns.iter().any(|column| column == "tenant_id");
            let query = if tenant_column {
                "SELECT EXISTS(SELECT 1 FROM provider_connections WHERE provider IN (?,?)
                 AND (tenant_id IS NULL OR tenant_id=?))"
            } else {
                "SELECT EXISTS(SELECT 1 FROM provider_connections WHERE provider IN (?,?))"
            };
            let mut query = sqlx::query_scalar(query).bind(&provider).bind(alias);
            if tenant_column {
                query = query.bind(&tenant);
            }
            let exists: i64 = query
                .fetch_one(&mut *source)
                .await
                .map_err(|_| "cannot check legacy keyless providers")?;
            if exists != 0 {
                report.keyless_review.skipped_source += 1;
                continue;
            }
        }
        let exists: i64 = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM redrouter_control_providers p
             LEFT JOIN redrouter_control_provider_ownership o ON o.provider_id=p.id
             WHERE p.provider IN (?,?) AND COALESCE(o.tenant_id, 'red')=?)",
        )
        .bind(&provider)
        .bind(alias)
        .bind(&tenant)
        .fetch_one(&mut *target)
        .await
        .map_err(|_| "cannot check destination keyless providers")?;
        if exists != 0 {
            report.keyless_review.skipped_destination += 1;
            continue;
        }
        let tenant_exists: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM redrouter_control_tenants WHERE id=? AND enabled=1",
        )
        .bind(&tenant)
        .fetch_one(&mut *target)
        .await
        .map_err(|_| "cannot inspect keyless provider tenant")?;
        if tenant_exists != 1 {
            return Err("legacy keyless provider tenant is unavailable");
        }
        let suffix = hex::encode(Sha256::digest(tenant.as_bytes()));
        let id = format!("legacy-keyless-{provider}-{}", &suffix[..24]);
        let collision: i64 = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM redrouter_legacy_provider_records WHERE provider_id=?)",
        )
        .bind(&id)
        .fetch_one(&mut *target)
        .await
        .map_err(|_| "cannot check staged keyless account identifier")?;
        if collision != 0 {
            return Err("legacy keyless account identifier is already reserved");
        }
        let encrypted = crate::control_plane::encrypt("", &id, storage_key)?;
        sqlx::query(
            "INSERT INTO redrouter_control_providers
             (id,provider,upstream_url,credential_ciphertext,enabled,revision) VALUES (?,?,?,?,0,1)",
        )
        .bind(&id)
        .bind(&provider)
        .bind(url)
        .bind(encrypted)
        .execute(&mut *target)
        .await
        .map_err(|_| "cannot write disabled keyless account")?;
        sqlx::query(
            "INSERT INTO redrouter_control_provider_ownership
             (provider_id,tenant_id,revision) VALUES (?,?,1)",
        )
        .bind(&id)
        .bind(&tenant)
        .execute(&mut *target)
        .await
        .map_err(|_| "cannot write keyless provider ownership")?;
        let record = format!("{id}:1");
        sqlx::query(
            "INSERT INTO redrouter_control_provider_auth
             (record_id,provider_id,auth_scheme,label,account_email,expires_at_unix,revision)
             VALUES (?,?,'none',?,'',0,1)",
        )
        .bind(&record)
        .bind(&id)
        .bind(format!("{provider} (legacy keyless)"))
        .execute(&mut *target)
        .await
        .map_err(|_| "cannot write keyless provider authentication")?;
        sqlx::query(
            "INSERT INTO redrouter_control_provider_protocols
             (record_id,provider_id,protocol,revision) VALUES (?,?,?,1)",
        )
        .bind(record)
        .bind(&id)
        .bind(protocol)
        .execute(&mut *target)
        .await
        .map_err(|_| "cannot write keyless provider protocol")?;
        report.keyless_disabled.push(id);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::legacy_settings::{classify, SettingClass};
    use sqlx::Connection;

    #[test]
    fn keyless_settings_require_an_explicit_supported_transport() {
        let setting = "enabledNoAuthProviders";
        assert_eq!(classify(setting, "[]"), SettingClass::AtDefault);
        assert_eq!(
            classify(setting, r#"[" unc ", "uncloseai", "unc"]"#),
            SettingClass::Consumed {
                importer: "legacy_providers"
            }
        );
        for raw in [
            r#"["unc", "devin-cli-agentic"]"#,
            r#"["opencode-go"]"#,
            r#"["gtts"]"#,
            r#"["openai"]"#,
            r#"["unc", null]"#,
            r#""unc""#,
        ] {
            assert!(matches!(
                classify(setting, raw),
                SettingClass::Refused { .. }
            ));
        }
    }

    #[tokio::test]
    async fn keyless_accounts_never_override_explicit_source_or_destination_connections() {
        let mut source = SqliteConnection::connect("sqlite::memory:").await.unwrap();
        let mut target = SqliteConnection::connect("sqlite::memory:").await.unwrap();
        sqlx::raw_sql(
            "CREATE TABLE api_keys(id TEXT PRIMARY KEY, tenant_id TEXT);
             CREATE TABLE call_logs(method TEXT,path TEXT,status INTEGER,provider TEXT,api_key_id TEXT);
             INSERT INTO call_logs VALUES ('POST','/v1/audio/speech',200,'gtts',NULL);
             CREATE TABLE provider_connections(provider TEXT,tenant_id TEXT,is_active INTEGER);
             INSERT INTO provider_connections VALUES ('google-tts','red',0);
             CREATE TABLE key_value(namespace TEXT,key TEXT,value TEXT);
             INSERT INTO key_value VALUES ('settings','enabledNoAuthProviders','[\"unc\"]');",
        )
        .execute(&mut source)
        .await
        .unwrap();
        sqlx::raw_sql(
            "CREATE TABLE redrouter_control_providers(id TEXT,provider TEXT,enabled INTEGER);
             INSERT INTO redrouter_control_providers VALUES ('existing','uncloseai',0);
             CREATE TABLE redrouter_control_provider_ownership(provider_id TEXT,tenant_id TEXT);
             INSERT INTO redrouter_control_provider_ownership VALUES ('existing','red');",
        )
        .execute(&mut target)
        .await
        .unwrap();
        let mut report = ProviderStage::default();
        materialize(
            &mut source,
            &mut target,
            &["provider".to_owned(), "tenant_id".to_owned()],
            "test-only-storage-key",
            &mut report,
        )
        .await
        .unwrap();
        assert!(report.keyless_disabled.is_empty());
        assert_eq!(report.keyless_review.skipped_source, 1);
        assert_eq!(report.keyless_review.skipped_destination, 1);
    }

    #[tokio::test]
    async fn keyless_speech_uses_successful_route_logs_with_known_ownership_only() {
        let mut source = SqliteConnection::connect("sqlite::memory:").await.unwrap();
        let mut review = KeylessReview::default();
        assert!(speech_accounts(&mut source, &mut review)
            .await
            .unwrap()
            .is_empty());
        sqlx::raw_sql(
            "CREATE TABLE api_keys(id TEXT PRIMARY KEY, tenant_id TEXT);
             INSERT INTO api_keys VALUES ('k', 'blue');
             CREATE TABLE call_logs(method TEXT,path TEXT,status INTEGER,provider TEXT,api_key_id TEXT);
             INSERT INTO call_logs VALUES
               ('POST','/v1/audio/speech',200,'google-tts',NULL),
               ('POST','/v1/audio/speech',200,'gtts',NULL),
               ('POST','/v1/audio/speech',200,'edge-tts','k'),
               ('POST','/v1/audio/speech',200,'edge-tts','deleted'),
               ('POST','/v1/audio/speech',429,'edge-tts',NULL),
               ('GET','/v1/audio/speech',200,'edge-tts',NULL),
               ('POST','/v1/chat/completions',200,'gtts','k'),
               ('POST','/v1/audio/speech',200,'local-device',NULL);",
        )
        .execute(&mut source)
        .await
        .unwrap();
        assert_eq!(
            speech_accounts(&mut source, &mut review).await.unwrap(),
            BTreeSet::from([
                ("red".to_owned(), GTTS.to_owned()),
                ("blue".to_owned(), EDGE_TTS.to_owned()),
            ])
        );
        assert_eq!(review.unassigned_speech_calls, 1);
    }
}
