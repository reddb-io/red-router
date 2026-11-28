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

use sqlx::AnyPool;

pub(crate) const CREATE: &str = "CREATE TABLE IF NOT EXISTS redrouter_usage_export_deliveries (export_id TEXT NOT NULL, id TEXT NOT NULL, payload TEXT NOT NULL, status TEXT NOT NULL, attempts BIGINT NOT NULL, next_attempt_at_unix_ms BIGINT, lease_until_unix_ms BIGINT, last_error TEXT, delivered_at_unix_ms BIGINT, created_at_unix_ms BIGINT NOT NULL, PRIMARY KEY (export_id, id))";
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
    pool: &AnyPool,
    export_id: &str,
    sink_id: &str,
    owner: &str,
    cursor_created_at_unix_ms: i64,
    cursor_event_id: &str,
    deliveries: &[NewDelivery],
    now_unix_ms: i64,
) -> Result<(), &'static str> {
    let mut transaction = pool
        .begin()
        .await
        .map_err(|_| "cannot commit usage deliveries")?;
    for delivery in deliveries {
        sqlx::query("INSERT INTO redrouter_usage_export_deliveries (export_id, id, payload, status, attempts, next_attempt_at_unix_ms, created_at_unix_ms) VALUES ($1, $2, $3, 'pending', 0, $4, $4) ON CONFLICT (export_id, id) DO NOTHING")
            .bind(export_id)
            .bind(&delivery.id)
            .bind(&delivery.payload)
            .bind(now_unix_ms)
            .execute(&mut *transaction)
            .await
            .map_err(|_| "cannot commit usage deliveries")?;
    }
    let advanced = sqlx::query("UPDATE redrouter_control_audit_sink_cursors SET cursor_created_at_unix_ms = $3, cursor_event_id = $4, revision = $5 WHERE sink_id = $1 AND lease_owner = $2 AND lease_until_unix_ms > $5 AND (cursor_created_at_unix_ms < $3 OR (cursor_created_at_unix_ms = $3 AND cursor_event_id < $4))")
        .bind(sink_id)
        .bind(owner)
        .bind(cursor_created_at_unix_ms)
        .bind(cursor_event_id)
        .bind(now_unix_ms)
        .execute(&mut *transaction)
        .await
        .map_err(|_| "cannot commit usage deliveries")?
        .rows_affected();
    if advanced != 1 {
        // Dropping the transaction rolls the deliveries back.
        return Err("audit sink lease lost");
    }
    transaction
        .commit()
        .await
        .map_err(|_| "cannot commit usage deliveries")
}

pub(crate) struct DueDelivery {
    pub(crate) id: String,
    pub(crate) payload: String,
}

/// Legacy `listDueUsageDeliveries` for one export: pending deliveries whose
/// wait is over, and claimed ones whose lease expired, oldest first.
pub(crate) async fn due(
    pool: &AnyPool,
    export_id: &str,
    now_unix_ms: i64,
) -> Result<Vec<DueDelivery>, &'static str> {
    let rows: Vec<(String, String)> = sqlx::query_as("SELECT id, payload FROM redrouter_usage_export_deliveries WHERE export_id = $1 AND ((status = 'pending' AND next_attempt_at_unix_ms <= $2) OR (status = 'sending' AND lease_until_unix_ms <= $2)) ORDER BY created_at_unix_ms ASC, id ASC LIMIT $3")
        .bind(export_id)
        .bind(now_unix_ms)
        .bind(DISPATCH_LIMIT)
        .fetch_all(pool)
        .await
        .map_err(|_| "cannot read usage deliveries")?;
    Ok(rows
        .into_iter()
        .map(|(id, payload)| DueDelivery { id, payload })
        .collect())
}

/// Legacy `claimUsageDelivery`: take the delivery for one attempt. Returns
/// the attempt count including this one, or none when it is not due anymore.
async fn claim(
    pool: &AnyPool,
    export_id: &str,
    id: &str,
    now_unix_ms: i64,
    lease_until_unix_ms: i64,
) -> Result<Option<i64>, &'static str> {
    let claimed = sqlx::query("UPDATE redrouter_usage_export_deliveries SET status = 'sending', lease_until_unix_ms = $3, attempts = attempts + 1 WHERE export_id = $1 AND id = $2 AND ((status = 'pending' AND next_attempt_at_unix_ms <= $4) OR (status = 'sending' AND lease_until_unix_ms <= $4))")
        .bind(export_id)
        .bind(id)
        .bind(lease_until_unix_ms)
        .bind(now_unix_ms)
        .execute(pool)
        .await
        .map_err(|_| "cannot claim usage delivery")?
        .rows_affected();
    if claimed != 1 {
        return Ok(None);
    }
    sqlx::query_scalar::<_, i64>(
        "SELECT attempts FROM redrouter_usage_export_deliveries WHERE export_id = $1 AND id = $2",
    )
    .bind(export_id)
    .bind(id)
    .fetch_one(pool)
    .await
    .map(Some)
    .map_err(|_| "cannot claim usage delivery")
}

/// Legacy `finishUsageDelivery`, only while this attempt still holds the lease.
async fn record(
    pool: &AnyPool,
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
    sqlx::query("UPDATE redrouter_usage_export_deliveries SET status = $4, next_attempt_at_unix_ms = $5, lease_until_unix_ms = NULL, last_error = $6, delivered_at_unix_ms = $7 WHERE export_id = $1 AND id = $2 AND status = 'sending' AND lease_until_unix_ms = $3")
        .bind(export_id)
        .bind(id)
        .bind(lease_until_unix_ms)
        .bind(status)
        .bind(next_attempt)
        .bind(error)
        .bind(delivered_at)
        .execute(pool)
        .await
        .map(|_| ())
        .map_err(|_| "cannot record usage delivery")
}

/// Legacy `dispatchUsageDeliveries` for one export: attempt every due
/// delivery once with `send`. Returns the number of attempts made.
pub(crate) async fn dispatch<F, Fut>(
    pool: &AnyPool,
    export_id: &str,
    now_unix_ms: i64,
    send: F,
) -> Result<usize, &'static str>
where
    F: Fn(String, String) -> Fut,
    Fut: std::future::Future<Output = Result<(), &'static str>>,
{
    let mut attempted = 0;
    for delivery in due(pool, export_id, now_unix_ms).await? {
        let lease_until = now_unix_ms.saturating_add(LEASE_MS);
        let Some(attempts) = claim(pool, export_id, &delivery.id, now_unix_ms, lease_until).await?
        else {
            continue;
        };
        let outcome = send(delivery.id.clone(), delivery.payload).await;
        let state = finish(attempts, outcome, now_unix_ms);
        record(
            pool,
            export_id,
            &delivery.id,
            lease_until,
            &state,
            outcome.err(),
            now_unix_ms,
        )
        .await?;
        attempted += 1;
    }
    Ok(attempted)
}

/// Remove the deliveries of a deleted export (legacy `deleteUsageSink`).
pub(crate) async fn delete_export(pool: &AnyPool, export_id: &str) -> Result<(), &'static str> {
    sqlx::query("DELETE FROM redrouter_usage_export_deliveries WHERE export_id = $1")
        .bind(export_id)
        .execute(pool)
        .await
        .map(|_| ())
        .map_err(|_| "cannot delete usage deliveries")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::{Backend, Database};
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

    async fn database() -> (tempfile::TempDir, Arc<Database>) {
        let folder = tempfile::TempDir::new().unwrap();
        let url = format!(
            "sqlite://{}?mode=rwc",
            folder.path().join("outbox.sqlite").display()
        );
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
            pool,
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
                pool,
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
        assert_eq!(dispatch(pool, "export", now, send).await.unwrap(), 2);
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
            dispatch(pool, "export", now + 29_999, send).await.unwrap(),
            0
        );
        let succeed = |_: String, _: String| async { Ok(()) };
        assert_eq!(
            dispatch(pool, "export", now + 30_000, succeed)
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
            dispatch(pool, "export", now + 59_999, succeed)
                .await
                .unwrap(),
            0
        );
        assert_eq!(
            dispatch(pool, "export", now + 60_000, succeed)
                .await
                .unwrap(),
            1
        );
        delete_export(pool, "export").await.unwrap();
        assert!(rows(pool).await.is_empty());
    }
}
