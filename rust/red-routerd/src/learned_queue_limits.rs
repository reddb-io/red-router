//! Persistence of the request queue's learned caps, ported from the legacy
//! `learnedRateLimits` (`open-sse/services/rateLimitManager.ts`
//! `persistLearnedLimitsNow` and `loadPersistedLimits`): a cap a 429 body
//! stated survives a restart. The caps are written at most once a minute when
//! they changed, and restored at start when no older than a day. The cutover
//! imports the legacy setting's connection caps.
use super::*;
use crate::request_queue::LearnedCap;

const CREATE: &str = "CREATE TABLE IF NOT EXISTS redrouter_learned_queue_caps (connection TEXT PRIMARY KEY, cap_requests BIGINT NOT NULL, cap_window_ms BIGINT NOT NULL, learned_at_ms BIGINT NOT NULL)";

const CREATE_RED: &str = "CREATE TABLE IF NOT EXISTS redrouter_learned_queue_caps (connection_id TEXT PRIMARY KEY, cap_requests BIGINT NOT NULL, cap_window_ms BIGINT NOT NULL, learned_at_ms TIMESTAMP_MS NOT NULL)";
const SCOPE: &str = "learned-queue-caps";

/// Legacy `PERSIST_DEBOUNCE_MS`.
const PERSIST_INTERVAL: Duration = Duration::from_secs(60);

fn now_ms() -> u64 {
    unix_time_ms()
        .ok()
        .and_then(|now| u64::try_from(now).ok())
        .unwrap_or_default()
}

// Preserve existing PostgreSQL/SQLite tables. RedDB stores the instant
// natively; only the column name differs in the statements below.
fn connection_column(db: &UsageSession) -> &'static str {
    if db.dialect() == UsageDialect::Red {
        "connection_id"
    } else {
        "connection"
    }
}

async fn open(database: &crate::storage::Database) -> Result<UsageSession, &'static str> {
    let mut db = UsageSession::read(database).await?;
    let create = if db.dialect() == UsageDialect::Red {
        CREATE_RED
    } else {
        CREATE
    };
    UsageQuery::new(create).execute(&mut db).await?;
    Ok(db)
}

/// The cutover supplies a complete authoritative snapshot.
pub(crate) async fn store(
    database: &crate::storage::Database,
    caps: &[LearnedCap],
) -> Result<(), &'static str> {
    // DDL is separate from the transactional data replacement. Release
    // the session before borrowing a new one for the transaction.
    drop(open(database).await?);
    write_caps(database, None, caps).await
}

/// During normal operation only write this replica's changes. A snapshot
/// loaded at startup must not erase another replica's newer observations.
async fn write_caps(
    database: &crate::storage::Database,
    previous: Option<&[LearnedCap]>,
    caps: &[LearnedCap],
) -> Result<(), &'static str> {
    usage_transaction!(database, SCOPE, async |db| {
        let key = connection_column(db);
        let prior = previous.unwrap_or_default().iter()
            .map(|cap| (cap.0.as_str(), cap))
            .collect::<BTreeMap<_, _>>();
        let saved = if previous.is_some() {
            read_caps(db).await?
        } else {
            UsageQuery::new("DELETE FROM redrouter_learned_queue_caps").execute(db).await?;
            Vec::new()
        };
        let current = saved.iter().map(|cap| (cap.0.as_str(), cap)).collect::<BTreeMap<_, _>>();
        let mut seen = HashSet::new();
        let upsert = format!("INSERT INTO redrouter_learned_queue_caps ({key}, cap_requests, cap_window_ms, learned_at_ms) VALUES ($1,$2,$3,$4) ON CONFLICT ({key}) DO UPDATE SET cap_requests=$2,cap_window_ms=$3,learned_at_ms=$4");
        for item @ (connection, cap, at) in caps {
            if !seen.insert(connection.as_str()) {
                return Err("duplicate learned queue cap");
            }
            let before = prior.get(connection.as_str()).copied();
            let existing = current.get(connection.as_str()).copied();
            if before == Some(item) || (existing != before && existing.is_some_and(|row| row.2 >= *at)) {
                continue;
            }
            UsageQuery::new(upsert.as_str())
                .bind(connection)
                .bind(i64::from(cap.requests))
                .bind(i64::try_from(cap.window_ms).unwrap_or(i64::MAX))
                .bind(i64::try_from(*at).unwrap_or(i64::MAX))
                .execute(db)
                .await?;
        }
        // A limiter reset can remove the cap this process saw, never a
        // replacement learned by another process after our last read.
        for (id, original) in prior {
            if !seen.contains(id) && current.get(id).copied() == Some(original) {
                UsageQuery::new(format!("DELETE FROM redrouter_learned_queue_caps WHERE {key}=$1"))
                    .bind(id).execute(db).await?;
            }
        }
        Ok(())
    }).await
}

pub(crate) async fn load(
    database: &crate::storage::Database,
) -> Result<Vec<LearnedCap>, &'static str> {
    read_caps(&mut open(database).await?).await
}

async fn read_caps(db: &mut UsageSession) -> Result<Vec<LearnedCap>, &'static str> {
    let key = connection_column(db);
    let rows = UsageQuery::new(format!("SELECT {key}, cap_requests, cap_window_ms, learned_at_ms FROM redrouter_learned_queue_caps"))
        .fetch_all(db).await?;
    let mut caps = Vec::with_capacity(rows.len());
    for row in rows {
        let (Ok(requests), Ok(window_ms), Ok(at)) = (
            u32::try_from(row.get::<i64>("cap_requests")?),
            u64::try_from(row.get::<i64>("cap_window_ms")?),
            u64::try_from(row.get::<i64>("learned_at_ms")?),
        ) else {
            continue;
        };
        caps.push((
            row.get::<String>(key)?,
            crate::request_cap::RequestCap {
                requests,
                window_ms,
            },
            at,
        ));
    }
    caps.sort_unstable_by(|a, b| a.0.cmp(&b.0));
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
    /// Retry a failed startup read before allowing any writes. Never
    /// treat an unavailable backend as an empty snapshot.
    pub fn spawn_learned_queue_limits(&self) {
        let weak = Arc::downgrade(&self.0);
        tokio::spawn(async move {
            let mut persisted = loop {
                let Some(inner) = weak.upgrade() else { return };
                match load(&inner.database).await {
                    Ok(caps) => {
                        crate::request_queue::restore_learned_caps(caps.clone(), now_ms());
                        break caps;
                    }
                    Err(error) => eprintln!("Learned queue caps unavailable: {error}"),
                }
                drop(inner);
                tokio::time::sleep(PERSIST_INTERVAL).await;
            };
            loop {
                tokio::time::sleep(PERSIST_INTERVAL).await;
                let Some(inner) = weak.upgrade() else { return };
                let caps = crate::request_queue::learned_caps();
                if caps != persisted {
                    match write_caps(&inner.database, Some(&persisted), &caps).await {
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

    use crate::storage::{Backend, Database};

    #[tokio::test]
    async fn sqlite_learned_queue_caps() {
        let folder = tempfile::TempDir::new().unwrap();
        let file = url::Url::from_file_path(folder.path().join("caps.sqlite")).unwrap();
        let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
        exercise_learned_queue_caps(Backend::Sqlite, &url).await;
    }

    #[tokio::test]
    #[ignore = "requires a disposable RedDB database"]
    async fn remote_learned_queue_caps() {
        assert_eq!(
            std::env::var("RED_ROUTER_TEST_DISPOSABLE").as_deref(),
            Ok("1")
        );
        let url = std::env::var("RED_ROUTER_TEST_REDDB_URL")
            .expect("provide a disposable RedDB database");
        exercise_learned_queue_caps(Backend::ReddbRemote, &url).await;
    }

    #[tokio::test]
    #[ignore = "requires a disposable PostgreSQL database"]
    async fn postgres_learned_queue_caps() {
        assert_eq!(
            std::env::var("RED_ROUTER_TEST_DISPOSABLE").as_deref(),
            Ok("1")
        );
        let url = std::env::var("RED_ROUTER_TEST_POSTGRES_URL")
            .expect("provide a disposable PostgreSQL database");
        exercise_learned_queue_caps(Backend::Postgres, &url).await;
    }

    async fn exercise_learned_queue_caps(backend: Backend, url: &str) {
        let db = Database::connect(backend, url).await.unwrap();
        // Never overwrite an existing installation, even in an opt-in test.
        assert!(load(&db).await.unwrap().is_empty());
        let cap = |id: &str, requests, at| {
            (
                id.to_owned(),
                crate::request_cap::RequestCap {
                    requests,
                    window_ms: 60_000,
                },
                at,
            )
        };
        let a = cap("queue-a", 5, 1_700_000_000_001);
        let b = cap("queue-b", 3, 1_700_000_000_002);
        let newer = cap("queue-a", 9, 1_700_000_000_003);
        store(&db, std::slice::from_ref(&a)).await.unwrap();
        db.close().await.unwrap();
        let db = Database::connect(backend, url).await.unwrap();
        let first = load(&db).await.unwrap();
        assert_eq!(first, [a.clone()]);

        // A failed replacement rolls back both the delete and the first insert.
        assert_eq!(
            store(&db, &[b.clone(), b.clone()]).await,
            Err("duplicate learned queue cap")
        );
        assert_eq!(load(&db).await.unwrap(), first);

        let peer = Database::connect(backend, url).await.unwrap();
        let stale = load(&peer).await.unwrap();
        write_caps(&db, Some(&first), std::slice::from_ref(&newer))
            .await
            .unwrap();
        // A stale replica resets A and learns B. Its reset must not discard
        // the newer A. Both records must survive a fresh connection.
        write_caps(&peer, Some(&stale), std::slice::from_ref(&b))
            .await
            .unwrap();
        assert_eq!(load(&db).await.unwrap(), [newer.clone(), b.clone()]);
        write_caps(&peer, Some(std::slice::from_ref(&b)), &[])
            .await
            .unwrap();
        assert_eq!(load(&db).await.unwrap(), [newer]);
        store(&db, &[]).await.unwrap();
        assert!(load(&peer).await.unwrap().is_empty());
        peer.close().await.unwrap();
        db.close().await.unwrap();
        assert!(load(&db).await.is_err());
        assert!(store(&db, &[a]).await.is_err());
    }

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
