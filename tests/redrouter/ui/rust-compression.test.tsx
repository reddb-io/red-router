// @vitest-environment jsdom

import React, { act } from "react";
import { createRoot } from "react-dom/client";
import { expect, it, vi } from "vitest";
import Compression from "../../../rust-dashboard/Compression";
import { rustAdminFetch } from "../../../rust-dashboard/api/browserClient";

vi.mock("../../../rust-dashboard/api/browserClient", () => ({ rustAdminFetch: vi.fn() }));

it("loads and saves combo overrides, token triggers and the proactive threshold together", async () => {
  const settings = {
    enabled: true,
    autoTriggerTokens: 4000,
    autoTriggerMode: "standard",
    proactiveConfig: { thresholdRatio: 0.6 },
    comboOverrides: { private: "off" },
  };
  let saved: unknown;
  vi.mocked(rustAdminFetch).mockImplementation(async (path, init) => {
    if (path === "/api/admin/global-settings") {
      return Response.json({ global_settings: { compression: settings } });
    }
    if (init?.method === "PUT") {
      saved = JSON.parse(String(init.body));
      return Response.json({ value: saved });
    }
    return Response.json(null);
  });
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  const host = document.createElement("div");
  document.body.appendChild(host);
  const root = createRoot(host);
  const submit = () => act(async () => {
    host.querySelector("form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
  });
  const input = (value: string) =>
    [...host.querySelectorAll("input")].find((item) => item.value === value)!;
  const type = async (field: HTMLInputElement, next: string) => {
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(field, next);
      field.dispatchEvent(new Event("input", { bubbles: true }));
    });
  };
  try {
    await act(async () => root.render(<Compression />));
    await type(input("4000"), "5000");
    await type(input("0.6"), "0.85");
    await act(async () => {
      [...host.querySelectorAll("button")].find((item) => item.textContent === "Add combo override")!.click();
    });
    const names = [...host.querySelectorAll("input")].filter((item) =>
      item.closest("label")?.textContent?.includes("Combo name")
    );
    expect(names[0].value).toBe("private");
    await type(names[1], "private");
    await submit();
    expect(saved).toBeUndefined();
    expect(host.textContent).toContain("distinct routing combo name");
    await type(names[1], "team");
    await submit();
    expect(saved).toMatchObject({
      ...settings,
      autoTriggerTokens: 5000,
      proactiveConfig: { thresholdRatio: 0.85 },
      comboOverrides: { private: "off", team: "lite" },
    });
    expect(host.textContent).toContain("Compression settings saved.");
  } finally {
    await act(async () => root.unmount());
    host.remove();
    vi.unstubAllGlobals();
  }
});
