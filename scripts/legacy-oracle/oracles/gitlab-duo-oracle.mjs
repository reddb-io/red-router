// Legacy GitLab Duo executor pieces: the prompt flattening and request body
// (buildPrompt and GitlabExecutor.transformRequest from
// open-sse/executors/gitlab.ts), the answer model resolution
// (resolveResponseModel), the instance endpoints (normalizeGitLabBaseUrl and
// buildGitLabOAuthEndpoints from src/lib/oauth/gitlab.ts) and the OpenAI
// answer builders (buildStreamingResponse and buildJsonCompletion from
// open-sse/executors/gitlabResponses.ts).
//
// The functions are cut out of their sources by name and run with Node's type
// stripping (gitlab.ts imports the whole executor base). The GitLab base URL
// environment variables are cleared so the default instance is gitlab.com.
// argv[2] is the legacy checkout root, argv[3] the output file.
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { pathToFileURL } from "node:url";

const root = process.argv[2];
const read = (path) => readFileSync(join(root, path), "utf8").replace(/\r\n/g, "\n");
delete process.env.GITLAB_DUO_BASE_URL;
delete process.env.GITLAB_BASE_URL;

/** The text of a top-level function: its declaration to the first closing
 * brace at the start of a line (the formatter's top-level end). */
function cut(source, name) {
  const start = source.search(new RegExp(`(export )?function ${name}\\(`));
  if (start < 0) throw new Error(`function ${name} not found`);
  const end = source.indexOf("\n}", start);
  if (end < 0) throw new Error(`function ${name} has no end`);
  return source.slice(start, end + 2).replace(/^export /, "");
}

/** The text of a class method: its declaration to the first closing brace at
 * the method's indentation. */
function cutMethod(source, name) {
  const start = source.indexOf(`  ${name}(`);
  if (start < 0) throw new Error(`method ${name} not found`);
  const end = source.indexOf("\n  }\n", start);
  if (end < 0) throw new Error(`method ${name} has no end`);
  return source.slice(start, end + 4);
}

/** A top-level `const NAME = …;` statement. */
function cutConst(source, name) {
  const start = source.indexOf(`const ${name} =`);
  if (start < 0) throw new Error(`const ${name} not found`);
  const end = source.indexOf(";\n", start);
  return source.slice(start, end + 1);
}

const dir = join(tmpdir(), "red-router-oracle", "gitlab-duo");
mkdirSync(dir, { recursive: true });
const write = (name, text) => {
  writeFileSync(join(dir, name), text);
  return pathToFileURL(join(dir, name)).href;
};

const executor = read("open-sse/executors/gitlab.ts");
const oauth = read("src/lib/oauth/gitlab.ts");
const executorUrl = write(
  "gitlab.ts",
  [
    "type OpenAIMessage = any;",
    "type OpenAIToolCall = any;",
    "type JsonRecord = Record<string, unknown>;",
    cutConst(executor, "MAX_TOOL_EXCHANGE_CHARS"),
    cutConst(executor, "MAX_TOOL_RESULT_CHARS"),
    cutConst(executor, "MAX_USER_INSTRUCTION_CHARS"),
    ...[
      "capText",
      "asRecord",
      "extractTextContent",
      "hasToolExchange",
      "buildSimplePrompt",
      "renderAssistantTurn",
      "renderConversationTurn",
      "selectBoundedMessages",
      "buildToolExchangePrompt",
      "buildLatestUserInstruction",
      "buildPrompt",
      "resolveResponseModel",
    ].map((name) => cut(executor, name)),
    "export { buildPrompt, resolveResponseModel };",
    "export class Executor {",
    cutMethod(executor, "transformRequest"),
    "}",
  ].join("\n")
);
const oauthUrl = write(
  "oauth.ts",
  [
    "type JsonRecord = Record<string, unknown>;",
    cutConst(oauth, "GITLAB_DUO_DEFAULT_BASE_URL"),
    cut(oauth, "asRecord"),
    cut(oauth, "normalizeGitLabBaseUrl"),
    cut(oauth, "buildGitLabOAuthEndpoints"),
    "export { normalizeGitLabBaseUrl, buildGitLabOAuthEndpoints };",
  ].join("\n")
);
const responsesUrl = write("gitlabResponses.ts", read("open-sse/executors/gitlabResponses.ts"));

const { buildPrompt, resolveResponseModel, Executor } = await import(executorUrl);
const { normalizeGitLabBaseUrl, buildGitLabOAuthEndpoints } = await import(oauthUrl);
const { buildStreamingResponse, buildJsonCompletion } = await import(responsesUrl);
const executorInstance = new Executor();

const long = (char, count) => char.repeat(count);
const conversations = [
  [{ role: "user", content: "hello" }],
  [{ role: "user", content: "  padded  " }],
  [
    { role: "system", content: "be brief" },
    { role: "developer", content: "use code" },
    { role: "user", content: "first" },
    { role: "assistant", content: "reply" },
    { role: "user", content: "second" },
  ],
  [{ role: "system", content: "only system" }],
  [{ content: "no role" }, { role: "USER", content: "upper role" }],
  [{ role: "", content: "empty role" }],
  [
    {
      role: "user",
      content: [
        { type: "text", text: "part one" },
        { type: "image_url", image_url: { url: "https://example.com/a.png" } },
        { type: "input_text", text: "part two" },
        { type: "text", text: "   " },
        null,
        "bare string",
      ],
    },
  ],
  [{ role: "user", content: 42 }],
  [],
  [null, { role: "user", content: "after null" }],
  [{ role: "user", content: " nbsp﻿" }],
  [{ role: "user", content: "café 😀" }],
  // Tool exchanges.
  [
    { role: "system", content: "tools available" },
    { role: "user", content: "what is the weather" },
    {
      role: "assistant",
      content: "",
      tool_calls: [
        { id: "call_1", type: "function", function: { name: "weather", arguments: '{"city":"Lisbon"}' } },
        { type: "function", function: { arguments: { raw: true } } },
        null,
      ],
    },
    { role: "tool", tool_call_id: "call_1", name: "weather", content: "sunny" },
  ],
  [
    { role: "user", content: "old question" },
    { role: "assistant", content: "thinking", tool_calls: [{ id: "a", function: { name: "first", arguments: "{}" } }] },
    { role: "tool", tool_call_id: "a", content: "first result" },
    { role: "user", content: "follow up" },
    { role: "assistant", content: null, tool_calls: [{ id: "b", function: { name: "second", arguments: "{}" } }] },
    { role: "tool", content: "second result" },
  ],
  [{ role: "tool", content: "orphan result" }],
  [
    { role: "user", content: "big tool" },
    { role: "assistant", tool_calls: [{ id: "c", function: { name: "dump", arguments: "{}" } }] },
    { role: "tool", tool_call_id: "c", content: long("x", 9000) },
  ],
  [
    { role: "system", content: long("s", 20000) },
    { role: "user", content: long("u", 6000) },
    { role: "assistant", tool_calls: [{ id: "d", function: { name: "t", arguments: "{}" } }] },
    { role: "tool", tool_call_id: "d", content: long("r", 7000) },
  ],
  [
    { role: "user", content: `${long("e", 3999)}😀tail` },
    { role: "assistant", tool_calls: [{ id: "e", function: { name: "t", arguments: "{}" } }] },
    { role: "tool", tool_call_id: "e", content: "ok" },
  ],
  [
    { role: "assistant", tool_calls: [] },
    { role: "user", content: "empty tool calls are no exchange" },
  ],
];

const prompts = conversations.map((messages) => ({ messages, prompt: buildPrompt(messages) }));
prompts.push({ messages: "not an array", prompt: buildPrompt("not an array") });

const specifics = [
  {},
  { projectPath: " group/project ", fileName: " main.rs " },
  { projectPath: "   ", fileName: "" },
  { projectPath: 7, fileName: null },
];
const requests = [];
for (const messages of conversations.slice(0, 4).concat([conversations[12], conversations[13]])) {
  for (const providerSpecificData of specifics) {
    requests.push({
      messages,
      providerSpecificData,
      body: executorInstance.transformRequest("model", { messages }, false, { providerSpecificData }),
    });
  }
}

const models = [
  [{ model: " served-model " }, "fallback"],
  [{ model: "" }, "fallback"],
  [{ model: { name: " named " } }, "fallback"],
  [{ model: { id: "by-id" } }, "fallback"],
  [{ model: { name: "", id: "  " } }, "fallback"],
  [{ metadata: { model_details: { model_name: "meta-model" } } }, "fallback"],
  [{ metadata: { model_details: { name: "meta-name" } }, model_details: { model_name: "top" } }, "fallback"],
  [{ model_details: { name: "top-name" } }, "fallback"],
  [{ model: ["array"] }, "fallback"],
  [{}, "fallback"],
].map(([payload, fallback]) => ({ payload, fallback, model: resolveResponseModel(payload, fallback) }));

const endpoints = [
  undefined,
  "",
  "  ",
  "https://gitlab.example.com",
  "https://gitlab.example.com/",
  "  https://gitlab.example.com/gitlab//  ",
  "http://127.0.0.1:8080",
  42,
].map((baseUrl) => ({ baseUrl: baseUrl ?? null, root: normalizeGitLabBaseUrl(baseUrl), endpoints: buildGitLabOAuthEndpoints(baseUrl) }));

const answers = [];
for (const content of ["", "hello", "café 😀 answer", long("y", 13)]) {
  const stream = await buildStreamingResponse(content, "served-model", "chatcmpl-gitlab-fixed", 1767225600).text();
  const json = await buildJsonCompletion(content, "served-model", "chatcmpl-gitlab-fixed", 1767225600).text();
  answers.push({ content, stream, json });
}

writeFileSync(process.argv[3], `${JSON.stringify({ prompts, requests, models, endpoints, answers })}\n`);
