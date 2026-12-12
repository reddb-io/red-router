import { selectDashboardOption } from "./dashboard-select";
import { expect, test } from "@playwright/test";
import { randomUUID } from "node:crypto";
import { once } from "node:events";
import { readFile } from "node:fs/promises";
import { createServer } from "node:http";
import type { AddressInfo } from "node:net";

const ADMIN_KEY = process.env.RED_ROUTER_ADMIN_KEY || "red-router-e2e-admin-key-00000001";
const endpoint = "/v1/chat/completions";

function jsonl(...messages: string[]) {
  return (
    messages
      .map((content) =>
        JSON.stringify({
          custom_id: content,
          method: "POST",
          url: endpoint,
          body: { model: "gpt-3.5-turbo", messages: [{ role: "user", content }] },
        })
      )
      .join("\n") + "\n"
  );
}

test("the production workspace manages Files and Batches through the Rust API", async ({
  page,
}) => {
  const suffix = randomUUID().slice(0, 12);
  const key = `batch-workspace-client-${suffix}`;
  const foreignKey = `batch-workspace-foreign-${suffix}`;
  const admin = { authorization: `Bearer ${ADMIN_KEY}` };
  const auth = { authorization: `Bearer ${key}` };
  const calls: string[] = [];
  let release = () => {};
  const holding = new Promise<void>((resolve) => {
    release = resolve;
  });
  const upstream = createServer(async (req, res) => {
    if (req.method !== "POST" || req.url !== endpoint) {
      res.writeHead(404).end();
      return;
    }
    const buffers: Buffer[] = [];
    for await (const chunk of req) buffers.push(Buffer.from(chunk));
    const body = JSON.parse(Buffer.concat(buffers).toString());
    const content: string = body.messages[0].content;
    calls.push(content);
    if (content === "hold") await holding;
    const failed = content === "retry-me" && calls.filter((call) => call === content).length === 1;
    res.writeHead(failed ? 400 : 200, { "Content-Type": "application/json" });
    res.end(
      JSON.stringify(
        failed
          ? { error: { message: "Fixture failure" } }
          : {
              id: "chat-batch-fixture",
              object: "chat.completion",
              model: body.model,
              choices: [
                { index: 0, message: { role: "assistant", content }, finish_reason: "stop" },
              ],
              usage: { prompt_tokens: 3, completion_tokens: 2, total_tokens: 5 },
            }
      )
    );
  });
  upstream.listen(0, "127.0.0.1");
  await once(upstream, "listening");
  try {
    const address = upstream.address() as AddressInfo;
    const provider = await page.request.put(`/api/admin/providers/batch-${suffix}`, {
      headers: admin,
      data: {
        provider: "openai",
        upstream_url: `http://127.0.0.1:${address.port}${endpoint}`,
        api_key: "batch-fixture-upstream",
      },
    });
    expect(provider.ok(), await provider.text()).toBe(true);
    for (const [id, apiKey] of [
      ["owner", key],
      ["foreign", foreignKey],
    ]) {
      const created = await page.request.put(`/api/admin/client-keys/batch-${id}-${suffix}`, {
        headers: admin,
        data: {
          label: `Batch fixture ${id}`,
          api_key: apiKey,
          scopes: ["inference:chat"],
          allowed_endpoints: ["files", "batches", "chat"],
          allowed_provider_ids: [`batch-${suffix}`],
        },
      });
      expect(created.ok(), await created.text()).toBe(true);
    }

    await page.goto("/dashboard/batch/files");
    await page.getByLabel("Administrator key").fill(ADMIN_KEY);
    await page.getByRole("button", { name: "Sign in locally" }).click();
    await expect(page.getByRole("heading", { name: "Files", exact: true })).toBeVisible();
    await page.getByLabel("Client API key").fill(key);
    await page.getByRole("button", { name: "Connect", exact: true }).click();
    await expect(page.getByText("No files found.")).toBeVisible();

    const original = jsonl("once", "retry-me");
    const fileInput = page.getByLabel("File to upload");
    await fileInput.setInputFiles({
      name: "input.jsonl",
      mimeType: "application/jsonl",
      buffer: Buffer.from(original),
    });
    await page.getByRole("button", { name: "Upload", exact: true }).click();
    await expect(page.getByText("Uploaded input.jsonl.")).toBeVisible();
    const files = await page.request.get("/v1/files", { headers: auth });
    const [input] = (await files.json()).data;
    expect(input).toMatchObject({ filename: "input.jsonl", purpose: "batch" });
    expect(
      (
        await page.request.get(`/v1/files/${input.id}`, {
          headers: { authorization: `Bearer ${foreignKey}` },
        })
      ).status()
    ).toBe(404);
    await page.getByRole("button", { name: "Preview text" }).click();
    await expect(page.getByLabel("File preview")).toContainText('"custom_id":"once"');
    const inputDownload = page.waitForEvent("download");
    await page.getByRole("button", { name: "Download file" }).click();
    const downloadedInput = await inputDownload;
    expect(downloadedInput.suggestedFilename()).toBe("input.jsonl");
    expect(await readFile(await downloadedInput.path(), "utf8")).toBe(original);

    await page.getByRole("button", { name: "Use in batch" }).click();
    await expect(page).toHaveURL(/\/dashboard\/batch$/);
    await expect(page.getByLabel("Existing input file ID")).toHaveValue(input.id);
    await page.getByRole("button", { name: "Create batch" }).click();
    await expect(page.getByText("1 completed · 1 failed · 2 total")).toBeVisible();
    expect(calls).toEqual(["once", "retry-me"]);
    for (const [button, id] of [
      ["Download output", "once"],
      ["Download errors", "retry-me"],
    ]) {
      const download = page.waitForEvent("download");
      await page.getByRole("button", { name: button }).click();
      const body = await readFile(await (await download).path(), "utf8");
      expect(JSON.parse(body.trim())).toMatchObject({ custom_id: id });
    }
    await page.getByRole("button", { name: "Retry failed requests" }).click();
    await page.getByRole("alertdialog").getByRole("button", { name: "Confirm" }).click();
    await expect(page.getByText("1 completed · 0 failed · 1 total")).toBeVisible();
    expect(calls).toEqual(["once", "retry-me", "retry-me"]);

    const batches = await page.request.get("/v1/batches", { headers: auth });
    expect((await batches.json()).data).toHaveLength(2);
    await page.getByRole("button", { name: "Delete completed" }).click();
    await page.getByRole("alertdialog").getByRole("button", { name: "Confirm" }).click();
    await expect(page.getByText("No batches found.")).toBeVisible();
    expect((await page.request.get(`/v1/files/${input.id}`, { headers: auth })).status()).toBe(404);

    await page.getByLabel("Upload JSONL").setInputFiles({
      name: "cancel.jsonl",
      mimeType: "application/jsonl",
      buffer: Buffer.from(jsonl("hold", "not-run")),
    });
    await page.getByRole("button", { name: "Create batch" }).click();
    await expect.poll(() => calls).toContain("hold");
    await page.getByRole("button", { name: "Cancel batch" }).click();
    await page.getByRole("alertdialog").getByRole("button", { name: "Confirm" }).click();
    await expect(page.getByText("Cancellation requested.")).toBeVisible();
    release();
    await expect(page.getByRole("cell", { name: "cancelled", exact: true })).toBeVisible();
    expect(calls).not.toContain("not-run");

    // The workspace keeps the same client key across its two pages.
    const workspace = page.getByRole("navigation", { name: "Batch workspace" });
    await workspace.getByRole("link", { name: "Files", exact: true }).click();
    await expect(page.getByRole("heading", { name: "Files", exact: true })).toBeVisible();
    await fileInput.setInputFiles({
      name: "notes.txt",
      mimeType: "text/plain",
      buffer: Buffer.from("private fixture"),
    });
    await selectDashboardOption(page, "Purpose", "user_data");
    await page.getByRole("button", { name: "Upload", exact: true }).click();
    await expect(page.getByText("Uploaded notes.txt.")).toBeVisible();
    await page.getByRole("button", { name: "Delete file" }).click();
    await page.getByRole("alertdialog").getByRole("button", { name: "Confirm" }).click();
    await expect(page.getByText("Deleted notes.txt.")).toBeVisible();
    await page.reload();
    await expect(page.getByLabel("Client API key")).toHaveValue("");
  } finally {
    release();
    upstream.closeAllConnections();
    await new Promise<void>((resolve) => upstream.close(() => resolve()));
  }
});
