import assert from "node:assert/strict";
import { test, type TestContext } from "node:test";
import { getAgentSkill, listAgentSkills } from "../../../rust-dashboard/api/agentSkills.ts";

const root = "/api/agent-skills";
const entry = {
  id: "red-router-chat",
  name: "Chat",
  description: "Chat guide",
  category: "external",
  area: "external",
};
const coverage = {
  api: { have: 23, total: 23 },
  cli: { have: 21, total: 21 },
  config: { have: 1, total: 1 },
};

function browser(t: TestContext, reply: (path: string, init: RequestInit) => Response) {
  const mock = {
    window: { location: { origin: "http://127.0.0.1:19091" } },
    document: { cookie: "redrouter_admin_csrf=test-token" },
    fetch: async (path: string, init: RequestInit) => reply(path, init),
  };
  for (const [name, value] of Object.entries(mock)) {
    const original = Object.getOwnPropertyDescriptor(globalThis, name);
    Object.defineProperty(globalThis, name, { configurable: true, writable: true, value });
    t.after(() => {
      if (original) Object.defineProperty(globalThis, name, original);
      else Reflect.deleteProperty(globalThis, name);
    });
  }
}

function markdown(body: string) {
  return new Response(body, { headers: { "Content-Type": "text/markdown; charset=utf-8" } });
}

test("agent skill previews only use authenticated local GETs and preserve the Markdown source", async (t) => {
  const paths: string[] = [];
  const { signal } = new AbortController();
  const source = "# Chat\n\n<img src='https://invalid.example/track'>\n";
  const raw = root + "/" + entry.id + "/raw";
  const metadata = { ...entry, rawUrl: "https://invalid.example/external.md" };
  browser(t, (path, init) => {
    paths.push(path);
    assert.equal(init.signal, signal);
    assert.equal(init.method ?? "GET", "GET");
    assert.equal(init.credentials, "same-origin");
    assert.equal(init.mode, "same-origin");
    assert.equal(init.redirect, "error");
    const headers = new Headers(init.headers);
    assert.equal(headers.get("x-red-router-csrf"), "test-token");
    assert.equal(headers.get("accept"), path === raw ? "text/markdown" : "application/json");
    if (path === root) return Response.json({ skills: [metadata], coverage });
    if (path === raw) return markdown(source);
    assert.equal(path, root + "/" + entry.id);
    return Response.json(metadata);
  });

  assert.deepEqual(await listAgentSkills(signal), { skills: [entry], coverage });
  assert.deepEqual(paths, [root]);
  assert.deepEqual(await getAgentSkill(entry.id, signal), { ...entry, markdown: source });
  assert.deepEqual(paths, [root, root + "/" + entry.id, raw]);
});

test("agent skills reject ambiguous IDs before any request", async (t) => {
  browser(t, () => assert.fail("unexpected request"));
  for (const id of ["../admin", "abc/raw", "%2e%2e", "a#b", "a?b", "coverage", "generate"]) {
    await assert.rejects(getAgentSkill(id), /Invalid agent skill ID/);
  }
});

test("agent skills reject malformed coverage, crossed documents and non-Markdown replies", async (t) => {
  let raw = markdown("wrong skill");
  browser(t, (path) => {
    if (path === root) {
      return Response.json({ skills: [entry], coverage: { ...coverage, api: { have: 9, total: 1 } } });
    }
    if (path.endsWith("/raw")) return raw;
    return Response.json({ ...entry, id: "another-skill" });
  });
  await assert.rejects(listAgentSkills(), /Invalid agent skill coverage/);
  await assert.rejects(getAgentSkill(entry.id), /Invalid agent skill document/);
  raw = new Response("<html>Redirect</html>", { headers: { "Content-Type": "text/html" } });
  await assert.rejects(getAgentSkill(entry.id), /Invalid skill document/);
});
