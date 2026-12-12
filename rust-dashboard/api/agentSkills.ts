import { rustManagementJson, rustManagementText } from "./browserClient";

export const COVERAGE_CATEGORIES = ["api", "cli", "config"] as const;
type CoveredCategory = (typeof COVERAGE_CATEGORIES)[number];
export type SkillCategory = CoveredCategory | "external";

export interface AgentSkill {
  id: string;
  name: string;
  description: string;
  category: SkillCategory;
  area: string;
}

export interface AgentSkillCatalog {
  skills: AgentSkill[];
  coverage: Record<CoveredCategory, { have: number; total: number }>;
}

const root = "/api/agent-skills";
const object = (value: unknown): value is Record<string, unknown> =>
  !!value && typeof value === "object" && !Array.isArray(value);

// IDs are bundled slugs, never paths, URLs, or arbitrary download names.
function validId(id: unknown): id is string {
  return (
    typeof id === "string" &&
    /^[a-z0-9]+(?:-[a-z0-9]+)*$/.test(id) &&
    id !== "coverage" &&
    id !== "generate"
  );
}

function skill(value: unknown): AgentSkill {
  if (
    !object(value) ||
    !validId(value.id) ||
    typeof value.name !== "string" ||
    typeof value.description !== "string" ||
    typeof value.area !== "string" ||
    (value.category !== "api" &&
      value.category !== "cli" &&
      value.category !== "config" &&
      value.category !== "external")
  ) {
    throw new Error("Invalid agent skill");
  }
  return {
    id: value.id,
    name: value.name,
    description: value.description,
    category: value.category,
    area: value.area,
  };
}

function counts(value: unknown) {
  if (
    !object(value) ||
    typeof value.have !== "number" ||
    !Number.isSafeInteger(value.have) ||
    value.have < 0 ||
    typeof value.total !== "number" ||
    !Number.isSafeInteger(value.total) ||
    value.total < value.have
  ) {
    throw new Error("Invalid agent skill coverage");
  }
  return { have: value.have, total: value.total };
}

export async function listAgentSkills(signal?: AbortSignal): Promise<AgentSkillCatalog> {
  const value = await rustManagementJson(root, { signal });
  if (!object(value) || !Array.isArray(value.skills) || !object(value.coverage)) {
    throw new Error("Invalid agent skill catalog");
  }
  const skills = value.skills.map(skill);
  if (new Set(skills.map(({ id }) => id)).size !== skills.length) {
    throw new Error("Duplicate agent skill ID");
  }
  const { api, cli, config } = value.coverage;
  return { skills, coverage: { api: counts(api), cli: counts(cli), config: counts(config) } };
}

export async function getAgentSkill(id: string, signal?: AbortSignal) {
  if (!validId(id)) throw new Error("Invalid agent skill ID");
  const path = root + "/" + id;
  // The catalog may contain third-party URLs. Only use the authenticated local
  // metadata and raw endpoints, including for external reference documents.
  const [metadata, markdown] = await Promise.all([
    rustManagementJson(path, { signal }),
    rustManagementText(path + "/raw", { signal }),
  ]);
  const entry = skill(metadata);
  if (entry.id !== id || !markdown.trim()) throw new Error("Invalid agent skill document");
  return { ...entry, markdown };
}
