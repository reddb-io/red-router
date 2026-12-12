import { useDashboardDialogs } from "./DashboardDialogs";
import { useCallback, useEffect, useState } from "react";
import ProviderHeaders from "./ProviderHeaders";
import { Button, Card, Feedback, FieldLabel, SelectField, Surface, TextInput } from "./components";
import {
  listProviderNodes,
  saveProviderNode,
  deleteProviderNode,
  type ProviderNode,
  type ProviderNodeInput,
  type RustProvider,
} from "./api/browserClient";

const empty: ProviderNodeInput = {
  name: "",
  prefix: "",
  protocol: "openai",
  base_url: "",
  chat_path: "",
  models_path: null,
  apply_to_connections: false,
};
const protocols = [
  ["openai", "OpenAI Chat Completions"],
  ["openai-responses", "OpenAI Responses"],
  ["anthropic", "Anthropic Messages"],
  ["gemini", "Gemini"],
  ["openai-embeddings", "OpenAI Embeddings"],
  ["cohere-rerank", "Cohere Rerank"],
] as const;

function sanitizeVibeProxyBaseUrl(baseUrl: string) {
  const base = baseUrl
    .trim()
    .replace(/\/$/, "")
    .replace(/\/chat\/completions$/i, "")
    .replace(/\/completions$/i, "");
  return base.endsWith("/v1") && !base.endsWith("://v1") ? base : `${base}/v1`;
}

export default function ProviderNodes({
  accounts,
  onNodes,
  onUpdated,
}: {
  accounts: RustProvider[];
  onNodes: (nodes: ProviderNode[]) => void;
  onUpdated: () => void;
}) {
  const { askConfirmation } = useDashboardDialogs();
  const [nodes, setNodes] = useState<ProviderNode[]>([]);
  const [editor, setEditor] = useState(false);
  const [editing, setEditing] = useState(false);
  const [id, setId] = useState("");
  const [draft, setDraft] = useState<ProviderNodeInput>(empty);
  const [preset, setPreset] = useState<"" | "vibeproxy-openai">("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [filter, setFilter] = useState("");
  const reload = useCallback(async () => {
    const rows = await listProviderNodes();
    setNodes(rows);
    onNodes(rows);
  }, [onNodes]);
  useEffect(() => {
    let active = true;
    listProviderNodes()
      .then((rows) => {
        if (active) {
          setNodes(rows);
          onNodes(rows);
        }
      })
      .catch((cause) => {
        if (active)
          setError(cause instanceof Error ? cause.message : "Could not load provider definitions");
      });
    return () => {
      active = false;
    };
  }, [onNodes]);
  const linked = (nodeId: string) =>
    accounts.filter((account) => account.node_id === nodeId).length;
  const save = async () => {
    setBusy(true);
    setError("");
    try {
      await saveProviderNode(id.trim(), {
        ...draft,
        name: draft.name.trim(),
        prefix: draft.prefix.trim(),
        base_url:
          preset === "vibeproxy-openai"
            ? sanitizeVibeProxyBaseUrl(draft.base_url)
            : draft.base_url.trim(),
        models_path: draft.models_path?.trim() || null,
      });
      setEditor(false);
      await reload();
      onUpdated();
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : "Could not save provider definition");
    } finally {
      setBusy(false);
    }
  };
  const remove = async (node: ProviderNode) => {
    if (!await askConfirmation(`Remove provider definition “${node.name}”?`)) return;
    setBusy(true);
    setError("");
    try {
      await deleteProviderNode(node.id);
      await reload();
      onUpdated();
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : "Could not remove provider definition");
    } finally {
      setBusy(false);
    }
  };
  const filtered = nodes.filter((node) =>
    `${node.name} ${node.prefix} ${node.base_url}`.toLowerCase().includes(filter.toLowerCase())
  );
  return (
    <Card
      title="Custom provider definitions"
      subtitle="Share an API endpoint and model discovery settings across accounts. Each account keeps its own encrypted credential."
    >
      <div className="flex flex-wrap items-center gap-3">
        <Button
          disabled={busy}
          onClick={() => {
            setEditor(true);
            setEditing(false);
            setId("");
            setDraft({ ...empty });
            setPreset("");
            setError("");
          }}
        >
          Add provider definition
        </Button>
        <span className="text-xs text-ink-muted">{nodes.length} definitions</span>
        {nodes.length > 5 && (
          <TextInput
            aria-label="Filter provider definitions"
            value={filter}
            onChange={(event) => setFilter(event.target.value)}
          />
        )}
      </div>
      {error && (
        <Feedback as="p" role="alert" className="mt-3">
          {error}
        </Feedback>
      )}
      {editor && (
        <form
          className="mt-4 grid gap-3 md:grid-cols-2"
          onSubmit={(event) => {
            event.preventDefault();
            void save();
          }}
        >
          <FieldLabel className="text-xs text-ink-muted md:col-span-2">
            Setup preset
            <SelectField
              value={preset}
              disabled={editing || busy}
              onChange={(event) => {
                const value = event.target.value as "" | "vibeproxy-openai";
                setPreset(value);
                if (value === "vibeproxy-openai") {
                  setId("vibeproxy");
                  setDraft({
                    ...empty,
                    name: "VibeProxy",
                    prefix: "vibeproxy",
                    protocol: "openai",
                    chat_path: "/chat/completions",
                    models_path: "/models",
                  });
                }
              }}
            >
              <option value="">Custom definition</option>
              <option value="vibeproxy-openai">VibeProxy (OpenAI compatible)</option>
            </SelectField>
          </FieldLabel>
          <FieldLabel className="text-xs text-ink-muted">
            Definition ID
            <TextInput
              value={id}
              disabled={editing || busy}
              required
              pattern="[A-Za-z0-9_-]+"
              maxLength={128}
              onChange={(event) => setId(event.target.value)}
            />
          </FieldLabel>
          <FieldLabel className="text-xs text-ink-muted">
            Definition name
            <TextInput
              value={draft.name}
              required
              maxLength={200}
              onChange={(event) => setDraft({ ...draft, name: event.target.value })}
            />
          </FieldLabel>
          <FieldLabel className="text-xs text-ink-muted">
            Provider prefix
            <TextInput
              value={draft.prefix}
              required
              maxLength={64}
              placeholder="company-gateway"
              onChange={(event) => setDraft({ ...draft, prefix: event.target.value })}
            />
          </FieldLabel>
          <FieldLabel className="text-xs text-ink-muted">
            Definition protocol
            <SelectField
              value={draft.protocol}
              onChange={(event) =>
                setDraft({
                  ...draft,
                  protocol: event.target.value as ProviderNodeInput["protocol"],
                })
              }
            >
              {protocols.map(([value, label]) => (
                <option key={value} value={value}>
                  {label}
                </option>
              ))}
            </SelectField>
          </FieldLabel>
          <FieldLabel className="text-xs text-ink-muted md:col-span-2">
            Base URL
            <TextInput
              value={draft.base_url}
              type="url"
              required
              placeholder="https://gateway.example/v1"
              onChange={(event) => setDraft({ ...draft, base_url: event.target.value })}
            />
          </FieldLabel>
          <FieldLabel className="text-xs text-ink-muted">
            Inference path
            <TextInput
              value={draft.chat_path}
              maxLength={500}
              placeholder="Protocol default"
              onChange={(event) => setDraft({ ...draft, chat_path: event.target.value })}
            />
          </FieldLabel>
          <FieldLabel className="text-xs text-ink-muted">
            Model discovery path
            <TextInput
              value={draft.models_path ?? ""}
              maxLength={500}
              placeholder="/models"
              onChange={(event) => setDraft({ ...draft, models_path: event.target.value })}
            />
          </FieldLabel>
          <p className="text-xs text-ink-muted md:col-span-2">
            Paths are appended to the base URL. An account can override its model discovery path.
          </p>
          {editing && linked(id) > 0 && (
            <FieldLabel className="flex items-start gap-2 text-sm md:col-span-2">
              <TextInput
                type="checkbox"
                checked={draft.apply_to_connections ?? false}
                onChange={(event) =>
                  setDraft({ ...draft, apply_to_connections: event.target.checked })
                }
              />
              Apply endpoint, protocol or prefix changes to {linked(id)} linked accounts. Their
              existing credentials will be used at the new endpoint; connection-specific headers
              detach when the destination changes.
            </FieldLabel>
          )}
          <div className="flex gap-2 md:col-span-2">
            <Button type="submit" disabled={busy}>
              {busy ? "Saving…" : "Save provider definition"}
            </Button>
            <Button
              type="button"
              variant="secondary"
              disabled={busy}
              onClick={() => setEditor(false)}
            >
              Cancel definition edit
            </Button>
          </div>
        </form>
      )}
      {editor && editing && (
        <div className="mt-4">
          <ProviderHeaders id={id} scope="definition" />
        </div>
      )}
      <div className="mt-4 space-y-3">
        {filtered.slice(0, 100).map((node) => (
          <Surface
            key={node.id}
            className="flex flex-wrap items-center justify-between gap-3 p-3"
          >
            <div className="min-w-0">
              <p className="text-sm font-medium">
                {node.name} <span className="font-normal text-ink-muted">({node.prefix})</span>
              </p>
              <p className="break-all text-xs text-ink-muted">{node.upstream_url}</p>
              <p className="text-xs text-ink-muted">{linked(node.id)} linked accounts</p>
            </div>
            <div className="flex gap-2">
              <Button
                variant="secondary"
                disabled={busy}
                onClick={() => {
                  setEditor(true);
                  setEditing(true);
                  setPreset("");
                  setId(node.id);
                  setDraft({
                    tenant_id: node.tenant_id,
                    name: node.name,
                    prefix: node.prefix,
                    protocol: node.protocol,
                    base_url: node.base_url,
                    chat_path: node.chat_path,
                    models_path: node.models_path,
                    apply_to_connections: false,
                  });
                  setError("");
                }}
              >
                Edit definition
              </Button>
              <Button
                variant="danger"
                disabled={busy || linked(node.id) > 0}
                title={
                  linked(node.id) ? "Unlink accounts before removing this definition" : undefined
                }
                onClick={() => void remove(node)}
              >
                Remove definition
              </Button>
            </div>
          </Surface>
        ))}
      </div>
      {filtered.length > 100 && (
        <p className="mt-2 text-xs text-ink-muted">
          Showing the first 100 matches. Filter to find a definition.
        </p>
      )}
    </Card>
  );
}
