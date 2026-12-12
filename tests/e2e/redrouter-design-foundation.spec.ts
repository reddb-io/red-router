import { readFile } from "node:fs/promises";
import { expect, test } from "@playwright/test";

test("the native dashboard shell renders without remote runtime assets", async ({ page }) => {
  const remoteAssets: string[] = [];
  page.on("request", (request) => {
    const url = new URL(request.url());
    if (url.hostname !== "localhost" && url.hostname !== "127.0.0.1") remoteAssets.push(url.href);
  });

  await page.goto("/login");
  await expect(page.locator("html")).toHaveAttribute("data-theme", "application");
  const hero = page.getByRole("region", { name: "RedRouter", exact: true });
  const signIn = page.getByRole("region", { name: "Sign in", exact: true });
  await expect(hero).toBeVisible();
  await expect(signIn).toBeVisible();
  await expect(hero).toHaveAttribute("data-card", "true");
  await expect(signIn).toHaveAttribute("data-card", "true");
  const mark = hero.locator("img");
  await expect(mark).toBeVisible();
  const markUrl = new URL((await mark.getAttribute("src"))!, page.url());
  expect(markUrl.origin).toBe(new URL(page.url()).origin);
  expect(markUrl.pathname).toMatch(/^\/assets\/red-router-[^/]+\.svg$/);
  const markResponse = await page.request.get(markUrl.href);
  expect(markResponse.ok()).toBe(true);
  const officialMark = await readFile("public/providers/red-router.svg", "utf8");
  expect((await markResponse.text()).replaceAll("\r\n", "\n")).toBe(
    officialMark.replaceAll("\r\n", "\n")
  );
  const key = signIn.getByLabel("Administrator key");
  await expect(key).toBeVisible();
  await expect(page.getByText("Paste the full RedRouter administrator key")).toBeVisible();
  await expect(page.getByRole("button", { name: "Sign in locally" })).toBeEnabled();

  const rejection = page.waitForResponse(
    (response) =>
      new URL(response.url()).pathname === "/api/auth/local/login" &&
      response.request().method() === "POST"
  );
  await key.fill("invalid");
  await key.press("Enter");
  expect((await rejection).status()).toBe(401);
  await expect(page.getByRole("alert")).toHaveText("Invalid admin authentication");

  const background = await page.evaluate(() => getComputedStyle(document.body).backgroundColor);
  expect(background).not.toBe("rgba(0, 0, 0, 0)");
  expect(remoteAssets).toEqual([]);

  await page.setViewportSize({ width: 390, height: 800 });
  await expect(key).toBeVisible();
  const hasHorizontalOverflow = await page.evaluate(
    () => document.documentElement.scrollWidth > window.innerWidth
  );
  expect(hasHorizontalOverflow).toBe(false);
});
