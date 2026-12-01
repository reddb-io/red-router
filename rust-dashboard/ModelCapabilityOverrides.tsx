import { useEffect, useState } from "react";
import { Button, Card } from "./components";
import {
  listCapabilityOverrides,
  removeCapabilityOverride,
  saveCapabilityOverride,
  type CapabilityOverride,
  type CapabilityOverrideKey,
} from "./api/modelCapabilityOverrides";

const keys: readonly [CapabilityOverrideKey, string][] = [
  ["context_length", "Context window"],
  ["max_input_tokens", "Maximum input tokens"],
  ["max_output_tokens", "Maximum output tokens"],
  ["reasoning_efforts", "Reasoning efforts"],
];
const field = "rounded border border-border bg-surface px-3 py-2 text-sm text-text";
const label = (key: CapabilityOverrideKey) => keys.find(([id]) => id === key)?.[1] ?? key;
const display = (row: CapabilityOverride) =>
  Array.isArray(row.value) ? row.value.join(", ") : row.value.toLocaleString();

export default function ModelCapabilityOverrides() {
  const [rows, setRows] = useState<CapabilityOverride[] | null>(null);
  const [draft, setDraft] = useState<{ target: string; key: CapabilityOverrideKey; value: string }>(
    { target: "", key: "max_output_tokens", value: "" }
  );
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");
  const [revision, setRevision] = useState(0);
  useEffect(() => {
    const controller = new AbortController();
    listCapabilityOverrides(controller.signal)
      .then((value) => {
        if (!controller.signal.aborted) {
          setRows(value);
          setError("");
        }
      })
      .catch((cause) => {
        if (!controller.signal.aborted)
          setError(cause instanceof Error ? cause.message : "Could not load overrides");
      });
    return () => controller.abort();
  }, [revision]);
  async function save() {
    setBusy(true);
    setError("");
    setNotice("");
    try {
      if (!draft.target.trim() || !draft.value.trim())
        throw new Error("Target and value are required");
      setRows(
        await saveCapabilityOverride({
          target: draft.target.trim(),
          key: draft.key,
          value: draft.value.trim(),
        })
      );
      setDraft((value) => ({ ...value, value: "" }));
      setNotice("Model capability override saved.");
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : "Could not save override");
    } finally {
      setBusy(false);
    }
  }
  async function remove(row: CapabilityOverride) {
    if (!window.confirm(`Remove the ${label(row.key)} override of “${row.target}”?`)) return;
    setBusy(true);
    setError("");
    setNotice("");
    try {
      setRows(await removeCapabilityOverride(row));
      setNotice("Model capability override removed.");
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : "Could not remove override");
    } finally {
      setBusy(false);
    }
  }
  return (
    <Card
      title="Model capability overrides"
      subtitle="Correct a model’s input and output token limits or its reasoning efforts."
    >
      <p className="mb-3 text-sm text-text-muted">
        An override applies to one exact provider/model target, never to related models or effort
        variants. A context window replaces the catalog window. Input caps refuse prompts above
        them, so a combo falls back to its next target;
        output caps bound the output tokens a request asks for. Any reasoning effort list marks the
        model as reasoning-capable in the catalog. Overrides apply to every organization.
      </p>
      <div className="grid gap-3 md:grid-cols-4">
        <label className="flex flex-col gap-1 text-sm">
          Override target
          <input
            className={field}
            value={draft.target}
            disabled={busy}
            placeholder="provider/model"
            onChange={(event) => setDraft((value) => ({ ...value, target: event.target.value }))}
          />
        </label>
        <label className="flex flex-col gap-1 text-sm">
          Override capability
          <select
            className={field}
            value={draft.key}
            disabled={busy}
            onChange={(event) =>
              setDraft((value) => ({ ...value, key: event.target.value as CapabilityOverrideKey }))
            }
          >
            {keys.map(([id, name]) => (
              <option key={id} value={id}>
                {name}
              </option>
            ))}
          </select>
        </label>
        <label className="flex flex-col gap-1 text-sm">
          Override value
          <input
            className={field}
            value={draft.value}
            disabled={busy}
            placeholder={draft.key === "reasoning_efforts" ? "low,medium,high" : "128000"}
            onChange={(event) => setDraft((value) => ({ ...value, value: event.target.value }))}
          />
        </label>
        <div className="flex items-end gap-2">
          <Button loading={busy} onClick={() => void save()}>
            Save override
          </Button>
          <Button
            variant="outline"
            disabled={busy}
            onClick={() => setRevision((value) => value + 1)}
          >
            Refresh overrides
          </Button>
        </div>
      </div>
      {error && (
        <p role="alert" className="mt-3 text-sm text-error">
          {error}
        </p>
      )}
      {notice && (
        <p role="status" className="mt-3 text-sm">
          {notice}
        </p>
      )}
      {rows && (
        <div className="mt-4 overflow-x-auto">
          <table className="w-full text-left text-sm">
            <thead>
              <tr>
                {["Target", "Capability", "Value", "Updated", "Actions"].map((title) => (
                  <th className="p-2" key={title}>
                    {title}
                  </th>
                ))}
              </tr>
            </thead>
            <tbody>
              {rows.map((row) => (
                <tr key={`${row.target}:${row.key}`} className="border-t border-border">
                  <td className="p-2 font-mono">{row.target}</td>
                  <td className="p-2">{label(row.key)}</td>
                  <td className="p-2 font-mono">{display(row)}</td>
                  <td className="p-2">{row.refreshedAt}</td>
                  <td className="p-2">
                    <div className="flex gap-2">
                      <Button
                        variant="outline"
                        disabled={busy}
                        onClick={() =>
                          setDraft({
                            target: row.target,
                            key: row.key,
                            value: Array.isArray(row.value) ? row.value.join(",") : String(row.value),
                          })
                        }
                      >
                        Edit override
                      </Button>
                      <Button variant="outline" disabled={busy} onClick={() => void remove(row)}>
                        Remove override
                      </Button>
                    </div>
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
          {rows.length === 0 && (
            <p className="py-3 text-sm text-text-muted">No model capability overrides.</p>
          )}
        </div>
      )}
    </Card>
  );
}
