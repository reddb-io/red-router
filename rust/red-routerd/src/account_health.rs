//! In-memory health of each (account, model) pair, ported from the legacy
//! `open-sse/services/providerHealth.ts`: an EWMA of the time to first token
//! and of the total latency, an EWMA error rate, and a breaker (three
//! consecutive failures open it for 30 s, doubling per failed trial, at most
//! five minutes). The `health` account strategy orders accounts by it.
//!
//! The legacy feeds it from finished requests; here every finished attempt
//! the request log records feeds it (`observe_attempt`): a clean 2xx is a
//! success with the streamed time to first chunk (a non-streamed answer's
//! duration), and an account-scoped failure status is a failure. Per process
//! and never persisted, as in the legacy: after a restart every pair is
//! untried.

use std::collections::{HashMap, VecDeque};
use std::sync::{LazyLock, Mutex};

const ALPHA: f64 = 0.3;
/// Consecutive failures that open the breaker.
const BREAKER_THRESHOLD: u32 = 3;
/// First open period; doubles per reopen.
const BREAKER_BASE_MS: u64 = 30_000;
const BREAKER_MAX_MS: u64 = 5 * 60_000;
/// Error rates closer than this rank as equal.
const ERROR_RATE_STEP: f64 = 0.1;
/// Times to first token within 25% of each other rank as equal.
const TTFT_TOLERANCE: f64 = 1.25;
const MAX_ENTRIES: usize = 5_000;
/// Legacy `HEALTH_EXPLORE_RATE` of the `health` account strategy.
pub(crate) const HEALTH_EXPLORE_RATE: f64 = 0.05;

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Entry {
    pub samples: u64,
    pub ttft_ms: Option<f64>,
    pub latency_ms: Option<f64>,
    pub error_rate: f64,
    pub consecutive_failures: u32,
    pub open_until: u64,
    pub open_ms: u64,
    pub last_at: u64,
}

type Key = (String, String);

#[derive(Default)]
struct Store {
    entries: HashMap<Key, Entry>,
    /// Insertion order, for the legacy oldest-first eviction.
    order: VecDeque<Key>,
}

static STORE: LazyLock<Mutex<Store>> = LazyLock::new(|| Mutex::new(Store::default()));

fn key(connection: &str, model: &str) -> Key {
    (
        connection.to_owned(),
        if model.is_empty() { "*" } else { model }.to_owned(),
    )
}

fn ewma(previous: Option<f64>, value: f64) -> f64 {
    previous.map_or(value, |previous| previous + ALPHA * (value - previous))
}

impl Store {
    fn entry(&mut self, key: Key) -> &mut Entry {
        if !self.entries.contains_key(&key) {
            if self.entries.len() >= MAX_ENTRIES {
                if let Some(oldest) = self.order.pop_front() {
                    self.entries.remove(&oldest);
                }
            }
            self.order.push_back(key.clone());
        }
        self.entries.entry(key).or_default()
    }
}

/// A request on this account and model answered.
pub(crate) fn record_success(
    connection: &str,
    model: &str,
    ttft_ms: Option<f64>,
    latency_ms: Option<f64>,
    now: u64,
) {
    if connection.is_empty() || connection == "noauth" {
        return;
    }
    let Ok(mut store) = STORE.lock() else {
        return;
    };
    let entry = store.entry(key(connection, model));
    entry.samples += 1;
    if let Some(ttft) = ttft_ms.filter(|value| value.is_finite() && *value >= 0.0) {
        entry.ttft_ms = Some(ewma(entry.ttft_ms, ttft));
    }
    if let Some(latency) = latency_ms.filter(|value| value.is_finite() && *value >= 0.0) {
        entry.latency_ms = Some(ewma(entry.latency_ms, latency));
    }
    entry.error_rate = ewma(Some(entry.error_rate), 0.0);
    entry.consecutive_failures = 0;
    entry.open_until = 0;
    entry.open_ms = 0;
    entry.last_at = now;
}

/// A request on this account and model failed in a way that says something
/// about the account.
pub(crate) fn record_failure(connection: &str, model: &str, now: u64) {
    if connection.is_empty() || connection == "noauth" {
        return;
    }
    let Ok(mut store) = STORE.lock() else {
        return;
    };
    let entry = store.entry(key(connection, model));
    entry.samples += 1;
    entry.error_rate = ewma(Some(entry.error_rate), 1.0);
    entry.consecutive_failures += 1;
    entry.last_at = now;
    if entry.consecutive_failures >= BREAKER_THRESHOLD {
        // A failed half-open trial reopens for twice as long.
        entry.open_ms = if entry.open_ms == 0 {
            BREAKER_BASE_MS
        } else {
            entry.open_ms.saturating_mul(2).min(BREAKER_MAX_MS)
        };
        entry.open_until = now.saturating_add(entry.open_ms);
    }
}

/// Whether a failed attempt status speaks about the account (legacy:
/// `recordFailure` when the fallback classification moves on, which leaves
/// out request-scoped answers).
fn account_failure(status: u16) -> bool {
    status == 0 || matches!(status, 401 | 402 | 403 | 408 | 429) || status >= 500
}

/// Feed one finished attempt of the request log.
pub(crate) fn observe_attempt(attempt: &crate::request_log::Attempt, now: u64) {
    if attempt.provider_id.is_empty() {
        return;
    }
    if (200..300).contains(&attempt.status) {
        // Legacy streaming stats skip interrupted or aborted streams; a
        // success the request moved past is not an answer either.
        if !attempt.error.is_empty() {
            return;
        }
        let latency = attempt.duration_ms as f64;
        let ttft = if attempt.stream {
            attempt.ttft_ms.map(|value| value as f64)
        } else {
            Some(latency)
        };
        record_success(
            &attempt.provider_id,
            &attempt.model,
            ttft,
            Some(latency),
            now,
        );
    } else if account_failure(attempt.status) {
        record_failure(&attempt.provider_id, &attempt.model, now);
    }
}

/// Legacy `breakerState` as its rank: closed 0, half-open 1, open 2.
fn breaker_rank(entry: Option<&Entry>, now: u64) -> u8 {
    match entry {
        Some(entry) if entry.open_ms != 0 => {
            if entry.open_until > now {
                2
            } else {
                1
            }
        }
        _ => 0,
    }
}

/// Legacy `rankByHealth`: accounts best first for a model. Untried accounts
/// first (so each gets measured), then breaker, error rate and time to first
/// token; ties keep the input (priority) order. With probability `explore`
/// the first healthy account swaps with a random other healthy one.
pub(crate) fn rank_by_health(
    ids: &[String],
    model: &str,
    now: u64,
    explore: f64,
    random: &mut dyn FnMut() -> f64,
) -> Vec<String> {
    let entries: Vec<Option<Entry>> = match STORE.lock() {
        Ok(store) => ids
            .iter()
            .map(|id| store.entries.get(&key(id, model)).cloned())
            .collect(),
        Err(_) => vec![None; ids.len()],
    };
    rank(ids, &entries, now, explore, random)
}

fn rank(
    ids: &[String],
    entries: &[Option<Entry>],
    now: u64,
    explore: f64,
    random: &mut dyn FnMut() -> f64,
) -> Vec<String> {
    struct Scored {
        index: usize,
        untried: bool,
        breaker: u8,
        error_bucket: i64,
        ttft: Option<f64>,
    }
    let mut scored: Vec<Scored> = entries
        .iter()
        .enumerate()
        .map(|(index, entry)| Scored {
            index,
            untried: entry.as_ref().is_none_or(|entry| entry.samples == 0),
            breaker: breaker_rank(entry.as_ref(), now),
            error_bucket: entry.as_ref().map_or(0, |entry| {
                (entry.error_rate / ERROR_RATE_STEP).round() as i64
            }),
            ttft: entry
                .as_ref()
                .and_then(|entry| entry.ttft_ms.or(entry.latency_ms)),
        })
        .collect();
    let fastest = scored
        .iter()
        .filter_map(|scored| scored.ttft)
        .fold(None, |fastest: Option<f64>, ttft| {
            Some(fastest.map_or(ttft, |fastest| fastest.min(ttft)))
        });
    let ttft_bucket = |ttft: Option<f64>| -> i64 {
        match (ttft, fastest) {
            (Some(ttft), Some(fastest)) if fastest != 0.0 => {
                ((ttft.max(1.0) / fastest.max(1.0)).ln() / TTFT_TOLERANCE.ln()).floor() as i64
            }
            _ => 0,
        }
    };
    scored.sort_by(|a, b| {
        b.untried
            .cmp(&a.untried)
            .then(a.breaker.cmp(&b.breaker))
            .then(a.error_bucket.cmp(&b.error_bucket))
            .then(ttft_bucket(a.ttft).cmp(&ttft_bucket(b.ttft)))
            .then(a.index.cmp(&b.index))
    });
    let mut ranked: Vec<String> = scored
        .iter()
        .map(|scored| ids[scored.index].clone())
        .collect();
    if explore > 0.0 && ranked.len() > 1 && random() < explore {
        let healthy = scored.iter().filter(|scored| scored.breaker == 0).count();
        if healthy > 1 {
            let pick = 1 + (random() * (healthy - 1) as f64).floor() as usize;
            let last = ranked.len() - 1;
            ranked.swap(0, pick.min(last));
        }
    }
    ranked
}

/// A uniform random number in [0, 1).
pub(crate) fn random_unit() -> f64 {
    let mut bytes = [0_u8; 8];
    if getrandom::fill(&mut bytes).is_err() {
        return 1.0;
    }
    (u64::from_le_bytes(bytes) >> 11) as f64 / (1_u64 << 53) as f64
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_owned()).collect()
    }

    fn measured(samples: u64, ttft: f64, error_rate: f64) -> Option<Entry> {
        Some(Entry {
            samples,
            ttft_ms: Some(ttft),
            latency_ms: Some(ttft),
            error_rate,
            ..Entry::default()
        })
    }

    // tests/unit/provider-health.test.ts semantics.
    #[test]
    fn accounts_rank_untried_first_then_by_breaker_errors_and_speed() {
        let never = &mut || 1.0;
        let accounts = ids(&["slow", "fast", "fresh", "failing"]);
        let failing = Entry {
            samples: 3,
            error_rate: 0.66,
            consecutive_failures: 3,
            open_ms: 30_000,
            open_until: 2_000,
            ..Entry::default()
        };
        let ranked = rank(
            &accounts,
            &[
                measured(5, 900.0, 0.0),
                measured(5, 300.0, 0.0),
                None,
                Some(failing.clone()),
            ],
            1_000,
            0.0,
            never,
        );
        assert_eq!(ranked, ["fresh", "fast", "slow", "failing"]);
        // TTFTs within the tolerance tie and keep the priority order.
        let ranked = rank(
            &ids(&["a", "b"]),
            &[measured(2, 320.0, 0.0), measured(2, 300.0, 0.0)],
            0,
            0.0,
            never,
        );
        assert_eq!(ranked, ["a", "b"]);
        // Once the open period is over the breaker is half-open: still behind
        // a closed one, ahead of an open one.
        let mut open = failing.clone();
        open.open_until = 10_000;
        let ranked = rank(
            &ids(&["half", "open", "ok"]),
            &[Some(failing), Some(open), measured(1, 500.0, 0.2)],
            5_000,
            0.0,
            never,
        );
        assert_eq!(ranked, ["ok", "half", "open"]);
    }

    #[test]
    fn exploration_swaps_the_leader_with_another_healthy_account() {
        let mut draws = vec![0.0, 0.99].into_iter();
        let mut random = move || draws.next().unwrap_or(0.0);
        let ranked = rank(
            &ids(&["a", "b", "c"]),
            &[
                measured(1, 100.0, 0.0),
                measured(1, 100.0, 0.0),
                measured(1, 100.0, 0.0),
            ],
            0,
            HEALTH_EXPLORE_RATE,
            &mut random,
        );
        assert_eq!(ranked, ["c", "b", "a"]);
    }

    #[test]
    fn failures_open_the_breaker_and_a_success_closes_it() {
        let connection = "health-test-connection";
        for now in 1..=3 {
            record_failure(connection, "m", now);
        }
        let entry = STORE.lock().unwrap().entries[&key(connection, "m")].clone();
        assert_eq!((entry.consecutive_failures, entry.open_ms), (3, 30_000));
        assert_eq!(breaker_rank(Some(&entry), 4), 2);
        record_failure(connection, "m", 40_000);
        let entry = STORE.lock().unwrap().entries[&key(connection, "m")].clone();
        assert_eq!(entry.open_ms, 60_000);
        record_success(connection, "m", Some(200.0), Some(400.0), 50_000);
        let entry = STORE.lock().unwrap().entries[&key(connection, "m")].clone();
        assert_eq!((entry.open_ms, entry.consecutive_failures), (0, 0));
        assert_eq!(entry.ttft_ms, Some(200.0));
        assert!(entry.error_rate < 1.0);
        assert!((0.0..1.0).contains(&random_unit()));
    }
}
