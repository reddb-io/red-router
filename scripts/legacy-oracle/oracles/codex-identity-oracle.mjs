// Legacy open-sse/config/codexIdentity.ts (fingerprint convergence: stable
// UUIDs, installation/session/thread ids, identity headers, client_metadata,
// original identity headers) and codexTurnState.ts (the cross-account echo
// guard), evaluated from their sources. The codexClient.ts import becomes
// its normalizeCodexSessionId copy. Random parts of an identity (turn id and
// start time) are masked. argv[2] is the legacy open-sse/config directory,
// argv[3] the output file.
import { copyFileSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { pathToFileURL } from "node:url";

const dir = join(tmpdir(), "red-router-oracle", "codex-identity");
mkdirSync(dir, { recursive: true });
copyFileSync(join(process.argv[2], "codexTurnState.ts"), join(dir, "codexTurnState.ts"));
const source = readFileSync(join(process.argv[2], "codexIdentity.ts"), "utf8").replace(
  'import { normalizeCodexSessionId } from "./codexClient.ts";',
  [
    "const SAFE_CODEX_SESSION_ID_PATTERN = /^[A-Za-z0-9._:-]{1,200}$/;",
    "function normalizeCodexSessionId(value: unknown): string | null {",
    '  if (typeof value !== "string") return null;',
    "  const normalized = value.trim();",
    "  return SAFE_CODEX_SESSION_ID_PATTERN.test(normalized) ? normalized : null;",
    "}",
  ].join("\n")
);
if (source.includes("./codexClient.ts")) throw new Error("the codexClient import was not replaced");
writeFileSync(join(dir, "codexIdentity.ts"), source);
const identity = await import(pathToFileURL(join(dir, "codexIdentity.ts")).href);
const turnState = await import(pathToFileURL(join(dir, "codexTurnState.ts")).href);

const SEED = "5b0c3e9a-7d1f-4c2b-9e8a-1f2d3c4b5a69";
const datas = [
  {},
  { workspaceId: "ws-account-001" },
  { workspaceId: "ws-account-001", codexFingerprintSeed: SEED },
  { workspaceId: "ws-account-001", codexInstallationId: "0f8fad5b-d9cb-469f-a165-70867728950e" },
  { codexInstallationId: "not-a-uuid", codexFingerprintSeed: "also-not" },
  { codexFingerprintMode: "off" },
  { codexFingerprintMode: "DEVICE", workspaceId: "ws" },
  { codex_fingerprint_mode: "full" },
  { codexFingerprintMode: "bogus" },
  { codexFingerprintSeed: SEED.toUpperCase() },
];
const accountKeys = [null, "conn-abc"];
const sessions = [null, "client-session-1"];

const uuids = ["", "seed", "omniroute:codex-session-id:v1:conn-abc"].map((seed) => [seed, identity.deriveStableUUIDv4(seed)]);
const derivations = [];
for (const data of datas) {
  for (const accountKey of accountKeys) {
    for (const session of sessions) {
      const mask = (value) => (value ? { ...value, turnId: value.turnId ? "<uuid>" : "", turnStartedAtUnixMs: 0 } : null);
      derivations.push({
        data,
        accountKey,
        session,
        mode: identity.getCodexFingerprintMode(data, true),
        installationId: identity.getCodexInstallationId(data, accountKey),
        sessionId: identity.getCodexConvergedSessionId(data, accountKey),
        threadId: identity.getCodexConvergedThreadId(session, data, accountKey),
        identity: mask(identity.createCodexClientIdentity(session, data, { accountKey })),
      });
    }
  }
}

const fixed = (mode) => ({
  mode,
  installationId: "11111111-1111-4111-8111-111111111111",
  sessionId: "22222222-2222-4222-8222-222222222222",
  threadId: mode === "full" ? "22222222-2222-4222-8222-222222222222" : "33333333-3333-4333-8333-333333333333",
  turnId: "44444444-4444-4444-8444-444444444444",
  windowId: "33333333-3333-4333-8333-333333333333:0",
  turnStartedAtUnixMs: 1700000000000,
});
const headerCases = [];
for (const mode of ["device", "session", "full"]) {
  for (const initial of [{}, { "x-codex-turn-metadata": '{"keep":1,"session_id":"old"}' }, { "x-codex-turn-metadata": "not json" }]) {
    const headers = { ...initial };
    identity.applyCodexClientIdentityHeaders(headers, fixed(mode));
    headerCases.push({ mode, initial, headers });
  }
}
const metadataCases = [];
for (const mode of ["device", "session"]) {
  for (const body of [
    {},
    { client_metadata: { other: "x" } },
    { client_metadata: { "x-codex-turn-metadata": '{"thread_source":"cli","turn_id":"old"}' } },
    { client_metadata: { "x-codex-turn-metadata": { not: "a string" } } },
    { client_metadata: ["array"] },
  ]) {
    const next = structuredClone(body);
    identity.applyCodexClientMetadata(next, fixed(mode));
    metadataCases.push({ mode, body, result: next });
  }
}

const clientHeaders = {
  "Session-Id": "client-session-1",
  "thread-id": "client-thread",
  "x-codex-installation-id": "client-install",
  "x-codex-turn-metadata": '{"a":1}',
  "x-unrelated": "drop",
  "x-client-request-id": "  ",
};
const originalCases = [
  [{ accessToken: "t", providerSpecificData: { codexFingerprintMode: "off" } }, clientHeaders],
  [{ accessToken: "t", providerSpecificData: {} }, clientHeaders],
  [{ accessToken: "t", providerSpecificData: { codexFingerprintMode: "off" }, requestEndpointPath: "/v1/responses/compact" }, clientHeaders],
  [{ providerSpecificData: { codexFingerprintMode: "off" } }, clientHeaders],
  [{ accessToken: "t", providerSpecificData: { codexFingerprintMode: "off" } }, { "x-unrelated": "drop" }],
].map(([credentials, headers]) => [credentials, headers, identity.resolveCodexOriginalIdentityHeaders({ credentials, clientHeaders: headers })]);

const clientSessions = [
  {},
  { "session-id": " abc " },
  { session_id: "def" },
  { "session-id": "bad value!", session_id: "fallback" },
].map((headers) => [headers, identity.getCodexClientSessionId(headers)]);

// The turn-state guard: [action, session, account, at ms] steps.
turnState.__resetCodexTurnStateOriginsForTesting();
const guard = [
  ["check", "s1", "a", 0],
  ["note", "s1", "a", 0],
  ["check", "s1", "a", 1000],
  ["check", "s1", "b", 1000],
  ["check", " s1 ", " b ", 1000],
  ["check", "s2", "b", 1000],
  ["note", "s1", "b", 2000],
  ["check", "s1", "a", 3000],
  ["check", "s1", "b", 3000],
  ["check", "s1", "a", 2000 + 2 * 60 * 60 * 1000],
  ["check", "s1", "a", 2000 + 2 * 60 * 60 * 1000 - 1],
  ["note", "", "a", 0],
  ["note", "s3", "  ", 0],
  ["check", "s3", "a", 0],
].map(([action, session, account, at]) =>
  action === "note"
    ? [action, session, account, at, turnState.noteCodexTurnStateProvenance(session, account, at) ?? null]
    : [action, session, account, at, turnState.isCrossAccountCodexTurnState(session, account, at)]
);

writeFileSync(
  process.argv[3],
  JSON.stringify({ uuids, derivations, headerCases, metadataCases, originalCases, clientSessions, guard })
);
console.log("ok", derivations.length, headerCases.length, metadataCases.length, originalCases.length, guard.length);
