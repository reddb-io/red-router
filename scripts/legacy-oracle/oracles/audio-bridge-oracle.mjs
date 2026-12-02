// Audio bridge: src/lib/guardrails/audioBridgeHelpers.ts (extractAudioParts,
// replaceAudioParts, selectAudioBridgeModel and the transcription model list
// of open-sse/config/audioRegistry.ts), pinned for
// rust/red-routerd/src/audio_bridge.rs.
//
// The helpers module imports the remote fetch (undici) and the credential
// store, so the script runs a copy whose imports of those are stubbed.
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const root = process.argv[2].replace(/\/$/, "");
const rootPath = fileURLToPath(root);
const here = dirname(fileURLToPath(import.meta.url));
const copy = join(here, "..", ".cache", "audio-bridge-helpers-copy.ts");
mkdirSync(dirname(copy), { recursive: true });
const source = readFileSync(join(rootPath, "src/lib/guardrails/audioBridgeHelpers.ts"), "utf8")
  .replace('import { fetchRemoteImage } from "@/shared/network/remoteImageFetch";', () => "const fetchRemoteImage = undefined;")
  .replace('import { resolveSelfLoopBearer } from "@/shared/middleware/chatBodyAdmission";', () => "const resolveSelfLoopBearer = () => null;")
  .replace('import { getRuntimePorts } from "@/lib/runtime/ports";', () => "const getRuntimePorts = () => ({ port: 0 });")
  .replace('import { hasUsableCredentialsForModel } from "./visionBridgeCredentials";', () => "const hasUsableCredentialsForModel = async () => null;");
writeFileSync(copy, source);
const helpers = await import(pathToFileURL(copy).href);
const { AUDIO_TRANSCRIPTION_PROVIDERS } = await import(`${root}/open-sse/config/audioRegistry.ts`);

const clean = (v) => (v === undefined ? null : JSON.parse(JSON.stringify(v)));

const bodies = [
  { messages: [{ role: "user", content: "no audio" }] },
  {
    messages: [
      {
        role: "user",
        content: [
          { type: "text", text: "transcribe" },
          { type: "input_audio", input_audio: { data: "UklGRg==", format: " WAV " } },
          { type: "input_audio", input_audio: { data: "AAAA" } },
          { type: "input_audio", input_audio: { data: "", format: "mp3" } },
          { type: "audio_url", audio_url: { url: "https://cdn.example.com/talk.MP3?x=1" } },
          { type: "audio_url", audio_url: "https://cdn.example.com/noext" },
          { type: "audio_url", audio_url: "https://cdn.example.com/clip.xyz" },
          { type: "audio_url", audio_url: "data:audio/x-wav;base64,AAAA" },
          { type: "audio_url", audio_url: "data:audio/unknown;base64,AAAA" },
          { type: "audio_url", audio_url: "not a url" },
        ],
      },
      {
        role: "user",
        content: [
          { type: "document", source: { media_type: "audio/MPEG", data: "SUQz" } },
          { type: "document", source: { media_type: "audio/x-custom", data: "SUQz" } },
          { type: "tool_result", content: [{ type: "input_audio", input_audio: { data: "BBBB" } }] },
          { type: "input_audio", input_audio: { data: "CCCC", format: 5 } },
        ],
      },
    ],
  },
];
const transcriptSets = [[], ["[Audio 1]: hi"], ["[Audio 1]: a", null, "[Audio 3]: c", "[Audio 4]: d", "[Audio 5]: e", "[Audio 6]: f", "[Audio 7]: g", "[Audio 8]: h", "[Audio 9]: i", "[Audio 10]: j", "[Audio 11]: k", "[Audio 12]: l", "[Audio 13]: m"]];

const extract = bodies.map((body) => {
  const parts = helpers.extractAudioParts(body.messages);
  return {
    body,
    parts: clean(parts),
    replaced: transcriptSets.map((transcripts) => clean(helpers.replaceAudioParts(body, parts, transcripts))),
  };
});

const transcriptionModels = [];
for (const [providerId, provider] of Object.entries(AUDIO_TRANSCRIPTION_PROVIDERS)) {
  for (const model of provider.models) {
    transcriptionModels.push(model.id.startsWith(`${providerId}/`) ? model.id : `${providerId}/${model.id}`);
  }
}

const usableSets = [[], ["groq"], ["openai", "groq"], ["deepgram"]];
const selections = [];
for (const configured of ["auto", "", "  ", " openai/whisper-1 ", "missing/stt"]) {
  for (const usable of usableSets) {
    const check = async (model) => {
      const provider = model.split("/")[0];
      if (provider === "missing") return false;
      return usable.includes(provider) ? true : usable.length === 0 ? null : false;
    };
    selections.push({ configured, usable, selected: await helpers.selectAudioBridgeModel(configured, check) });
  }
}

writeFileSync(process.argv[3], `${JSON.stringify({ extract, transcriptionModels, selections }, null, 1)}\n`);
