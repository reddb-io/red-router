// Video bridge: src/lib/guardrails/videoBridgeHelpers.ts (part extraction,
// focus hints, frame prompts, dedup control, describeVideoPart's assembly),
// videoBridgeTranscriptContract.ts, videoAudioFusion.ts, the private result
// cache identity of videoBridgePipeline.ts, videoBridgeContactSheet.ts's
// label clock, modalityBridge/bridgeStats.ts's header, and the drill-down
// cache and lifecycle (videoBridgeDrilldown.ts, videoBridgeDrilldownLifecycle.ts),
// pinned for rust/red-routerd/src/video_bridge.rs and video_bridge_drilldown.rs.
//
// Modules that import undici, sharp or private helpers run as copies: their
// relative imports point back at the legacy tree, undici becomes the global
// fetch, sharp a stub that always throws (the dedup comparator and the
// contact sheet then take their fail-safe paths, as the Rust port does for an
// undecodable frame), and their private functions are exported.
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const root = process.argv[2].replace(/\/$/, "");
const rootPath = fileURLToPath(root);
const here = dirname(fileURLToPath(import.meta.url));
const cacheDir = join(here, "..", ".cache");
mkdirSync(cacheDir, { recursive: true });

async function loadCopy(file, exportsLine, replacements = []) {
  let source = readFileSync(join(rootPath, file), "utf8").replace(/\r\n/g, "\n");
  for (const [pattern, replacement] of replacements) {
    source = source.replace(pattern, () => replacement);
  }
  const base = dirname(file);
  source = source.replace(/from "\.\/([^"]+)"/g, (_match, rel) =>
    copies.has(rel) ? `from "${copies.get(rel)}"` : `from "${root}/${base}/${rel}.ts"`
  );
  const name = `video-bridge-oracle-${file.split("/").pop()}`;
  const copy = join(cacheDir, name);
  writeFileSync(copy, `${source}\n${exportsLine}\n`);
  const url = pathToFileURL(copy).href;
  copies.set(file.split("/").pop().replace(/\.ts$/, ""), url);
  return import(url);
}
// Later copies import earlier ones instead of the legacy modules.
const copies = new Map();

const sharpStub = "const sharp = () => { throw new Error('sharp is not available'); };";
const helpers = await loadCopy("src/lib/guardrails/videoBridgeHelpers.ts", "", [
  [/import \{ fetchRemoteMedia[^;]*;/, "const fetchRemoteMedia = undefined;"],
  [
    /import \{\s*extractVideoFramesViaBroker,[\s\S]*?\} from "\.\/videoBridgeBrokerClient";/,
    "const extractVideoFramesViaBroker = undefined;",
  ],
]);
const transcriptContract = await import(`${root}/src/lib/guardrails/videoBridgeTranscriptContract.ts`);
const fusion = await import(`${root}/src/lib/guardrails/videoAudioFusion.ts`);
const stats = await import(`${root}/src/lib/guardrails/modalityBridge/bridgeStats.ts`);
const bridgeCache = await import(`${root}/src/lib/guardrails/modalityBridge/bridgeCache.ts`);
const pipeline = await loadCopy(
  "src/lib/guardrails/videoBridgePipeline.ts",
  "export { createVideoResultCacheIdentity, buildVideoResultCacheKey, isVideoResultCacheMetadata };",
  [
    ['import { fetch as undiciFetch } from "undici";', "const undiciFetch = globalThis.fetch;"],
    [/import \{ callVisionModel[^;]*;/, "const defaultCallVisionModel = undefined;"],
    [/import \{ recordBridgeUse \} from "[^"]*";/, "const recordBridgeUse = () => {};"],
  ]
);
const contactSheet = await loadCopy(
  "src/lib/guardrails/videoBridgeContactSheet.ts",
  "export { formatContactSheetTimestamp };"
);
const drilldown = await loadCopy(
  "src/lib/guardrails/videoBridgeDrilldown.ts",
  "export { isDerivationToken, isSha256Id, isCanonicalBase64Alphabet, digestKey };",
  [['import sharp from "sharp";', sharpStub]]
);
const lifecycle = await loadCopy(
  "src/lib/guardrails/videoBridgeDrilldownLifecycle.ts",
  "export { pageFrameSlice, trimToByteBudget, frameDataUriBytes };",
  [['import sharp from "sharp";', sharpStub]]
);

const clean = (value) => (value === undefined ? null : JSON.parse(JSON.stringify(value)));
const attempt = (fn) => {
  try {
    return { ok: clean(fn()) };
  } catch (error) {
    return { error: error instanceof Error ? error.message : String(error) };
  }
};
const attemptAsync = async (fn) => {
  try {
    return { ok: clean(await fn()) };
  } catch (error) {
    return { error: error instanceof Error ? error.message : String(error) };
  }
};

// ---------------------------------------------------------------------------
// Part extraction and replacement.
const video = "data:video/mp4;base64,AAAAIGZ0eXBpc29t";
const bodies = [
  { messages: [{ role: "user", content: "no media" }] },
  {
    messages: [
      { role: "system", content: "sys" },
      {
        role: "user",
        content: [
          { type: "text", text: "what happens?" },
          { type: "video_url", video_url: { url: "https://example.com/a.mp4", start: 1.5, endSeconds: 4 } },
          { type: "input_video", video_url: video, transcript: { cues: [] }, contactSheet: true },
          { type: "video_url", video_url: { url: "https://example.com/b.mp4", transcript: null, audioTranscript: [1] } },
          { type: "image_url", image_url: { url: "https://example.com/a.png" } },
        ],
      },
    ],
  },
  {
    input: [
      {
        role: "user",
        content: [
          { type: "input_text", text: "focus on the dog" },
          { type: "input_video", video_url: video, startSeconds: "2", end: 3, contactSheet: "yes" },
          { type: "video", source: { type: "url", url: "https://example.com/c.webm", startSeconds: 0 } },
        ],
      },
    ],
  },
  { messages: [{ role: "user", content: [{ type: "text", text: video }] }] },
  { messages: [{ role: "user", content: [video, { type: "video_url", video_url: { url: "" } }] }] },
];
const parts = bodies.map((body) => {
  const extracted = helpers.extractVideoParts(body);
  return {
    body,
    parts: clean(extracted),
    replaced: clean(
      helpers.replaceVideoParts(
        body,
        extracted,
        extracted.map((_part, index) => (index === 1 ? null : `described ${index}`))
      )
    ),
    focusHint: clean(helpers.extractVideoFocusHint(body)),
  };
});

const focusInputs = [
  "",
  "   ",
  "  Look at\tthe\n\nred car  ",
  "a\u0000b\u007f\u0085c",
  "café   time line",
  "x".repeat(600),
  "😀".repeat(501),
  "﻿bom﻿",
];
const focusHints = focusInputs.map((input) => ({ input, output: clean(helpers.normalizeVideoFocusHint(input)) }));

const timestamps = [0, -3, 0.0004, 0.0005, 1.0015, 59.9996, 61.25, 3599.999, 7322.5].map((value) => ({
  value,
  formatted: helpers.formatVideoTimestamp(value),
  contactSheet: contactSheet.formatContactSheetTimestamp(value),
}));
const contactSheetClock = [59_999_999, 60_000_000, 1e9, 123456.789].map((value) => ({
  value,
  formatted: contactSheet.formatContactSheetTimestamp(value),
}));

const prompts = [
  ["Describe.", 0, undefined],
  ["Describe this image.", 12.3456, "find the \"exit\" sign"],
  ["", 75, "line\\one"],
].map(([base, timestamp, hint]) => ({
  base,
  timestamp,
  hint: hint ?? null,
  prompt: helpers.composeVideoFramePrompt(base, timestamp, hint),
}));

const candidateCounts = [-1, 0, 0.5, 1, 1.9, 2, 7, 8, 9, 16, 40, Number.NaN].map((value) => ({
  value: Number.isNaN(value) ? null : value,
  count: helpers.resolveVideoDedupCandidateFrameCount(value),
}));

// Dedup with a table comparator: distance[i][j] between frame i and j; null throws.
const dedupCases = [
  { distances: {}, frames: 1, maxFrames: 4 },
  { distances: { "0-1": 0.01, "0-2": 0.5, "2-3": 0.04 }, frames: 5, maxFrames: 8 },
  { distances: { "0-1": 0.2, "1-2": null, "2-3": 0.03 }, frames: 5, maxFrames: 8 },
  { distances: { "0-1": 0.5, "1-2": 0.5, "2-3": 0.5, "3-4": 0.5, "4-5": 0.5 }, frames: 7, maxFrames: 3 },
  { distances: { "0-1": 0.5, "1-2": 0.5, "2-3": 0.5 }, frames: 5, maxFrames: 1 },
  { distances: { "0-1": 0.001, "0-2": 0.001 }, frames: 4, maxFrames: 2, threshold: 0 },
];
const dedup = [];
for (const testCase of dedupCases) {
  const frames = Array.from({ length: testCase.frames }, (_unused, index) => ({
    dataUri: `frame-${index}`,
    timestampSeconds: index,
  }));
  const compare = async (previous, current) => {
    const key = `${previous.timestampSeconds}-${current.timestampSeconds}`;
    const distance = testCase.distances[key];
    if (distance === null) throw new Error("undecodable");
    return distance ?? 1;
  };
  const result = await helpers.deduplicateVideoFrames(frames, {
    compare,
    maxFrames: testCase.maxFrames,
    threshold: testCase.threshold,
  });
  dedup.push({
    ...testCase,
    dropped: result.dropped,
    kept: result.frames.map((frame) => frame.timestampSeconds),
  });
}

// Large inputs are generated on both sides; the oracle records their names.
const generators = {
  cueCodeUnits: () => [{ text: "x".repeat(4097), start: 1, end: 2, source: "client" }],
  cueBytes: () => [{ text: "é".repeat(2049), start: 1, end: 2, source: "client" }],
  cueCount: () => Array.from({ length: 257 }, (_u, i) => ({ text: `c${i}`, start: 0, end: 1, source: "client" })),
  totalBytes: () =>
    Array.from({ length: 17 }, (_u, i) => ({ text: "é".repeat(2000), start: i * 0.1, end: 9, source: "client" })),
  observationCount: () =>
    Array.from({ length: 129 }, (_u, i) => ({ confidence: 1, endSeconds: i + 1, source: "audio", startSeconds: i, text: `w${i}` })),
  observationBytes: () => [{ confidence: 1, endSeconds: 1, source: "audio", startSeconds: 0, text: "x".repeat(32 * 1024 + 1) }],
};
const generatedName = new Map();
const generate = (name) => {
  const value = generators[name]();
  generatedName.set(value, name);
  return value;
};

// ---------------------------------------------------------------------------
// The transcript contract.
const transcriptCases = [
  [undefined, 10, {}],
  [null, 10, {}],
  [{ cues: [] }, 10, {}],
  ["text", 10, {}],
  [[{ text: "hello", start: 1, end: 2, source: "client" }], 10, {}],
  [[{ text: "hello", start: 1, end: 2 }], 10, {}],
  [[{ text: "hello", start: 1, end: 2, source: "server" }], 10, {}],
  [[{ text: " hi ", startSeconds: 0, endSeconds: 1, source: "embedded", confidence: 0.25 }], 10, {}],
  [[{ text: "hi", start: 0, end: 11, source: "client" }], 10, {}],
  [[{ text: "hi", start: 2, end: 2, source: "client" }], 10, {}],
  [[{ text: "hi", start: 1, end: 2, source: "client", confidence: 1.5 }], 10, {}],
  [[{ text: "hi", start: 1, end: 2, source: "client", confidence: null }], 10, {}],
  [[{ text: "hi", start: "1", end: 2, source: "client" }], 10, {}],
  [[{ text: "", start: 1, end: 2, source: "client" }], 10, {}],
  [[{ text: 5, start: 1, end: 2, source: "client" }], 10, {}],
  [[null], 10, {}],
  [generate("cueCodeUnits"), 10, {}],
  [generate("cueBytes"), 10, {}],
  [generate("cueCount"), 10, {}],
  [generate("totalBytes"), 10, {}],
  [[{ text: "hi", start: 1, end: 2, source: "client" }], 0, {}],
  [[{ text: "hi", start: 1, end: 2, source: "client" }], Number.NaN, {}],
  [
    [
      { text: "same", start: 1, end: 3, source: "client", confidence: 0.4 },
      { text: "same", start: 2, end: 5, source: "embedded", confidence: 0.9 },
      { text: "other", start: 1, end: 3, source: "client" },
      { text: "same", start: 6, end: 7, source: "client" },
      { text: "café", start: 0.5, end: 1, source: "client" },
    ],
    10,
    {},
  ],
  [[{ text: "trusted", start: 1, end: 2, source: "client" }], 10, { trustedSource: "audio-bridge" }],
  [[{ text: "trusted", start: 1, end: 2 }], 10, { trustedSource: "audio-bridge" }],
  [
    [
      { text: "before", start: 0, end: 1, source: "client" },
      { text: "across", start: 1, end: 5, source: "client" },
      { text: "inside", start: 3, end: 4, source: "client" },
      { text: "after", start: 8, end: 9, source: "client" },
    ],
    10,
    { focusWindow: { startSeconds: 2, endSeconds: 6 } },
  ],
];
const transcripts = transcriptCases.map(([value, duration, options]) => ({
  value: generatedName.has(value) ? { generate: generatedName.get(value) } : clean(value),
  undefinedValue: value === undefined,
  duration: Number.isNaN(duration) ? null : duration,
  options,
  result: attempt(() => transcriptContract.buildNormalizedVideoTranscript(value, duration, options)),
}));
const reconcileCases = [
  [
    { confidence: 1, endSeconds: 2, source: "client", startSeconds: 1, text: "b" },
    { confidence: 1, endSeconds: 2, source: "client", startSeconds: 1, text: "a" },
    { confidence: 0.5, endSeconds: 3, source: "audio-bridge", startSeconds: 1.5, text: "a" },
    { confidence: 0.7, endSeconds: 2.5, source: "embedded", startSeconds: 2, text: "a" },
  ],
];
const reconciled = reconcileCases.map((cues) => ({
  cues,
  result: clean(transcriptContract.reconcileVideoTranscriptCues(cues)),
}));

// ---------------------------------------------------------------------------
// Fusion.
const observation = (source, startSeconds, endSeconds, text, confidence = 1) => ({
  confidence,
  endSeconds,
  source,
  startSeconds,
  text,
});
const fusionCases = [
  {
    video: [observation("video", 0, 1, "frame a"), observation("video", 1, 2, " frame b ")],
    audio: [observation("audio", 0.5, 1.5, "speech"), observation("audio", 0.5, 1.5, "speech")],
  },
  { video: [observation("video", 0, 1, "frame a")], audio: "throw" },
  { video: [observation("video", 0, 1, "frame a")], audio: [observation("video", 0, 1, "wrong")] },
  { video: [observation("video", 0, 1, "frame a")], audio: [observation("audio", 1, 1, "empty span")] },
  { video: [observation("video", 0, 1, "")], audio: [observation("audio", 0, 1, "ok")] },
  { video: "throw", audio: "throw" },
  {
    video: [observation("video", 0, 1, "v")],
    audio: generate("observationCount"),
  },
  {
    video: [observation("video", 0, 1, "v")],
    audio: generate("observationBytes"),
  },
];
const fusions = [];
for (const testCase of fusionCases) {
  const track = (value) => async () => {
    if (value === "throw") throw new Error("branch failed");
    return { observations: value };
  };
  fusions.push({
    video: testCase.video,
    audio: generatedName.has(testCase.audio) ? { generate: generatedName.get(testCase.audio) } : testCase.audio,
    result: await attemptAsync(() =>
      fusion.fuseVideoAndAudio({ audio: track(testCase.audio), timeoutMs: 5_000, video: track(testCase.video) })
    ),
  });
}

// ---------------------------------------------------------------------------
// describeVideoPart's assembly, with canned frames and captions.
const sampling = (candidateCount, policyEffective = "uniform", policyRequested = "uniform") => ({
  candidateCount,
  policyEffective,
  policyRequested,
});
const describeCases = [
  { name: "plain", frames: [0, 2.5, 5], duration: 6, part: {}, options: {} },
  {
    name: "focused-window",
    frames: [2, 3],
    duration: 10,
    part: { focusWindow: { startSeconds: 2, endSeconds: 4 } },
    options: { analysisMode: "focused" },
  },
  {
    name: "declared-transcript",
    frames: [0, 4],
    duration: 8,
    part: {
      transcript: {
        cues: [
          { text: "[music] intro", start: 0, end: 2, source: "embedded" },
          { text: "hello there", start: 3, end: 5, source: "client", confidence: 0.5 },
        ],
      },
    },
    options: {},
  },
  {
    name: "audio-fusion",
    frames: [0, 4],
    duration: 8,
    part: {
      transcript: [{ text: "caption", start: 1, end: 2, source: "client" }],
      audioTranscript: [{ text: "spoken words", start: 0.5, end: 4.5, source: "client" }],
    },
    options: {},
  },
  {
    name: "audio-fusion-invalid",
    frames: [0, 4],
    duration: 8,
    part: { audioTranscript: [{ text: "late", start: 7, end: 9 }] },
    options: {},
  },
  {
    name: "audio-fusion-null",
    frames: [1],
    duration: 2,
    part: { audioTranscript: null },
    options: {},
  },
  { name: "caption-gaps", frames: [0, 1, 2, 3], duration: 4, part: {}, options: {}, failAt: [1], emptyAt: [2] },
  { name: "all-fail", frames: [0, 1], duration: 2, part: {}, options: {}, failAt: [0, 1] },
  { name: "bad-transcript", frames: [0], duration: 2, part: { transcript: "nope" }, options: {} },
  {
    name: "focus-out-of-range",
    frames: [0],
    duration: 2,
    part: { focusWindow: { startSeconds: 5 } },
    options: {},
  },
  { name: "contact-sheet-fallback", frames: [0, 1], duration: 2, part: { contactSheet: true }, options: {} },
  {
    name: "scene-aware",
    frames: [0.5, 1.5],
    duration: 3,
    part: {},
    options: { samplingPolicy: "scene_aware" },
    sampling: sampling(4, "scene_aware", "scene_aware"),
  },
];
const describes = [];
for (const testCase of describeCases) {
  const extraction = {
    durationSeconds: testCase.duration,
    frames: testCase.frames.map((timestampSeconds) => ({
      dataUri: `data:image/jpeg;base64,AAAA${String(timestampSeconds).replace(".", "x")}`,
      timestampSeconds,
    })),
    sampling: testCase.sampling ?? sampling(0),
  };
  let calls = 0;
  const extractOptions = [];
  const caption = async (_dataUri, timestampSeconds) => {
    calls += 1;
    if (testCase.failAt?.includes(timestampSeconds)) throw new Error("vision failed");
    if (testCase.emptyAt?.includes(timestampSeconds)) return "   ";
    return `  a scene at ${timestampSeconds}  `;
  };
  const part = {
    container: "messages",
    messageIndex: 0,
    partIndex: 0,
    ref: video,
    shape: "video_url",
    ...testCase.part,
  };
  const result = await attemptAsync(() =>
    helpers.describeVideoPart(
      part,
      { frameCount: 4, timeoutMs: 30_000, focusWindow: part.focusWindow, ...testCase.options },
      caption,
      {
        extractFrames: async (_bytes, options) => {
          extractOptions.push({ frameCount: options.frameCount, samplingPolicy: options.samplingPolicy ?? null });
          return extraction;
        },
      },
      Buffer.from("video bytes")
    )
  );
  describes.push({ ...testCase, extraction, calls, extractOptions, result });
}

// ---------------------------------------------------------------------------
// The whole-result cache identity, key and metadata validation.
const runtimes = [
  { frameCount: 8, maxVideos: 1, samplingPolicy: "uniform" },
  { frameCount: 1, maxVideos: 4, samplingPolicy: "segment_aware" },
];
const analyses = [
  { analysisMode: "full", focusHintFingerprint: null, requestedAnalysisMode: "full" },
  {
    analysisMode: "focused",
    focusHint: "dog",
    focusHintFingerprint: "cd6357efdd966de8c0cb2f876cc89ec74ce35f0968e11743987084bd42fb8944",
    requestedAnalysisMode: "focused",
  },
];
const keyParts = [
  { ref: video, shape: "input_video" },
  {
    ref: "https://example.com/a.mp4",
    shape: "video_url",
    focusWindow: { startSeconds: 1.5 },
    transcript: { cues: [{ text: "a" }] },
    audioTranscript: null,
    contactSheet: true,
  },
];
const resultKeys = [];
for (const runtime of runtimes) {
  for (const analysis of analyses) {
    for (const part of keyParts) {
      const identity = pipeline.createVideoResultCacheIdentity(
        runtime,
        { prompt: "Describe this image." },
        "openai/gpt-4o-mini",
        analysis
      );
      resultKeys.push({
        runtime,
        analysis: analysis.analysisMode,
        fingerprint: analysis.focusHintFingerprint,
        part,
        identity,
        key: pipeline.buildVideoResultCacheKey("sha256:abc", identity, part),
      });
    }
  }
}
const frameKeys = [0, 1.5, 2.0005, 12.3456].map((timestamp) => ({
  timestamp,
  key: bridgeCache.bridgeCacheKey("data:image/jpeg;base64,AAAA", `Describe.@${timestamp.toFixed(3)}`, "m/x"),
}));
const baseIdentity = pipeline.createVideoResultCacheIdentity(
  runtimes[0],
  { prompt: "Describe this image." },
  "openai/gpt-4o-mini",
  analyses[0]
);
const goodMetadata = {
  ...baseIdentity,
  durationSeconds: 6,
  framesRequested: 8,
  framesExtracted: 10,
  framesUsed: 6,
  dedupDropped: 2,
  cacheBytes: 5,
  modelUsed: "openai/gpt-4o-mini",
};
const metadataCases = [
  goodMetadata,
  { ...goodMetadata, cacheBytes: 6 },
  { ...goodMetadata, framesUsed: 9 },
  { ...goodMetadata, framesExtracted: 17 },
  { ...goodMetadata, dedupDropped: 5 },
  { ...goodMetadata, analysisMode: "focused" },
  { ...goodMetadata, analysisMode: "focused", focusHintFingerprint: "a".repeat(64) },
  { ...goodMetadata, focusStartSeconds: 3, focusEndSeconds: 2 },
  { ...goodMetadata, samplingPolicyEffective: "random" },
  { ...goodMetadata, fusion: { audioAvailable: true, videoAvailable: false, partial: true, failures: { video: "FAILED" } } },
  { ...goodMetadata, fusion: { audioAvailable: true, videoAvailable: true, partial: false, failures: { video: "OOPS" } } },
  { ...goodMetadata, dedupThreshold: 2 },
  { ...goodMetadata, descriptionRedacted: 5 },
  { ...goodMetadata, transcriptCuesApplied: 1.5 },
  null,
];
const metadata = metadataCases.map((value) => ({
  value,
  valid: pipeline.isVideoResultCacheMetadata(value, 5),
}));

// ---------------------------------------------------------------------------
// The answer header.
const headerCases = [
  { guardrail: "video-bridge", meta: { videosProcessed: 1, videoModel: "openai/gpt-4o-mini", samplingPolicyRequested: "uniform" } },
  {
    guardrail: "video-bridge",
    meta: { videosProcessed: 2, videoModel: "mixed", samplingPolicyRequested: "scene_aware", samplingPolicyEffective: "uniform", samplingCandidateCount: 3.7 },
  },
  {
    guardrail: "video-bridge",
    meta: { videosProcessed: 1, videoModel: "a b", samplingPolicyRequested: "segment_aware", samplingPolicyEffective: "segment_aware" },
  },
  { guardrail: "video-bridge", meta: { videosProcessed: 0, videoModel: "x" } },
];
const headers = headerCases.map((entry) => ({ entry, header: stats.buildModalityBridgeHeader([entry]) }));

// ---------------------------------------------------------------------------
// The drill-down cache (a fake clock and a recording JPEG normalizer).
const drilldownTokens = ["a", "A1.b_c/d-e", "-lead", "", "x".repeat(64), "x".repeat(65), "bad space"].map(
  (value) => ({ value, valid: drilldown.isDerivationToken(value) })
);
const sha = `sha256:${"ab".repeat(32)}`;
const shaIds = [sha, sha.toUpperCase(), `sha256:${"g".repeat(64)}`, "sha256:ab"].map((value) => ({
  value,
  valid: drilldown.isSha256Id(value),
}));
const base64Values = ["AAAA", "AA==", "A===", "AAA", "AA=A", "/+9z", "AAAAAA=="].map((value) => ({
  value,
  valid: drilldown.isCanonicalBase64Alphabet(value),
}));
const digests = [["p"], ["p", "s"], ["p", "s", "v"], ["é", "s:1", ""]].map((parts) => ({
  parts,
  digest: drilldown.digestKey(...parts),
}));

const jpeg = (payload) => {
  const bytes = Buffer.concat([Buffer.from([0xff, 0xd8]), Buffer.from(payload), Buffer.from([0xff, 0xd9])]);
  return `data:image/jpeg;base64,${bytes.toString("base64")}`;
};
const normalizeJpeg = async (data) => {
  if (data.byteLength < 4 || data[0] !== 0xff || data[1] !== 0xd8) {
    throw new drilldown.VideoDrilldownValidationError("Invalid drill-down JPEG frame signature");
  }
  return { data, width: 640, height: data[2] === 0x77 ? 480 : 360 };
};
let clock = 1_000_000;
const cache = new drilldown.VideoDrilldownCache({
  maxEntries: 3,
  maxEntriesPerPrincipal: 2,
  maxBytesPerPrincipal: 64,
  maxTotalBytes: 100,
  now: () => clock,
  normalizeJpeg,
  ttlMs: 60_000,
});
const derivation = { parentContentHash: sha, policy: "uniform", version: "v1" };
const entry = (frames, durationSeconds = 10) => ({ derivation, durationSeconds, frames });
const operations = [
  ["put", "p1", "s1", "v1", entry([{ dataUri: jpeg("bbbb"), timestampSeconds: 4 }, { dataUri: jpeg("aaaa"), timestampSeconds: 1 }])],
  ["get", "p1", "s1", "v1", {}],
  ["get", "p1", "s1", "v1", { startSeconds: 2, endSeconds: 9 }],
  ["get", "p1", "s1", "v1", { frameCount: 1 }],
  ["get", "p1", "s1", "v1", { frameCount: 17 }],
  ["get", "p1", "s1", "v1", { startSeconds: 20 }],
  ["get", "p1", "s1", "v1", { startSeconds: 5, endSeconds: 6 }],
  ["get", "p2", "s1", "v1", {}],
  ["get", "p1", " s1", "v1", {}],
  ["put", "p1", "s1", "v2", entry([{ dataUri: jpeg("x".repeat(40)), timestampSeconds: 0 }])],
  ["usage", "p1"],
  ["put", "p1", "s2", "v3", entry([{ dataUri: jpeg("y".repeat(10)), timestampSeconds: 0 }])],
  ["usage", "p1"],
  ["get", "p1", "s1", "v1", {}],
  ["put", "p2", "s9", "v9", entry([{ dataUri: jpeg("z".repeat(30)), timestampSeconds: 0 }])],
  ["put", "p3", "s9", "v9", entry([{ dataUri: jpeg("q".repeat(30)), timestampSeconds: 0 }])],
  ["usage", "p1"],
  ["usage", "p2"],
  ["put", "p1", "s1", "v1", entry([{ dataUri: jpeg("w1"), timestampSeconds: 0 }, { dataUri: jpeg("aa"), timestampSeconds: 1 }])],
  ["put", "p1", "s1", "v1", entry([{ dataUri: jpeg("aa"), timestampSeconds: 11 }])],
  ["put", "p1", "s1", "v1", entry([{ dataUri: jpeg("aa"), timestampSeconds: 1 }], 601)],
  ["put", "p1", "s1", "v1", entry([])],
  ["put", "p1", "s1", "v1", entry([{ dataUri: "data:image/png;base64,AAAA", timestampSeconds: 0 }])],
  ["put", "p1", "s1", "v1", entry([{ dataUri: "data:image/jpeg;base64,AAA", timestampSeconds: 0 }])],
  ["put", "p1", "s1", "v1", entry([{ dataUri: "data:image/jpeg;base64,AB==", timestampSeconds: 0 }])],
  ["put", "p1", "s1", "v1", { derivation: { ...derivation, policy: "-bad" }, durationSeconds: 5, frames: [{ dataUri: jpeg("aa"), timestampSeconds: 0 }] }],
  ["put", "p1", "s1", "v1", entry([{ dataUri: jpeg("x".repeat(70)), timestampSeconds: 0 }])],
  ["put", "bad principal", "s1", "v1", entry([{ dataUri: jpeg("aa"), timestampSeconds: 0 }])],
  ["clear", "p3", "s9"],
  ["usage", "p3"],
  ["tick", 60_000],
  ["usage", "p2"],
  ["get", "p2", "s9", "v9", {}],
];
const drilldownLog = [];
for (const operation of operations) {
  const [kind, ...args] = operation;
  let result;
  if (kind === "put") {
    result = await attemptAsync(async () => {
      await cache.put(args[0], args[1], args[2], args[3]);
      return "stored";
    });
  } else if (kind === "get") {
    result = attempt(() => cache.get(args[0], args[1], args[2], args[3]));
  } else if (kind === "usage") {
    result = attempt(() => cache.getUsage(args[0]));
  } else if (kind === "clear") {
    result = attempt(() => cache.clearSession(args[0], args[1]));
  } else {
    clock += args[0];
    result = { ok: clock };
  }
  drilldownLog.push({ operation, result });
}

const pageFrames = Array.from({ length: 11 }, (_unused, index) => ({
  dataUri: `data:image/jpeg;base64,${"A".repeat(4 * (index + 1))}`,
  height: 10,
  timestampSeconds: index,
  width: 10,
}));
const pages = [
  [0, undefined, "preview"],
  [1, undefined, "preview"],
  [0, undefined, "standard"],
  [1, undefined, "detail"],
  [0, 20, "detail"],
  [2, 4, "standard"],
  [5, 2, "preview"],
  [0, 0, "detail"],
].map(([page, frameCount, variant]) => {
  const { hasMore, slice } = lifecycle.pageFrameSlice(pageFrames, page, frameCount, variant);
  return { page, frameCount: frameCount ?? null, variant, hasMore, timestamps: slice.map((frame) => frame.timestampSeconds) };
});
const budgets = [
  [pageFrames.slice(0, 5), 1000],
  [pageFrames.slice(0, 5), 20],
  [pageFrames.slice(3, 6), 5],
  [[], 5],
].map(([frames, maxBytes]) => {
  const result = lifecycle.trimToByteBudget(frames, maxBytes);
  return {
    timestamps: frames.map((frame) => frame.timestampSeconds),
    maxBytes,
    trimmed: result.trimmed,
    kept: result.frames.map((frame) => frame.timestampSeconds),
  };
});
const frameBytes = ["data:image/jpeg;base64,AAAA", "data:image/jpeg;base64,AAAAA", "no-comma"].map((dataUri) => ({
  dataUri,
  bytes: lifecycle.frameDataUriBytes({ dataUri }),
}));

writeFileSync(
  process.argv[3],
  `${JSON.stringify(
    {
      parts,
      focusHints,
      timestamps,
      contactSheetClock,
      prompts,
      candidateCounts,
      dedup,
      transcripts,
      reconciled,
      fusions,
      describes,
      resultKeys,
      frameKeys,
      metadata,
      headers,
      drilldown: { drilldownTokens, shaIds, base64Values, digests, log: drilldownLog },
      lifecycle: { pages, budgets, frameBytes, presets: lifecycle.VIDEO_DRILLDOWN_VARIANT_PRESETS },
    },
    null,
    1
  )}\n`
);
