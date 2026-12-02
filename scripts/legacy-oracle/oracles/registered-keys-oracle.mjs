// Registered key request validation (the zod schemas of
// src/app/api/v1/registered-keys/route.ts and
// src/app/api/v1/providers/[provider]/limits/route.ts, reported through
// validateBody of src/shared/validation/helpers.ts), pinned for
// rust/red-routerd/src/registered_keys.rs.
//
// The routes import Next.js, so the schema declarations are evaluated from
// source with the real zod.
import { readFileSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const require = createRequire(join(here, "..", "legacy-deps", "package.json"));
const { z } = require("zod");
const root = process.argv[2];

function schema(relative, name) {
  const source = readFileSync(join(root, relative), "utf8").replace(/\r\n/g, "\n");
  const match = source.match(new RegExp(`const ${name} = (z\\.object\\(\\{[\\s\\S]*?\\n\\}\\));`));
  if (!match) throw new Error(`${name} not found in ${relative}`);
  return new Function("z", `return ${match[1]};`)(z);
}

// validateBody of src/shared/validation/helpers.ts.
function validate(target, body) {
  const result = target.safeParse(body);
  if (result.success) return { success: true, data: result.data };
  return {
    success: false,
    error: {
      message: "Invalid request",
      details: result.error.issues.map((e) => ({
        field: e.path.join("."),
        message: e.message,
        ...("keys" in e && e.keys ? { keys: e.keys } : {}),
      })),
    },
  };
}

const issue = schema("src/app/api/v1/registered-keys/route.ts", "issueKeySchema");
const limits = schema("src/app/api/v1/providers/[provider]/limits/route.ts", "limitsSchema");

const long = (n) => "x".repeat(n);
const issueBodies = [
  { name: "ci" },
  { name: "ci", provider: "openai", accountId: "acct-1", idempotencyKey: "abc", dailyBudget: 10, hourlyBudget: 1 },
  { name: "ci", extra: true },
  {},
  { name: "" },
  { name: long(120) },
  { name: long(121) },
  { name: "é".repeat(120) },
  { name: "😀".repeat(60) },
  { name: "😀".repeat(61) },
  { name: 5 },
  { name: null },
  { name: "ci", provider: long(80) },
  { name: "ci", provider: long(81) },
  { name: "ci", provider: null },
  { name: "ci", accountId: long(121) },
  { name: "ci", idempotencyKey: long(256) },
  { name: "ci", idempotencyKey: long(257) },
  { name: "ci", idempotencyKey: "" },
  { name: "ci", idempotencyKey: null },
  { name: "ci", expiresAt: "2030-01-01T00:00:00Z" },
  { name: "ci", expiresAt: "2030-01-01T00:00:00.123Z" },
  { name: "ci", expiresAt: "2030-01-01T00:00:00.123456789Z" },
  { name: "ci", expiresAt: "2030-01-01T00:00:00+02:00" },
  { name: "ci", expiresAt: "2030-01-01T00:00:00-0530" },
  { name: "ci", expiresAt: "2030-01-01T00:00:00+02" },
  { name: "ci", expiresAt: "2030-01-01T00:00Z" },
  { name: "ci", expiresAt: "2030-01-01T00:00:00" },
  { name: "ci", expiresAt: "2030-01-01" },
  { name: "ci", expiresAt: "2030-01-01 00:00:00Z" },
  { name: "ci", expiresAt: "2030-13-01T00:00:00Z" },
  { name: "ci", expiresAt: "2030-02-30T00:00:00Z" },
  { name: "ci", expiresAt: "2030-01-01T24:00:00Z" },
  { name: "ci", expiresAt: "2030-01-01T23:59:60Z" },
  { name: "ci", expiresAt: "2030-01-01t00:00:00z" },
  { name: "ci", expiresAt: "2030-01-01T00:00:00.Z" },
  { name: "ci", expiresAt: "+2030-01-01T00:00:00Z" },
  { name: "ci", expiresAt: 5 },
  { name: "ci", dailyBudget: 0 },
  { name: "ci", dailyBudget: -1 },
  { name: "ci", dailyBudget: 1.5 },
  { name: "ci", dailyBudget: -1.5 },
  { name: "ci", dailyBudget: 1e3 },
  { name: "ci", dailyBudget: 9007199254740991 },
  { name: "ci", dailyBudget: 9007199254740992 },
  { name: "ci", dailyBudget: 1e300 },
  { name: "ci", dailyBudget: "5" },
  { name: "ci", dailyBudget: null },
  { name: "ci", hourlyBudget: 0.5 },
  { name: "", provider: 3, dailyBudget: 0, hourlyBudget: "x", expiresAt: "bad" },
  [],
  "text",
  null,
  5,
];
const limitBodies = [
  {},
  { maxActiveKeys: 3, dailyIssueLimit: 10, hourlyIssueLimit: 2 },
  { maxActiveKeys: null, dailyIssueLimit: null, hourlyIssueLimit: null },
  { maxActiveKeys: 0 },
  { maxActiveKeys: -2 },
  { maxActiveKeys: 2.5 },
  { dailyIssueLimit: "3" },
  { hourlyIssueLimit: true },
  { hourlyIssueLimit: 9007199254740992 },
  { maxActiveKeys: 1, other: "x" },
  { maxActiveKeys: 0, dailyIssueLimit: 1.5, hourlyIssueLimit: "x" },
  [],
  null,
  "x",
];

const cases = {
  issue: issueBodies.map((body) => ({ body, result: validate(issue, body) })),
  limits: limitBodies.map((body) => ({ body, result: validate(limits, body) })),
};
writeFileSync(process.argv[3], `${JSON.stringify({ cases }, null, 1)}\n`);
