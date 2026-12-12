import { expect, type Page } from "@playwright/test";

// The enhanced picker is the accessible control. Use the hidden select only
// to resolve the option's display text, including in a wrapping kit label.
export async function selectDashboardOption(page: Page, label: string, value: string) {
  const escaped = label.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  const trigger = page.getByRole("button", {
    name: new RegExp(", " + escaped + "(?:, required)?$"),
  });
  await expect(trigger).toBeVisible();
  const field = page.locator("label").filter({ has: trigger }).locator("select")
    .or(page.locator("select").and(page.getByLabel(label, { exact: true })));
  // An option without a value attribute inherits its text as its DOM value.
  const optionLabel = () => field.evaluate((select: HTMLSelectElement, target) =>
    Array.from(select.options).find((option) => option.value === target)?.label, value);
  await expect.poll(optionLabel).toBeTruthy();
  const name = (await optionLabel())!.trim();
  await trigger.click();
  await page
    .getByRole("dialog", { name: label, exact: true })
    .getByText(name, { exact: true })
    .click();
}
