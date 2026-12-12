import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";

function json(path: string) {
  return JSON.parse(readFileSync(new URL("../../../" + path, import.meta.url), "utf8"));
}

test("the packaged catalog covers the recorded Rust client methods without CORS or 405 handlers", () => {
  const { rustRoutes } = json("config/upstream/legacy-rust-parity.json");
  const { operations } = json("rust/red-routerd/src/api_catalog.json");
  const examples = json("rust/red-routerd/src/api_catalog_oracle.json");
  const expected: string[] = [];
  for (const { path, methods } of rustRoutes) {
    if (!path.startsWith("/v1/")) continue;
    for (const method of methods) {
      if (method === "OPTIONS" || (path === "/v1/mcp" && method !== "POST")) continue;
      expected.push(method + " " + path.replace("{*model}", "{model}"));
    }
  }
  const ids: string[] = [];
  const samples: string[] = [];
  for (const row of operations) {
    const id = row.method + " " + row.path;
    assert.equal(row.internal, false, id);
    assert.doesNotMatch(
      row.description,
      /REQUIRE_API_KEY|LIVE_WS_PORT|open-sse|X-OmniRoute-\*/,
      id
    );
    assert.ok(
      Array.isArray(row.tags) && Array.isArray(row.parameters) && Array.isArray(row.responses),
      id
    );
    ids.push(id);
    if (row.body) samples.push(id);
  }
  assert.deepEqual(ids.sort(), expected.sort());
  assert.deepEqual(samples.sort(), Object.keys(examples).sort());
  assert.equal(new Set(ids).size, ids.length);
});
