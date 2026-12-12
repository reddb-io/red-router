import { useState, type FormEvent } from "react";
import { navigateBatchPage, openBatchPage } from "./batchNavigation";
import { Batches } from "./Batches";
import { Files } from "./Files";
import { Button, Card, FieldLabel, PageTitle, TabLink, TabList, TextInput } from "./components";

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
        <PageTitle>{files ? "Files" : "Batches"}</PageTitle>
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
      <TabList as="nav" aria-label="Batch workspace">
        {tabs.map(({ path, label }) => (
          <TabLink
            key={path}
            href={path}
            aria-current={path === (files ? filesPath : batchesPath) ? "page" : undefined}
            onClick={(event) => navigateBatchPage(event, path)}
          >
            {label}
          </TabLink>
        ))}
      </TabList>
      {!apiKey ? (
        <Card title="Connect a client API key">
          <p className="mb-3 text-sm text-ink-muted">
            Use a key allowed to access Files and Batches. Batch requests run under its inference
            permissions.
          </p>
          <form onSubmit={connect} className="flex max-w-xl flex-wrap items-end gap-3">
            <FieldLabel className="min-w-48 flex-1 text-sm font-medium">
              Client API key
              <TextInput
                type="password"
                autoComplete="off"
                value={draft}
                onChange={(event) => setDraft(event.target.value)}
              />
            </FieldLabel>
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
