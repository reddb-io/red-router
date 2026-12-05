import { useCallback, useEffect, useRef, useState } from "react";
import {
  HistoryError,
  listConversations,
  removeConversation,
  saveConversation,
  type ConversationDraft,
  type ConversationSummary,
  type SavedConversation,
} from "./api/playgroundHistory";
import { browserStorage, loadSessions } from "./playgroundSessions";

export function historyMessage(cause: unknown) {
  return cause instanceof Error ? cause.message : "Playground history is unavailable.";
}

function summary({
  id,
  title,
  model,
  version,
  createdAt,
  updatedAt,
}: SavedConversation): ConversationSummary {
  return { id, title, model, version, createdAt, updatedAt };
}

export function usePlaygroundHistory(enabled: boolean) {
  const [sessions, setSessions] = useState<ConversationSummary[]>([]);
  const [cursor, setCursor] = useState<string | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState("");
  const [legacy, setLegacy] = useState(() => loadSessions(browserStorage()));
  const currentRead = useRef<AbortController | null>(null);

  const stopRead = useCallback(() => {
    currentRead.current?.abort();
    currentRead.current = null;
  }, []);

  const load = useCallback(
    async (after: string | null = null) => {
      stopRead();
      const controller = new AbortController();
      currentRead.current = controller;
      setLoading(true);
      setError("");
      try {
        const page = await listConversations(after, controller.signal);
        if (controller.signal.aborted) return;
        setCursor(page.nextCursor);
        setSessions((current) => {
          if (!after) return page.data;
          const ids = new Set(current.map((item) => item.id));
          return [...current, ...page.data.filter((item) => !ids.has(item.id))];
        });
      } catch (cause) {
        if (!controller.signal.aborted) setError(historyMessage(cause));
      } finally {
        if (currentRead.current === controller) {
          currentRead.current = null;
          setLoading(false);
        }
      }
    },
    [stopRead]
  );

  useEffect(() => {
    if (enabled) void load();
    return stopRead;
  }, [enabled, load, stopRead]);

  async function save(draft: ConversationDraft) {
    stopRead();
    setLoading(false);
    const saved = await saveConversation(draft);
    setError("");
    setSessions((current) => [summary(saved), ...current.filter(({ id }) => id !== saved.id)]);
    return saved;
  }

  async function remove(item: Pick<ConversationSummary, "id" | "version">) {
    stopRead();
    setLoading(false);
    await removeConversation(item.id, item.version);
    setError("");
    setSessions((current) => current.filter(({ id }) => id !== item.id));
  }

  const legacyToImport = legacy.filter((item) => !sessions.some(({ id }) => id === item.id));
  async function importLegacy() {
    let imported = 0;
    let failed = 0;
    for (const item of [...legacyToImport].reverse()) {
      try {
        await save({ id: item.id, title: item.title, model: item.model, messages: item.messages });
        imported += 1;
      } catch (cause) {
        if (!(cause instanceof HistoryError && cause.status === 409)) {
          failed += 1;
          continue;
        }
      }
      // Keep the browser copy for recovery and hide successful imports here.
      setLegacy((current) => current.filter(({ id }) => id !== item.id));
    }
    await load();
    return { imported, failed };
  }

  return {
    sessions,
    cursor,
    loading,
    error,
    load,
    save,
    remove,
    importLegacy,
    legacyCount: legacyToImport.length,
  };
}
