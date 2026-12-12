import userEvent from "@testing-library/user-event";
// @vitest-environment jsdom
import { useState } from "react";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import {
  Button,
  Card,
  Feedback,
  FieldLabel,
  LoadingStatus,
  SelectField,
  TabLink,
  TabList,
  Tabs,
  TextInput,
  Tooltip,
} from "../../../rust-dashboard/components";

afterEach(cleanup);

it("keeps the real rail button operable and labelled inside the Kit tooltip", () => {
  const select = vi.fn();
  render(
    <Tooltip content="Observe">
      <button type="button" aria-label="Observe" aria-pressed={false} onClick={select}>
        <span aria-hidden>O</span>
      </button>
    </Tooltip>
  );
  const trigger = screen.getByRole("button", { name: "Observe" });
  expect(trigger.hasAttribute("data-tooltip-trigger")).toBe(true);
  expect(trigger.textContent).toBe("O");
  fireEvent.click(trigger);
  expect(select).toHaveBeenCalledOnce();
});

it("preserves native submission and label associations in a React Kit card", () => {
  const save = vi.fn();
  render(
    <Card title="Routing">
      <form
        onSubmit={(event) => {
          event.preventDefault();
          save(Object.fromEntries(new FormData(event.currentTarget)));
        }}
      >
        <FieldLabel htmlFor="alias">Alias</FieldLabel>
        <TextInput id="alias" name="alias" defaultValue="production" />
        <FieldLabel>
          <TextInput type="checkbox" name="active" /> Active
        </FieldLabel>
        <FieldLabel htmlFor="protocol">Protocol</FieldLabel>
        <SelectField id="protocol" name="protocol" defaultValue="chat">
          <option value="chat">Chat</option>
          <option value="messages">Messages</option>
        </SelectField>
        <Button type="submit">Save</Button>
      </form>
    </Card>
  );
  expect(screen.getByText("Routing").closest("[data-card]")).not.toBeNull();
  fireEvent.change(screen.getByLabelText("Alias"), { target: { value: "new" } });
  fireEvent.click(screen.getByRole("checkbox", { name: "Active" }));
  fireEvent.click(screen.getByRole("button", { name: "Save" }));
  expect(save).toHaveBeenCalledWith({ alias: "new", active: "on", protocol: "chat" });
});

it("makes pending actions inert and reports errors using the Kit's live region", () => {
  const submit = vi.fn();
  render(
    <>
      <Button loading onClick={submit}>
        Save
      </Button>
      <Feedback>Unavailable</Feedback>
    </>
  );
  const button = screen.getByRole("button", { name: "Save" });
  expect(button.getAttribute("aria-busy")).toBe("true");
  fireEvent.click(button);
  expect(submit).not.toHaveBeenCalled();
  expect(screen.getByRole("alert").textContent).toBe("Unavailable");
});

it("lets the Kit move focus and selection while mounting just the active workspace", async () => {
  const items = [
    { id: "chat", label: "Chat" },
    { id: "compare", label: "Compare" },
    { id: "image", label: "Image" },
  ] as const;
  function Workspace() {
    const [mode, setMode] = useState<(typeof items)[number]["id"]>("chat");
    return (
      <Tabs label="Playground modes" items={items} value={mode} onValueChange={setMode}>
        <span>{mode} workspace</span>
      </Tabs>
    );
  }
  render(<Workspace />);
  const list = screen.getByRole("tablist", { name: "Playground modes" });
  expect(list.closest("[data-tabs]")).not.toBeNull();
  const active = (name: string) => {
    const tab = screen.getByRole("tab", { name, selected: true });
    const panel = screen.getByRole("tabpanel", { name });
    expect(panel.id).not.toBe("");
    expect(tab.getAttribute("aria-controls")).toBe(panel.id);
    expect(panel.getAttribute("aria-labelledby")).toBe(tab.id);
    expect(screen.getAllByText(/ workspace$/)).toHaveLength(1);
    expect(panel.textContent).toBe(name.toLowerCase() + " workspace");
    expect(screen.getAllByRole("tab").filter((item) => item.tabIndex === 0)).toEqual([tab]);
    return tab;
  };
  active("Chat").focus();
  for (const [key, name] of [
    ["ArrowRight", "Compare"],
    ["End", "Image"],
    ["Home", "Chat"],
  ] as const) {
    fireEvent.keyDown(document.activeElement!, { key });
    await waitFor(() => expect(document.activeElement).toBe(active(name)));
  }
  await userEvent.click(screen.getByRole("tab", { name: "Image" }));
  await waitFor(() => active("Image"));
});

it("keeps busy workspaces disabled and announces loading in the current panel", () => {
  const change = vi.fn();
  render(
    <Tabs
      label="Playground modes"
      items={[
        { id: "chat", label: "Chat" },
        { id: "image", label: "Image" },
      ]}
      value="chat"
      onValueChange={change}
      disabled
    >
      <LoadingStatus>Loading history…</LoadingStatus>
    </Tabs>
  );
  const image = screen.getByRole("tab", { name: "Image" });
  expect(image.hasAttribute("disabled")).toBe(true);
  fireEvent.click(image);
  expect(change).not.toHaveBeenCalled();
  const status = screen.getByRole("status");
  expect(status.hasAttribute("data-loading-indicator")).toBe(true);
  expect(status.getAttribute("aria-busy")).toBe("true");
  expect(status.textContent).toBe("Loading history…");
});

it("leaves URL-based workspace navigation as ordinary links", () => {
  render(
    <TabList as="nav" aria-label="Batch workspace">
      <TabLink href="/dashboard/files" aria-current="page">
        Files
      </TabLink>
      <TabLink href="/dashboard/batches">Batches</TabLink>
    </TabList>
  );
  expect(screen.queryByRole("tablist")).toBeNull();
  expect(screen.getByRole("link", { name: "Files" }).getAttribute("aria-current")).toBe("page");
  expect(screen.getByRole("link", { name: "Batches" }).getAttribute("href")).toBe(
    "/dashboard/batches"
  );
});
