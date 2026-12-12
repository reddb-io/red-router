import { useDashboardDialogs } from "./DashboardDialogs";
import { useCallback, useEffect, useState } from "react";
import { listRustClientKeys, rustUsageSinkFetch, type RustClientKey } from "./api/browserClient";
import type { TransportDescriptor, UsageSink } from "./types/usageSinks";
import {
  Button,
  Feedback,
  FieldGroup,
  FieldLabel,
  FieldLegend,
  LoadingStatus,
  PageTitle,
  SectionTitle,
  SelectField,
  Surface,
  TextArea,
  TextInput,
} from "./components";


type Draft = {
  id: string | null;
  name: string;
  type: string;
  tenantId: string;
  enabled: boolean;
  mode: "instant" | "window";
  windowSec: number;
  keyIds: string[];
  selectedKeys: boolean;
  config: Record<string, string>;
};

type SinkResponse = {
  sinks?: UsageSink[];
  types?: TransportDescriptor[];
  windowSizesSec?: number[];
  valid?: boolean;
  error?: string | { message?: string };
};

async function json(path: string, init?: RequestInit): Promise<SinkResponse> {
  const response = await rustUsageSinkFetch(path, init);
  const value: SinkResponse = await response.json().catch(() => ({}));
  if (!response.ok) {
    const error = value?.error;
    throw new Error(
      typeof error === "string" ? error : error?.message || `Request failed (${response.status})`
    );
  }
  return value;
}

function newDraft(types: TransportDescriptor[], windowSizes: number[], sink?: UsageSink): Draft {
  const type = sink?.type ?? types[0]?.type ?? "";
  const descriptor = types.find((item) => item.type === type);
  return {
    id: sink?.id ?? null,
    name: sink?.name ?? "",
    type,
    tenantId: "",
    enabled: sink?.enabled ?? true,
    mode: sink?.mode ?? "instant",
    windowSec: sink?.windowSec ?? windowSizes[1] ?? windowSizes[0] ?? 900,
    keyIds: sink?.apiKeyIds ?? [],
    selectedKeys: Boolean(sink?.apiKeyIds.length),
    config: Object.fromEntries(
      (descriptor?.fields ?? []).map((field) => [
        field.key,
        field.secret ? "" : String(sink?.config?.[field.key] ?? ""),
      ])
    ),
  };
}

export default function UsageSinks() {
  const { askConfirmation } = useDashboardDialogs();
  const [types, setTypes] = useState<TransportDescriptor[]>([]);
  const [windowSizes, setWindowSizes] = useState<number[]>([]);
  const [sinks, setSinks] = useState<UsageSink[]>([]);
  const [keys, setKeys] = useState<RustClientKey[]>([]);
  const [draft, setDraft] = useState<Draft | null>(null);
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");
  const [busy, setBusy] = useState(false);
  const [loading, setLoading] = useState(true);
  const load = useCallback(async () => {
    const [sinkData, typeData, clientKeys] = await Promise.all([
      json("/api/usage-sinks"),
      json("/api/usage-sinks/types"),
      listRustClientKeys(),
    ]);
    if (!Array.isArray(sinkData.sinks) || !Array.isArray(typeData.types))
      throw new Error("Invalid usage export response");
    setSinks(sinkData.sinks);
    setTypes(typeData.types);
    setWindowSizes(typeData.windowSizesSec ?? []);
    setKeys(clientKeys);
  }, []);

  useEffect(() => {
    void Promise.resolve()
      .then(load)
      .catch((cause) =>
        setError(cause instanceof Error ? cause.message : "Cannot load usage exports")
      )
      .finally(() => setLoading(false));
  }, [load]);

  const perform = async (action: () => Promise<void>) => {
    setBusy(true);
    setError("");
    setNotice("");
    try {
      await action();
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : "Request failed");
    } finally {
      setBusy(false);
    }
  };

  const descriptor = types.find((item) => item.type === draft?.type);
  const save = () => {
    if (!draft || !descriptor) return;
    void perform(async () => {
      if (draft.selectedKeys && draft.keyIds.length === 0)
        throw new Error("Select at least one API key.");
      const config: Record<string, string | boolean> = {};
      for (const field of descriptor.fields) {
        const value = draft.config[field.key] ?? "";
        if (field.type === "boolean") config[field.key] = value === "true";
        else if (value.trim()) config[field.key] = value;
        else if (field.secret && draft.id) config[field.key] = "__stored__";
      }
      const payload = {
        name: draft.name.trim(),
        mode: draft.mode,
        ...(draft.mode === "window" ? { windowSec: draft.windowSec } : {}),
        enabled: draft.enabled,
        apiKeyIds: draft.selectedKeys ? draft.keyIds : [],
        config,
        ...(draft.id
          ? {}
          : {
              type: draft.type,
              ...(draft.tenantId.trim() ? { tenantId: draft.tenantId.trim() } : {}),
            }),
      };
      await json(
        draft.id ? `/api/usage-sinks/${encodeURIComponent(draft.id)}` : "/api/usage-sinks",
        {
          method: draft.id ? "PATCH" : "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify(payload),
        }
      );
      setDraft(null);
      await load();
      setNotice("Usage destination saved.");
    });
  };

  const update = async (
    sink: UsageSink,
    method: "DELETE" | "PATCH" | "POST",
    body?: unknown,
    suffix = ""
  ) => {
    if (method === "DELETE" && !await askConfirmation(`Delete usage destination “${sink.name}”?`)) return;
    void perform(async () => {
      const result = await json(`/api/usage-sinks/${encodeURIComponent(sink.id)}${suffix}`, {
        method,
        ...(body === undefined
          ? {}
          : { headers: { "Content-Type": "application/json" }, body: JSON.stringify(body) }),
      });
      if (suffix && result.valid !== true)
        throw new Error(
          typeof result.error === "string"
            ? result.error
            : result.error?.message || "Destination test failed"
        );
      await load();
      setNotice(suffix ? "Destination test succeeded." : "Usage destination updated.");
    });
  };

  if (loading) return <LoadingStatus className="p-6">Loading usage destinations…</LoadingStatus>;
  return (
    <section className="mx-auto flex max-w-5xl flex-col gap-4 p-6">
      <div className="flex flex-wrap items-center justify-between gap-4">
        <PageTitle>Usage destinations</PageTitle>
        <Button
          type="button"
          disabled={busy || types.length === 0}
          onClick={() => setDraft(newDraft(types, windowSizes))}
        >
          Add destination
        </Button>
      </div>
      <p>Export attributed usage to BigQuery, a signed webhook, RedDB, Amazon SQS, or Kafka.</p>
      {error && (
        <Feedback as="p" role="alert">
          {error}
        </Feedback>
      )}
      {notice && <p role="status">{notice}</p>}
      {draft && (
        <form
          className="flex flex-col gap-4 rounded border border-elevation-base-border p-4"
          onSubmit={(event) => {
            event.preventDefault();
            save();
          }}
        >
          <SectionTitle>
            {draft.id ? "Edit destination" : "New destination"}
          </SectionTitle>
          <FieldLabel>
            Name
            <TextInput
              required
              value={draft.name}
              onChange={(event) => setDraft({ ...draft, name: event.target.value })}
            />
          </FieldLabel>
          <FieldLabel>
            Destination type
            <SelectField
              value={draft.type}
              disabled={Boolean(draft.id)}
              onChange={(event) => {
                const nextType = event.target.value;
                const nextDescriptor = types.find((item) => item.type === nextType);
                setDraft({
                  ...draft,
                  type: nextType,
                  mode: nextDescriptor?.modes?.includes(draft.mode) ? draft.mode : "instant",
                  config: {},
                });
              }}
            >
              {types.map((type) => (
                <option key={type.type} value={type.type}>
                  {type.label}
                </option>
              ))}
            </SelectField>
          </FieldLabel>
          {!draft.id && (
            <FieldLabel>
              Tenant ID (optional)
              <TextInput
                value={draft.tenantId}
                onChange={(event) => setDraft({ ...draft, tenantId: event.target.value })}
              />
            </FieldLabel>
          )}
          {(descriptor?.modes?.length ?? 0) > 1 && (
            <FieldLabel>
              Delivery mode
              <SelectField
                value={draft.mode}
                onChange={(event) =>
                  setDraft({ ...draft, mode: event.target.value as "instant" | "window" })
                }
              >
                <option value="instant">Each usage event</option>
                <option value="window">Aggregated windows</option>
              </SelectField>
            </FieldLabel>
          )}
          {draft.mode === "window" && (
            <FieldLabel>
              Window size
              <SelectField
                value={draft.windowSec}
                onChange={(event) => setDraft({ ...draft, windowSec: Number(event.target.value) })}
              >
                {windowSizes.map((seconds) => (
                  <option key={seconds} value={seconds}>
                    {seconds < 3600 ? `${seconds / 60} minutes` : "1 hour"}
                  </option>
                ))}
              </SelectField>
            </FieldLabel>
          )}
          {descriptor?.fields.map((field) => (
            <FieldLabel key={field.key}>
              {field.labelFallback}
              {field.type === "boolean" ? (
                <TextInput
                  type="checkbox"
                  checked={draft.config[field.key] === "true"}
                  onChange={(event) =>
                    setDraft({
                      ...draft,
                      config: { ...draft.config, [field.key]: String(event.target.checked) },
                    })
                  }
                />
              ) : field.type === "select" ? (
                <SelectField
                  required={field.required}
                  value={draft.config[field.key] ?? ""}
                  onChange={(event) =>
                    setDraft({
                      ...draft,
                      config: { ...draft.config, [field.key]: event.target.value },
                    })
                  }
                >
                  {(field.options ?? []).map((option) => (
                    <option key={option.value} value={option.value}>
                      {option.labelFallback}
                    </option>
                  ))}
                </SelectField>
              ) : field.type === "textarea" ? (
                <TextArea
                  autoComplete="off"
                  required={field.required && !(draft.id && field.secret)}
                  placeholder={
                    draft.id && field.secret
                      ? "Leave blank to keep existing credential"
                      : field.placeholder
                  }
                  value={draft.config[field.key] ?? ""}
                  onChange={(event) =>
                    setDraft({
                      ...draft,
                      config: { ...draft.config, [field.key]: event.target.value },
                    })
                  }
                />
              ) : (
                <TextInput
                  type={field.secret ? "password" : field.type === "number" ? "number" : "text"}
                  autoComplete="off"
                  required={field.required && !(draft.id && field.secret)}
                  placeholder={
                    draft.id && field.secret
                      ? "Leave blank to keep existing credential"
                      : field.placeholder
                  }
                  value={draft.config[field.key] ?? ""}
                  onChange={(event) =>
                    setDraft({
                      ...draft,
                      config: { ...draft.config, [field.key]: event.target.value },
                    })
                  }
                />
              )}
              {field.helpFallback && (
                <span className="block text-sm text-ink-muted">{field.helpFallback}</span>
              )}
            </FieldLabel>
          ))}
          <FieldGroup>
            <FieldLegend>API keys</FieldLegend>
            <FieldLabel>
              <TextInput
                type="checkbox"
                checked={draft.selectedKeys}
                onChange={(event) => setDraft({ ...draft, selectedKeys: event.target.checked })}
              />{" "}
              Limit to selected keys
            </FieldLabel>
            {draft.selectedKeys && (
              <div>
                {keys.map((key) => (
                  <FieldLabel key={key.id} className="block">
                    <TextInput
                      type="checkbox"
                      checked={draft.keyIds.includes(key.id)}
                      onChange={(event) =>
                        setDraft({
                          ...draft,
                          keyIds: event.target.checked
                            ? [...draft.keyIds, key.id]
                            : draft.keyIds.filter((id) => id !== key.id),
                        })
                      }
                    />{" "}
                    {key.label} ({key.id})
                  </FieldLabel>
                ))}
                {draft.keyIds
                  .filter((id) => !keys.some((key) => key.id === id))
                  .map((id) => (
                    <FieldLabel key={id} className="block">
                      <TextInput
                        type="checkbox"
                        checked
                        onChange={() =>
                          setDraft({
                            ...draft,
                            keyIds: draft.keyIds.filter((keyId) => keyId !== id),
                          })
                        }
                      />{" "}
                      Unavailable key ({id})
                    </FieldLabel>
                  ))}
              </div>
            )}
          </FieldGroup>
          <FieldLabel>
            <TextInput
              type="checkbox"
              checked={draft.enabled}
              onChange={(event) => setDraft({ ...draft, enabled: event.target.checked })}
            />{" "}
            Enabled
          </FieldLabel>
          <div className="flex gap-3">
            <Button
              type="submit"
              disabled={busy || !draft.name.trim()}
            >
              Save destination
            </Button>
            <Button variant="secondary" type="button" disabled={busy} onClick={() => setDraft(null)}>
              Cancel
            </Button>
          </div>
        </form>
      )}
      {sinks.length === 0 && !error && <p>No usage destinations configured.</p>}
      {sinks.map((sink) => (
        <Surface as="article" key={sink.id} className="flex flex-col gap-2 p-4">
          <SectionTitle>{sink.name}</SectionTitle>
          <p>
            {sink.typeLabel} · {sink.enabled ? "Enabled" : "Paused"} ·{" "}
            {sink.mode === "window" ? `${(sink.windowSec ?? 0) / 60} minute windows` : "Each event"}
          </p>
          <p>{sink.summary}</p>
          <div className="flex flex-wrap gap-4">
            <Button variant="secondary"
              type="button"
              disabled={busy}
              onClick={() => setDraft(newDraft(types, windowSizes, sink))}
            >
              Edit
            </Button>
            <Button variant="secondary"
              type="button"
              disabled={busy}
              onClick={() => update(sink, "PATCH", { enabled: !sink.enabled })}
            >
              {sink.enabled ? "Pause" : "Enable"}
            </Button>
            <Button variant="secondary" type="button" disabled={busy} onClick={() => update(sink, "POST", {}, "/test")}>
              Send test
            </Button>
            <Button variant="secondary" type="button" disabled={busy} onClick={() => update(sink, "DELETE")}>
              Delete
            </Button>
          </div>
        </Surface>
      ))}
    </section>
  );
}
