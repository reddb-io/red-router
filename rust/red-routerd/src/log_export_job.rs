//! The legacy logExportJob and its UTC scheduler. Never export on a parse
//! failure. Retry the setting, not the handler, up to five times.
use super::{iso, unix_time_ms, ControlPlane, RunResult, JOB_RUNS, JOB_RUN_HISTORY};
use chrono::{DateTime, Utc};
use croner::parser::{CronParser, Seconds};
use std::{sync::Arc, time::Duration};

pub(super) const LOG_EXPORT_JOB_ID: &str = "log_export";
const DEFAULT_CRON: &str = "0 * * * *";

fn cron_setting(raw: Option<&str>) -> &str {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_CRON)
}

pub(super) fn configured_cron() -> String {
    cron_setting(std::env::var("OMNIROUTE_LOG_EXPORT_CRON").ok().as_deref()).to_owned()
}

pub(super) fn next_run(expression: &str, now: i64) -> Option<i64> {
    let time = DateTime::<Utc>::from_timestamp_millis(now)?;
    let schedule = CronParser::builder()
        .seconds(Seconds::Optional)
        .build()
        .parse(expression)
        .ok()?;
    let next = schedule
        .find_next_occurrence(&time, false)
        .ok()?
        .timestamp_millis();
    (next > now).then_some(next)
}

fn summary(results: &[RunResult]) -> serde_json::Value {
    let errors: Vec<_> = results
        .iter()
        .filter(|r| !r.success)
        .map(|r| {
            format!(
                "{}: {}",
                r.destination_name,
                r.error.as_deref().unwrap_or("unknown error")
            )
        })
        .collect();
    let mut status = serde_json::json!({
        "success": errors.is_empty(),
        "recordsAffected": results.iter().map(|r|r.exported).sum::<i64>()
    });
    if !errors.is_empty() {
        status["error"] = errors.join("; ").into();
    }
    status
}

pub(super) async fn run(plane: &ControlPlane) -> Result<serde_json::Value, &'static str> {
    plane
        .run_all_log_exports()
        .await
        .map(|results| summary(&results))
}

impl ControlPlane {
    /// One timer per process. Serialization skips overlapping ticks. The
    /// database lease protects each destination across replicas.
    pub fn spawn_log_export(&self) {
        let weak = Arc::downgrade(&self.0);
        tokio::spawn(async move {
            let mut errors = 0;
            loop {
                let Ok(now) = unix_time_ms() else {
                    return;
                };
                let Some(next) = next_run(&configured_cron(), now) else {
                    errors += 1;
                    eprintln!("Invalid OMNIROUTE_LOG_EXPORT_CRON (attempt {errors}/5)");
                    if errors >= 5 || weak.strong_count() == 0 {
                        return;
                    }
                    tokio::time::sleep(Duration::from_secs(60)).await;
                    continue;
                };
                errors = 0;
                tokio::time::sleep(Duration::from_millis((next - now) as u64)).await;
                let Some(inner) = weak.upgrade() else {
                    return;
                };
                let started = unix_time_ms().unwrap_or(next);
                let mut status = run(&ControlPlane(inner)).await.unwrap_or_else(|_| {
                    serde_json::json!({"success":false, "recordsAffected":0, "error":"log export storage unavailable"})
                });
                status["startedAt"] = iso(started).into();
                status["finishedAt"] = iso(unix_time_ms().unwrap_or(started)).into();
                if let Ok(mut runs) = JOB_RUNS.lock() {
                    runs.push_front(status);
                    runs.truncate(JOB_RUN_HISTORY);
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_export_job_matches_the_typescript_oracle() {
        let oracle: serde_json::Value =
            serde_json::from_str(include_str!("log_export_job_oracle.json")).unwrap();
        assert_eq!(oracle["id"], LOG_EXPORT_JOB_ID);
        assert_eq!(oracle["timezone"], "UTC");
        for case in oracle["cases"].as_array().unwrap() {
            let cron = cron_setting(case["raw"].as_str());
            assert_eq!(cron, case["cron"].as_str().unwrap());
            assert_eq!(
                next_run(cron, oracle["now"].as_i64().unwrap()),
                case["next"].as_i64(),
                "{cron}"
            );
        }
        let result = |name: &str, success: bool, error: Option<&str>| RunResult {
            destination_id: name.into(),
            destination_name: name.into(),
            kind: "otlp".into(),
            success,
            exported: if success { 7 } else { 0 },
            batches: 0,
            cursor_row_id: 0,
            pending_after_run: 0,
            skipped: false,
            error: error.map(str::to_owned),
        };
        let results = [
            result("ok", true, None),
            result("retry", false, Some("unavailable")),
            result("other", false, None),
        ];
        assert_eq!(summary(&results), oracle["failed"]);
        assert_eq!(summary(&results[..1]), oracle["success"]);
        assert_eq!(next_run(DEFAULT_CRON, 3_600_000), Some(7_200_000));
    }
}
