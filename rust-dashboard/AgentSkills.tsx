import { useCallback, useEffect, useState } from "react";
import {
  COVERAGE_CATEGORIES,
  getAgentSkill,
  listAgentSkills,
  type AgentSkillCatalog,
  type SkillCategory,
} from "./api/agentSkills";
import {
  Badge,
  Button,
  Card,
  Dialog,
  DialogClose,
  EmptyState,
  Feedback,
  FieldLabel,
  Link,
  LoadingStatus,
  Meter,
  PageTitle,
  SectionTitle,
  SelectField,
  TextArea,
  TextInput,
} from "./components";

const labels = { all: "All", api: "API", cli: "CLI", config: "Config", external: "External" };
const filters = ["all", ...COVERAGE_CATEGORIES, "external"] as const;

function useResource<T>(load: (signal: AbortSignal) => Promise<T>) {
  const [data, setData] = useState<T | null>(null);
  const [error, setError] = useState("");
  const [revision, setRevision] = useState(0);

  useEffect(() => {
    const controller = new AbortController();
    const { signal } = controller;
    void load(signal).then(
      (result) => {
        if (!signal.aborted) setData(result);
      },
      (cause) => {
        if (!signal.aborted) {
          setError(cause instanceof Error ? cause.message : "Request failed");
        }
      }
    );
    return () => controller.abort();
  }, [load, revision]);

  function reload() {
    setError("");
    setData(null);
    setRevision((n) => n + 1);
  }

  return { data, error, reload };
}

function RequestError({ error, retry }: { error: string; retry: () => void }) {
  return (
    <div className="space-y-3">
      <Feedback>{error}</Feedback>
      <Button type="button" variant="secondary" onClick={retry}>
        Retry
      </Button>
    </div>
  );
}

function CopyButton({ label, text }: { label: string; text: string }) {
  const [notice, setNotice] = useState("");
  const copy = async () => {
    try {
      await navigator.clipboard.writeText(text);
      setNotice("Copied.");
    } catch {
      setNotice("Select the text and copy it manually.");
    }
  };
  return (
    <div className="flex flex-wrap items-center gap-2">
      <Button type="button" size="sm" variant="secondary" onClick={() => void copy()}>
        {label}
      </Button>
      {notice && <span role="status" className="text-xs text-ink-muted">{notice}</span>}
    </div>
  );
}

function Coverage({ coverage }: Pick<AgentSkillCatalog, "coverage">) {
  const available = COVERAGE_CATEGORIES.reduce((sum, key) => sum + coverage[key].have, 0);
  const total = COVERAGE_CATEGORIES.reduce((sum, key) => sum + coverage[key].total, 0);
  return (
    <Card
      title="RedRouter coverage"
      subtitle={available + " of " + total + " guides available. Excludes external references."}
      data-testid="coverage-bar"
    >
      <div className="grid gap-4 sm:grid-cols-3">
        {COVERAGE_CATEGORIES.map((category) => {
          const { have, total } = coverage[category];
          return total > 0 ? (
            <Meter
              key={category}
              label={labels[category]}
              value={have}
              max={total}
              formatValue={(value) => value + " / " + total}
            />
          ) : (
            <span key={category} className="text-sm text-ink-muted">
              {labels[category]} · No guides
            </span>
          );
        })}
      </div>
    </Card>
  );
}

function download(id: string, markdown: string) {
  const url = URL.createObjectURL(new Blob([markdown], { type: "text/markdown;charset=utf-8" }));
  try {
    const link = document.createElement("a");
    link.href = url;
    link.download = id + ".md";
    link.click();
  } finally {
    window.setTimeout(() => URL.revokeObjectURL(url), 30_000);
  }
}

function Preview({ id, close }: { id: string; close: () => void }) {
  const load = useCallback((signal: AbortSignal) => getAgentSkill(id, signal), [id]);
  const { data, error, reload } = useResource(load);
  return (
    <Dialog
      size="lg"
      aria-labelledby="agent-skill-title"
      dismissible
      onDismiss={close}
      data-testid="skill-preview-pane"
    >
      <div className="flex items-start justify-between gap-3">
        <div className="min-w-0 space-y-1">
          <SectionTitle id="agent-skill-title" className="break-words">
            {data?.name ?? "Skill preview"}
          </SectionTitle>
          <code className="break-all text-xs text-ink-muted">{id}</code>
        </div>
        <DialogClose type="button" aria-label="Close preview" onClick={close} icon="close" />
      </div>
      <div className="mt-4 space-y-4" data-testid="skill-preview-markdown">
        {error ? (
          <RequestError error={error} retry={reload} />
        ) : !data ? (
          <LoadingStatus>Loading Markdown…</LoadingStatus>
        ) : (
          <>
            <p className="text-sm text-ink-muted">{data.description}</p>
            <div className="flex flex-wrap items-center gap-2">
              <CopyButton label="Copy Markdown" text={data.markdown} />
              <Button type="button" size="sm" onClick={() => download(data.id, data.markdown)}>
                Download Markdown
              </Button>
              <Button type="button" size="sm" variant="ghost" onClick={reload}>
                Refresh
              </Button>
            </div>
            <TextArea
              aria-label="Skill Markdown"
              data-testid="skill-markdown"
              className="max-h-[48dvh] w-full font-mono text-sm"
              readOnly
              rows={18}
              spellCheck={false}
              value={data.markdown}
            />
          </>
        )}
      </div>
    </Dialog>
  );
}

function Catalog({ skills, coverage }: AgentSkillCatalog) {
  const [query, setQuery] = useState("");
  const [category, setCategory] = useState<"all" | SkillCategory>("all");
  const [area, setArea] = useState("");
  const [selected, setSelected] = useState<string | null>(null);

  // The server includes external references only in the unfiltered catalog.
  const group = skills.filter((skill) => category === "all" || skill.category === category);
  const areas = [...new Set(group.map((skill) => skill.area))].sort();
  const search = query.trim().toLowerCase();
  const results = group.filter((skill) =>
    (!area || skill.area === area) &&
    [skill.id, skill.name, skill.description, skill.area].some((s) => s.toLowerCase().includes(search))
  );

  return (
    <>
      <Coverage coverage={coverage} />
      <div className="grid gap-3 md:grid-cols-3">
        <FieldLabel className="flex flex-col gap-1 md:col-span-2">
          Search agent skills
          <TextInput
            type="search"
            data-testid="search-input"
            placeholder="Name, description or ID"
            value={query}
            onChange={(event) => setQuery(event.target.value)}
          />
        </FieldLabel>
        <div className="flex min-w-0 flex-col gap-1">
          <FieldLabel htmlFor="agent-skill-area">Area</FieldLabel>
          <SelectField
            id="agent-skill-area"
            aria-label="Area"
            value={area}
            onChange={(event) => setArea(event.target.value)}
          >
            <option value="">All areas</option>
            {areas.map((name) => <option key={name} value={name}>{name}</option>)}
          </SelectField>
        </div>
      </div>
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div role="group" aria-label="Category" className="flex flex-wrap gap-2">
          {filters.map((key) => (
            <Button
              key={key}
              type="button"
              size="sm"
              variant={category === key ? "primary" : "secondary"}
              aria-pressed={category === key}
              data-testid={"filter-" + key}
              onClick={() => {
                setCategory(key);
                setArea("");
              }}
            >
              {labels[key]}
            </Button>
          ))}
        </div>
        <p className="text-sm text-ink-muted" role="status">
          {results.length} of {skills.length} skills
        </p>
      </div>
      {!results.length && <EmptyState>No skills match these filters.</EmptyState>}
      <div className="grid gap-4 md:grid-cols-2 xl:grid-cols-3" data-testid="skills-grid">
        {results.map((skill) => (
          <Card
            key={skill.id}
            title={skill.name}
            subtitle={skill.id}
            action={<Badge>{labels[skill.category]}</Badge>}
          >
            <div className="flex h-full flex-col items-start justify-between gap-4">
              <p className="line-clamp-3 text-sm text-ink-muted">{skill.description}</p>
              <Button
                type="button"
                variant="secondary"
                size="sm"
                aria-label={"View Markdown for " + skill.name}
                aria-haspopup="dialog"
                data-testid={"skill-card-" + skill.id}
                onClick={() => setSelected(skill.id)}
              >
                View Markdown
              </Button>
            </div>
          </Card>
        ))}
      </div>
      {selected && <Preview key={selected} id={selected} close={() => setSelected(null)} />}
    </>
  );
}

export default function AgentSkills() {
  const { data, error, reload } = useResource(listAgentSkills);
  const origin = window.location.origin;
  return (
    <div className="flex min-w-0 flex-col gap-5">
      <header data-testid="skills-concept-card-agent">
        <PageTitle>Agent Skills</PageTitle>
        <p className="mt-1 text-sm text-ink-muted">
          Markdown guides for agents using RedRouter. Manage executable tools in{" "}
          <Link href="/dashboard/skills">Skills</Link>.
        </p>
      </header>
      <div className="grid gap-3 md:grid-cols-2" data-testid="mcp-a2a-links-bar">
        {[
          ["MCP", "/api/mcp/sse"],
          ["A2A", "/.well-known/agent.json"],
        ].map(([name, path]) => (
          <Card key={name} padding="sm">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <code className="min-w-0 break-all text-xs">{origin + path}</code>
              <CopyButton label={"Copy " + name + " URL"} text={origin + path} />
            </div>
          </Card>
        ))}
      </div>
      {error ? (
        <RequestError error={error} retry={reload} />
      ) : data ? (
        <Catalog {...data} />
      ) : (
        <LoadingStatus>Loading agent skills…</LoadingStatus>
      )}
    </div>
  );
}
