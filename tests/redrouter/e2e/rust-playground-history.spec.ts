import { expect, test } from "@playwright/test";
import { randomUUID } from "node:crypto";
import { once } from "node:events";
import { createServer } from "node:http";
import type { AddressInfo } from "node:net";

const ADMIN_KEY = process.env.RED_ROUTER_ADMIN_KEY || "red-router-e2e-admin-key-00000001";
const endpoint = "/v1/chat/completions";
const historyApi = "/api/admin/playground/sessions";

test("the Playground shares durable conversation history with the Rust API", async ({ page }) => {
  const id = randomUUID().slice(0, 12);
  const key = `playground-browser-client-${id}`;
  const title = `Browser history ${id}`;
  const importedTitle = `Imported browser chat ${id}`;
  const requests: { role: string; content: string }[][] = [];
  const upstream = createServer(async (req, res) => {
    if (req.method !== "POST" || req.url !== endpoint) {
      res.writeHead(404).end();
      return;
    }
    const chunks: Buffer[] = [];
    for await (const chunk of req) chunks.push(Buffer.from(chunk));
    const body = JSON.parse(Buffer.concat(chunks).toString());
    requests.push(body.messages);
    const content = body.messages.at(-1)?.content;
    const fail = content === "Force an error";
    res.writeHead(fail ? 400 : 200, { "Content-Type": "application/json" });
    res.end(
      JSON.stringify(
        fail
          ? { error: { message: "Fixture refused" } }
          : {
              id: "chat-playground",
              object: "chat.completion",
              model: body.model,
              choices: [
                {
                  index: 0,
                  message: { role: "assistant", content: `Reply to ${content}` },
                  finish_reason: "stop",
                },
              ],
              usage: { prompt_tokens: 2, completion_tokens: 2, total_tokens: 4 },
            }
      )
    );
  });
  upstream.listen(0, "127.0.0.1");
  await once(upstream, "listening");
  try {
    const address = upstream.address() as AddressInfo;
    const headers = { authorization: `Bearer ${ADMIN_KEY}` };
    const providerId = `playground-${id}`;
    const createdProvider = await page.request.put(`/api/admin/providers/${providerId}`, {
      headers,
      data: {
        provider: "openai",
        upstream_url: `http://127.0.0.1:${address.port}${endpoint}`,
        api_key: "playground-fixture-key",
      },
    });
    expect(createdProvider.ok(), await createdProvider.text()).toBe(true);
    const createdKey = await page.request.put(`/api/admin/client-keys/${providerId}`, {
      headers,
      data: {
        label: "Playground history fixture",
        api_key: key,
        scopes: ["inference:chat"],
        allowed_provider_ids: [providerId],
      },
    });
    expect(createdKey.ok(), await createdKey.text()).toBe(true);
    await page.addInitScript(
      ({ id, title }) => {
        const storageKey = "redrouter.rust.playground.sessions";
        if (!localStorage.getItem(storageKey)) {
          localStorage.setItem(
            storageKey,
            JSON.stringify([
              {
                id,
                title,
                model: "gpt-3.5-turbo",
                createdAt: 1,
                updatedAt: 2,
                messages: [{ role: "user", content: "Only in the browser before import" }],
              },
            ])
          );
        }
      },
      { id: `legacy-${id}`, title: importedTitle }
    );

    await page.goto("/dashboard/playground");
    await page.getByLabel("Administrator key").fill(ADMIN_KEY);
    await page.getByRole("button", { name: "Sign in locally" }).click();
    await expect(page.getByRole("heading", { name: "Playground", exact: true })).toBeVisible();
    expect((await page.request.get(`${historyApi}/legacy-${id}`, { headers })).status()).toBe(404);
    await page.getByRole("button", { name: "Import browser history" }).click();
    await page.getByRole("alertdialog").getByRole("button", { name: "Confirm" }).click();
    await expect(page.getByRole("button", { name: importedTitle, exact: true })).toBeVisible();
    const imported = await page.request.get(`${historyApi}/legacy-${id}`, { headers });
    expect(await imported.json()).toMatchObject({ title: importedTitle });

    await page.getByLabel("API key", { exact: true }).fill(key);
    await page.getByLabel("Model or combo").fill("gpt-3.5-turbo");
    await page.getByLabel("Stream responses").uncheck();
    await page.getByLabel("Message", { exact: true }).fill(title);
    await page.getByRole("button", { name: "Send", exact: true }).click();
    await expect(page.getByRole("button", { name: title, exact: true })).toBeVisible();
    const list = await page.request.get(historyApi, { headers });
    const item = (await list.json()).data.find(
      (conversation: { title: string }) => conversation.title === title
    );
    expect(item).toBeTruthy();
    expect(item.messages).toBeUndefined();
    const stored = await page.request.get(`${historyApi}/${item.id}`, { headers });
    expect(await stored.json()).toMatchObject({
      messages: [
        { role: "user", content: title },
        { role: "assistant", content: `Reply to ${title}` },
      ],
    });

    await page.reload();
    await expect(page.getByLabel("API key", { exact: true })).toHaveValue("");
    await page.getByRole("button", { name: title, exact: true }).click();
    await expect(page.getByText(`Reply to ${title}`, { exact: true })).toBeVisible();
    await page.getByLabel("API key", { exact: true }).fill(key);
    await page.getByLabel("Stream responses").uncheck();
    await page.getByLabel("Message", { exact: true }).fill("Follow-up");
    const updated = page.waitForResponse(
      (response) =>
        response.url().endsWith(`${historyApi}/${item.id}`) && response.request().method() === "PUT"
    );
    await page.getByRole("button", { name: "Send", exact: true }).click();
    const persisted = await updated;
    expect(persisted.ok()).toBe(true);
    expect((await persisted.json()).messages).toHaveLength(4);
    expect(requests.at(-1)).toHaveLength(3);
    await expect(page.getByText("Reply to Follow-up", { exact: true })).toBeVisible();

    await page.getByLabel("Message", { exact: true }).fill("Force an error");
    await page.getByRole("button", { name: "Send", exact: true }).click();
    await expect(page.getByRole("alert").filter({ hasText: "Fixture refused" })).toBeVisible();
    const afterError = await page.request.get(`${historyApi}/${item.id}`, { headers });
    expect((await afterError.json()).messages).toHaveLength(4);
    expect(
      await page.evaluate(() => JSON.stringify({ ...localStorage, ...sessionStorage }))
    ).not.toContain(key);

    await page.getByRole("button", { name: `Delete conversation ${title}` }).click();
    await page.getByRole("alertdialog").getByRole("button", { name: "Confirm" }).click();
    await expect(page.getByRole("button", { name: title, exact: true })).toHaveCount(0);
    expect((await page.request.get(`${historyApi}/${item.id}`, { headers })).status()).toBe(404);
  } finally {
    upstream.closeAllConnections();
    await new Promise<void>((resolve) => upstream.close(() => resolve()));
  }
});
