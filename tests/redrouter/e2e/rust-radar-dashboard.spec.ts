import { randomUUID } from "node:crypto";
import { expect, test } from "@playwright/test";
import type { LocalModel, ModelId } from "../../../rust-dashboard/api/radar";
import { selectDashboardOption } from "./dashboard-select";

const ADMIN_KEY = process.env.RED_ROUTER_ADMIN_KEY || "red-router-e2e-admin-key-00000001";
const flagsPath = "/api/settings/feature-flags";
const localPath = "/api/radar/local-model-state";
const key = "RADAR_ENABLED";

test("Radar stays offline while local model edits persist and reset through Rust", async ({
  page,
  request,
  baseURL,
}) => {
  // The default CI server starts with an empty DB. Local Playwright can reuse
  // an existing server. Enabling Radar there could resume an earlier opt-in,
  // which cannot be checked through the API while the feature is off.
  test.skip(
    !process.env.CI && process.env.RED_ROUTER_TEST_DISPOSABLE !== "1",
    "Use a fresh Rust Playwright server with RED_ROUTER_TEST_DISPOSABLE=1 and sync off."
  );
  if (!baseURL) throw new Error("Expected a local Playwright server");
  const server = new URL(baseURL);
  expect(["localhost", "127.0.0.1", "[::1]"]).toContain(server.hostname);
  const headers = { Authorization: "Bearer " + ADMIN_KEY };
  const get = async (path: string) => {
    const result = await request.get(path, { headers, maxRedirects: 0 });
    expect(result.ok(), path).toBe(true);
    return result.json();
  };
  const flag = async () => {
    const { flags } = await get(flagsPath);
    const item = flags.find((entry: { key: string }) => entry.key === key);
    return { source: item.source, value: item.effectiveValue };
  };
  const setFlag = async (value?: string) => {
    const result = await request.put(flagsPath, { headers, data: { key, value } });
    expect(result.ok(), flagsPath).toBe(true);
  };
  const states = async (): Promise<LocalModel[]> => (await get(localPath)).states;
  const button = (name: string) => page.getByRole("button", { name, exact: true });
  const tab = (name: string) => page.getByRole("tab", { name, exact: true });
  const blocked: string[] = [];
  const metadata = ["/api/radar/settings", "/api/radar/catalog", "/api/radar/status"];
  await page.route("**/*", async (route) => {
    const req = route.request();
    const url = new URL(req.url());
    // All view loads must use cache metadata only. Never let a regression
    // change the opt-in, submit a sync or implicitly refresh referrals.
    if (
      url.origin !== server.origin ||
      (url.pathname.startsWith("/api/radar/") &&
        url.pathname !== localPath &&
        (req.method() !== "GET" || !metadata.includes(url.pathname)))
    ) {
      blocked.push(url.origin === server.origin ? url.pathname : "external");
      return route.abort();
    }
    return route.continue();
  });

  await page.goto("/dashboard");
  await page.getByLabel("Administrator key").fill(ADMIN_KEY);
  await button("Sign in locally").click();
  await expect(page.getByRole("heading", { name: "Operations overview" })).toBeVisible();

  const original = await flag();
  const enabled = ["true", "1", "yes"].includes(original.value);
  if (enabled) expect((await get("/api/radar/settings")).optIn).toBe(false);
  const alias = "Radar E2E " + randomUUID();
  let edited: ModelId | undefined;
  try {
    if (enabled) await setFlag("false");
    await page.goto("/dashboard/radar");
    await expect(page.getByRole("heading", { name: "Radar", exact: true })).toBeVisible();
    await button("Enable Radar").click();
    await page.getByRole("alertdialog").getByRole("button", { name: "Confirm" }).click();
    await expect(button("Start syncing")).toBeEnabled();
    await expect(button("Sync all")).toBeDisabled();
    await expect(page.getByText("Sync paused", { exact: true })).toBeVisible();
    expect(await flag()).toEqual({ source: "db", value: "true" });

    const existing = await states();
    const { entries }: { entries: ModelId[] } = await get("/api/radar/catalog");
    const model = entries.find(
      (item) =>
        !existing.some((row) => row.provider === item.provider && row.modelId === item.modelId)
    );
    if (!model) throw new Error("Expected an unmodified model in the bundled catalog");
    const { provider, modelId } = model;
    const id = provider + "/" + modelId;
    const edit = button("Edit " + id);
    const search = page.getByRole("searchbox", { name: "Search models" });
    const dialog = page.getByRole("dialog", { name: "Edit model" });
    const row = page.getByRole("row").filter({ has: edit });
    await search.fill(id);
    await edit.click();
    await dialog.getByLabel("Display name").fill(alias);
    await selectDashboardOption(page, "Availability", "disabled");
    edited = { provider, modelId };
    await button("Save changes").click();
    await expect(page.getByText("Local settings saved.")).toBeVisible();
    await expect(button("Reload view")).toBeEnabled();
    await expect(row).toContainText("Pending sync");
    expect(await states()).toContainEqual(
      expect.objectContaining({
        ...edited,
        displayName: alias,
        enabled: false,
        tombstoned: false,
      })
    );

    await page.reload();
    await tab("Local edits").click();
    await search.fill(alias);
    await expect(row).toContainText(alias);
    await expect(row).toContainText("Disabled");
    await edit.click();
    await expect(dialog.getByLabel("Display name")).toHaveValue(alias);
    await button("Reset overrides").click();
    await expect(page.getByText("Name and availability overrides cleared.")).toBeVisible();
    await expect(button("Reload view")).toBeEnabled();
    await expect(edit).toHaveCount(0);
    expect(await states()).not.toContainEqual(expect.objectContaining({ ...edited }));
    edited = undefined;

    await tab("Feeds").click();
    for (const name of [
      "Sync catalog",
      "Sync intel",
      "Sync offers",
      "Load referrals",
      "View rankings",
      "View offers",
    ]) {
      await expect(button(name)).toBeDisabled();
    }
    // GET referrals can fetch on the server if opted in. Confirm opt-out
    // immediately beforehand and exercise the real empty-cache contracts.
    const status = await get("/api/radar/status");
    expect(status.settings.optIn).toBe(false);
    for (const kind of ["catalog", "referrals", "offers", "intel"]) {
      expect(status.feeds[kind].available, kind).toBe(false);
    }
    expect(await get("/api/radar/referrals")).toEqual({ fixed: [], campaigns: [], tier: null });
    expect(await get("/api/radar/offers")).toEqual({ offers: [], meta: null });
    expect(await get("/api/radar/intel")).toEqual({ intel: null, meta: null });
    expect(blocked).toEqual([]);
  } finally {
    try {
      // A failed assertion after a successful PATCH must not leave an edit.
      // Never delete another model's state or clear someone's newer rename.
      const model = edited;
      if (
        model &&
        (await states()).some(
          (row) =>
            row.provider === model.provider &&
            row.modelId === model.modelId &&
            row.displayName === alias
        )
      ) {
        const result = await request.delete(localPath, { headers, params: { ...model } });
        expect(result.ok(), localPath).toBe(true);
      }
    } finally {
      // Omission removes just this DB override, exposing the env/default again.
      await setFlag(original.source === "db" ? original.value : undefined);
      expect(await flag()).toEqual(original);
    }
  }
});
