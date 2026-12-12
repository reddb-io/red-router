import { useDashboardDialogs } from "./DashboardDialogs";
import { useCallback, useEffect, useRef, useState, type FormEvent } from "react";
import { buildRetryPlan } from "../src/lib/batches/retryFailed";
import {
  batchEndpoints,
  cancelBatch,
  createBatch,
  deleteCompletedBatches,
  downloadFile,
  fileContent,
  getBatch,
  listBatches,
  uploadFile,
  type Batch,
  type NewBatch,
} from "./api/batchClient";
import {
  date,
  ErrorMessage,
  PageFooter,
  reason,
  useResourcePages,
} from "./batchShared";
import {
  Button,
  Card,
  DataTable,
  Disclosure,
  DisclosureContent,
  DisclosureSummary,
  Feedback,
  FieldLabel,
  LoadingStatus,
  Progress,
  SelectField,
  TableCell,
  TableHeader,
  TableHeading,
  TableRow,
  TextArea,
  TextInput,
} from "./components";

function active(status: string) {
  return ["validating", "in_progress", "finalizing", "cancelling"].includes(status);
}

function Status({ status }: { status: string }) {
  const color =
    status === "completed"
      ? "bg-feedback-success-surface text-feedback-success-foreground"
      : status === "failed" || status === "expired"
        ? "bg-feedback-danger-surface text-feedback-danger-foreground"
        : active(status)
          ? "bg-primary/10 text-primary"
          : "bg-muted text-ink-muted";
  return (
    <span className={`inline-block rounded px-2 py-1 text-xs font-medium ${color}`}>
      {status.replaceAll("_", " ")}
    </span>
  );
}

function parseMetadata(raw: string): NewBatch["metadata"] {
  if (!raw.trim()) return undefined;
  const data: unknown = JSON.parse(raw);
  if (
    !data ||
    typeof data !== "object" ||
    Array.isArray(data) ||
    Object.values(data).some((value) => typeof value !== "string")
  ) {
    throw new Error("Metadata must be a JSON object with string values.");
  }
  return data as Record<string, string>;
}

export function Batches({
  apiKey,
  inputId,
  onInputChange,
}: {
  apiKey: string;
  inputId: string;
  onInputChange: (id: string) => void;
}) {
  const { askConfirmation } = useDashboardDialogs();
  const [upload, setUpload] = useState<File | null>(null);
  const [endpoint, setEndpoint] = useState("/v1/chat/completions");
  const [metadata, setMetadata] = useState("");
  const [expiry, setExpiry] = useState("");
  const [selected, setSelected] = useState<Batch | null>(null);
  const [problem, setProblem] = useState("");
  const [notice, setNotice] = useState("");
  const [pollError, setPollError] = useState("");
  const [pending, setPending] = useState(false);
  const input = useRef<HTMLInputElement>(null);
  const read = useCallback(
    (after: string | null, signal: AbortSignal) => listBatches(apiKey, after, signal),
    [apiKey]
  );
  const { page, load, busy, error, update } = useResourcePages(read);

  const selectedId = selected?.id;
  const selectedStatus = selected?.status;
  useEffect(() => {
    setPollError("");
    if (!selectedId || !selectedStatus || !active(selectedStatus) || pending) return;
    const abort = new AbortController();
    let tick: ReturnType<typeof setTimeout>;
    const check = async () => {
      try {
        const batch = await getBatch(apiKey, selectedId, abort.signal);
        if (abort.signal.aborted) return;
        setPollError("");
        setSelected(batch);
        update(batch);
        if (!active(batch.status)) return;
      } catch (cause) {
        if (abort.signal.aborted) return;
        setPollError(reason(cause));
      }
      tick = setTimeout(() => void check(), 2_000);
    };
    tick = setTimeout(() => void check(), 1_000);
    return () => {
      abort.abort();
      clearTimeout(tick);
    };
  }, [apiKey, pending, selectedId, selectedStatus, update]);

  async function action(operation: () => Promise<void>) {
    setProblem("");
    setNotice("");
    setPending(true);
    try {
      await operation();
    } catch (cause) {
      setProblem(reason(cause));
    } finally {
      setPending(false);
    }
  }

  async function openBatch(body: NewBatch, message: string) {
    const batch = await createBatch(apiKey, body);
    setSelected(batch);
    setNotice(message);
    onInputChange("");
    await load();
  }

  function rememberInput(id: string) {
    onInputChange(id);
    setUpload(null);
    if (input.current) input.current.value = "";
  }

  function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if ((!inputId.trim() && !upload) || pending) return;
    void action(async () => {
      const batchMetadata = parseMetadata(metadata);
      let id = inputId.trim();
      if (upload) {
        const file = await uploadFile(apiKey, upload, "batch");
        id = file.id;
        rememberInput(id);
      }
      await openBatch(
        {
          input_file_id: id,
          endpoint,
          completion_window: "24h",
          metadata: batchMetadata,
          output_expires_after: expiry
            ? { anchor: "created_at", seconds: Number(expiry) * 3_600 }
            : undefined,
        },
        "Batch submitted."
      );
    });
  }

  async function cancel(batch: Batch) {
    if (!await askConfirmation("Cancel this batch? The current request can finish.")) return;
    void action(async () => {
      const updated = await cancelBatch(apiKey, batch.id);
      setSelected(updated);
      update(updated);
      setNotice("Cancellation requested.");
    });
  }

  async function retry(batch: Batch) {
    const errorFileId = batch.error_file_id;
    if (!errorFileId) return;
    if (!await askConfirmation("Submit a new batch for requests with recorded HTTP errors?")) return;
    void action(async () => {
      const [inputFile, errorsFile] = await Promise.all([
        fileContent(apiKey, batch.input_file_id),
        fileContent(apiKey, errorFileId),
      ]);
      const [inputJsonl, errorJsonl] = await Promise.all([inputFile.text(), errorsFile.text()]);
      // An interrupted or timed-out dispatch has no recorded HTTP response.
      // Keep it out of the retry so it cannot duplicate provider work.
      const recorded = errorJsonl.split(/\r?\n/).filter((line) => {
        if (!line.trim()) return false;
        const status: unknown = JSON.parse(line)?.response?.status_code;
        return typeof status === "number" && status >= 400;
      });
      const plan = buildRetryPlan({ inputJsonl, errorJsonl: recorded.join("\n") });
      if (!plan.retriableLines)
        throw new Error("No failed requests with matching custom IDs and recorded HTTP errors.");
      const ids = plan.newJsonl
        .trimEnd()
        .split(/\r?\n/)
        .map((line) => JSON.parse(line).custom_id);
      if (new Set(ids).size !== ids.length)
        throw new Error("Retry needs unique custom IDs in the input file.");
      const file = await uploadFile(
        apiKey,
        new File([plan.newJsonl], `retry-${batch.id}.jsonl`, { type: "application/jsonl" }),
        "batch"
      );
      rememberInput(file.id);
      setEndpoint(batch.endpoint);
      await openBatch(
        { input_file_id: file.id, endpoint: batch.endpoint, completion_window: "24h" },
        "Retry batch submitted."
      );
    });
  }

  async function clearCompleted() {
    if (
      !await askConfirmation(
        "Delete completed batches owned by this API key and their unreferenced files?"
      )
    )
      return;
    void action(async () => {
      const result = await deleteCompletedBatches(apiKey);
      if (selected?.status === "completed") setSelected(null);
      setNotice(
        `Deleted ${result.deletedBatches} batches and ${result.deletedFiles} files.${result.hasMore ? " More completed batches are available to delete." : ""}`
      );
      await load();
    });
  }

  return (
    <>
      <ErrorMessage message={problem || error || pollError} />
      {notice && (
        <Feedback as="p" tone="success" role="status">
          {notice}
        </Feedback>
      )}
      <Card title="New batch">
        <form onSubmit={submit} className="space-y-4">
          <div className="grid gap-3 lg:grid-cols-3">
            <FieldLabel className="text-sm">
              Upload JSONL
              <TextInput
                ref={input}
                type="file"
                accept=".jsonl,application/jsonl"
                onChange={(event) => setUpload(event.target.files?.[0] ?? null)}
              />
            </FieldLabel>
            <FieldLabel className="text-sm">
              Existing input file ID
              <TextInput
                value={inputId}
                onChange={(event) => onInputChange(event.target.value)}
                placeholder="file_…"
                disabled={!!upload}
              />
            </FieldLabel>
            <FieldLabel className="text-sm">
              Endpoint
              <SelectField
                value={endpoint}
                onChange={(event) => setEndpoint(event.target.value)}
              >
                {batchEndpoints.map((path) => (
                  <option key={path}>{path}</option>
                ))}
              </SelectField>
            </FieldLabel>
          </div>
          <Disclosure className="text-sm">
            <DisclosureSummary className="text-ink-muted">Batch options</DisclosureSummary>
              <DisclosureContent><div className="mt-2 grid gap-3 md:grid-cols-2">
              <FieldLabel>
                Metadata JSON
                <TextArea
                  rows={2}
                  value={metadata}
                  onChange={(event) => setMetadata(event.target.value)}
                  placeholder='{"description":"Evaluation run"}'
                />
              </FieldLabel>
              <FieldLabel>
                Output expiry in hours
                <TextInput
                  type="number"
                  min="1"
                  max="720"
                  step="1"
                  placeholder="Default"
                  value={expiry}
                  onChange={(event) => setExpiry(event.target.value)}
                />
              </FieldLabel>
            </div>
              </DisclosureContent>
            </Disclosure>
          <div className="flex flex-wrap items-center gap-3">
            <Button type="submit" loading={pending} disabled={!inputId.trim() && !upload}>
              Create batch
            </Button>
            <span className="text-sm text-ink-muted">24-hour completion window</span>
          </div>
        </form>
      </Card>
      {selected && (
        <Card
          title="Batch details"
          subtitle={selected.id}
          action={
            <Button variant="ghost" disabled={pending} onClick={() => setSelected(null)}>
              Close details
            </Button>
          }
        >
          <div className="mb-3 flex flex-wrap items-center gap-3">
            <Status status={selected.status} />
            <span className="text-sm">{selected.endpoint}</span>
            {selected.model && (
              <span className="break-all text-sm text-ink-muted">{selected.model}</span>
            )}
          </div>
          <dl className="grid gap-3 text-sm sm:grid-cols-3">
            <div>
              <dt className="text-ink-muted">Created</dt>
              <dd>{date(selected.created_at)}</dd>
            </div>
            <div>
              <dt className="text-ink-muted">Expires</dt>
              <dd>{date(selected.expires_at)}</dd>
            </div>
            <div>
              <dt className="text-ink-muted">Finished</dt>
              <dd>{date(selected.cancelled_at ?? selected.failed_at ?? selected.completed_at)}</dd>
            </div>
          </dl>
          <div className="mt-4 space-y-1">
            <p className="text-sm" role="status">
              {selected.request_counts.completed} completed · {selected.request_counts.failed}{" "}
              failed · {selected.request_counts.total} total
            </p>
            {selected.request_counts.total > 0 && (
              <Progress
                label="Batch requests processed"
                max={selected.request_counts.total}
                value={selected.request_counts.completed + selected.request_counts.failed}
              />
            )}
          </div>
          {selected.errors?.data?.map((entry, index) => (
            <p className="mt-2 text-sm text-feedback-danger-foreground" key={index}>
              {entry.line ? `Line ${entry.line}: ` : ""}
              {entry.message ?? entry.code}
            </p>
          ))}
          {selected.metadata && Object.keys(selected.metadata).length > 0 && (
            <dl aria-label="Batch metadata" className="mt-3 space-y-1 text-sm">
              {Object.entries(selected.metadata).map(([name, value]) => (
                <div key={name} className="flex flex-wrap gap-x-2">
                  <dt className="text-ink-muted">{name}</dt>
                  <dd className="break-all">{value}</dd>
                </div>
              ))}
            </dl>
          )}
          <div className="mt-4 flex flex-wrap gap-2">
            {(
              [
                ["Download input", selected.input_file_id],
                ["Download output", selected.output_file_id],
                ["Download errors", selected.error_file_id],
              ] as const
            ).map(
              ([label, id]) =>
                id && (
                  <Button
                    key={label}
                    variant="outline"
                    disabled={pending}
                    onClick={() => void action(() => downloadFile(apiKey, id))}
                  >
                    {label}
                  </Button>
                )
            )}
            {active(selected.status) && selected.status !== "cancelling" && (
              <Button variant="warning" disabled={pending} onClick={() => cancel(selected)}>
                Cancel batch
              </Button>
            )}
            {!active(selected.status) &&
              selected.error_file_id &&
              selected.request_counts.failed > 0 && (
                <Button disabled={pending} onClick={() => retry(selected)}>
                  Retry failed requests
                </Button>
              )}
          </div>
        </Card>
      )}
      <Card
        title="Batch runs"
        action={
          <div className="flex flex-wrap gap-2">
            <Button variant="outline" disabled={pending || busy} onClick={() => void load()}>
              Refresh batches
            </Button>
            <Button
              variant="danger"
              disabled={pending || !page?.total_count}
              onClick={clearCompleted}
            >
              Delete completed
            </Button>
          </div>
        }
      >
        {!page ? (
          busy && (
            <LoadingStatus>Loading batches…</LoadingStatus>
          )
        ) : page.data.length === 0 ? (
          <p className="text-sm text-ink-muted">No batches found.</p>
        ) : (
          <div className="overflow-x-auto">
            <DataTable aria-label="Batch runs" className="w-full border-collapse text-left text-sm">
              <TableHeader className="text-ink-muted">
                <TableRow>
                  <TableHeading className="p-2">Batch</TableHeading>
                  <TableHeading className="p-2">Endpoint</TableHeading>
                  <TableHeading className="p-2">Status</TableHeading>
                  <TableHeading className="p-2">Created</TableHeading>
                </TableRow>
              </TableHeader>
              <tbody>
                {page.data.map((batch) => (
                  <TableRow key={batch.id} className="border-t border-elevation-base-border">
                    <TableCell className="p-2">
                      <Button variant="ghost"
                        type="button"
                        className="break-all text-left"
                        disabled={pending}
                        onClick={() =>
                          void action(async () => {
                            setSelected(await getBatch(apiKey, batch.id));
                          })
                        }
                      >
                        {batch.metadata?.description || batch.id}
                      </Button>
                      {batch.metadata?.description && (
                        <span className="block break-all font-mono text-xs text-ink-muted">
                          {batch.id}
                        </span>
                      )}
                    </TableCell>
                    <TableCell className="p-2">{batch.endpoint}</TableCell>
                    <TableCell className="p-2">
                      <Status status={batch.status} />
                    </TableCell>
                    <TableCell className="whitespace-nowrap p-2">{date(batch.created_at)}</TableCell>
                  </TableRow>
                ))}
              </tbody>
            </DataTable>
          </div>
        )}
        {page && (
          <PageFooter
            shown={page.data.length}
            total={page.total_count}
            more={page.has_more && !!page.last_id}
            busy={busy}
            onMore={() => void load(page.last_id)}
          />
        )}
      </Card>
    </>
  );
}
