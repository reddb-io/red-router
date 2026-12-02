import { useEffect, useState, type FormEvent } from "react";
import { rustAdminFetch } from "./api/browserClient";

type DefaultMode = "off" | "lite" | "standard" | "rtk" | "aggressive" | "ultra" | "codex-responses" | "stacked";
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
  caveman: { ...defaults.caveman, ...stored?.caveman },
  rtk: { ...defaults.rtk, ...stored?.rtk },
  language: { ...defaults.language, ...stored?.language },
});
const lines = (text: string) =>
  text
    .split("\n")
    .map((line) => line.trim())
    .filter(Boolean);
const fieldClass = "w-full rounded border border-border bg-surface px-3 py-2 text-text-main";

function draftOf(settings: Settings): Draft {
  return {
    enabled: settings.enabled,
    defaultMode: settings.defaultMode,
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
      <table className="w-full text-left text-sm">
        <caption className="text-left font-medium">{title}</caption>
        <thead>
          <tr>
            <th>Name</th>
            <th>Runs</th>
            <th>Tokens saved</th>
            <th>Average saving</th>
            <th>Without savings</th>
          </tr>
        </thead>
        <tbody>
          {entries.map(([name, stats]) => (
            <tr key={name}>
              <td>{name}</td>
              <td>{stats.count.toLocaleString()}</td>
              <td>{stats.tokensSaved.toLocaleString()}</td>
              <td>{stats.avgSavingsPct}%</td>
              <td>{stats.skipped ?? "—"}</td>
            </tr>
          ))}
        </tbody>
      </table>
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
      <div className="space-y-3 rounded border border-border p-4">
        <div>
          <h2 className="text-lg font-semibold">Prompt compression</h2>
          <p className="text-sm text-text-muted">
            Compression rewrites the request messages before they go upstream. Enabling it alone runs
            nothing: a plan comes from the default mode, the engine map, or a per-request
            <code> x-omniroute-compression </code> or <code>x-red-router-token-saver</code> header.
            Stacked runs the default combo: session dedup, then lite. Caveman is lossy: it drops
            pleasantries, hedges and filler words from user messages.
          </p>
        </div>
        {error && (
          <p role="alert" className="text-error">
            {error}
          </p>
        )}
        {notice && <p role="status">{notice}</p>}
        {loading ? (
          <p>Loading…</p>
        ) : (
          <form onSubmit={(event) => void save(event)} className="space-y-4">
            <label className="block">
              <input
                type="checkbox"
                checked={draft.enabled}
                onChange={(event) => update({ enabled: event.target.checked })}
              />{" "}
              Enable prompt compression
            </label>
            <label className="block">
              <span className="text-sm font-medium">Default mode</span>
              <select
                className={fieldClass}
                value={draft.defaultMode}
                disabled={draft.explicitEngines}
                onChange={(event) => update({ defaultMode: event.target.value as DefaultMode })}
              >
                <option value="off">Off (only per-request headers)</option>
                <option value="lite">Lite</option>
                <option value="standard">Caveman</option>
                <option value="rtk">RTK</option>
                <option value="aggressive">Aggressive</option>
                <option value="ultra">Ultra</option>
                <option value="codex-responses">Responses tool outputs</option>
                <option value="stacked">Stacked (the default combo)</option>
              </select>
            </label>
            <label className="block">
              <span className="text-sm font-medium">Default combo (stacked mode and its header)</span>
              <select
                className={fieldClass}
                value={draft.defaultCombo}
                onChange={(event) =>
                  update({ defaultCombo: event.target.value as "lossless" | "rtk-caveman" })
                }
              >
                <option value="lossless">Session dedup, then lite</option>
                <option value="rtk-caveman">RTK standard, then caveman full (older installs)</option>
              </select>
            </label>
            <fieldset className="space-y-2 rounded border border-border p-3">
              <legend className="text-sm font-medium">Engines</legend>
              <label className="block">
                <input
                  type="checkbox"
                  checked={draft.explicitEngines}
                  onChange={(event) => update({ explicitEngines: event.target.checked })}
                />{" "}
                Choose engines explicitly (overrides the default mode)
              </label>
              <label className="block">
                <input
                  type="checkbox"
                  checked={draft.sessionDedup}
                  disabled={!draft.explicitEngines}
                  onChange={(event) => update({ sessionDedup: event.target.checked })}
                />{" "}
                Session dedup: replaces repeated multi-line blocks of earlier turns with a reference
              </label>
              <label className="block">
                <input
                  type="checkbox"
                  checked={draft.ccr}
                  disabled={!draft.explicitEngines}
                  onChange={(event) => update({ ccr: event.target.checked })}
                />{" "}
                CCR: stores large blocks for the key and leaves a retrieve marker, for clients with the omniroute_ccr_retrieve MCP tool
              </label>
              <label className="block">
                <input
                  type="checkbox"
                  checked={draft.lite}
                  disabled={!draft.explicitEngines}
                  onChange={(event) => update({ lite: event.target.checked })}
                />{" "}
                Lite: whitespace, repeated system prompts and long past tool results
              </label>
              <label className="block">
                <input
                  type="checkbox"
                  checked={draft.caveman}
                  disabled={!draft.explicitEngines}
                  onChange={(event) => update({ caveman: event.target.checked })}
                />{" "}
                Caveman: rule-based removal of filler (lossy)
              </label>
              <label className="block">
                <input
                  type="checkbox"
                  checked={draft.rtk}
                  disabled={!draft.explicitEngines}
                  onChange={(event) => update({ rtk: event.target.checked })}
                />{" "}
                RTK: command-aware filtering of tool output (lossy)
              </label>
              <label className="block">
                <span className="text-sm font-medium">RTK level in the stack</span>
                <select
                  className={fieldClass}
                  value={draft.rtkLevel}
                  disabled={!draft.explicitEngines || !draft.rtk}
                  onChange={(event) => update({ rtkLevel: event.target.value as RtkIntensity | "" })}
                >
                  <option value="">RTK intensity below</option>
                  <option value="minimal">Minimal</option>
                  <option value="standard">Standard</option>
                  <option value="aggressive">Aggressive</option>
                </select>
              </label>
              <label className="block">
                <input
                  type="checkbox"
                  checked={draft.codexResponses}
                  disabled={!draft.explicitEngines}
                  onChange={(event) => update({ codexResponses: event.target.checked })}
                />{" "}
                Responses tool outputs: compacts eligible Codex shell, patch, search, build and JSON
                outputs
              </label>
              <label className="block">
                <input
                  type="checkbox"
                  checked={draft.headroom}
                  disabled={!draft.explicitEngines}
                  onChange={(event) => update({ headroom: event.target.checked })}
                />{" "}
                Headroom: compacts JSON arrays of objects into tables (lossless)
              </label>
              <label className="block">
                <input
                  type="checkbox"
                  checked={draft.relevance}
                  disabled={!draft.explicitEngines}
                  onChange={(event) => update({ relevance: event.target.checked })}
                />{" "}
                Relevance: keeps the user-message sentences about the last question (lossy)
              </label>
              <label className="block">
                <input
                  type="checkbox"
                  checked={draft.llmlingua}
                  disabled={!draft.explicitEngines}
                  onChange={(event) => update({ llmlingua: event.target.checked })}
                />{" "}
                LLMLingua: semantic pruning by a local model (no model is loaded, so it passes text
                through)
              </label>
              <label className="block">
                <input
                  type="checkbox"
                  checked={draft.aggressive}
                  disabled={!draft.explicitEngines}
                  onChange={(event) => update({ aggressive: event.target.checked })}
                />{" "}
                Aggressive: tool-result summaries and aging of older turns (lossy)
              </label>
              <label className="block">
                <input
                  type="checkbox"
                  checked={draft.ultra}
                  disabled={!draft.explicitEngines}
                  onChange={(event) => update({ ultra: event.target.checked })}
                />{" "}
                Ultra: prunes low-value words from long prose, keeping code and URLs (lossy)
              </label>
              <label className="block">
                <span className="text-sm font-medium">Caveman level in the stack</span>
                <select
                  className={fieldClass}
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
                </select>
              </label>
            </fieldset>
            <label className="block">
              <input
                type="checkbox"
                checked={draft.preserveSystemPrompt}
                onChange={(event) => update({ preserveSystemPrompt: event.target.checked })}
              />{" "}
              Never compress the system prompt
            </label>
            <label className="block">
              <input
                type="checkbox"
                checked={draft.compressToolResults}
                onChange={(event) => update({ compressToolResults: event.target.checked })}
              />{" "}
              Lite truncates long tool results of past turns
            </label>
            <label className="block">
              <span className="text-sm font-medium">
                Tool result limit in characters (256 to 1,000,000; blank for 2,000)
              </span>
              <input
                className={fieldClass}
                inputMode="numeric"
                value={draft.maxToolLength}
                onChange={(event) => update({ maxToolLength: event.target.value })}
              />
            </label>
            <label className="block">
              <span className="text-sm font-medium">Smallest deduplicated block in characters</span>
              <input
                className={fieldClass}
                inputMode="numeric"
                value={draft.minBlockChars}
                onChange={(event) => update({ minBlockChars: event.target.value })}
              />
            </label>
            <fieldset className="space-y-2 rounded border border-border p-3">
              <legend className="text-sm font-medium">Caveman</legend>
              <label className="block">
                <input
                  type="checkbox"
                  checked={draft.cavemanStacked}
                  onChange={(event) => update({ cavemanStacked: event.target.checked })}
                />{" "}
                Run caveman as a stacked step (alone, the Caveman mode always runs it)
              </label>
              <label className="block">
                <span className="text-sm font-medium">Intensity</span>
                <select
                  className={fieldClass}
                  value={draft.cavemanIntensity}
                  onChange={(event) => update({ cavemanIntensity: event.target.value as Intensity })}
                >
                  <option value="lite">Lite: filler and pleasantries</option>
                  <option value="full">Full: also stock phrases and articles</option>
                  <option value="ultra">Ultra: also abbreviations</option>
                </select>
              </label>
              <label className="block">
                <input
                  type="checkbox"
                  checked={draft.cavemanAssistant}
                  onChange={(event) => update({ cavemanAssistant: event.target.checked })}
                />{" "}
                Also compress assistant messages
              </label>
              <label className="block">
                <span className="text-sm font-medium">Shortest compressed message in characters</span>
                <input
                  className={fieldClass}
                  inputMode="numeric"
                  value={draft.minMessageLength}
                  onChange={(event) => update({ minMessageLength: event.target.value })}
                />
              </label>
              <label className="block">
                <span className="text-sm font-medium">Skipped rules, one per line</span>
                <textarea
                  className={fieldClass}
                  rows={2}
                  value={draft.skipRules}
                  onChange={(event) => update({ skipRules: event.target.value })}
                />
              </label>
              <label className="block">
                <span className="text-sm font-medium">
                  Preserved patterns (JavaScript regular expressions), one per line
                </span>
                <textarea
                  className={fieldClass}
                  rows={4}
                  value={draft.preservePatterns}
                  onChange={(event) => update({ preservePatterns: event.target.value })}
                />
              </label>
            </fieldset>
            <fieldset className="space-y-2 rounded border border-border p-3">
              <legend className="text-sm font-medium">Caveman languages</legend>
              <label className="block">
                <input
                  type="checkbox"
                  checked={draft.languageEnabled}
                  onChange={(event) => update({ languageEnabled: event.target.checked })}
                />{" "}
                Use the language settings below (otherwise English)
              </label>
              <label className="block">
                <input
                  type="checkbox"
                  checked={draft.languageAuto}
                  onChange={(event) => update({ languageAuto: event.target.checked })}
                />{" "}
                Detect the language of each message
              </label>
              <label className="block">
                <span className="text-sm font-medium">Default language</span>
                <select
                  className={fieldClass}
                  value={draft.languageDefault}
                  onChange={(event) => update({ languageDefault: event.target.value })}
                >
                  {languages.map((language) => (
                    <option key={language} value={language}>
                      {language}
                    </option>
                  ))}
                </select>
              </label>
              <div className="flex flex-wrap gap-3" role="group" aria-label="Enabled packs">
                {languages.map((language) => (
                  <label key={language}>
                    <input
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
                  </label>
                ))}
              </div>
            </fieldset>
            <fieldset className="space-y-2 rounded border border-border p-3">
              <legend className="text-sm font-medium">RTK</legend>
              <label className="block">
                <span className="text-sm font-medium">Intensity</span>
                <select
                  className={fieldClass}
                  value={draft.rtkIntensity}
                  onChange={(event) => update({ rtkIntensity: event.target.value as RtkIntensity })}
                >
                  <option value="minimal">Minimal (1.5x the line budget)</option>
                  <option value="standard">Standard</option>
                  <option value="aggressive">Aggressive (half the line budget)</option>
                </select>
              </label>
              <label className="block">
                <input
                  type="checkbox"
                  checked={draft.rtkAssistant}
                  onChange={(event) => update({ rtkAssistant: event.target.checked })}
                />{" "}
                Also filter assistant messages
              </label>
              <label className="block">
                <span className="text-sm font-medium">Line budget per tool result</span>
                <input
                  className={fieldClass}
                  inputMode="numeric"
                  value={draft.rtkMaxLines}
                  onChange={(event) => update({ rtkMaxLines: event.target.value })}
                />
              </label>
              <label className="block">
                <span className="text-sm font-medium">Character budget per tool result</span>
                <input
                  className={fieldClass}
                  inputMode="numeric"
                  value={draft.rtkMaxChars}
                  onChange={(event) => update({ rtkMaxChars: event.target.value })}
                />
              </label>
            </fieldset>
            <label className="block">
              <span className="text-sm font-medium">
                Excluded models, one per line (<code>*</code> matches anything)
              </span>
              <textarea
                className={fieldClass}
                rows={4}
                value={draft.exclusions}
                onChange={(event) => update({ exclusions: event.target.value })}
              />
            </label>
            <button type="submit" className="rounded border border-border px-3 py-2" disabled={busy}>
              {busy ? "Saving…" : "Save"}
            </button>
          </form>
        )}
      </div>

      <div className="space-y-3 rounded border border-border p-4" aria-label="Compression savings">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <h2 className="text-lg font-semibold">Savings</h2>
          <div className="flex items-center gap-2">
            <select
              className="rounded border border-border bg-surface px-3 py-2"
              value={since}
              aria-label="Period"
              onChange={(event) => setSince(event.target.value as Since)}
            >
              <option value="24h">Last 24 hours</option>
              <option value="7d">Last 7 days</option>
              <option value="30d">Last 30 days</option>
              <option value="all">All</option>
            </select>
            <button
              type="button"
              className="rounded border border-border px-3 py-2"
              onClick={() => setRefresh((value) => value + 1)}
            >
              Refresh
            </button>
          </div>
        </div>
        {current?.error && (
          <p role="alert" className="text-error">
            {current.error}
          </p>
        )}
        {!current && <p>Loading savings…</p>}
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
      </div>
    </section>
  );
}
