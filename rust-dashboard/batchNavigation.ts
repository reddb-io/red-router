import type { MouseEvent } from "react";
import type { SpaPageId } from "./routes";

export function isBatchPage(page: SpaPageId | null) {
  return page === "batches" || page === "files";
}

export function openBatchPage(path: string) {
  if (window.location.pathname !== path) {
    window.history.pushState(null, "", path);
    window.dispatchEvent(new PopStateEvent("popstate"));
  }
}

export function navigateBatchPage(event: MouseEvent<HTMLAnchorElement>, path: string) {
  if (event.button === 0 && !event.metaKey && !event.ctrlKey && !event.shiftKey && !event.altKey) {
    event.preventDefault();
    openBatchPage(path);
  }
}
