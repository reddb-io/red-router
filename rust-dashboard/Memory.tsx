import { useEffect, useState } from "react";
import {
  MEMORY_TYPES,
  createMemory,
  deleteMemory,
  getMemorySettings,
  listMemories,
  saveMemorySettings,
  updateMemory,
  type MemoryEntry,
  type MemoryFilters,
  type MemoryPage,
  type MemorySettings,
  type MemoryStrategy,
  type MemoryType,
} from "./api/memory";

const inputClass = "w-full rounded border border-border bg-surface px-3 py-2 text-text-main";
const buttonClass =
  "rounded border border-border px-3 py-1.5 text-sm text-text-main hover:bg-surface disabled:opacity-50";

const emptyDraft = { apiKeyId: "", type: "factual" as MemoryType, key: "", content: "" };

function when(value: string | null): string {
  return value ? new Date(value).toLocaleString() : "-";
}

export default function Memory() {
  const [settings, setSettings] = useState<MemorySettings | null>(null);
  const [settingsDraft, setSettingsDraft] = useState<MemorySettings | null>(null);
  const [filters, setFilters] = useState<MemoryFilters>({ page: 1 });
  const [filterDraft, setFilterDraft] = useState({ apiKeyId: "", type: "", q: "" });
  const [page, setPage] = useState<MemoryPage | null>(null);
  const [draft, setDraft] = useState(emptyDraft);
  const [editing, setEditing] = useState<{ id: string; content: string } | null>(null);
  const [revision, setRevision] = useState(0);
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    const controller = new AbortController();
    void getMemorySettings(controller.signal)
      .then((value) => {
        setSettings(value);
        setSettingsDraft(value);
      })
      .catch((cause) => {
        if (!controller.signal.aborted)
          setError(cause instanceof Error ? cause.message : "Cannot load memory settings");
      });
    return () => controller.abort();
  }, []);

  useEffect(() => {
    const controller = new AbortController();
    void listMemories(filters, controller.signal)
      .then(setPage)
      .catch((cause) => {
        if (!controller.signal.aborted)
          setError(cause instanceof Error ? cause.message : "Cannot load memories");
      });
    return () => controller.abort();
  }, [filters, revision]);

  const run = async (action: () => Promise<void>, done: string) => {
    setBusy(true);
    setError("");
    setNotice("");
    try {
      await action();
      setNotice(done);
      setRevision((value) => value + 1);
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : "Request failed");
    } finally {
      setBusy(false);
    }
  };

  const saveSettings = () =>
    run(async () => {
      if (!settingsDraft) return;
      const saved = await saveMemorySettings(settingsDraft);
      setSettings(saved);
      setSettingsDraft(saved);
    }, "Memory settings saved.");

  const add = () =>
    run(async () => {
      await createMemory(draft);
      setDraft(emptyDraft);
    }, "Memory saved.");

  const saveEdit = (memory: MemoryEntry) =>
    run(async () => {
      if (!editing) return;
      await updateMemory(memory.id, { content: editing.content });
      setEditing(null);
    }, "Memory updated.");

  const remove = (memory: MemoryEntry) =>
    run(() => deleteMemory(memory.id), "Memory deleted.");

  const currentPage = page?.page ?? 1;

  return (
    <div className="flex flex-col gap-6">
      <header>
        <h1 className="text-xl font-semibold text-text-main">Memory</h1>
        <p className="text-sm text-text-muted">
          Facts each client key accumulates from its conversations. When memory is on, the most
          relevant ones are added to that key&apos;s chat requests, up to the token budget, which
          the upstream bills. Clients opt out per request with the{" "}
          <code>x-omniroute-no-memory: true</code> header.
        </p>
      </header>
      {error && <p className="text-sm text-red-500">{error}</p>}
      {notice && <p className="text-sm text-green-600">{notice}</p>}

      {settingsDraft && (
        <section className="flex flex-col gap-3">
          <h2 className="font-medium text-text-main">
            Settings ({settings?.enabled ? "on" : "off"})
          </h2>
          <div className="grid gap-3 md:grid-cols-4">
            <label className="flex items-center gap-2 text-sm">
              <input
                type="checkbox"
                checked={settingsDraft.enabled}
                onChange={(event) =>
                  setSettingsDraft({ ...settingsDraft, enabled: event.target.checked })
                }
              />
              Memory enabled
            </label>
            <label className="flex flex-col gap-1 text-sm">
              Token budget (0-16000)
              <input
                className={inputClass}
                type="number"
                min={0}
                max={16000}
                value={settingsDraft.maxTokens}
                onChange={(event) =>
                  setSettingsDraft({ ...settingsDraft, maxTokens: Number(event.target.value) })
                }
              />
            </label>
            <label className="flex flex-col gap-1 text-sm">
              Retention (days, 1-365)
              <input
                className={inputClass}
                type="number"
                min={1}
                max={365}
                value={settingsDraft.retentionDays}
                onChange={(event) =>
                  setSettingsDraft({ ...settingsDraft, retentionDays: Number(event.target.value) })
                }
              />
            </label>
            <label className="flex flex-col gap-1 text-sm">
              Retrieval
              <select
                className={inputClass}
                value={settingsDraft.strategy}
                onChange={(event) =>
                  setSettingsDraft({
                    ...settingsDraft,
                    strategy: event.target.value as MemoryStrategy,
                  })
                }
              >
                <option value="recent">Most recent</option>
                <option value="semantic">Keyword matches</option>
                <option value="hybrid">Keyword matches and recent</option>
              </select>
            </label>
          </div>
          <div>
            <button className={buttonClass} disabled={busy} onClick={() => void saveSettings()}>
              Save settings
            </button>
          </div>
        </section>
      )}

      <section className="flex flex-col gap-3">
        <h2 className="font-medium text-text-main">Add a memory</h2>
        <div className="grid gap-3 md:grid-cols-4">
          <input
            className={inputClass}
            placeholder="Client key id"
            value={draft.apiKeyId}
            onChange={(event) => setDraft({ ...draft, apiKeyId: event.target.value })}
          />
          <select
            className={inputClass}
            value={draft.type}
            onChange={(event) => setDraft({ ...draft, type: event.target.value as MemoryType })}
          >
            {MEMORY_TYPES.map((type) => (
              <option key={type} value={type}>
                {type}
              </option>
            ))}
          </select>
          <input
            className={inputClass}
            placeholder="Key (same key updates)"
            value={draft.key}
            onChange={(event) => setDraft({ ...draft, key: event.target.value })}
          />
          <input
            className={inputClass}
            placeholder="Content"
            value={draft.content}
            onChange={(event) => setDraft({ ...draft, content: event.target.value })}
          />
        </div>
        <div>
          <button
            className={buttonClass}
            disabled={busy || !draft.key || !draft.content}
            onClick={() => void add()}
          >
            Save memory
          </button>
        </div>
      </section>

      <section className="flex flex-col gap-3">
        <h2 className="font-medium text-text-main">
          Memories{page ? ` (${page.stats.total}, about ${page.stats.tokensUsed} tokens)` : ""}
        </h2>
        <form
          className="grid gap-3 md:grid-cols-4"
          onSubmit={(event) => {
            event.preventDefault();
            setFilters({
              page: 1,
              apiKeyId: filterDraft.apiKeyId.trim() || undefined,
              type: filterDraft.type || undefined,
              q: filterDraft.q.trim() || undefined,
            });
          }}
        >
          <input
            className={inputClass}
            placeholder="Client key id"
            value={filterDraft.apiKeyId}
            onChange={(event) => setFilterDraft({ ...filterDraft, apiKeyId: event.target.value })}
          />
          <select
            className={inputClass}
            value={filterDraft.type}
            onChange={(event) => setFilterDraft({ ...filterDraft, type: event.target.value })}
          >
            <option value="">All types</option>
            {MEMORY_TYPES.map((type) => (
              <option key={type} value={type}>
                {type}
              </option>
            ))}
          </select>
          <input
            className={inputClass}
            placeholder="Search content or key"
            value={filterDraft.q}
            onChange={(event) => setFilterDraft({ ...filterDraft, q: event.target.value })}
          />
          <button className={buttonClass} type="submit">
            Filter
          </button>
        </form>
        {page && page.stats.byType && (
          <p className="text-sm text-text-muted">
            {Object.entries(page.stats.byType)
              .map(([type, count]) => `${type}: ${count}`)
              .join(", ") || "No memories yet."}
          </p>
        )}
        <table className="w-full text-sm">
          <thead>
            <tr className="text-left text-text-muted">
              <th>Key</th>
              <th>Type</th>
              <th>Content</th>
              <th>Client key</th>
              <th>Uses</th>
              <th>Updated</th>
              <th />
            </tr>
          </thead>
          <tbody>
            {(page?.data ?? []).map((memory) => (
              <tr key={memory.id} className="align-top">
                <td className="break-all">{memory.key}</td>
                <td>{memory.type}</td>
                <td className="w-1/3">
                  {editing?.id === memory.id ? (
                    <textarea
                      className={inputClass}
                      value={editing.content}
                      onChange={(event) =>
                        setEditing({ id: memory.id, content: event.target.value })
                      }
                    />
                  ) : (
                    memory.content
                  )}
                </td>
                <td className="break-all">{memory.apiKeyId || "-"}</td>
                <td>{memory.accessCount}</td>
                <td>{when(memory.updatedAt)}</td>
                <td className="flex gap-2">
                  {editing?.id === memory.id ? (
                    <>
                      <button
                        className={buttonClass}
                        disabled={busy || !editing.content}
                        onClick={() => void saveEdit(memory)}
                      >
                        Save
                      </button>
                      <button className={buttonClass} onClick={() => setEditing(null)}>
                        Cancel
                      </button>
                    </>
                  ) : (
                    <button
                      className={buttonClass}
                      onClick={() => setEditing({ id: memory.id, content: memory.content })}
                    >
                      Edit
                    </button>
                  )}
                  <button
                    className={buttonClass}
                    disabled={busy}
                    onClick={() => void remove(memory)}
                  >
                    Delete
                  </button>
                </td>
              </tr>
            ))}
          </tbody>
        </table>
        {page && page.totalPages > 1 && (
          <div className="flex items-center gap-3 text-sm">
            <button
              className={buttonClass}
              disabled={currentPage <= 1}
              onClick={() => setFilters({ ...filters, page: currentPage - 1 })}
            >
              Previous
            </button>
            <span>
              Page {currentPage} of {page.totalPages}
            </span>
            <button
              className={buttonClass}
              disabled={currentPage >= page.totalPages}
              onClick={() => setFilters({ ...filters, page: currentPage + 1 })}
            >
              Next
            </button>
          </div>
        )}
      </section>
    </div>
  );
}
