#!/usr/bin/env node
// Regenerate the differential oracle files of rust/red-routerd by running the
// legacy TypeScript under Node. Usage:
//
//   node scripts/legacy-oracle/run-oracle.mjs --list
//   node scripts/legacy-oracle/run-oracle.mjs <name> [--root <checkout>] [--out <file>]
//   node scripts/legacy-oracle/run-oracle.mjs --all [--root <checkout>]
//
// `--root` is a checkout holding the legacy TypeScript (default: this repo).
// See README.md for the one-time setup of legacy-deps/ and for what an oracle is.

import { spawnSync } from "node:child_process";
import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const repo = resolve(here, "..", "..");
const src = "rust/red-routerd/src";

const FULL = ["ref-hooks", "ref-hooks-pkg", "ref-hooks-heavy", "ref-hooks-deps", "ref-hooks-json", "ref-hooks-ts"];

// name -> { script, arg, hooks, out }. `arg` is how the script wants the
// legacy checkout: root-url, root-path, module-url:<rel>, source:<rel> or
// copy-url:<rel> (a type-stripped copy of a module, made by make-copy.mjs).
const ORACLES = {
  "alias-node-claims": { script: "alias-node-claims-oracle", arg: "root-url", hooks: FULL, out: `${src}/alias_node_claims_oracle.json` },
  "relay-sidecar": { script: "relay-sidecar-oracle", arg: "module-url:open-sse/config/providerPluginManifestRegistry.ts", hooks: FULL, out: `${src}/relay_sidecar_oracle.json` },
  "opencode-go-formats": { script: "oc-formats", arg: "module-url:open-sse/config/providers/registry/opencode/go/index.ts", hooks: FULL, out: `${src}/opencode_go_formats.json` },
  "responses-helpers": { script: "resp-helpers-oracle", arg: "module-url:open-sse/translator/request/openai-responses/helpers.ts", hooks: FULL, out: `${src}/responses_helpers_oracle.json` },
  "responses-text": { script: "resp-text-oracle", arg: "source:open-sse/translator/request/openai-responses/toResponses.ts", hooks: [], out: `${src}/responses_text_oracle.json` },
  "reasoning-fields": { script: "readable-oracle", arg: "module-url:open-sse/utils/reasoningFields.ts", hooks: FULL, out: `${src}/reasoning_fields_oracle.json` },
  "responses-request": { script: "resp-request-oracle", arg: "copy-url:open-sse/translator/request/openai-responses/toResponses.ts", hooks: ["ref-hooks", "ref-hooks-stub"], out: `${src}/responses_request_oracle.json` },
  "responses-stream-support": { script: "stream-support-oracle", arg: "root-url", hooks: FULL, out: `${src}/responses_stream_support_oracle.json` },
  "anthropic-translation": { script: "anthropic-translation-oracle", arg: "root-url", hooks: FULL, out: `${src}/anthropic_translation_oracle.json` },
  "client-usage": { script: "client-usage-oracle", arg: "root-url", hooks: FULL, out: `${src}/client_usage_oracle.json` },
  "codex-images": { script: "codex-images-oracle", arg: "root-path", hooks: [], out: `${src}/codex_images_oracle.json` },
  "log-export-job": { script: "log-export-job-oracle", arg: "root-path", hooks: [], out: `${src}/log_export_job_oracle.json` },
  "mcp-radar": { script: "mcp-radar-catalog", arg: "root-url", hooks: [], out: `${src}/mcp_radar_oracle.json` },
  "api-catalog": { script: "api-catalog", arg: "root-path", hooks: [], out: `${src}/api_catalog.json` },
  "radar-auxiliary": { script: "radar-auxiliary", arg: "root-url", hooks: [], out: `${src}/radar_auxiliary_oracle.json` },
  "claude-textual-tools": { script: "claude-textual-tools-oracle", arg: "root-path", hooks: FULL, out: `${src}/translation/claude_textual_tools_oracle.json` },
  "model-parity": { script: "model-parity-oracle", arg: "root-path", hooks: [], out: `${src}/model_parity_oracle.json` },
  "learned-capabilities": { script: "learned-capabilities-oracle", arg: "root-path", hooks: [], out: `${src}/learned_capabilities_oracle.json` },
  "catalog-feature-flags": { script: "catalog-feature-flags-oracle", arg: "root-url", hooks: FULL, out: `${src}/catalog_feature_flags_oracle.json` },
  "catalog-effort": { script: "catalog-effort-oracle", arg: "root-url", hooks: FULL, out: `${src}/catalog_effort_registry.json` },
  "claude-effort-models": { script: "claude-effort-models-oracle", arg: "root-url", hooks: FULL, out: `${src}/claude_effort_models.json` },
  "responses-tool-identity": { script: "tool-identity-oracle", arg: "root-url", hooks: FULL, out: `${src}/responses_tool_identity_oracle.json` },
  "responses-stream-pure": { script: "stream-pure-oracle", arg: "root-url", hooks: FULL, out: `${src}/responses_stream_pure_oracle.json` },
  "reasoning-replayable": { script: "replayable-oracle", arg: "source:open-sse/services/reasoningInputPolicy.ts", hooks: [], out: `${src}/reasoning_replayable_oracle.json` },
  "stream-terminal": { script: "terminal-oracle", arg: "root-url", hooks: FULL, out: `${src}/stream_terminal_oracle.json` },
  "responses-stream-state": { script: "stream-state-oracle", arg: "root-url", hooks: FULL, out: `${src}/responses_stream_state_oracle.json` },
  "stream-error-format": { script: "stream-error-oracle", arg: "root-url", hooks: FULL, out: `${src}/stream_error_format_oracle.json` },
  "responses-stream": { script: "stream-oracle", arg: "root-path", hooks: FULL, out: `${src}/responses_stream_oracle.json` },
  "responses-client": { script: "responses-client-oracle", arg: "root-url", hooks: [...FULL, "ref-hooks-stub"], out: `${src}/responses_client_translation_oracle.json` },
  "provider-error-rules": { script: "provider-rules-oracle", arg: "root-url", hooks: FULL, out: `${src}/provider_error_rules_oracle.json` },
  "quota-reset-parsing": { script: "quota-parse-oracle", arg: "root-url", hooks: FULL, out: `${src}/quota_reset_parsing_oracle.json` },
  "quota-fair-share": { script: "quota-fair-share-oracle", arg: "module-url:src/lib/quota/fairShare.ts", hooks: FULL, out: `${src}/quota_fair_share_oracle.json` },
  "quota-schedules": { script: "quota-schedules-oracle", arg: "module-url:src/lib/quota/schedules.ts", hooks: FULL, out: `${src}/quota_schedules_oracle.json` },
  "quota-text-cooldowns": { script: "quota-text-oracle", arg: "root-url", hooks: FULL, out: `${src}/quota_text_cooldowns_oracle.json` },
  "web-fetch": { script: "web-fetch-oracle", arg: "root-url", hooks: FULL, out: `${src}/web_fetch_oracle.json` },
  "search": { script: "search-oracle", arg: "root-url", hooks: FULL, out: `${src}/search_oracle.json` },
  "error-config": { script: "error-config-oracle", arg: "root-url", hooks: FULL, out: `${src}/error_config_oracle.json` },
  "error-text-classification": { script: "error-text-oracle", arg: "root-url", hooks: FULL, out: `${src}/error_text_classification_oracle.json` },
  "codex-identity": { script: "codex-identity-oracle", arg: "source:open-sse/config", hooks: [], out: `${src}/codex_identity_oracle.json` },
  "codex-websocket": { script: "codex-websocket-oracle", arg: "source:open-sse", hooks: [], out: `${src}/codex_websocket_oracle.json` },
  "kiro": { script: "kiro-oracle", arg: "source:open-sse", hooks: [], out: `${src}/kiro_oracle.json` },
  "cursor": { script: "cursor-oracle", arg: "source:open-sse", hooks: [], out: `${src}/cursor_oracle.json` },
  "cursor-tools": { script: "cursor-tools-oracle", arg: "source:open-sse", hooks: [], out: `${src}/cursor_tools_oracle.json` },
  "muse-spark-web": { script: "muse-spark-web-oracle", arg: "source:open-sse", hooks: [], out: `${src}/muse_spark_web_oracle.json` },
  "web-tools": { script: "web-tools-oracle", arg: "source:open-sse", hooks: [], out: `${src}/web_tools_oracle.json` },
  "cursor-text": { script: "cursor-text-oracle", arg: "source:open-sse", hooks: [], out: `${src}/cursor_text_oracle.json` },
  "kimi-coding": { script: "kimi-coding-oracle", arg: "source:open-sse", hooks: [], out: `${src}/kimi_coding_oracle.json` },
  "gemini-translation": { script: "gemini-translation-oracle", arg: "root-url", hooks: FULL, out: `${src}/gemini_translation_oracle.json` },
  "antigravity-translation": { script: "antigravity-translation-oracle", arg: "root-url", hooks: FULL, out: `${src}/antigravity_translation_oracle.json` },
  "vertex": { script: "vertex-oracle", arg: "root-path", hooks: [], out: `${src}/vertex_oracle.json` },
  "gitlab-duo": { script: "gitlab-duo-oracle", arg: "root-path", hooks: [], out: `${src}/gitlab_duo_oracle.json` },
  "qoder": { script: "qoder-oracle", arg: "root-url", hooks: FULL, out: `${src}/qoder_oracle.json` },
  "codex-instructions": { script: "codex-instructions", arg: "module-url:open-sse/config/codexInstructions.ts", hooks: [], out: `${src}/codex_instructions.json` },
  "reasoning-input-policy": { script: "reasoning-policy-oracle", arg: "source:open-sse/services/reasoningInputPolicy.ts", hooks: [], out: `${src}/reasoning_input_policy_oracle.json` },
  "responses-input-sanitizer": { script: "responses-sanitizer-oracle", arg: "module-url:open-sse/services/responsesInputSanitizer.ts", hooks: [], out: `${src}/responses_input_sanitizer_oracle.json` },
  "guardrail-pii": { script: "pii-oracle", arg: "root-url", hooks: FULL, out: `${src}/guardrail_pii_oracle.json` },
  "audio-bridge": { script: "audio-bridge-oracle", arg: "root-url", hooks: FULL, out: `${src}/audio_bridge_oracle.json` },
  "vision-bridge": { script: "vision-bridge-oracle", arg: "root-url", hooks: FULL, out: `${src}/vision_bridge_oracle.json` },
  "video-bridge": { script: "video-bridge-oracle", arg: "root-url", hooks: FULL, out: `${src}/video_bridge_oracle.json` },
  "guardrail-filters": { script: "guardrail-filters-oracle", arg: "root-url", hooks: FULL, out: `${src}/guardrail_filters_oracle.json` },
  "acp": { script: "acp-oracle", arg: "root-path", hooks: [], out: `${src}/acp_oracle.json` },
  "a2a-skills": { script: "a2a-skills-oracle", arg: "root-url", hooks: FULL, out: `${src}/a2a_skills_oracle.json` },
  "a2a": { script: "a2a-oracle", arg: "root-path", hooks: [], out: `${src}/a2a_oracle.json` },
  "conductor": { script: "conductor-oracle", arg: "root-url", hooks: FULL, out: `${src}/conductor_oracle.json` },
  "cloud-agents": { script: "cloud-agents-oracle", arg: "root-url", hooks: FULL, out: `${src}/cloud_agents_oracle.json` },
  "plugins": { script: "plugins-oracle", arg: "root-url", hooks: FULL, out: `${src}/plugins_oracle.json` },
  "issue-agent": { script: "issue-agent-oracle", arg: "root-url", hooks: FULL, out: `${src}/issue_agent_oracle.json` },
  "memory": { script: "memory-oracle", arg: "root-path", hooks: [], out: `${src}/memory_oracle.json` },
  "ccr": { script: "ccr-oracle", arg: "root-path", hooks: [], out: `${src}/ccr_oracle.json` },
  "skills": { script: "skills-oracle", arg: "root-path", hooks: [], out: `${src}/skills_oracle.json` },
  "skill-builtins": { script: "skill-builtins-oracle", arg: "root-path", hooks: FULL, out: `${src}/skill_builtins_oracle.json` },
  "tool-loop": { script: "tool-loop-oracle", arg: "root-path", hooks: [], out: `${src}/tool_loop_oracle.json` },
  "stream-recovery": { script: "stream-recovery-oracle", arg: "source:open-sse/services", hooks: [], out: `${src}/stream_recovery_oracle.json` },
  "upstream-error-payload": { script: "upstream-error-oracle", arg: "module-url:src/shared/utils/upstreamError.ts", hooks: [], out: `${src}/upstream_error_payload_oracle.json` },
  "proxy-refusal": { script: "proxy-refusal-oracle", arg: "root-path", hooks: FULL, out: `${src}/proxy_refusal_oracle.json` },
  "proxy-subscription": { script: "proxy-subscription-oracle", arg: "root-path", hooks: FULL, out: `${src}/proxy_subscription_oracle.json` },
  "token-count": { script: "token-count-oracle", arg: "root-url", hooks: FULL, out: `${src}/token_count_oracle.json` },
  "registered-keys": { script: "registered-keys-oracle", arg: "root-path", hooks: [], out: `${src}/registered_keys_oracle.json` },
  "routing-events": { script: "routing-events-oracle", arg: "root-path", hooks: [], out: `${src}/routing_events_oracle.json` },
  "media-endpoints": { script: "media-endpoints-oracle", arg: "root-url", hooks: FULL, out: `${src}/media_endpoints_oracle.json` },
  "fish-audio": { script: "fish-audio-oracle", arg: "root-url", hooks: FULL, out: `${src}/fish_audio_oracle.json` },
  "speech-providers": { script: "speech-providers-oracle", arg: "root-url", hooks: FULL, out: `${src}/speech_providers_oracle.json` },
  "video-generation": { script: "video-generation-oracle", arg: "root-url", hooks: FULL, out: `${src}/video_generation_oracle.json` },
  "video-novita": { script: "video-novita-oracle", arg: "root-url", hooks: FULL, out: `${src}/video_novita_oracle.json` },
  "video-runway": { script: "video-runway-oracle", arg: "root-url", hooks: FULL, out: `${src}/video_runway_oracle.json` },
  "video-media": { script: "video-media-oracle", arg: "root-url", hooks: FULL.filter((hook) => hook !== "ref-hooks-heavy"), out: `${src}/video_media_oracle.json` },
  "video-custom": { script: "video-custom-oracle", arg: "root-url", hooks: FULL.filter((hook) => hook !== "ref-hooks-heavy"), out: `${src}/video_custom_oracle.json` },
  "music-media": { script: "music-media-oracle", arg: "root-url", hooks: FULL.filter((hook) => hook !== "ref-hooks-heavy"), out: `${src}/music_media_oracle.json` },
  "jina-foundation": { script: "jina-foundation-oracle", arg: "root-url", hooks: FULL.filter((hook) => hook !== "ref-hooks-heavy"), out: `${src}/jina_foundation_oracle.json` },
  "uc-video": { script: "uc-video-oracle", arg: "root-url", hooks: FULL.filter((hook) => hook !== "ref-hooks-heavy"), out: `${src}/uc_video_oracle.json` },
  "azure-ocr": { script: "azure-ocr-oracle", arg: "root-url", hooks: FULL.filter((hook) => hook !== "ref-hooks-heavy"), out: `${src}/azure_ocr_oracle.json` },
  "image-upscale": { script: "image-upscale-oracle", arg: "root-url", hooks: FULL.filter((hook) => hook !== "ref-hooks-heavy"), out: `${src}/image_upscale_oracle.json` },
  "image-edit-custom": { script: "image-edit-custom-oracle", arg: "root-url", hooks: FULL.filter((hook) => hook !== "ref-hooks-heavy"), out: `${src}/image_edit_custom_oracle.json` },
  "image-edit-fal": { script: "image-edit-fal-oracle", arg: "root-url", hooks: FULL.filter((hook) => hook !== "ref-hooks-heavy"), out: `${src}/image_edit_fal_oracle.json` },
  "transcription-providers": { script: "transcription-providers-oracle", arg: "root-url", hooks: FULL.filter((hook) => hook !== "ref-hooks-heavy"), out: `${src}/transcription_providers_oracle.json` },
  "speech-flows": { script: "speech-flows-oracle", arg: "root-url", hooks: FULL.filter((hook) => hook !== "ref-hooks-heavy"), out: `${src}/speech_flows_oracle.json` },
  "text-completion": { script: "text-completion-oracle", arg: "root-url", hooks: FULL, out: `${src}/text_completion_oracle.json` },
  "codebuddy": { script: "codebuddy-oracle", arg: "source:open-sse", hooks: [], out: `${src}/codebuddy_oracle.json` },
  "gemini-client": { script: "gemini-client-oracle", arg: "root-url", hooks: FULL, out: `${src}/gemini_client_oracle.json` },
  "messages-client": { script: "messages-client-oracle", arg: "root-url", hooks: FULL, out: `${src}/messages_client_translation_oracle.json` },
  "fallback-cooldown": { script: "af-cooldown", arg: "root-url", hooks: FULL, out: `${src}/fallback_cooldown_oracle.json` },
  // The matrix is large; only a subset is committed (see provider-failure).
  "failure-matrix": { script: "af-matrix", arg: "root-url", hooks: FULL, out: join(here, ".cache", "af-matrix.json"), internal: true },
};

function parseArguments(argv) {
  const options = { root: repo, names: [], all: false, list: false, out: null };
  for (let index = 0; index < argv.length; index += 1) {
    const value = argv[index];
    if (value === "--root") options.root = resolve(argv[++index]);
    else if (value === "--out") options.out = resolve(argv[++index]);
    else if (value === "--all") options.all = true;
    else if (value === "--list") options.list = true;
    else options.names.push(value);
  }
  return options;
}

function legacyArgument(spec, root, name) {
  const [kind, relative] = spec.arg.split(":");
  if (kind === "root-url") return pathToFileURL(root).href.replace(/\/$/, "");
  if (kind === "root-path") return root;
  if (kind === "module-url") return pathToFileURL(join(root, relative)).href;
  if (kind === "source") return join(root, relative);
  if (kind === "copy-url") {
    const copy = join(here, ".cache", `${name}-copy.ts`);
    mkdirSync(dirname(copy), { recursive: true });
    const made = spawnSync(process.execPath, [join(here, "make-copy.mjs"), join(root, relative), copy], { stdio: "inherit" });
    if (made.status !== 0) throw new Error("make-copy failed");
    return pathToFileURL(copy).href;
  }
  throw new Error(`unknown argument kind ${kind}`);
}

function run(name, root, outOverride) {
  const spec = ORACLES[name];
  if (!spec) throw new Error(`unknown oracle ${name}; try --list`);
  const out = outOverride ?? (spec.out.startsWith("/") || /^[A-Za-z]:/.test(spec.out) ? spec.out : join(repo, spec.out));
  mkdirSync(dirname(out), { recursive: true });
  const dataDir = join(here, ".cache", "legacy-data");
  mkdirSync(dataDir, { recursive: true });
  const flags = spec.hooks.flatMap((hook) => ["--import", pathToFileURL(join(here, "hooks", `${hook}.mjs`)).href]);
  const script = join(here, "oracles", `${spec.script}.mjs`);
  const result = spawnSync(process.execPath, [...flags, script, legacyArgument(spec, root, name), out], {
    cwd: here,
    stdio: ["ignore", "inherit", "inherit"],
    env: {
      ...process.env,
      LEGACY_ROOT: `${pathToFileURL(root).href.replace(/\/$/, "")}/`,
      // The legacy db layer opens a real SQLite store; never let it reach an installed app's.
      DATA_DIR: dataDir,
      RED_ROUTER_DATA_DIR: dataDir,
      TZ: "UTC",
      NODE_NO_WARNINGS: "1",
    },
  });
  if (result.status !== 0) throw new Error(`${name} failed (exit ${result.status})`);
  return out;
}

// The committed provider failure oracle is a subset of the failure matrix:
// status, body, provider and the ban, credit and resource-not-found decisions.
function providerFailureSubset(root) {
  const matrix = run("failure-matrix", root);
  const rows = JSON.parse(readFileSync(matrix, "utf8"));
  const statuses = [400, 401, 403, 404, 408, 410, 413, 422, 429, 500, 502, 503];
  const texts = ["account has been deactivated", "Your account has been suspended due to an unpaid invoice", "You exceeded your current quota", "insufficient credits", "Your credit balance is too low", "daily limit reached", "rate limit exceeded", "invalid request", "Conversation not found", "internal server error"];
  const providers = [null, "openai", "anthropic", "mistral", "codex", "claude", "github"];
  const subset = rows
    .filter((row) => statuses.includes(row.status) && texts.includes(row.text) && providers.includes(row.provider))
    .map((row) => [row.status, row.text, row.provider, row.out.creditsExhausted === true ? 1 : 0, row.out.permanent === true && row.out.reason === "auth_error" ? 1 : 0, row.out.shouldFallback === false && row.out.reason === "request_resource_not_found" ? 1 : 0]);
  const out = join(repo, `${src}/provider_failure_oracle.json`);
  writeFileSync(out, JSON.stringify(subset));
  console.log(`provider-failure: ${subset.length} rows`);
}

const options = parseArguments(process.argv.slice(2));
if (options.list) {
  for (const [name, spec] of Object.entries(ORACLES)) console.log(`${name.padEnd(28)} ${spec.internal ? "(intermediate)" : spec.out}`);
  console.log(`${"provider-failure".padEnd(28)} ${src}/provider_failure_oracle.json`);
  process.exit(0);
}
if (!existsSync(join(here, "legacy-deps", "node_modules"))) {
  console.error("legacy-deps/ is missing: see scripts/legacy-oracle/README.md for the one-time setup.");
  process.exit(1);
}
const names = options.all ? [...Object.keys(ORACLES).filter((name) => !ORACLES[name].internal), "provider-failure"] : options.names;
if (names.length === 0) {
  console.error("name an oracle, or use --list or --all");
  process.exit(1);
}
for (const name of names) {
  console.log(`== ${name}`);
  if (name === "provider-failure") providerFailureSubset(options.root);
  else console.log(`   -> ${run(name, options.root, names.length === 1 ? options.out : null)}`);
}
