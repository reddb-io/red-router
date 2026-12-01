//! `x-codex-turn-state` relay bookkeeping and the cross-account echo guard
//! (legacy `open-sse/config/codexTurnState.ts`).
//!
//! The Codex backend mints an opaque turn-state blob per account and the real
//! client echoes it on later requests of the same turn. The blob is relayed to
//! the client with the answer; the account that minted it is recorded per
//! client session (two hours) at that commit point, and an echo that a
//! failover would now send to a different account is stripped. Same-account
//! or unknown provenance passes unchanged; nothing is ever injected.

use axum::http::HeaderMap;
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

pub(crate) const HEADER: &str = "x-codex-turn-state";
/// Legacy `CODEX_TURN_STATE_TTL_MS`.
const TTL_MS: u64 = 2 * 60 * 60 * 1000;
/// Legacy `CODEX_TURN_STATE_SWEEP_EVERY_WRITES`.
const SWEEP_EVERY_WRITES: u64 = 256;

/// Legacy `readCodexTurnStateHeader`.
pub(crate) fn read(headers: &HeaderMap) -> Option<String> {
    let value = headers.get(HEADER)?.to_str().ok()?.trim();
    (!value.is_empty()).then(|| value.to_owned())
}

fn normalized(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|value| !value.is_empty())
}

/// The provenance table (legacy `turnStateOrigins`).
#[derive(Default)]
struct Origins {
    /// Client session → (minting account, expiry in ms).
    entries: HashMap<String, (String, u64)>,
    writes: u64,
}

impl Origins {
    /// Legacy `noteCodexTurnStateProvenance`.
    fn note(&mut self, session: Option<&str>, account: Option<&str>, now_ms: u64) {
        let (Some(session), Some(account)) = (normalized(session), normalized(account)) else {
            return;
        };
        self.entries.insert(
            session.to_owned(),
            (account.to_owned(), now_ms.saturating_add(TTL_MS)),
        );
        self.writes += 1;
        if self.writes.is_multiple_of(SWEEP_EVERY_WRITES) {
            self.entries.retain(|_, (_, expires)| *expires > now_ms);
        }
    }

    /// Legacy `isCrossAccountCodexTurnState`.
    fn is_cross_account(
        &mut self,
        session: Option<&str>,
        account: Option<&str>,
        now_ms: u64,
    ) -> bool {
        let (Some(session), Some(account)) = (normalized(session), normalized(account)) else {
            return false;
        };
        let Some((origin, expires)) = self.entries.get(session) else {
            return false;
        };
        if *expires <= now_ms {
            self.entries.remove(session);
            return false;
        }
        origin != account
    }
}

static ORIGINS: LazyLock<Mutex<Origins>> = LazyLock::new(Mutex::default);

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| {
            u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
        })
}

/// Records that `account` minted the blob the client session is receiving;
/// called only when the answer carrying it is committed to the client.
pub(crate) fn note(session: Option<&str>, account: Option<&str>) {
    if let Ok(mut origins) = ORIGINS.lock() {
        origins.note(session, account, now_ms());
    }
}

/// Legacy `resolveCodexTurnStateEcho`: the client's echo for the account
/// about to serve, unless it is known to come from another account.
pub(crate) fn echo(client_headers: &HeaderMap, account: Option<&str>) -> Option<String> {
    let value = read(client_headers)?;
    let session = crate::codex_identity::client_session_id(client_headers);
    if session.is_some() {
        let cross = ORIGINS
            .lock()
            .map(|mut origins| origins.is_cross_account(session.as_deref(), account, now_ms()))
            .unwrap_or(false);
        if cross {
            return None;
        }
    }
    Some(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    /// The legacy guard's answers to the same note/check sequence
    /// (`codex_identity_oracle.json`).
    #[test]
    fn the_guard_matches_the_legacy_turn_state_table() {
        let oracle: Value =
            serde_json::from_str(include_str!("codex_identity_oracle.json")).unwrap();
        let mut origins = Origins::default();
        for step in oracle["guard"].as_array().unwrap() {
            let session = step[1].as_str();
            let account = step[2].as_str();
            let at = step[3].as_u64().unwrap();
            if step[0] == "note" {
                origins.note(session, account, at);
            } else {
                assert_eq!(
                    Value::Bool(origins.is_cross_account(session, account, at)),
                    step[4],
                    "{step}"
                );
            }
        }
    }

    #[test]
    fn an_echo_from_another_account_is_stripped() {
        let mut headers = HeaderMap::new();
        headers.insert(HEADER, " blob ".parse().unwrap());
        assert_eq!(echo(&headers, Some("acct-a")).as_deref(), Some("blob"));
        headers.insert("session-id", "turn-state-unit-session".parse().unwrap());
        assert_eq!(echo(&headers, Some("acct-b")).as_deref(), Some("blob"));
        note(Some("turn-state-unit-session"), Some("acct-a"));
        assert_eq!(echo(&headers, Some("acct-a")).as_deref(), Some("blob"));
        assert_eq!(echo(&headers, Some("acct-b")), None);
        assert_eq!(echo(&HeaderMap::new(), Some("acct-b")), None);
    }
}
