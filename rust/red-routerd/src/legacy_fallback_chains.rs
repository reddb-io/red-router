//! Offline import of the legacy per-model fallback chains
//! (`domain_fallback_chains`: `model`, `chain` as JSON). Each stored chain is
//! validated as the legacy registration normalized it and written to the
//! native chains (`control_plane::fallback_chains`), which, like the legacy
//! ones, no request path reads.
use crate::control_plane::fallback_chains;
use sqlx::{sqlite::SqliteConnectOptions, Connection, SqliteConnection};
use std::path::Path;

#[derive(Debug, Default, serde::Serialize)]
pub struct FallbackChainImport {
    pub chains: usize,
}

pub async fn import(
    source: &Path,
    destination: &Path,
) -> Result<FallbackChainImport, &'static str> {
    let source = std::fs::canonicalize(source).map_err(|_| "legacy database does not exist")?;
    let destination =
        std::fs::canonicalize(destination).map_err(|_| "destination database does not exist")?;
    if source == destination {
        return Err("legacy and destination databases must be different files");
    }
    let mut input = SqliteConnection::connect_with(
        &SqliteConnectOptions::new().filename(source).read_only(true),
    )
    .await
    .map_err(|_| "cannot open legacy database read-only")?;
    let read = async {
        let present: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='domain_fallback_chains'",
        )
        .fetch_one(&mut input)
        .await
        .map_err(|_| "cannot inspect legacy fallback chains")?;
        if present == 0 {
            return Ok(Vec::new());
        }
        sqlx::query_as::<_, (Option<String>, Option<String>)>(
            "SELECT model, chain FROM domain_fallback_chains ORDER BY model",
        )
        .fetch_all(&mut input)
        .await
        .map_err(|_| "cannot read legacy fallback chains")
    }
    .await;
    let _ = input.close().await;
    let mut chains = Vec::new();
    for (model, chain) in read? {
        let model = fallback_chains::normalize_model(model.map(serde_json::Value::String).as_ref())
            .map_err(|_| "invalid legacy fallback chain model")?;
        let chain: serde_json::Value = serde_json::from_str(chain.as_deref().unwrap_or(""))
            .map_err(|_| "invalid legacy fallback chain")?;
        let chain = fallback_chains::normalize_chain(Some(&chain), true)
            .map_err(|_| "invalid legacy fallback chain")?;
        let document =
            serde_json::to_string(&chain).map_err(|_| "invalid legacy fallback chain")?;
        chains.push((model, document));
    }
    if chains.is_empty() {
        return Ok(FallbackChainImport::default());
    }
    let mut output =
        SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(destination))
            .await
            .map_err(|_| "cannot open destination database")?;
    let write = async {
        let mut transaction = output
            .begin()
            .await
            .map_err(|_| "cannot start fallback chain import")?;
        sqlx::query(fallback_chains::CREATE)
            .execute(&mut *transaction)
            .await
            .map_err(|_| "cannot initialize fallback chains")?;
        for (model, document) in &chains {
            sqlx::query("INSERT INTO redrouter_fallback_chains (model, chain_json) VALUES (?, ?)")
                .bind(model)
                .bind(document)
                .execute(&mut *transaction)
                .await
                .map_err(|_| "duplicate or existing fallback chain")?;
        }
        transaction
            .commit()
            .await
            .map_err(|_| "cannot commit fallback chains")
    }
    .await;
    let _ = output.close().await;
    write?;
    Ok(FallbackChainImport {
        chains: chains.len(),
    })
}
