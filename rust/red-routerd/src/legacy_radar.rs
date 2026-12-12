//! Transfer operator-owned Radar settings, never cached payloads or signatures.
//! One read-only SQLite snapshot, validated before opening the destination
//! transaction. Runtime persistence always uses the configured database.
use crate::control_plane::mcp_server::{
    encrypt_radar_supporter_key, imported_radar_row, valid_radar_supporter_key,
};
use crate::storage::Database;
use crate::usage_store::{transaction, Query};
use serde_json::{json, Map, Value};
use sqlx::{sqlite::SqliteConnectOptions, Connection, SqliteConnection};
use std::path::Path;
use zeroize::Zeroizing;

const INVALID: &str = "invalid legacy Radar settings";
const INVALID_LOCAL: &str = "invalid legacy Radar model state";
const CONFLICT: &str = "destination already has Radar data";
const SCOPE: &str = "redrouter:radar";
type Result<T> = std::result::Result<T, &'static str>;

#[derive(Debug, Default, serde::Serialize)]
pub struct RadarImport {
    pub settings_imported: bool,
    pub supporter_key_imported: bool,
    pub local_overrides: usize,
    pub tombstones: usize,
}

#[derive(Default)]
struct Snapshot {
    settings: Option<Value>,
    rows: Map<String, Value>,
    report: RadarImport,
}

fn flag(value: i64) -> Result<bool> {
    match value {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(INVALID),
    }
}

async fn exists(input: &mut SqliteConnection, table: &str) -> Result<bool> {
    let count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name=?")
            .bind(table)
            .fetch_one(input)
            .await
            .map_err(|_| "cannot inspect legacy Radar tables")?;
    Ok(count == 1)
}

async fn read(source: &Path, legacy_secret: &str, secret: &str) -> Result<Snapshot> {
    let mut db = SqliteConnection::connect_with(
        &SqliteConnectOptions::new().filename(source).read_only(true),
    )
    .await
    .map_err(|_| "cannot open legacy database read-only")?;
    sqlx::query("PRAGMA trusted_schema=OFF")
        .execute(&mut db)
        .await
        .map_err(|_| "cannot protect Radar import")?;
    let mut input = db
        .begin()
        .await
        .map_err(|_| "cannot read legacy Radar snapshot")?;
    let mut data = Snapshot::default();
    if exists(&mut input, "radar_settings").await? {
        let rows: Vec<(i64, i64, Option<String>)> =
            sqlx::query_as("SELECT id,opt_in,supporter_key_encrypted FROM radar_settings LIMIT 2")
                .fetch_all(&mut *input)
                .await
                .map_err(|_| INVALID)?;
        if rows.len() > 1 {
            return Err(INVALID);
        }
        for (id, opt, stored) in rows {
            if id != 1 {
                return Err(INVALID);
            }
            let opt_in = flag(opt)?;
            // A blank installation has a seeded row. Do not claim an active
            // destination or manufacture consent from that default.
            if !opt_in && stored.is_none() {
                continue;
            }
            let supporter = stored
                .map(|value| -> Result<_> {
                    let encoded = Zeroizing::new(value);
                    let key = crate::product::decrypt(&encoded, Some(legacy_secret))
                        .map_err(|_| "cannot decrypt legacy Radar supporter key")?;
                    if !valid_radar_supporter_key(&key) {
                        return Err("invalid legacy Radar supporter key");
                    }
                    encrypt_radar_supporter_key(&key, secret)
                })
                .transpose()?;
            data.report.settings_imported = true;
            data.report.supporter_key_imported = supporter.is_some();
            data.settings = Some(json!({"opt_in":opt_in, "supporter":supporter,"generation":1}));
        }
    }
    if exists(&mut input, "radar_local_model_state").await? {
        type Row = (String, String, Option<String>, Option<i64>, i64, String);
        let rows:Vec<Row>=sqlx::query_as("SELECT provider,model_id,display_name,enabled,tombstoned,updated_at FROM radar_local_model_state")
            .fetch_all(&mut *input).await.map_err(|_|INVALID_LOCAL)?;
        for (provider, model, name, enabled, tombstone, time) in rows {
            let enabled = enabled.map(flag).transpose().map_err(|_| INVALID_LOCAL)?;
            let hidden = flag(tombstone).map_err(|_| INVALID_LOCAL)?;
            let (key, row) =
                imported_radar_row(&provider, &model, name.as_deref(), enabled, hidden, &time)?;
            if name.is_none() && enabled.is_none() && !hidden {
                continue;
            }
            if data.rows.insert(key, row).is_some() {
                return Err("duplicate legacy Radar model");
            }
            data.report.local_overrides += usize::from(name.is_some() || enabled.is_some());
            data.report.tombstones += usize::from(hidden);
        }
    }
    input
        .commit()
        .await
        .map_err(|_| "cannot close legacy Radar snapshot")?;
    db.close()
        .await
        .map_err(|_| "cannot close legacy Radar database")?;
    Ok(data)
}

pub async fn import(
    source: &Path,
    destination: &Database,
    storage_key: &str,
) -> Result<RadarImport> {
    import_with_keys(source, destination, storage_key, storage_key).await
}

pub async fn import_with_keys(
    source: &Path,
    destination: &Database,
    legacy_key: &str,
    storage_key: &str,
) -> Result<RadarImport> {
    if storage_key.trim().is_empty() {
        return Err("STORAGE_ENCRYPTION_KEY is required");
    }
    let Snapshot {
        settings,
        rows,
        report,
    } = read(source, legacy_key, storage_key).await?;
    if settings.is_none() && rows.is_empty() {
        return Ok(report);
    }
    let local = (!rows.is_empty()).then_some(Value::Object(rows));
    transaction!(destination, SCOPE, async |db| {
        // A populated destination may belong to a different operator. Do
        // not attach old credentials to its cache or overwrite its changes.
        if Query::new("SELECT record_key FROM redrouter_radar LIMIT 1")
            .fetch_optional(db)
            .await?
            .is_some()
        {
            return Err(CONFLICT);
        }
        for (id, value) in [("settings", settings), ("local", local)] {
            if let Some(value) = value {
                Query::new("INSERT INTO redrouter_radar (record_key,content_json) VALUES ($1,$2)")
                    .bind(id)
                    .bind(value.to_string())
                    .execute(db)
                    .await?;
            }
        }
        Ok(report)
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{storage::Backend, usage_store::Session};
    use aes_gcm::{
        aead::{consts::U16, Aead, KeyInit},
        aes::Aes256,
        AesGcm, Nonce,
    };

    const OLD: &str = "legacy-radar-migration-test-key-original";
    const NEW: &str = "target-radar-migration-test-key-rotated";
    const TOKEN: &str = "omr_0123456789abcdef0123456789abcdef01234567";

    fn legacy_ciphertext() -> String {
        let mut key = [0; 32];
        let params = scrypt::Params::new(14, 8, 1, 32).unwrap();
        scrypt::scrypt(
            OLD.as_bytes(),
            b"omniroute-field-encryption-v1",
            &params,
            &mut key,
        )
        .unwrap();
        let cipher = AesGcm::<Aes256, U16>::new_from_slice(&key).unwrap();
        let iv = Nonce::<U16>::from_slice(&[7u8; 16]);
        let data = cipher.encrypt(iv, TOKEN.as_bytes()).unwrap();
        let (body, tag) = data.split_at(data.len() - 16);
        format!(
            "enc:v1:{}:{}:{}",
            hex::encode(iv),
            hex::encode(body),
            hex::encode(tag)
        )
    }

    async fn contents(db: &Database) -> Value {
        let mut session = Session::read(db).await.unwrap();
        let mut records = Map::new();
        for row in Query::new("SELECT record_key,content_json FROM redrouter_radar")
            .fetch_all(&mut session)
            .await
            .unwrap()
        {
            let body: String = row.get("content_json").unwrap();
            assert!(!body.contains(TOKEN));
            records.insert(
                row.get("record_key").unwrap(),
                serde_json::from_str(&body).unwrap(),
            );
        }
        Value::Object(records)
    }

    async fn exercise(backend: Backend, url: &str) {
        let temp = tempfile::TempDir::new().unwrap();
        let path = temp.path().join("legacy.sqlite");
        let mut input = SqliteConnection::connect_with(
            &SqliteConnectOptions::new()
                .filename(&path)
                .create_if_missing(true),
        )
        .await
        .unwrap();
        for migration in [
            include_str!("../../../src/lib/db/migrations/136_radar_cache_settings.sql"),
            include_str!("../../../src/lib/db/migrations/153_radar_local_model_state.sql"),
        ] {
            sqlx::raw_sql(migration).execute(&mut input).await.unwrap();
        }
        sqlx::query("INSERT INTO radar_feed_cache(id,payload) VALUES(1,'untrusted')")
            .execute(&mut input)
            .await
            .unwrap();
        let db = Database::connect(backend, url).await.unwrap();
        assert!(!import(&path, &db, NEW).await.unwrap().settings_imported);
        assert_eq!(contents(&db).await, json!({}));
        sqlx::query("UPDATE radar_settings SET opt_in=1, supporter_key_encrypted=?")
            .bind(TOKEN)
            .execute(&mut input)
            .await
            .unwrap();
        sqlx::query("INSERT INTO radar_local_model_state(provider,model_id,display_name,enabled,tombstoned) VALUES('acme','a','Custom',0,0),('acme','b',NULL,NULL,1),('acme',' a ',NULL,1,0)")
            .execute(&mut input).await.unwrap();
        assert_eq!(
            import(&path, &db, NEW).await.unwrap_err(),
            "duplicate legacy Radar model"
        );
        assert_eq!(contents(&db).await, json!({}));
        sqlx::query("DELETE FROM radar_local_model_state WHERE model_id=' a '")
            .execute(&mut input)
            .await
            .unwrap();
        let stored = legacy_ciphertext();
        sqlx::query("UPDATE radar_settings SET supporter_key_encrypted=?")
            .bind(&stored)
            .execute(&mut input)
            .await
            .unwrap();
        assert_eq!(
            import(&path, &db, NEW).await.unwrap_err(),
            "cannot decrypt legacy Radar supporter key"
        );
        assert_eq!(contents(&db).await, json!({}));
        let report = import_with_keys(&path, &db, OLD, NEW).await.unwrap();
        assert!(report.settings_imported && report.supporter_key_imported);
        assert_eq!((report.local_overrides, report.tombstones), (1, 1));
        assert!(!serde_json::to_string(&report).unwrap().contains(TOKEN));
        db.close().await.unwrap();

        let db = Database::connect(backend, url).await.unwrap();
        let rows = contents(&db).await;
        assert_eq!(rows.as_object().unwrap().len(), 2);
        assert_eq!(rows["settings"]["opt_in"], true);
        let encrypted = rows["settings"]["supporter"].as_str().unwrap();
        assert!(encrypted != stored);
        let decrypted =
            crate::control_plane::decrypt(encrypted, "redrouter:radar:supporter", NEW).unwrap();
        assert!(decrypted.as_str() == TOKEN);
        assert_eq!(rows["local"]["acme:a"]["enabled"], false);
        assert_eq!(rows["local"]["acme:a"]["displayName"], "Custom");
        assert_eq!(rows["local"]["acme:b"]["tombstoned"], true);
        let original: String =
            sqlx::query_scalar("SELECT supporter_key_encrypted FROM radar_settings")
                .fetch_one(&mut input)
                .await
                .unwrap();
        assert!(original == stored);
        sqlx::query("UPDATE radar_settings SET supporter_key_encrypted=NULL")
            .execute(&mut input)
            .await
            .unwrap();
        assert_eq!(import(&path, &db, NEW).await.unwrap_err(), CONFLICT);
        assert!(contents(&db).await == rows);
        db.close().await.unwrap();
        input.close().await.unwrap();
    }

    #[tokio::test]
    async fn sqlite_radar_import() {
        let temp = tempfile::TempDir::new().unwrap();
        let path = reqwest::Url::from_file_path(temp.path().join("router.sqlite")).unwrap();
        let url = format!("{}?mode=rwc", path.as_str().replacen("file:", "sqlite:", 1));
        exercise(Backend::Sqlite, &url).await;
    }

    #[tokio::test]
    #[ignore = "requires a disposable PostgreSQL or RedDB server"]
    async fn remote_radar_import() {
        assert_eq!(
            std::env::var("RED_ROUTER_TEST_DISPOSABLE").as_deref(),
            Ok("1")
        );
        match (
            std::env::var("RED_ROUTER_TEST_POSTGRES_URL"),
            std::env::var("RED_ROUTER_TEST_REDDB_URL"),
        ) {
            (Ok(url), Err(_)) => exercise(Backend::Postgres, &url).await,
            (Err(_), Ok(url)) => exercise(Backend::ReddbRemote, &url).await,
            _ => panic!("set exactly one disposable database URL"),
        }
    }
}
