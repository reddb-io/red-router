// Legacy Runway video request shaping (`handleRunwayVideoGeneration` with
// `open-sse/handlers/videoGeneration/runwayHelpers.ts` and
// `open-sse/config/runway.ts`): the submit path and task body built for a
// validated request, and how a task answer's output URLs and failure message
// are read.
import { writeFileSync } from "node:fs";

const root = process.argv[2].endsWith("/") ? process.argv[2] : `${process.argv[2]}/`;
const out = process.argv[3];
const helpers = await import(`${root}open-sse/handlers/videoGeneration/runwayHelpers.ts`);
const config = await import(`${root}open-sse/config/runway.ts`);

// The task body exactly as the handler assembles it.
const submitBody = (model, body) => {
  const promptImage = helpers.resolveRunwayPromptImage(body);
  const useImageToVideo = Boolean(promptImage);
  if (!useImageToVideo && config.RUNWAYML_IMAGE_REQUIRED_MODELS.has(model)) {
    return { error: `Runway model ${model} requires promptImage for image-to-video generation` };
  }
  const upstreamBody = {
    model,
    promptText: body.prompt,
    ratio: helpers.resolveRunwayRatio(body),
    duration: helpers.resolveRunwayDuration(body),
  };
  if (useImageToVideo) upstreamBody.promptImage = promptImage;
  if (typeof body.seed === "number" && Number.isFinite(body.seed)) {
    upstreamBody.seed = Math.max(0, Math.floor(body.seed));
  }
  return {
    path: useImageToVideo ? "/image_to_video" : "/text_to_video",
    payload: JSON.stringify(upstreamBody),
  };
};

const cases = [
  ["gen4.5", { prompt: "a fox" }],
  ["gen4.5", { prompt: "a fox", aspect_ratio: "9:16", duration: 7.5, seed: -3.7 }],
  ["gen4.5", { prompt: "a fox", aspectRatio: "720:1280", duration: 30 }],
  ["gen4.5", { prompt: "a fox", aspect_ratio: 5, aspectRatio: "16:9", frames: 48, fps: 8 }],
  ["gen4.5", { prompt: "a fox", size: "720x1280", frames: 10, fps: 0 }],
  ["gen4.5", { prompt: "a fox", size: "1024x1024", duration: "6", seed: 42.9 }],
  ["gen4.5", { prompt: "a fox", size: "x", duration: 1.4 }],
  ["gen4.5", { prompt: "a fox", size: " 0x5", duration: 2.5 }],
  ["gen4_turbo", { prompt: "a fox" }],
  ["gen4_turbo", { prompt: "a fox", image: "  https://cdn.example/a.png  " }],
  ["gen4_turbo", { prompt: "a fox", promptImage: "   ", image_url: "https://cdn.example/b.png" }],
  ["gen4_turbo", { prompt: "a fox", promptImage: [{ uri: "https://cdn.example/c.png", position: "first" }] }],
  ["gen4_turbo", { prompt: "a fox", provider_options: { prompt_image: { uri: "x" } } }],
  ["gen4_turbo", { prompt: "a fox", image: 5, image_urls: ["https://cdn.example/d.png"] }],
  ["gen4_turbo", { prompt: "a fox", imageUrls: [], provider_options: { imageUrls: ["e"] } }],
];
const submit = cases.map(([model, body]) => ({ model, body, ...submitBody(model, body) }));

const tasks = [
  { status: "SUCCEEDED", output: ["https://cdn.example/1.mp4", "", 5] },
  { status: "SUCCEEDED", result: [{ url: "https://cdn.example/2.mp4" }, { uri: "u" }, { videoUrl: "v" }, { video_url: "w" }, { url: "", uri: "x" }, null] },
  { status: "SUCCEEDED", output: "x" },
  { status: "FAILED", failure: "  moderated  " },
  { status: "FAILED", failure: { message: "", reason: "bad prompt" } },
  { status: "FAILED", failureReason: "", error: "boom" },
  { status: "FAILED", failure: { code: "SAFETY" } },
  { status: "FAILED" },
];
const answers = tasks.map((task) => ({
  task,
  failure: helpers.extractRunwayFailureMessage(task),
  urls: [],
}));
for (const answer of answers) {
  answer.urls = await helpers
    .normalizeRunwayVideoResult(answer.task, { response_format: "url" })
    .then((videos) => videos.map((video) => video.url))
    .catch(() => []);
}

writeFileSync(out, `${JSON.stringify({ submit, answers }, null, 2)}\n`);
