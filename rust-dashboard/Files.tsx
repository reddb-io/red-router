import { useDashboardDialogs } from "./DashboardDialogs";
import { useCallback, useEffect, useRef, useState, type FormEvent } from "react";
import {
  deleteFile,
  downloadFile,
  getFile,
  listFiles,
  previewFile,
  uploadFile,
  type BatchFile,
} from "./api/batchClient";
import {
  date,
  ErrorMessage,
  fileSize,
  PageFooter,
  reason,
  useResourcePages,
} from "./batchShared";
import {
  Button,
  Card,
  DataTable,
  Feedback,
  FieldLabel,
  LoadingStatus,
  SelectField,
  TableCell,
  TableHeader,
  TableHeading,
  TableRow,
  TextInput,
} from "./components";

const purposes = ["batch", "assistants", "fine-tune", "vision", "user_data", "evals"];

export function Files({
  apiKey,
  onUseInBatch,
}: {
  apiKey: string;
  onUseInBatch: (id: string) => void;
}) {
  const { askConfirmation } = useDashboardDialogs();
  const [filter, setFilter] = useState("");
  const [purpose, setPurpose] = useState("batch");
  const [upload, setUpload] = useState<File | null>(null);
  const [expiry, setExpiry] = useState("");
  const [selected, setSelected] = useState<BatchFile | null>(null);
  const [preview, setPreview] = useState<{ text: string; truncated: boolean } | null>(null);
  const [problem, setProblem] = useState("");
  const [notice, setNotice] = useState("");
  const [pending, setPending] = useState(false);
  const input = useRef<HTMLInputElement>(null);
  const previewRequest = useRef<AbortController | null>(null);
  const read = useCallback(
    (after: string | null, signal: AbortSignal) => listFiles(apiKey, after, signal, filter),
    [apiKey, filter]
  );
  const { page, load, busy, error } = useResourcePages(read);
  useEffect(() => () => previewRequest.current?.abort(), []);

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

  function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (!upload || pending) return;
    void action(async () => {
      const file = await uploadFile(
        apiKey,
        upload,
        purpose,
        expiry ? Number(expiry) * 86_400 : undefined
      );
      setUpload(null);
      setSelected(file);
      setPreview(null);
      if (input.current) input.current.value = "";
      setNotice(`Uploaded ${file.filename}.`);
      if (filter && filter !== file.purpose) {
        setFilter(file.purpose);
      } else {
        await load();
      }
    });
  }

  function inspect(id: string) {
    void action(async () => {
      setPreview(null);
      setSelected(await getFile(apiKey, id));
    });
  }

  async function remove(file: BatchFile) {
    if (!await askConfirmation(`Delete ${file.filename}? Its contents will be removed.`)) return;
    void action(async () => {
      await deleteFile(apiKey, file.id);
      if (selected?.id === file.id) {
        setSelected(null);
        setPreview(null);
      }
      setNotice(`Deleted ${file.filename}.`);
      await load();
    });
  }

  function readPreview(id: string) {
    const controller = new AbortController();
    previewRequest.current = controller;
    void action(async () => {
      try {
        setPreview(await previewFile(apiKey, id, controller.signal));
      } catch (cause) {
        if (!controller.signal.aborted) throw cause;
      }
    });
  }

  return (
    <>
      <ErrorMessage message={problem || error} />
      {notice && (
        <Feedback as="p" tone="success" role="status">
          {notice}
        </Feedback>
      )}
      <Card title="Upload a file">
        <form onSubmit={submit} className="flex flex-wrap items-end gap-3">
          <FieldLabel className="min-w-52 flex-1 text-sm">
            File to upload
            <TextInput
              ref={input}
              type="file"
              required
              onChange={(event) => setUpload(event.target.files?.[0] ?? null)}
            />
          </FieldLabel>
          <FieldLabel className="text-sm">
            Purpose
            <SelectField
              value={purpose}
              onChange={(event) => setPurpose(event.target.value)}
            >
              {purposes.map((item) => (
                <option key={item}>{item}</option>
              ))}
            </SelectField>
          </FieldLabel>
          <FieldLabel className="w-36 text-sm">
            Expiry in days
            <TextInput
              type="number"
              min="1"
              step="1"
              placeholder="Default"
              value={expiry}
              onChange={(event) => setExpiry(event.target.value)}
            />
          </FieldLabel>
          <Button type="submit" loading={pending} disabled={!upload}>
            Upload
          </Button>
        </form>
      </Card>
      {selected && (
        <Card
          title={selected.filename}
          subtitle={selected.id}
          action={
            <Button
              variant="ghost"
              disabled={pending}
              onClick={() => {
                setSelected(null);
                setPreview(null);
              }}
            >
              Close details
            </Button>
          }
        >
          <dl aria-label="File details" className="grid gap-3 text-sm sm:grid-cols-4">
            <div>
              <dt className="text-ink-muted">Purpose</dt>
              <dd>{selected.purpose}</dd>
            </div>
            <div>
              <dt className="text-ink-muted">Size</dt>
              <dd>{fileSize(selected.bytes)}</dd>
            </div>
            <div>
              <dt className="text-ink-muted">Uploaded</dt>
              <dd>{date(selected.created_at)}</dd>
            </div>
            <div>
              <dt className="text-ink-muted">Expires</dt>
              <dd>{date(selected.expires_at)}</dd>
            </div>
          </dl>
          <div className="mt-4 flex flex-wrap gap-2">
            <Button
              variant="outline"
              disabled={pending}
              onClick={() => void action(() => downloadFile(apiKey, selected.id))}
            >
              Download file
            </Button>
            {/\.(jsonl?|txt|csv|tsv|log|md)$/i.test(selected.filename) && (
              <Button variant="outline" disabled={pending} onClick={() => readPreview(selected.id)}>
                Preview text
              </Button>
            )}
            {selected.purpose === "batch" && (
              <Button disabled={pending} onClick={() => onUseInBatch(selected.id)}>
                Use in batch
              </Button>
            )}
            <Button variant="danger" disabled={pending} onClick={() => remove(selected)}>
              Delete file
            </Button>
          </div>
          {preview && (
            <div className="mt-4">
              {preview.truncated && (
                <p className="text-sm text-ink-muted">Showing the first 16 KiB.</p>
              )}
              <pre
                aria-label="File preview"
                className="mt-2 max-h-72 overflow-auto whitespace-pre-wrap break-all rounded bg-muted p-3 text-xs"
              >
                {preview.text}
              </pre>
            </div>
          )}
        </Card>
      )}
      <Card
        title="Uploaded files"
        action={
          <Button variant="outline" disabled={busy || pending} onClick={() => void load()}>
            Refresh files
          </Button>
        }
      >
        <FieldLabel className="mb-4 block max-w-xs text-sm">
          Filter by purpose
          <SelectField
            value={filter}
            onChange={(event) => setFilter(event.target.value)}
          >
            <option value="">All purposes</option>
            {[...purposes, "batch_output"].map((item) => (
              <option key={item}>{item}</option>
            ))}
          </SelectField>
        </FieldLabel>
        {!page ? (
          busy && (
            <LoadingStatus>Loading files…</LoadingStatus>
          )
        ) : page.data.length === 0 ? (
          <p className="text-sm text-ink-muted">No files found.</p>
        ) : (
          <div className="overflow-x-auto">
            <DataTable aria-label="Uploaded files" className="w-full border-collapse text-left text-sm">
              <TableHeader className="text-ink-muted">
                <TableRow>
                  <TableHeading className="p-2">Filename</TableHeading>
                  <TableHeading className="p-2">Purpose</TableHeading>
                  <TableHeading className="p-2">Size</TableHeading>
                  <TableHeading className="p-2">Uploaded</TableHeading>
                </TableRow>
              </TableHeader>
              <tbody>
                {page.data.map((file) => (
                  <TableRow key={file.id} className="border-t border-elevation-base-border">
                    <TableCell className="p-2">
                      <Button variant="ghost"
                        type="button"
                        className="break-all text-left"
                        disabled={pending}
                        onClick={() => inspect(file.id)}
                      >
                        {file.filename}
                      </Button>
                      <span className="block break-all font-mono text-xs text-ink-muted">
                        {file.id}
                      </span>
                    </TableCell>
                    <TableCell className="p-2">{file.purpose}</TableCell>
                    <TableCell className="whitespace-nowrap p-2">{fileSize(file.bytes)}</TableCell>
                    <TableCell className="whitespace-nowrap p-2">{date(file.created_at)}</TableCell>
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
