// Video bridge runtime (src/lib/guardrails/videoBridgeRuntime.ts and
// videoBridgeAudioExtraction.ts): ffmpeg/ffprobe argument vectors, version,
// ffprobe and filter output parsing and frame sampling, pinned for
// rust/red-routerd/src/video_bridge_runtime.rs.
//
// The module's imports are dropped: no process ever runs (a recording runner
// answers every command), and `path` is the POSIX flavor the server runs with.
import { readFileSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { dirname, join, posix } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const require = createRequire(join(here, "..", "legacy-deps", "package.json"));
const ts = require("typescript");
const root = process.argv[2];

function load(file, names, extra = {}) {
  let source = readFileSync(join(root, file), "utf8").replace(/\r\n/g, "\n");
  source = source.replace(/^import[\s\S]*?;\n/gm, "");
  const js = ts.transpileModule(source, {
    compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS },
  }).outputText;
  const exports = {};
  const scope = {
    execFile: () => {
      throw new Error("no process may run");
    },
    promisify: (fn) => fn,
    mkdir: async () => {},
    mkdtemp: async () => "/tmp/oracle",
    readFile: async () => Buffer.alloc(0),
    rm: async () => {},
    stat: async () => ({ isFile: () => true, size: 1 }),
    writeFile: async () => {},
    tmpdir: () => "/tmp",
    isAbsolute: posix.isAbsolute,
    join: posix.join,
    JPEG_FRAME_DATA_URI_PREFIX: "data:image/jpeg;base64,",
    ...extra,
  };
  new Function("exports", ...Object.keys(scope), `${js}\n${names.map((name) => `exports.${name} = ${name};`).join("\n")}`)(
    exports,
    ...Object.values(scope)
  );
  return exports;
}

const runtime = load("src/lib/guardrails/videoBridgeRuntime.ts", [
  "calculateFrameTimestamps",
  "calculateSamplingDecision",
  "parseSceneChangeTimestamps",
  "parseVideoStructuralAnalysis",
  "resolveVideoFocusWindow",
  "probeLocalVideo",
  "probeVideoRuntime",
  "extractFramesFromLocalVideo",
]);
const audio = load("src/lib/guardrails/videoBridgeAudioExtraction.ts", ["extractVideoAudioFromBytes"], {
  probeLocalVideo: runtime.probeLocalVideo,
});

function attempt(fn) {
  try {
    return { ok: fn() };
  } catch (error) {
    return { error: error.message };
  }
}
async function attemptAsync(fn) {
  try {
    return { ok: await fn() };
  } catch (error) {
    return { error: error.message };
  }
}

const structuralMetadata = [
  "frame:0    pts:0       pts_time:0",
  "lavfi.scd.score=0.000",
  "frame:0    pts:0       pts_time:0",
  "lavfi.siti.si=55.0",
  "frame:0    pts:0       pts_time:0",
  "lavfi.siti.ti=0.000",
  "frame:0    pts:0       pts_time:0",
  "lavfi.blur=4.1",
  "frame:0    pts:0       pts_time:0",
  "lavfi.signalstats.YAVG=120.5",
  "frame:1    pts:1       pts_time:1.0004",
  "lavfi.scd.score=14.7",
  "frame:1    pts:1       pts_time:1.0004",
  "lavfi.siti.ti=12.5",
  "frame:2    pts:2       pts_time:2",
  "lavfi.scd.score=nan",
  "frame:3    pts:3       pts_time:3\r",
  "lavfi.scd.score=2",
  "frame:3    pts:3       pts_time:3",
  "lavfi.siti.ti=nan",
  "frame:4    pts:4       pts_time:4",
  "lavfi.unknown=7",
  "frame:5    pts:5       pts_time:5",
  "lavfi.signalstats.YAVG=10",
  "frame:6    pts:6       pts_time:6",
  "lavfi.siti.ti=25",
  "frame:6    pts:6       pts_time:6",
  "lavfi.siti.si=90",
  "frame:9    pts:9       pts_time:9",
  "lavfi.scd.score=30",
  "frame:12   pts:12      pts_time:12",
  "lavfi.scd.score=40",
].join("\n");
const structuralDiagnostics = [
  "[scdet @ 0x1] lavfi.scd.score: 22.1, lavfi.scd.time: 7.25",
  "[scdet @ 0x1] lavfi.scd.score: 22.1, lavfi.scd.time: 1.2.3",
  "[freezedetect @ 0x2] lavfi.freezedetect.freeze_start: 2.5",
  "[freezedetect @ 0x2] lavfi.freezedetect.freeze_duration: 2",
  "[freezedetect @ 0x2] lavfi.freezedetect.freeze_end: 4.5",
  "[freezedetect @ 0x2] lavfi.freezedetect.freeze_start: 8",
  "[freezedetect @ 0x2] lavfi.freezedetect.freeze_duration: 0.5",
  "[freezedetect @ 0x2] lavfi.freezedetect.freeze_end: 8.5",
  "[freezedetect @ 0x2] lavfi.freezedetect.freeze_start: 10.5",
].join("\n");

const parse = {
  scene: [
    ["[Parsed_showinfo_1 @ 0x1] n:0 pts:12 pts_time:1.5 duration:1\n[x] pts_time:3.25\n[x] pts_time:1.5004 pts_time:0 pts_time:12 pts_time:.5 pts_time:4.", 10],
    ["pts_time:-1 pts_time:9.9999 pts_time:10 pts_time:2.0005", 10],
  ].map(([output, duration]) => ({ output, duration, result: runtime.parseSceneChangeTimestamps(output, duration) })),
  structural: [
    [structuralMetadata, structuralDiagnostics, 12],
    [structuralMetadata, structuralDiagnostics, 6],
    ["", "", 0],
  ].map(([metadata, diagnostics, duration]) => ({
    metadata,
    diagnostics,
    duration,
    result: attempt(() => runtime.parseVideoStructuralAnalysis(metadata, diagnostics, duration)),
  })),
};

const analysis = parse.structural[0].result.ok;
const frozenAnalysis = {
  freezeIntervals: [{ startSeconds: 0, endSeconds: 6 }],
  samples: [{ timestampSeconds: 1, temporalInformation: 0.5 }],
  sceneCandidates: [],
};
const sampling = [];
for (const [duration, frames, policy, candidates, focus, structure] of [
  [10, 4, "uniform", [], null, null],
  [0.4, 4, "uniform", [], null, null],
  [3.5, 8, "uniform", [], null, null],
  [10, 0, "uniform", [], null, null],
  [10, 17, "uniform", [], null, null],
  [-1, 4, "uniform", [], null, null],
  [10, 4, "uniform", [], { startSeconds: 2, endSeconds: 6 }, null],
  [10, 4, "scene_aware", [], null, null],
  [10, 4, "scene_aware", [1.2, 5.5], null, null],
  [10, 4, "scene_aware", [0.5, 1, 2, 3, 4, 5, 6, 7, 8, 9], null, null],
  [10, 3, "scene_aware", [0.5, 1, 2, 3, 4, 5, 6, 7, 8, 9], null, null],
  [10, 1, "scene_aware", [3], null, null],
  [10, 4, "scene_aware", [3, 3.0004, 11, -2, 0], { startSeconds: 2.5, endSeconds: 10 }, null],
  [10, 4, "segment_aware", [], null, null],
  [10, 4, "segment_aware", [6], null, null],
  [10, 6, "segment_aware", [2, 6.5], null, null],
  [10, 2, "segment_aware", [2, 4, 6, 8], null, null],
  [12, 8, "segment_aware", analysis.sceneCandidates, null, analysis],
  [12, 3, "segment_aware", analysis.sceneCandidates, null, analysis],
  [12, 6, "segment_aware", analysis.sceneCandidates, { startSeconds: 2, endSeconds: 11 }, analysis],
  [12, 16, "segment_aware", analysis.sceneCandidates, null, analysis],
  [10, 5, "segment_aware", [], null, frozenAnalysis],
  [10, 5, "scene_aware", [], null, frozenAnalysis],
]) {
  sampling.push({
    duration,
    frames,
    policy,
    candidates,
    focus,
    analysis: structure,
    result: attempt(() => runtime.calculateSamplingDecision(duration, frames, policy, candidates, focus, structure)),
  });
}

const focus = [
  [10, {}],
  [10, { startSeconds: 2 }],
  [10, { endSeconds: 4 }],
  [10, { startSeconds: -3, endSeconds: 40 }],
  [10, { startSeconds: 5, endSeconds: 5 }],
  [10, { startSeconds: Number.NaN }],
  [0, { startSeconds: 1 }],
].map(([duration, bounds]) => ({
  duration,
  bounds: {
    startSeconds: bounds.startSeconds === undefined ? null : Number.isNaN(bounds.startSeconds) ? "NaN" : bounds.startSeconds,
    endSeconds: bounds.endSeconds ?? null,
  },
  result: attempt(() => runtime.resolveVideoFocusWindow(duration, bounds)),
}));

const probeAnswers = [
  JSON.stringify({ format: { duration: "12.500000", format_name: "mov,mp4,m4a,3gp,3g2,mj2" }, streams: [{ index: 0, codec_type: "video", width: 1920, height: 1080 }] }),
  JSON.stringify({ format: { duration: "12.5", format_name: "matroska,webm" }, streams: [{ index: 0, codec_type: "video", width: 640, height: 360, disposition: { default: 0 } }, { index: 2, codec_type: "video", width: 1280, height: 720, disposition: { default: 1 } }, { index: 1, codec_type: "audio" }] }),
  JSON.stringify({ format: { duration: "12.5", format_name: "mp4" }, streams: [{ index: 0, codec_type: "video", width: 300, height: 300, disposition: { attached_pic: 1 } }] }),
  JSON.stringify({ format: { duration: "12.5", format_name: "mp4" }, streams: [{ index: 0, codec_type: "video", width: 300, height: 300, disposition: { attached_pic: "1" } }, { index: 1, codec_type: "video", width: 320, height: 240 }] }),
  JSON.stringify({ format: { duration: "12.5", format_name: "mpegts" }, streams: [{ index: 0, codec_type: "video", width: 300, height: 300 }] }),
  JSON.stringify({ format: { duration: "700", format_name: "mp4" }, streams: [{ index: 0, codec_type: "video", width: 300, height: 300 }] }),
  JSON.stringify({ format: { duration: "", format_name: "mp4" }, streams: [] }),
  JSON.stringify({ format: { duration: 5, format_name: "MP4 , " }, streams: [{ index: 0, codec_type: "video", width: 9000, height: 10 }] }),
  JSON.stringify({ format: { duration: 5, format_name: "mp4" }, streams: [{ index: 0, codec_type: "video", width: 8000, height: 8000 }] }),
  JSON.stringify({ format: { duration: 5, format_name: "mp4" }, streams: [{ index: "0", codec_type: "video", width: "640", height: 480.5 }] }),
  JSON.stringify({ format: { duration: 5, format_name: "mp4" }, streams: [null, { index: 0, codec_type: "video", width: 64, height: 64 }] }),
  JSON.stringify({ format: { duration: 5, format_name: "mp4" }, streams: { index: 0 } }),
  JSON.stringify({ format: { duration: 5, format_name: "mp4" } }),
  JSON.stringify({ format: { duration: 5, format_name: "mp4" }, streams: [{ index: 3, codec_type: "video", width: "640", height: "480" }] }),
  "not json",
  "null",
];
const probe = [];
for (const stdout of probeAnswers) {
  const calls = [];
  const result = await attemptAsync(() =>
    runtime.probeLocalVideo("/tmp/in.video", {
      runner: async (executable, args, options) => {
        calls.push({ executable, args, timeoutMs: options.timeoutMs });
        return { stdout, stderr: "" };
      },
    })
  );
  probe.push({ stdout, result, calls });
}

const versions = [
  "ffmpeg version 7.1.1-essentials_build-www.gyan.dev Copyright (c) 2000-2025",
  "ffprobe version n6.0 Copyright",
  "FFMPEG VERSION   4.4.2-0ubuntu0.22.04.1\nbuilt with gcc",
  "ffmpeg version 6.0/xé\u{1F600}",
  `ffmpeg version ${"a".repeat(79)}\u{1F600}`,
  "no version here",
  "conversion 5",
];
const probes = [];
for (const output of versions) {
  const reset = load("src/lib/guardrails/videoBridgeRuntime.ts", ["probeVideoRuntime"]);
  probes.push({
    output,
    result: await reset.probeVideoRuntime({ runner: async () => ({ stdout: output, stderr: "" }) }),
  });
}
const failing = load("src/lib/guardrails/videoBridgeRuntime.ts", ["probeVideoRuntime"]);
const missing = await failing.probeVideoRuntime({
  runner: async () => {
    throw new Error("spawn ffmpeg ENOENT");
  },
});

// Frame extraction: every command the legacy issues, in order.
const extraction = [];
for (const [policy, sceneOutput, frames, focusBounds] of [
  ["uniform", "", 3, null],
  ["scene_aware", "pts_time:4.2 pts_time:7.7", 3, null],
  ["scene_aware", null, 2, null],
  ["segment_aware", null, 2, { startSeconds: 1, endSeconds: 9 }],
]) {
  const calls = [];
  const result = await attemptAsync(() =>
    runtime.extractFramesFromLocalVideo("/tmp/work/input.video", "/tmp/work/frames", {
      durationSeconds: 10,
      frameCount: frames,
      focusWindow: focusBounds,
      samplingPolicy: policy,
      streamIndex: 1,
      timeoutMs: 45_000,
      runner: async (executable, args, options) => {
        calls.push({ executable, args, timeoutMs: options.timeoutMs });
        if (args.includes("null") && sceneOutput === null) throw new Error("filter failed");
        return { stdout: "", stderr: sceneOutput ?? "" };
      },
    })
  );
  extraction.push({
    policy,
    frames,
    focus: focusBounds,
    sceneOutput,
    calls,
    result: result.ok ? { frames: [...result.ok], sampling: result.ok.sampling } : result,
  });
}

const audioCalls = [];
await attemptAsync(() => audio.extractVideoAudioFromBytes(new Uint8Array([1]), {
  maxDurationSeconds: 600,
  timeoutMs: 90_000,
  runner: async (executable, args, options) => {
    audioCalls.push({ executable, args, timeoutMs: options.timeoutMs });
    return executable === "ffprobe"
      ? { stdout: probeAnswers[0], stderr: "" }
      : { stdout: "", stderr: "" };
  },
}));

const toFixed = [0, 0.0625, 1.0005, 2.5, 1.23449, 7.0004999, 599.9995, 1 / 3, 12.3456789].map((value) => ({
  value,
  fixed: value.toFixed(3),
}));

writeFileSync(
  join(root, "rust/red-routerd/src/video_bridge_runtime_oracle.json"),
  `${JSON.stringify({ parse, sampling, focus, probe, probes, missing, extraction, audioCalls, toFixed }, null, 2)}\n`
);
