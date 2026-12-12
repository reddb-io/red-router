//! Durable delivery outbox of the managed usage exports, after the legacy
//! `src/lib/usageSinks/engine.ts` and the outbox half of
//! `src/lib/db/usageSinks.ts`.
//!
//! A relay tick commits the deliveries of the next ledger page and advances
//! the export cursor in one transaction (legacy `commitUsageBatch`), so a
//! failing destination no longer holds the cursor back. Due deliveries are
//! then claimed with a lease (`claimUsageDelivery`), sent, and finished with
//! the legacy retry schedule (`finishAttempt`): a retryable failure waits
//! `BACKOFF_SECONDS[attempt - 1]`, and a permanent failure or the ninth
//! failed attempt marks the delivery dead. Delivered and dead rows stay until
//! their export is deleted, as in the legacy store.

use crate::{
    storage::Database,
    usage_store::{transaction, Dialect, Query, Session},
};
use serde::Serialize;
use std::collections::HashMap;

pub(crate) const CREATE: &str = "CREATE TABLE IF NOT EXISTS redrouter_usage_export_deliveries (export_id TEXT NOT NULL, id TEXT NOT NULL, payload TEXT NOT NULL, status TEXT NOT NULL, attempts BIGINT NOT NULL, next_attempt_at_unix_ms BIGINT, lease_until_unix_ms BIGINT, last_error TEXT, delivered_at_unix_ms BIGINT, created_at_unix_ms BIGINT NOT NULL, PRIMARY KEY (export_id, id))";
// RedDB has inline primary keys. Keep the external event ID stable and encode
// its export namespace in a separate, unambiguous internal key.
pub(crate) const CREATE_REDDB: &str = "CREATE TABLE IF NOT EXISTS redrouter_usage_export_deliveries (delivery_key TEXT PRIMARY KEY, export_id TEXT NOT NULL, id TEXT NOT NULL, payload TEXT NOT NULL, status TEXT NOT NULL, attempts BIGINT NOT NULL, next_attempt_at_unix_ms BIGINT, lease_until_unix_ms BIGINT, last_error TEXT, delivered_at_unix_ms BIGINT, created_at_unix_ms BIGINT NOT NULL)";
pub(crate) const CREATE_DUE_INDEX: &str = "CREATE INDEX IF NOT EXISTS redrouter_usage_export_deliveries_due ON redrouter_usage_export_deliveries (export_id, status, next_attempt_at_unix_ms)";

/// Legacy `BACKOFF_SECONDS`.
pub(crate) const BACKOFF_SECONDS: [i64; 8] = [30, 120, 600, 1_800, 3_600, 7_200, 14_400, 28_800];
/// Legacy `LEASE_MS` of one delivery attempt.
const LEASE_MS: i64 = 30_000;
/// Legacy `dispatchUsageDeliveries` page.
const DISPATCH_LIMIT: i64 = 100;

/// Failures that cannot succeed on a retry: the legacy `permanentFailure`
/// cases and the Standard Webhooks 410 "stop sending".
fn permanent(error: &str) -> bool {
    matches!(
        error,
        "usage webhook endpoint is gone"
            | "usage webhook payload is too large"
            | "RedDB usage payload is too large"
            | "SQS usage payload is too large"
            | "invalid Kafka delivery ID"
            | "invalid Kafka usage payload"
    )
}

/// The state an attempt leaves a delivery in (legacy `finishAttempt`).
/// `attempts` counts this attempt.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Finish {
    Delivered,
    Retry { next_attempt_at_unix_ms: i64 },
    Dead,
}

pub(crate) fn finish(attempts: i64, outcome: Result<(), &str>, now_unix_ms: i64) -> Finish {
    let Err(error) = outcome else {
        return Finish::Delivered;
    };
    let wait = usize::try_from(attempts - 1)
        .ok()
        .and_then(|index| BACKOFF_SECONDS.get(index));
    match wait {
        Some(seconds) if !permanent(error) => Finish::Retry {
            next_attempt_at_unix_ms: now_unix_ms.saturating_add(seconds * 1_000),
        },
        _ => Finish::Dead,
    }
}

/// One delivery to commit: its stable id (the receiver dedupes on it) and
/// the exact body the transport sends.
pub(crate) struct NewDelivery {
    pub(crate) id: String,
    pub(crate) payload: String,
}

/// Legacy `commitUsageBatch`: store the deliveries (an id already stored is
/// kept) and move the export cursor past the page in one transaction, only
/// while this worker still holds the export lease.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn commit(
    database: &Database,
    export_id: &str,
    sink_id: &str,
    owner: &str,
    cursor_created_at_unix_ms: i64,
    cursor_event_id: &str,
    deliveries: &[NewDelivery],
    now_unix_ms: i64,
) -> Result<(), &'static str> {
    transaction!(database, &crate::storage::audit_sink_scope(sink_id), async |db| {
        for delivery in deliveries {
            let query = if db.dialect() == Dialect::Red {
                Query::new("INSERT INTO redrouter_usage_export_deliveries (export_id, id, payload, status, attempts, next_attempt_at_unix_ms, created_at_unix_ms, delivery_key) VALUES ($1, $2, $3, 'pending', 0, $4, $4, $5) ON CONFLICT (delivery_key) DO NOTHING")
            } else {
                Query::new("INSERT INTO redrouter_usage_export_deliveries (export_id, id, payload, status, attempts, next_attempt_at_unix_ms, created_at_unix_ms) VALUES ($1, $2, $3, 'pending', 0, $4, $4) ON CONFLICT (export_id, id) DO NOTHING")
            };
            let query = query.bind(export_id).bind(&delivery.id).bind(&delivery.payload).bind(now_unix_ms);
            let query = if db.dialect() == Dialect::Red {
                query.bind(format!("{}:{export_id}{}", export_id.len(), delivery.id))
            } else {
                query
            };
            query.execute(db).await.map_err(|_| "cannot commit usage deliveries")?;
        }
        crate::storage::advance_sink_cursor(db, sink_id, owner, cursor_created_at_unix_ms, cursor_event_id, now_unix_ms).await
    }).await
}

pub(crate) struct DueDelivery {
    pub(crate) id: String,
    pub(crate) payload: String,
}

/// Legacy `listDueUsageDeliveries` for one export: pending deliveries whose
/// wait is over, and claimed ones whose lease expired, oldest first.
pub(crate) async fn due(
    database: &Database,
    export_id: &str,
    now_unix_ms: i64,
) -> Result<Vec<DueDelivery>, &'static str> {
    let mut db = Session::read(database).await?;
    let rows = Query::new("SELECT id, payload FROM redrouter_usage_export_deliveries WHERE export_id = $1 AND ((status = 'pending' AND next_attempt_at_unix_ms <= $2) OR (status = 'sending' AND lease_until_unix_ms <= $2)) ORDER BY created_at_unix_ms ASC, id ASC LIMIT $3")
        .bind(export_id)
        .bind(now_unix_ms)
        .bind(DISPATCH_LIMIT)
        .fetch_all(&mut db)
        .await?;
    rows.iter()
        .map(|row| {
            Ok(DueDelivery {
                id: row.get("id")?,
                payload: row.get("payload")?,
            })
        })
        .collect()
}

/// Legacy `claimUsageDelivery`: take the delivery for one attempt. Returns
/// the attempt count including this one, or none when it is not due anymore.
async fn claim(
    database: &Database,
    export_id: &str,
    id: &str,
    now_unix_ms: i64,
    lease_until_unix_ms: i64,
) -> Result<Option<i64>, &'static str> {
    transaction!(database, &crate::storage::audit_sink_scope(&managed_sink_id(export_id)), async |db| {
        let claimed = Query::new("UPDATE redrouter_usage_export_deliveries SET status = 'sending', lease_until_unix_ms = $3, attempts = attempts + 1 WHERE export_id = $1 AND id = $2 AND ((status = 'pending' AND next_attempt_at_unix_ms <= $4) OR (status = 'sending' AND lease_until_unix_ms <= $4))")
            .bind(export_id)
            .bind(id)
            .bind(lease_until_unix_ms)
            .bind(now_unix_ms)
            .execute(db)
            .await?;
        if claimed != 1 {
            return Ok(None);
        }
        let row = Query::new("SELECT attempts FROM redrouter_usage_export_deliveries WHERE export_id = $1 AND id = $2")
            .bind(export_id)
            .bind(id)
            .fetch_one(db)
            .await?;
        Ok(Some(row.get("attempts")?))
    }).await
}

/// Legacy `finishUsageDelivery`, only while this attempt still holds the lease.
async fn record(
    database: &Database,
    export_id: &str,
    id: &str,
    lease_until_unix_ms: i64,
    state: &Finish,
    error: Option<&str>,
    now_unix_ms: i64,
) -> Result<(), &'static str> {
    let (status, next_attempt, delivered_at) = match state {
        Finish::Delivered => ("delivered", None, Some(now_unix_ms)),
        Finish::Retry {
            next_attempt_at_unix_ms,
        } => ("pending", Some(*next_attempt_at_unix_ms), None),
        Finish::Dead => ("dead", None, None),
    };
    let mut db = Session::read(database).await?;
    Query::new("UPDATE redrouter_usage_export_deliveries SET status = $4, next_attempt_at_unix_ms = $5, lease_until_unix_ms = NULL, last_error = $6, delivered_at_unix_ms = $7 WHERE export_id = $1 AND id = $2 AND status = 'sending' AND lease_until_unix_ms = $3")
        .bind(export_id)
        .bind(id)
        .bind(lease_until_unix_ms)
        .bind(status)
        .bind(next_attempt)
        .bind(error)
        .bind(delivered_at)
        .execute(&mut db)
        .await
        .map(|_| ())
        .map_err(|_| "cannot record usage delivery")
}

/// Legacy `dispatchUsageDeliveries` for one export: attempt every due
/// delivery once with `send`. Returns the number of attempts made.
pub(crate) async fn dispatch<F, Fut>(
    database: &Database,
    export_id: &str,
    now_unix_ms: i64,
    send: F,
) -> Result<usize, &'static str>
where
    F: Fn(String, String) -> Fut,
    Fut: std::future::Future<Output = Result<(), &'static str>>,
{
    let mut attempted = 0;
    for delivery in due(database, export_id, now_unix_ms).await? {
        if attempt(database, export_id, delivery, now_unix_ms, &send)
            .await?
            .is_some()
        {
            attempted += 1;
        }
    }
    Ok(attempted)
}

/// Legacy `attemptDelivery`: claim, send and finish one delivery. None when
/// another worker holds it.
async fn attempt<F, Fut>(
    database: &Database,
    export_id: &str,
    delivery: DueDelivery,
    now_unix_ms: i64,
    send: &F,
) -> Result<Option<Result<(), &'static str>>, &'static str>
where
    F: Fn(String, String) -> Fut,
    Fut: std::future::Future<Output = Result<(), &'static str>>,
{
    let lease_until = now_unix_ms.saturating_add(LEASE_MS);
    let Some(attempts) = claim(database, export_id, &delivery.id, now_unix_ms, lease_until).await?
    else {
        return Ok(None);
    };
    let outcome = send(delivery.id.clone(), delivery.payload).await;
    let state = finish(attempts, outcome, now_unix_ms);
    record(
        database,
        export_id,
        &delivery.id,
        lease_until,
        &state,
        outcome.err(),
        now_unix_ms,
    )
    .await?;
    Ok(Some(outcome))
}

/// The outcome of an operator retry (legacy `ManualRetryOutcome`).
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Retry {
    NotFound,
    Delivered,
    InFlight,
    Attempted(Result<(), &'static str>),
}

/// Legacy `retryUsageDelivery`: make a pending or dead delivery due now (a
/// dead one gets a fresh retry budget, legacy `requeueUsageDelivery`) and
/// attempt it through the same lease as the scheduled dispatch, keeping its
/// id so the receiver can still dedupe it.
pub(crate) async fn retry<F, Fut>(
    database: &Database,
    export_id: &str,
    id: &str,
    now_unix_ms: i64,
    send: F,
) -> Result<Retry, &'static str>
where
    F: Fn(String, String) -> Fut,
    Fut: std::future::Future<Output = Result<(), &'static str>>,
{
    let mut db = Session::read(database).await?;
    let current = Query::new(
        "SELECT status, payload FROM redrouter_usage_export_deliveries WHERE export_id = $1 AND id = $2",
    )
    .bind(export_id)
    .bind(id)
    .fetch_optional(&mut db)
    .await?;
    let Some(current) = current else {
        return Ok(Retry::NotFound);
    };
    let status: String = current.get("status")?;
    let payload = current.get("payload")?;
    if status == "delivered" {
        return Ok(Retry::Delivered);
    }
    let requeued = Query::new("UPDATE redrouter_usage_export_deliveries SET status = 'pending', next_attempt_at_unix_ms = $3, lease_until_unix_ms = NULL, attempts = CASE WHEN status = 'dead' THEN 0 ELSE attempts END WHERE export_id = $1 AND id = $2 AND (status IN ('pending', 'dead') OR (status = 'sending' AND lease_until_unix_ms <= $3))")
        .bind(export_id)
        .bind(id)
        .bind(now_unix_ms)
        .execute(&mut db)
        .await
        .map_err(|_| "cannot requeue usage delivery")?;
    drop(db);
    if requeued != 1 {
        return Ok(Retry::InFlight);
    }
    let delivery = DueDelivery {
        id: id.to_owned(),
        payload,
    };
    Ok(
        match attempt(database, export_id, delivery, now_unix_ms, &send).await? {
            Some(outcome) => Retry::Attempted(outcome),
            None => Retry::InFlight,
        },
    )
}

pub(crate) fn managed_sink_id(export_id: &str) -> String {
    format!("managed-{export_id}")
}

/// Delivery counts of one export (legacy `getUsageDeliveryStats`; a claimed
/// delivery counts as pending).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub(crate) struct Stats {
    pub(crate) pending: i64,
    pub(crate) delivered: i64,
    pub(crate) dead: i64,
}

pub(crate) async fn stats(database: &Database) -> Result<HashMap<String, Stats>, &'static str> {
    let mut db = Session::read(database).await?;
    let rows = Query::new("SELECT export_id, status, COUNT(*) AS total FROM redrouter_usage_export_deliveries GROUP BY export_id, status")
        .fetch_all(&mut db)
        .await?;
    let mut stats = HashMap::<String, Stats>::new();
    for row in rows {
        let export_id = row.get("export_id")?;
        let status: String = row.get("status")?;
        let count: i64 = row.get("total")?;
        let entry = stats.entry(export_id).or_default();
        match status.as_str() {
            "delivered" => entry.delivered += count,
            "dead" => entry.dead += count,
            _ => entry.pending += count,
        }
    }
    Ok(stats)
}

/// One delivery as the history lists it: the stored row without its payload,
/// with the legacy `summarize` of the payload. `lastStatus` is always null:
/// the daemon's transports report a failure without its HTTP status.
#[derive(Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DeliveryView {
    pub(crate) id: String,
    pub(crate) sink_id: String,
    pub(crate) status: String,
    pub(crate) attempts: i64,
    pub(crate) next_attempt_at: Option<String>,
    pub(crate) last_status: Option<i64>,
    pub(crate) last_error: Option<String>,
    pub(crate) delivered_at: Option<String>,
    pub(crate) created_at: String,
    pub(crate) kind: &'static str,
    pub(crate) window_start: Option<String>,
    pub(crate) window_end: Option<String>,
    pub(crate) keys: i64,
    pub(crate) requests: i64,
    pub(crate) cost: f64,
    pub(crate) model: Option<String>,
}

fn iso(unix_ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(unix_ms)
        .unwrap_or_default()
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

type DeliveryRow = (
    String,
    String,
    String,
    i64,
    Option<i64>,
    Option<String>,
    Option<i64>,
    i64,
);

fn view(export_id: &str, row: DeliveryRow) -> DeliveryView {
    let (id, payload, status, attempts, next_attempt, last_error, delivered_at, created_at) = row;
    let payload: serde_json::Value = serde_json::from_str(&payload).unwrap_or_default();
    let text = |value: &serde_json::Value| value.as_str().map(str::to_owned);
    let (kind, window_start, window_end, keys, requests, cost, model) =
        if payload["type"] == "usage.window" {
            let keys = payload["keys"].as_array().map_or(&[][..], Vec::as_slice);
            (
                "window",
                text(&payload["window"]["start"]),
                text(&payload["window"]["end"]),
                i64::try_from(keys.len()).unwrap_or(i64::MAX),
                keys.iter()
                    .filter_map(|key| key["totals"]["requests"].as_i64())
                    .sum(),
                keys.iter()
                    .filter_map(|key| key["totals"]["cost"].as_f64())
                    .sum(),
                None,
            )
        } else {
            (
                "event",
                None,
                None,
                1,
                1,
                payload["event"]["cost"].as_f64().unwrap_or(0.0),
                text(&payload["event"]["model"]),
            )
        };
    DeliveryView {
        id,
        sink_id: export_id.to_owned(),
        status,
        attempts,
        next_attempt_at: next_attempt.map(iso),
        last_status: None,
        last_error,
        delivered_at: delivered_at.map(iso),
        created_at: iso(created_at),
        kind,
        window_start,
        window_end,
        keys,
        requests,
        cost,
        model,
    }
}

/// Legacy `listUsageDeliveriesPage`: one page of an export's deliveries,
/// newest first, with the total; `failed` is the dashboard name of `dead`.
pub(crate) async fn page(
    database: &Database,
    export_id: &str,
    status: Option<&str>,
    limit: i64,
    offset: i64,
) -> Result<(Vec<DeliveryView>, i64), &'static str> {
    let status = status.map(|status| if status == "failed" { "dead" } else { status });
    let filter = if status.is_some() {
        " AND status = $2"
    } else {
        ""
    };
    let total_sql = format!(
        "SELECT COUNT(*) AS total FROM redrouter_usage_export_deliveries WHERE export_id = $1{filter}"
    );
    let mut db = Session::read(database).await?;
    let total = Query::new(total_sql).bind(export_id);
    let total = if let Some(status) = status {
        total.bind(status)
    } else {
        total
    };
    let total = total.fetch_one(&mut db).await?.get("total")?;
    let (limit_slot, offset_slot) = if status.is_some() { (3, 4) } else { (2, 3) };
    let rows_sql = format!("SELECT id, payload, status, attempts, next_attempt_at_unix_ms, last_error, delivered_at_unix_ms, created_at_unix_ms FROM redrouter_usage_export_deliveries WHERE export_id = $1{filter} ORDER BY created_at_unix_ms DESC, id ASC LIMIT ${limit_slot} OFFSET ${offset_slot}");
    let rows = Query::new(rows_sql).bind(export_id);
    let rows = if let Some(status) = status {
        rows.bind(status)
    } else {
        rows
    };
    let rows = rows
        .bind(limit.clamp(1, 100))
        .bind(offset.max(0))
        .fetch_all(&mut db)
        .await?;
    let views = rows
        .iter()
        .map(|row| {
            Ok(view(
                export_id,
                (
                    row.get("id")?,
                    row.get("payload")?,
                    row.get("status")?,
                    row.get("attempts")?,
                    row.get("next_attempt_at_unix_ms")?,
                    row.get("last_error")?,
                    row.get("delivered_at_unix_ms")?,
                    row.get("created_at_unix_ms")?,
                ),
            ))
        })
        .collect::<Result<_, &'static str>>()?;
    Ok((views, total))
}

pub(crate) async fn delete_deliveries(
    db: &mut Session,
    export_id: &str,
) -> Result<(), &'static str> {
    Query::new("DELETE FROM redrouter_usage_export_deliveries WHERE export_id = $1")
        .bind(export_id)
        .execute(db)
        .await
        .map(|_| ())
        .map_err(|_| "cannot delete usage deliveries")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::Backend;
    use sqlx::AnyPool;
    use std::sync::{Arc, Mutex};

    #[test]
    fn attempts_follow_the_legacy_backoff_and_die_after_the_schedule() {
        let now = 1_000_000;
        assert_eq!(finish(1, Ok(()), now), Finish::Delivered);
        assert_eq!(
            finish(1, Err("usage webhook rejected delivery"), now),
            Finish::Retry {
                next_attempt_at_unix_ms: now + 30_000
            }
        );
        assert_eq!(
            finish(8, Err("usage webhook rejected delivery"), now),
            Finish::Retry {
                next_attempt_at_unix_ms: now + 28_800_000
            }
        );
        // The ninth failure exhausts the schedule.
        assert_eq!(
            finish(9, Err("usage webhook rejected delivery"), now),
            Finish::Dead
        );
        // A 410 or an oversized body never succeeds on a retry.
        assert_eq!(
            finish(1, Err("usage webhook endpoint is gone"), now),
            Finish::Dead
        );
        assert_eq!(
            finish(1, Err("SQS usage payload is too large"), now),
            Finish::Dead
        );
    }

    #[tokio::test]
    #[ignore = "requires a disposable PostgreSQL server"]
    async fn postgres_usage_reader_and_outbox_commit() {
        assert_eq!(
            std::env::var("RED_ROUTER_TEST_DISPOSABLE").as_deref(),
            Ok("1")
        );
        let url = std::env::var("RED_ROUTER_TEST_POSTGRES_URL")
            .expect("provide a disposable PostgreSQL database");
        let database = Database::connect(Backend::Postgres, &url).await.unwrap();
        let pool = database.sql_pool().unwrap();
        let now = 1_700_000_000_000_i64;
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let event_id = format!("pg-export-event-{nonce}");
        sqlx::query("INSERT INTO redrouter_usage_ledger (event_id,key_id,key_name,tenant_id,provider,model,tokens_input,tokens_output,tokens_cache_read,tokens_cache_creation,tokens_reasoning,amount_microusd,pricing_known,pricing_snapshot,created_at_unix_ms) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14::jsonb,$15)")
            .bind(&event_id)
            .bind("pg-key")
            .bind("PostgreSQL key")
            .bind("red")
            .bind("openai")
            .bind("gpt")
            .bind(3_i64)
            .bind(2_i64)
            .bind(0_i64)
            .bind(0_i64)
            .bind(0_i64)
            .bind(100_i64)
            .bind(1_i64)
            .bind(r#"{"source":"test"}"#)
            .bind(now)
            .execute(pool)
            .await
            .unwrap();
        let events = database.usage_export_events(0, "", 500).await.unwrap();
        let event = events
            .iter()
            .find(|event| event.event_id == event_id)
            .unwrap();
        assert_eq!(event.key_name, "PostgreSQL key");
        assert_eq!(event.tokens_output, 2);
        assert!(database
            .usage_export_events(now, &event_id, 10)
            .await
            .unwrap()
            .iter()
            .all(|event| event.event_id != event_id));

        let sink = format!("managed-pg-export-{nonce}");
        let owner = format!("pg-export-worker-{nonce}");
        let export_id = format!("pg-export-{nonce}");
        assert!(database
            .acquire_audit_sink_lease(&sink, &owner, now, now + 30_000)
            .await
            .unwrap());
        commit(
            &database,
            &export_id,
            &sink,
            &owner,
            now,
            &event_id,
            &[NewDelivery {
                id: format!("pg-delivery-{nonce}"),
                payload: r#"{"type":"usage.event"}"#.into(),
            }],
            now + 1,
        )
        .await
        .unwrap();
        let cursor = database.audit_sink_cursor(&sink).await.unwrap().unwrap();
        assert_eq!(cursor.cursor_event_id, event_id);
        assert_eq!(stats(&database).await.unwrap()[&export_id].pending, 1);
        assert_eq!(
            dispatch(&database, &export_id, now + 2, |_, _| async { Ok(()) })
                .await
                .unwrap(),
            1
        );
        assert_eq!(stats(&database).await.unwrap()[&export_id].delivered, 1);
        database
            .release_audit_sink_lease(&sink, &owner, now + 3)
            .await
            .unwrap();
        database.close().await.unwrap();
    }

    async fn database() -> (tempfile::TempDir, Arc<Database>) {
        let folder = tempfile::TempDir::new().unwrap();
        let file = url::Url::from_file_path(folder.path().join("outbox.sqlite")).unwrap();
        let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
        let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
        (folder, database)
    }

    fn status(rows: &[(String, String, i64, Option<String>)]) -> Vec<(&str, &str, i64)> {
        rows.iter()
            .map(|(id, status, attempts, _)| (id.as_str(), status.as_str(), *attempts))
            .collect()
    }

    async fn rows(pool: &AnyPool) -> Vec<(String, String, i64, Option<String>)> {
        sqlx::query_as("SELECT id, status, attempts, last_error FROM redrouter_usage_export_deliveries ORDER BY id")
            .fetch_all(pool)
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn the_history_pages_counts_and_retries_deliveries_like_the_legacy() {
        let (_folder, database) = database().await;
        let pool = database.sql_pool().unwrap();
        let now = 1_700_000_000_000_i64;
        let insert = |id: &'static str,
                      status: &'static str,
                      attempts: i64,
                      created: i64,
                      payload: &'static str| async move {
            sqlx::query("INSERT INTO redrouter_usage_export_deliveries (export_id, id, payload, status, attempts, next_attempt_at_unix_ms, created_at_unix_ms) VALUES ('export', $1, $2, $3, $4, $5, $5)")
                .bind(id)
                .bind(payload)
                .bind(status)
                .bind(attempts)
                .bind(created)
                .execute(pool)
                .await
                .unwrap();
        };
        insert(
            "event-a",
            "delivered",
            1,
            now,
            r#"{"type":"usage.recorded","event":{"cost":0.25,"model":"gpt"}}"#,
        )
        .await;
        insert(
            "event-b",
            "dead",
            9,
            now + 1,
            r#"{"type":"usage.recorded","event":{"cost":0.5,"model":"gpt"}}"#,
        )
        .await;
        insert(
            "window-c",
            "pending",
            2,
            now + 2,
            r#"{"type":"usage.window","window":{"start":"2023-11-14T22:00:00.000Z","end":"2023-11-14T22:15:00.000Z"},"keys":[{"totals":{"requests":3,"cost":1.5}},{"totals":{"requests":2,"cost":0.5}}]}"#,
        )
        .await;
        assert_eq!(
            stats(&database).await.unwrap()["export"],
            Stats {
                pending: 1,
                delivered: 1,
                dead: 1
            }
        );
        let (all, total) = page(&database, "export", None, 25, 0).await.unwrap();
        assert_eq!(total, 3);
        // Newest first, the payload summarised.
        assert_eq!(all[0].id, "window-c");
        assert_eq!(
            (all[0].kind, all[0].keys, all[0].requests, all[0].cost),
            ("window", 2, 5, 2.0)
        );
        assert_eq!(
            all[0].window_start.as_deref(),
            Some("2023-11-14T22:00:00.000Z")
        );
        assert_eq!(all[2].model.as_deref(), Some("gpt"));
        assert_eq!(all[2].created_at, "2023-11-14T22:13:20.000Z");
        let (failed, total) = page(&database, "export", Some("failed"), 25, 0)
            .await
            .unwrap();
        assert_eq!(
            (failed.len(), total, failed[0].id.as_str()),
            (1, 1, "event-b")
        );
        let (second, total) = page(&database, "export", None, 1, 1).await.unwrap();
        assert_eq!((second[0].id.as_str(), total), ("event-b", 3));

        let fail = |_: String, _: String| async { Err("usage webhook rejected delivery") };
        assert_eq!(
            retry(&database, "export", "unknown", now, fail)
                .await
                .unwrap(),
            Retry::NotFound
        );
        assert_eq!(
            retry(&database, "export", "event-a", now, fail)
                .await
                .unwrap(),
            Retry::Delivered
        );
        // A dead delivery gets a fresh budget: this failure is its first attempt.
        assert_eq!(
            retry(&database, "export", "event-b", now + 10, fail)
                .await
                .unwrap(),
            Retry::Attempted(Err("usage webhook rejected delivery"))
        );
        let (failed, _) = page(&database, "export", Some("pending"), 25, 0)
            .await
            .unwrap();
        let retried = failed.iter().find(|row| row.id == "event-b").unwrap();
        assert_eq!(retried.attempts, 1);
        assert_eq!(
            retried.next_attempt_at.as_deref(),
            Some("2023-11-14T22:13:50.010Z")
        );
        // A delivery another worker holds a live lease on is left alone.
        sqlx::query("UPDATE redrouter_usage_export_deliveries SET status = 'sending', lease_until_unix_ms = $1 WHERE id = 'window-c'")
            .bind(now + 30_000)
            .execute(pool)
            .await
            .unwrap();
        let succeed = |_: String, _: String| async { Ok(()) };
        assert_eq!(
            retry(&database, "export", "window-c", now + 20, succeed)
                .await
                .unwrap(),
            Retry::InFlight
        );
        assert_eq!(
            retry(&database, "export", "window-c", now + 30_000, succeed)
                .await
                .unwrap(),
            Retry::Attempted(Ok(()))
        );
    }

    #[tokio::test]
    async fn a_failing_destination_retries_without_holding_the_cursor_back() {
        let (_folder, database) = database().await;
        let pool = database.sql_pool().unwrap();
        let now = 1_700_000_000_000_i64;
        assert!(database
            .acquire_audit_sink_lease("managed-export", "worker", now, now + 120_000)
            .await
            .unwrap());
        let deliveries = [
            NewDelivery {
                id: "event-a".to_owned(),
                payload: "{\"a\":1}".to_owned(),
            },
            NewDelivery {
                id: "event-b".to_owned(),
                payload: "{\"b\":1}".to_owned(),
            },
        ];
        commit(
            &database,
            "export",
            "managed-export",
            "worker",
            10,
            "event-b",
            &deliveries,
            now,
        )
        .await
        .unwrap();
        // The cursor moved past the page whatever the destination does.
        let cursor = database
            .audit_sink_cursor("managed-export")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            (
                cursor.cursor_created_at_unix_ms,
                cursor.cursor_event_id.as_str()
            ),
            (10, "event-b")
        );
        // Recommitting the same page keeps the stored deliveries once.
        assert_eq!(
            commit(
                &database,
                "export",
                "managed-export",
                "worker",
                10,
                "event-b",
                &deliveries,
                now
            )
            .await,
            Err("audit sink lease lost")
        );
        assert_eq!(rows(pool).await.len(), 2);

        // a fails retryably, b is gone for good.
        let sent = Arc::new(Mutex::new(Vec::new()));
        let send = |id: String, payload: String| {
            let sent = sent.clone();
            async move {
                sent.lock().unwrap().push((id.clone(), payload));
                match id.as_str() {
                    "event-a" => Err("usage webhook rejected delivery"),
                    _ => Err("usage webhook endpoint is gone"),
                }
            }
        };
        assert_eq!(dispatch(&database, "export", now, send).await.unwrap(), 2);
        assert_eq!(
            status(&rows(pool).await),
            [("event-a", "pending", 1), ("event-b", "dead", 1)]
        );
        assert_eq!(
            rows(pool).await[1].3.as_deref(),
            Some("usage webhook endpoint is gone")
        );
        assert_eq!(
            sent.lock().unwrap()[0],
            ("event-a".to_owned(), "{\"a\":1}".to_owned())
        );
        // Nothing is due before the 30 s backoff, then a succeeds.
        assert_eq!(
            dispatch(&database, "export", now + 29_999, send)
                .await
                .unwrap(),
            0
        );
        let succeed = |_: String, _: String| async { Ok(()) };
        assert_eq!(
            dispatch(&database, "export", now + 30_000, succeed)
                .await
                .unwrap(),
            1
        );
        assert_eq!(
            status(&rows(pool).await),
            [("event-a", "delivered", 2), ("event-b", "dead", 1)]
        );
        // A delivery claimed by a worker that died is taken over once its
        // lease runs out.
        sqlx::query("UPDATE redrouter_usage_export_deliveries SET status = 'sending', lease_until_unix_ms = $1 WHERE id = 'event-b'")
            .bind(now + 60_000)
            .execute(pool)
            .await
            .unwrap();
        assert_eq!(
            dispatch(&database, "export", now + 59_999, succeed)
                .await
                .unwrap(),
            0
        );
        assert_eq!(
            dispatch(&database, "export", now + 60_000, succeed)
                .await
                .unwrap(),
            1
        );
        delete_deliveries(&mut Session::read(&database).await.unwrap(), "export")
            .await
            .unwrap();
        assert!(rows(pool).await.is_empty());
    }
}
