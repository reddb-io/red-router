//! The video bridge's local media runtime (legacy
//! `src/lib/guardrails/videoBridgeRuntime.ts`, `videoBridgeAudioExtraction.ts`
//! and `videoBridgeFrameContract.ts`).
//!
//! `ffmpeg` and `ffprobe` are found on `PATH` and run directly with an
//! argument vector, never through a shell, exactly as the legacy `execFile`
//! calls build them: the `file` protocol and the safe container formats
//! whitelisted, one thread, the legacy timeouts, at most 1 MiB on either
//! output stream and the process killed when the call is dropped or times
//! out. A missing binary is the named refusal
//! [`VideoRuntimeError::Missing`].
//!
//! The pure halves (argument vectors, ffprobe and filter output parsing, the
//! uniform, scene-aware and segment-aware frame sampling) are separate from
//! the [`VideoRunner`] that executes them, so they are tested without the
//! binaries.

use base64::Engine;
use regex::Regex;
use serde::Serialize;
use serde_json::Value;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

pub(crate) const VIDEO_FRAME_MAX_BYTES: u64 = 4 * 1024 * 1024;
pub(crate) const VIDEO_FRAMES_TOTAL_MAX_BYTES: u64 = 23 * 1024 * 1024;
pub(crate) const VIDEO_MAX_DIMENSION: f64 = 8_192.0;
pub(crate) const VIDEO_MAX_PIXELS: f64 = 33_554_432.0;
const STRUCTURAL_ANALYSIS_FPS: f64 = 1.0;
const STRUCTURAL_ANALYSIS_MAX_SAMPLES: usize = 600;
const STRUCTURAL_ANALYSIS_MAX_WIDTH: u32 = 320;
const STRUCTURAL_SCENE_THRESHOLD: f64 = 10.0;
/// Legacy `maxBuffer` of every runtime command.
const MAX_OUTPUT_BYTES: usize = 1024 * 1024;
const PROBE_TIMEOUT: Duration = Duration::from_secs(5);
const PROBE_CACHE_TTL: Duration = Duration::from_secs(30);
const STEP_TIMEOUT: Duration = Duration::from_secs(30);
const FRAME_TIMEOUT: Duration = Duration::from_secs(120);
/// Legacy `VIDEO_AUDIO_MAX_BYTES`.
pub(crate) const VIDEO_AUDIO_MAX_BYTES: u64 = 25 * 1024 * 1024;
pub(crate) const VIDEO_AUDIO_SAMPLE_RATE_HZ: u32 = 16_000;
pub(crate) const VIDEO_AUDIO_CHANNELS: u32 = 1;
/// Legacy `JPEG_FRAME_DATA_URI_PREFIX`.
pub(crate) const JPEG_FRAME_DATA_URI_PREFIX: &str = "data:image/jpeg;base64,";

/// Legacy `SAFE_FORMATS`.
const SAFE_FORMATS: [&str; 12] = [
    "3g2", "3gp", "avi", "flac", "flv", "m4a", "matroska", "mj2", "mov", "mp4", "ogg", "webm",
];

fn safe_format_whitelist() -> String {
    SAFE_FORMATS.join(",")
}

/// The two runtime binaries (legacy `"ffmpeg" | "ffprobe"`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Executable {
    Ffmpeg,
    Ffprobe,
}

impl Executable {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Ffmpeg => "ffmpeg",
            Self::Ffprobe => "ffprobe",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct CommandOutput {
    pub(crate) stdout: String,
    pub(crate) stderr: String,
}

/// Why a runtime step failed. Messages are the stable legacy texts; no raw
/// tool output is ever carried.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum VideoRuntimeError {
    /// The binary is not installed (the named refusal).
    Missing,
    Timeout,
    /// The command exited unsuccessfully.
    Failed,
    /// An output stream passed the legacy 1 MiB `maxBuffer`.
    OutputLimit,
    Io,
    /// A legacy validation error.
    Invalid(&'static str),
}

impl VideoRuntimeError {
    pub(crate) fn code(self) -> &'static str {
        match self {
            Self::Missing => "video_runtime_missing",
            Self::Timeout => "video_runtime_timeout",
            Self::Failed => "video_runtime_failed",
            Self::OutputLimit => "video_runtime_output_limit",
            Self::Io => "video_runtime_io",
            Self::Invalid(_) => "video_runtime_invalid",
        }
    }

    pub(crate) fn message(self) -> &'static str {
        match self {
            Self::Missing => "FFmpeg and ffprobe are not available on PATH",
            Self::Timeout => "Video runtime command timed out",
            Self::Failed => "Video runtime command failed",
            Self::OutputLimit => "Video runtime command output exceeded its limit",
            Self::Io => "Video runtime file operation failed",
            Self::Invalid(message) => message,
        }
    }
}

impl From<&'static str> for VideoRuntimeError {
    fn from(message: &'static str) -> Self {
        Self::Invalid(message)
    }
}

/// Runs one runtime command (legacy `VideoCommandRunner`).
pub(crate) trait VideoRunner: Sync {
    fn run(
        &self,
        executable: Executable,
        args: Vec<String>,
        timeout: Duration,
    ) -> impl Future<Output = Result<CommandOutput, VideoRuntimeError>> + Send;
}

/// The binaries on `PATH` (legacy `defaultRunner`: `execFile` with
/// `windowsHide`, the timeout and the 1 MiB `maxBuffer`).
pub(crate) struct SystemRunner {
    ffmpeg: std::ffi::OsString,
    ffprobe: std::ffi::OsString,
}

impl Default for SystemRunner {
    fn default() -> Self {
        Self {
            ffmpeg: "ffmpeg".into(),
            ffprobe: "ffprobe".into(),
        }
    }
}

impl SystemRunner {
    #[cfg(test)]
    fn with_programs(ffmpeg: &str, ffprobe: &str) -> Self {
        Self {
            ffmpeg: ffmpeg.into(),
            ffprobe: ffprobe.into(),
        }
    }
}

async fn read_capped<R: tokio::io::AsyncRead + Unpin>(
    stream: Option<R>,
) -> Result<Vec<u8>, VideoRuntimeError> {
    use tokio::io::AsyncReadExt;
    let mut buffer = Vec::new();
    if let Some(stream) = stream {
        stream
            .take(MAX_OUTPUT_BYTES as u64 + 1)
            .read_to_end(&mut buffer)
            .await
            .map_err(|_| VideoRuntimeError::Io)?;
    }
    Ok(buffer)
}

impl VideoRunner for SystemRunner {
    async fn run(
        &self,
        executable: Executable,
        args: Vec<String>,
        timeout: Duration,
    ) -> Result<CommandOutput, VideoRuntimeError> {
        let program = match executable {
            Executable::Ffmpeg => &self.ffmpeg,
            Executable::Ffprobe => &self.ffprobe,
        };
        let mut command = tokio::process::Command::new(program);
        command
            .args(args)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        #[cfg(windows)]
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW (legacy windowsHide)
        let mut child = command.spawn().map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                VideoRuntimeError::Missing
            } else {
                VideoRuntimeError::Io
            }
        })?;
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let run = async {
            let (stdout, stderr) = tokio::join!(read_capped(stdout), read_capped(stderr));
            let (stdout, stderr) = (stdout?, stderr?);
            if stdout.len() > MAX_OUTPUT_BYTES || stderr.len() > MAX_OUTPUT_BYTES {
                return Err(VideoRuntimeError::OutputLimit);
            }
            let status = child.wait().await.map_err(|_| VideoRuntimeError::Io)?;
            if !status.success() {
                return Err(VideoRuntimeError::Failed);
            }
            Ok(CommandOutput {
                stdout: String::from_utf8_lossy(&stdout).into_owned(),
                stderr: String::from_utf8_lossy(&stderr).into_owned(),
            })
        };
        // Dropping the child on a timeout or an output overflow kills it.
        tokio::time::timeout(timeout, run)
            .await
            .map_err(|_| VideoRuntimeError::Timeout)?
    }
}

/// Legacy `VideoRuntimeStatus`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct VideoRuntimeStatus {
    pub(crate) available: bool,
    pub(crate) ffmpeg_version: Option<String>,
    pub(crate) ffprobe_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) reason: Option<&'static str>,
}

/// Legacy `parseVersion`: the token after `version`, at most 80 UTF-16 units,
/// characters outside `[A-Za-z0-9._+-]` replaced by `_`.
fn parse_version(output: &str) -> Option<String> {
    static VERSION: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)(?-u:\b)version\s+(\S+)").expect("version pattern"));
    let token = VERSION.captures(output)?.get(1)?.as_str();
    let mut units = 0;
    let mut version = String::new();
    for character in token.chars() {
        let width = character.len_utf16();
        if units + width > 80 {
            if units < 80 {
                // The slice keeps half of a surrogate pair.
                version.push('_');
            }
            break;
        }
        units += width;
        if character.is_ascii_alphanumeric() || matches!(character, '.' | '_' | '+' | '-') {
            version.push(character);
        } else {
            for _ in 0..width {
                version.push('_');
            }
        }
    }
    (!version.is_empty()).then_some(version)
}

/// Legacy `probeVideoRuntime` without its cache: both binaries answer
/// `-version` within five seconds.
pub(crate) async fn probe_runtime_with<R: VideoRunner>(runner: &R) -> VideoRuntimeStatus {
    let version = || vec!["-version".to_owned()];
    let (ffmpeg, ffprobe) = tokio::join!(
        runner.run(Executable::Ffmpeg, version(), PROBE_TIMEOUT),
        runner.run(Executable::Ffprobe, version(), PROBE_TIMEOUT),
    );
    match (ffmpeg, ffprobe) {
        (Ok(ffmpeg), Ok(ffprobe)) => {
            let ffmpeg_version = parse_version(&ffmpeg.stdout);
            let ffprobe_version = parse_version(&ffprobe.stdout);
            let available = ffmpeg_version.is_some() && ffprobe_version.is_some();
            VideoRuntimeStatus {
                available,
                ffmpeg_version,
                ffprobe_version,
                reason: (!available).then_some("FFmpeg and ffprobe versions could not be verified"),
            }
        }
        _ => VideoRuntimeStatus {
            available: false,
            ffmpeg_version: None,
            ffprobe_version: None,
            reason: Some(VideoRuntimeError::Missing.message()),
        },
    }
}

type ProbeCache = Option<(Instant, VideoRuntimeStatus)>;

static PROBE_CACHE: LazyLock<Mutex<ProbeCache>> = LazyLock::new(|| Mutex::new(None));

/// Legacy `probeVideoRuntime`: the binaries on `PATH`, cached for 30 seconds.
pub(crate) async fn probe_runtime() -> VideoRuntimeStatus {
    let cached = PROBE_CACHE.lock().ok().and_then(|cache| {
        cache
            .as_ref()
            .filter(|(at, _)| at.elapsed() < PROBE_CACHE_TTL)
            .map(|(_, status)| status.clone())
    });
    if let Some(status) = cached {
        return status;
    }
    let status = probe_runtime_with(&SystemRunner::default()).await;
    if let Ok(mut cache) = PROBE_CACHE.lock() {
        *cache = Some((Instant::now(), status.clone()));
    }
    status
}

/// JavaScript `Number.prototype.toFixed(3)` for the non-negative values the
/// runtime formats (ties round up, as the specification picks the larger).
pub(crate) fn to_fixed3(value: f64) -> String {
    // An exact tie is a multiple of 1/16 (2000 = 16 * 125), where both
    // products below are exact; every other value formats from its exact
    // binary expansion, as JavaScript does.
    let scaled = value * 1000.0;
    if (value * 16.0).fract() == 0.0 && scaled.fract() == 0.5 {
        format!("{:.3}", (scaled.floor() + 1.0) / 1000.0)
    } else {
        format!("{value:.3}")
    }
}

fn round3(value: f64) -> f64 {
    to_fixed3(value).parse().unwrap_or(value)
}

/// JavaScript `Number(value)` for the JSON values ffprobe reports.
fn js_number(value: Option<&Value>) -> f64 {
    match value {
        None => f64::NAN,
        Some(Value::Null) => 0.0,
        Some(Value::Bool(flag)) => f64::from(u8::from(*flag)),
        Some(Value::Number(number)) => number.as_f64().unwrap_or(f64::NAN),
        Some(Value::String(text)) => js_number_text(text),
        Some(_) => f64::NAN,
    }
}

fn js_number_text(text: &str) -> f64 {
    let text = text.trim();
    if text.is_empty() {
        return 0.0;
    }
    match text {
        "Infinity" | "+Infinity" => return f64::INFINITY,
        "-Infinity" => return f64::NEG_INFINITY,
        _ => {}
    }
    let valid = text
        .bytes()
        .all(|byte| byte.is_ascii_digit() || matches!(byte, b'.' | b'e' | b'E' | b'+' | b'-'));
    if valid {
        text.parse().unwrap_or(f64::NAN)
    } else {
        f64::NAN
    }
}

fn is_integer(value: f64) -> bool {
    value.is_finite() && value.fract() == 0.0
}

/// Legacy `assertLocalPath`.
pub(crate) fn assert_local_path(path: &Path) -> Result<(), VideoRuntimeError> {
    let text = path.to_string_lossy();
    if !path.is_absolute() || text.contains('\0') || text.contains("://") {
        return Err("Video runtime requires a local path".into());
    }
    Ok(())
}

/// Legacy `VideoSamplingPolicy`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SamplingPolicy {
    #[default]
    Uniform,
    SceneAware,
    SegmentAware,
}

/// Legacy `VideoFocusBounds`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct FocusBounds {
    pub(crate) start_seconds: Option<f64>,
    pub(crate) end_seconds: Option<f64>,
}

/// Legacy `VideoFocusWindow`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct FocusWindow {
    pub(crate) end_seconds: f64,
    pub(crate) start_seconds: f64,
}

/// Legacy `VideoSamplingMetadata`.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SamplingMetadata {
    pub(crate) candidate_count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) focus_window: Option<FocusWindow>,
    pub(crate) policy_effective: SamplingPolicy,
    pub(crate) policy_requested: SamplingPolicy,
}

/// Legacy `VideoSamplingDecision`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct SamplingDecision {
    pub(crate) metadata: SamplingMetadata,
    pub(crate) timestamps: Vec<f64>,
}

/// Legacy `VideoStructuralInterval`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct StructuralInterval {
    pub(crate) end_seconds: f64,
    pub(crate) start_seconds: f64,
}

/// Legacy `VideoStructuralSample` (an absent and a non-finite metric are
/// both `None`; the legacy reads them alike).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct StructuralSample {
    pub(crate) blur: Option<f64>,
    pub(crate) brightness: Option<f64>,
    pub(crate) scene_score: Option<f64>,
    pub(crate) spatial_information: Option<f64>,
    pub(crate) temporal_information: Option<f64>,
    pub(crate) timestamp_seconds: f64,
}

/// Legacy `VideoStructuralAnalysis`.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct StructuralAnalysis {
    pub(crate) freeze_intervals: Vec<StructuralInterval>,
    pub(crate) samples: Vec<StructuralSample>,
    pub(crate) scene_candidates: Vec<f64>,
}

/// Legacy `resolveVideoFocusWindow`.
pub(crate) fn resolve_focus_window(
    duration_seconds: f64,
    bounds: FocusBounds,
) -> Result<Option<FocusWindow>, VideoRuntimeError> {
    if !duration_seconds.is_finite() || duration_seconds <= 0.0 {
        return Err("Video focus window requires a positive duration".into());
    }
    if bounds.start_seconds.is_none() && bounds.end_seconds.is_none() {
        return Ok(None);
    }
    if bounds.start_seconds.is_some_and(|value| !value.is_finite())
        || bounds.end_seconds.is_some_and(|value| !value.is_finite())
    {
        return Err("Video focus window bounds must be finite".into());
    }
    let start_seconds = bounds
        .start_seconds
        .unwrap_or(0.0)
        .clamp(0.0, duration_seconds);
    let end_seconds = bounds
        .end_seconds
        .unwrap_or(duration_seconds)
        .clamp(0.0, duration_seconds);
    if end_seconds <= start_seconds {
        return Err("Video focus window must have a positive duration".into());
    }
    Ok(Some(FocusWindow {
        end_seconds,
        start_seconds,
    }))
}

/// Legacy `calculateFrameTimestamps`.
pub(crate) fn frame_timestamps(
    duration_seconds: f64,
    requested_frame_count: usize,
) -> Result<Vec<f64>, VideoRuntimeError> {
    if !duration_seconds.is_finite() || duration_seconds <= 0.0 {
        return Err("Video duration must be positive".into());
    }
    if !(1..=16).contains(&requested_frame_count) {
        return Err("Video frame count must be between 1 and 16".into());
    }
    let whole_seconds = duration_seconds.floor().max(1.0);
    let frame_count = (requested_frame_count as f64).min(whole_seconds) as usize;
    Ok((0..frame_count)
        .map(|index| ((index as f64 + 0.5) * duration_seconds) / frame_count as f64)
        .collect())
}

/// Legacy `normalizeSceneCandidates`: inside the video, rounded to the
/// millisecond, unique and ascending.
fn normalize_scene_candidates(duration_seconds: f64, candidates: &[f64]) -> Vec<f64> {
    let mut unique: Vec<f64> = candidates
        .iter()
        .copied()
        .filter(|candidate| {
            candidate.is_finite() && *candidate > 0.0 && *candidate < duration_seconds
        })
        .map(round3)
        .collect();
    unique.sort_by(f64::total_cmp);
    unique.dedup();
    unique
}

static TIMESTAMP: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?-u:\b)pts_time:([+-]?(?:[0-9]+(?:\.[0-9]*)?|\.[0-9]+))(?-u:\b)")
        .expect("timestamp pattern")
});

/// Legacy `parseSceneChangeTimestamps`.
pub(crate) fn parse_scene_change_timestamps(output: &str, duration_seconds: f64) -> Vec<f64> {
    let candidates: Vec<f64> = TIMESTAMP
        .captures_iter(output)
        .filter_map(|capture| capture[1].parse::<f64>().ok())
        .filter(|timestamp| timestamp.is_finite())
        .collect();
    normalize_scene_candidates(duration_seconds, &candidates)
}

#[derive(Clone, Copy)]
enum Metric {
    Blur,
    SceneScore,
    Brightness,
    Spatial,
    Temporal,
}

/// Legacy `STRUCTURAL_METRIC_FIELDS`.
fn structural_metric(key: &str) -> Option<Metric> {
    match key {
        "lavfi.blur" => Some(Metric::Blur),
        "lavfi.scd.score" => Some(Metric::SceneScore),
        "lavfi.signalstats.YAVG" => Some(Metric::Brightness),
        "lavfi.siti.si" => Some(Metric::Spatial),
        "lavfi.siti.ti" => Some(Metric::Temporal),
        _ => None,
    }
}

fn metric_slot(sample: &mut StructuralSample, metric: Metric) -> &mut Option<f64> {
    match metric {
        Metric::Blur => &mut sample.blur,
        Metric::SceneScore => &mut sample.scene_score,
        Metric::Brightness => &mut sample.brightness,
        Metric::Spatial => &mut sample.spatial_information,
        Metric::Temporal => &mut sample.temporal_information,
    }
}

fn metric_value(sample: &StructuralSample, metric: Metric) -> Option<f64> {
    match metric {
        Metric::Blur => sample.blur,
        Metric::SceneScore => sample.scene_score,
        Metric::Brightness => sample.brightness,
        Metric::Spatial => sample.spatial_information,
        Metric::Temporal => sample.temporal_information,
    }
}

/// Legacy `parseStructuralSamples`.
fn parse_structural_samples(output: &str, duration_seconds: f64) -> Vec<StructuralSample> {
    static SAMPLE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?-u:\b)pts_time:([+-]?(?:[0-9]+(?:\.[0-9]*)?|\.[0-9]+))[^\n]*\r?\n([A-Za-z0-9_.]+)=(\S+)",
        )
        .expect("structural sample pattern")
    });
    let mut samples: Vec<StructuralSample> = Vec::new();
    for capture in SAMPLE.captures_iter(output) {
        let timestamp = round3(capture[1].parse::<f64>().unwrap_or(f64::NAN));
        let field = structural_metric(&capture[2]);
        let metric = js_number_text(&capture[3]);
        let position = samples
            .iter()
            .position(|sample| sample.timestamp_seconds == timestamp);
        let Some(field) = field else { continue };
        if !(0.0..duration_seconds).contains(&timestamp) {
            continue;
        }
        if !metric.is_finite() && position.is_none() {
            continue;
        }
        let index = match position {
            Some(index) => index,
            None => {
                if samples.len() >= STRUCTURAL_ANALYSIS_MAX_SAMPLES {
                    continue;
                }
                samples.push(StructuralSample {
                    timestamp_seconds: timestamp,
                    ..StructuralSample::default()
                });
                samples.len() - 1
            }
        };
        *metric_slot(&mut samples[index], field) = metric.is_finite().then_some(metric);
    }
    samples.sort_by(|left, right| left.timestamp_seconds.total_cmp(&right.timestamp_seconds));
    samples
}

/// Legacy `parseStructuralMetricEvents`.
fn parse_metric_events(output: &str, metric: &str) -> Vec<f64> {
    let Ok(pattern) = Regex::new(&format!(
        r"{metric}:\s*([+-]?(?:[0-9]+(?:\.[0-9]*)?|\.[0-9]+))"
    )) else {
        return Vec::new();
    };
    pattern
        .captures_iter(output)
        .filter_map(|capture| capture[1].parse::<f64>().ok())
        .filter(|value| value.is_finite())
        .collect()
}

/// Legacy `parseFreezeIntervals`.
fn parse_freeze_intervals(output: &str, duration_seconds: f64) -> Vec<StructuralInterval> {
    let starts = parse_metric_events(output, "freeze_start");
    let ends = parse_metric_events(output, "freeze_end");
    let durations = parse_metric_events(output, "freeze_duration");
    starts
        .iter()
        .enumerate()
        .map(|(index, start)| {
            let start_seconds = start.clamp(0.0, duration_seconds);
            let inferred_end = start
                + durations
                    .get(index)
                    .copied()
                    .unwrap_or(duration_seconds - start);
            let end_seconds = ends
                .get(index)
                .copied()
                .unwrap_or(inferred_end)
                .clamp(start_seconds, duration_seconds);
            StructuralInterval {
                end_seconds,
                start_seconds,
            }
        })
        .filter(|interval| interval.end_seconds - interval.start_seconds >= 1.0)
        .collect()
}

/// Legacy `parseVideoStructuralAnalysis`.
pub(crate) fn parse_structural_analysis(
    metadata_output: &str,
    diagnostic_output: &str,
    duration_seconds: f64,
) -> Result<StructuralAnalysis, VideoRuntimeError> {
    static SCENE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"lavfi\.scd\.score:\s*[0-9.]+,\s*lavfi\.scd\.time:\s*([0-9.]+)")
            .expect("scene pattern")
    });
    if !duration_seconds.is_finite() || duration_seconds <= 0.0 {
        return Err("Video structural analysis requires a positive duration".into());
    }
    let samples = parse_structural_samples(metadata_output, duration_seconds);
    let mut candidates: Vec<f64> = samples
        .iter()
        .filter(|sample| sample.scene_score.unwrap_or(0.0) >= STRUCTURAL_SCENE_THRESHOLD)
        .map(|sample| sample.timestamp_seconds)
        .collect();
    candidates.extend(
        SCENE
            .captures_iter(diagnostic_output)
            .map(|capture| capture[1].parse::<f64>().unwrap_or(f64::NAN)),
    );
    Ok(StructuralAnalysis {
        freeze_intervals: parse_freeze_intervals(diagnostic_output, duration_seconds),
        scene_candidates: normalize_scene_candidates(duration_seconds, &candidates),
        samples,
    })
}

struct Segment {
    end_seconds: f64,
    frozen: bool,
    priority: f64,
    start_seconds: f64,
}

/// Legacy `averageStructuralMetric`.
fn average(values: impl Iterator<Item = Option<f64>>) -> Option<f64> {
    let finite: Vec<f64> = values.flatten().filter(|value| value.is_finite()).collect();
    (!finite.is_empty()).then(|| finite.iter().sum::<f64>() / finite.len() as f64)
}

/// Legacy `normalizedStructuralMetric`.
fn normalized_metric(
    samples: &[&StructuralSample],
    metric: Metric,
    fallback: f64,
    scale: f64,
) -> f64 {
    let value =
        average(samples.iter().map(|sample| metric_value(sample, metric))).unwrap_or(fallback);
    (value / scale).clamp(0.0, 1.0)
}

/// Legacy `structuralSegmentPriority`.
fn segment_priority(
    start_seconds: f64,
    end_seconds: f64,
    analysis: &StructuralAnalysis,
) -> Segment {
    let length = end_seconds - start_seconds;
    let samples: Vec<&StructuralSample> = analysis
        .samples
        .iter()
        .filter(|sample| {
            sample.timestamp_seconds >= start_seconds && sample.timestamp_seconds < end_seconds
        })
        .collect();
    let frozen_seconds: f64 = analysis
        .freeze_intervals
        .iter()
        .map(|interval| {
            (end_seconds.min(interval.end_seconds) - start_seconds.max(interval.start_seconds))
                .max(0.0)
        })
        .sum();
    let freeze_coverage = (frozen_seconds / length).min(1.0);
    let spatial = normalized_metric(&samples, Metric::Spatial, 40.0, 100.0);
    let temporal = normalized_metric(&samples, Metric::Temporal, 10.0, 30.0);
    let sharpness = 1.0 - normalized_metric(&samples, Metric::Blur, 10.0, 20.0);
    let brightness = average(samples.iter().map(|sample| sample.brightness));
    let exposure = match brightness {
        Some(value) if !(24.0..=232.0).contains(&value) => 0.25,
        _ => 1.0,
    };
    let interest = exposure * (0.2 + spatial * 0.3 + temporal * 0.4 + sharpness * 0.1);
    let max_temporal = samples
        .iter()
        .map(|sample| sample.temporal_information.unwrap_or(0.0))
        .fold(0.0, f64::max);
    Segment {
        end_seconds,
        frozen: freeze_coverage >= 0.8 && max_temporal <= 1.0,
        priority: length * interest.max(0.05) * (1.0 - freeze_coverage * 0.75),
        start_seconds,
    }
}

/// Legacy `allocateStructuralFrames`.
fn allocate_frames(segments: &[Segment], frame_count: usize) -> Vec<usize> {
    if segments.len() > frame_count {
        return vec![0; segments.len()];
    }
    let allocation = vec![1; segments.len()];
    let mut remaining = (frame_count - segments.len()) as f64;
    let total_priority: f64 = segments
        .iter()
        .map(|segment| {
            if segment.frozen {
                0.0
            } else {
                segment.priority
            }
        })
        .sum();
    if total_priority <= 0.0 {
        return allocation;
    }
    let ideal: Vec<f64> = segments
        .iter()
        .map(|segment| {
            if segment.frozen {
                0.0
            } else {
                (segment.priority / total_priority) * remaining
            }
        })
        .collect();
    let mut extras: Vec<f64> = ideal.iter().map(|value| value.floor()).collect();
    remaining -= extras.iter().sum::<f64>();
    let mut order: Vec<(usize, f64)> = ideal
        .iter()
        .enumerate()
        .map(|(index, value)| (index, value - value.floor()))
        .collect();
    order.sort_by(|left, right| right.1.total_cmp(&left.1).then(left.0.cmp(&right.0)));
    let mut index = 0usize;
    while (index as f64) < remaining {
        let Some((slot, _)) = order.get(index) else {
            break;
        };
        extras[*slot] += 1.0;
        index += 1;
    }
    allocation
        .iter()
        .zip(extras)
        .map(|(base, extra)| base + extra as usize)
        .collect()
}

/// Legacy `timestampsFromSegmentAllocation`.
fn timestamps_from_allocation(segments: &[Segment], allocation: &[usize]) -> Vec<f64> {
    segments
        .iter()
        .zip(allocation)
        .flat_map(|(segment, count)| {
            (0..*count).map(move |index| {
                segment.start_seconds
                    + ((index as f64 + 0.5) * (segment.end_seconds - segment.start_seconds))
                        / *count as f64
            })
        })
        .collect()
}

fn shifted_uniform(
    start_seconds: f64,
    end_seconds: f64,
    frame_count: usize,
) -> Result<Vec<f64>, VideoRuntimeError> {
    Ok(frame_timestamps(end_seconds - start_seconds, frame_count)?
        .into_iter()
        .map(|timestamp| timestamp + start_seconds)
        .collect())
}

/// Legacy `calculateLengthWeightedSegmentTimestamps`.
fn length_weighted_timestamps(
    start_seconds: f64,
    end_seconds: f64,
    frame_count: usize,
    boundaries: &[f64],
) -> Result<Vec<f64>, VideoRuntimeError> {
    let uniform = shifted_uniform(start_seconds, end_seconds, frame_count)?;
    let starts = std::iter::once(start_seconds).chain(boundaries.iter().copied());
    let ends = boundaries
        .iter()
        .copied()
        .chain(std::iter::once(end_seconds));
    let segments: Vec<Segment> = starts
        .zip(ends)
        .map(|(start, end)| Segment {
            end_seconds: end,
            frozen: false,
            priority: end - start,
            start_seconds: start,
        })
        .collect();
    Ok(if segments.len() > frame_count {
        uniform
    } else {
        timestamps_from_allocation(&segments, &allocate_frames(&segments, frame_count))
    })
}

/// Legacy `calculateSegmentAwareTimestamps`.
pub(crate) fn segment_aware_timestamps(
    duration_seconds: f64,
    requested_frame_count: usize,
    scene_candidates: &[f64],
    focus_window: Option<FocusWindow>,
    analysis: Option<&StructuralAnalysis>,
) -> Result<Vec<f64>, VideoRuntimeError> {
    let start_seconds = focus_window.map_or(0.0, |window| window.start_seconds);
    let end_seconds = focus_window.map_or(duration_seconds, |window| window.end_seconds);
    let uniform = shifted_uniform(start_seconds, end_seconds, requested_frame_count)?;
    let structural: Vec<f64> = analysis
        .map(|analysis| {
            analysis
                .freeze_intervals
                .iter()
                .flat_map(|interval| [interval.start_seconds, interval.end_seconds])
                .collect()
        })
        .unwrap_or_default();
    let mut combined: Vec<f64> = scene_candidates
        .iter()
        .copied()
        .filter(|candidate| {
            !structural
                .iter()
                .any(|boundary| (candidate - boundary).abs() <= 1.0 / STRUCTURAL_ANALYSIS_FPS)
        })
        .collect();
    combined.extend(structural.iter().copied());
    let boundaries: Vec<f64> = normalize_scene_candidates(duration_seconds, &combined)
        .into_iter()
        .filter(|timestamp| *timestamp > start_seconds && *timestamp < end_seconds)
        .collect();
    let Some(analysis) = analysis else {
        return if boundaries.is_empty() {
            Ok(uniform)
        } else {
            length_weighted_timestamps(start_seconds, end_seconds, uniform.len(), &boundaries)
        };
    };
    let starts = std::iter::once(start_seconds).chain(boundaries.iter().copied());
    let ends = boundaries
        .iter()
        .copied()
        .chain(std::iter::once(end_seconds));
    let segments: Vec<Segment> = starts
        .zip(ends)
        .map(|(start, end)| segment_priority(start, end, analysis))
        .collect();
    if segments.len() > uniform.len() {
        return length_weighted_timestamps(start_seconds, end_seconds, uniform.len(), &boundaries);
    }
    let allocation = allocate_frames(&segments, uniform.len());
    Ok(timestamps_from_allocation(&segments, &allocation))
}

/// Legacy `calculateSamplingDecision`.
pub(crate) fn sampling_decision(
    duration_seconds: f64,
    requested_frame_count: usize,
    policy: SamplingPolicy,
    scene_candidates: &[f64],
    focus_window: Option<FocusWindow>,
    analysis: Option<&StructuralAnalysis>,
) -> Result<SamplingDecision, VideoRuntimeError> {
    let start_seconds = focus_window.map_or(0.0, |window| window.start_seconds);
    let end_seconds = focus_window.map_or(duration_seconds, |window| window.end_seconds);
    let uniform = shifted_uniform(start_seconds, end_seconds, requested_frame_count)?;
    let decision = |candidate_count, effective, requested, timestamps| SamplingDecision {
        metadata: SamplingMetadata {
            candidate_count,
            focus_window,
            policy_effective: effective,
            policy_requested: requested,
        },
        timestamps,
    };
    if policy == SamplingPolicy::Uniform {
        return Ok(decision(
            0,
            SamplingPolicy::Uniform,
            SamplingPolicy::Uniform,
            uniform,
        ));
    }
    let candidates: Vec<f64> = normalize_scene_candidates(duration_seconds, scene_candidates)
        .into_iter()
        .filter(|timestamp| *timestamp > start_seconds && *timestamp < end_seconds)
        .collect();
    let structural_evidence = analysis.is_some_and(|analysis| {
        analysis.samples.iter().any(|sample| {
            sample.timestamp_seconds >= start_seconds && sample.timestamp_seconds < end_seconds
        }) || analysis.freeze_intervals.iter().any(|interval| {
            interval.start_seconds < end_seconds && interval.end_seconds > start_seconds
        })
    });
    if policy == SamplingPolicy::SegmentAware && (!candidates.is_empty() || structural_evidence) {
        let timestamps = segment_aware_timestamps(
            duration_seconds,
            requested_frame_count,
            &candidates,
            focus_window,
            analysis,
        )?;
        return Ok(decision(
            candidates.len(),
            SamplingPolicy::SegmentAware,
            SamplingPolicy::SegmentAware,
            timestamps,
        ));
    }
    if candidates.is_empty() {
        return Ok(decision(0, SamplingPolicy::Uniform, policy, uniform));
    }
    let frame_count = uniform.len();
    if frame_count == 1 {
        return Ok(decision(
            candidates.len(),
            SamplingPolicy::Uniform,
            SamplingPolicy::SceneAware,
            uniform,
        ));
    }
    let mut selected: Vec<f64> = if candidates.len() <= frame_count {
        candidates.clone()
    } else {
        let stride = (((candidates.len() - 1) as f64) / ((frame_count - 1) as f64))
            .ceil()
            .max(1.0) as usize;
        candidates
            .iter()
            .enumerate()
            .filter(|(index, _)| {
                *index == 0 || *index == candidates.len() - 1 || index % stride == 0
            })
            .map(|(_, candidate)| *candidate)
            .collect()
    };
    for timestamp in &uniform {
        if selected.len() >= frame_count {
            break;
        }
        if !selected
            .iter()
            .any(|candidate| (candidate - timestamp).abs() < 0.001)
        {
            selected.push(*timestamp);
        }
    }
    selected.sort_by(f64::total_cmp);
    while selected.len() > frame_count {
        let removable = selected.iter().position(|timestamp| {
            !candidates
                .iter()
                .any(|candidate| (candidate - timestamp).abs() < 0.001)
        });
        selected.remove(removable.unwrap_or(selected.len() - 2));
    }
    Ok(decision(
        candidates.len(),
        SamplingPolicy::SceneAware,
        SamplingPolicy::SceneAware,
        selected,
    ))
}

fn owned(args: &[&str]) -> Vec<String> {
    args.iter().map(|arg| (*arg).to_owned()).collect()
}

fn path_arg(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn valid_stream_index(stream_index: i64) -> Result<(), VideoRuntimeError> {
    if stream_index < 0 {
        return Err("Video stream index is invalid".into());
    }
    Ok(())
}

/// The `ffprobe` call of legacy `probeLocalVideo`.
pub(crate) fn probe_args(input: &Path) -> Vec<String> {
    let mut args = owned(&[
        "-v",
        "error",
        "-protocol_whitelist",
        "file",
        "-format_whitelist",
    ]);
    args.push(safe_format_whitelist());
    args.extend(owned(&[
        "-threads",
        "1",
        "-show_entries",
        "format=duration,format_name:stream=index,codec_type,width,height:stream_disposition=default,attached_pic",
        "-of",
        "json",
    ]));
    args.push(path_arg(input));
    args
}

/// The `ffmpeg` call of legacy `detectSceneChangeTimestamps`.
pub(crate) fn scene_args(input: &Path, stream_index: i64) -> Vec<String> {
    let mut args = owned(&[
        "-nostdin",
        "-hide_banner",
        "-loglevel",
        "info",
        "-protocol_whitelist",
        "file",
        "-format_whitelist",
    ]);
    args.push(safe_format_whitelist());
    args.extend(owned(&["-threads", "1", "-i"]));
    args.push(path_arg(input));
    args.push("-map".to_owned());
    args.push(format!("0:{stream_index}"));
    args.extend(owned(&[
        "-vf",
        "select='gt(scene,0.30)',showinfo",
        "-an",
        "-f",
        "null",
        "-",
    ]));
    args
}

/// Legacy `STRUCTURAL_ANALYSIS_FILTER`.
fn structural_filter() -> String {
    let mut parts = vec![
        format!("scale=w='min({STRUCTURAL_ANALYSIS_MAX_WIDTH},iw)':h=-2:flags=fast_bilinear"),
        format!("scdet=threshold={STRUCTURAL_SCENE_THRESHOLD}"),
        "freezedetect=n=-60dB:d=1".to_owned(),
        format!("fps={STRUCTURAL_ANALYSIS_FPS}"),
        "siti".to_owned(),
        "blurdetect=radius=10:block_width=32:block_height=32".to_owned(),
        "signalstats".to_owned(),
    ];
    for key in [
        "lavfi.scd.score",
        "lavfi.siti.si",
        "lavfi.siti.ti",
        "lavfi.blur",
        "lavfi.signalstats.YAVG",
    ] {
        parts.push(format!("metadata=mode=print:key={key}:file=-"));
    }
    parts.join(",")
}

/// The `ffmpeg` call of legacy `analyzeVideoStructure`.
pub(crate) fn structural_args(input: &Path, stream_index: i64) -> Vec<String> {
    let mut args = owned(&[
        "-nostdin",
        "-hide_banner",
        "-loglevel",
        "info",
        "-nostats",
        "-protocol_whitelist",
        "file",
        "-format_whitelist",
    ]);
    args.push(safe_format_whitelist());
    args.extend(owned(&["-threads", "1", "-filter_threads", "1", "-i"]));
    args.push(path_arg(input));
    args.push("-map".to_owned());
    args.push(format!("0:{stream_index}"));
    args.push("-vf".to_owned());
    args.push(structural_filter());
    args.extend(owned(&["-an", "-frames:v"]));
    args.push(STRUCTURAL_ANALYSIS_MAX_SAMPLES.to_string());
    args.extend(owned(&["-f", "null", "-"]));
    args
}

/// One frame grab of legacy `extractFramesFromLocalVideo`.
pub(crate) fn frame_args(
    input: &Path,
    stream_index: i64,
    timestamp_seconds: f64,
    output: &Path,
) -> Vec<String> {
    let mut args = owned(&[
        "-nostdin",
        "-hide_banner",
        "-loglevel",
        "error",
        "-protocol_whitelist",
        "file",
        "-format_whitelist",
    ]);
    args.push(safe_format_whitelist());
    args.extend(owned(&["-threads", "1", "-filter_threads", "1", "-ss"]));
    args.push(to_fixed3(timestamp_seconds));
    args.push("-i".to_owned());
    args.push(path_arg(input));
    args.push("-map".to_owned());
    args.push(format!("0:{stream_index}"));
    args.extend(owned(&[
        "-vf",
        "scale=w='min(1024,iw)':h='min(1024,ih)':force_original_aspect_ratio=decrease",
        "-frames:v",
        "1",
        "-q:v",
        "2",
        "-y",
    ]));
    args.push(path_arg(output));
    args
}

/// The `ffmpeg` call of legacy `extractVideoAudioFromBytes` (no format
/// whitelist: the probe already validated the container).
pub(crate) fn audio_args(input: &Path, duration_seconds: f64, output: &Path) -> Vec<String> {
    let mut args = owned(&[
        "-nostdin",
        "-hide_banner",
        "-loglevel",
        "error",
        "-protocol_whitelist",
        "file",
        "-threads",
        "1",
        "-i",
    ]);
    args.push(path_arg(input));
    args.extend(owned(&["-vn", "-map", "0:a:0", "-ac"]));
    args.push(VIDEO_AUDIO_CHANNELS.to_string());
    args.push("-ar".to_owned());
    args.push(VIDEO_AUDIO_SAMPLE_RATE_HZ.to_string());
    args.extend(owned(&["-sample_fmt", "s16", "-t"]));
    args.push(to_fixed3(duration_seconds));
    args.extend(owned(&["-f", "wav", "-y"]));
    args.push(path_arg(output));
    args
}

/// Legacy `VideoProbeMetadata`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ProbeMetadata {
    pub(crate) duration_seconds: f64,
    pub(crate) format_name: String,
    pub(crate) height: f64,
    pub(crate) stream_index: i64,
    pub(crate) width: f64,
}

fn disposition_flag(stream: &Value, key: &str) -> bool {
    stream
        .get("disposition")
        .and_then(Value::as_object)
        .and_then(|disposition| disposition.get(key))
        .is_some_and(|value| value.as_f64() == Some(1.0) || value.as_str() == Some("1"))
}

/// The validation of legacy `probeLocalVideo` over the ffprobe JSON answer.
pub(crate) fn parse_probe(
    stdout: &str,
    max_duration_seconds: f64,
) -> Result<ProbeMetadata, VideoRuntimeError> {
    let parsed: Value = serde_json::from_str(stdout).unwrap_or(Value::Null);
    let format = parsed.get("format");
    let duration_seconds = js_number(format.and_then(|format| format.get("duration")));
    let format_name = format
        .and_then(|format| format.get("format_name"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let streams: Vec<&Value> = match parsed.get("streams").and_then(Value::as_array) {
        // A null entry makes the legacy filter throw: no stream is read.
        Some(streams) if streams.iter().any(Value::is_null) => Vec::new(),
        Some(streams) => streams
            .iter()
            .filter(|stream| stream.get("codec_type").and_then(Value::as_str) == Some("video"))
            .collect(),
        None => Vec::new(),
    };
    let playable: Vec<&Value> = streams
        .into_iter()
        .filter(|stream| !disposition_flag(stream, "attached_pic"))
        .collect();
    let all_safe = !playable.is_empty()
        && !playable.iter().any(|stream| {
            let width = js_number(stream.get("width"));
            let height = js_number(stream.get("height"));
            let index = js_number(stream.get("index"));
            !is_integer(index)
                || index < 0.0
                || !is_integer(width)
                || !is_integer(height)
                || width < 1.0
                || height < 1.0
                || width > VIDEO_MAX_DIMENSION
                || height > VIDEO_MAX_DIMENSION
                || width * height > VIDEO_MAX_PIXELS
        });
    let mut ordered = playable.clone();
    ordered.sort_by(|left, right| {
        let preference = u8::from(disposition_flag(right, "default"))
            .cmp(&u8::from(disposition_flag(left, "default")));
        preference
            .then_with(|| js_number(left.get("index")).total_cmp(&js_number(right.get("index"))))
    });
    if !duration_seconds.is_finite() || duration_seconds <= 0.0 {
        return Err("Video runtime returned invalid duration metadata".into());
    }
    if duration_seconds > max_duration_seconds {
        return Err("Video exceeds the maximum duration".into());
    }
    let lowered = format_name.to_lowercase();
    let formats: Vec<&str> = lowered
        .split(',')
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
        .collect();
    if formats.is_empty() || formats.iter().any(|entry| !SAFE_FORMATS.contains(entry)) {
        return Err("Video container format is not allowed".into());
    }
    if playable.is_empty() {
        return Err("Video container has no playable video stream".into());
    }
    if !all_safe {
        return Err("Video stream metadata or dimensions exceed the safe processing limit".into());
    }
    let selected = ordered[0];
    Ok(ProbeMetadata {
        duration_seconds,
        format_name,
        height: js_number(selected.get("height")),
        stream_index: js_number(selected.get("index")) as i64,
        width: js_number(selected.get("width")),
    })
}

/// Legacy `probeLocalVideo` (600 seconds at most by default).
pub(crate) async fn probe_local_video<R: VideoRunner>(
    runner: &R,
    input: &Path,
    max_duration_seconds: f64,
    timeout: Duration,
) -> Result<ProbeMetadata, VideoRuntimeError> {
    assert_local_path(input)?;
    let output = runner
        .run(Executable::Ffprobe, probe_args(input), timeout)
        .await?;
    parse_probe(&output.stdout, max_duration_seconds)
}

/// Legacy `detectSceneChangeTimestamps`.
pub(crate) async fn detect_scene_changes<R: VideoRunner>(
    runner: &R,
    input: &Path,
    duration_seconds: f64,
    stream_index: i64,
    timeout: Duration,
) -> Result<Vec<f64>, VideoRuntimeError> {
    assert_local_path(input)?;
    valid_stream_index(stream_index)?;
    let output = runner
        .run(Executable::Ffmpeg, scene_args(input, stream_index), timeout)
        .await?;
    Ok(parse_scene_change_timestamps(
        &format!("{}\n{}", output.stdout, output.stderr),
        duration_seconds,
    ))
}

/// Legacy `analyzeVideoStructure` (at most 30 seconds).
pub(crate) async fn analyze_structure<R: VideoRunner>(
    runner: &R,
    input: &Path,
    duration_seconds: f64,
    stream_index: i64,
    timeout: Duration,
) -> Result<StructuralAnalysis, VideoRuntimeError> {
    assert_local_path(input)?;
    if !duration_seconds.is_finite() || duration_seconds <= 0.0 {
        return Err("Video structural analysis requires a positive duration".into());
    }
    valid_stream_index(stream_index)?;
    let output = runner
        .run(
            Executable::Ffmpeg,
            structural_args(input, stream_index),
            timeout.min(STEP_TIMEOUT),
        )
        .await?;
    parse_structural_analysis(&output.stdout, &output.stderr, duration_seconds)
}

/// Legacy `VideoFrameFile`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct FrameFile {
    pub(crate) path: PathBuf,
    pub(crate) timestamp_seconds: f64,
}

/// The options of legacy `extractFramesFromLocalVideo`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct FrameOptions {
    pub(crate) frame_count: usize,
    pub(crate) focus: Option<FocusBounds>,
    pub(crate) policy: SamplingPolicy,
    pub(crate) timeout: Duration,
}

/// Legacy `extractFramesFromLocalVideo`: a failed scene or structural pass
/// falls back to uniform sampling.
pub(crate) async fn extract_frames_from_local_video<R: VideoRunner>(
    runner: &R,
    input: &Path,
    output_directory: &Path,
    metadata: &ProbeMetadata,
    options: FrameOptions,
) -> Result<(Vec<FrameFile>, SamplingMetadata), VideoRuntimeError> {
    assert_local_path(input)?;
    assert_local_path(output_directory)?;
    let step_timeout = options.timeout.min(STEP_TIMEOUT);
    let mut candidates = Vec::new();
    let mut analysis = None;
    match options.policy {
        SamplingPolicy::Uniform => {}
        SamplingPolicy::SegmentAware => {
            if let Ok(result) = analyze_structure(
                runner,
                input,
                metadata.duration_seconds,
                metadata.stream_index,
                step_timeout,
            )
            .await
            {
                candidates = result.scene_candidates.clone();
                analysis = Some(result);
            }
        }
        SamplingPolicy::SceneAware => {
            candidates = detect_scene_changes(
                runner,
                input,
                metadata.duration_seconds,
                metadata.stream_index,
                step_timeout,
            )
            .await
            .unwrap_or_default();
        }
    }
    let focus_window = match options.focus {
        Some(bounds) => resolve_focus_window(metadata.duration_seconds, bounds)?,
        None => None,
    };
    let decision = sampling_decision(
        metadata.duration_seconds,
        options.frame_count,
        options.policy,
        &candidates,
        focus_window,
        analysis.as_ref(),
    )?;
    valid_stream_index(metadata.stream_index)?;
    let mut frames = Vec::with_capacity(decision.timestamps.len());
    for (index, timestamp_seconds) in decision.timestamps.iter().copied().enumerate() {
        let path = output_directory.join(format!("frame-{:02}.jpg", index + 1));
        runner
            .run(
                Executable::Ffmpeg,
                frame_args(input, metadata.stream_index, timestamp_seconds, &path),
                options.timeout,
            )
            .await?;
        frames.push(FrameFile {
            path,
            timestamp_seconds,
        });
    }
    Ok((frames, decision.metadata))
}

/// Legacy `readBoundedExtractedFrames`.
pub(crate) async fn read_bounded_frames(
    frames: &[FrameFile],
    max_frame_bytes: u64,
    max_total_bytes: u64,
) -> Result<Vec<Vec<u8>>, VideoRuntimeError> {
    let mut total = 0u64;
    let mut sizes = Vec::with_capacity(frames.len());
    for frame in frames {
        let metadata = tokio::fs::metadata(&frame.path)
            .await
            .map_err(|_| VideoRuntimeError::Io)?;
        if !metadata.is_file() || metadata.len() < 1 || metadata.len() > max_frame_bytes {
            return Err("Extracted video frame byte limit exceeded".into());
        }
        total += metadata.len();
        if total > max_total_bytes {
            return Err("Extracted video total frame byte limit exceeded".into());
        }
        sizes.push(metadata.len());
    }
    let mut output = Vec::with_capacity(frames.len());
    for (frame, size) in frames.iter().zip(sizes) {
        let bytes = tokio::fs::read(&frame.path)
            .await
            .map_err(|_| VideoRuntimeError::Io)?;
        if bytes.len() as u64 != size {
            return Err("Extracted video frame changed before it could be read".into());
        }
        output.push(bytes);
    }
    Ok(output)
}

/// An owner-only directory (mode 0700 where permissions apply).
fn create_private_dir(path: &Path) -> Result<(), VideoRuntimeError> {
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(path).map_err(|_| VideoRuntimeError::Io)
}

/// A private temporary directory (legacy `mkdtemp`, mode 0700), removed with
/// everything in it when dropped.
struct TempDir(PathBuf);

impl TempDir {
    fn create(prefix: &str) -> Result<Self, VideoRuntimeError> {
        let mut suffix = [0u8; 8];
        getrandom::fill(&mut suffix).map_err(|_| VideoRuntimeError::Io)?;
        let path = std::env::temp_dir().join(format!("{prefix}{}", hex::encode(suffix)));
        create_private_dir(&path)?;
        Ok(Self(path))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Writes the media bytes owner-only (legacy `writeFile` mode 0600).
async fn write_private(path: &Path, bytes: &[u8]) -> Result<(), VideoRuntimeError> {
    use tokio::io::AsyncWriteExt;
    let mut options = tokio::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    options.mode(0o600);
    let mut file = options
        .open(path)
        .await
        .map_err(|_| VideoRuntimeError::Io)?;
    file.write_all(bytes)
        .await
        .map_err(|_| VideoRuntimeError::Io)?;
    file.flush().await.map_err(|_| VideoRuntimeError::Io)
}

/// Legacy `ExtractedVideoFrame`.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ExtractedFrame {
    pub(crate) data_uri: String,
    pub(crate) timestamp_seconds: f64,
}

/// The result of legacy `extractVideoFramesFromBytes`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ExtractedFrames {
    pub(crate) duration_seconds: f64,
    pub(crate) frames: Vec<ExtractedFrame>,
    pub(crate) sampling: SamplingMetadata,
}

/// Legacy `extractVideoFramesFromBytes`: the bytes in a private temporary
/// directory, probed, sampled and read back as JPEG data URIs.
pub(crate) async fn extract_frames_from_bytes<R: VideoRunner>(
    runner: &R,
    bytes: &[u8],
    options: FrameOptions,
    max_duration_seconds: f64,
) -> Result<ExtractedFrames, VideoRuntimeError> {
    let directory = TempDir::create("red-router-video-broker-")?;
    let input = directory.path().join("input.video");
    let frames_directory = directory.path().join("frames");
    create_private_dir(&frames_directory)?;
    write_private(&input, bytes).await?;
    let metadata = probe_local_video(
        runner,
        &input,
        max_duration_seconds,
        options.timeout.min(STEP_TIMEOUT),
    )
    .await?;
    let (files, sampling) =
        extract_frames_from_local_video(runner, &input, &frames_directory, &metadata, options)
            .await?;
    let contents =
        read_bounded_frames(&files, VIDEO_FRAME_MAX_BYTES, VIDEO_FRAMES_TOTAL_MAX_BYTES).await?;
    let engine = base64::engine::general_purpose::STANDARD;
    Ok(ExtractedFrames {
        duration_seconds: metadata.duration_seconds,
        frames: files
            .iter()
            .zip(contents)
            .map(|(file, content)| ExtractedFrame {
                data_uri: format!("{JPEG_FRAME_DATA_URI_PREFIX}{}", engine.encode(content)),
                timestamp_seconds: file.timestamp_seconds,
            })
            .collect(),
        sampling,
    })
}

/// Legacy `ExtractedVideoAudio`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ExtractedAudio {
    pub(crate) channels: u32,
    pub(crate) data_uri: String,
    pub(crate) duration_seconds: f64,
    pub(crate) sample_rate_hz: u32,
}

/// Legacy `extractVideoAudioFromBytes`: the first audio stream as a bounded
/// mono 16 kHz 16-bit PCM WAV.
pub(crate) async fn extract_audio_from_bytes<R: VideoRunner>(
    runner: &R,
    bytes: &[u8],
    max_duration_seconds: f64,
    max_output_bytes: u64,
    timeout: Duration,
) -> Result<ExtractedAudio, VideoRuntimeError> {
    let directory = TempDir::create("red-router-video-audio-broker-")?;
    let input = directory.path().join("input.video");
    let output = directory.path().join("audio.wav");
    write_private(&input, bytes).await?;
    let metadata = probe_local_video(
        runner,
        &input,
        max_duration_seconds,
        timeout.min(STEP_TIMEOUT),
    )
    .await?;
    runner
        .run(
            Executable::Ffmpeg,
            audio_args(&input, metadata.duration_seconds, &output),
            timeout,
        )
        .await?;
    let stats = tokio::fs::metadata(&output)
        .await
        .map_err(|_| VideoRuntimeError::Io)?;
    if !stats.is_file() || stats.len() < 1 {
        return Err("Video audio extraction produced no output".into());
    }
    if stats.len() > max_output_bytes {
        return Err("Extracted video audio byte limit exceeded".into());
    }
    let audio = tokio::fs::read(&output)
        .await
        .map_err(|_| VideoRuntimeError::Io)?;
    if audio.len() as u64 != stats.len() {
        return Err("Extracted video audio changed before it could be read".into());
    }
    Ok(ExtractedAudio {
        channels: VIDEO_AUDIO_CHANNELS,
        data_uri: format!(
            "data:audio/wav;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(audio)
        ),
        duration_seconds: metadata.duration_seconds,
        sample_rate_hz: VIDEO_AUDIO_SAMPLE_RATE_HZ,
    })
}

/// Legacy `decodeJpegFrameDataUri` / `estimateJpegFrameBytes` pattern: the
/// base64 payload of a JPEG frame data URI (prefix case-insensitive).
fn jpeg_frame_payload(data_uri: &str) -> Result<&str, VideoRuntimeError> {
    let prefix_len = JPEG_FRAME_DATA_URI_PREFIX.len();
    let payload = data_uri
        .get(..prefix_len)
        .filter(|prefix| prefix.eq_ignore_ascii_case(JPEG_FRAME_DATA_URI_PREFIX))
        .and_then(|_| data_uri.get(prefix_len..))
        .filter(|payload| {
            !payload.is_empty()
                && payload
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'/' | b'='))
        });
    payload.ok_or(VideoRuntimeError::Invalid(
        "Video frame is not a JPEG data URI",
    ))
}

/// Legacy `estimateJpegFrameBytes`.
pub(crate) fn estimate_jpeg_frame_bytes(data_uri: &str) -> Result<usize, VideoRuntimeError> {
    let encoded = jpeg_frame_payload(data_uri)?;
    let padding = if encoded.ends_with("==") {
        2
    } else if encoded.ends_with('=') {
        1
    } else {
        0
    };
    Ok((encoded.len() * 3 / 4).saturating_sub(padding))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const ORACLE: &str = include_str!("video_bridge_runtime_oracle.json");

    fn oracle() -> Value {
        serde_json::from_str(ORACLE).unwrap()
    }

    /// Numbers compared as doubles (the oracle writes integral doubles as
    /// integers); with `drop_nulls`, a null member is an absent one.
    fn norm(value: &Value, drop_nulls: bool) -> Value {
        match value {
            Value::Number(number) => json!(number.as_f64().unwrap()),
            Value::Array(items) => {
                Value::Array(items.iter().map(|item| norm(item, drop_nulls)).collect())
            }
            Value::Object(map) => Value::Object(
                map.iter()
                    .filter(|(_, item)| !(drop_nulls && item.is_null()))
                    .map(|(key, item)| (key.clone(), norm(item, drop_nulls)))
                    .collect(),
            ),
            other => other.clone(),
        }
    }

    fn numbers(value: &Value) -> Vec<f64> {
        value
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item.as_f64().unwrap())
            .collect()
    }

    fn interval(value: &Value) -> StructuralInterval {
        StructuralInterval {
            end_seconds: value["endSeconds"].as_f64().unwrap(),
            start_seconds: value["startSeconds"].as_f64().unwrap(),
        }
    }

    fn analysis_from(value: &Value) -> Option<StructuralAnalysis> {
        if value.is_null() {
            return None;
        }
        let metric = |sample: &Value, key: &str| sample.get(key).and_then(Value::as_f64);
        Some(StructuralAnalysis {
            freeze_intervals: value["freezeIntervals"]
                .as_array()
                .unwrap()
                .iter()
                .map(interval)
                .collect(),
            samples: value["samples"]
                .as_array()
                .unwrap()
                .iter()
                .map(|sample| StructuralSample {
                    blur: metric(sample, "blur"),
                    brightness: metric(sample, "brightness"),
                    scene_score: metric(sample, "sceneScore"),
                    spatial_information: metric(sample, "spatialInformation"),
                    temporal_information: metric(sample, "temporalInformation"),
                    timestamp_seconds: sample["timestampSeconds"].as_f64().unwrap(),
                })
                .collect(),
            scene_candidates: numbers(&value["sceneCandidates"]),
        })
    }

    fn analysis_json(analysis: &StructuralAnalysis) -> Value {
        json!({
            "freezeIntervals": analysis.freeze_intervals.iter().map(|interval| json!({
                "endSeconds": interval.end_seconds,
                "startSeconds": interval.start_seconds,
            })).collect::<Vec<_>>(),
            "samples": analysis.samples.iter().map(|sample| json!({
                "timestampSeconds": sample.timestamp_seconds,
                "blur": sample.blur,
                "brightness": sample.brightness,
                "sceneScore": sample.scene_score,
                "spatialInformation": sample.spatial_information,
                "temporalInformation": sample.temporal_information,
            })).collect::<Vec<_>>(),
            "sceneCandidates": analysis.scene_candidates,
        })
    }

    fn outcome<T>(result: Result<T, VideoRuntimeError>, view: impl Fn(T) -> Value) -> Value {
        match result {
            Ok(value) => json!({"ok": view(value)}),
            Err(error) => json!({"error": error.message()}),
        }
    }

    fn decision_json(decision: SamplingDecision) -> Value {
        let mut value = serde_json::to_value(&decision.metadata).unwrap();
        value["timestamps"] = json!(decision.timestamps);
        value
    }

    #[test]
    fn output_parsing_follows_the_legacy_oracle() {
        let oracle = oracle();
        for case in oracle["parse"]["scene"].as_array().unwrap() {
            let parsed = parse_scene_change_timestamps(
                case["output"].as_str().unwrap(),
                case["duration"].as_f64().unwrap(),
            );
            assert_eq!(parsed, numbers(&case["result"]), "{case}");
        }
        for case in oracle["parse"]["structural"].as_array().unwrap() {
            let parsed = parse_structural_analysis(
                case["metadata"].as_str().unwrap(),
                case["diagnostics"].as_str().unwrap(),
                case["duration"].as_f64().unwrap(),
            );
            assert_eq!(
                norm(&outcome(parsed, |analysis| analysis_json(&analysis)), true),
                norm(&case["result"], true),
                "{}",
                case["duration"]
            );
        }
    }

    #[test]
    fn sampling_follows_the_legacy_oracle() {
        let oracle = oracle();
        for case in oracle["sampling"].as_array().unwrap() {
            let policy: SamplingPolicy = serde_json::from_value(case["policy"].clone()).unwrap();
            let focus = (!case["focus"].is_null()).then(|| FocusWindow {
                end_seconds: case["focus"]["endSeconds"].as_f64().unwrap(),
                start_seconds: case["focus"]["startSeconds"].as_f64().unwrap(),
            });
            let analysis = analysis_from(&case["analysis"]);
            let decision = sampling_decision(
                case["duration"].as_f64().unwrap(),
                case["frames"].as_u64().unwrap() as usize,
                policy,
                &numbers(&case["candidates"]),
                focus,
                analysis.as_ref(),
            );
            assert_eq!(
                norm(&outcome(decision, decision_json), false),
                norm(&case["result"], false),
                "{case}"
            );
        }
        for case in oracle["focus"].as_array().unwrap() {
            let bound = |key: &str| match &case["bounds"][key] {
                Value::Null => None,
                Value::String(_) => Some(f64::NAN),
                value => value.as_f64(),
            };
            let window = resolve_focus_window(
                case["duration"].as_f64().unwrap(),
                FocusBounds {
                    start_seconds: bound("startSeconds"),
                    end_seconds: bound("endSeconds"),
                },
            );
            assert_eq!(
                norm(&outcome(window, |window| json!(window)), false),
                norm(&case["result"], false),
                "{case}"
            );
        }
    }

    #[test]
    fn to_fixed_matches_javascript() {
        for case in oracle()["toFixed"].as_array().unwrap() {
            assert_eq!(
                to_fixed3(case["value"].as_f64().unwrap()),
                case["fixed"].as_str().unwrap(),
                "{case}"
            );
        }
    }

    #[test]
    fn ffprobe_answers_are_validated_like_the_legacy_probe() {
        let oracle = oracle();
        let input = Path::new("/tmp/in.video");
        for case in oracle["probe"].as_array().unwrap() {
            let call = &case["calls"][0];
            assert_eq!(call["executable"], "ffprobe");
            assert_eq!(call["timeoutMs"], 30_000);
            assert_eq!(json!(probe_args(input)), call["args"]);
            let parsed = parse_probe(case["stdout"].as_str().unwrap(), 600.0);
            let view = |metadata: ProbeMetadata| {
                json!({
                    "durationSeconds": metadata.duration_seconds,
                    "formatName": metadata.format_name,
                    "height": metadata.height,
                    "streamIndex": metadata.stream_index,
                    "width": metadata.width,
                })
            };
            assert_eq!(
                norm(&outcome(parsed, view), false),
                norm(&case["result"], false),
                "{}",
                case["stdout"]
            );
        }
    }

    struct FakeRunner<F> {
        calls: Mutex<Vec<Value>>,
        answer: F,
    }

    impl<F> FakeRunner<F>
    where
        F: Fn(Executable, &[String]) -> Result<CommandOutput, VideoRuntimeError> + Sync,
    {
        fn new(answer: F) -> Self {
            Self {
                calls: Mutex::new(Vec::new()),
                answer,
            }
        }

        fn calls(&self) -> Vec<Value> {
            self.calls.lock().unwrap().clone()
        }
    }

    impl<F> VideoRunner for FakeRunner<F>
    where
        F: Fn(Executable, &[String]) -> Result<CommandOutput, VideoRuntimeError> + Sync,
    {
        async fn run(
            &self,
            executable: Executable,
            args: Vec<String>,
            timeout: Duration,
        ) -> Result<CommandOutput, VideoRuntimeError> {
            let answer = (self.answer)(executable, &args);
            self.calls.lock().unwrap().push(json!({
                "executable": executable.name(),
                "args": args,
                "timeoutMs": timeout.as_millis() as u64,
            }));
            answer
        }
    }

    fn stdout(text: &str) -> Result<CommandOutput, VideoRuntimeError> {
        Ok(CommandOutput {
            stdout: text.to_owned(),
            stderr: String::new(),
        })
    }

    #[tokio::test]
    async fn the_runtime_probe_reads_both_versions() {
        let oracle = oracle();
        for case in oracle["probes"].as_array().unwrap() {
            let output = case["output"].as_str().unwrap().to_owned();
            let runner = FakeRunner::new(move |_, _: &[String]| stdout(&output));
            let status = probe_runtime_with(&runner).await;
            assert_eq!(json!(status), case["result"], "{}", case["output"]);
            let calls = runner.calls();
            assert_eq!(calls.len(), 2);
            for (call, executable) in calls.iter().zip(["ffmpeg", "ffprobe"]) {
                assert_eq!(call["executable"], executable);
                assert_eq!(call["args"], json!(["-version"]));
                assert_eq!(call["timeoutMs"], 5_000);
            }
        }
        let missing = FakeRunner::new(|_, _: &[String]| Err(VideoRuntimeError::Missing));
        assert_eq!(json!(probe_runtime_with(&missing).await), oracle["missing"]);
    }

    #[tokio::test]
    async fn an_absent_binary_is_the_named_refusal() {
        let runner = SystemRunner::with_programs(
            "red-router-track-test-missing-ffmpeg",
            "red-router-track-test-missing-ffprobe",
        );
        let error = runner
            .run(
                Executable::Ffmpeg,
                vec!["-version".to_owned()],
                PROBE_TIMEOUT,
            )
            .await
            .unwrap_err();
        assert_eq!(error, VideoRuntimeError::Missing);
        assert_eq!(error.code(), "video_runtime_missing");
        let status = probe_runtime_with(&runner).await;
        assert!(!status.available);
        assert_eq!(
            status.reason,
            Some("FFmpeg and ffprobe are not available on PATH")
        );
        // Extraction refuses before any frame is read.
        let refused = extract_frames_from_bytes(
            &runner,
            b"not a video",
            FrameOptions {
                frame_count: 2,
                focus: None,
                policy: SamplingPolicy::Uniform,
                timeout: Duration::from_secs(5),
            },
            600.0,
        )
        .await
        .unwrap_err();
        assert_eq!(refused, VideoRuntimeError::Missing);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn frame_extraction_issues_the_legacy_commands() {
        let oracle = oracle();
        let metadata = ProbeMetadata {
            duration_seconds: 10.0,
            format_name: "mp4".to_owned(),
            height: 480.0,
            stream_index: 1,
            width: 640.0,
        };
        for case in oracle["extraction"].as_array().unwrap() {
            let scene = case["sceneOutput"].as_str().map(str::to_owned);
            let runner = FakeRunner::new(move |_, args: &[String]| {
                match (&scene, args.iter().any(|arg| arg == "null")) {
                    (None, true) => Err(VideoRuntimeError::Failed),
                    (scene, _) => Ok(CommandOutput {
                        stdout: String::new(),
                        stderr: scene.clone().unwrap_or_default(),
                    }),
                }
            });
            let policy: SamplingPolicy = serde_json::from_value(case["policy"].clone()).unwrap();
            let focus = (!case["focus"].is_null()).then(|| FocusBounds {
                start_seconds: case["focus"]["startSeconds"].as_f64(),
                end_seconds: case["focus"]["endSeconds"].as_f64(),
            });
            let (frames, sampling) = extract_frames_from_local_video(
                &runner,
                Path::new("/tmp/work/input.video"),
                Path::new("/tmp/work/frames"),
                &metadata,
                FrameOptions {
                    frame_count: case["frames"].as_u64().unwrap() as usize,
                    focus,
                    policy,
                    timeout: Duration::from_millis(45_000),
                },
            )
            .await
            .unwrap();
            assert_eq!(
                runner.calls(),
                case["calls"].as_array().unwrap().clone(),
                "{}",
                case["policy"]
            );
            let result = json!({
                "frames": frames.iter().map(|frame| json!({
                    "path": frame.path.to_string_lossy(),
                    "timestampSeconds": frame.timestamp_seconds,
                })).collect::<Vec<_>>(),
                "sampling": sampling,
            });
            assert_eq!(norm(&result, false), norm(&case["result"], false));
        }
    }

    #[test]
    fn audio_extraction_builds_the_legacy_commands() {
        let calls = oracle()["audioCalls"].clone();
        let input = Path::new("/tmp/oracle/input.video");
        assert_eq!(calls[0]["executable"], "ffprobe");
        assert_eq!(calls[0]["args"], json!(probe_args(input)));
        assert_eq!(calls[0]["timeoutMs"], 30_000);
        assert_eq!(calls[1]["executable"], "ffmpeg");
        assert_eq!(
            calls[1]["args"],
            json!(audio_args(input, 12.5, Path::new("/tmp/oracle/audio.wav")))
        );
        assert_eq!(calls[1]["timeoutMs"], 90_000);
    }

    #[test]
    fn frame_payload_sizes_follow_the_frame_contract() {
        assert_eq!(
            estimate_jpeg_frame_bytes("data:image/jpeg;base64,AAAA"),
            Ok(3)
        );
        assert_eq!(
            estimate_jpeg_frame_bytes("DATA:IMAGE/JPEG;BASE64,AA=="),
            Ok(1)
        );
        assert_eq!(estimate_jpeg_frame_bytes("data:image/jpeg;base64,="), Ok(0));
        assert!(estimate_jpeg_frame_bytes("data:image/png;base64,AAAA").is_err());
        assert!(estimate_jpeg_frame_bytes("data:image/jpeg;base64,A A").is_err());
    }

    #[test]
    fn local_paths_are_required() {
        assert!(assert_local_path(Path::new("relative/input.video")).is_err());
        assert!(assert_local_path(Path::new("file://x")).is_err());
    }
}
