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
import {
  Button,
  DataTable,
  FieldLabel,
  PageTitle,
  SectionTitle,
  SelectField,
  Surface,
  TableCell,
  TableHeader,
  TableHeading,
  TableRow,
  TextArea,
  TextInput,
} from "./components";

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
        <PageTitle className="text-foreground">Skills</PageTitle>
        <p className="text-sm text-ink-muted">
          Tools registered for client keys. A skill owned by <code>system</code> is shared by
          every key. Mode <code>on</code> offers it on every chat request of its keys,{" "}
          <code>auto</code> only when the request mentions it, <code>off</code> never.
        </p>
      </header>
      {error && <p className="text-sm text-feedback-danger-foreground">{error}</p>}
      {notice && <p className="text-sm text-feedback-success-foreground">{notice}</p>}

      {settings && (
        <Surface as="section" className="flex flex-wrap items-end gap-4 p-4">
          <FieldLabel className="flex items-center gap-2 text-sm text-foreground">
            <TextInput
              type="checkbox"
              checked={settings.enabled}
              disabled={busy}
              onChange={(event) => void saveSettings({ ...settings, enabled: event.target.checked })}
            />
            Skills enabled
          </FieldLabel>
          <FieldLabel className="flex flex-col gap-1 text-sm text-ink-muted">
            Marketplace
            <SelectField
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
            </SelectField>
          </FieldLabel>
          {page && (
            <p className="text-sm text-ink-muted">
              Popular on this marketplace: {page.popularDefaults.join(", ")}
            </p>
          )}
        </Surface>
      )}

      <Surface as="section" className="flex flex-col gap-3 p-4">
        <SectionTitle className="text-foreground">Install a skill</SectionTitle>
        <div className="grid gap-3 md:grid-cols-2">
          <TextInput
            placeholder="Name"
            value={draft.name}
            onChange={(event) => setDraft({ ...draft, name: event.target.value })}
          />
          <TextInput
            placeholder="Version (1.0.0)"
            value={draft.version}
            onChange={(event) => setDraft({ ...draft, version: event.target.value })}
          />
          <TextInput
            placeholder="Description"
            value={draft.description}
            onChange={(event) => setDraft({ ...draft, description: event.target.value })}
          />
          <TextInput
            placeholder="Client key id (empty: every key)"
            value={draft.apiKeyId}
            onChange={(event) => setDraft({ ...draft, apiKeyId: event.target.value })}
          />
          <TextInput
            placeholder="Handler"
            value={draft.handlerCode}
            onChange={(event) => setDraft({ ...draft, handlerCode: event.target.value })}
          />
          <TextArea
            placeholder='Input schema, e.g. {"path": {"type": "string"}}'
            value={draft.input}
            onChange={(event) => setDraft({ ...draft, input: event.target.value })}
          />
        </div>
        <div>
          <Button variant="secondary" type="submit"
            disabled={busy || !draft.name || !draft.handlerCode}
            onClick={() => void install()}
          >
            Install
          </Button>
        </div>
      </Surface>

      <section className="flex flex-col gap-3">
        <div className="flex flex-wrap items-end gap-3">
          <TextInput
            className="max-w-xs"
            placeholder="Search name, description or tags"
            value={filterDraft.q}
            onChange={(event) => setFilterDraft({ ...filterDraft, q: event.target.value })}
          />
          <SelectField
            className="max-w-[10rem]"
            value={filterDraft.mode}
            onChange={(event) => setFilterDraft({ ...filterDraft, mode: event.target.value })}
          >
            <option value="">Any mode</option>
            {SKILL_MODES.map((mode) => (
              <option key={mode} value={mode}>
                {mode}
              </option>
            ))}
          </SelectField>
          <SelectField
            className="max-w-[10rem]"
            value={filterDraft.source}
            onChange={(event) => setFilterDraft({ ...filterDraft, source: event.target.value })}
          >
            <option value="">Any source</option>
            <option value="local">local</option>
            <option value="skillssh">skills.sh</option>
            <option value="skillsmp">SkillsMP</option>
          </SelectField>
          <Button variant="secondary" type="submit" onClick={() => setFilters({ ...filterDraft, page: 1 })}>
            Filter
          </Button>
        </div>
        <DataTable className="w-full text-left text-sm">
          <TableHeader className="text-ink-muted">
            <TableRow>
              <TableHeading className="py-2">Skill</TableHeading>
              <TableHeading>Owner</TableHeading>
              <TableHeading>Handler</TableHeading>
              <TableHeading>Source</TableHeading>
              <TableHeading>Mode</TableHeading>
              <TableHeading />
            </TableRow>
          </TableHeader>
          <tbody>
            {page?.skills.map((skill) => (
              <TableRow key={skill.id} className="border-t border-elevation-base-border align-top text-foreground">
                <TableCell className="py-2">
                  <div className="font-medium">
                    {skill.name}@{skill.version}
                  </div>
                  <div className="text-ink-muted">{skill.description}</div>
                  {skill.tags.length > 0 && (
                    <div className="text-xs text-ink-muted">{skill.tags.join(", ")}</div>
                  )}
                </TableCell>
                <TableCell>{skill.apiKeyId}</TableCell>
                <TableCell className="max-w-[14rem] truncate" title={skill.handler}>
                  {skill.handler.split("\n")[0]}
                </TableCell>
                <TableCell>{skill.sourceProvider ?? "-"}</TableCell>
                <TableCell>
                  <SelectField
                    value={skill.mode}
                    disabled={busy}
                    onChange={(event) => void changeMode(skill, event.target.value as SkillMode)}
                  >
                    {SKILL_MODES.map((mode) => (
                      <option key={mode} value={mode}>
                        {mode}
                      </option>
                    ))}
                  </SelectField>
                </TableCell>
                <TableCell className="text-right">
                  <Button variant="secondary" type="submit"
                    disabled={busy}
                    onClick={() => void remove(skill)}
                  >
                    Delete
                  </Button>
                </TableCell>
              </TableRow>
            ))}
          </tbody>
        </DataTable>
        {page && page.skills.length === 0 && (
          <p className="text-sm text-ink-muted">No skills match.</p>
        )}
        {page && page.totalPages > 1 && (
          <div className="flex items-center gap-3 text-sm text-ink-muted">
            <Button variant="secondary" type="submit"
              disabled={currentPage <= 1}
              onClick={() => setFilters({ ...filters, page: currentPage - 1 })}
            >
              Previous
            </Button>
            Page {currentPage} of {page.totalPages}
            <Button variant="secondary" type="submit"
              disabled={currentPage >= page.totalPages}
              onClick={() => setFilters({ ...filters, page: currentPage + 1 })}
            >
              Next
            </Button>
          </div>
        )}
      </section>
    </div>
  );
}
