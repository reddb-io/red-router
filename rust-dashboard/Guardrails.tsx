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
import {
  Button,
  DataTable,
  FieldLabel,
  PageTitle,
  SectionTitle,
  SelectField,
  TableCell,
  TableHeader,
  TableHeading,
  TableRow,
  TextArea,
  TextInput,
} from "./components";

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
        <PageTitle className="text-foreground">Guardrails</PageTitle>
        <p className="text-sm text-ink-muted">
          Checks that run on every gateway request and answer. Unset switches fall back to the
          environment variable, then to the default.
        </p>
      </header>
      {error && <p className="text-sm text-feedback-danger-foreground">{error}</p>}
      {notice && <p className="text-sm text-feedback-success-foreground">{notice}</p>}

      {listing && (
        <section className="flex flex-col gap-2">
          <SectionTitle className="text-foreground">Registry</SectionTitle>
          <DataTable className="w-full text-sm">
            <TableHeader>
              <TableRow className="text-left text-ink-muted">
                <TableHeading>Guardrail</TableHeading>
                <TableHeading>Stage</TableHeading>
                <TableHeading>Priority</TableHeading>
                <TableHeading>Running</TableHeading>
              </TableRow>
            </TableHeader>
            <tbody>
              {listing.catalog.map((entry) => (
                <TableRow key={entry.id} title={entry.description}>
                  <TableCell>{entry.label}</TableCell>
                  <TableCell>{entry.stage}</TableCell>
                  <TableCell>{entry.defaultPriority}</TableCell>
                  <TableCell>
                    {listing.guardrails.some((item) => item.name === entry.id)
                      ? "yes"
                      : "not ported"}
                  </TableCell>
                </TableRow>
              ))}
            </tbody>
          </DataTable>
        </section>
      )}

      <section className="grid gap-3 md:grid-cols-2">
        <FieldLabel className="flex flex-col gap-1 text-sm">
          PII masking in requests ({listing?.effective.pii_request_redaction ? "on" : "off"})
          <SelectField
            value={tri(draft.pii_request_redaction)}
            onChange={(event) =>
              setDraft({ ...draft, pii_request_redaction: fromTri(event.target.value as Tri) })
            }
          >
            <option value="unset">Environment</option>
            <option value="on">On</option>
            <option value="off">Off</option>
          </SelectField>
        </FieldLabel>
        <FieldLabel className="flex flex-col gap-1 text-sm">
          PII in answers ({listing?.effective.pii_response_sanitization ? "on" : "off"})
          <SelectField
            value={tri(draft.pii_response_sanitization)}
            onChange={(event) =>
              setDraft({ ...draft, pii_response_sanitization: fromTri(event.target.value as Tri) })
            }
          >
            <option value="unset">Environment</option>
            <option value="on">On</option>
            <option value="off">Off</option>
          </SelectField>
        </FieldLabel>
        <FieldLabel className="flex flex-col gap-1 text-sm">
          Answer PII mode ({listing?.effective.pii_response_mode})
          <SelectField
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
          </SelectField>
        </FieldLabel>
        <FieldLabel className="flex flex-col gap-1 text-sm">
          Prompt injection guard ({listing?.effective.injection_guard_mode})
          <SelectField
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
          </SelectField>
        </FieldLabel>
      </section>

      <section className="flex flex-col gap-2">
        <SectionTitle className="text-foreground">Content filter</SectionTitle>
        <FieldLabel className="flex items-center gap-2 text-sm">
          <TextInput
            type="checkbox"
            checked={filterEnabled}
            onChange={(event) => setFilter(event.target.checked, rules)}
          />
          Enabled
        </FieldLabel>
        <DataTable className="w-full text-sm">
          <TableHeader>
            <TableRow className="text-left text-ink-muted">
              <TableHeading>Id</TableHeading>
              <TableHeading>Type</TableHeading>
              <TableHeading>Pattern</TableHeading>
              <TableHeading>Scope</TableHeading>
              <TableHeading>Action</TableHeading>
              <TableHeading>On</TableHeading>
              <TableHeading />
            </TableRow>
          </TableHeader>
          <tbody>
            {rules.map((item, index) => (
              <TableRow key={item.id}>
                <TableCell>{item.label || item.id}</TableCell>
                <TableCell>
                  {item.type}
                  {item.whole_word ? " (whole word)" : ""}
                </TableCell>
                <TableCell className="font-mono">{item.pattern}</TableCell>
                <TableCell>{item.scope}</TableCell>
                <TableCell>{item.action}</TableCell>
                <TableCell>
                  <TextInput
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
                </TableCell>
                <TableCell>
                  <Button variant="secondary" type="submit"
                    onClick={() => setFilter(filterEnabled, rules.filter((_, at) => at !== index))}
                  >
                    Remove
                  </Button>
                </TableCell>
              </TableRow>
            ))}
          </tbody>
        </DataTable>
        <div className="grid gap-2 md:grid-cols-6">
          <TextInput
            placeholder="rule-id"
            value={rule.id}
            onChange={(event) => setRule({ ...rule, id: event.target.value })}
          />
          <SelectField
            value={rule.type}
            onChange={(event) =>
              setRule({ ...rule, type: event.target.value as ContentFilterRule["type"] })
            }
          >
            <option value="keyword">Keyword</option>
            <option value="regex">Regex</option>
          </SelectField>
          <TextInput
            placeholder="pattern"
            value={rule.pattern}
            onChange={(event) => setRule({ ...rule, pattern: event.target.value })}
          />
          <SelectField
            value={rule.scope}
            onChange={(event) =>
              setRule({ ...rule, scope: event.target.value as ContentFilterRule["scope"] })
            }
          >
            <option value="both">Both</option>
            <option value="request">Request</option>
            <option value="response">Response</option>
          </SelectField>
          <SelectField
            value={rule.action}
            onChange={(event) =>
              setRule({ ...rule, action: event.target.value as ContentFilterRule["action"] })
            }
          >
            <option value="block">Block</option>
            <option value="flag">Flag</option>
          </SelectField>
          <Button variant="secondary" type="submit"
            disabled={!rule.id || !rule.pattern}
            onClick={() => {
              setFilter(filterEnabled, [...rules, { ...rule, label: rule.label || rule.id }]);
              setRule(emptyRule);
            }}
          >
            Add rule
          </Button>
        </div>
      </section>

      <section className="flex flex-col gap-2">
        <SectionTitle className="text-foreground">Assignments</SectionTitle>
        <p className="text-sm text-ink-muted">
          Per-guardrail overrides: <code>global</code> entries, then <code>by_key</code> overrides
          by client key id. A guardrail that rewrites traffic only runs when an entry enables it.
        </p>
        <TextArea
          className="font-mono"
          rows={8}
          value={assignmentsText}
          onChange={(event) => setAssignmentsText(event.target.value)}
        />
      </section>

      <div>
        <Button variant="secondary" type="submit" disabled={busy} onClick={() => void save()}>
          Save guardrail settings
        </Button>
      </div>

      <section className="flex flex-col gap-2">
        <SectionTitle className="text-foreground">Events</SectionTitle>
        {!events && <p className="text-sm text-ink-muted">No event store is configured.</p>}
        {events && (
          <>
            <p className="text-sm text-ink-muted">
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
            <DataTable className="w-full text-sm">
              <TableHeader>
                <TableRow className="text-left text-ink-muted">
                  <TableHeading>When</TableHeading>
                  <TableHeading>Guardrail</TableHeading>
                  <TableHeading>Stage</TableHeading>
                  <TableHeading>Action</TableHeading>
                  <TableHeading>Rule</TableHeading>
                  <TableHeading>Key</TableHeading>
                </TableRow>
              </TableHeader>
              <tbody>
                {events.events.map((event) => (
                  <TableRow key={event.id}>
                    <TableCell>{when(event.ts)}</TableCell>
                    <TableCell>{event.guardrailId}</TableCell>
                    <TableCell>{event.stage}</TableCell>
                    <TableCell>{event.action}</TableCell>
                    <TableCell>{event.ruleId ?? ""}</TableCell>
                    <TableCell>{event.apiKeyId ?? ""}</TableCell>
                  </TableRow>
                ))}
              </tbody>
            </DataTable>
          </>
        )}
      </section>
    </div>
  );
}
