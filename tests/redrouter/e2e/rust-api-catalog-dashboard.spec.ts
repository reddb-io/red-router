import { expect, test } from "@playwright/test";
import { randomUUID } from "node:crypto";
import { once } from "node:events";
import { createServer } from "node:http";
import type { AddressInfo } from "node:net";

const adminKey = process.env.RED_ROUTER_ADMIN_KEY || "red-router-e2e-admin-key-00000001";

test("a catalog template creates a real local request with a shareable route trace", async ({
  page,
}) => {
  const spec = "/api/openapi/spec";
  expect((await page.request.get(spec)).status()).toBe(401);
  await page.goto("/dashboard/api-endpoints");
  await page.getByLabel("Administrator key").fill(adminKey);
  await page.getByRole("button", { name: "Sign in locally" }).click();
  const search = page.getByLabel("Search endpoints");
  await search.fill("no-such-operation");
  await expect(page.getByText("No matching endpoints.")).toBeVisible();
  await search.fill("/v1/responses");
  await page.getByRole("button", { name: "POST /v1/responses", exact: true }).click();
  await expect(page.locator("pre")).toContainText('"input": "Hello"');
  await search.fill("/v1/chat/completions");
  await page.getByRole("button", { name: "POST /v1/chat/completions", exact: true }).click();
  await expect(page.locator("pre")).toContainText('"role": "user"');
  const template = JSON.parse(await page.locator("pre").innerText());
  expect(template.model).toBe("<model-id>");
  await page.setViewportSize({ width: 390, height: 820 });
  await expect
    .poll(() => page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth))
    .toBe(true);
  await page.setViewportSize({ width: 1366, height: 900 });
  const headers = { authorization: "Bearer " + adminKey };
  const id = "trace-" + randomUUID().slice(0, 12);
  const key = "catalog-fixture-client-" + randomUUID();
  const provider = "/api/admin/providers/" + id;
  const client = "/api/admin/client-keys/" + id;
  const upstream = createServer((req, res) => {
    req.resume();
    res.writeHead(200, { "Content-Type": "application/json" });
    res.end(
      JSON.stringify({
        id: "chat-fixture",
        object: "chat.completion",
        model: "gpt-3.5-turbo",
        choices: [
          {
            index: 0,
            message: { role: "assistant", content: "Local reply" },
            finish_reason: "stop",
          },
        ],
        usage: { prompt_tokens: 2, completion_tokens: 2, total_tokens: 4 },
      })
    );
  });
  upstream.listen(0, "127.0.0.1");
  await once(upstream, "listening");
  try {
    const port = (upstream.address() as AddressInfo).port;
    const path = "/v1/chat/completions";
    expect(
      (
        await page.request.put(provider, {
          headers,
          data: {
            provider: "openai",
            upstream_url: "http://127.0.0.1:" + port + path,
            api_key: "local-fixture",
          },
        })
      ).ok()
    ).toBe(true);
    expect(
      (
        await page.request.put(client, {
          headers,
          data: {
            label: "Catalog test",
            api_key: key,
            scopes: ["inference:chat"],
            allowed_provider_ids: [id],
          },
        })
      ).ok()
    ).toBe(true);
    const reply = await page.request.post(path, {
      headers: { authorization: "Bearer " + key },
      data: { ...template, model: "gpt-3.5-turbo" },
    });
    expect(reply.status()).toBe(200);
    expect((await reply.json()).choices[0].message.content).toBe("Local reply");
    const log = "/api/admin/request-log?limit=50";
    const attempt = async () => {
      const data = await (await page.request.get(log, { headers })).json();
      return data.requests.find((entry: { provider_id: string }) => entry.provider_id === id);
    };
    await expect.poll(attempt).toBeTruthy();
    const row = await attempt();
    await page.goto("/dashboard/analytics/route-trace");
    await page.getByLabel("Request ID", { exact: true }).fill(row.request_id);
    await page.getByRole("button", { name: "Filter", exact: true }).click();
    await page
      .getByRole("row")
      .filter({ hasText: row.request_id })
      .getByRole("button", { name: "Trace", exact: true })
      .click();
    await expect(page).toHaveURL((url) => url.searchParams.get("id") === row.id);
    const trace = page.getByRole("region", { name: "Route explanation" });
    await expect(trace).toContainText("direct route");
    await page.reload();
    await expect(trace).toContainText("direct route");
    await trace.getByRole("button", { name: "Close" }).click();
    await expect(trace).toHaveCount(0);
    await expect(page).toHaveURL((url) => !url.searchParams.has("id"));
  } finally {
    upstream.closeAllConnections();
    await new Promise<void>((resolve) => upstream.close(() => resolve()));
    await page.request.delete(client, { headers });
    await page.request.delete(provider, { headers });
  }
});
