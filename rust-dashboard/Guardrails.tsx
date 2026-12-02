import { useCallback, useEffect, useState } from "react";
import {
  getGuardrails,
  listGuardrailEvents,
  saveGuardrailSettings,
  type ContentFilterRule,
  type GuardrailEventPage,
  type GuardrailListing,
  type GuardrailSettings,
  type InjectionGuardMode,
  type PiiResponseMode,
} from "./api/guardrails";

const inputClass = "w-full rounded border border-border bg-surface px-3 py-2 text-text-main";
const buttonClass =
  "rounded border border-border px-3 py-1.5 text-sm text-text-main hover:bg-surface disabled:opacity-50";

type Tri = "unset" | "on" | "off";

const tri = (value: boolean | undefined): Tri =>
  value === undefined ? "unset" : value ? "on" : "off";
const fromTri = (value: Tri): boolean | undefined =>
  value === "unset" ? undefined : value === "on";

const emptyRule: ContentFilterRule = {
  id: "",
  label: "",
  type: "keyword",
  pattern: "",
  scope: "both",
  action: "block",
  enabled: true,
};

function when(unixMs: number): string {
  return new Date(unixMs).toLocaleString();
}

export default function Guardrails() {
  const [listing, setListing] = useState<GuardrailListing | null>(null);
  const [events, setEvents] = useState<GuardrailEventPage | null>(null);
  const [draft, setDraft] = useState<GuardrailSettings>({});
  const [assignmentsText, setAssignmentsText] = useState("{}");
  const [rule, setRule] = useState<ContentFilterRule>(emptyRule);
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");
  const [busy, setBusy] = useState(false);

  const apply = useCallback((value: GuardrailListing) => {
    setListing(value);
    setDraft(value.settings);
    setAssignmentsText(JSON.stringify(value.settings.assignments ?? {}, null, 2));
  }, []);

  useEffect(() => {
    const controller = new AbortController();
    void Promise.all([
      getGuardrails(controller.signal),
      listGuardrailEvents({}, controller.signal).catch(() => null),
    ])
      .then(([value, page]) => {
        apply(value);
        setEvents(page);
      })
      .catch((cause) => {
        if (!controller.signal.aborted)
          setError(cause instanceof Error ? cause.message : "Cannot load guardrails");
      });
    return () => controller.abort();
  }, [apply]);

  const save = async () => {
    setBusy(true);
    setError("");
    setNotice("");
    try {
      const assignments = JSON.parse(assignmentsText || "{}");
      await saveGuardrailSettings({ ...draft, assignments });
      apply(await getGuardrails());
      setNotice("Guardrail settings saved.");
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : "Cannot save guardrail settings");
    } finally {
      setBusy(false);
    }
  };

  const rules = draft.content_filter?.rules ?? [];
  const setFilter = (enabled: boolean, next: ContentFilterRule[]) =>
    setDraft({ ...draft, content_filter: { enabled, rules: next } });
  const filterEnabled = draft.content_filter?.enabled ?? false;

  return (
    <div className="flex flex-col gap-6">
      <header>
        <h1 className="text-xl font-semibold text-text-main">Guardrails</h1>
        <p className="text-sm text-text-muted">
          Checks that run on every gateway request and answer. Unset switches fall back to the
          environment variable, then to the default.
        </p>
      </header>
      {error && <p className="text-sm text-red-500">{error}</p>}
      {notice && <p className="text-sm text-green-600">{notice}</p>}

      {listing && (
        <section className="flex flex-col gap-2">
          <h2 className="font-medium text-text-main">Registry</h2>
          <table className="w-full text-sm">
            <thead>
              <tr className="text-left text-text-muted">
                <th>Guardrail</th>
                <th>Stage</th>
                <th>Priority</th>
                <th>Running</th>
              </tr>
            </thead>
            <tbody>
              {listing.catalog.map((entry) => (
                <tr key={entry.id} title={entry.description}>
                  <td>{entry.label}</td>
                  <td>{entry.stage}</td>
                  <td>{entry.defaultPriority}</td>
                  <td>
                    {listing.guardrails.some((item) => item.name === entry.id)
                      ? "yes"
                      : "not ported"}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </section>
      )}

      <section className="grid gap-3 md:grid-cols-2">
        <label className="flex flex-col gap-1 text-sm">
          PII masking in requests ({listing?.effective.pii_request_redaction ? "on" : "off"})
          <select
            className={inputClass}
            value={tri(draft.pii_request_redaction)}
            onChange={(event) =>
              setDraft({ ...draft, pii_request_redaction: fromTri(event.target.value as Tri) })
            }
          >
            <option value="unset">Environment</option>
            <option value="on">On</option>
            <option value="off">Off</option>
          </select>
        </label>
        <label className="flex flex-col gap-1 text-sm">
          PII in answers ({listing?.effective.pii_response_sanitization ? "on" : "off"})
          <select
            className={inputClass}
            value={tri(draft.pii_response_sanitization)}
            onChange={(event) =>
              setDraft({ ...draft, pii_response_sanitization: fromTri(event.target.value as Tri) })
            }
          >
            <option value="unset">Environment</option>
            <option value="on">On</option>
            <option value="off">Off</option>
          </select>
        </label>
        <label className="flex flex-col gap-1 text-sm">
          Answer PII mode ({listing?.effective.pii_response_mode})
          <select
            className={inputClass}
            value={draft.pii_response_mode ?? "unset"}
            onChange={(event) =>
              setDraft({
                ...draft,
                pii_response_mode:
                  event.target.value === "unset"
                    ? undefined
                    : (event.target.value as PiiResponseMode),
              })
            }
          >
            <option value="unset">Environment</option>
            <option value="redact">Redact</option>
            <option value="warn">Warn</option>
            <option value="block">Block</option>
            <option value="off">Off</option>
          </select>
        </label>
        <label className="flex flex-col gap-1 text-sm">
          Prompt injection guard ({listing?.effective.injection_guard_mode})
          <select
            className={inputClass}
            value={draft.injection_guard_mode ?? "unset"}
            onChange={(event) =>
              setDraft({
                ...draft,
                injection_guard_mode:
                  event.target.value === "unset"
                    ? undefined
                    : (event.target.value as InjectionGuardMode),
              })
            }
          >
            <option value="unset">Environment</option>
            <option value="off">Off</option>
            <option value="log">Log</option>
            <option value="warn">Warn</option>
            <option value="block">Block</option>
          </select>
        </label>
      </section>

      <section className="flex flex-col gap-2">
        <h2 className="font-medium text-text-main">Content filter</h2>
        <label className="flex items-center gap-2 text-sm">
          <input
            type="checkbox"
            checked={filterEnabled}
            onChange={(event) => setFilter(event.target.checked, rules)}
          />
          Enabled
        </label>
        <table className="w-full text-sm">
          <thead>
            <tr className="text-left text-text-muted">
              <th>Id</th>
              <th>Type</th>
              <th>Pattern</th>
              <th>Scope</th>
              <th>Action</th>
              <th>On</th>
              <th />
            </tr>
          </thead>
          <tbody>
            {rules.map((item, index) => (
              <tr key={item.id}>
                <td>{item.label || item.id}</td>
                <td>
                  {item.type}
                  {item.whole_word ? " (whole word)" : ""}
                </td>
                <td className="font-mono">{item.pattern}</td>
                <td>{item.scope}</td>
                <td>{item.action}</td>
                <td>
                  <input
                    type="checkbox"
                    checked={item.enabled}
                    onChange={(event) =>
                      setFilter(
                        filterEnabled,
                        rules.map((other, at) =>
                          at === index ? { ...other, enabled: event.target.checked } : other
                        )
                      )
                    }
                  />
                </td>
                <td>
                  <button
                    className={buttonClass}
                    onClick={() => setFilter(filterEnabled, rules.filter((_, at) => at !== index))}
                  >
                    Remove
                  </button>
                </td>
              </tr>
            ))}
          </tbody>
        </table>
        <div className="grid gap-2 md:grid-cols-6">
          <input
            className={inputClass}
            placeholder="rule-id"
            value={rule.id}
            onChange={(event) => setRule({ ...rule, id: event.target.value })}
          />
          <select
            className={inputClass}
            value={rule.type}
            onChange={(event) =>
              setRule({ ...rule, type: event.target.value as ContentFilterRule["type"] })
            }
          >
            <option value="keyword">Keyword</option>
            <option value="regex">Regex</option>
          </select>
          <input
            className={inputClass}
            placeholder="pattern"
            value={rule.pattern}
            onChange={(event) => setRule({ ...rule, pattern: event.target.value })}
          />
          <select
            className={inputClass}
            value={rule.scope}
            onChange={(event) =>
              setRule({ ...rule, scope: event.target.value as ContentFilterRule["scope"] })
            }
          >
            <option value="both">Both</option>
            <option value="request">Request</option>
            <option value="response">Response</option>
          </select>
          <select
            className={inputClass}
            value={rule.action}
            onChange={(event) =>
              setRule({ ...rule, action: event.target.value as ContentFilterRule["action"] })
            }
          >
            <option value="block">Block</option>
            <option value="flag">Flag</option>
          </select>
          <button
            className={buttonClass}
            disabled={!rule.id || !rule.pattern}
            onClick={() => {
              setFilter(filterEnabled, [...rules, { ...rule, label: rule.label || rule.id }]);
              setRule(emptyRule);
            }}
          >
            Add rule
          </button>
        </div>
      </section>

      <section className="flex flex-col gap-2">
        <h2 className="font-medium text-text-main">Assignments</h2>
        <p className="text-sm text-text-muted">
          Per-guardrail overrides: <code>global</code> entries, then <code>by_key</code> overrides
          by client key id. A guardrail that rewrites traffic only runs when an entry enables it.
        </p>
        <textarea
          className={`${inputClass} font-mono`}
          rows={8}
          value={assignmentsText}
          onChange={(event) => setAssignmentsText(event.target.value)}
        />
      </section>

      <div>
        <button className={buttonClass} disabled={busy} onClick={() => void save()}>
          Save guardrail settings
        </button>
      </div>

      <section className="flex flex-col gap-2">
        <h2 className="font-medium text-text-main">Events</h2>
        {!events && <p className="text-sm text-text-muted">No event store is configured.</p>}
        {events && (
          <>
            <p className="text-sm text-text-muted">
              Last 24 hours:{" "}
              {events.counts24h.length === 0
                ? "none"
                : events.counts24h
                    .map(
                      (count) =>
                        `${count.guardrailId} ${count.block} blocked, ${count.flag} flagged, ${count.mask} masked`
                    )
                    .join("; ")}
              . Kept {events.retentionDays} days.
            </p>
            <table className="w-full text-sm">
              <thead>
                <tr className="text-left text-text-muted">
                  <th>When</th>
                  <th>Guardrail</th>
                  <th>Stage</th>
                  <th>Action</th>
                  <th>Rule</th>
                  <th>Key</th>
                </tr>
              </thead>
              <tbody>
                {events.events.map((event) => (
                  <tr key={event.id}>
                    <td>{when(event.ts)}</td>
                    <td>{event.guardrailId}</td>
                    <td>{event.stage}</td>
                    <td>{event.action}</td>
                    <td>{event.ruleId ?? ""}</td>
                    <td>{event.apiKeyId ?? ""}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </>
        )}
      </section>
    </div>
  );
}
