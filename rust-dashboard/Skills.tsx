import { useEffect, useState } from "react";
import {
  SKILL_MODES,
  deleteSkill,
  getSkillsSettings,
  installSkill,
  listSkills,
  saveSkillsSettings,
  setSkillMode,
  type Skill,
  type SkillFilters,
  type SkillMode,
  type SkillPage,
  type SkillsSettings,
} from "./api/skills";

const inputClass = "w-full rounded border border-border bg-surface px-3 py-2 text-text-main";
const buttonClass =
  "rounded border border-border px-3 py-1.5 text-sm text-text-main hover:bg-surface disabled:opacity-50";

const emptyDraft = {
  name: "",
  version: "1.0.0",
  description: "",
  apiKeyId: "",
  handlerCode: "",
  input: "{}",
};

export default function Skills() {
  const [settings, setSettings] = useState<SkillsSettings | null>(null);
  const [filters, setFilters] = useState<SkillFilters>({ page: 1 });
  const [filterDraft, setFilterDraft] = useState({ q: "", mode: "", source: "" });
  const [page, setPage] = useState<SkillPage | null>(null);
  const [draft, setDraft] = useState(emptyDraft);
  const [revision, setRevision] = useState(0);
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    const controller = new AbortController();
    void getSkillsSettings(controller.signal)
      .then(setSettings)
      .catch((cause) => {
        if (!controller.signal.aborted)
          setError(cause instanceof Error ? cause.message : "Cannot load skills settings");
      });
    return () => controller.abort();
  }, [revision]);

  useEffect(() => {
    const controller = new AbortController();
    void listSkills(filters, controller.signal)
      .then(setPage)
      .catch((cause) => {
        if (!controller.signal.aborted)
          setError(cause instanceof Error ? cause.message : "Cannot load skills");
      });
    return () => controller.abort();
  }, [filters, revision]);

  const run = async (action: () => Promise<void>, done: string) => {
    setBusy(true);
    setError("");
    setNotice("");
    try {
      await action();
      setNotice(done);
      setRevision((value) => value + 1);
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : "Request failed");
    } finally {
      setBusy(false);
    }
  };

  const saveSettings = (next: SkillsSettings) =>
    run(() => saveSkillsSettings(next), "Skills settings saved.");

  const install = () =>
    run(async () => {
      let input: unknown;
      try {
        input = JSON.parse(draft.input || "{}");
      } catch {
        throw new Error("The input schema must be JSON.");
      }
      if (!input || typeof input !== "object" || Array.isArray(input))
        throw new Error("The input schema must be a JSON object.");
      await installSkill({ ...draft, input: input as Record<string, unknown> });
      setDraft(emptyDraft);
    }, "Skill installed.");

  const changeMode = (skill: Skill, mode: SkillMode) =>
    run(() => setSkillMode(skill.id, mode), `${skill.name} is now ${mode}.`);

  const remove = (skill: Skill) => run(() => deleteSkill(skill.id), `${skill.name} deleted.`);

  const currentPage = page?.page ?? 1;

  return (
    <div className="flex flex-col gap-6">
      <header>
        <h1 className="text-xl font-semibold text-text-main">Skills</h1>
        <p className="text-sm text-text-muted">
          Tools registered for client keys. A skill owned by <code>system</code> is shared by
          every key. Mode <code>on</code> offers it on every chat request of its keys,{" "}
          <code>auto</code> only when the request mentions it, <code>off</code> never.
        </p>
      </header>
      {error && <p className="text-sm text-red-500">{error}</p>}
      {notice && <p className="text-sm text-green-600">{notice}</p>}

      {settings && (
        <section className="flex flex-wrap items-end gap-4 rounded border border-border p-4">
          <label className="flex items-center gap-2 text-sm text-text-main">
            <input
              type="checkbox"
              checked={settings.enabled}
              disabled={busy}
              onChange={(event) => void saveSettings({ ...settings, enabled: event.target.checked })}
            />
            Skills enabled
          </label>
          <label className="flex flex-col gap-1 text-sm text-text-muted">
            Marketplace
            <select
              className={inputClass}
              value={settings.provider}
              disabled={busy}
              onChange={(event) =>
                void saveSettings({
                  ...settings,
                  provider: event.target.value as SkillsSettings["provider"],
                })
              }
            >
              <option value="skillssh">skills.sh</option>
              <option value="skillsmp">SkillsMP</option>
            </select>
          </label>
          {page && (
            <p className="text-sm text-text-muted">
              Popular on this marketplace: {page.popularDefaults.join(", ")}
            </p>
          )}
        </section>
      )}

      <section className="flex flex-col gap-3 rounded border border-border p-4">
        <h2 className="font-medium text-text-main">Install a skill</h2>
        <div className="grid gap-3 md:grid-cols-2">
          <input
            className={inputClass}
            placeholder="Name"
            value={draft.name}
            onChange={(event) => setDraft({ ...draft, name: event.target.value })}
          />
          <input
            className={inputClass}
            placeholder="Version (1.0.0)"
            value={draft.version}
            onChange={(event) => setDraft({ ...draft, version: event.target.value })}
          />
          <input
            className={inputClass}
            placeholder="Description"
            value={draft.description}
            onChange={(event) => setDraft({ ...draft, description: event.target.value })}
          />
          <input
            className={inputClass}
            placeholder="Client key id (empty: every key)"
            value={draft.apiKeyId}
            onChange={(event) => setDraft({ ...draft, apiKeyId: event.target.value })}
          />
          <input
            className={inputClass}
            placeholder="Handler"
            value={draft.handlerCode}
            onChange={(event) => setDraft({ ...draft, handlerCode: event.target.value })}
          />
          <textarea
            className={inputClass}
            placeholder='Input schema, e.g. {"path": {"type": "string"}}'
            value={draft.input}
            onChange={(event) => setDraft({ ...draft, input: event.target.value })}
          />
        </div>
        <div>
          <button
            className={buttonClass}
            disabled={busy || !draft.name || !draft.handlerCode}
            onClick={() => void install()}
          >
            Install
          </button>
        </div>
      </section>

      <section className="flex flex-col gap-3">
        <div className="flex flex-wrap items-end gap-3">
          <input
            className={`${inputClass} max-w-xs`}
            placeholder="Search name, description or tags"
            value={filterDraft.q}
            onChange={(event) => setFilterDraft({ ...filterDraft, q: event.target.value })}
          />
          <select
            className={`${inputClass} max-w-[10rem]`}
            value={filterDraft.mode}
            onChange={(event) => setFilterDraft({ ...filterDraft, mode: event.target.value })}
          >
            <option value="">Any mode</option>
            {SKILL_MODES.map((mode) => (
              <option key={mode} value={mode}>
                {mode}
              </option>
            ))}
          </select>
          <select
            className={`${inputClass} max-w-[10rem]`}
            value={filterDraft.source}
            onChange={(event) => setFilterDraft({ ...filterDraft, source: event.target.value })}
          >
            <option value="">Any source</option>
            <option value="local">local</option>
            <option value="skillssh">skills.sh</option>
            <option value="skillsmp">SkillsMP</option>
          </select>
          <button className={buttonClass} onClick={() => setFilters({ ...filterDraft, page: 1 })}>
            Filter
          </button>
        </div>
        <table className="w-full text-left text-sm">
          <thead className="text-text-muted">
            <tr>
              <th className="py-2">Skill</th>
              <th>Owner</th>
              <th>Handler</th>
              <th>Source</th>
              <th>Mode</th>
              <th />
            </tr>
          </thead>
          <tbody>
            {page?.skills.map((skill) => (
              <tr key={skill.id} className="border-t border-border align-top text-text-main">
                <td className="py-2">
                  <div className="font-medium">
                    {skill.name}@{skill.version}
                  </div>
                  <div className="text-text-muted">{skill.description}</div>
                  {skill.tags.length > 0 && (
                    <div className="text-xs text-text-muted">{skill.tags.join(", ")}</div>
                  )}
                </td>
                <td>{skill.apiKeyId}</td>
                <td className="max-w-[14rem] truncate" title={skill.handler}>
                  {skill.handler.split("\n")[0]}
                </td>
                <td>{skill.sourceProvider ?? "-"}</td>
                <td>
                  <select
                    className={inputClass}
                    value={skill.mode}
                    disabled={busy}
                    onChange={(event) => void changeMode(skill, event.target.value as SkillMode)}
                  >
                    {SKILL_MODES.map((mode) => (
                      <option key={mode} value={mode}>
                        {mode}
                      </option>
                    ))}
                  </select>
                </td>
                <td className="text-right">
                  <button
                    className={buttonClass}
                    disabled={busy}
                    onClick={() => void remove(skill)}
                  >
                    Delete
                  </button>
                </td>
              </tr>
            ))}
          </tbody>
        </table>
        {page && page.skills.length === 0 && (
          <p className="text-sm text-text-muted">No skills match.</p>
        )}
        {page && page.totalPages > 1 && (
          <div className="flex items-center gap-3 text-sm text-text-muted">
            <button
              className={buttonClass}
              disabled={currentPage <= 1}
              onClick={() => setFilters({ ...filters, page: currentPage - 1 })}
            >
              Previous
            </button>
            Page {currentPage} of {page.totalPages}
            <button
              className={buttonClass}
              disabled={currentPage >= page.totalPages}
              onClick={() => setFilters({ ...filters, page: currentPage + 1 })}
            >
              Next
            </button>
          </div>
        )}
      </section>
    </div>
  );
}
