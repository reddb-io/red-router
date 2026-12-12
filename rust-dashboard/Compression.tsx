import { useEffect, useState, type FormEvent } from "react";
import { rustAdminFetch } from "./api/browserClient";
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
  TableCaption,
  TableCell,
  TableHeader,
  TableHeading,
  TableRow,
  TextArea,
  TextInput,
} from "./components";


type DefaultMode = "off" | "lite" | "standard" | "rtk" | "aggressive" | "ultra" | "codex-responses" | "stacked";
const modes: Record<DefaultMode, string> = {
  off: "Off",
  lite: "Lite",
  standard: "Caveman",
  rtk: "RTK",
  aggressive: "Aggressive",
  ultra: "Ultra",
  "codex-responses": "Responses tool outputs",
  stacked: "Stacked (the default combo)",
};
const modeOptions = Object.entries(modes).map(([id, name]) => <option key={id} value={id}>{name}</option>);
type EngineId =
  | "session-dedup"
  | "ccr"
  | "lite"
  | "rtk"
  | "codex-responses"
  | "headroom"
  | "relevance"
  | "caveman"
  | "aggressive"
  | "llmlingua"
  | "ultra";
type Intensity = "lite" | "full" | "ultra";
type RtkIntensity = "minimal" | "standard" | "aggressive";
type Rtk = {
  enabled: boolean;
  intensity: RtkIntensity;
  applyToToolResults: boolean;
  applyToAssistantMessages: boolean;
  enabledFilters: string[];
  disabledFilters: string[];
  maxLinesPerResult: number;
  maxCharsPerResult: number;
  deduplicateThreshold: number;
};
type Language = {
  enabled: boolean;
  defaultLanguage: string;
  autoDetect: boolean;
  enabledPacks: string[];
};
const languages = ["de", "en", "es", "fr", "hu", "id", "it", "ja", "pt-BR", "ru", "zh"];
type Caveman = {
  enabled: boolean;
  compressRoles: string[];
  skipRules: string[];
  minMessageLength: number;
  preservePatterns: string[];
  intensity: Intensity;
};
type Settings = {
  enabled: boolean;
  defaultMode: DefaultMode;
  autoTriggerMode: DefaultMode;
  autoTriggerTokens: number;
  comboOverrides: Record<string, DefaultMode>;
  proactiveConfig: { thresholdRatio: number };
  engines: Partial<Record<EngineId, { enabled: boolean; level?: string }>> | null;
  preserveSystemPrompt: boolean;
  lite: { compressToolResults: boolean; maxToolLength: number | null };
  sessionDedup: { minBlockChars: number };
  caveman: Caveman;
  rtk: Rtk;
  language: Language;
  defaultCombo: "lossless" | "rtk-caveman";
  exclusions: string[];
};
type Draft = {
  aggressive: boolean;
  ultra: boolean;
  headroom: boolean;
  relevance: boolean;
  llmlingua: boolean;
  codexResponses: boolean;
  rtk: boolean;
  rtkLevel: RtkIntensity | "";
  rtkIntensity: RtkIntensity;
  rtkAssistant: boolean;
  rtkMaxLines: string;
  rtkMaxChars: string;
  languageEnabled: boolean;
  languageDefault: string;
  languageAuto: boolean;
  languagePacks: string[];
  defaultCombo: "lossless" | "rtk-caveman";
  enabled: boolean;
  defaultMode: DefaultMode;
  autoTriggerMode: DefaultMode;
  autoTriggerTokens: string;
  comboOverrides: { name: string; mode: DefaultMode }[];
  thresholdRatio: string;
  explicitEngines: boolean;
  sessionDedup: boolean;
  ccr: boolean;
  lite: boolean;
  caveman: boolean;
  cavemanLevel: Intensity | "";
  cavemanStacked: boolean;
  cavemanIntensity: Intensity;
  cavemanAssistant: boolean;
  minMessageLength: string;
  skipRules: string;
  preservePatterns: string;
  preserveSystemPrompt: boolean;
  compressToolResults: boolean;
  maxToolLength: string;
  minBlockChars: string;
  exclusions: string;
};
type ModeStats = { count: number; tokensSaved: number; avgSavingsPct: number; skipped?: number };
type Summary = {
  totalRequests: number;
  totalTokensSaved: number;
  avgSavingsPct: number;
  avgDurationMs: number;
  totalSkipped: number;
  validationFallbacks: number;
  byMode: Record<string, ModeStats>;
  byEngine: Record<string, ModeStats>;
  byProvider: Record<string, { count: number; tokensSaved: number }>;
};
type Since = "24h" | "7d" | "30d" | "all";

const defaults: Settings = {
  enabled: false,
  defaultMode: "off",
  autoTriggerMode: "lite",
  autoTriggerTokens: 0,
  comboOverrides: {},
  proactiveConfig: { thresholdRatio: 0.7 },
  engines: null,
  preserveSystemPrompt: true,
  lite: { compressToolResults: true, maxToolLength: null },
  sessionDedup: { minBlockChars: 80 },
  caveman: {
    enabled: false,
    compressRoles: ["user"],
    skipRules: [],
    minMessageLength: 50,
    preservePatterns: [
      "```[\\s\\S]*?```",
      "`[^`\\n]+`",
      "\\b(https?://\\S+)",
      "(?:^|\\s)(\\.{0,2}/[\\w./\\-]+)",
      "^\\s*(Error|TypeError|RangeError|SyntaxError|ReferenceError):",
      "^\\s+at\\s",
    ],
    intensity: "lite",
  },
  rtk: {
    enabled: false,
    intensity: "minimal",
    applyToToolResults: true,
    applyToAssistantMessages: false,
    enabledFilters: [],
    disabledFilters: [],
    maxLinesPerResult: 120,
    maxCharsPerResult: 12000,
    deduplicateThreshold: 3,
  },
  language: { enabled: false, defaultLanguage: "en", autoDetect: true, enabledPacks: ["en"] },
  defaultCombo: "lossless",
  exclusions: [],
};
/** Stored settings over the defaults, nested blocks included. */
const withDefaults = (stored?: Partial<Settings>): Settings => ({
  ...defaults,
  ...stored,
  proactiveConfig: { ...defaults.proactiveConfig, ...stored?.proactiveConfig },
  caveman: { ...defaults.caveman, ...stored?.caveman },
  rtk: { ...defaults.rtk, ...stored?.rtk },
  language: { ...defaults.language, ...stored?.language },
});
const lines = (text: string) =>
  text
    .split("\n")
    .map((line) => line.trim())
    .filter(Boolean);

function draftOf(settings: Settings): Draft {
  return {
    enabled: settings.enabled,
    defaultMode: settings.defaultMode,
    autoTriggerMode: settings.autoTriggerMode,
    autoTriggerTokens: String(settings.autoTriggerTokens),
    comboOverrides: Object.entries(settings.comboOverrides).map(([name, mode]) => ({ name, mode })),
    thresholdRatio: String(settings.proactiveConfig.thresholdRatio),
    explicitEngines: settings.engines !== null,
    sessionDedup: settings.engines?.["session-dedup"]?.enabled ?? true,
    ccr: settings.engines?.ccr?.enabled ?? false,
    lite: settings.engines?.lite?.enabled ?? true,
    caveman: settings.engines?.caveman?.enabled ?? false,
    cavemanLevel: (settings.engines?.caveman?.level as Intensity | undefined) ?? "",
    aggressive: settings.engines?.aggressive?.enabled ?? false,
    ultra: settings.engines?.ultra?.enabled ?? false,
    headroom: settings.engines?.headroom?.enabled ?? false,
    relevance: settings.engines?.relevance?.enabled ?? false,
    llmlingua: settings.engines?.llmlingua?.enabled ?? false,
    codexResponses: settings.engines?.["codex-responses"]?.enabled ?? false,
    rtk: settings.engines?.rtk?.enabled ?? false,
    rtkLevel: (settings.engines?.rtk?.level as RtkIntensity | undefined) ?? "",
    rtkIntensity: settings.rtk.intensity,
    rtkAssistant: settings.rtk.applyToAssistantMessages,
    rtkMaxLines: settings.rtk.maxLinesPerResult.toString(),
    rtkMaxChars: settings.rtk.maxCharsPerResult.toString(),
    languageEnabled: settings.language.enabled,
    languageDefault: settings.language.defaultLanguage,
    languageAuto: settings.language.autoDetect,
    languagePacks: settings.language.enabledPacks,
    defaultCombo: settings.defaultCombo,
    cavemanStacked: settings.caveman.enabled,
    cavemanIntensity: settings.caveman.intensity,
    cavemanAssistant: settings.caveman.compressRoles.includes("assistant"),
    minMessageLength: settings.caveman.minMessageLength.toString(),
    skipRules: settings.caveman.skipRules.join("\n"),
    preservePatterns: settings.caveman.preservePatterns.join("\n"),
    preserveSystemPrompt: settings.preserveSystemPrompt,
    compressToolResults: settings.lite.compressToolResults,
    maxToolLength: settings.lite.maxToolLength?.toString() ?? "",
    minBlockChars: settings.sessionDedup.minBlockChars.toString(),
    exclusions: settings.exclusions.join("\n"),
  };
}

function settingsOf(draft: Draft, base: Settings): Settings {
  const maxToolLength = draft.maxToolLength.trim();
  const overrides = draft.comboOverrides.map(({ name, mode }) => [name.trim(), mode] as const);
  if (overrides.some(([name]) => !name) || new Set(overrides.map(([name]) => name)).size !== overrides.length) {
    throw new Error("Each override needs a distinct routing combo name.");
  }
  return {
    ...base,
    rtk: {
      ...base.rtk,
      intensity: draft.rtkIntensity,
      applyToAssistantMessages: draft.rtkAssistant,
      maxLinesPerResult: Number(draft.rtkMaxLines.trim() || "120"),
      maxCharsPerResult: Number(draft.rtkMaxChars.trim() || "12000"),
    },
    language: {
      enabled: draft.languageEnabled,
      defaultLanguage: draft.languageDefault,
      autoDetect: draft.languageAuto,
      enabledPacks: draft.languagePacks.length > 0 ? draft.languagePacks : ["en"],
    },
    defaultCombo: draft.defaultCombo,
    enabled: draft.enabled,
    defaultMode: draft.defaultMode,
    autoTriggerMode: draft.autoTriggerMode,
    autoTriggerTokens: Number(draft.autoTriggerTokens),
    comboOverrides: Object.fromEntries(overrides),
    proactiveConfig: { thresholdRatio: Number(draft.thresholdRatio) },
    engines: draft.explicitEngines
      ? {
          "session-dedup": { enabled: draft.sessionDedup },
          ccr: { enabled: draft.ccr },
          lite: { enabled: draft.lite },
          rtk: draft.rtkLevel ? { enabled: draft.rtk, level: draft.rtkLevel } : { enabled: draft.rtk },
          headroom: { enabled: draft.headroom },
          relevance: { enabled: draft.relevance },
          llmlingua: { enabled: draft.llmlingua },
          "codex-responses": { enabled: draft.codexResponses },
          aggressive: { enabled: draft.aggressive },
          ultra: { enabled: draft.ultra },
          caveman: draft.cavemanLevel
            ? { enabled: draft.caveman, level: draft.cavemanLevel }
            : { enabled: draft.caveman },
        }
      : null,
    preserveSystemPrompt: draft.preserveSystemPrompt,
    lite: {
      compressToolResults: draft.compressToolResults,
      maxToolLength: maxToolLength ? Number(maxToolLength) : null,
    },
    sessionDedup: { minBlockChars: Number(draft.minBlockChars.trim() || "80") },
    caveman: {
      enabled: draft.cavemanStacked,
      compressRoles: draft.cavemanAssistant ? ["user", "assistant"] : ["user"],
      skipRules: lines(draft.skipRules),
      minMessageLength: Number(draft.minMessageLength.trim() || "50"),
      preservePatterns: lines(draft.preservePatterns),
      intensity: draft.cavemanIntensity,
    },
    exclusions: lines(draft.exclusions),
  };
}

async function request(path: string, init?: RequestInit) {
  const response = await rustAdminFetch(path, init);
  const body = await response.json().catch(() => ({}));
  if (!response.ok) {
    const message = typeof body?.error === "string" ? body.error : body?.error?.message;
    throw new Error(message || `Request failed (${response.status})`);
  }
  return body;
}

function StatsTable({ title, rows }: { title: string; rows: Record<string, ModeStats> }) {
  const entries = Object.entries(rows);
  if (entries.length === 0) return null;
  return (
    <div className="overflow-x-auto">
      <DataTable className="w-full text-left text-sm">
        <TableCaption className="text-left font-medium">{title}</TableCaption>
        <TableHeader>
          <TableRow>
            <TableHeading>Name</TableHeading>
            <TableHeading>Runs</TableHeading>
            <TableHeading>Tokens saved</TableHeading>
            <TableHeading>Average saving</TableHeading>
            <TableHeading>Without savings</TableHeading>
          </TableRow>
        </TableHeader>
        <tbody>
          {entries.map(([name, stats]) => (
            <TableRow key={name}>
              <TableCell>{name}</TableCell>
              <TableCell>{stats.count.toLocaleString()}</TableCell>
              <TableCell>{stats.tokensSaved.toLocaleString()}</TableCell>
              <TableCell>{stats.avgSavingsPct}%</TableCell>
              <TableCell>{stats.skipped ?? "—"}</TableCell>
            </TableRow>
          ))}
        </tbody>
      </DataTable>
    </div>
  );
}

/** Prompt compression settings and savings (legacy Context & cache > Compression). */
export default function Compression() {
  const [draft, setDraft] = useState<Draft>(draftOf(defaults));
  const [base, setBase] = useState<Settings>(defaults);
  const [loading, setLoading] = useState(true);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");
  const [since, setSince] = useState<Since>("24h");
  const [refresh, setRefresh] = useState(0);
  const [summary, setSummary] = useState<{ key: string; value: Summary | null; error: string }>();
  const update = (values: Partial<Draft>) => setDraft((current) => ({ ...current, ...values }));

  useEffect(() => {
    let active = true;
    request("/api/admin/global-settings")
      .then(({ global_settings }: { global_settings?: Record<string, unknown> }) => {
        if (!active) return;
        const stored = global_settings?.compression as Partial<Settings> | undefined;
        const settings = withDefaults(stored);
        setBase(settings);
        setDraft(draftOf(settings));
      })
      .catch((cause) => {
        if (active) setError(cause instanceof Error ? cause.message : "Could not load settings.");
      })
      .finally(() => {
        if (active) setLoading(false);
      });
    return () => {
      active = false;
    };
  }, []);

  const summaryKey = `${since}:${refresh}`;
  useEffect(() => {
    let active = true;
    request(`/api/admin/analytics/compression?since=${since}`)
      .then((value: Summary) => {
        if (active) setSummary({ key: summaryKey, value, error: "" });
      })
      .catch((cause) => {
        if (active)
          setSummary({
            key: summaryKey,
            value: null,
            error: cause instanceof Error ? cause.message : "Analytics unavailable",
          });
      });
    return () => {
      active = false;
    };
  }, [since, summaryKey]);

  async function save(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    setBusy(true);
    setError("");
    setNotice("");
    try {
      const { value } = await request("/api/admin/global-settings/compression", {
        method: "PUT",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify(settingsOf(draft, base)),
      });
      const saved = value as Partial<Settings>;
      const settings = withDefaults(saved);
      setBase(settings);
      setDraft(draftOf(settings));
      setNotice("Compression settings saved.");
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : "Could not save settings.");
    } finally {
      setBusy(false);
    }
  }

  const current = summary?.key === summaryKey ? summary : null;
  const stats = current?.value;

  return (
    <section className="space-y-6" aria-label="Prompt compression">
      <Surface className="space-y-3 p-4">
        <div>
          <PageTitle>Prompt compression</PageTitle>
          <p className="text-sm text-ink-muted">
            Choose how to shorten prompts before forwarding them. Lite removes redundant whitespace.
            Caveman can remove words. Stacked runs a sequence of engines. With no plan selected,
            enabling compression alone leaves prompts unchanged.
          </p>
        </div>
        {error && (
          <Feedback as="p" role="alert">
            {error}
          </Feedback>
        )}
        {notice && <p role="status">{notice}</p>}
        {loading ? (
          <LoadingStatus>Loading…</LoadingStatus>
        ) : (
          <form onSubmit={(event) => void save(event)} className="space-y-4">
            <FieldLabel className="block">
              <TextInput
                type="checkbox"
                checked={draft.enabled}
                onChange={(event) => update({ enabled: event.target.checked })}
              />{" "}
              Enable prompt compression
            </FieldLabel>
            <FieldLabel className="block">
              <span className="text-sm font-medium">Default mode</span>
              <SelectField
                value={draft.defaultMode}
                disabled={draft.explicitEngines}
                onChange={(event) => update({ defaultMode: event.target.value as DefaultMode })}
              >
                {modeOptions}
              </SelectField>
            </FieldLabel>
            <FieldGroup className="space-y-3">
              <FieldLegend>Automatic compression</FieldLegend>
              <div className="grid gap-3 sm:grid-cols-2">
                <FieldLabel>
                  Input tokens to trigger (0 disables)
                  <TextInput type="number" min={0} step={1} required value={draft.autoTriggerTokens}
                    onChange={(event) => update({ autoTriggerTokens: event.target.value })} />
                </FieldLabel>
                <FieldLabel>
                  Trigger mode
                  <SelectField value={draft.autoTriggerMode}
                    onChange={(event) => update({ autoTriggerMode: event.target.value as DefaultMode })}>
                    {modeOptions}
                  </SelectField>
                </FieldLabel>
              </div>
              <FieldLabel className="block">
                Proactive compaction threshold (0.1–0.99)
                <TextInput type="number" min={0.1} max={0.99} step="any" required value={draft.thresholdRatio}
                  onChange={(event) => update({ thresholdRatio: event.target.value })} />
              </FieldLabel>
              <p className="text-sm text-ink-muted">
                A threshold of 0.7 starts compaction at 70% of the context window remaining after tools.
              </p>
            </FieldGroup>
            <FieldGroup className="space-y-3">
              <FieldLegend>Routing combo overrides</FieldLegend>
              <p className="text-sm text-ink-muted">
                An explicit request header takes priority. A matching combo overrides the automatic trigger and default mode.
              </p>
              {draft.comboOverrides.map((entry, index) => {
                const change = (patch: Partial<typeof entry>) => update({
                  comboOverrides: draft.comboOverrides.map((row, i) => i === index ? { ...row, ...patch } : row),
                });
                return (
                  <div key={index} className="flex flex-wrap items-end gap-2">
                    <FieldLabel>
                      Combo name
                      <TextInput required value={entry.name} onChange={(event) => change({ name: event.target.value })} />
                    </FieldLabel>
                    <FieldLabel>
                      Mode
                      <SelectField value={entry.mode} onChange={(event) => change({ mode: event.target.value as DefaultMode })}>
                        {modeOptions}
                      </SelectField>
                    </FieldLabel>
                    <Button type="button" variant="secondary"
                      onClick={() => update({ comboOverrides: draft.comboOverrides.filter((_, i) => i !== index) })}>
                      Remove
                    </Button>
                  </div>
                );
              })}
              <Button type="button" variant="secondary"
                onClick={() => update({ comboOverrides: [...draft.comboOverrides, { name: "", mode: "lite" }] })}>
                Add combo override
              </Button>
            </FieldGroup>
            <FieldLabel className="block">
              <span className="text-sm font-medium">Default combo (stacked mode and its header)</span>
              <SelectField
                value={draft.defaultCombo}
                onChange={(event) =>
                  update({ defaultCombo: event.target.value as "lossless" | "rtk-caveman" })
                }
              >
                <option value="lossless">Session dedup, then lite</option>
                <option value="rtk-caveman">RTK standard, then caveman full (older installs)</option>
              </SelectField>
            </FieldLabel>
            <FieldGroup className="space-y-2 rounded border border-elevation-base-border p-3">
              <FieldLegend className="text-sm font-medium">Engines</FieldLegend>
              <FieldLabel className="block">
                <TextInput
                  type="checkbox"
                  checked={draft.explicitEngines}
                  onChange={(event) => update({ explicitEngines: event.target.checked })}
                />{" "}
                Choose engines explicitly (overrides the default mode)
              </FieldLabel>
              <FieldLabel className="block">
                <TextInput
                  type="checkbox"
                  checked={draft.sessionDedup}
                  disabled={!draft.explicitEngines}
                  onChange={(event) => update({ sessionDedup: event.target.checked })}
                />{" "}
                Session dedup: replaces repeated multi-line blocks of earlier turns with a reference
              </FieldLabel>
              <FieldLabel className="block">
                <TextInput
                  type="checkbox"
                  checked={draft.ccr}
                  disabled={!draft.explicitEngines}
                  onChange={(event) => update({ ccr: event.target.checked })}
                />{" "}
                CCR: stores large blocks for the key and leaves a retrieve marker, for clients with the omniroute_ccr_retrieve MCP tool
              </FieldLabel>
              <FieldLabel className="block">
                <TextInput
                  type="checkbox"
                  checked={draft.lite}
                  disabled={!draft.explicitEngines}
                  onChange={(event) => update({ lite: event.target.checked })}
                />{" "}
                Lite: whitespace, repeated system prompts and long past tool results
              </FieldLabel>
              <FieldLabel className="block">
                <TextInput
                  type="checkbox"
                  checked={draft.caveman}
                  disabled={!draft.explicitEngines}
                  onChange={(event) => update({ caveman: event.target.checked })}
                />{" "}
                Caveman: rule-based removal of filler (lossy)
              </FieldLabel>
              <FieldLabel className="block">
                <TextInput
                  type="checkbox"
                  checked={draft.rtk}
                  disabled={!draft.explicitEngines}
                  onChange={(event) => update({ rtk: event.target.checked })}
                />{" "}
                RTK: command-aware filtering of tool output (lossy)
              </FieldLabel>
              <FieldLabel className="block">
                <span className="text-sm font-medium">RTK level in the stack</span>
                <SelectField
                  value={draft.rtkLevel}
                  disabled={!draft.explicitEngines || !draft.rtk}
                  onChange={(event) => update({ rtkLevel: event.target.value as RtkIntensity | "" })}
                >
                  <option value="">RTK intensity below</option>
                  <option value="minimal">Minimal</option>
                  <option value="standard">Standard</option>
                  <option value="aggressive">Aggressive</option>
                </SelectField>
              </FieldLabel>
              <FieldLabel className="block">
                <TextInput
                  type="checkbox"
                  checked={draft.codexResponses}
                  disabled={!draft.explicitEngines}
                  onChange={(event) => update({ codexResponses: event.target.checked })}
                />{" "}
                Responses tool outputs: compacts eligible Codex shell, patch, search, build and JSON
                outputs
              </FieldLabel>
              <FieldLabel className="block">
                <TextInput
                  type="checkbox"
                  checked={draft.headroom}
                  disabled={!draft.explicitEngines}
                  onChange={(event) => update({ headroom: event.target.checked })}
                />{" "}
                Headroom: compacts JSON arrays of objects into tables (lossless)
              </FieldLabel>
              <FieldLabel className="block">
                <TextInput
                  type="checkbox"
                  checked={draft.relevance}
                  disabled={!draft.explicitEngines}
                  onChange={(event) => update({ relevance: event.target.checked })}
                />{" "}
                Relevance: keeps the user-message sentences about the last question (lossy)
              </FieldLabel>
              <FieldLabel className="block">
                <TextInput
                  type="checkbox"
                  checked={draft.llmlingua}
                  disabled={!draft.explicitEngines}
                  onChange={(event) => update({ llmlingua: event.target.checked })}
                />{" "}
                LLMLingua: semantic pruning by a local model (no model is loaded, so it passes text
                through)
              </FieldLabel>
              <FieldLabel className="block">
                <TextInput
                  type="checkbox"
                  checked={draft.aggressive}
                  disabled={!draft.explicitEngines}
                  onChange={(event) => update({ aggressive: event.target.checked })}
                />{" "}
                Aggressive: tool-result summaries and aging of older turns (lossy)
              </FieldLabel>
              <FieldLabel className="block">
                <TextInput
                  type="checkbox"
                  checked={draft.ultra}
                  disabled={!draft.explicitEngines}
                  onChange={(event) => update({ ultra: event.target.checked })}
                />{" "}
                Ultra: prunes low-value words from long prose, keeping code and URLs (lossy)
              </FieldLabel>
              <FieldLabel className="block">
                <span className="text-sm font-medium">Caveman level in the stack</span>
                <SelectField
                  value={draft.cavemanLevel}
                  disabled={!draft.explicitEngines || !draft.caveman}
                  onChange={(event) =>
                    update({ cavemanLevel: event.target.value as Intensity | "" })
                  }
                >
                  <option value="">Caveman intensity below</option>
                  <option value="lite">Lite</option>
                  <option value="full">Full</option>
                  <option value="ultra">Ultra</option>
                </SelectField>
              </FieldLabel>
            </FieldGroup>
            <FieldLabel className="block">
              <TextInput
                type="checkbox"
                checked={draft.preserveSystemPrompt}
                onChange={(event) => update({ preserveSystemPrompt: event.target.checked })}
              />{" "}
              Never compress the system prompt
            </FieldLabel>
            <FieldLabel className="block">
              <TextInput
                type="checkbox"
                checked={draft.compressToolResults}
                onChange={(event) => update({ compressToolResults: event.target.checked })}
              />{" "}
              Lite truncates long tool results of past turns
            </FieldLabel>
            <FieldLabel className="block">
              <span className="text-sm font-medium">
                Tool result limit in characters (256 to 1,000,000; blank for 2,000)
              </span>
              <TextInput
                inputMode="numeric"
                value={draft.maxToolLength}
                onChange={(event) => update({ maxToolLength: event.target.value })}
              />
            </FieldLabel>
            <FieldLabel className="block">
              <span className="text-sm font-medium">Smallest deduplicated block in characters</span>
              <TextInput
                inputMode="numeric"
                value={draft.minBlockChars}
                onChange={(event) => update({ minBlockChars: event.target.value })}
              />
            </FieldLabel>
            <FieldGroup className="space-y-2 rounded border border-elevation-base-border p-3">
              <FieldLegend className="text-sm font-medium">Caveman</FieldLegend>
              <FieldLabel className="block">
                <TextInput
                  type="checkbox"
                  checked={draft.cavemanStacked}
                  onChange={(event) => update({ cavemanStacked: event.target.checked })}
                />{" "}
                Run caveman as a stacked step (alone, the Caveman mode always runs it)
              </FieldLabel>
              <FieldLabel className="block">
                <span className="text-sm font-medium">Intensity</span>
                <SelectField
                  value={draft.cavemanIntensity}
                  onChange={(event) => update({ cavemanIntensity: event.target.value as Intensity })}
                >
                  <option value="lite">Lite: filler and pleasantries</option>
                  <option value="full">Full: also stock phrases and articles</option>
                  <option value="ultra">Ultra: also abbreviations</option>
                </SelectField>
              </FieldLabel>
              <FieldLabel className="block">
                <TextInput
                  type="checkbox"
                  checked={draft.cavemanAssistant}
                  onChange={(event) => update({ cavemanAssistant: event.target.checked })}
                />{" "}
                Also compress assistant messages
              </FieldLabel>
              <FieldLabel className="block">
                <span className="text-sm font-medium">Shortest compressed message in characters</span>
                <TextInput
                  inputMode="numeric"
                  value={draft.minMessageLength}
                  onChange={(event) => update({ minMessageLength: event.target.value })}
                />
              </FieldLabel>
              <FieldLabel className="block">
                <span className="text-sm font-medium">Skipped rules, one per line</span>
                <TextArea
                  rows={2}
                  value={draft.skipRules}
                  onChange={(event) => update({ skipRules: event.target.value })}
                />
              </FieldLabel>
              <FieldLabel className="block">
                <span className="text-sm font-medium">
                  Preserved patterns (JavaScript regular expressions), one per line
                </span>
                <TextArea
                  rows={4}
                  value={draft.preservePatterns}
                  onChange={(event) => update({ preservePatterns: event.target.value })}
                />
              </FieldLabel>
            </FieldGroup>
            <FieldGroup className="space-y-2 rounded border border-elevation-base-border p-3">
              <FieldLegend className="text-sm font-medium">Caveman languages</FieldLegend>
              <FieldLabel className="block">
                <TextInput
                  type="checkbox"
                  checked={draft.languageEnabled}
                  onChange={(event) => update({ languageEnabled: event.target.checked })}
                />{" "}
                Use the language settings below (otherwise English)
              </FieldLabel>
              <FieldLabel className="block">
                <TextInput
                  type="checkbox"
                  checked={draft.languageAuto}
                  onChange={(event) => update({ languageAuto: event.target.checked })}
                />{" "}
                Detect the language of each message
              </FieldLabel>
              <FieldLabel className="block">
                <span className="text-sm font-medium">Default language</span>
                <SelectField
                  value={draft.languageDefault}
                  onChange={(event) => update({ languageDefault: event.target.value })}
                >
                  {languages.map((language) => (
                    <option key={language} value={language}>
                      {language}
                    </option>
                  ))}
                </SelectField>
              </FieldLabel>
              <div className="flex flex-wrap gap-3" role="group" aria-label="Enabled packs">
                {languages.map((language) => (
                  <FieldLabel key={language}>
                    <TextInput
                      type="checkbox"
                      checked={draft.languagePacks.includes(language)}
                      onChange={(event) =>
                        update({
                          languagePacks: event.target.checked
                            ? [...draft.languagePacks, language]
                            : draft.languagePacks.filter((pack) => pack !== language),
                        })
                      }
                    />{" "}
                    {language}
                  </FieldLabel>
                ))}
              </div>
            </FieldGroup>
            <FieldGroup className="space-y-2 rounded border border-elevation-base-border p-3">
              <FieldLegend className="text-sm font-medium">RTK</FieldLegend>
              <FieldLabel className="block">
                <span className="text-sm font-medium">Intensity</span>
                <SelectField
                  value={draft.rtkIntensity}
                  onChange={(event) => update({ rtkIntensity: event.target.value as RtkIntensity })}
                >
                  <option value="minimal">Minimal (1.5x the line budget)</option>
                  <option value="standard">Standard</option>
                  <option value="aggressive">Aggressive (half the line budget)</option>
                </SelectField>
              </FieldLabel>
              <FieldLabel className="block">
                <TextInput
                  type="checkbox"
                  checked={draft.rtkAssistant}
                  onChange={(event) => update({ rtkAssistant: event.target.checked })}
                />{" "}
                Also filter assistant messages
              </FieldLabel>
              <FieldLabel className="block">
                <span className="text-sm font-medium">Line budget per tool result</span>
                <TextInput
                  inputMode="numeric"
                  value={draft.rtkMaxLines}
                  onChange={(event) => update({ rtkMaxLines: event.target.value })}
                />
              </FieldLabel>
              <FieldLabel className="block">
                <span className="text-sm font-medium">Character budget per tool result</span>
                <TextInput
                  inputMode="numeric"
                  value={draft.rtkMaxChars}
                  onChange={(event) => update({ rtkMaxChars: event.target.value })}
                />
              </FieldLabel>
            </FieldGroup>
            <FieldLabel className="block">
              <span className="text-sm font-medium">
                Excluded models, one per line (<code>*</code> matches anything)
              </span>
              <TextArea
                rows={4}
                value={draft.exclusions}
                onChange={(event) => update({ exclusions: event.target.value })}
              />
            </FieldLabel>
            <Button type="submit" disabled={busy}>
              {busy ? "Saving…" : "Save"}
            </Button>
          </form>
        )}
      </Surface>

      <Surface className="space-y-3 p-4" aria-label="Compression savings">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <SectionTitle>Savings</SectionTitle>
          <div className="flex items-center gap-2">
            <SelectField
              value={since}
              aria-label="Period"
              onChange={(event) => setSince(event.target.value as Since)}
            >
              <option value="24h">Last 24 hours</option>
              <option value="7d">Last 7 days</option>
              <option value="30d">Last 30 days</option>
              <option value="all">All</option>
            </SelectField>
            <Button variant="secondary"
              type="button"
              onClick={() => setRefresh((value) => value + 1)}
            >
              Refresh
            </Button>
          </div>
        </div>
        {current?.error && (
          <Feedback as="p" role="alert">
            {current.error}
          </Feedback>
        )}
        {!current && <LoadingStatus>Loading savings…</LoadingStatus>}
        {stats && stats.totalRequests === 0 && stats.totalSkipped === 0 && (
          <p>No compressed request in this period.</p>
        )}
        {stats && (stats.totalRequests > 0 || stats.totalSkipped > 0) && (
          <>
            <p className="text-sm">
              {stats.totalRequests.toLocaleString()} compressed request(s) ·{" "}
              {stats.totalTokensSaved.toLocaleString()} estimated tokens saved · {stats.avgSavingsPct}%
              average · {stats.avgDurationMs} ms average · {stats.totalSkipped.toLocaleString()} run(s)
              without savings · {stats.validationFallbacks.toLocaleString()} reverted
            </p>
            <StatsTable title="By mode" rows={stats.byMode} />
            <StatsTable title="By engine" rows={stats.byEngine} />
          </>
        )}
      </Surface>
    </section>
  );
}
