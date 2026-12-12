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
import {
  Button,
  DataTable,
  FieldLabel,
  PageTitle,
  SectionTitle,
  SelectField,
  TableCell,
  TableHeader,
  TableHeading,
  TableRow,
  TextArea,
  TextInput,
} from "./components";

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
        <PageTitle className="text-foreground">Memory</PageTitle>
        <p className="text-sm text-ink-muted">
          Facts each client key accumulates from its conversations. When memory is on, the most
          relevant ones are added to that key&apos;s chat requests, up to the token budget, which
          the upstream bills. Clients opt out per request with the{" "}
          <code>x-omniroute-no-memory: true</code> header.
        </p>
      </header>
      {error && <p className="text-sm text-feedback-danger-foreground">{error}</p>}
      {notice && <p className="text-sm text-feedback-success-foreground">{notice}</p>}

      {settingsDraft && (
        <section className="flex flex-col gap-3">
          <SectionTitle className="text-foreground">
            Settings ({settings?.enabled ? "on" : "off"})
          </SectionTitle>
          <div className="grid gap-3 md:grid-cols-4">
            <FieldLabel className="flex items-center gap-2 text-sm">
              <TextInput
                type="checkbox"
                checked={settingsDraft.enabled}
                onChange={(event) =>
                  setSettingsDraft({ ...settingsDraft, enabled: event.target.checked })
                }
              />
              Memory enabled
            </FieldLabel>
            <FieldLabel className="flex flex-col gap-1 text-sm">
              Token budget (0-16000)
              <TextInput
                type="number"
                min={0}
                max={16000}
                value={settingsDraft.maxTokens}
                onChange={(event) =>
                  setSettingsDraft({ ...settingsDraft, maxTokens: Number(event.target.value) })
                }
              />
            </FieldLabel>
            <FieldLabel className="flex flex-col gap-1 text-sm">
              Retention (days, 1-365)
              <TextInput
                type="number"
                min={1}
                max={365}
                value={settingsDraft.retentionDays}
                onChange={(event) =>
                  setSettingsDraft({ ...settingsDraft, retentionDays: Number(event.target.value) })
                }
              />
            </FieldLabel>
            <FieldLabel className="flex flex-col gap-1 text-sm">
              Retrieval
              <SelectField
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
              </SelectField>
            </FieldLabel>
          </div>
          <div>
            <Button variant="secondary" type="submit" disabled={busy} onClick={() => void saveSettings()}>
              Save settings
            </Button>
          </div>
        </section>
      )}

      <section className="flex flex-col gap-3">
        <SectionTitle className="text-foreground">Add a memory</SectionTitle>
        <div className="grid gap-3 md:grid-cols-4">
          <TextInput
            placeholder="Client key id"
            value={draft.apiKeyId}
            onChange={(event) => setDraft({ ...draft, apiKeyId: event.target.value })}
          />
          <SelectField
            value={draft.type}
            onChange={(event) => setDraft({ ...draft, type: event.target.value as MemoryType })}
          >
            {MEMORY_TYPES.map((type) => (
              <option key={type} value={type}>
                {type}
              </option>
            ))}
          </SelectField>
          <TextInput
            placeholder="Key (same key updates)"
            value={draft.key}
            onChange={(event) => setDraft({ ...draft, key: event.target.value })}
          />
          <TextInput
            placeholder="Content"
            value={draft.content}
            onChange={(event) => setDraft({ ...draft, content: event.target.value })}
          />
        </div>
        <div>
          <Button variant="secondary" type="submit"
            disabled={busy || !draft.key || !draft.content}
            onClick={() => void add()}
          >
            Save memory
          </Button>
        </div>
      </section>

      <section className="flex flex-col gap-3">
        <SectionTitle className="text-foreground">
          Memories{page ? ` (${page.stats.total}, about ${page.stats.tokensUsed} tokens)` : ""}
        </SectionTitle>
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
          <TextInput
            placeholder="Client key id"
            value={filterDraft.apiKeyId}
            onChange={(event) => setFilterDraft({ ...filterDraft, apiKeyId: event.target.value })}
          />
          <SelectField
            value={filterDraft.type}
            onChange={(event) => setFilterDraft({ ...filterDraft, type: event.target.value })}
          >
            <option value="">All types</option>
            {MEMORY_TYPES.map((type) => (
              <option key={type} value={type}>
                {type}
              </option>
            ))}
          </SelectField>
          <TextInput
            placeholder="Search content or key"
            value={filterDraft.q}
            onChange={(event) => setFilterDraft({ ...filterDraft, q: event.target.value })}
          />
          <Button type="submit">
            Filter
          </Button>
        </form>
        {page && page.stats.byType && (
          <p className="text-sm text-ink-muted">
            {Object.entries(page.stats.byType)
              .map(([type, count]) => `${type}: ${count}`)
              .join(", ") || "No memories yet."}
          </p>
        )}
        <DataTable className="w-full text-sm">
          <TableHeader>
            <TableRow className="text-left text-ink-muted">
              <TableHeading>Key</TableHeading>
              <TableHeading>Type</TableHeading>
              <TableHeading>Content</TableHeading>
              <TableHeading>Client key</TableHeading>
              <TableHeading>Uses</TableHeading>
              <TableHeading>Updated</TableHeading>
              <TableHeading />
            </TableRow>
          </TableHeader>
          <tbody>
            {(page?.data ?? []).map((memory) => (
              <TableRow key={memory.id} className="align-top">
                <TableCell className="break-all">{memory.key}</TableCell>
                <TableCell>{memory.type}</TableCell>
                <TableCell className="w-1/3">
                  {editing?.id === memory.id ? (
                    <TextArea
                      value={editing.content}
                      onChange={(event) =>
                        setEditing({ id: memory.id, content: event.target.value })
                      }
                    />
                  ) : (
                    memory.content
                  )}
                </TableCell>
                <TableCell className="break-all">{memory.apiKeyId || "-"}</TableCell>
                <TableCell>{memory.accessCount}</TableCell>
                <TableCell>{when(memory.updatedAt)}</TableCell>
                <TableCell className="flex gap-2">
                  {editing?.id === memory.id ? (
                    <>
                      <Button variant="secondary" type="submit"
                        disabled={busy || !editing.content}
                        onClick={() => void saveEdit(memory)}
                      >
                        Save
                      </Button>
                      <Button variant="secondary" type="submit" onClick={() => setEditing(null)}>
                        Cancel
                      </Button>
                    </>
                  ) : (
                    <Button variant="secondary" type="submit"
                      onClick={() => setEditing({ id: memory.id, content: memory.content })}
                    >
                      Edit
                    </Button>
                  )}
                  <Button variant="secondary" type="submit"
                    disabled={busy}
                    onClick={() => void remove(memory)}
                  >
                    Delete
                  </Button>
                </TableCell>
              </TableRow>
            ))}
          </tbody>
        </DataTable>
        {page && page.totalPages > 1 && (
          <div className="flex items-center gap-3 text-sm">
            <Button variant="secondary" type="submit"
              disabled={currentPage <= 1}
              onClick={() => setFilters({ ...filters, page: currentPage - 1 })}
            >
              Previous
            </Button>
            <span>
              Page {currentPage} of {page.totalPages}
            </span>
            <Button variant="secondary" type="submit"
              disabled={currentPage >= page.totalPages}
              onClick={() => setFilters({ ...filters, page: currentPage + 1 })}
            >
              Next
            </Button>
          </div>
        )}
      </section>
    </div>
  );
}
