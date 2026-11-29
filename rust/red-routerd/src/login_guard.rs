//! The tenant sign-in brute-force guard (legacy `src/server/auth/loginGuard.ts`).
//!
//! Failed attempts are counted per client key (the socket peer) in a sliding
//! 15 minute window; the fifth locks the key out, and repeated lockouts
//! escalate: 15 minutes, 30 minutes, an hour, six hours, then a day. A clean
//! day after a lockout ends starts the key again at the first level, and a
//! successful sign-in clears it. The decisions are kept in memory only (the
//! legacy router also persists them across restarts).

use std::collections::HashMap;
use std::sync::Mutex;

const WINDOW_MS: u64 = 15 * 60 * 1000;
const FAILURE_THRESHOLD: u32 = 5;
const LOCKOUT_STEPS_MS: [u64; 5] = [
    15 * 60 * 1000,
    30 * 60 * 1000,
    60 * 60 * 1000,
    6 * 60 * 60 * 1000,
    24 * 60 * 60 * 1000,
];
const LEVEL_DECAY_MS: u64 = 24 * 60 * 60 * 1000;
const PRUNE_THRESHOLD: usize = 256;

#[derive(Clone, Copy, Debug)]
struct Attempts {
    count: u32,
    first_attempt_at: u64,
    locked_until: Option<u64>,
    level: usize,
}

/// A guard decision; `retry_after_seconds` is set when the key is locked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Decision {
    pub(crate) allowed: bool,
    pub(crate) retry_after_seconds: Option<u64>,
}

impl Decision {
    const ALLOWED: Self = Self {
        allowed: true,
        retry_after_seconds: None,
    };
}

#[derive(Default)]
pub(crate) struct LoginGuard {
    attempts: Mutex<HashMap<String, Attempts>>,
}

fn lockout_ms(level: usize) -> u64 {
    LOCKOUT_STEPS_MS[level.clamp(1, LOCKOUT_STEPS_MS.len()) - 1]
}

fn key(raw: &str) -> String {
    let key = raw.trim();
    if key.is_empty() {
        "__unknown__".to_owned()
    } else {
        key.to_owned()
    }
}

impl LoginGuard {
    /// Legacy `checkLoginGuard`.
    pub(crate) fn check(&self, client: &str, now_ms: u64) -> Decision {
        let Ok(mut attempts) = self.attempts.lock() else {
            return Decision {
                allowed: false,
                retry_after_seconds: Some(60),
            };
        };
        let key = key(client);
        if let Some(state) = attempts.get(&key).copied() {
            if let Some(locked_until) = state.locked_until.filter(|until| *until > now_ms) {
                return Decision {
                    allowed: false,
                    retry_after_seconds: Some((locked_until - now_ms).div_ceil(1000)),
                };
            }
            // A lockout that ended a clean day ago no longer escalates.
            if state
                .locked_until
                .is_some_and(|until| until + LEVEL_DECAY_MS < now_ms)
            {
                attempts.remove(&key);
            }
        }
        Decision::ALLOWED
    }

    /// Legacy `recordLoginFailure`.
    pub(crate) fn record_failure(&self, client: &str, now_ms: u64) -> Decision {
        let Ok(mut attempts) = self.attempts.lock() else {
            return Decision {
                allowed: false,
                retry_after_seconds: Some(60),
            };
        };
        let key = key(client);
        if attempts.len() > PRUNE_THRESHOLD {
            attempts.retain(|_, state| {
                let window_open = now_ms.saturating_sub(state.first_attempt_at) <= WINDOW_MS;
                let locked = state.locked_until.is_some_and(|until| until > now_ms);
                let escalated = state
                    .locked_until
                    .is_some_and(|until| until + LEVEL_DECAY_MS >= now_ms);
                window_open || locked || escalated
            });
        }
        let existing = attempts.get(&key).copied().filter(|state| {
            state
                .locked_until
                .is_none_or(|until| until + LEVEL_DECAY_MS >= now_ms)
        });
        let level = existing.map_or(0, |state| state.level);
        let Some(existing) =
            existing.filter(|state| now_ms.saturating_sub(state.first_attempt_at) <= WINDOW_MS)
        else {
            attempts.insert(
                key,
                Attempts {
                    count: 1,
                    first_attempt_at: now_ms,
                    locked_until: existing.and_then(|state| state.locked_until),
                    level,
                },
            );
            return Decision::ALLOWED;
        };
        let count = existing.count + 1;
        if count >= FAILURE_THRESHOLD {
            let level = level + 1;
            let duration = lockout_ms(level);
            attempts.insert(
                key,
                Attempts {
                    count,
                    first_attempt_at: existing.first_attempt_at,
                    locked_until: Some(now_ms + duration),
                    level,
                },
            );
            return Decision {
                allowed: false,
                retry_after_seconds: Some(duration.div_ceil(1000)),
            };
        }
        attempts.insert(
            key,
            Attempts {
                count,
                first_attempt_at: existing.first_attempt_at,
                locked_until: existing.locked_until,
                level,
            },
        );
        Decision::ALLOWED
    }

    /// Legacy `clearLoginAttempts`: a successful sign-in resets the key.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn clear(&self, client: &str) {
        if let Ok(mut attempts) = self.attempts.lock() {
            attempts.remove(&key(client));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINUTE: u64 = 60 * 1000;

    #[test]
    fn five_failures_lock_out_and_repeated_lockouts_escalate() {
        let guard = LoginGuard::default();
        let mut now = 1_000_000;
        for _ in 0..4 {
            assert!(guard.record_failure("10.0.0.1", now).allowed);
            now += 1000;
        }
        assert_eq!(
            guard.record_failure("10.0.0.1", now),
            Decision {
                allowed: false,
                retry_after_seconds: Some(15 * 60)
            }
        );
        assert!(!guard.check("10.0.0.1", now + MINUTE).allowed);
        // Another client is not affected.
        assert!(guard.check("10.0.0.2", now).allowed);
        // After the lockout, five more failures earn the second level.
        now += 16 * MINUTE;
        assert!(guard.check("10.0.0.1", now).allowed);
        for _ in 0..4 {
            assert!(guard.record_failure("10.0.0.1", now).allowed);
        }
        assert_eq!(
            guard.record_failure("10.0.0.1", now).retry_after_seconds,
            Some(30 * 60)
        );
        // A clean day after the lockout ends starts again at the first level.
        now += 30 * MINUTE + LEVEL_DECAY_MS + 1;
        assert!(guard.check("10.0.0.1", now).allowed);
        for _ in 0..4 {
            assert!(guard.record_failure("10.0.0.1", now).allowed);
        }
        assert_eq!(
            guard.record_failure("10.0.0.1", now).retry_after_seconds,
            Some(15 * 60)
        );
        guard.clear("10.0.0.1");
        assert!(guard.check("10.0.0.1", now).allowed);
        // Failures spread over more than the window never lock out.
        for _ in 0..10 {
            assert!(guard.record_failure(" ", now).allowed);
            now += WINDOW_MS + 1;
        }
    }
}
