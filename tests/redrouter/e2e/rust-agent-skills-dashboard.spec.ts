import { readFile } from "node:fs/promises";
import { expect, test, type Page } from "@playwright/test";
import { selectDashboardOption } from "./dashboard-select";

const ADMIN_KEY = process.env.RED_ROUTER_ADMIN_KEY || "red-router-e2e-admin-key-00000001";

test.use({ serviceWorkers: "block" });

async function previewAndDownload(page: Page, id: string, category: string) {
  const path = "/api/agent-skills/" + id;
  const metadata = page.waitForResponse((res) => new URL(res.url()).pathname === path);
  const raw = page.waitForResponse((res) => new URL(res.url()).pathname === path + "/raw");
  await page.getByTestId("skill-card-" + id).click();

  const [detail, document] = await Promise.all([metadata, raw]);
  expect(detail.status()).toBe(200);
  expect(await detail.json()).toMatchObject({ id, category });
  expect(document.status()).toBe(200);
  expect(document.headers()["content-type"]).toMatch(/^text\/markdown\b/);
  const source = await document.text();
  expect(source).toContain("name: " + id);

  const dialog = page.getByRole("dialog").and(page.getByTestId("skill-preview-pane"));
  const preview = dialog.getByTestId("skill-markdown");
  await expect(preview).toHaveJSProperty("readOnly", true);
  await expect(preview).toHaveValue(source.replace(/\r\n?/g, "\n"));
  await expect(dialog.getByRole("button", { name: "Copy Markdown" })).toBeEnabled();
  const pending = page.waitForEvent("download");
  await dialog.getByRole("button", { name: "Download Markdown" }).click();
  const download = await pending;
  expect(download.suggestedFilename()).toBe(id + ".md");
  expect(await readFile(await download.path(), "utf8")).toBe(source);
  await dialog.getByRole("button", { name: "Close preview" }).click();
  await expect(dialog).toHaveCount(0);
}

test("the Rust SPA filters and downloads bundled agent skills without browser egress", async ({
  page,
  context,
  baseURL,
}) => {
  const local = new URL(baseURL!);
  expect(["localhost", "127.0.0.1", "[::1]"]).toContain(local.hostname);
  const blocked: string[] = [];
  const calls: string[] = [];
  await context.route("**/*", (route) => {
    const request = route.request();
    const url = new URL(request.url());
    if (url.origin !== local.origin) {
      blocked.push(url.origin);
      return route.abort();
    }
    if (url.pathname.startsWith("/api/agent-skills")) {
      calls.push(request.method() + " " + url.pathname);
    }
    return route.continue();
  });
  await context.routeWebSocket("**/*", (socket) => {
    const url = new URL(socket.url());
    if (url.host === local.host) {
      socket.connectToServer();
      return;
    }
    blocked.push(url.origin);
    return socket.close();
  });

  await page.goto("/dashboard");
  await page.getByLabel("Administrator key").fill(ADMIN_KEY);
  await page.getByRole("button", { name: "Sign in locally" }).click();
  await expect(page.getByRole("heading", { name: "Operations overview" })).toBeVisible();
  const config = await page.request.get("/api/auth/config");
  expect(await config.json()).toMatchObject({ backend: "rust", control_plane_enabled: true });

  await page.getByRole("button", { name: "Tools", exact: true }).click();
  await page.getByRole("link", { name: "Agent skills", exact: true }).click();
  await expect(page).toHaveURL(/\/dashboard\/agent-skills$/);
  await expect(page.getByTestId("coverage-bar").getByRole("meter")).toHaveCount(3);
  const search = page.getByRole("searchbox", { name: "Search agent skills" });
  const entries = page.locator('[data-testid^="skill-card-"]');
  await page.getByTestId("filter-api").click();
  await expect(page.getByTestId("skill-card-ponytail")).toHaveCount(0);
  await selectDashboardOption(page, "Area", "auth");
  await expect(entries).toHaveCount(1);
  await search.fill("no matching skill");
  await expect(page.getByText("No skills match these filters.")).toBeVisible();
  await search.fill("RED-ROUTER-AUTH");
  await expect(page.getByTestId("skill-card-red-router-auth")).toBeVisible();
  expect(calls).toContain("GET /api/agent-skills");
  expect(calls.every((call) => call === "GET /api/agent-skills")).toBe(true);
  await previewAndDownload(page, "red-router-auth", "api");

  await search.clear();
  await page.getByTestId("filter-external").click();
  await expect(page.getByTestId("skill-card-red-router-auth")).toHaveCount(0);
  await search.fill("ponytail");
  await expect(entries).toHaveCount(1);
  await previewAndDownload(page, "ponytail", "external");

  expect(calls.filter((call) => call !== "GET /api/agent-skills").sort()).toEqual([
    "GET /api/agent-skills/ponytail",
    "GET /api/agent-skills/ponytail/raw",
    "GET /api/agent-skills/red-router-auth",
    "GET /api/agent-skills/red-router-auth/raw",
  ]);
  expect(blocked).toEqual([]);
});
