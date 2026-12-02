//! Local device speech (legacy `open-sse/executors/localDevice.ts` and the
//! `local-device` branch of `handleAudioSpeech`): macOS `say` renders AIFF,
//! or Windows PowerShell renders WAV through SAPI, then `ffmpeg` transcodes
//! it to MP3, all on the daemon's host.
//!
//! The operator opts in with `RED_ROUTER_LOCAL_DEVICE_TTS=1` and a keyless
//! `local-device` account; without the setting a request is refused with a
//! 403. The legacy route also required a loopback request, which the daemon
//! cannot check (it does not see the client's address), so the setting and
//! the account are the whole gate. Every program runs with a fixed argument
//! list and no shell: `say` reads the text on its standard input, PowerShell
//! runs a fixed script that reads the text, voice and output path from its
//! environment. Each step has the legacy 60 second limit, after which the
//! child is killed, and the input is limited to 10000 UTF-16 units.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::AsyncWriteExt as _;

/// The operator setting that enables local device speech.
pub(crate) const SETTING: &str = "RED_ROUTER_LOCAL_DEVICE_TTS";
/// Whether the host has a speech program the legacy executor drives.
pub(crate) const SUPPORTED_PLATFORM: bool = cfg!(any(target_os = "macos", target_os = "windows"));
const WINDOWS: bool = cfg!(target_os = "windows");
const MAX_INPUT_UNITS: usize = 10_000;
const STEP_TIMEOUT: Duration = Duration::from_secs(60);
/// Legacy `WINDOWS_SAPI_SCRIPT`: user values only through the environment.
const WINDOWS_SAPI_SCRIPT: &str = "Add-Type -AssemblyName System.Speech\n\
$s = New-Object System.Speech.Synthesis.SpeechSynthesizer\n\
try {\n\
if ($env:RED_ROUTER_TTS_VOICE) { $s.SelectVoice($env:RED_ROUTER_TTS_VOICE) }\n\
$s.SetOutputToWaveFile($env:RED_ROUTER_TTS_OUTPUT)\n\
$s.Speak($env:RED_ROUTER_TTS_TEXT)\n\
} finally { $s.Dispose() }";

/// Whether the operator enabled local device speech.
pub(crate) fn enabled() -> bool {
    std::env::var(SETTING).as_deref() == Ok("1")
}

/// The refusal of a local device request: the setting, then the legacy
/// platform and input checks.
pub(crate) fn refusal(enabled: bool, supported: bool, text: &str) -> Option<(u16, String)> {
    if !enabled {
        return Some((403, format!("Local-device speech requires {SETTING}=1")));
    }
    if !supported {
        return Some((501, "Local device TTS requires macOS or Windows".to_owned()));
    }
    if crate::audio_speech::js_trim(text).is_empty()
        || text.encode_utf16().count() > MAX_INPUT_UNITS
    {
        return Some((
            400,
            "Local device TTS input must contain 1 to 10000 characters".to_owned(),
        ));
    }
    None
}

/// One program run: its fixed arguments, the variables it adds to the
/// environment and the text on its standard input.
#[derive(Debug, PartialEq)]
struct Invocation {
    program: &'static str,
    args: Vec<String>,
    env: Vec<(&'static str, String)>,
    stdin: Option<String>,
}

fn path_text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// The speech step: PowerShell SAPI on Windows, `say` elsewhere.
fn synthesis(windows: bool, text: &str, voice: Option<&str>, source: &Path) -> Invocation {
    if windows {
        return Invocation {
            program: "powershell.exe",
            args: [
                "-NoProfile",
                "-NonInteractive",
                "-WindowStyle",
                "Hidden",
                "-Command",
                WINDOWS_SAPI_SCRIPT,
            ]
            .into_iter()
            .map(str::to_owned)
            .collect(),
            env: vec![
                ("RED_ROUTER_TTS_TEXT", text.to_owned()),
                ("RED_ROUTER_TTS_VOICE", voice.unwrap_or_default().to_owned()),
                ("RED_ROUTER_TTS_OUTPUT", path_text(source)),
            ],
            stdin: None,
        };
    }
    let mut args = Vec::new();
    if let Some(voice) = voice {
        args.push(format!("--voice={voice}"));
    }
    args.push("-o".to_owned());
    args.push(path_text(source));
    // No message argument: `say` reads the text from its standard input.
    Invocation {
        program: "say",
        args,
        env: Vec::new(),
        stdin: Some(text.to_owned()),
    }
}

/// The legacy `ffmpeg` transcoding to MP3.
fn transcode(source: &Path, mp3: &Path) -> Invocation {
    Invocation {
        program: "ffmpeg",
        args: vec![
            "-y".to_owned(),
            "-i".to_owned(),
            path_text(source),
            "-codec:a".to_owned(),
            "libmp3lame".to_owned(),
            "-qscale:a".to_owned(),
            "4".to_owned(),
            path_text(mp3),
        ],
        env: Vec::new(),
        stdin: None,
    }
}

enum Failure {
    /// A program is not installed.
    Missing,
    Failed,
}

/// Run one program to completion within the step limit; the child is killed
/// when it fails, times out or the request is dropped.
async fn run(invocation: Invocation) -> Result<(), Failure> {
    let mut command = tokio::process::Command::new(invocation.program);
    command
        .args(&invocation.args)
        .envs(
            invocation
                .env
                .iter()
                .map(|(name, value)| (*name, value.as_str())),
        )
        .stdin(if invocation.stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let mut child = command.spawn().map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            Failure::Missing
        } else {
            Failure::Failed
        }
    })?;
    let stdin = child.stdin.take();
    let work = async {
        if let (Some(text), Some(mut stdin)) = (invocation.stdin.as_deref(), stdin) {
            stdin
                .write_all(text.as_bytes())
                .await
                .map_err(|_| Failure::Failed)?;
            stdin.shutdown().await.map_err(|_| Failure::Failed)?;
        }
        let status = child.wait().await.map_err(|_| Failure::Failed)?;
        if status.success() {
            Ok(())
        } else {
            Err(Failure::Failed)
        }
    };
    let finished = tokio::time::timeout(STEP_TIMEOUT, work).await;
    let result = finished.unwrap_or(Err(Failure::Failed));
    if result.is_err() {
        let _ = child.kill().await;
    }
    result
}

/// A fresh private directory for one synthesis.
fn scratch_dir() -> Option<PathBuf> {
    let mut bytes = [0_u8; 12];
    getrandom::fill(&mut bytes).ok()?;
    let dir = std::env::temp_dir().join(format!("red-router-tts-{}", hex::encode(bytes)));
    std::fs::create_dir(&dir).ok()?;
    Some(dir)
}

/// Legacy `synthesizeLocalDeviceTts`: the MP3, or the legacy status and
/// message.
pub(crate) async fn synthesize(text: &str, voice: Option<&str>) -> Result<Vec<u8>, (u16, String)> {
    if let Some(refused) = refusal(enabled(), SUPPORTED_PLATFORM, text) {
        return Err(refused);
    }
    let failed = || (502, "Local device TTS failed".to_owned());
    let dir = scratch_dir().ok_or_else(failed)?;
    let source = dir.join(if WINDOWS { "out.wav" } else { "out.aiff" });
    let mp3 = dir.join("out.mp3");
    let result = async {
        run(synthesis(WINDOWS, text, voice, &source)).await?;
        run(transcode(&source, &mp3)).await?;
        std::fs::read(&mp3).map_err(|_| Failure::Failed)
    }
    .await;
    let _ = std::fs::remove_dir_all(&dir);
    result.map_err(|failure| match failure {
        Failure::Missing if WINDOWS => (
            500,
            "Local device TTS requires Windows PowerShell and ffmpeg on PATH".to_owned(),
        ),
        Failure::Missing => (
            500,
            "Local device TTS requires macOS say and ffmpeg on PATH".to_owned(),
        ),
        Failure::Failed => failed(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_need_the_setting_a_platform_and_bounded_text() {
        assert_eq!(refusal(false, true, "hi").unwrap().0, 403);
        assert_eq!(
            refusal(true, false, "hi"),
            Some((501, "Local device TTS requires macOS or Windows".to_owned()))
        );
        assert_eq!(refusal(true, true, " \u{feff} ").unwrap().0, 400);
        assert_eq!(refusal(true, true, &"a".repeat(10_001)).unwrap().0, 400);
        assert_eq!(refusal(true, true, &"a".repeat(10_000)), None);
        // An astral character counts two UTF-16 units, as in the legacy.
        assert_eq!(
            refusal(true, true, &"\u{1f600}".repeat(5_001)).unwrap().0,
            400
        );
    }

    #[test]
    fn programs_run_with_fixed_arguments_and_no_shell() {
        let source = Path::new("/tmp/x/out.aiff");
        let say = synthesis(false, "-v Evil; rm -rf /", Some("Samantha"), source);
        assert_eq!(say.program, "say");
        assert_eq!(say.args, ["--voice=Samantha", "-o", "/tmp/x/out.aiff"]);
        assert_eq!(say.stdin.as_deref(), Some("-v Evil; rm -rf /"));
        assert_eq!(
            synthesis(false, "hi", None, source).args,
            ["-o", "/tmp/x/out.aiff"]
        );
        let sapi = synthesis(true, "$(hostile)", None, Path::new("C:/t/out.wav"));
        assert_eq!(sapi.program, "powershell.exe");
        assert_eq!(
            sapi.args.last().map(String::as_str),
            Some(WINDOWS_SAPI_SCRIPT)
        );
        assert!(!WINDOWS_SAPI_SCRIPT.contains("hostile"));
        assert_eq!(
            sapi.env,
            [
                ("RED_ROUTER_TTS_TEXT", "$(hostile)".to_owned()),
                ("RED_ROUTER_TTS_VOICE", String::new()),
                ("RED_ROUTER_TTS_OUTPUT", "C:/t/out.wav".to_owned()),
            ]
        );
        assert_eq!(sapi.stdin, None);
        assert_eq!(
            WINDOWS_SAPI_SCRIPT.lines().collect::<Vec<_>>(),
            [
                "Add-Type -AssemblyName System.Speech",
                "$s = New-Object System.Speech.Synthesis.SpeechSynthesizer",
                "try {",
                "if ($env:RED_ROUTER_TTS_VOICE) { $s.SelectVoice($env:RED_ROUTER_TTS_VOICE) }",
                "$s.SetOutputToWaveFile($env:RED_ROUTER_TTS_OUTPUT)",
                "$s.Speak($env:RED_ROUTER_TTS_TEXT)",
                "} finally { $s.Dispose() }",
            ]
        );
        let ffmpeg = transcode(source, Path::new("/tmp/x/out.mp3"));
        assert_eq!(
            ffmpeg.args,
            [
                "-y",
                "-i",
                "/tmp/x/out.aiff",
                "-codec:a",
                "libmp3lame",
                "-qscale:a",
                "4",
                "/tmp/x/out.mp3"
            ]
        );
    }

    #[tokio::test]
    async fn a_missing_program_is_reported_as_missing() {
        let missing = Invocation {
            program: "red-router-no-such-tts-program",
            args: Vec::new(),
            env: Vec::new(),
            stdin: Some("hi".to_owned()),
        };
        assert!(matches!(run(missing).await, Err(Failure::Missing)));
    }
}
