//! A client key's daily and weekly spend windows, ported from the legacy
//! `src/lib/usage/apiKeyUsageLimits.ts` (`getApiKeyUsageLimitStatus` and
//! `buildApiKeyUsageLimitRejection`, called by `validateKeyScheduleAndUsage`).
//!
//! The day runs from 03:00 UTC to 03:00 UTC (the legacy "Fortaleza day").
//! The week ends at the earliest upcoming weekly quota reset among the key
//! tenant's active provider connections and starts seven days before it;
//! with no such reset it is the rolling last seven days, with no reset time.
//! Spend is the key's native usage ledger since the window start. A limit is
//! exceeded once spend reaches it, or as soon as the window holds a request
//! whose price was unknown (legacy #12341 fails closed on those). The daily
//! limit is checked before the weekly one.
//!
//! Not ported: the legacy anchors the week on a recorded or inferred reset
//! transition (`provider_quota_reset_events`, `quota_snapshots`) when it has
//! one. The native side keeps only the current quota per connection, so the
//! week always starts at the reset minus seven days (the legacy fallback),
//! which is where a regularly polled reset transition lands.

use axum::{
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    Json,
};

const DAY_MS: i64 = 24 * 60 * 60 * 1_000;
const WEEK_MS: i64 = 7 * DAY_MS;
/// The legacy day starts at 03:00 UTC.
const DAY_START_OFFSET_MS: i64 = 3 * 60 * 60 * 1_000;
/// The largest spend limit a key may declare, in micro-USD (one million USD).
pub(crate) const MAX_SPEND_LIMIT_MICROUSD: u64 = 1_000_000_000_000;

/// A key's daily and weekly spend limits in micro-USD; none is no limit.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct SpendLimits {
    pub(crate) daily_microusd: Option<u64>,
    pub(crate) weekly_microusd: Option<u64>,
}

impl SpendLimits {
    /// Whether the key has any spend limit to enforce.
    pub(crate) fn enabled(self) -> bool {
        self.daily_microusd.is_some() || self.weekly_microusd.is_some()
    }
}

/// A limit in USD as stored micro-USD: zero clears it, a positive amount
/// rounds to the nearest micro-USD and is never below one (legacy
/// `normalizeLimitUsd` treats any positive amount as a limit).
pub(crate) fn limit_micros(usd: f64) -> Result<Option<u64>, &'static str> {
    if !usd.is_finite() || usd < 0.0 || usd > MAX_SPEND_LIMIT_MICROUSD as f64 / 1_000_000.0 {
        return Err("invalid client spend limit");
    }
    if usd == 0.0 {
        return Ok(None);
    }
    Ok(Some(((usd * 1_000_000.0).round() as u64).max(1)))
}

/// Spend recorded in one window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct WindowSpend {
    pub(crate) microusd: i64,
    /// A request in the window had no known price.
    pub(crate) unpriced: bool,
}

/// Legacy `getFortalezaDayStartIso` and `getFortalezaDayResetIso`: the day
/// window around `now`, from 03:00 UTC to the next 03:00 UTC.
pub(crate) fn daily_window(now_ms: i64) -> (i64, i64) {
    let start = (now_ms - DAY_START_OFFSET_MS).div_euclid(DAY_MS) * DAY_MS + DAY_START_OFFSET_MS;
    (start, start + DAY_MS)
}

/// The weekly window around `now`: it ends at the earliest weekly quota
/// reset still ahead and starts seven days before it, or, with none, it is
/// the rolling last seven days with no known reset.
pub(crate) fn weekly_window(
    now_ms: i64,
    weekly_resets: impl IntoIterator<Item = i64>,
) -> (i64, Option<i64>) {
    match weekly_resets
        .into_iter()
        .filter(|reset| *reset > now_ms)
        .min()
    {
        Some(reset) => (reset - WEEK_MS, Some(reset)),
        None => (now_ms - WEEK_MS, None),
    }
}

/// The window that refused the request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Exceeded {
    pub(crate) weekly: bool,
    pub(crate) spent_microusd: i64,
    pub(crate) limit_microusd: u64,
    pub(crate) reset_at_ms: Option<i64>,
}

/// The first exceeded window, daily before weekly, or none.
pub(crate) fn exceeded(
    limits: SpendLimits,
    daily: (WindowSpend, i64),
    weekly: (WindowSpend, Option<i64>),
) -> Option<Exceeded> {
    let check = |limit: Option<u64>, spend: WindowSpend, reset: Option<i64>, weekly: bool| {
        let limit = limit?;
        (spend.unpriced || u64::try_from(spend.microusd).is_ok_and(|spent| spent >= limit)).then(
            || Exceeded {
                weekly,
                spent_microusd: spend.microusd,
                limit_microusd: limit,
                reset_at_ms: reset,
            },
        )
    };
    check(limits.daily_microusd, daily.0, Some(daily.1), false)
        .or_else(|| check(limits.weekly_microusd, weekly.0, weekly.1, true))
}

/// Legacy `buildUsageLimitExceededMessage` with `showUsd: false`.
pub(crate) fn message(exceeded: &Exceeded, now_ms: i64) -> String {
    let percent = exceeded.spent_microusd as f64 / exceeded.limit_microusd as f64 * 100.0;
    format!(
        "This API key reached its {} usage quota ({}%). Resets in {}. Choose another allowed model after reset.",
        if exceeded.weekly { "weekly" } else { "daily" },
        percent.round(),
        crate::usage_command::format_reset_in(
            exceeded
                .reset_at_ms
                .and_then(|reset| u64::try_from(reset).ok()),
            now_ms
        ),
    )
}

/// Legacy `isAnthropicMessagesRequest`.
pub(crate) fn anthropic_messages_request(headers: &HeaderMap, path: &str) -> bool {
    headers.contains_key("anthropic-version") || path.ends_with("/v1/messages")
}

/// Legacy `resolveRetryAfterInstant`: whole seconds until a future reset
/// (at least one) and the reset as an ISO instant, or none.
fn retry_after(reset_at_ms: Option<i64>, now_ms: i64) -> Option<(u64, String)> {
    let reset = reset_at_ms.filter(|reset| *reset > now_ms)?;
    let at = chrono::DateTime::from_timestamp_millis(reset)?
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let seconds = u64::try_from(reset - now_ms).ok()?.div_ceil(1_000).max(1);
    Some((seconds, at))
}

/// Legacy `buildApiKeyUsageLimitRejection`: Anthropic Messages clients get a
/// 400 `invalid_request_error` (Claude Code treats other statuses on
/// `/v1/messages` as an authentication failure) carrying the reset timing;
/// everyone else gets a 429 `usage_limit_exceeded` with `Retry-After`.
pub(crate) fn rejection(exceeded: &Exceeded, anthropic: bool, now_ms: i64) -> Response {
    let message = message(exceeded, now_ms);
    let retry = retry_after(exceeded.reset_at_ms, now_ms);
    if anthropic {
        let mut error = serde_json::json!({"type": "invalid_request_error", "message": message});
        if let Some((seconds, at)) = &retry {
            error["retry_after"] = (*seconds).into();
            error["reset_at"] = at.clone().into();
        }
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"type": "error", "error": error})),
        )
            .into_response();
    }
    let mut error = serde_json::json!({
        "message": message,
        "type": "rate_limit_error",
        "code": "usage_limit_exceeded",
    });
    if let Some((seconds, at)) = &retry {
        error["retry_after"] = (*seconds).into();
        error["reset_at"] = at.clone().into();
    }
    let mut response = (
        StatusCode::TOO_MANY_REQUESTS,
        Json(serde_json::json!({"error": error})),
    )
        .into_response();
    if let Some((seconds, _)) = retry {
        if let Ok(value) = HeaderValue::from_str(&seconds.to_string()) {
            response.headers_mut().insert(header::RETRY_AFTER, value);
        }
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    // 2026-12-01T00:00:00Z
    const MIDNIGHT: i64 = 1_796_083_200_000;
    const HOUR: i64 = 60 * 60 * 1_000;

    fn spend(microusd: i64, unpriced: bool) -> WindowSpend {
        WindowSpend { microusd, unpriced }
    }

    #[test]
    fn the_day_turns_at_three_utc() {
        // Just before 03:00 UTC the day began at 03:00 the previous day.
        let before = MIDNIGHT + 3 * HOUR - 1;
        assert_eq!(
            daily_window(before),
            (MIDNIGHT - 21 * HOUR, MIDNIGHT + 3 * HOUR)
        );
        // At 03:00 UTC a new day starts and resets 24 hours later.
        let at = MIDNIGHT + 3 * HOUR;
        assert_eq!(daily_window(at), (at, at + DAY_MS));
        assert_eq!(daily_window(at + 20 * HOUR), (at, at + DAY_MS));
    }

    #[test]
    fn the_week_ends_at_the_earliest_upcoming_weekly_reset() {
        let now = MIDNIGHT;
        let soon = now + 2 * DAY_MS;
        let later = now + 5 * DAY_MS;
        // Unknown (0) and past resets are ignored.
        assert_eq!(
            weekly_window(now, [0, later, now - HOUR, soon]),
            (soon - WEEK_MS, Some(soon))
        );
    }

    #[test]
    fn without_a_reset_the_week_is_rolling() {
        assert_eq!(
            weekly_window(MIDNIGHT, [0, MIDNIGHT]),
            (MIDNIGHT - WEEK_MS, None)
        );
        assert_eq!(
            weekly_window(MIDNIGHT, std::iter::empty()),
            (MIDNIGHT - WEEK_MS, None)
        );
    }

    #[test]
    fn spend_at_the_limit_or_any_unpriced_request_exceeds_it() {
        let limits = SpendLimits {
            daily_microusd: Some(5_000_000),
            weekly_microusd: Some(20_000_000),
        };
        let reset = MIDNIGHT + 3 * HOUR;
        let ok = (spend(4_999_999, false), reset);
        assert_eq!(exceeded(limits, ok, (spend(4_999_999, false), None)), None);
        let at_limit = exceeded(
            limits,
            (spend(5_000_000, false), reset),
            (spend(0, false), None),
        );
        assert_eq!(
            at_limit,
            Some(Exceeded {
                weekly: false,
                spent_microusd: 5_000_000,
                limit_microusd: 5_000_000,
                reset_at_ms: Some(reset),
            })
        );
        // Unpriced usage fails closed even when the priced spend is low.
        assert!(
            exceeded(limits, (spend(1, true), reset), (spend(1, false), None))
                .is_some_and(|hit| !hit.weekly)
        );
        // Daily is checked first; weekly applies when the day is fine.
        let weekly = exceeded(limits, ok, (spend(20_000_000, false), Some(reset)))
            .expect("weekly limit reached");
        assert!(weekly.weekly);
        assert!(exceeded(limits, ok, (spend(0, true), None)).is_some_and(|hit| hit.weekly));
        // A window without a limit is never enforced, even with unpriced rows.
        let daily_only = SpendLimits {
            daily_microusd: Some(5_000_000),
            weekly_microusd: None,
        };
        assert_eq!(
            exceeded(daily_only, ok, (spend(99_000_000, true), None)),
            None
        );
        assert!(!SpendLimits::default().enabled());
    }

    #[test]
    fn limits_convert_to_micros() {
        assert_eq!(limit_micros(0.0), Ok(None));
        assert_eq!(limit_micros(5.0), Ok(Some(5_000_000)));
        assert_eq!(limit_micros(0.0000001), Ok(Some(1)));
        assert!(limit_micros(-1.0).is_err());
        assert!(limit_micros(f64::NAN).is_err());
        assert!(limit_micros(1_000_001.0).is_err());
    }

    async fn body(response: Response) -> serde_json::Value {
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 16)
            .await
            .expect("body");
        serde_json::from_slice(&bytes).expect("json")
    }

    #[tokio::test]
    async fn non_anthropic_clients_get_a_429_with_retry_timing() {
        let now = MIDNIGHT;
        let hit = Exceeded {
            weekly: false,
            spent_microusd: 6_500_000,
            limit_microusd: 5_000_000,
            reset_at_ms: Some(now + 3 * HOUR - 30_000),
        };
        let response = rejection(&hit, false, now);
        assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(response.headers()[header::RETRY_AFTER], "10770");
        assert_eq!(
            body(response).await,
            serde_json::json!({"error": {
                "message": "This API key reached its daily usage quota (130%). Resets in 3h 0m. Choose another allowed model after reset.",
                "type": "rate_limit_error",
                "code": "usage_limit_exceeded",
                "retry_after": 10770,
                "reset_at": "2026-12-01T02:59:30.000Z",
            }})
        );
    }

    #[tokio::test]
    async fn anthropic_messages_clients_get_a_400_with_the_reset_fields() {
        let now = MIDNIGHT;
        let hit = Exceeded {
            weekly: true,
            spent_microusd: 0,
            limit_microusd: 20_000_000,
            reset_at_ms: Some(now + 2 * DAY_MS + 5 * HOUR + 7 * 60_000),
        };
        let response = rejection(&hit, true, now);
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert!(response.headers().get(header::RETRY_AFTER).is_none());
        assert_eq!(
            body(response).await,
            serde_json::json!({"type": "error", "error": {
                "type": "invalid_request_error",
                "message": "This API key reached its weekly usage quota (0%). Resets in 2d 5h 7m. Choose another allowed model after reset.",
                "retry_after": 191_220,
                "reset_at": "2026-12-03T05:07:00.000Z",
            }})
        );
    }

    #[tokio::test]
    async fn a_rolling_week_has_no_reset_timing() {
        let hit = Exceeded {
            weekly: true,
            spent_microusd: 25_000_000,
            limit_microusd: 20_000_000,
            reset_at_ms: None,
        };
        let response = rejection(&hit, false, MIDNIGHT);
        assert!(response.headers().get(header::RETRY_AFTER).is_none());
        assert_eq!(
            body(response).await,
            serde_json::json!({"error": {
                "message": "This API key reached its weekly usage quota (125%). Resets in unknown. Choose another allowed model after reset.",
                "type": "rate_limit_error",
                "code": "usage_limit_exceeded",
            }})
        );
    }

    #[test]
    fn anthropic_requests_are_recognized_by_header_or_path() {
        let mut headers = HeaderMap::new();
        assert!(!anthropic_messages_request(
            &headers,
            "/v1/chat/completions"
        ));
        assert!(anthropic_messages_request(&headers, "/v1/messages"));
        assert!(anthropic_messages_request(&headers, "/api/v1/messages"));
        headers.insert("anthropic-version", HeaderValue::from_static("2023-06-01"));
        assert!(anthropic_messages_request(&headers, "/v1/chat/completions"));
    }
}
