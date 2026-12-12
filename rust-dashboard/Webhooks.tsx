import { useDashboardDialogs } from "./DashboardDialogs";
import { useCallback, useEffect, useState } from "react";
import {
  createRustWebhook,
  deleteRustWebhook,
  listRustWebhookDeliveries,
  listRustWebhooks,
  rustWebhookEvents,
  testRustWebhook,
  updateRustWebhook,
  type RustWebhook,
  type RustWebhookDelivery,
  type RustWebhookInput,
  type RustWebhookKind,
  type RustWebhookTestResult,
} from "./api/browserClient";
import {
  Button,
  DataTable,
  Feedback,
  FieldGroup,
  FieldLabel,
  FieldLegend,
  LoadingStatus,
  PageTitle,
  SectionTitle,
  SelectField,
  Surface,
  TableCell,
  TableHeader,
  TableHeading,
  TableRow,
  TextInput,
} from "./components";


/** Events the daemon emits today; the others are accepted but not sent yet. */
const emittedEvents = new Set([
  "request.completed",
  "request.failed",
  "provider.circuit_open",
  "provider.circuit_closed",
  "connection.unavailable",
  "quota.low",
  "test.ping",
]);

const kindLabels: Record<RustWebhookKind, string> = {
  custom: "Custom (signed JSON)",
  slack: "Slack",
  discord: "Discord",
  telegram: "Telegram",
};

type Draft = {
  id: string | null;
  kind: RustWebhookKind;
  url: string;
  description: string;
  allEvents: boolean;
  events: string[];
  secret: string;
  removeSecret: boolean;
  botToken: string;
  hasSecret: boolean;
  hasMetadata: boolean;
};

const emptyDraft: Draft = {
  id: null,
  kind: "custom",
  url: "",
  description: "",
  allEvents: true,
  events: [],
  secret: "",
  removeSecret: false,
  botToken: "",
  hasSecret: false,
  hasMetadata: false,
};

function fromWebhook(webhook: RustWebhook): Draft {
  const allEvents = webhook.events.includes("*");
  return {
    id: webhook.id,
    kind: webhook.kind,
    url: webhook.url,
    description: webhook.description,
    allEvents,
    events: allEvents ? [] : webhook.events,
    secret: "",
    removeSecret: false,
    botToken: "",
    hasSecret: webhook.has_secret,
    hasMetadata: webhook.has_metadata,
  };
}

function input(draft: Draft): RustWebhookInput {
  const url = draft.url.trim();
  if (!url) {
    throw new Error(draft.kind === "telegram" ? "Enter the Telegram chat id." : "Enter the URL.");
  }
  if (!draft.allEvents && draft.events.length === 0) {
    throw new Error("Choose at least one event, or all events.");
  }
  const value: RustWebhookInput = {
    url,
    kind: draft.kind,
    description: draft.description.trim(),
    events: draft.allEvents ? ["*"] : draft.events,
  };
  if (draft.kind === "custom") {
    // Blank keeps the stored secret (or, on creation, generates one).
    if (draft.removeSecret) value.secret = "";
    else if (draft.secret) value.secret = draft.secret;
  }
  if (draft.kind === "telegram" && draft.botToken.trim()) {
    value.metadata = { botToken: draft.botToken.trim() };
  }
  return value;
}

function when(unixMs: number | null): string {
  return unixMs ? new Date(unixMs).toLocaleString() : "never";
}

export default function Webhooks() {
  const { askConfirmation } = useDashboardDialogs();
  const [webhooks, setWebhooks] = useState<RustWebhook[]>([]);
  const [draft, setDraft] = useState<Draft>(emptyDraft);
  const [loading, setLoading] = useState(true);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");
  const [createdSecret, setCreatedSecret] = useState("");
  const [selected, setSelected] = useState<RustWebhook | null>(null);
  const [deliveries, setDeliveries] = useState<RustWebhookDelivery[]>([]);
  const [tested, setTested] = useState<RustWebhookTestResult | null>(null);

  const reload = useCallback(async () => setWebhooks(await listRustWebhooks()), []);

  useEffect(() => {
    let active = true;
    void listRustWebhooks()
      .then((rows) => {
        if (active) setWebhooks(rows);
      })
      .catch((cause) => {
        if (active) setError(cause instanceof Error ? cause.message : "Cannot load webhooks");
      })
      .finally(() => {
        if (active) setLoading(false);
      });
    return () => {
      active = false;
    };
  }, []);

  const run = async (action: () => Promise<void>, failure: string) => {
    setBusy(true);
    setError("");
    setNotice("");
    try {
      await action();
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : failure);
    } finally {
      setBusy(false);
    }
  };

  const save = () =>
    run(async () => {
      const payload = input(draft);
      setCreatedSecret("");
      if (draft.id) {
        await updateRustWebhook(draft.id, payload);
        setNotice("Webhook saved.");
      } else {
        const created = await createRustWebhook(payload);
        if (created.webhook.kind === "custom") setCreatedSecret(created.secret);
        setNotice("Webhook created.");
      }
      setDraft(emptyDraft);
      await reload();
    }, "Cannot save webhook");

  const toggle = (webhook: RustWebhook) =>
    run(async () => {
      await updateRustWebhook(webhook.id, { enabled: !webhook.enabled });
      await reload();
    }, "Cannot update webhook");

  const remove = async (webhook: RustWebhook) => {
    if (!await askConfirmation(`Delete the webhook to “${webhook.url}”?`)) return;
    void run(async () => {
      await deleteRustWebhook(webhook.id);
      if (draft.id === webhook.id) setDraft(emptyDraft);
      if (selected?.id === webhook.id) setSelected(null);
      await reload();
    }, "Cannot delete webhook");
  };

  const showDeliveries = (webhook: RustWebhook) =>
    run(async () => {
      setTested(null);
      setDeliveries(await listRustWebhookDeliveries(webhook.id));
      setSelected(webhook);
    }, "Cannot load deliveries");

  const test = (webhook: RustWebhook) =>
    run(async () => {
      const result = await testRustWebhook(webhook.id);
      setTested(result);
      setDeliveries(await listRustWebhookDeliveries(webhook.id));
      setSelected(webhook);
      await reload();
    }, "Cannot send the test ping");

  if (loading) return <main className="p-6"><LoadingStatus>Loading webhooks…</LoadingStatus></main>;
  return (
    <main className="space-y-6 p-4 md:p-6" id="main-content">
      <header>
        <PageTitle>Webhooks</PageTitle>
        <p className="mt-1 max-w-3xl text-sm text-ink-muted">
          Send gateway events to your own endpoint, Slack, Discord or Telegram. Custom webhooks are
          signed with <code>X-Webhook-Signature</code> and retried after server errors; a webhook
          that fails ten times in a row is disabled.
        </p>
      </header>
      {error && (
        <Feedback as="p" role="alert">
          {error}
        </Feedback>
      )}
      {notice && (
        <Feedback as="p" tone="success" role="status">
          {notice}
        </Feedback>
      )}
      {createdSecret && (
        <Feedback tone="warning" role="status" className="space-y-2">
          <p className="text-sm font-medium">Signing secret: copy it now, it is not shown again.</p>
          <code className="block break-all rounded bg-muted/50 p-2 text-sm">{createdSecret}</code>
        </Feedback>
      )}

      <Surface as="section" className="space-y-4 p-4">
        <SectionTitle>{draft.id ? "Edit webhook" : "Add a webhook"}</SectionTitle>
        <div className="grid gap-3 md:grid-cols-3">
          <FieldLabel className="text-sm">
            Destination
            <SelectField
              value={draft.kind}
              onChange={(event) =>
                setDraft({ ...draft, kind: event.target.value as RustWebhookKind })
              }
            >
              {(Object.keys(kindLabels) as RustWebhookKind[]).map((kind) => (
                <option key={kind} value={kind}>
                  {kindLabels[kind]}
                </option>
              ))}
            </SelectField>
          </FieldLabel>
          <FieldLabel className="text-sm md:col-span-2">
            {draft.kind === "telegram" ? "Chat id" : "URL"}
            <TextInput
              value={draft.url}
              placeholder={
                draft.kind === "telegram"
                  ? "-1001234567890"
                  : "https://hooks.example.com/red-router"
              }
              onChange={(event) => setDraft({ ...draft, url: event.target.value })}
            />
          </FieldLabel>
          <FieldLabel className="text-sm md:col-span-3">
            Description
            <TextInput
              value={draft.description}
              onChange={(event) => setDraft({ ...draft, description: event.target.value })}
            />
          </FieldLabel>
          {draft.kind === "custom" && (
            <FieldLabel className="text-sm md:col-span-2">
              Signing secret
              <TextInput
                type="password"
                autoComplete="off"
                value={draft.secret}
                disabled={draft.removeSecret}
                placeholder={
                  draft.id
                    ? draft.hasSecret
                      ? "Leave blank to keep the current secret"
                      : "Leave blank to send unsigned"
                    : "Leave blank to generate one"
                }
                onChange={(event) => setDraft({ ...draft, secret: event.target.value })}
              />
            </FieldLabel>
          )}
          {draft.kind === "custom" && draft.id && draft.hasSecret && (
            <FieldLabel className="flex items-center gap-2 self-end text-sm">
              <TextInput
                type="checkbox"
                checked={draft.removeSecret}
                onChange={(event) => setDraft({ ...draft, removeSecret: event.target.checked })}
              />
              Remove the signature
            </FieldLabel>
          )}
          {draft.kind === "telegram" && (
            <FieldLabel className="text-sm md:col-span-2">
              Bot token
              <TextInput
                type="password"
                autoComplete="off"
                value={draft.botToken}
                placeholder={
                  draft.hasMetadata ? "Leave blank to keep the stored token" : "123456:ABC…"
                }
                onChange={(event) => setDraft({ ...draft, botToken: event.target.value })}
              />
            </FieldLabel>
          )}
        </div>
        <FieldGroup className="space-y-2">
          <FieldLegend className="text-sm font-medium">Events</FieldLegend>
          <FieldLabel className="flex items-center gap-2 text-sm">
            <TextInput
              type="checkbox"
              checked={draft.allEvents}
              onChange={(event) => setDraft({ ...draft, allEvents: event.target.checked })}
            />
            All events
          </FieldLabel>
          {!draft.allEvents && (
            <div className="grid gap-2 sm:grid-cols-2 lg:grid-cols-3">
              {rustWebhookEvents.map((event) => (
                <FieldLabel key={event} className="flex items-center gap-2 text-sm">
                  <TextInput
                    type="checkbox"
                    checked={draft.events.includes(event)}
                    onChange={(change) =>
                      setDraft({
                        ...draft,
                        events: change.target.checked
                          ? [...draft.events, event]
                          : draft.events.filter((value) => value !== event),
                      })
                    }
                  />
                  <code>{event}</code>
                  {!emittedEvents.has(event) && (
                    <span className="text-xs text-ink-muted">(not sent yet)</span>
                  )}
                </FieldLabel>
              ))}
            </div>
          )}
        </FieldGroup>
        <div className="flex justify-end gap-2">
          {draft.id && (
            <Button variant="secondary" type="button" onClick={() => setDraft(emptyDraft)}>
              Cancel
            </Button>
          )}
          <Button variant="secondary" type="button" disabled={busy} onClick={() => void save()}>
            {busy ? "Saving…" : draft.id ? "Save webhook" : "Add webhook"}
          </Button>
        </div>
      </Surface>

      <Surface as="section" className="overflow-x-auto">
        <DataTable className="w-full text-left text-sm">
          <TableHeader>
            <TableRow>
              <TableHeading className="p-3">Destination</TableHeading>
              <TableHeading className="p-3">Events</TableHeading>
              <TableHeading className="p-3">Last delivery</TableHeading>
              <TableHeading className="p-3 text-right">Actions</TableHeading>
            </TableRow>
          </TableHeader>
          <tbody>
            {webhooks.map((webhook) => (
              <TableRow key={webhook.id} className="border-t border-elevation-base-border">
                <TableCell className="p-3">
                  <strong className="break-all">{webhook.url}</strong>
                  <div className="text-xs text-ink-muted">
                    {kindLabels[webhook.kind] ?? webhook.kind} ·{" "}
                    {webhook.enabled ? "enabled" : "disabled"}
                    {webhook.description ? ` · ${webhook.description}` : ""}
                  </div>
                </TableCell>
                <TableCell className="p-3">
                  {webhook.events.includes("*") ? "All" : webhook.events.join(", ")}
                </TableCell>
                <TableCell className="p-3">
                  {when(webhook.last_triggered_at_unix_ms)}
                  {webhook.last_status !== null ? ` · HTTP ${webhook.last_status}` : ""}
                  {webhook.failure_count > 0 && (
                    <div className="text-xs text-feedback-danger-foreground">
                      {webhook.failure_count} failure(s) in a row
                    </div>
                  )}
                </TableCell>
                <TableCell className="p-3">
                  <div className="flex flex-wrap justify-end gap-2">
                    <Button variant="secondary" type="button" disabled={busy} onClick={() => void test(webhook)}>
                      Test
                    </Button>
                    <Button variant="secondary"
                      type="button"
                      disabled={busy}
                      onClick={() => void showDeliveries(webhook)}
                    >
                      Deliveries
                    </Button>
                    <Button variant="secondary" type="button" onClick={() => setDraft(fromWebhook(webhook))}>
                      Edit
                    </Button>
                    <Button variant="secondary" type="button" disabled={busy} onClick={() => void toggle(webhook)}>
                      {webhook.enabled ? "Disable" : "Enable"}
                    </Button>
                    <Button variant="danger"
                      type="button"
                      disabled={busy}
                      onClick={() => remove(webhook)}
                    >
                      Delete
                    </Button>
                  </div>
                </TableCell>
              </TableRow>
            ))}
            {webhooks.length === 0 && (
              <TableRow>
                <TableCell className="p-6 text-ink-muted" colSpan={4}>
                  No webhooks configured.
                </TableCell>
              </TableRow>
            )}
          </tbody>
        </DataTable>
      </Surface>

      {selected && (
        <Surface as="section" className="space-y-3 p-4">
          <div className="flex items-start justify-between gap-4">
            <SectionTitle className="break-all">Deliveries to {selected.url}</SectionTitle>
            <Button variant="secondary" type="button" onClick={() => setSelected(null)}>
              Close
            </Button>
          </div>
          {tested && (
            <Surface role="status" className="space-y-1 p-3 text-sm">
              <p>
                Test ping {tested.delivered ? "delivered" : "failed"}
                {tested.status ? ` · HTTP ${tested.status}` : ""} · {tested.latency_ms} ms
                {tested.error ? ` · ${tested.error}` : ""}
              </p>
              {tested.response_body && (
                <pre className="max-h-48 overflow-auto whitespace-pre-wrap break-all rounded bg-muted/50 p-2 text-xs">
                  {tested.response_body}
                </pre>
              )}
            </Surface>
          )}
          <DataTable className="w-full text-left text-sm">
            <TableHeader>
              <TableRow>
                <TableHeading className="p-2">When</TableHeading>
                <TableHeading className="p-2">Event</TableHeading>
                <TableHeading className="p-2">Result</TableHeading>
                <TableHeading className="p-2">Latency</TableHeading>
              </TableRow>
            </TableHeader>
            <tbody>
              {deliveries.map((delivery) => (
                <TableRow key={delivery.id} className="border-t border-elevation-base-border">
                  <TableCell className="p-2">{when(delivery.created_at_unix_ms)}</TableCell>
                  <TableCell className="p-2">
                    <code>{delivery.event_type}</code>
                  </TableCell>
                  <TableCell className={`p-2 ${delivery.status === "success" ? "" : "text-feedback-danger-foreground"}`}>
                    {delivery.status}
                    {delivery.http_status !== null ? ` · HTTP ${delivery.http_status}` : ""}
                    {delivery.error ? ` · ${delivery.error}` : ""}
                  </TableCell>
                  <TableCell className="p-2">{delivery.latency_ms} ms</TableCell>
                </TableRow>
              ))}
              {deliveries.length === 0 && (
                <TableRow>
                  <TableCell className="p-4 text-ink-muted" colSpan={4}>
                    No deliveries yet.
                  </TableCell>
                </TableRow>
              )}
            </tbody>
          </DataTable>
        </Surface>
      )}
    </main>
  );
}
