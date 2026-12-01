//! Persistence of the request queue's learned caps, ported from the legacy
//! `learnedRateLimits` (`open-sse/services/rateLimitManager.ts`
//! `persistLearnedLimitsNow` and `loadPersistedLimits`): a cap a 429 body
//! stated survives a restart. The caps are written at most once a minute when
//! they changed, and restored at start when no older than a day. The cutover
//! imports the legacy setting's connection caps.
use super::*;
use crate::request_queue::LearnedCap;

const CREATE: &str = "CREATE TABLE IF NOT EXISTS redrouter_learned_queue_caps (connection TEXT PRIMARY KEY, cap_requests BIGINT NOT NULL, cap_window_ms BIGINT NOT NULL, learned_at_ms BIGINT NOT NULL)";

/// Legacy `PERSIST_DEBOUNCE_MS`.
const PERSIST_INTERVAL: Duration = Duration::from_secs(60);

fn now_ms() -> u64 {
    unix_time_ms()
        .ok()
        .and_then(|now| u64::try_from(now).ok())
        .unwrap_or_default()
}

/// Replace the stored caps.
pub(crate) async fn store(
    database: &crate::storage::Database,
    caps: &[LearnedCap],
) -> Result<(), &'static str> {
    let pool = database
        .sql_pool()
        .ok_or("learned queue caps need SQL storage")?;
    let mut transaction = pool
        .begin()
        .await
        .map_err(|_| "cannot write learned queue caps")?;
    sqlx::query(CREATE)
        .execute(&mut *transaction)
        .await
        .map_err(|_| "cannot write learned queue caps")?;
    sqlx::query("DELETE FROM redrouter_learned_queue_caps")
        .execute(&mut *transaction)
        .await
        .map_err(|_| "cannot write learned queue caps")?;
    for (connection, cap, at) in caps {
        sqlx::query("INSERT INTO redrouter_learned_queue_caps (connection, cap_requests, cap_window_ms, learned_at_ms) VALUES ($1, $2, $3, $4)")
            .bind(connection)
            .bind(i64::from(cap.requests))
            .bind(i64::try_from(cap.window_ms).unwrap_or(i64::MAX))
            .bind(i64::try_from(*at).unwrap_or(i64::MAX))
            .execute(&mut *transaction)
            .await
            .map_err(|_| "cannot write learned queue caps")?;
    }
    transaction
        .commit()
        .await
        .map_err(|_| "cannot write learned queue caps")
}

/// The stored caps.
pub(crate) async fn load(
    database: &crate::storage::Database,
) -> Result<Vec<LearnedCap>, &'static str> {
    let pool = database
        .sql_pool()
        .ok_or("learned queue caps need SQL storage")?;
    sqlx::query(CREATE)
        .execute(pool)
        .await
        .map_err(|_| "cannot read learned queue caps")?;
    let rows = sqlx::query(
        "SELECT connection, cap_requests, cap_window_ms, learned_at_ms FROM redrouter_learned_queue_caps",
    )
    .fetch_all(pool)
    .await
    .map_err(|_| "cannot read learned queue caps")?;
    let mut caps = Vec::with_capacity(rows.len());
    for row in &rows {
        let number = |column: &str| -> Result<i64, &'static str> {
            row.try_get::<i64, _>(column)
                .map_err(|_| "cannot read learned queue caps")
        };
        let (Ok(requests), Ok(window_ms), Ok(at)) = (
            u32::try_from(number("cap_requests")?),
            u64::try_from(number("cap_window_ms")?),
            u64::try_from(number("learned_at_ms")?),
        ) else {
            continue;
        };
        caps.push((
            row.try_get::<String, _>("connection")
                .map_err(|_| "cannot read learned queue caps")?,
            crate::request_cap::RequestCap {
                requests,
                window_ms,
            },
            at,
        ));
    }
    Ok(caps)
}

/// Legacy `learnedRateLimits` (one entry per limiter key
/// `provider:connection[:scope]`) as the caps of whole connections, the
/// limiter the daemon keeps. Model-scoped entries, invalid caps and entries
/// without a cap are left out, as the legacy loader drops them.
pub(crate) fn legacy_caps(raw: &str) -> Vec<LearnedCap> {
    let Ok(serde_json::Value::String(text)) = serde_json::from_str::<serde_json::Value>(raw) else {
        return Vec::new();
    };
    let Ok(serde_json::Value::Object(entries)) = serde_json::from_str::<serde_json::Value>(&text)
    else {
        return Vec::new();
    };
    let mut caps = Vec::new();
    for (key, entry) in entries {
        let text = |name: &str| entry.get(name).and_then(serde_json::Value::as_str);
        let number = |name: &str| entry.get(name).and_then(serde_json::Value::as_f64);
        let (Some(provider), Some(connection)) = (text("provider"), text("connectionId")) else {
            continue;
        };
        if connection.is_empty() || key != format!("{provider}:{connection}") {
            continue;
        }
        let (Some(requests), Some(window_ms)) = (number("capRequests"), number("capWindowMs"))
        else {
            continue;
        };
        if !(requests.is_finite() && window_ms.is_finite() && requests >= 1.0 && window_ms >= 1.0) {
            continue;
        }
        let cap = crate::request_cap::RequestCap {
            requests: requests.floor().min(f64::from(u32::MAX)) as u32,
            window_ms: window_ms.floor() as u64,
        };
        if !crate::request_cap::is_valid_request_cap(cap) {
            continue;
        }
        let at = number("lastUpdated")
            .filter(|at| at.is_finite() && *at > 0.0)
            .map_or(0, |at| at as u64);
        caps.push((connection.to_owned(), cap, at));
    }
    caps.sort_by(|a, b| a.0.cmp(&b.0));
    caps
}

impl ControlPlane {
    /// Restore the stored caps, then persist them once a minute when they
    /// changed. SQL storage only, like the request log.
    pub fn spawn_learned_queue_limits(&self) {
        let weak = Arc::downgrade(&self.0);
        tokio::spawn(async move {
            let mut persisted = {
                let Some(inner) = weak.upgrade() else { return };
                let control = ControlPlane(inner);
                match load(&control.0.database).await {
                    Ok(caps) => {
                        crate::request_queue::restore_learned_caps(caps, now_ms());
                    }
                    Err(error) => eprintln!("Learned queue caps unavailable: {error}"),
                }
                crate::request_queue::learned_caps()
            };
            loop {
                tokio::time::sleep(PERSIST_INTERVAL).await;
                let Some(inner) = weak.upgrade() else { return };
                let control = ControlPlane(inner);
                let caps = crate::request_queue::learned_caps();
                if caps != persisted {
                    match store(&control.0.database, &caps).await {
                        Ok(()) => persisted = caps,
                        Err(error) => eprintln!("Learned queue caps not persisted: {error}"),
                    }
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Legacy loadPersistedLimits: the setting is a JSON string of the entries.
    #[test]
    fn legacy_learned_caps_keep_connection_caps_only() {
        let entries = serde_json::json!({
            "openrouter:conn-a": {"provider":"openrouter","connectionId":"conn-a","lastUpdated":1_700_000_000_000_u64,"capRequests":5,"capWindowMs":60000},
            "gemini:conn-b:gemini-2.5-pro": {"provider":"gemini","connectionId":"conn-b","lastUpdated":1,"capRequests":2,"capWindowMs":60000},
            "openrouter:conn-c": {"provider":"openrouter","connectionId":"conn-c","lastUpdated":1,"limit":60,"minTime":990},
            "openrouter:conn-d": {"provider":"openrouter","connectionId":"conn-d","lastUpdated":1,"capRequests":0,"capWindowMs":60000}
        });
        let raw = serde_json::to_string(&serde_json::Value::String(entries.to_string())).unwrap();
        assert_eq!(
            legacy_caps(&raw),
            vec![(
                "conn-a".to_owned(),
                crate::request_cap::RequestCap {
                    requests: 5,
                    window_ms: 60_000
                },
                1_700_000_000_000
            )]
        );
        assert!(legacy_caps("\"not json\"").is_empty());
        assert!(legacy_caps("42").is_empty());
    }
}
