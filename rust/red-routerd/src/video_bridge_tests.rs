use super::*;
use crate::video_bridge_runtime::{CommandOutput, Executable, VideoRuntimeError};
use crate::vision_bridge::CatalogRow;
use serde_json::json;

const ORACLE: &str = include_str!("video_bridge_oracle.json");

fn oracle() -> Value {
    serde_json::from_str(ORACLE).unwrap()
}

/// Every number as an `f64`, so `1` and `1.0` compare equal.
fn norm(value: &Value) -> Value {
    match value {
        Value::Number(number) => json!(number.as_f64().unwrap()),
        Value::Array(items) => Value::Array(items.iter().map(norm).collect()),
        Value::Object(object) => Value::Object(
            object
                .iter()
                .map(|(key, value)| (key.clone(), norm(value)))
                .collect(),
        ),
        other => other.clone(),
    }
}

fn shape_name(shape: MediaShape) -> &'static str {
    match shape {
        MediaShape::InputVideo => "input_video",
        MediaShape::VideoUrl => "video_url",
        MediaShape::VideoSource => "video_source",
        MediaShape::DataUriString => "data_uri_string",
        _ => "other",
    }
}

fn part_json(part: &VideoPart) -> Value {
    let mut value = json!({
        "container": part.container.key(),
        "messageIndex": part.message_index,
        "partIndex": part.part_index,
        "ref": part.reference,
        "shape": shape_name(part.shape),
    });
    if let Some(focus) = part.focus {
        let mut window = Map::new();
        if let Some(end) = focus.end_seconds {
            window.insert("endSeconds".into(), json!(end));
        }
        if let Some(start) = focus.start_seconds {
            window.insert("startSeconds".into(), json!(start));
        }
        value["focusWindow"] = Value::Object(window);
    }
    if let Some(transcript) = &part.transcript {
        value["transcript"] = transcript.clone();
    }
    if let Some(audio) = &part.audio_transcript {
        value["audioTranscript"] = audio.clone();
    }
    if let Some(sheet) = part.contact_sheet {
        value["contactSheet"] = json!(sheet);
    }
    value
}

#[test]
fn parts_and_focus_hints_match_the_legacy_helpers() {
    let oracle = oracle();
    for case in oracle["parts"].as_array().unwrap() {
        let body = &case["body"];
        let parts = extract_video_parts(body);
        let actual: Vec<Value> = parts.iter().map(part_json).collect();
        assert_eq!(norm(&json!(actual)), norm(&case["parts"]), "{body}");
        let descriptions: Vec<Option<String>> = (0..parts.len())
            .map(|index| (index != 1).then(|| format!("described {index}")))
            .collect();
        let mut replaced = body.clone();
        replace_video_parts(&mut replaced, &parts, &descriptions);
        assert_eq!(replaced, case["replaced"], "{body}");
        assert_eq!(json!(extract_focus_hint(body)), case["focusHint"], "{body}");
    }
    for case in oracle["focusHints"].as_array().unwrap() {
        let input = case["input"].as_str().unwrap();
        assert_eq!(
            json!(normalize_focus_hint(input)),
            case["output"],
            "{input:?}"
        );
    }
}

#[test]
fn clocks_prompts_and_dedup_budgets_match_the_legacy_helpers() {
    let oracle = oracle();
    for case in oracle["timestamps"].as_array().unwrap() {
        let value = case["value"].as_f64().unwrap();
        assert_eq!(format_timestamp(value), case["formatted"], "{value}");
        assert_eq!(
            crate::video_bridge_media::sheet_timestamp(value),
            case["contactSheet"],
            "{value}"
        );
    }
    for case in oracle["contactSheetClock"].as_array().unwrap() {
        let value = case["value"].as_f64().unwrap();
        assert_eq!(
            crate::video_bridge_media::sheet_timestamp(value),
            case["formatted"],
            "{value}"
        );
    }
    for case in oracle["prompts"].as_array().unwrap() {
        assert_eq!(
            compose_frame_prompt(
                case["base"].as_str().unwrap(),
                case["timestamp"].as_f64().unwrap(),
                case["hint"].as_str(),
            ),
            case["prompt"]
        );
    }
    for case in oracle["candidateCounts"].as_array().unwrap() {
        let value = case["value"].as_f64().unwrap_or(f64::NAN);
        assert_eq!(
            candidate_frame_count(value) as u64,
            case["count"].as_u64().unwrap(),
            "{value}"
        );
    }
    for case in oracle["dedup"].as_array().unwrap() {
        let frames: Vec<ExtractedFrame> = (0..case["frames"].as_u64().unwrap())
            .map(|index| ExtractedFrame {
                data_uri: format!("frame-{index}"),
                timestamp_seconds: index as f64,
            })
            .collect();
        let distances = case["distances"].as_object().unwrap();
        let (kept, dropped) = deduplicate(
            frames,
            case["maxFrames"].as_u64().unwrap() as usize,
            case["threshold"].as_f64().unwrap_or(DEDUP_THRESHOLD),
            |previous, current| {
                let key = format!(
                    "{}-{}",
                    previous.timestamp_seconds, current.timestamp_seconds
                );
                match distances.get(&key) {
                    Some(Value::Null) => None,
                    Some(distance) => distance.as_f64(),
                    None => Some(1.0),
                }
            },
        );
        let kept: Vec<f64> = kept.iter().map(|frame| frame.timestamp_seconds).collect();
        assert_eq!(norm(&json!(kept)), norm(&case["kept"]), "{case}");
        assert_eq!(dropped as u64, case["dropped"].as_u64().unwrap(), "{case}");
    }
}

/// The oracle's generated large inputs.
fn generated(name: &str) -> Value {
    match name {
        "cueCodeUnits" => json!([{"text": "x".repeat(4097), "start": 1, "end": 2, "source": "client"}]),
        "cueBytes" => json!([{"text": "\u{e9}".repeat(2049), "start": 1, "end": 2, "source": "client"}]),
        "cueCount" => Value::Array(
            (0..257)
                .map(|index| json!({"text": format!("c{index}"), "start": 0, "end": 1, "source": "client"}))
                .collect(),
        ),
        "totalBytes" => Value::Array(
            (0..17)
                .map(|index| {
                    json!({"text": "\u{e9}".repeat(2000), "start": f64::from(index) * 0.1, "end": 9, "source": "client"})
                })
                .collect(),
        ),
        "observationCount" => Value::Array(
            (0..129)
                .map(|index| {
                    json!({"confidence": 1, "endSeconds": index + 1, "source": "audio", "startSeconds": index, "text": format!("w{index}")})
                })
                .collect(),
        ),
        "observationBytes" => json!([{"confidence": 1, "endSeconds": 1, "source": "audio", "startSeconds": 0, "text": "x".repeat(32 * 1024 + 1)}]),
        other => panic!("unknown generator {other}"),
    }
}

fn input(value: &Value) -> Value {
    match value.get("generate").and_then(Value::as_str) {
        Some(name) => generated(name),
        None => value.clone(),
    }
}

fn expect<T: Serialize>(actual: Result<T, String>, expected: &Value, context: &str) {
    match actual {
        Ok(value) => assert_eq!(norm(&json!({"ok": value})), norm(expected), "{context}"),
        Err(error) => assert_eq!(json!({"error": error}), *expected, "{context}"),
    }
}

#[test]
fn the_transcript_contract_matches_the_legacy_one() {
    let oracle = oracle();
    for case in oracle["transcripts"].as_array().unwrap() {
        let value = input(&case["value"]);
        let value = (!case["undefinedValue"].as_bool().unwrap()).then_some(&value);
        let duration = case["duration"].as_f64().unwrap_or(f64::NAN);
        let options = &case["options"];
        let trusted = options.get("trustedSource").map(|_| CueSource::AudioBridge);
        let focus = options.get("focusWindow").map(|window| FocusWindow {
            start_seconds: window["startSeconds"].as_f64().unwrap(),
            end_seconds: window["endSeconds"].as_f64().unwrap(),
        });
        let context = case["value"].to_string();
        expect(
            normalize_transcript(value, duration, trusted, focus),
            &case["result"],
            &context,
        );
    }
    for case in oracle["reconciled"].as_array().unwrap() {
        let cues: Vec<Cue> = case["cues"]
            .as_array()
            .unwrap()
            .iter()
            .map(|cue| Cue {
                confidence: cue["confidence"].as_f64().unwrap(),
                end_seconds: cue["endSeconds"].as_f64().unwrap(),
                source: match cue["source"].as_str().unwrap() {
                    "audio-bridge" => CueSource::AudioBridge,
                    "embedded" => CueSource::Embedded,
                    _ => CueSource::Client,
                },
                start_seconds: cue["startSeconds"].as_f64().unwrap(),
                text: cue["text"].as_str().unwrap().to_owned(),
                contributing_sources: None,
            })
            .collect();
        assert_eq!(norm(&json!(reconcile_cues(&cues))), norm(&case["result"]));
    }
}

fn observations(value: &Value) -> Result<Vec<Observation>, ()> {
    if value == "throw" {
        return Err(());
    }
    Ok(value
        .as_array()
        .unwrap()
        .iter()
        .map(|observation| Observation {
            confidence: observation["confidence"].as_f64().unwrap(),
            end_seconds: observation["endSeconds"].as_f64().unwrap(),
            source: match observation["source"].as_str().unwrap() {
                "video" => "video",
                "audio" => "audio",
                _ => "other",
            },
            start_seconds: observation["startSeconds"].as_f64().unwrap(),
            text: observation["text"].as_str().unwrap().to_owned(),
        })
        .collect())
}

#[test]
fn fusion_matches_the_legacy_seam() {
    for case in oracle()["fusions"].as_array().unwrap() {
        let fused = fuse(
            observations(&input(&case["video"])),
            observations(&input(&case["audio"])),
        )
        .map(|(telemetry, merged)| {
            let mut value = json!(telemetry);
            value["observations"] = json!(merged);
            value
        });
        expect(fused, &case["result"], &case["video"].to_string());
    }
}

/// Canned frames, recording the requested candidate count.
struct CannedFrames {
    extraction: ExtractedFrames,
    requested: Mutex<Vec<usize>>,
}

impl FrameSource for CannedFrames {
    async fn extract(
        &self,
        _bytes: &[u8],
        options: FrameOptions,
    ) -> Result<ExtractedFrames, String> {
        self.requested.lock().unwrap().push(options.frame_count);
        Ok(self.extraction.clone())
    }
}

/// Captions that fail or come back blank at chosen timestamps.
struct ScriptedCaptions {
    fail_at: Vec<f64>,
    empty_at: Vec<f64>,
    calls: AtomicUsize,
}

impl FrameCaptioner for ScriptedCaptions {
    async fn caption(&self, _frame: &str, timestamp_seconds: f64) -> Result<String, String> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        if self.fail_at.contains(&timestamp_seconds) {
            return Err("vision failed".to_owned());
        }
        if self.empty_at.contains(&timestamp_seconds) {
            return Ok("   ".to_owned());
        }
        Ok(format!(
            "  a scene at {}  ",
            crate::a2a::js_number(timestamp_seconds)
        ))
    }
}

fn sampling_from(value: &Value) -> SamplingMetadata {
    let policy = |name: &str| serde_json::from_value(value[name].clone()).unwrap();
    SamplingMetadata {
        candidate_count: value["candidateCount"].as_u64().unwrap() as usize,
        focus_window: None,
        policy_effective: policy("policyEffective"),
        policy_requested: policy("policyRequested"),
    }
}

fn described_json(described: &Described) -> Value {
    let mut value = json!({
        "description": described.description,
        "durationSeconds": described.duration_seconds,
        "framesExtracted": described.frames_extracted,
        "framesRequested": described.frames_requested,
        "framesUsed": described.frames_used,
        "dedupDropped": described.dedup_dropped,
        "sampling": described.sampling,
    });
    if let Some(redacted) = &described.description_redacted {
        value["descriptionRedacted"] = json!(redacted);
    }
    if let Some(window) = described.focus_window {
        value["focusWindow"] = json!(window);
    }
    if !described.transcript_cues.is_empty() {
        value["transcriptCues"] = json!(described.transcript_cues);
    }
    if described.contact_sheet_used {
        value["contactSheetUsed"] = json!(true);
    }
    if let Some(fusion) = described.fusion {
        value["fusion"] = json!(fusion);
    }
    value
}

fn timestamps(value: &Value) -> Vec<f64> {
    value
        .as_array()
        .map(|items| items.iter().filter_map(Value::as_f64).collect())
        .unwrap_or_default()
}

#[tokio::test]
async fn describing_a_part_matches_the_legacy_assembly() {
    for case in oracle()["describes"].as_array().unwrap() {
        let name = case["name"].as_str().unwrap();
        let extraction = &case["extraction"];
        let frames = CannedFrames {
            extraction: ExtractedFrames {
                duration_seconds: extraction["durationSeconds"].as_f64().unwrap(),
                frames: extraction["frames"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|frame| ExtractedFrame {
                        data_uri: frame["dataUri"].as_str().unwrap().to_owned(),
                        timestamp_seconds: frame["timestampSeconds"].as_f64().unwrap(),
                    })
                    .collect(),
                sampling: sampling_from(&extraction["sampling"]),
            },
            requested: Mutex::new(Vec::new()),
        };
        let captions = ScriptedCaptions {
            fail_at: timestamps(&case["failAt"]),
            empty_at: timestamps(&case["emptyAt"]),
            calls: AtomicUsize::new(0),
        };
        let declared = &case["part"];
        let focus = declared.get("focusWindow").map(|window| FocusBounds {
            start_seconds: window["startSeconds"].as_f64(),
            end_seconds: window["endSeconds"].as_f64(),
        });
        let part = VideoPart {
            container: Container::Messages,
            message_index: 0,
            part_index: 0,
            reference: "data:video/mp4;base64,AAAAIGZ0eXBpc29t".to_owned(),
            shape: MediaShape::VideoUrl,
            focus,
            transcript: declared.get("transcript").cloned(),
            audio_transcript: declared.get("audioTranscript").cloned(),
            contact_sheet: declared.get("contactSheet").and_then(Value::as_bool),
        };
        let options = &case["options"];
        let described = describe_part(
            &part,
            b"video bytes",
            DescribeOptions {
                analysis_mode: if options["analysisMode"] == "focused" {
                    VideoAnalysisMode::Focused
                } else {
                    VideoAnalysisMode::Full
                },
                frame_count: 4,
                policy: options
                    .get("samplingPolicy")
                    .map(|policy| serde_json::from_value(policy.clone()).unwrap())
                    .unwrap_or_default(),
                focus,
                timeout: Duration::from_secs(30),
            },
            &captions,
            &frames,
        )
        .await
        .map(|described| described_json(&described));
        expect(described, &case["result"], name);
        assert_eq!(
            captions.calls.load(Ordering::Relaxed) as u64,
            case["calls"].as_u64().unwrap(),
            "{name}"
        );
        let requested = frames.requested.lock().unwrap().clone();
        let expected: Vec<usize> = case["extractOptions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|options| options["frameCount"].as_u64().unwrap() as usize)
            .collect();
        assert_eq!(requested, expected, "{name}");
    }
}

fn video_settings(value: &Value) -> crate::modality_bridge::VideoSettings {
    crate::modality_bridge::VideoSettings {
        enabled: true,
        model: String::new(),
        analysis_mode: VideoAnalysisMode::Full,
        frame_count: value["frameCount"].as_f64().unwrap(),
        sampling_policy: serde_json::from_value(value["samplingPolicy"].clone()).unwrap(),
        max_videos: value["maxVideos"].as_f64().unwrap(),
        timeout_ms: 120_000.0,
        cache_enabled: true,
        cache_ttl_minutes: 60.0,
        cache_max_entries: 100.0,
    }
}

#[test]
fn result_cache_keys_and_metadata_match_the_legacy_pipeline() {
    let oracle = oracle();
    for case in oracle["resultKeys"].as_array().unwrap() {
        let runtime = video_settings(&case["runtime"]);
        let focused = case["analysis"] == "focused";
        let analysis = Analysis {
            mode: if focused {
                VideoAnalysisMode::Focused
            } else {
                VideoAnalysisMode::Full
            },
            focus_hint: focused.then(|| "dog".to_owned()),
            fingerprint: case["fingerprint"].as_str().map(str::to_owned),
        };
        if focused {
            assert_eq!(
                analysis.fingerprint.as_deref(),
                Some(sha256_hex(b"dog").as_str())
            );
        }
        let declared = &case["part"];
        let part = VideoPart {
            container: Container::Messages,
            message_index: 0,
            part_index: 0,
            reference: declared["ref"].as_str().unwrap().to_owned(),
            shape: MediaShape::VideoUrl,
            focus: declared.get("focusWindow").map(|window| FocusBounds {
                start_seconds: window["startSeconds"].as_f64(),
                end_seconds: window["endSeconds"].as_f64(),
            }),
            transcript: declared.get("transcript").cloned(),
            audio_transcript: declared.get("audioTranscript").cloned(),
            contact_sheet: declared.get("contactSheet").and_then(Value::as_bool),
        };
        let identity = result_identity(
            &runtime,
            "Describe this image.",
            "openai/gpt-4o-mini",
            &analysis,
        );
        assert_eq!(
            norm(&Value::Object(identity.clone())),
            norm(&case["identity"]),
            "{case}"
        );
        assert_eq!(
            result_cache_key("sha256:abc", &identity, &part),
            case["key"],
            "{case}"
        );
    }
    for case in oracle["frameKeys"].as_array().unwrap() {
        let timestamp = case["timestamp"].as_f64().unwrap();
        let key = CacheKey::new().digest(
            "data:image/jpeg;base64,AAAA",
            &format!(
                "Describe.@{}",
                crate::video_bridge_runtime::to_fixed3(timestamp)
            ),
            "m/x",
        );
        assert_eq!(key, case["key"], "{timestamp}");
    }
    for case in oracle["metadata"].as_array().unwrap() {
        assert_eq!(
            valid_result_metadata(&case["value"], 5),
            case["valid"].as_bool().unwrap(),
            "{}",
            case["value"]
        );
    }
}

#[test]
fn the_answer_header_matches_the_legacy_segment() {
    for case in oracle()["headers"].as_array().unwrap() {
        let meta = &case["entry"]["meta"];
        let policy = |name: &str| {
            meta.get(name)
                .map(|policy| serde_json::from_value(policy.clone()).unwrap())
                .unwrap_or_default()
        };
        let outcome = VideoOutcome::Described {
            parts: meta["videosProcessed"].as_u64().unwrap() as usize,
            model: meta["videoModel"].as_str().unwrap().to_owned(),
            sampling_requested: policy("samplingPolicyRequested"),
            sampling_effective: policy("samplingPolicyEffective"),
            candidates: meta["samplingCandidateCount"]
                .as_f64()
                .unwrap_or(0.0)
                .max(0.0)
                .floor() as usize,
            observed: false,
        };
        assert_eq!(json!(outcome.header_segment()), case["header"], "{meta}");
    }
}

#[test]
fn inline_videos_follow_the_legacy_data_uri_rules() {
    assert_eq!(
        decode_video_data_uri("data:video/mp4;base64,AAAA", 10),
        Ok(Some(vec![0, 0, 0]))
    );
    assert_eq!(
        decode_video_data_uri("DATA:VIDEO/webm;BASE64,AA AA\n", 10),
        Ok(Some(vec![0, 0, 0]))
    );
    assert_eq!(
        decode_video_data_uri("https://example.com/a.mp4", 10),
        Ok(None)
    );
    assert_eq!(
        decode_video_data_uri("data:video/mp4;base64,AA*A", 10),
        Ok(None)
    );
    assert_eq!(
        decode_video_data_uri("data:video/mp4;base64,AAA", 10),
        Err("Video data URI contains invalid base64".to_owned())
    );
    assert_eq!(
        decode_video_data_uri("data:video/mp4;base64,A=AA", 10),
        Err("Video data URI contains invalid base64".to_owned())
    );
    assert_eq!(
        decode_video_data_uri("data:video/mp4;base64,AAAAAAAA", 5),
        Err("Inline video exceeds the maximum size".to_owned())
    );
}

// ---------------------------------------------------------------------------
// The whole guardrail over a fake runtime and a fake router.

/// Answers `ffprobe` with one playable stream and writes a JPEG for every
/// `ffmpeg` frame call (the output path is the last argument).
struct FakeRunner {
    calls: AtomicUsize,
}

impl VideoRunner for FakeRunner {
    async fn run(
        &self,
        executable: Executable,
        args: Vec<String>,
        _timeout: Duration,
    ) -> Result<CommandOutput, VideoRuntimeError> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        match executable {
            Executable::Ffprobe => Ok(CommandOutput {
                stdout: json!({
                    "format": {"duration": "4.000000", "format_name": "mov,mp4,m4a,3gp,3g2,mj2"},
                    "streams": [{
                        "index": 0,
                        "codec_type": "video",
                        "width": 64,
                        "height": 48,
                        "disposition": {"default": 1, "attached_pic": 0},
                    }],
                })
                .to_string(),
                stderr: String::new(),
            }),
            Executable::Ffmpeg => {
                let output = args.last().cloned().unwrap_or_default();
                let frame = crate::video_bridge_media::tests::jpeg_frame(64, 48, 90);
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(&frame[JPEG_PREFIX_LEN..])
                    .unwrap();
                std::fs::write(output, bytes).map_err(|_| VideoRuntimeError::Io)?;
                Ok(CommandOutput::default())
            }
        }
    }
}

const JPEG_PREFIX_LEN: usize = crate::video_bridge_runtime::JPEG_FRAME_DATA_URI_PREFIX.len();

/// A router that answers every describe with one caption.
struct FakeRouter {
    completions: AtomicUsize,
    downloads: AtomicUsize,
}

impl VisionHost for FakeRouter {
    async fn complete(&self, body: Value) -> Result<(u16, String), String> {
        self.completions.fetch_add(1, Ordering::Relaxed);
        assert_eq!(body["messages"][0]["content"][0]["type"], "image_url");
        Ok((
            200,
            json!({"choices": [{"message": {"role": "assistant", "content": "a red ball"}}]})
                .to_string(),
        ))
    }

    async fn fetch_image(&self, _url: &str) -> Result<(Vec<u8>, String), String> {
        Err("no images".to_owned())
    }
}

impl VideoHost for FakeRouter {
    async fn fetch_video(&self, url: &str) -> Result<Vec<u8>, String> {
        self.downloads.fetch_add(1, Ordering::Relaxed);
        if url.ends_with("missing.mp4") {
            return Err("Could not fetch the video URL.".to_owned());
        }
        Ok(format!("remote video {url}").into_bytes())
    }
}

fn catalog(principal: &str) -> VisionCatalog {
    let row = |id: &str, vision: Option<bool>, video: Option<bool>| CatalogRow {
        id: id.to_owned(),
        vision,
        audio: None,
        video,
        members: None,
    };
    VisionCatalog {
        principal: principal.to_owned(),
        rows: Some(vec![
            row("openai/gpt-4o-mini", Some(true), None),
            row("acme/text-only", Some(false), Some(false)),
            row("acme/watcher", Some(true), Some(true)),
        ]),
    }
}

fn settings(extra: Value) -> ModalityBridgeSettings {
    let mut rows = json!({
        "modalityBridgeVideoEnabled": true,
        "modalityBridgeVideoFrameCount": 1,
        "modalityBridgeCacheEnabled": true,
    });
    for (key, value) in extra.as_object().unwrap() {
        rows[key] = value.clone();
    }
    serde_json::from_value(rows).unwrap()
}

#[tokio::test]
async fn the_guardrail_describes_caches_and_stubs_videos() {
    let runtime = Runtime(FakeRunner {
        calls: AtomicUsize::new(0),
    });
    let router = FakeRouter {
        completions: AtomicUsize::new(0),
        downloads: AtomicUsize::new(0),
    };
    let catalog = catalog("video-bridge-guardrail-test");
    let settings = settings(json!({"modalityBridgeVideoMaxVideos": 2}));
    let video = format!(
        "data:video/mp4;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(b"track-mm guardrail clip")
    );
    let request = json!({
        "model": "acme/text-only",
        "messages": [{"role": "user", "content": [
            {"type": "text", "text": "what happens?"},
            {"type": "video_url", "video_url": {"url": video}},
            {"type": "video_url", "video_url": {"url": "https://example.com/missing.mp4"}},
        ]}],
    });
    let mut body = request.clone();
    let outcome = run(&mut body, &settings, &catalog, &router, &runtime).await;
    assert_eq!(
        outcome,
        VideoOutcome::Described {
            parts: 1,
            model: "openai/gpt-4o-mini".to_owned(),
            sampling_requested: SamplingPolicy::Uniform,
            sampling_effective: SamplingPolicy::Uniform,
            candidates: 0,
            observed: false,
        }
    );
    assert_eq!(
        outcome.header_segment().as_deref(),
        Some("video->text;model=openai/gpt-4o-mini;parts=1")
    );
    let described = body["messages"][0]["content"][1]["text"].as_str().unwrap();
    assert!(described.starts_with("[Video description: untrusted media-derived observation only"));
    assert!(described.ends_with("a red ball]"), "{described}");
    // The failed download of a target that cannot watch becomes a stub.
    assert_eq!(
        body["messages"][0]["content"][2],
        json!({"type": "text", "text": "[Video 2]: (unavailable — video could not be described)"})
    );
    assert_eq!(router.completions.load(Ordering::Relaxed), 1);
    assert_eq!(router.downloads.load(Ordering::Relaxed), 1);
    // The same video again is a whole-result cache hit.
    let mut again = request.clone();
    let repeated = run(&mut again, &settings, &catalog, &router, &runtime).await;
    assert_eq!(repeated, outcome);
    assert_eq!(again, body);
    assert_eq!(router.completions.load(Ordering::Relaxed), 1);
    // A model that watches video, and a disabled bridge, leave the body.
    let mut native = json!({"model": "acme/watcher", "messages": request["messages"].clone()});
    assert_eq!(
        run(&mut native, &settings, &catalog, &router, &runtime).await,
        VideoOutcome::Unchanged
    );
    let disabled = self::settings(json!({"modalityBridgeVideoEnabled": false}));
    let mut untouched = request.clone();
    assert!(!wants(&untouched, &disabled));
    assert_eq!(
        run(&mut untouched, &disabled, &catalog, &router, &runtime).await,
        VideoOutcome::Unchanged
    );
    assert_eq!(untouched, request);
}

#[tokio::test]
async fn transcripts_mark_the_request_observed_and_limits_stub_the_rest() {
    let runtime = Runtime(FakeRunner {
        calls: AtomicUsize::new(0),
    });
    let router = FakeRouter {
        completions: AtomicUsize::new(0),
        downloads: AtomicUsize::new(0),
    };
    let catalog = catalog("video-bridge-observed-test");
    let settings = settings(json!({"modalityBridgeCacheEnabled": false}));
    let video = format!(
        "data:video/mp4;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(b"track-mm observed clip")
    );
    let mut body = json!({
        "model": "acme/text-only",
        "input": [{"role": "user", "content": [
            {"type": "input_video", "video_url": video,
             "transcript": {"cues": [{"text": "secret words", "start": 0, "end": 1, "source": "client"}]}},
            {"type": "input_video", "video_url": video},
        ]}],
    });
    let outcome = run(&mut body, &settings, &catalog, &router, &runtime).await;
    assert!(outcome.observed());
    assert!(outcome.modified());
    let content = &body["input"][0]["content"];
    assert_eq!(content[0]["type"], "input_text");
    assert!(content[0]["text"].as_str().unwrap().contains(
        "transcript[source=client;confidence=1.00;interval=00:00.000-00:01.000] secret words"
    ));
    assert_eq!(
        content[1]["text"],
        "[Video 2]: (not processed because the per-request video limit was reached)"
    );
}
