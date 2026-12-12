"use client";

import { useState, type ChangeEvent } from "react";
import {
  Button,
  Dialog,
  DialogClose,
  Feedback,
  FieldLabel,
  SectionTitle,
  SelectField,
  Surface,
  TextArea,
  TextInput,
} from "../components";
import {
  extractRustProviderSessionZip,
  importRustProviderSession,
  importRustProviderSessionsBulk,
  type RustSessionImportOAuthKind,
  type RustProviderSessionBulkResult,
  type RustProviderSessionImportEntry,
} from "../api/browserClient";

const providerNames: Record<RustSessionImportOAuthKind, string> = {
  codex: "OpenAI Codex CLI",
  claude: "Claude Code",
  agy: "Antigravity",
};

function objectEntries(
  value: unknown,
  name?: string,
  email?: string
): RustProviderSessionImportEntry[] {
  const values = Array.isArray(value) ? value : [value];
  if (values.length === 0 || values.length > 50) {
    throw new Error("Import requires between 1 and 50 session records");
  }
  return values.map((json, index) => {
    if (!json || typeof json !== "object" || Array.isArray(json)) {
      throw new Error(`Session ${index + 1} must be a JSON object`);
    }
    return {
      json,
      ...(name ? { name: values.length === 1 ? name : `${name} ${index + 1}` } : {}),
      ...(email && values.length === 1 ? { email } : {}),
    };
  });
}

type Props = {
  onClose: () => void;
  onImported: () => Promise<void> | void;
};

export default function RustProviderSessionImportModal({ onClose, onImported }: Props) {
  const [provider, setProvider] = useState<RustSessionImportOAuthKind>("codex");
  const [text, setText] = useState("");
  const [name, setName] = useState("");
  const [email, setEmail] = useState("");
  const [entries, setEntries] = useState<RustProviderSessionImportEntry[]>([]);
  const [overwriteExisting, setOverwriteExisting] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [result, setResult] = useState<RustProviderSessionBulkResult | null>(null);

  const selectFiles = async (event: ChangeEvent<HTMLInputElement>) => {
    const files = Array.from(event.target.files ?? []);
    if (files.length === 0) return;
    setBusy(true);
    setError(null);
    setResult(null);
    try {
      const zipFiles = files.filter((file) => file.name.toLowerCase().endsWith(".zip"));
      if (zipFiles.length > 0) {
        if (files.length !== 1 || zipFiles.length !== 1) {
          throw new Error("Choose one ZIP archive or up to 50 JSON files");
        }
        if (zipFiles[0].size > 10 * 1024 * 1024) {
          throw new Error("ZIP archive exceeds the 10 MB limit");
        }
        const extracted = await extractRustProviderSessionZip(provider, zipFiles[0]);
        const valid = extracted
          .filter((entry) => !entry.parseError && entry.json)
          .map((entry) => ({ json: entry.json, name: entry.name.replace(/\.json$/i, "") }));
        if (valid.length === 0) throw new Error("ZIP archive contains no valid JSON sessions");
        setEntries(valid);
        return;
      }
      if (files.length > 50) throw new Error("Choose at most 50 JSON files");
      const parsed = await Promise.all(
        files.map(async (file) => {
          if (file.size > 256 * 1024) throw new Error(`${file.name} exceeds the 256 KB limit`);
          return objectEntries(JSON.parse(await file.text()), file.name.replace(/\.json$/i, ""));
        })
      );
      const flattened = parsed.flat();
      if (flattened.length > 50) throw new Error("Import contains more than 50 sessions");
      setEntries(flattened);
    } catch (cause) {
      setEntries([]);
      setError(cause instanceof Error ? cause.message : "Could not read provider sessions");
    } finally {
      setBusy(false);
    }
  };

  const submit = async () => {
    setBusy(true);
    setError(null);
    setResult(null);
    try {
      const selected =
        entries.length > 0
          ? entries
          : objectEntries(JSON.parse(text), name.trim() || undefined, email.trim() || undefined);
      if (selected.length === 1) {
        await importRustProviderSession(provider, selected[0], overwriteExisting);
        await onImported();
        onClose();
        return;
      }
      const imported = await importRustProviderSessionsBulk(provider, selected, overwriteExisting);
      setResult(imported);
      if (imported.success > 0) await onImported();
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : "Provider session import failed");
    } finally {
      setBusy(false);
    }
  };

  return (
    <Dialog size="lg" aria-labelledby="rust-session-import-title" onDismiss={onClose} dismissible busy={busy}>
        <div className="flex items-start justify-between gap-4">
          <div>
            <SectionTitle id="rust-session-import-title" className="text-foreground">
              Import CLI provider sessions
            </SectionTitle>
            <p className="mt-1 text-sm text-ink-muted">
              The server validates the session, identifies the account and stores
              credentials encrypted. Imported secrets are never returned by the API.
            </p>
          </div>
          <DialogClose
            type="button"
            disabled={busy}
            aria-label="Close session import"
            onClick={onClose}
          >
            ×
          </DialogClose>
        </div>

        {error && (
          <Feedback
            className="mt-4"
            role="alert">
            {error}
          </Feedback>
        )}
        {result && (
          <Feedback tone="success"
            className="mt-4"
            role="status">
            Imported {result.success} of {result.total} sessions.
            {result.failed > 0 && ` ${result.failed} failed validation.`}
          </Feedback>
        )}

        <div className="mt-5 grid gap-3 md:grid-cols-2">
          <FieldLabel className="flex flex-col gap-1 text-xs font-medium text-ink-muted">
            Provider session type
            <SelectField
              value={provider}
              disabled={busy}
              onChange={(event) => {
                setProvider(event.target.value as RustSessionImportOAuthKind);
                setEntries([]);
                setResult(null);
              }}
            >
              {Object.entries(providerNames).map(([value, label]) => (
                <option key={value} value={value}>
                  {label}
                </option>
              ))}
            </SelectField>
          </FieldLabel>
          <FieldLabel className="flex flex-col gap-1 text-xs font-medium text-ink-muted">
            JSON files or one ZIP archive
            <TextInput
              type="file"
              accept=".json,.zip,application/json,application/zip"
              multiple
              disabled={busy}
              onChange={(event) => void selectFiles(event)}
            />
          </FieldLabel>
          <FieldLabel className="flex flex-col gap-1 text-xs font-medium text-ink-muted">
            Connection label (single pasted session)
            <TextInput
              value={name}
              maxLength={200}
              disabled={busy || entries.length > 0}
              onChange={(event) => setName(event.target.value)}
            />
          </FieldLabel>
          <FieldLabel className="flex flex-col gap-1 text-xs font-medium text-ink-muted">
            Account email override (single pasted session)
            <TextInput
              type="email"
              value={email}
              maxLength={320}
              disabled={busy || entries.length > 0}
              onChange={(event) => setEmail(event.target.value)}
            />
          </FieldLabel>
        </div>
        <FieldLabel className="mt-3 flex flex-col gap-1 text-xs font-medium text-ink-muted">
          Or paste one JSON object or an array of up to 50 sessions
          <TextArea
            className="min-h-44 font-mono text-xs"
            value={text}
            disabled={busy || entries.length > 0}
            autoComplete="off"
            spellCheck={false}
            maxLength={10 * 1024 * 1024}
            onChange={(event) => setText(event.target.value)}
          />
        </FieldLabel>
        {entries.length > 0 && (
          <Surface className="mt-3 flex items-center justify-between p-3 text-xs text-ink-muted">
            <span>{entries.length} valid session files ready to import</span>
            <Button variant="ghost"
              type="button"
              disabled={busy}
              onClick={() => setEntries([])}
            >
              Clear files
            </Button>
          </Surface>
        )}
        <FieldLabel className="mt-3 flex items-center gap-2 text-sm text-foreground">
          <TextInput
            type="checkbox"
            checked={overwriteExisting}
            disabled={busy}
            onChange={(event) => setOverwriteExisting(event.target.checked)}
          />
          Replace an existing connection for the same verified account
        </FieldLabel>
        <div className="mt-5 flex flex-wrap gap-2">
          <Button
            loading={busy}
            disabled={entries.length === 0 && !text.trim()}
            onClick={() => void submit()}
          >
            Import sessions
          </Button>
          <Button variant="secondary" disabled={busy} onClick={onClose}>
            {result ? "Done" : "Cancel"}
          </Button>
        </div>
      </Dialog>
  );
}
