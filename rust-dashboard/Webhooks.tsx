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

const inputClass = "w-full rounded border border-border bg-surface px-3 py-2 text-text-main";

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

  const remove = (webhook: RustWebhook) => {
    if (!window.confirm(`Delete the webhook to “${webhook.url}”?`)) return;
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

  if (loading) return <main className="p-6">Loading webhooks…</main>;
  return (
    <main className="space-y-6 p-4 md:p-6" id="main-content">
      <header>
        <h1 className="text-2xl font-semibold">Webhooks</h1>
        <p className="mt-1 max-w-3xl text-sm text-text-muted">
          Send gateway events to your own endpoint, Slack, Discord or Telegram. Custom webhooks are
          signed with <code>X-Webhook-Signature</code> and retried after server errors; a webhook
          that fails ten times in a row is disabled.
        </p>
      </header>
      {error && (
        <p role="alert" className="rounded border border-error/30 p-3 text-error">
          {error}
        </p>
      )}
      {notice && (
        <p role="status" className="rounded border border-success/30 p-3 text-success">
          {notice}
        </p>
      )}
      {createdSecret && (
        <div role="status" className="space-y-2 rounded border border-warning/30 p-3">
          <p className="text-sm font-medium">Signing secret: copy it now, it is not shown again.</p>
          <code className="block break-all rounded bg-muted/50 p-2 text-sm">{createdSecret}</code>
        </div>
      )}

      <section className="space-y-4 rounded-xl border border-border bg-surface/50 p-4">
        <h2 className="font-semibold">{draft.id ? "Edit webhook" : "Add a webhook"}</h2>
        <div className="grid gap-3 md:grid-cols-3">
          <label className="text-sm">
            Destination
            <select
              className={inputClass}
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
            </select>
          </label>
          <label className="text-sm md:col-span-2">
            {draft.kind === "telegram" ? "Chat id" : "URL"}
            <input
              className={inputClass}
              value={draft.url}
              placeholder={
                draft.kind === "telegram"
                  ? "-1001234567890"
                  : "https://hooks.example.com/red-router"
              }
              onChange={(event) => setDraft({ ...draft, url: event.target.value })}
            />
          </label>
          <label className="text-sm md:col-span-3">
            Description
            <input
              className={inputClass}
              value={draft.description}
              onChange={(event) => setDraft({ ...draft, description: event.target.value })}
            />
          </label>
          {draft.kind === "custom" && (
            <label className="text-sm md:col-span-2">
              Signing secret
              <input
                className={inputClass}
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
            </label>
          )}
          {draft.kind === "custom" && draft.id && draft.hasSecret && (
            <label className="flex items-center gap-2 self-end text-sm">
              <input
                type="checkbox"
                checked={draft.removeSecret}
                onChange={(event) => setDraft({ ...draft, removeSecret: event.target.checked })}
              />
              Remove the signature
            </label>
          )}
          {draft.kind === "telegram" && (
            <label className="text-sm md:col-span-2">
              Bot token
              <input
                className={inputClass}
                type="password"
                autoComplete="off"
                value={draft.botToken}
                placeholder={
                  draft.hasMetadata ? "Leave blank to keep the stored token" : "123456:ABC…"
                }
                onChange={(event) => setDraft({ ...draft, botToken: event.target.value })}
              />
            </label>
          )}
        </div>
        <fieldset className="space-y-2">
          <legend className="text-sm font-medium">Events</legend>
          <label className="flex items-center gap-2 text-sm">
            <input
              type="checkbox"
              checked={draft.allEvents}
              onChange={(event) => setDraft({ ...draft, allEvents: event.target.checked })}
            />
            All events
          </label>
          {!draft.allEvents && (
            <div className="grid gap-2 sm:grid-cols-2 lg:grid-cols-3">
              {rustWebhookEvents.map((event) => (
                <label key={event} className="flex items-center gap-2 text-sm">
                  <input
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
                    <span className="text-xs text-text-muted">(not sent yet)</span>
                  )}
                </label>
              ))}
            </div>
          )}
        </fieldset>
        <div className="flex justify-end gap-2">
          {draft.id && (
            <button type="button" onClick={() => setDraft(emptyDraft)}>
              Cancel
            </button>
          )}
          <button type="button" disabled={busy} onClick={() => void save()}>
            {busy ? "Saving…" : draft.id ? "Save webhook" : "Add webhook"}
          </button>
        </div>
      </section>

      <section className="overflow-x-auto rounded-xl border border-border bg-surface/50">
        <table className="w-full text-left text-sm">
          <thead>
            <tr>
              <th className="p-3">Destination</th>
              <th className="p-3">Events</th>
              <th className="p-3">Last delivery</th>
              <th className="p-3 text-right">Actions</th>
            </tr>
          </thead>
          <tbody>
            {webhooks.map((webhook) => (
              <tr key={webhook.id} className="border-t border-border">
                <td className="p-3">
                  <strong className="break-all">{webhook.url}</strong>
                  <div className="text-xs text-text-muted">
                    {kindLabels[webhook.kind] ?? webhook.kind} ·{" "}
                    {webhook.enabled ? "enabled" : "disabled"}
                    {webhook.description ? ` · ${webhook.description}` : ""}
                  </div>
                </td>
                <td className="p-3">
                  {webhook.events.includes("*") ? "All" : webhook.events.join(", ")}
                </td>
                <td className="p-3">
                  {when(webhook.last_triggered_at_unix_ms)}
                  {webhook.last_status !== null ? ` · HTTP ${webhook.last_status}` : ""}
                  {webhook.failure_count > 0 && (
                    <div className="text-xs text-error">
                      {webhook.failure_count} failure(s) in a row
                    </div>
                  )}
                </td>
                <td className="p-3">
                  <div className="flex flex-wrap justify-end gap-2">
                    <button type="button" disabled={busy} onClick={() => void test(webhook)}>
                      Test
                    </button>
                    <button
                      type="button"
                      disabled={busy}
                      onClick={() => void showDeliveries(webhook)}
                    >
                      Deliveries
                    </button>
                    <button type="button" onClick={() => setDraft(fromWebhook(webhook))}>
                      Edit
                    </button>
                    <button type="button" disabled={busy} onClick={() => void toggle(webhook)}>
                      {webhook.enabled ? "Disable" : "Enable"}
                    </button>
                    <button
                      type="button"
                      className="text-error"
                      disabled={busy}
                      onClick={() => remove(webhook)}
                    >
                      Delete
                    </button>
                  </div>
                </td>
              </tr>
            ))}
            {webhooks.length === 0 && (
              <tr>
                <td className="p-6 text-text-muted" colSpan={4}>
                  No webhooks configured.
                </td>
              </tr>
            )}
          </tbody>
        </table>
      </section>

      {selected && (
        <section className="space-y-3 rounded-xl border border-border bg-surface/50 p-4">
          <div className="flex items-start justify-between gap-4">
            <h2 className="break-all font-semibold">Deliveries to {selected.url}</h2>
            <button type="button" onClick={() => setSelected(null)}>
              Close
            </button>
          </div>
          {tested && (
            <div role="status" className="space-y-1 rounded border border-border p-3 text-sm">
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
            </div>
          )}
          <table className="w-full text-left text-sm">
            <thead>
              <tr>
                <th className="p-2">When</th>
                <th className="p-2">Event</th>
                <th className="p-2">Result</th>
                <th className="p-2">Latency</th>
              </tr>
            </thead>
            <tbody>
              {deliveries.map((delivery) => (
                <tr key={delivery.id} className="border-t border-border">
                  <td className="p-2">{when(delivery.created_at_unix_ms)}</td>
                  <td className="p-2">
                    <code>{delivery.event_type}</code>
                  </td>
                  <td className={`p-2 ${delivery.status === "success" ? "" : "text-error"}`}>
                    {delivery.status}
                    {delivery.http_status !== null ? ` · HTTP ${delivery.http_status}` : ""}
                    {delivery.error ? ` · ${delivery.error}` : ""}
                  </td>
                  <td className="p-2">{delivery.latency_ms} ms</td>
                </tr>
              ))}
              {deliveries.length === 0 && (
                <tr>
                  <td className="p-4 text-text-muted" colSpan={4}>
                    No deliveries yet.
                  </td>
                </tr>
              )}
            </tbody>
          </table>
        </section>
      )}
    </main>
  );
}
