import { useState, type FormEvent } from "react";
import { navigateBatchPage, openBatchPage } from "./batchNavigation";
import { fieldClass } from "./batchShared";
import { Batches } from "./Batches";
import { Files } from "./Files";
import { Button, Card } from "./components";

const batchesPath = "/dashboard/batch";
const filesPath = "/dashboard/batch/files";
const tabs = [
  { path: batchesPath, label: "Batches" },
  { path: filesPath, label: "Files" },
];

export default function BatchWorkspace() {
  const files = window.location.pathname.replace(/\/+$/, "") === filesPath;
  const [draft, setDraft] = useState("");
  const [apiKey, setApiKey] = useState("");
  const [inputId, setInputId] = useState("");
  const connect = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    setApiKey(draft.trim());
    setDraft("");
  };
  return (
    <section className="mx-auto max-w-7xl space-y-6 p-4 md:p-6">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <h1 className="text-2xl font-semibold">{files ? "Files" : "Batches"}</h1>
        {apiKey && (
          <Button
            variant="outline"
            onClick={() => {
              setApiKey("");
              setInputId("");
            }}
          >
            Disconnect API key
          </Button>
        )}
      </div>
      <nav aria-label="Batch workspace" className="flex gap-4 border-b border-border">
        {tabs.map(({ path, label }) => (
          <a
            key={path}
            href={path}
            aria-current={path === (files ? filesPath : batchesPath) ? "page" : undefined}
            onClick={(event) => navigateBatchPage(event, path)}
            className="border-b-2 border-transparent px-2 pb-2 text-sm font-medium text-ink-muted hover:text-text aria-[current=page]:border-primary aria-[current=page]:text-primary"
          >
            {label}
          </a>
        ))}
      </nav>
      {!apiKey ? (
        <Card title="Connect a client API key">
          <p className="mb-3 text-sm text-ink-muted">
            Use a key allowed to access Files and Batches. Batch requests run under its inference
            permissions.
          </p>
          <form onSubmit={connect} className="flex max-w-xl flex-wrap items-end gap-3">
            <label className="min-w-48 flex-1 text-sm font-medium">
              Client API key
              <input
                type="password"
                autoComplete="off"
                className={fieldClass}
                value={draft}
                onChange={(event) => setDraft(event.target.value)}
              />
            </label>
            <Button type="submit" disabled={!draft.trim()}>
              Connect
            </Button>
          </form>
        </Card>
      ) : files ? (
        <Files
          apiKey={apiKey}
          onUseInBatch={(id) => {
            setInputId(id);
            openBatchPage(batchesPath);
          }}
        />
      ) : (
        <Batches apiKey={apiKey} inputId={inputId} onInputChange={setInputId} />
      )}
    </section>
  );
}
