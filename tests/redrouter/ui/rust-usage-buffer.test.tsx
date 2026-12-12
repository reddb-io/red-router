// @vitest-environment jsdom

import React, { act } from "react";
import { createRoot } from "react-dom/client";
import { expect, it, vi } from "vitest";
import Settings from "../../../rust-dashboard/Settings";
import { rustAdminFetch } from "../../../rust-dashboard/api/browserClient";

vi.mock("../../../rust-dashboard/api/browserClient", () => ({ rustAdminFetch: vi.fn() }));

it("keeps explicit zero and refuses invalid Claude bridge token buffers", async () => {
  const writes: unknown[] = [];
  vi.mocked(rustAdminFetch).mockImplementation(async (path, init) => {
    if (!init?.method) return Response.json({ global_settings: { usage_token_buffer: 2500 } });
    const value = JSON.parse(String(init.body));
    if (path.endsWith("/usage_token_buffer")) writes.push(value);
    return Response.json({ value });
  });
  const initial = location.href;
  history.replaceState(null, "", "/dashboard/settings/advanced");
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  const host = document.createElement("div");
  document.body.appendChild(host);
  const root = createRoot(host);
  try {
    await act(async () => root.render(<Settings />));
    const field = host.querySelector<HTMLInputElement>('input[max="50000"]')!;
    const save = [...host.querySelectorAll("button")].find((b) => b.textContent === "Save request settings")!;
    expect(field.value).toBe("2500");
    const type = async (next: string) => {
      await act(async () => {
        Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(field, next);
        field.dispatchEvent(new Event("input", { bubbles: true }));
      });
    };
    for (const invalid of ["", "-1", "0.1", "50001"]) {
      await type(invalid);
      expect(save.disabled).toBe(true);
    }
    await type("0");
    await act(async () => save.click());
    expect(writes).toEqual([0]);
    expect(field.value).toBe("0");
    await act(async () => save.click());
    expect(writes).toEqual([0]);
  } finally {
    await act(async () => root.unmount());
    host.remove();
    history.replaceState(null, "", initial);
    vi.unstubAllGlobals();
  }
});
