// Legacy Fish Audio speech shaping: the `v1AudioSpeechSchema` route check and
// `buildFishAudioSpeechPayload` (`open-sse/executors/fishAudioTts.ts`), the
// JSON body `handleFishAudioSpeech` sends to `/v1/tts` for a validated request,
// or the message of its `Fish Audio: ...` 400.
import { writeFileSync } from "node:fs";

const root = process.argv[2].endsWith("/") ? process.argv[2] : `${process.argv[2]}/`;
const out = process.argv[3];
const schemas = await import(`${root}src/shared/validation/schemas/apiV1.ts`);
const { buildFishAudioSpeechPayload } = await import(`${root}open-sse/executors/fishAudioTts.ts`);

const base = { model: "fishaudio/s1", input: "  Hello fish  " };
const fish = (options) => ({ ...base, provider_options: { fishaudio: options } });
const bodies = [
  base,
  { ...base, voice: "voice-123" },
  { ...base, voice: "  padded  " },
  { ...base, voice: "   " },
  { ...base, voice: "" },
  { ...base, voice: null },
  { ...base, voice: 7 },
  { ...base, voice: ["a", " b "] },
  { ...base, voice: [] },
  { ...base, voice: ["a", ""] },
  { ...base, voice: ["a", 1] },
  { ...base, response_format: "WAV" },
  { ...base, response_format: "ogg" },
  { ...base, response_format: "pcm" },
  { ...base, response_format: "opus" },
  { ...base, response_format: "flac" },
  { ...base, response_format: "" },
  { ...base, response_format: 3 },
  { ...base, speed: 1 },
  { ...base, speed: 1.5 },
  { ...base, speed: 0 },
  { ...base, speed: 0.5 },
  { ...base, speed: 2.5 },
  { ...base, speed: "1" },
  { ...base, speed: null },
  { ...base, speed: null, provider_options: { fishaudio: { prosody: { speed: 0.75 } } } },
  { ...base, speed: 1.25, provider_options: { fishaudio: { prosody: { speed: 0.75, volume: -3 } } } },
  { ...base, provider_options: null },
  { ...base, provider_options: [] },
  { ...base, provider_options: "x" },
  { ...base, provider_options: { fishaudio: null } },
  { ...base, provider_options: { fishaudio: [1] } },
  { ...base, provider_options: { other: { temperature: 5 } } },
  fish({}),
  fish({ reference_id: "ref-1" }),
  { ...fish({ reference_id: "ref-1" }), voice: "voice-ignored" },
  { ...fish({ reference_id: null }), voice: "voice-used" },
  fish({ reference_id: ["r1", "r2"] }),
  fish({ reference_id: "" }),
  fish({ references: [] }),
  fish({ references: null }),
  fish({ temperature: 0.7, top_p: 0.9 }),
  fish({ temperature: 0 }),
  fish({ temperature: 1 }),
  fish({ temperature: 1.5 }),
  fish({ temperature: -0.1 }),
  fish({ temperature: "0.5" }),
  fish({ temperature: null }),
  fish({ top_p: 2 }),
  fish({ chunk_length: 200 }),
  fish({ chunk_length: 99 }),
  fish({ chunk_length: 301 }),
  fish({ chunk_length: 150.5 }),
  fish({ chunk_length: 150.0 }),
  fish({ normalize: true }),
  fish({ normalize: "yes" }),
  fish({ normalize: null }),
  fish({ sample_rate: 44100 }),
  fish({ sample_rate: 44000 }),
  fish({ sample_rate: "44100" }),
  fish({ mp3_bitrate: 128 }),
  fish({ mp3_bitrate: 96 }),
  fish({ opus_bitrate: -1000 }),
  fish({ opus_bitrate: 16000 }),
  fish({ latency: "balanced" }),
  fish({ latency: "fast" }),
  fish({ latency: null }),
  fish({ max_new_tokens: 1024 }),
  fish({ max_new_tokens: 0 }),
  fish({ max_new_tokens: 1.5 }),
  fish({ repetition_penalty: 1.2 }),
  fish({ repetition_penalty: -1 }),
  fish({ min_chunk_length: 50 }),
  fish({ min_chunk_length: 101 }),
  fish({ condition_on_previous_chunks: false }),
  fish({ condition_on_previous_chunks: 0 }),
  fish({ early_stop_threshold: 0.5 }),
  fish({ early_stop_threshold: 2 }),
  fish({ features: ["a", " b "] }),
  fish({ features: [] }),
  fish({ features: ["a", ""] }),
  fish({ features: "a" }),
  fish({ features: null }),
  fish({ temperature: 9, features: "a" }),
  fish({ features: "a", prosody: 3 }),
  fish({ latency: "fast", temperature: 9 }),
  fish({ prosody: null }),
  fish({ prosody: [] }),
  fish({ prosody: "x" }),
  fish({ prosody: { volume: 5, normalize_loudness: true } }),
  fish({ prosody: { volume: 25 } }),
  fish({ prosody: { volume: -20 } }),
  fish({ prosody: { normalize_loudness: 1 } }),
  fish({ prosody: { speed: 3 } }),
  fish({
    reference_id: "ref",
    temperature: 0.5,
    top_p: 0.5,
    chunk_length: 100,
    normalize: false,
    sample_rate: 48000,
    mp3_bitrate: 192,
    opus_bitrate: 64000,
    latency: "low",
    max_new_tokens: 10,
    repetition_penalty: 0,
    min_chunk_length: 0,
    condition_on_previous_chunks: true,
    early_stop_threshold: 1,
    features: ["x"],
    prosody: { speed: 2, volume: 20, normalize_loudness: false },
  }),
];

const cases = [];
for (const raw of bodies) {
  const parsed = schemas.v1AudioSpeechSchema.safeParse(raw);
  if (!parsed.success) throw new Error(`invalid oracle body ${JSON.stringify(raw)}`);
  const built = buildFishAudioSpeechPayload(parsed.data);
  cases.push(
    built.error
      ? { body: raw, error: built.error }
      : { body: raw, result: JSON.parse(JSON.stringify(built.payload)) }
  );
}

writeFileSync(out, `${JSON.stringify({ cases }, null, 1)}\n`);
