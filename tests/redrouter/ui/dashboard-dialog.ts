import { act } from "react";
import { expect } from "vitest";

// jsdom exposes HTMLDialogElement but doesn't implement its modal lifecycle.
HTMLDialogElement.prototype.showModal ??= function () {
  this.open = true;
};
HTMLDialogElement.prototype.close ??= function () {
  this.open = false;
};

export async function respondToConfirmation(
  container: HTMLElement,
  message: string,
  action: "Confirm" | "Cancel"
) {
  const dialog = container.querySelector<HTMLDialogElement>('dialog[role="alertdialog"][open]');
  expect(dialog?.textContent).toContain(message);
  const button = [...dialog!.querySelectorAll("button")].find((item) => item.textContent === action);
  expect(button).toBeDefined();
  await act(async () => button!.click());
  expect(dialog!.isConnected).toBe(false);
}
