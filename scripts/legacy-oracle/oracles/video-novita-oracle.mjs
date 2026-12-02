// Legacy Novita video helpers (`open-sse/handlers/videoGeneration/novita.ts`)
// behind the `novita-video` branch of `handleVideoGeneration`: the submit
// body `normalizeNovitaVideoParams` + `buildNovitaSubmitBody` build for a
// validated request, the poll URL of a task id and how `parseNovitaTaskResult`
// reads a task-result answer.
import { writeFileSync } from "node:fs";

const root = process.argv[2].endsWith("/") ? process.argv[2] : `${process.argv[2]}/`;
const out = process.argv[3];
const novita = await import(`${root}open-sse/handlers/videoGeneration/novita.ts`);

const bodies = [
  { prompt: "a fox" },
  { prompt: "a fox", negative_prompt: "blur", duration: 5, size: "1280x720" },
  { prompt: "a fox", negative_prompt: "", duration: 0, size: "1280*720" },
  { prompt: "a fox", duration: "5", size: "640 x 480x16" },
  { prompt: "a fox", duration: 2.5, size: "wide" },
  { prompt: "a fox", duration: -1, size: "99999999999999999999x1" },
  { prompt: "a fox", negative_prompt: 7, size: " 1x1" },
  { prompt: "a fox", duration: 1e20, size: "12x34extra" },
];
const submit = bodies.map((body) => ({
  body,
  payload: JSON.stringify(novita.buildNovitaSubmitBody(novita.normalizeNovitaVideoParams(body))),
}));

const pollUrls = ["task-1", "a b/c?d", "ü"].map((taskId) => ({
  taskId,
  url: novita.buildNovitaPollUrl("https://api.novita.ai/v3/async/task-result/", taskId),
}));

const answers = [
  {},
  null,
  [],
  { task: { status: "TASK_STATUS_QUEUED" } },
  { task: { status: "TASK_STATUS_PROCESSING", progress_percent: 40 } },
  { task: { status: "TASK_STATUS_SUCCEED" }, videos: [{ video_url: "https://cdn.example/v.mp4" }] },
  { task: { status: "SUCCEEDED" }, videos: [{ video_url: "" }] },
  { task: { status: "SUCCEED" }, videos: [] },
  { task: { status: "TASK_STATUS_FAILED", reason: "moderated" } },
  { task: { status: "FAILED", reason: "" } },
  { task: { status: "UNKNOWN_ERROR" } },
  { task: { status: 3 } },
  { task: "x" },
];
const results = answers.map((answer) => ({ answer, result: novita.parseNovitaTaskResult(answer) }));
const taskIds = [{ task_id: "t-1" }, { task_id: "" }, { task_id: 5 }, {}, null].map((answer) => ({
  answer,
  taskId: novita.parseNovitaTaskId(answer),
}));

writeFileSync(out, `${JSON.stringify({ submit, pollUrls, results, taskIds }, null, 2)}\n`);
