//! Outbound proxy set-aside and health (front 10, Track J2): the per-process
//! memory of registry proxies that just failed (legacy
//! `open-sse/utils/proxyRefusalMemory.ts`), the request outcomes that feed it
//! (`src/sse/handlers/proxyOutcomeMemory.ts`,
//! `open-sse/utils/proxyTransportOutcome.ts`), the pool ranking that reads it
//! (`eligibleMemberIndexes`, `firstEligibleFrom` and `rankPoolCandidates` in
//! `src/lib/db/proxies/rotation.ts`), the latency strategy
//! (`src/lib/db/proxyLatency.ts`), the fast-fail reachability probe
//! (`src/lib/proxyHealth.ts`), the webhook throttles
//! (`src/lib/proxyEvents/proxyTransitionBridge.ts`) and the per-proxy
//! counters behind the health route (`getProxyHealthStats`).
//!
//! Like the legacy, nothing here is persisted and no proxy status is
//! written: a set-aside member only moves to the back of its pool for a
//! period that doubles on each repeat, up to a cap. The legacy counters come
//! from `proxy_logs`; the daemon keeps them in hourly buckets in this
//! process instead (the latency strategy reads the same buckets).
//!
//! Not ported: per-member (Clash selector) refusals, the shared-egress
//! ranking signal (off by default; it reads `proxy_logs` egress addresses),
//! the `slow` evidence (fed only by the opencode executor's own account
//! rotation), the health scheduler's sweep verdicts and blocked history, and
//! the probe's in-flight abort (an unreachable proxy fails the attempt at the
//! client's connect timeout instead).
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};

/// Legacy `ProxyRefusalKind`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum RefusalKind {
    ProxyUnreachable,
    IpQuota429,
    Transport,
    Slow,
}

/// Legacy `REFUSAL_KINDS`, in their declaration order.
const KINDS: [RefusalKind; 4] = [
    RefusalKind::ProxyUnreachable,
    RefusalKind::IpQuota429,
    RefusalKind::Transport,
    RefusalKind::Slow,
];

impl RefusalKind {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::ProxyUnreachable => "proxy_unreachable",
            Self::IpQuota429 => "ip_quota_429",
            Self::Transport => "transport",
            Self::Slow => "slow",
        }
    }

    /// Legacy `REFUSAL_POLICIES`: the first period and the cap.
    fn policy(self) -> (i64, i64) {
        match self {
            Self::IpQuota429 => quota_policy(),
            _ => (60_000, 600_000),
        }
    }
}

const MAX_ENTRIES: usize = 1000;
const TRANSPORT_EVIDENCE_WINDOW_MS: i64 = 300_000;
const TRANSPORT_EVIDENCE_THRESHOLD: usize = 3;
const MAX_TRANSPORT_EVIDENCE: usize = 1000;
const TRANSPORT_MAX_MS: i64 = 600_000;

/// Legacy `readBoundedMs`: a number of milliseconds within bounds, else the
/// default.
pub(crate) fn bounded_ms(raw: Option<&str>, default: i64, min: i64, max: i64) -> i64 {
    let Some(raw) = raw.map(str::trim).filter(|raw| !raw.is_empty()) else {
        return default;
    };
    match raw.parse::<f64>() {
        Ok(value) if value.is_finite() => {
            let value = value.floor();
            if value < min as f64 || value > max as f64 {
                default
            } else {
                value as i64
            }
        }
        _ => default,
    }
}

/// The `ip_quota_429` curve from `PROXY_QUOTA_429_BASE_MS` and
/// `PROXY_QUOTA_429_MAX_MS`; a cap below the base falls back to the default
/// cap.
pub(crate) fn quota_policy_from(base: Option<&str>, max: Option<&str>) -> (i64, i64) {
    let base = bounded_ms(base, 300_000, 1_000, 3_600_000);
    let max = bounded_ms(max, 900_000, 1_000, 3_600_000);
    (base, if max < base { 900_000 } else { max })
}

fn quota_policy() -> (i64, i64) {
    static POLICY: OnceLock<(i64, i64)> = OnceLock::new();
    *POLICY.get_or_init(|| {
        quota_policy_from(
            std::env::var("PROXY_QUOTA_429_BASE_MS").ok().as_deref(),
            std::env::var("PROXY_QUOTA_429_MAX_MS").ok().as_deref(),
        )
    })
}

/// The period of a set-aside: `min(base * 2^(streak - 1), max)`.
fn period(kind: RefusalKind, streak: u32) -> i64 {
    let (base, max) = kind.policy();
    let factor = 1_i64
        .checked_shl(streak.saturating_sub(1))
        .filter(|factor| *factor > 0)
        .unwrap_or(i64::MAX);
    base.saturating_mul(factor).min(max)
}

/// Legacy `isFeatureFlagEnabled`: empty or unset takes the default (on).
pub(crate) fn flag_enabled(raw: Option<&str>) -> bool {
    match raw {
        None | Some("") => true,
        Some(value) => matches!(value, "true" | "1" | "yes"),
    }
}

/// The stored override of `PROXY_SKIP_RECENTLY_FAILED` (legacy
/// `feature_flags` row): 0 unset, 1 on, 2 off. Every proxy resolution
/// refreshes it from `redrouter_proxy_settings`.
static SKIP_OVERRIDE: AtomicU8 = AtomicU8::new(0);

pub(crate) fn set_skip_override(value: Option<bool>) {
    let stored = match value {
        None => 0,
        Some(true) => 1,
        Some(false) => 2,
    };
    SKIP_OVERRIDE.store(stored, Ordering::Relaxed);
}

/// Legacy `PROXY_SKIP_RECENTLY_FAILED`: the stored override, else the
/// environment, else on.
pub(crate) fn skip_recently_failed() -> bool {
    static FLAG: OnceLock<bool> = OnceLock::new();
    match SKIP_OVERRIDE.load(Ordering::Relaxed) {
        1 => true,
        2 => false,
        _ => *FLAG.get_or_init(|| {
            flag_enabled(std::env::var("PROXY_SKIP_RECENTLY_FAILED").ok().as_deref())
        }),
    }
}

/// Legacy `proxyEgressKey` for a registry entry: scheme, username, lower-case
/// host without IPv6 brackets and port (the scheme default when 0); never the
/// password. Edge relays, unknown schemes, a blank host or a bad port give
/// none.
pub(crate) fn egress_key(kind: &str, username: &str, host: &str, port: i64) -> Option<String> {
    let kind = kind.to_ascii_lowercase();
    let default = match kind.as_str() {
        "http" => 8080,
        "https" => 443,
        "socks5" => 1080,
        _ => return None,
    };
    if host.is_empty() {
        return None;
    }
    let host = crate::proxy_family::strip_ipv6_brackets(host).to_lowercase();
    let port = match port {
        0 => default,
        1..=65535 => port,
        _ => return None,
    };
    Some(format!("{kind}://{username}@{host}:{port}"))
}

/// Legacy `maskSegment` with its default two leading and trailing characters.
fn mask_segment(value: &str) -> String {
    let chars: Vec<char> = value.chars().collect();
    match chars.len() {
        0 => String::new(),
        1..=4 => format!("{}***", chars[0]),
        len => format!(
            "{}***{}",
            chars[..2].iter().collect::<String>(),
            chars[len - 2..].iter().collect::<String>()
        ),
    }
}

/// Legacy `maskEgressKey`: scheme and port verbatim, user and host masked.
pub(crate) fn mask_egress_key(key: &str) -> String {
    let split = |value: &str, separator: &str| -> (String, String) {
        match value.split_once(separator) {
            Some((head, tail)) => (head.to_owned(), tail.to_owned()),
            None => (value.to_owned(), String::new()),
        }
    };
    let (scheme, rest) = split(key, "://");
    let (authority, port) = split(&rest, ":");
    let (user, host) = if authority.contains('@') {
        split(&authority, "@")
    } else {
        (String::new(), authority)
    };
    let user = if user.is_empty() {
        String::new()
    } else {
        format!("{}@", mask_segment(&user))
    };
    format!("{scheme}://{user}{}:{port}", mask_segment(&host))
}

#[derive(Clone, Copy, Debug)]
struct Refusal {
    streak: u32,
    until: i64,
    seq: u64,
}

/// Legacy `ProxySetAsideSnapshot`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SetAside {
    pub(crate) kind: RefusalKind,
    pub(crate) set_aside_at: i64,
    pub(crate) ends_at: i64,
    pub(crate) streak: u32,
}

/// The legacy refusal store and its transport cross-evidence.
#[derive(Default)]
pub(crate) struct RefusalMemory {
    entries: HashMap<(RefusalKind, String), Refusal>,
    seq: u64,
    failures: VecDeque<(String, String, i64)>,
    successes: VecDeque<(String, String, i64)>,
}

impl RefusalMemory {
    /// Legacy `readState`: a state is dropped once its period ended more
    /// than twice the cap ago.
    fn read(&mut self, key: &str, kind: RefusalKind, now: i64) -> Option<Refusal> {
        let id = (kind, key.to_owned());
        let state = *self.entries.get(&id)?;
        if now - state.until >= 2 * kind.policy().1 {
            self.entries.remove(&id);
            return None;
        }
        Some(state)
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Legacy `noteProxyRefusal`: the new period, or none while the proxy is
    /// already set aside for this kind.
    pub(crate) fn note_refusal(&mut self, key: &str, kind: RefusalKind, now: i64) -> Option<i64> {
        let state = self.read(key, kind, now);
        if state.is_some_and(|state| state.until > now) {
            return None;
        }
        let streak = state.map_or(0, |state| state.streak).saturating_add(1);
        let period = period(kind, streak);
        self.seq += 1;
        self.entries.insert(
            (kind, key.to_owned()),
            Refusal {
                streak,
                until: now.saturating_add(period),
                seq: self.seq,
            },
        );
        if self.entries.len() > MAX_ENTRIES {
            let oldest = self
                .entries
                .iter()
                .min_by_key(|(_, state)| state.seq)
                .map(|(id, _)| id.clone());
            if let Some(oldest) = oldest {
                self.entries.remove(&oldest);
            }
        }
        Some(period)
    }

    /// Legacy `noteProxyRecovered`: the period ends now, the streak stays.
    pub(crate) fn note_recovered(&mut self, key: &str, kind: RefusalKind, now: i64) {
        if self
            .read(key, kind, now)
            .is_some_and(|state| state.until > now)
        {
            if let Some(state) = self.entries.get_mut(&(kind, key.to_owned())) {
                state.until = now;
            }
        }
    }

    /// Legacy `noteProxyServed`: every kind is forgotten.
    pub(crate) fn note_served(&mut self, key: &str) {
        for kind in KINDS {
            self.entries.remove(&(kind, key.to_owned()));
        }
    }

    /// Legacy `snapshotProxySetAside`: the latest set-aside still in force.
    pub(crate) fn snapshot(&mut self, key: &str, now: i64) -> Option<SetAside> {
        if self.entries.is_empty() {
            return None;
        }
        let mut latest: Option<(u64, SetAside)> = None;
        for kind in KINDS {
            let Some(state) = self.read(key, kind, now) else {
                continue;
            };
            if state.until <= now || latest.as_ref().is_some_and(|(seq, _)| state.seq <= *seq) {
                continue;
            }
            latest = Some((
                state.seq,
                SetAside {
                    kind,
                    set_aside_at: state.until - period(kind, state.streak),
                    ends_at: state.until,
                    streak: state.streak,
                },
            ));
        }
        latest.map(|(_, snapshot)| snapshot)
    }

    /// Legacy `isProxyAvoided`.
    pub(crate) fn is_avoided(&mut self, key: &str, now: i64) -> bool {
        self.snapshot(key, now).is_some()
    }

    fn purge_evidence(&mut self, now: i64) {
        let cutoff = now - TRANSPORT_EVIDENCE_WINDOW_MS - 2 * TRANSPORT_MAX_MS;
        while self.failures.front().is_some_and(|entry| entry.2 < cutoff) {
            self.failures.pop_front();
        }
        while self.successes.front().is_some_and(|entry| entry.2 < cutoff) {
            self.successes.pop_front();
        }
    }

    /// Legacy `recordTransportFailure`.
    pub(crate) fn record_transport_failure(&mut self, key: &str, destination: &str, now: i64) {
        if destination.is_empty() {
            return;
        }
        self.purge_evidence(now);
        self.failures
            .push_back((key.to_owned(), destination.to_owned(), now));
        while self.failures.len() > MAX_TRANSPORT_EVIDENCE {
            self.failures.pop_front();
        }
    }

    /// Legacy `recordTransportSuccess`.
    pub(crate) fn record_transport_success(&mut self, destination: &str, key: &str, now: i64) {
        if destination.is_empty() {
            return;
        }
        self.purge_evidence(now);
        self.successes
            .push_back((key.to_owned(), destination.to_owned(), now));
        while self.successes.len() > MAX_TRANSPORT_EVIDENCE {
            self.successes.pop_front();
        }
    }

    /// Legacy `hasTransportCrossEvidence`: three failures through this
    /// egress inside the window and a success to the same destination
    /// through another egress.
    pub(crate) fn has_transport_cross_evidence(
        &mut self,
        key: &str,
        destination: &str,
        now: i64,
    ) -> bool {
        if destination.is_empty() {
            return false;
        }
        self.purge_evidence(now);
        let from = now - TRANSPORT_EVIDENCE_WINDOW_MS;
        let failures = self
            .failures
            .iter()
            .filter(|(failed, at_destination, at)| {
                failed == key && at_destination == destination && *at >= from
            })
            .take(TRANSPORT_EVIDENCE_THRESHOLD)
            .count();
        failures >= TRANSPORT_EVIDENCE_THRESHOLD
            && self.successes.iter().any(|(served, at_destination, at)| {
                at_destination == destination && served != key && *at >= from
            })
    }
}

fn lock<T>(mutex: &'static Mutex<T>) -> MutexGuard<'static, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// This process's refusal memory. Never hold the guard across an await.
pub(crate) fn memory() -> MutexGuard<'static, RefusalMemory> {
    static MEMORY: OnceLock<Mutex<RefusalMemory>> = OnceLock::new();
    lock(MEMORY.get_or_init(|| Mutex::new(RefusalMemory::default())))
}

/// What a pool pick knows about one member.
#[derive(Clone, Debug, Default)]
pub(crate) struct MemberSignals {
    /// Set aside by the refusal memory.
    pub(crate) avoided: bool,
    /// The last fresh reachability probe failed.
    pub(crate) unhealthy: bool,
    /// The average latency of the sends it served, when measured.
    pub(crate) latency_ms: Option<f64>,
}

/// Legacy `eligibleMemberIndexes` over the ranked positions: none when
/// skipping is off, nothing is set aside or everything is.
pub(crate) fn eligible_positions(
    order: &[usize],
    members: &[MemberSignals],
    skip: bool,
) -> Option<Vec<usize>> {
    if !skip {
        return None;
    }
    let eligible: Vec<usize> = order
        .iter()
        .enumerate()
        .filter(|(_, member)| !members[**member].avoided)
        .map(|(position, _)| position)
        .collect();
    (!eligible.is_empty() && eligible.len() != order.len()).then_some(eligible)
}

/// Legacy `maybeEmitPoolExhausted`: skipping is on and every member of
/// the pool is set aside.
pub(crate) fn pool_exhausted(members: &[MemberSignals], skip: bool) -> bool {
    skip && !members.is_empty() && members.iter().all(|member| member.avoided)
}

/// Legacy `firstEligibleFrom`: the first eligible position at or after
/// `start`, going round the pool.
pub(crate) fn first_eligible_from(start: usize, eligible: &[usize], size: usize) -> usize {
    (0..size)
        .map(|step| (start + step) % size)
        .find(|position| eligible.contains(position))
        .unwrap_or(start)
}

/// Legacy `rankPoolCandidates` without the shared-egress signal: set-aside
/// members last, then members whose probe failed; stable otherwise.
pub(crate) fn rank(members: &[MemberSignals]) -> Vec<usize> {
    let score = |member: &MemberSignals| {
        if member.avoided {
            3
        } else if member.unhealthy {
            1
        } else {
            0
        }
    };
    let mut order: Vec<usize> = (0..members.len()).collect();
    order.sort_by_key(|index| score(&members[*index]));
    order
}

/// Legacy `pickByLatency`: the lowest average, an unmeasured member counting
/// as -1 so it gets measured; the first on ties.
pub(crate) fn lowest_latency(candidates: &[usize], members: &[MemberSignals]) -> usize {
    let latency = |index: usize| members[index].latency_ms.unwrap_or(-1.0);
    let mut best = candidates[0];
    for &candidate in &candidates[1..] {
        if latency(candidate) < latency(best) {
            best = candidate;
        }
    }
    best
}

/// One upstream attempt through a registry proxy, as the health counters
/// and the refusal memory see it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// The upstream answered with this status.
    Status(u16),
    /// The request failed before any answer.
    TransportFailure,
    /// No answer before the header timeout.
    Timeout,
}

/// The counters of one proxy endpoint over a window (legacy
/// `getProxyHealthStats` row).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Counters {
    pub(crate) total: u64,
    pub(crate) success: u64,
    pub(crate) error: u64,
    pub(crate) timeout: u64,
    pub(crate) measured: u64,
    pub(crate) transport_ok: u64,
    pub(crate) transport_failures: u64,
    pub(crate) upstream_4xx: u64,
    pub(crate) upstream_5xx: u64,
    pub(crate) latency_sum: f64,
    pub(crate) latency_count: u64,
    pub(crate) last_seen_ms: Option<i64>,
}

impl Counters {
    fn merge(&mut self, other: &Self) {
        self.total += other.total;
        self.success += other.success;
        self.error += other.error;
        self.timeout += other.timeout;
        self.measured += other.measured;
        self.transport_ok += other.transport_ok;
        self.transport_failures += other.transport_failures;
        self.upstream_4xx += other.upstream_4xx;
        self.upstream_5xx += other.upstream_5xx;
        self.latency_sum += other.latency_sum;
        self.latency_count += other.latency_count;
        self.last_seen_ms = self.last_seen_ms.max(other.last_seen_ms);
    }

    pub(crate) fn average_latency(&self) -> Option<f64> {
        (self.latency_count > 0).then(|| self.latency_sum / self.latency_count as f64)
    }
}

const HOUR_MS: i64 = 3_600_000;
/// Legacy `getProxyHealthStats` reads at most 30 days.
pub(crate) const MAX_WINDOW_HOURS: i64 = 24 * 30;
const MAX_ENDPOINTS: usize = 1024;

/// Hourly outcome buckets per proxy endpoint (`host:port`).
#[derive(Default)]
pub(crate) struct HealthStats {
    endpoints: HashMap<String, BTreeMap<i64, Counters>>,
}

impl HealthStats {
    /// Count one attempt, like the legacy journal's `attemptTextStatus`:
    /// 408 and 504 are timeouts, other statuses below 400 successes.
    pub(crate) fn record(
        &mut self,
        endpoint: &str,
        outcome: Outcome,
        latency_ms: Option<f64>,
        now: i64,
    ) {
        if !self.endpoints.contains_key(endpoint) && self.endpoints.len() >= MAX_ENDPOINTS {
            let stalest = self
                .endpoints
                .iter()
                .min_by_key(|(_, hours)| hours.keys().next_back().copied())
                .map(|(endpoint, _)| endpoint.clone());
            if let Some(stalest) = stalest {
                self.endpoints.remove(&stalest);
            }
        }
        let hours = self.endpoints.entry(endpoint.to_owned()).or_default();
        let hour = now.div_euclid(HOUR_MS);
        hours.retain(|bucket, _| *bucket > hour - MAX_WINDOW_HOURS);
        let counters = hours.entry(hour).or_default();
        counters.total += 1;
        counters.last_seen_ms = Some(now);
        match outcome {
            Outcome::Status(status) => {
                counters.measured += 1;
                counters.transport_ok += 1;
                if status == 408 || status == 504 {
                    counters.timeout += 1;
                } else if status < 400 {
                    counters.success += 1;
                } else {
                    counters.error += 1;
                }
                if (400..500).contains(&status) {
                    counters.upstream_4xx += 1;
                } else if (500..600).contains(&status) {
                    counters.upstream_5xx += 1;
                }
                if let Some(latency) = latency_ms {
                    counters.latency_sum += latency;
                    counters.latency_count += 1;
                }
            }
            Outcome::TransportFailure => {
                counters.error += 1;
                counters.transport_failures += 1;
            }
            Outcome::Timeout => {
                counters.timeout += 1;
                counters.transport_failures += 1;
            }
        }
    }

    /// The counters of the hourly buckets that overlap the last
    /// `window_ms`.
    pub(crate) fn window(&self, endpoint: &str, now: i64, window_ms: i64) -> Counters {
        let mut total = Counters::default();
        let from = (now - window_ms).div_euclid(HOUR_MS);
        if let Some(buckets) = self.endpoints.get(endpoint) {
            for (_, counters) in buckets.range(from..) {
                total.merge(counters);
            }
        }
        total
    }
}

/// This process's health counters. Never hold the guard across an await.
pub(crate) fn stats() -> MutexGuard<'static, HealthStats> {
    static STATS: OnceLock<Mutex<HealthStats>> = OnceLock::new();
    lock(STATS.get_or_init(|| Mutex::new(HealthStats::default())))
}

/// Legacy `PROXY_LATENCY_WINDOW_HOURS` (3).
pub(crate) fn latency_window_hours() -> i64 {
    static HOURS: OnceLock<i64> = OnceLock::new();
    *HOURS.get_or_init(|| {
        std::env::var("PROXY_LATENCY_WINDOW_HOURS")
            .ok()
            .and_then(|raw| raw.trim().parse::<i64>().ok())
            .filter(|hours| (1..=MAX_WINDOW_HOURS).contains(hours))
            .unwrap_or(3)
    })
}

/// The key the counters, the latency strategy and the probe share.
pub(crate) fn endpoint_key(host: &str, port: i64) -> String {
    format!("{host}:{port}")
}

fn env_ms(name: &str, default: i64) -> i64 {
    std::env::var(name)
        .ok()
        .and_then(|raw| raw.trim().parse::<i64>().ok())
        .unwrap_or(default)
}

/// Legacy `PROXY_FAST_FAIL_TIMEOUT_MS` (2 s).
pub(crate) fn probe_timeout_ms() -> u64 {
    static VALUE: OnceLock<u64> = OnceLock::new();
    *VALUE
        .get_or_init(|| u64::try_from(env_ms("PROXY_FAST_FAIL_TIMEOUT_MS", 2_000)).unwrap_or(2_000))
}

/// Legacy `PROXY_HEALTH_CACHE_TTL_MS` (30 s) and
/// `PROXY_HEALTH_UNHEALTHY_CACHE_TTL_MS` (2 s, never above the first).
fn probe_ttls() -> (i64, i64) {
    static VALUE: OnceLock<(i64, i64)> = OnceLock::new();
    *VALUE.get_or_init(|| {
        let healthy = env_ms("PROXY_HEALTH_CACHE_TTL_MS", 30_000);
        let unhealthy = env_ms("PROXY_HEALTH_UNHEALTHY_CACHE_TTL_MS", 2_000);
        (healthy, healthy.min(unhealthy))
    })
}

/// Legacy `proxyHealthCache` and `proxyHealthInflight`.
#[derive(Default)]
pub(crate) struct ProbeCache {
    verdicts: HashMap<String, (bool, i64, i64)>,
    in_flight: HashSet<String>,
}

impl ProbeCache {
    /// Legacy `getCachedProxyHealth`: the fresh verdict, if any.
    pub(crate) fn cached(&self, endpoint: &str, now: i64) -> Option<bool> {
        self.verdicts
            .get(endpoint)
            .filter(|(_, checked, ttl)| now - checked < *ttl)
            .map(|(healthy, _, _)| *healthy)
    }

    /// True when a probe should start: no fresh verdict and none running.
    pub(crate) fn begin(&mut self, endpoint: &str, now: i64) -> bool {
        if self.cached(endpoint, now).is_some() || self.in_flight.contains(endpoint) {
            return false;
        }
        self.in_flight.insert(endpoint.to_owned())
    }

    pub(crate) fn finish(&mut self, endpoint: &str, healthy: bool, now: i64) {
        self.in_flight.remove(endpoint);
        if self.verdicts.len() >= MAX_ENDPOINTS {
            self.verdicts
                .retain(|_, (_, checked, ttl)| now - *checked < *ttl);
            if self.verdicts.len() >= MAX_ENDPOINTS {
                self.verdicts.clear();
            }
        }
        let (healthy_ttl, unhealthy_ttl) = probe_ttls();
        let ttl = if healthy { healthy_ttl } else { unhealthy_ttl };
        self.verdicts
            .insert(endpoint.to_owned(), (healthy, now, ttl));
    }
}

/// This process's probe verdicts. Never hold the guard across an await.
pub(crate) fn probes() -> MutexGuard<'static, ProbeCache> {
    static PROBES: OnceLock<Mutex<ProbeCache>> = OnceLock::new();
    lock(PROBES.get_or_init(|| Mutex::new(ProbeCache::default())))
}

/// Legacy `PROXY_WEBHOOK_REBOUND_MS` (5 minutes).
pub(crate) fn rebound_ms() -> i64 {
    static VALUE: OnceLock<i64> = OnceLock::new();
    *VALUE.get_or_init(|| {
        bounded_ms(
            std::env::var("PROXY_WEBHOOK_REBOUND_MS").ok().as_deref(),
            300_000,
            1_000,
            3_600_000,
        )
    })
}

/// One event per key per rebound window (legacy `lastEmitByKey` and
/// `lastExhaustedByScope`).
#[derive(Default)]
pub(crate) struct Throttle(HashMap<String, i64>);

impl Throttle {
    pub(crate) fn admit(&mut self, key: &str, now: i64, window: i64) -> bool {
        if self.0.get(key).is_some_and(|last| now - last < window) {
            return false;
        }
        if self.0.len() >= MAX_ENDPOINTS {
            self.0.retain(|_, last| now - *last < window);
        }
        self.0.insert(key.to_owned(), now);
        true
    }
}

/// The `proxy.set_aside` and `proxy.pool.exhausted` throttles.
pub(crate) fn throttles() -> MutexGuard<'static, (Throttle, Throttle)> {
    static THROTTLES: OnceLock<Mutex<(Throttle, Throttle)>> = OnceLock::new();
    lock(THROTTLES.get_or_init(|| Mutex::new((Throttle::default(), Throttle::default()))))
}

/// A registry proxy an attempt goes through: its egress key (none when the
/// username cannot be read) and its endpoint.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ProxyEgress {
    pub(crate) key: Option<String>,
    pub(crate) endpoint: String,
}

/// Legacy `transportDestinationKey`: the lower-case host without brackets.
pub(crate) fn destination_key(host: Option<&str>) -> Option<String> {
    host.filter(|host| !host.is_empty())
        .map(|host| crate::proxy_family::strip_ipv6_brackets(host).to_lowercase())
}

/// What an attempt's outcome does to the refusal memory (legacy
/// `noteProxyOutcome`, `recordProxiedSuccess` and
/// `recordFinalTransportOutcome`): the set-aside it starts, if any.
pub(crate) fn apply_outcome(
    memory: &mut RefusalMemory,
    key: &str,
    destination: Option<&str>,
    egress_bucketed: bool,
    outcome: Outcome,
    skip: bool,
    now: i64,
) -> Option<(RefusalKind, i64)> {
    match outcome {
        Outcome::Status(status) => {
            if skip {
                if let Some(destination) = destination {
                    memory.record_transport_success(destination, key, now);
                }
            }
            if status == 429 && egress_bucketed {
                if !skip {
                    return None;
                }
                return memory
                    .note_refusal(key, RefusalKind::IpQuota429, now)
                    .map(|period| (RefusalKind::IpQuota429, period));
            }
            if (200..300).contains(&status) && !memory.is_empty() {
                if egress_bucketed {
                    memory.note_served(key);
                } else {
                    memory.note_recovered(key, RefusalKind::ProxyUnreachable, now);
                }
            }
            None
        }
        Outcome::TransportFailure => {
            let destination = destination.filter(|_| skip)?;
            memory.record_transport_failure(key, destination, now);
            if memory.has_transport_cross_evidence(key, destination, now) {
                memory
                    .note_refusal(key, RefusalKind::Transport, now)
                    .map(|period| (RefusalKind::Transport, period))
            } else {
                None
            }
        }
        Outcome::Timeout => None,
    }
}

/// Legacy `noteProbeVerdict`: a refused probe sets the proxy aside, an
/// answered one ends an unreachable period.
pub(crate) fn apply_probe(
    memory: &mut RefusalMemory,
    key: &str,
    healthy: bool,
    skip: bool,
    now: i64,
) -> Option<i64> {
    if healthy {
        if !memory.is_empty() {
            memory.note_recovered(key, RefusalKind::ProxyUnreachable, now);
        }
        return None;
    }
    if !skip {
        return None;
    }
    memory.note_refusal(key, RefusalKind::ProxyUnreachable, now)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn oracle() -> Value {
        serde_json::from_str(include_str!("proxy_refusal_oracle.json")).unwrap()
    }

    fn kind(name: &str) -> RefusalKind {
        KINDS.into_iter().find(|kind| kind.name() == name).unwrap()
    }

    fn snapshot_json(snapshot: Option<SetAside>) -> Value {
        snapshot.map_or(Value::Null, |snapshot| {
            serde_json::json!({
                "kind": snapshot.kind.name(),
                "setAsideAt": snapshot.set_aside_at,
                "endsAt": snapshot.ends_at,
                "streak": snapshot.streak,
            })
        })
    }

    #[test]
    fn egress_keys_and_masks_match_the_legacy() {
        let oracle = oracle();
        for case in oracle["egressKeys"].as_array().unwrap() {
            let config = &case[0];
            let port = match &config["port"] {
                Value::Number(port) => port.as_i64().unwrap(),
                _ => 0,
            };
            let key = egress_key(
                config["type"].as_str().unwrap(),
                config["username"].as_str().unwrap_or_default(),
                config["host"].as_str().unwrap(),
                port,
            );
            assert_eq!(key.as_deref(), case[1].as_str(), "{config}");
        }
        for case in oracle["masks"].as_array().unwrap() {
            assert_eq!(
                mask_egress_key(case[0].as_str().unwrap()),
                case[1].as_str().unwrap()
            );
        }
    }

    #[test]
    fn the_refusal_memory_replays_the_legacy_store() {
        let oracle = oracle();
        let mut memory = RefusalMemory::default();
        let results = oracle["opResults"].as_array().unwrap();
        for (op, expected) in oracle["ops"].as_array().unwrap().iter().zip(results) {
            let key = op[1].as_str().unwrap();
            let now = op[3].as_i64().unwrap();
            let got = match op[0].as_str().unwrap() {
                "refusal" => memory
                    .note_refusal(key, kind(op[2].as_str().unwrap()), now)
                    .map_or(Value::Null, Value::from),
                "avoided" => Value::from(memory.is_avoided(key, now)),
                "snapshot" => snapshot_json(memory.snapshot(key, now)),
                "recovered" => {
                    memory.note_recovered(key, kind(op[2].as_str().unwrap()), now);
                    Value::Null
                }
                "served" => {
                    memory.note_served(key);
                    Value::Null
                }
                other => panic!("{other}"),
            };
            assert_eq!(&got, expected, "{op}");
        }
        let results = oracle["evidenceResults"].as_array().unwrap();
        for (op, expected) in oracle["evidence"].as_array().unwrap().iter().zip(results) {
            let key = op[1].as_str().unwrap();
            let destination = op[2].as_str().unwrap();
            let now = op[3].as_i64().unwrap();
            let got = match op[0].as_str().unwrap() {
                "failure" => {
                    memory.record_transport_failure(key, destination, now);
                    Value::Null
                }
                "success" => {
                    memory.record_transport_success(destination, key, now);
                    Value::Null
                }
                _ => Value::from(memory.has_transport_cross_evidence(key, destination, now)),
            };
            assert_eq!(&got, expected, "{op}");
        }
    }

    #[test]
    fn the_memory_keeps_at_most_a_thousand_entries() {
        let mut memory = RefusalMemory::default();
        for index in 0..1001 {
            memory.note_refusal(&format!("k{index}"), RefusalKind::Transport, 0);
        }
        assert_eq!(memory.entries.len(), 1000);
        assert!(!memory.is_avoided("k0", 1));
        assert!(memory.is_avoided("k1000", 1));
    }

    #[test]
    fn outcomes_feed_the_memory_like_the_legacy_hooks() {
        let key = "http://@p.example:8080";
        let mut memory = RefusalMemory::default();
        // A 429 sets aside only for an egress-bucketed provider, with skipping on.
        assert_eq!(
            apply_outcome(
                &mut memory,
                key,
                Some("api"),
                false,
                Outcome::Status(429),
                true,
                0
            ),
            None
        );
        assert_eq!(
            apply_outcome(
                &mut memory,
                key,
                Some("api"),
                true,
                Outcome::Status(429),
                false,
                0
            ),
            None
        );
        assert_eq!(
            apply_outcome(
                &mut memory,
                key,
                Some("api"),
                true,
                Outcome::Status(429),
                true,
                0
            ),
            Some((RefusalKind::IpQuota429, 300_000))
        );
        // A success from another provider only ends an unreachable period.
        apply_outcome(
            &mut memory,
            key,
            Some("api"),
            false,
            Outcome::Status(200),
            true,
            1,
        );
        assert!(memory.is_avoided(key, 2));
        apply_outcome(
            &mut memory,
            key,
            Some("api"),
            true,
            Outcome::Status(200),
            true,
            3,
        );
        assert!(!memory.is_avoided(key, 4));
        assert_eq!(apply_probe(&mut memory, key, false, true, 5), Some(60_000));
        assert!(memory.is_avoided(key, 6));
        assert_eq!(apply_probe(&mut memory, key, true, true, 7), None);
        assert!(!memory.is_avoided(key, 8));
        // Transport failures need cross-evidence.
        for now in 10..13 {
            assert_eq!(
                apply_outcome(
                    &mut memory,
                    key,
                    Some("api"),
                    false,
                    Outcome::TransportFailure,
                    true,
                    now
                ),
                None
            );
        }
        apply_outcome(
            &mut memory,
            "socks5://@o:1080",
            Some("api"),
            false,
            Outcome::Status(500),
            true,
            13,
        );
        assert_eq!(
            apply_outcome(
                &mut memory,
                key,
                Some("api"),
                false,
                Outcome::TransportFailure,
                true,
                14
            ),
            Some((RefusalKind::Transport, 60_000))
        );
    }

    #[test]
    fn health_counters_follow_the_legacy_journal_statuses() {
        let mut stats = HealthStats::default();
        let now = 100 * HOUR_MS + 5;
        stats.record("h:1", Outcome::Status(200), Some(100.0), now);
        stats.record("h:1", Outcome::Status(504), Some(300.0), now);
        stats.record("h:1", Outcome::Status(429), None, now);
        stats.record("h:1", Outcome::TransportFailure, None, now);
        stats.record("h:1", Outcome::Timeout, None, now - 30 * HOUR_MS);
        let window = stats.window("h:1", now, 24 * HOUR_MS);
        assert_eq!(
            (window.total, window.success, window.error, window.timeout),
            (4, 1, 2, 1)
        );
        assert_eq!(
            (
                window.measured,
                window.transport_ok,
                window.transport_failures
            ),
            (3, 3, 1)
        );
        assert_eq!((window.upstream_4xx, window.upstream_5xx), (1, 1));
        assert_eq!(window.average_latency(), Some(200.0));
        assert_eq!(stats.window("h:1", now, 48 * HOUR_MS).total, 5);
        assert_eq!(stats.window("other", now, 48 * HOUR_MS).total, 0);
    }

    #[test]
    fn probes_and_throttles_hold_their_windows() {
        let mut probes = ProbeCache::default();
        assert!(probes.begin("h:1", 0));
        assert!(!probes.begin("h:1", 1));
        probes.finish("h:1", false, 10);
        assert_eq!(probes.cached("h:1", 11), Some(false));
        assert_eq!(probes.cached("h:1", 2_010), None);
        assert!(probes.begin("h:1", 2_010));
        let mut throttle = Throttle::default();
        assert!(throttle.admit("k", 0, 300_000));
        assert!(!throttle.admit("k", 299_999, 300_000));
        assert!(throttle.admit("k", 300_000, 300_000));
        assert_eq!(bounded_ms(Some(" 1500.7 "), 5, 1_000, 2_000), 1_500);
        assert_eq!(bounded_ms(Some("999"), 5, 1_000, 2_000), 5);
        assert_eq!(bounded_ms(Some("x"), 5, 1_000, 2_000), 5);
        assert_eq!(
            quota_policy_from(Some("600000"), Some("120000")),
            (600_000, 900_000)
        );
        assert!(flag_enabled(None) && flag_enabled(Some("yes")) && !flag_enabled(Some("false")));
    }
}
