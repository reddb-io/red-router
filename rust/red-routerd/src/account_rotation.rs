//! Account selection inside one provider pool, ported from the legacy
//! `getProviderCredentials` strategies (src/sse/services/auth.ts): the global
//! `fallbackStrategy` with per-provider `providerStrategies` overrides.
//!
//! The selected account goes first; the remaining accounts follow as the
//! fallback order. Rotation state (last use per account, the sticky
//! round-robin streak, the strict-random deck) lives in memory per
//! tenant and provider, as the legacy per-connection fields do per process.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Mutex;

/// Legacy default sticky round-robin limit.
pub(crate) const DEFAULT_STICKY_LIMIT: u32 = 3;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AccountStrategy {
    /// Priority order (legacy default).
    #[default]
    FillFirst,
    /// Priority order (the legacy strategy sorts by priority).
    CostOptimized,
    /// Stay on the most recent account for the sticky limit, then move to the
    /// least recently used one.
    RoundRobin,
    /// Always the least recently used account.
    LeastUsed,
    /// A uniformly random account.
    Random,
    /// Each account once per shuffled deck.
    StrictRandom,
    /// Power of two choices: two random accounts, the healthier wins (legacy
    /// `compareP2CConnections`).
    P2c,
    /// Health ranked (legacy `rankByHealth`, `account_health`).
    Health,
    /// The quota closest to being lost first (legacy `expiry-first`).
    ExpiryFirst,
}

impl AccountStrategy {
    /// The legacy strategy names this port supports.
    pub(crate) fn parse_legacy(value: &str) -> Option<Self> {
        match value {
            "fill-first" => Some(Self::FillFirst),
            "cost-optimized" => Some(Self::CostOptimized),
            "round-robin" => Some(Self::RoundRobin),
            "least-used" => Some(Self::LeastUsed),
            "random" => Some(Self::Random),
            "strict-random" => Some(Self::StrictRandom),
            "p2c" => Some(Self::P2c),
            "health" => Some(Self::Health),
            "expiry-first" => Some(Self::ExpiryFirst),
            // No legacy branch reads them: getProviderCredentials falls through
            // to its fill-first default.
            "priority" | "weighted" => Some(Self::FillFirst),
            _ => None,
        }
    }
}

#[derive(Default)]
struct Pool {
    last_used: HashMap<String, u64>,
    current: Option<String>,
    streak: u32,
    deck: Vec<String>,
    draws: u64,
}

#[derive(Default)]
pub(crate) struct AccountRotation {
    pools: Mutex<HashMap<(String, String), Pool>>,
}

fn random_index(len: usize) -> usize {
    let mut bytes = [0_u8; 8];
    if getrandom::fill(&mut bytes).is_err() {
        return 0;
    }
    (u64::from_le_bytes(bytes) % len as u64) as usize
}

/// Least recently used first: never-used accounts in priority order, then
/// the oldest use.
fn lru_order(ids: &[String], last_used: &HashMap<String, u64>) -> Vec<String> {
    let mut ordered: Vec<(usize, &String)> = ids.iter().enumerate().collect();
    ordered.sort_by_key(|(index, id)| (last_used.get(*id).copied().unwrap_or(0), *index));
    ordered.into_iter().map(|(_, id)| id.clone()).collect()
}

/// Legacy least-used (#12279): accounts without backoff first, then least
/// recently used, so a failover does not land on an account that just
/// failed and recovered from its cooldown.
fn least_used(ids: &[String], last_used: &HashMap<String, u64>, backoff: &[u32]) -> String {
    ids.iter()
        .enumerate()
        .min_by_key(|(index, id)| {
            (
                backoff.get(*index).copied().unwrap_or(0),
                last_used.get(*id).copied().unwrap_or(0),
                *index,
            )
        })
        .map(|(_, id)| id.clone())
        .unwrap_or_default()
}

/// What the health-ranked strategies read about each account of a pool, in
/// the pool's order.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct AccountSignals {
    /// The account priority (0 unset).
    pub priority: i64,
    pub backoff_level: u32,
    /// The status of the account's last failure, cleared by a success.
    pub last_status: Option<u16>,
    /// Below the quota preflight threshold.
    pub quota_blocked: bool,
    /// The quota is used up.
    pub quota_exhausted: bool,
    /// The tightest remaining quota percentage, if any window reports one.
    pub quota_headroom_percent: Option<f64>,
    /// Quota windows: remaining fraction and reset time (0 when unknown).
    pub quota_windows: Vec<(f64, i64)>,
}

/// Legacy `priority || 999`.
fn priority_rank(priority: i64) -> i64 {
    if priority == 0 {
        999
    } else {
        priority
    }
}

/// Legacy `getConnectionErrorPenalty` over the last failure status.
fn error_penalty(last_status: Option<u16>) -> f64 {
    match last_status {
        None => 0.0,
        Some(429) => 30.0,
        Some(401 | 403) => 24.0,
        Some(status) if status >= 500 => 16.0,
        Some(_) => 6.0,
    }
}

/// Legacy `getConnectionRecencyPenalty`.
fn recency_penalty(last_used_ms: Option<u64>, now_ms: u64) -> f64 {
    match last_used_ms.map(|used| now_ms.saturating_sub(used)) {
        None => 0.0,
        Some(age) if age < 15_000 => 3.0,
        Some(age) if age < 60_000 => 2.0,
        Some(age) if age < 300_000 => 1.0,
        Some(_) => 0.0,
    }
}

/// Legacy `getP2CConnectionScore`: lower is healthier.
fn p2c_score(signals: &AccountSignals, streak: u32, last_used_ms: Option<u64>, now_ms: u64) -> f64 {
    let quota_penalty = match signals.quota_headroom_percent {
        Some(headroom) => {
            ((100.0 - headroom) / 8.0).round()
                + if headroom <= 10.0 {
                    10.0
                } else if headroom <= 25.0 {
                    4.0
                } else {
                    0.0
                }
        }
        None if !signals.quota_blocked && !signals.quota_exhausted => 4.0,
        None => 0.0,
    };
    (if signals.quota_exhausted { 200.0 } else { 0.0 })
        + (if signals.quota_blocked { 80.0 } else { 0.0 })
        + error_penalty(signals.last_status)
        + f64::from(signals.backoff_level.saturating_mul(8).min(40))
        + quota_penalty
        + f64::from(streak.saturating_mul(2).min(12))
        + recency_penalty(last_used_ms, now_ms)
        + (signals.priority.max(0) - 1).min(6) as f64
}

/// Legacy `resolveExpiryFirstConfig` defaults.
const EXPIRY_FIRST_TIE_BAND: f64 = 0.05;
const EXPIRY_FIRST_MIN_HOURS: f64 = 0.25;
const EXPIRY_FIRST_EXHAUSTED_FLOOR: f64 = 0.01;

/// Legacy `scoreExpiryFirstQuota`: how much quota the account must spend per
/// hour not to lose it at the next reset; 0 when exhausted or unknown.
fn expiry_first_score(signals: &AccountSignals, now_ms: u64) -> f64 {
    if signals.quota_exhausted || signals.quota_windows.is_empty() {
        return 0.0;
    }
    let usable = signals
        .quota_windows
        .iter()
        .map(|(remaining, _)| remaining.clamp(0.0, 1.0))
        .fold(1.0, f64::min);
    let until_reset = signals
        .quota_windows
        .iter()
        .filter(|(_, reset)| *reset > 0)
        .map(|(_, reset)| *reset - i64::try_from(now_ms).unwrap_or(i64::MAX))
        .min();
    if usable <= EXPIRY_FIRST_EXHAUSTED_FLOOR {
        return 0.0;
    }
    let Some(until_reset) = until_reset else {
        return usable;
    };
    let hours = (until_reset as f64 / 3_600_000.0).max(EXPIRY_FIRST_MIN_HOURS);
    usable / hours
}

impl AccountRotation {
    /// Order a pool's accounts with what the health-ranked strategies read
    /// (`signals`, in `ids` order). The other strategies ignore it but the
    /// backoff levels.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn order_with_signals(
        &self,
        pool_key: (&str, &str),
        ids: &[String],
        strategy: AccountStrategy,
        sticky_limit: u32,
        signals: &[AccountSignals],
        model: &str,
        now_ms: u64,
    ) -> Vec<String> {
        match strategy {
            AccountStrategy::P2c | AccountStrategy::Health | AccountStrategy::ExpiryFirst
                if ids.len() > 1 && signals.len() == ids.len() => {}
            _ => {
                let backoff: Vec<u32> = signals.iter().map(|signal| signal.backoff_level).collect();
                return self.order(pool_key, ids, strategy, sticky_limit, &backoff, now_ms);
            }
        }
        if strategy == AccountStrategy::Health {
            // Legacy: the ranked list; a fallback re-ranks without the failed
            // account, which keeps this order.
            return crate::account_health::rank_by_health(
                ids,
                model,
                now_ms,
                crate::account_health::HEALTH_EXPLORE_RATE,
                &mut crate::account_health::random_unit,
            );
        }
        let Ok(mut pools) = self.pools.lock() else {
            return ids.to_vec();
        };
        let pool = pools
            .entry((pool_key.0.to_owned(), pool_key.1.to_owned()))
            .or_default();
        let last_used = |index: usize| pool.last_used.get(&ids[index]).map(|stamp| stamp / 1_000);
        let streak = |index: usize| {
            if pool.current.as_deref() == Some(ids[index].as_str()) {
                pool.streak
            } else {
                0
            }
        };
        // Each fallback selects again among the accounts left, as the legacy
        // selection runs again without the failed account.
        let mut remaining: Vec<usize> = (0..ids.len()).collect();
        let mut ordered = Vec::with_capacity(ids.len());
        while !remaining.is_empty() {
            let chosen = match strategy {
                AccountStrategy::P2c => {
                    let score = |index: usize| {
                        (
                            p2c_score(&signals[index], streak(index), last_used(index), now_ms),
                            signals[index].quota_headroom_percent.unwrap_or(-1.0),
                        )
                    };
                    let compare = |a: usize, b: usize| {
                        let (a_score, a_headroom) = score(a);
                        let (b_score, b_headroom) = score(b);
                        a_score
                            .total_cmp(&b_score)
                            .then(b_headroom.total_cmp(&a_headroom))
                            .then(
                                priority_rank(signals[a].priority)
                                    .cmp(&priority_rank(signals[b].priority)),
                            )
                            .then(ids[a].cmp(&ids[b]))
                    };
                    if remaining.len() <= 2 {
                        let mut best = remaining[0];
                        for candidate in remaining.iter().copied().skip(1) {
                            if compare(candidate, best).is_lt() {
                                best = candidate;
                            }
                        }
                        best
                    } else {
                        let first = random_index(remaining.len());
                        let mut second = random_index(remaining.len() - 1);
                        if second >= first {
                            second += 1;
                        }
                        let (a, b) = (remaining[first], remaining[second]);
                        if compare(a, b).is_le() {
                            a
                        } else {
                            b
                        }
                    }
                }
                _ => {
                    let mut scored: Vec<(usize, f64)> = remaining
                        .iter()
                        .map(|index| (*index, expiry_first_score(&signals[*index], now_ms)))
                        .collect();
                    scored.sort_by(|(a, a_score), (b, b_score)| {
                        b_score.total_cmp(a_score).then(
                            priority_rank(signals[*a].priority)
                                .cmp(&priority_rank(signals[*b].priority)),
                        )
                    });
                    let best = scored[0].1;
                    if best <= 0.0 {
                        remaining[0]
                    } else {
                        let mut tied: Vec<usize> = scored
                            .iter()
                            .filter(|(_, score)| (best - score) / best <= EXPIRY_FIRST_TIE_BAND)
                            .map(|(index, _)| *index)
                            .collect();
                        // Equivalent accounts rotate least recently used.
                        tied.sort_by(|a, b| {
                            signals[*a]
                                .backoff_level
                                .cmp(&signals[*b].backoff_level)
                                .then_with(|| match (last_used(*a), last_used(*b)) {
                                    (None, None) => priority_rank(signals[*a].priority)
                                        .cmp(&priority_rank(signals[*b].priority)),
                                    (None, Some(_)) => std::cmp::Ordering::Less,
                                    (Some(_), None) => std::cmp::Ordering::Greater,
                                    (Some(a), Some(b)) => a.cmp(&b),
                                })
                        });
                        tied[0]
                    }
                }
            };
            ordered.push(chosen);
            remaining.retain(|index| *index != chosen);
        }
        if strategy == AccountStrategy::ExpiryFirst {
            // Legacy expiry-first commits `lastUsedAt`, which its tie band reads.
            pool.draws += 1;
            let stamp = now_ms
                .max(1)
                .saturating_mul(1_000)
                .saturating_add(pool.draws);
            pool.last_used.insert(ids[ordered[0]].clone(), stamp);
            pool.last_used.retain(|id, _| ids.contains(id));
        }
        ordered
            .into_iter()
            .map(|index| ids[index].clone())
            .collect()
    }

    /// Order a pool's accounts (`ids`, in priority order) for one request
    /// and record the selection, as the legacy selection commits `lastUsedAt`.
    pub(crate) fn order(
        &self,
        (tenant, provider): (&str, &str),
        ids: &[String],
        strategy: AccountStrategy,
        sticky_limit: u32,
        backoff: &[u32],
        now_ms: u64,
    ) -> Vec<String> {
        if ids.len() <= 1
            || matches!(
                strategy,
                AccountStrategy::FillFirst | AccountStrategy::CostOptimized
            )
        {
            return ids.to_vec();
        }
        let Ok(mut pools) = self.pools.lock() else {
            return ids.to_vec();
        };
        let pool = pools
            .entry((tenant.to_owned(), provider.to_owned()))
            .or_default();
        let selected = match strategy {
            AccountStrategy::FillFirst | AccountStrategy::CostOptimized => unreachable!(),
            // Without signals the health-ranked strategies keep the priority
            // order's first account.
            AccountStrategy::P2c | AccountStrategy::Health | AccountStrategy::ExpiryFirst => {
                ids[0].clone()
            }
            AccountStrategy::RoundRobin => {
                let current = pool
                    .current
                    .clone()
                    .filter(|id| ids.contains(id) && pool.last_used.contains_key(id));
                match current {
                    Some(id) if pool.streak < sticky_limit => {
                        pool.streak += 1;
                        id
                    }
                    _ => {
                        pool.streak = 1;
                        lru_order(ids, &pool.last_used)[0].clone()
                    }
                }
            }
            AccountStrategy::LeastUsed => least_used(ids, &pool.last_used, backoff),
            AccountStrategy::Random => ids[random_index(ids.len())].clone(),
            AccountStrategy::StrictRandom => {
                pool.deck.retain(|id| ids.contains(id));
                if pool.deck.is_empty() {
                    pool.deck = ids.to_vec();
                    // Fisher-Yates shuffle of the new deck.
                    for index in (1..pool.deck.len()).rev() {
                        pool.deck.swap(index, random_index(index + 1));
                    }
                }
                pool.deck.remove(0)
            }
        };
        // Strictly increasing within a pool so ties never hide an order.
        pool.draws += 1;
        let stamp = now_ms
            .max(1)
            .saturating_mul(1_000)
            .saturating_add(pool.draws);
        pool.last_used.insert(selected.clone(), stamp);
        pool.last_used.retain(|id, _| ids.contains(id));
        pool.current = Some(selected.clone());
        let rest = match strategy {
            AccountStrategy::RoundRobin | AccountStrategy::LeastUsed => {
                lru_order(ids, &pool.last_used)
            }
            _ => ids.to_vec(),
        };
        std::iter::once(selected.clone())
            .chain(rest.into_iter().filter(|id| *id != selected))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids() -> Vec<String> {
        ["a", "b", "c"].map(str::to_owned).to_vec()
    }

    #[test]
    fn fill_first_keeps_priority_order() {
        let rotation = AccountRotation::default();
        for strategy in [AccountStrategy::FillFirst, AccountStrategy::CostOptimized] {
            assert_eq!(
                rotation.order(("t", "p"), &ids(), strategy, 3, &[], 1),
                ids()
            );
        }
    }

    #[test]
    fn round_robin_stays_for_the_sticky_limit_then_moves_to_the_least_recent() {
        let rotation = AccountRotation::default();
        let first = |now| {
            rotation.order(("t", "p"), &ids(), AccountStrategy::RoundRobin, 2, &[], now)[0].clone()
        };
        assert_eq!(first(1), "a");
        assert_eq!(first(2), "a");
        // The streak reached the limit: the least recently used account next.
        assert_eq!(first(3), "b");
        assert_eq!(first(4), "b");
        assert_eq!(first(5), "c");
        assert_eq!(first(6), "c");
        assert_eq!(first(7), "a");
        // The fallback order behind the selection is least recent first.
        let order = rotation.order(("t", "p"), &ids(), AccountStrategy::RoundRobin, 2, &[], 8);
        assert_eq!(order, ["a", "b", "c"]);
        // Pools are independent.
        assert_eq!(
            rotation.order(
                ("t", "other"),
                &ids(),
                AccountStrategy::RoundRobin,
                2,
                &[],
                9
            )[0],
            "a"
        );
    }

    #[test]
    fn least_used_cycles_and_strict_random_uses_each_account_once_per_deck() {
        let rotation = AccountRotation::default();
        let firsts: Vec<String> = (1..=3)
            .map(|now| {
                rotation.order(("t", "p"), &ids(), AccountStrategy::LeastUsed, 3, &[], now)[0]
                    .clone()
            })
            .collect();
        assert_eq!(firsts, ["a", "b", "c"]);
        // An account with backoff comes after every account without, however
        // long ago it was used (legacy #12279).
        let rotation = AccountRotation::default();
        let firsts: Vec<String> = (1..=3)
            .map(|now| {
                rotation.order(
                    ("t", "p"),
                    &ids(),
                    AccountStrategy::LeastUsed,
                    3,
                    &[1, 0, 0],
                    now,
                )[0]
                .clone()
            })
            .collect();
        assert_eq!(firsts, ["b", "c", "b"]);

        let rotation = AccountRotation::default();
        let mut deck: Vec<String> = (1..=3)
            .map(|now| {
                rotation.order(
                    ("t", "p"),
                    &ids(),
                    AccountStrategy::StrictRandom,
                    3,
                    &[],
                    now,
                )[0]
                .clone()
            })
            .collect();
        deck.sort();
        assert_eq!(deck, ids());
        let order = rotation.order(("t", "p"), &ids(), AccountStrategy::Random, 3, &[], 4);
        assert_eq!(order.len(), 3);
        assert!(ids().contains(&order[0]));
    }

    #[test]
    fn legacy_strategy_names_parse() {
        assert_eq!(
            AccountStrategy::parse_legacy("round-robin"),
            Some(AccountStrategy::RoundRobin)
        );
        assert_eq!(
            AccountStrategy::parse_legacy("p2c"),
            Some(AccountStrategy::P2c)
        );
        assert_eq!(
            AccountStrategy::parse_legacy("expiry-first"),
            Some(AccountStrategy::ExpiryFirst)
        );
        assert_eq!(
            AccountStrategy::parse_legacy("priority"),
            Some(AccountStrategy::FillFirst)
        );
        assert_eq!(AccountStrategy::parse_legacy("quota-share"), None);
    }

    fn signals(priority: i64) -> AccountSignals {
        AccountSignals {
            priority,
            ..AccountSignals::default()
        }
    }

    // Legacy compareP2CConnections: with two accounts the healthier wins.
    #[test]
    fn p2c_prefers_the_account_with_fewer_penalties() {
        let rotation = AccountRotation::default();
        let two = ["a", "b"].map(str::to_owned).to_vec();
        let mut limited = signals(1);
        limited.last_status = Some(429);
        let order = rotation.order_with_signals(
            ("t", "p2c"),
            &two,
            AccountStrategy::P2c,
            3,
            &[limited, signals(2)],
            "m",
            1_000_000,
        );
        assert_eq!(order, ["b", "a"]);
        // Equal scores: more quota headroom, then priority.
        let mut roomy = signals(2);
        roomy.quota_headroom_percent = Some(90.0);
        let mut tight = signals(1);
        tight.quota_headroom_percent = Some(50.0);
        assert_eq!(p2c_score(&roomy, 0, None, 0), 1.0 + 1.0);
        assert_eq!(p2c_score(&tight, 0, None, 0), 6.0 + 0.0);
        let order = rotation.order_with_signals(
            ("t", "p2c"),
            &two,
            AccountStrategy::P2c,
            3,
            &[tight, roomy],
            "m",
            1_000_000,
        );
        assert_eq!(order, ["b", "a"]);
        // Every account is ordered once, whatever the draw.
        let three = ids();
        let mut order = rotation.order_with_signals(
            ("t", "p2c"),
            &three,
            AccountStrategy::P2c,
            3,
            &[signals(1), signals(2), signals(3)],
            "m",
            1_000_000,
        );
        order.sort();
        assert_eq!(order, three);
    }

    // Legacy selectExpiryFirstConnection: the quota resetting soonest first;
    // without telemetry the priority order.
    #[test]
    fn expiry_first_spends_the_quota_closest_to_its_reset() {
        let rotation = AccountRotation::default();
        let now = 1_000_000_000_u64;
        let hour = 3_600_000_i64;
        let window = |remaining: f64, hours: i64| AccountSignals {
            quota_windows: vec![(remaining, now as i64 + hours * hour)],
            ..AccountSignals::default()
        };
        let order = rotation.order_with_signals(
            ("t", "expiry"),
            &ids(),
            AccountStrategy::ExpiryFirst,
            3,
            &[window(0.9, 100), window(0.8, 2), window(0.005, 1)],
            "m",
            now,
        );
        // b must burn 0.4/h, a 0.009/h; c is exhausted.
        assert_eq!(order, ["b", "a", "c"]);
        let none = rotation.order_with_signals(
            ("t", "expiry-none"),
            &ids(),
            AccountStrategy::ExpiryFirst,
            3,
            &[signals(0), signals(0), signals(0)],
            "m",
            now,
        );
        assert_eq!(none, ids());
        // Equivalent accounts rotate least recently used.
        let tied = [window(0.5, 10), window(0.5, 10), window(0.1, 10)];
        let first = rotation.order_with_signals(
            ("t", "expiry-tie"),
            &ids(),
            AccountStrategy::ExpiryFirst,
            3,
            &tied,
            "m",
            now,
        )[0]
        .clone();
        let second = rotation.order_with_signals(
            ("t", "expiry-tie"),
            &ids(),
            AccountStrategy::ExpiryFirst,
            3,
            &tied,
            "m",
            now + 1,
        )[0]
        .clone();
        assert_eq!((first.as_str(), second.as_str()), ("a", "b"));
    }
}
