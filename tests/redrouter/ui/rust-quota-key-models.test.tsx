// @vitest-environment jsdom

import React, { act } from "react";
import { createRoot } from "react-dom/client";
import { expect, it, vi } from "vitest";
import { DashboardDialogs } from "../../../rust-dashboard/DashboardDialogs";
import QuotaShare from "../../../rust-dashboard/QuotaShare";

const preview = vi.hoisted(() => vi.fn());
vi.mock("../../../rust-dashboard/api/browserClient", () => ({
  listRustQuotaKeyModels: preview,
  listRustClientKeys: async () => [
    { id: "k1", label: "Team key" },
    { id: "k2", label: "Personal key" },
  ],
  listRustProviders: async () => [],
  listRustQuotaGroups: async () => [{ id: "g1", name: "Team" }],
  listRustQuotaKeyScopes: async () => [{ apiKeyId: "k1", allowedQuotas: ["pool-1"] }],
  listRustQuotaPools: async () => [{
    id: "pool-1", name: "Shared", groupId: "g1", connectionId: "conn",
    connectionIds: ["conn"], allocations: [{ apiKeyId: "k1" }],
  }],
  readRustQuotaPlan: async () => ({ provider: "mock", dimensions: [] }),
  readRustQuotaPoolUsage: async () => ({ dimensions: [] }),
  listRustQuotaSchedules: async () => [],
}));

it("previews only saved exclusive keys on demand and refreshes after closing", async () => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  preview.mockResolvedValueOnce(["qtSd/team/mock/audio"]).mockResolvedValueOnce([]);
  const host = document.createElement("div");
  document.body.appendChild(host);
  const root = createRoot(host);
  const button = (text: string) => [...host.querySelectorAll("button")].find((b) => b.textContent?.includes(text));
  const click = async (text: string) => {
    await act(async () => button(text)!.click());
  };
  try {
    await act(async () => root.render(<DashboardDialogs><QuotaShare /></DashboardDialogs>));
    await click("Plan and usage");
    expect(preview).not.toHaveBeenCalled();
    expect(button("View models · Personal key")).toBeUndefined();
    await click("View models · Team key");
    expect(preview).toHaveBeenCalledWith("k1");
    expect(host.textContent).toContain("qtSd/team/mock/audio");
    await click("Hide plan");
    expect(host.textContent).not.toContain("qtSd/team/mock/audio");
    await click("Plan and usage");
    await click("View models · Team key");
    expect(host.textContent).toContain("No quota models available for this key.");
  } finally {
    await act(async () => root.unmount());
    host.remove();
    vi.unstubAllGlobals();
  }
});
