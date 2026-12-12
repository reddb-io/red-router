import { randomUUID } from "node:crypto";
import { expect, test } from "@playwright/test";
import { selectDashboardOption } from "./dashboard-select";

const ADMIN_KEY = process.env.RED_ROUTER_ADMIN_KEY || "red-router-e2e-admin-key-00000001";
const settingsPath = "/api/admin/global-settings";
const flagsPath = "/api/settings/feature-flags";
const namesKey = "MODEL_CATALOG_INCLUDE_NAMES";
const prefixKey = "MODELS_CATALOG_PREFIX_MODE";

test("feature flags, catalog visibility and Claude Code overrides persist through Rust", async ({
  page,
  request,
}) => {
  const headers = { Authorization: `Bearer ${ADMIN_KEY}` };
  const provider = `flags-e2e-${randomUUID()}`;
  const aliasesPath = `/api/providers/${provider}/cc-alias`;
  const model = "vendor/family/model";
  const get = async (path: string) => {
    const result = await request.get(path, { headers });
    expect(result.ok(), path).toBe(true);
    return result.json();
  };
  const settings = async () => (await get(settingsPath)).global_settings;
  const saved = async (path: string, action: () => Promise<void>) => {
    const [response] = await Promise.all([
      page.waitForResponse(
        (r) => r.request().method() === "PUT" && new URL(r.url()).pathname === path
      ),
      action(),
    ]);
    expect(response.ok(), path).toBe(true);
    await expect(page.getByRole("button", { name: "Refresh", exact: true })).toBeEnabled();
  };

  await page.goto("/dashboard");
  await page.getByLabel("Administrator key").fill(ADMIN_KEY);
  await page.getByRole("button", { name: "Sign in locally" }).click();
  await expect(page.getByRole("heading", { name: "Operations overview" })).toBeVisible();
  await page.getByRole("button", { name: "System", exact: true }).click();
  await page.getByRole("link", { name: "Feature flags", exact: true }).click();
  await expect(page.getByRole("heading", { name: "Feature flags", exact: true })).toBeVisible();

  const original = await settings();
  const blocked: string[] = original.blocked_providers ?? [];
  const expectedBlocked = [...blocked, provider].sort();
  const names = page.getByRole("checkbox", { name: "Model Catalog Names", exact: true });
  const prefix = page.locator("#flag-MODELS_CATALOG_PREFIX_MODE");
  const catalog = page.getByRole("tab", { name: "Catalog", exact: true });
  const discovery = page.getByRole("tab", { name: "Claude Code", exact: true });
  const providers = page.getByRole("textbox", { name: "Blocked providers", exact: true });
  const providerChoice = page.locator("#cc-provider-override");
  const modelChoice = page.getByRole("button", { name: `Off, Override for ${model}`, exact: true });
  const switches = [
    ["hide_paid_models", "Hide paid models"],
    ["hide_auto_combos", "Hide automatic combos"],
  ] as const;
  await expect(names).toBeVisible();
  const showNames = !(await names.isChecked());
  const prefixMode = (await prefix.inputValue()) === "canonical" ? "alias" : "canonical";

  // Register each inverse before clicking, including when a browser assertion
  // fails after Rust committed. Never clear unrelated flags or provider rules.
  const restore: Array<{ path: string; data: unknown }> = [];
  try {
    await test.step("change a boolean and an enum, and check their stored overrides", async () => {
      restore.push({
        path: flagsPath,
        data: { key: namesKey, value: original.feature_flags?.[namesKey] },
      });
      await saved(flagsPath, () => names.click());
      await expect(names).toBeChecked({ checked: showNames });
      await expect(page.locator("[data-card]").filter({ has: names })).toContainText("Database");

      restore.push({
        path: flagsPath,
        data: { key: prefixKey, value: original.feature_flags?.[prefixKey] },
      });
      await saved(flagsPath, () =>
        selectDashboardOption(page, "Models Catalog Prefix Mode", prefixMode)
      );
      await expect(prefix).toHaveValue(prefixMode);
      expect((await settings()).feature_flags).toMatchObject({
        [namesKey]: String(showNames),
        [prefixKey]: prefixMode,
      });
    });

    await test.step("update catalog filters and normalize duplicate provider IDs", async () => {
      await catalog.click();
      for (const [key, label] of switches) {
        const checkbox = page.getByRole("checkbox", { name: label, exact: true });
        const path = `${settingsPath}/${key}`;
        restore.push({ path, data: original[key] ?? false });
        await saved(path, () => checkbox.click());
        await expect(checkbox).toBeChecked({ checked: !original[key] });
      }
      await providers.fill([...blocked, provider, provider].join("\n"));
      const path = `${settingsPath}/blocked_providers`;
      restore.push({ path, data: blocked });
      await saved(path, () => page.getByRole("button", { name: "Save blocked providers" }).click());
      await expect(providers).toHaveValue(expectedBlocked.join("\n"));
      expect((await settings()).blocked_providers).toEqual(expectedBlocked);
    });

    await test.step("read real discovery counters and override a nested model", async () => {
      await discovery.click();
      await expect(page.getByRole("heading", { name: "Discovery metrics" })).toBeVisible();
      const stats = await get("/api/settings/cc-discovery-metrics");
      const metrics = page.locator("[data-card]").filter({ hasText: "Discovery metrics" });
      const counters = await metrics.locator("dd").allTextContents();
      expect(counters.map((text) => text.replace(/\D/g, ""))).toEqual([
        String(stats.discoveryHits),
        String(stats.aliasRequests),
      ]);
      await page.getByLabel("Provider ID", { exact: true }).fill(provider);
      await page.getByRole("button", { name: "Load provider" }).click();
      await expect(providerChoice).toHaveValue("inherit");
      restore.push({ path: aliasesPath, data: { scope: "provider", value: null } });
      await saved(aliasesPath, () => selectDashboardOption(page, "Provider override", "on"));
      await expect(providerChoice).toHaveValue("on");
      await page.getByLabel("Model ID", { exact: true }).fill(model);
      await selectDashboardOption(page, "New model override", "off");
      restore.push({ path: aliasesPath, data: { scope: "model", modelId: model, value: null } });
      await saved(aliasesPath, () => page.getByRole("button", { name: "Add override" }).click());
      await expect(modelChoice).toBeVisible();
      expect(await get(aliasesPath)).toEqual({ provider: "on", models: { [model]: "off" } });
    });

    await test.step("reload, then restore one flag and both levels of alias inheritance", async () => {
      await page.reload();
      await expect(names).toBeChecked({ checked: showNames });
      await expect(prefix).toHaveValue(prefixMode);
      const reset = page.getByRole("button", { name: "Reset Model Catalog Names" });
      await saved(flagsPath, () => reset.click());
      await expect(reset).toBeDisabled();
      expect((await settings()).feature_flags?.[namesKey]).toBeUndefined();
      await catalog.click();
      await expect(providers).toHaveValue(expectedBlocked.join("\n"));
      for (const [key, label] of switches) {
        await expect(page.getByRole("checkbox", { name: label, exact: true })).toBeChecked({
          checked: !original[key],
        });
      }
      await discovery.click();
      await page.getByRole("button", { name: provider, exact: true }).click();
      await expect(providerChoice).toHaveValue("on");
      await expect(modelChoice).toBeVisible();
      await saved(aliasesPath, () =>
        selectDashboardOption(page, `Override for ${model}`, "inherit")
      );
      await expect(modelChoice).toHaveCount(0);
      await saved(aliasesPath, () => selectDashboardOption(page, "Provider override", "inherit"));
      await expect(providerChoice).toHaveValue("inherit");
      expect(await get(aliasesPath)).toEqual({ provider: null, models: {} });
    });
  } finally {
    const failures: string[] = [];
    for (const { path, data } of restore.reverse()) {
      const result = await request
        .put(path, {
          headers: { ...headers, "Content-Type": "application/json" },
          data: JSON.stringify(data),
        })
        .catch(() => null);
      if (!result?.ok()) failures.push(path);
    }
    expect(failures, "Restore every modified setting").toEqual([]);
    const restored = await settings();
    for (const key of [namesKey, prefixKey]) {
      expect(restored.feature_flags?.[key]).toEqual(original.feature_flags?.[key]);
    }
    for (const [key] of switches) expect(restored[key] ?? false).toBe(original[key] ?? false);
    expect(restored.blocked_providers ?? []).toEqual(blocked);
    expect(await get(aliasesPath)).toEqual({ provider: null, models: {} });
  }
});
