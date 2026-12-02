"use client";

import { useCallback, useEffect, useMemo, useState } from "react";
import { Button, Card } from "../components";
import {
  clearRustComboRoutePin,
  disableRustCombo,
  listRustCombos,
  listRustProviderHealth,
  listRustProviderQuotas,
  listRustProviders,
  readRustCatalogProvider,
  replaceRustCombo,
  type RustCatalogProvider,
  type RustCombo,
  type RustComboInput,
  type RustComboProtocol,
  type RustComboStrategy,
  type RustComboTarget,
  type RustProvider,
  type RustProviderHealth,
  type RustProviderQuota,
} from "../api/browserClient";

type TargetDraft = {
  kind: "model" | "combo-ref";
  comboId: string;
  providerId: string;
  model: string;
  prompt: string;
  weight: string;
  inputCost: string;
  outputCost: string;
  contextWindow: string;
};

type Draft = {
  id: string;
  protocol: RustComboProtocol;
  strategy: RustComboStrategy;
  fallback: boolean;
  enabled: boolean;
  autoWeights: {
    quota: string;
    cost: string;
    context: string;
    load: string;
  };
  contextRelay: {
    handoffThreshold: string;
    handoffModel: string;
    handoffProviders: string;
    maxMessagesForSummary: string;
    relayMode: "standard" | "schema-locked";
  };
  fusion: {
    judgeModel: string;
    minPanel: string;
    stragglerGraceMs: string;
    panelTimeoutMs: string;
  };
  pipeline: {
    maxRetries: string;
    retryDelayMs: string;
  };
  targets: TargetDraft[];
};

const PROTOCOLS: Array<{ value: RustComboProtocol; label: string }> = [
  { value: "openai", label: "OpenAI Chat Completions" },
  { value: "openai-responses", label: "OpenAI Responses" },
  { value: "openai-embeddings", label: "OpenAI Embeddings" },
  { value: "cohere-rerank", label: "Cohere Rerank" },
  { value: "anthropic", label: "Anthropic Messages" },
  { value: "openai-to-anthropic", label: "OpenAI → Anthropic" },
  { value: "openai-to-responses", label: "OpenAI → Responses" },
  { value: "openai-to-antigravity", label: "OpenAI → Antigravity" },
  { value: "openai-to-gemini", label: "OpenAI → Gemini" },
  { value: "gemini", label: "Gemini generateContent" },
  { value: "antigravity", label: "Antigravity native" },
];

const STRATEGIES: Array<{ value: RustComboStrategy; label: string }> = [
  { value: "priority", label: "Priority" },
  { value: "auto", label: "Auto balanced" },
  { value: "fill-first", label: "Fill first" },
  { value: "round-robin", label: "Round robin" },
  { value: "weighted", label: "Weighted" },
  { value: "random", label: "Random" },
  { value: "strict-random", label: "Strict random deck" },
  { value: "least-used", label: "Least used" },
  { value: "p2c", label: "Power of two choices" },
  { value: "cost-optimized", label: "Cost optimized" },
  { value: "context-optimized", label: "Context optimized" },
  { value: "cache-optimized", label: "Prompt cache affinity" },
  { value: "context-relay", label: "Context relay" },
  { value: "fusion", label: "Fusion panel" },
  { value: "pipeline", label: "Sequential pipeline" },
  { value: "reset-aware", label: "Reset aware" },
  { value: "reset-window", label: "Reset window" },
  { value: "headroom", label: "Quota headroom" },
  { value: "quota-weighted", label: "Quota weighted" },
  { value: "lkgp", label: "Last known good" },
];

// The provider protocols a combo of each client protocol can hold: a chat
// combo translates each attempt for its own account, every other protocol
// keeps to its one provider protocol (combo_protocols.rs in the daemon).
const HELD_PROVIDER_PROTOCOLS: Partial<Record<RustComboProtocol, RustComboProtocol[]>> = {
  openai: ["openai", "anthropic", "openai-responses", "antigravity", "gemini"],
  "openai-to-anthropic": ["anthropic"],
  "openai-to-responses": ["openai-responses"],
  "openai-to-antigravity": ["antigravity"],
  "openai-to-gemini": ["gemini"],
  anthropic: ["anthropic"],
  "openai-responses": ["openai-responses"],
  antigravity: ["antigravity"],
  gemini: ["gemini"],
};

/** Whether a combo of `parent` protocol can flatten a nested combo of `nested` protocol. */
function nestedProtocolAllowed(parent: RustComboProtocol, nested: RustComboProtocol): boolean {
  if (parent === nested) return true;
  const reachable = HELD_PROVIDER_PROTOCOLS[parent];
  const held = HELD_PROVIDER_PROTOCOLS[nested];
  return Boolean(reachable && held?.every((protocol) => reachable.includes(protocol)));
}

const EMPTY_TARGET: TargetDraft = {
  kind: "model",
  comboId: "",
  providerId: "",
  model: "",
  prompt: "",
  weight: "",
  inputCost: "",
  outputCost: "",
  contextWindow: "",
};

const EMPTY_DRAFT: Draft = {
  id: "",
  protocol: "openai",
  strategy: "priority",
  fallback: true,
  enabled: true,
  autoWeights: { quota: "0.3", cost: "0.25", context: "0.15", load: "0.3" },
  contextRelay: {
    handoffThreshold: "0.85",
    handoffModel: "",
    handoffProviders: "codex",
    maxMessagesForSummary: "30",
    relayMode: "standard",
  },
  fusion: {
    judgeModel: "",
    minPanel: "2",
    stragglerGraceMs: "8000",
    panelTimeoutMs: "90000",
  },
  pipeline: {
    maxRetries: "0",
    retryDelayMs: "1000",
  },
  targets: [{ ...EMPTY_TARGET }],
};

const inputClass =
  "w-full rounded-lg border border-black/10 bg-surface px-3 py-2 text-sm text-text focus:outline-none focus:ring-2 focus:ring-primary/40 dark:border-white/10";
const labelClass = "flex flex-col gap-1 text-xs font-medium text-text-muted";

function errorMessage(error: unknown): string {
  return error instanceof Error ? error.message : "Combo request failed";
}

function comboDraft(combo: RustCombo): Draft {
  return {
    id: combo.id,
    protocol: combo.protocol,
    strategy: combo.strategy,
    fallback: combo.fallback,
    enabled: combo.enabled,
    autoWeights: {
      quota: String(combo.auto?.weights.quota ?? 0.3),
      cost: String(combo.auto?.weights.cost ?? 0.25),
      context: String(combo.auto?.weights.context ?? 0.15),
      load: String(combo.auto?.weights.load ?? 0.3),
    },
    contextRelay: {
      handoffThreshold: String(combo.context_relay?.handoffThreshold ?? 0.85),
      handoffModel: combo.context_relay?.handoffModel ?? "",
      handoffProviders: (combo.context_relay?.handoffProviders ?? ["codex"]).join(", "),
      maxMessagesForSummary: String(combo.context_relay?.maxMessagesForSummary ?? 30),
      relayMode: combo.context_relay?.relayMode ?? "standard",
    },
    fusion: {
      judgeModel: combo.fusion?.judgeModel ?? "",
      minPanel: String(combo.fusion?.minPanel ?? 2),
      stragglerGraceMs: String(combo.fusion?.stragglerGraceMs ?? 8_000),
      panelTimeoutMs: String(combo.fusion?.panelTimeoutMs ?? 90_000),
    },
    pipeline: {
      maxRetries: String(combo.pipeline?.maxRetries ?? 0),
      retryDelayMs: String(combo.pipeline?.retryDelayMs ?? 1_000),
    },
    targets: combo.targets.map((target) =>
      target.kind === "combo-ref"
        ? { ...EMPTY_TARGET, kind: "combo-ref", comboId: target.combo_id }
        : {
            ...EMPTY_TARGET,
            providerId: target.provider_id,
            model: target.model,
            prompt: target.prompt ?? "",
            weight: target.weight === undefined ? "" : String(target.weight),
            inputCost:
              target.input_cost_per_million === undefined
                ? ""
                : String(target.input_cost_per_million),
            outputCost:
              target.output_cost_per_million === undefined
                ? ""
                : String(target.output_cost_per_million),
            contextWindow:
              target.context_window_tokens === undefined
                ? ""
                : String(target.context_window_tokens),
          }
    ),
  };
}

function optionalNumber(value: string, label: string, maximum: number): number | undefined {
  if (!value.trim()) return undefined;
  const parsed = Number(value);
  if (!Number.isFinite(parsed) || parsed < 0 || parsed > maximum) {
    throw new Error(`${label} must be between 0 and ${maximum.toLocaleString()}`);
  }
  return parsed;
}

function optionalInteger(value: string, label: string, maximum: number): number | undefined {
  const parsed = optionalNumber(value, label, maximum);
  if (parsed !== undefined && (!Number.isSafeInteger(parsed) || parsed < 1)) {
    throw new Error(`${label} must be a positive integer`);
  }
  return parsed;
}

function requiredNumber(value: string, label: string, maximum: number): number {
  const parsed = optionalNumber(value, label, maximum);
  if (parsed === undefined) throw new Error(`${label} is required`);
  return parsed;
}

function requiredInteger(value: string, label: string, minimum: number, maximum: number): number {
  const parsed = requiredNumber(value, label, maximum);
  if (!Number.isSafeInteger(parsed) || parsed < minimum) {
    throw new Error(`${label} must be an integer between ${minimum} and ${maximum}`);
  }
  return parsed;
}

function comboInput(draft: Draft, providers: RustProvider[], combos: RustCombo[]): RustComboInput {
  const id = draft.id.trim();
  if (!id || id.length > 128 || !/^[A-Za-z0-9_-]+$/.test(id)) {
    throw new Error("Combo ID must contain only letters, numbers, dashes or underscores");
  }
  if (draft.targets.length < 1 || draft.targets.length > 8) {
    throw new Error("A combo must contain between one and eight targets");
  }
  const providerById = new Map(providers.map((provider) => [provider.id, provider]));
  const targets: RustComboTarget[] = draft.targets.map((target, index) => {
    if (target.kind === "combo-ref") {
      const comboId = target.comboId.trim();
      const nested = combos.find((combo) => combo.id === comboId);
      if (!nested || comboId === id) {
        throw new Error(`Target ${index + 1} must select another configured combo`);
      }
      if (!nested.enabled || !nestedProtocolAllowed(draft.protocol, nested.protocol)) {
        throw new Error(
          `Nested combo ${comboId} must be enabled and hold only accounts this combo's protocol reaches`
        );
      }
      if (draft.strategy === "weighted") {
        throw new Error("Weighted combos cannot contain nested combo references");
      }
      return { kind: "combo-ref", combo_id: comboId };
    }
    const providerId = target.providerId.trim();
    const model = target.model.trim();
    const provider = providerById.get(providerId);
    if (!provider) throw new Error(`Target ${index + 1} must select a configured provider`);
    if (!provider.enabled && draft.enabled) {
      throw new Error(`Target ${index + 1} uses disabled provider ${providerId}`);
    }
    if (!model || model.length > 256 || /[\u0000-\u001f\u007f]/.test(model)) {
      throw new Error(`Target ${index + 1} requires a valid model ID`);
    }
    const weight =
      draft.strategy === "weighted"
        ? optionalInteger(target.weight, `Target ${index + 1} weight`, 100)
        : undefined;
    if (draft.strategy === "weighted" && weight === undefined) {
      throw new Error(`Target ${index + 1} requires a weight`);
    }
    const inputCost = optionalNumber(target.inputCost, `Target ${index + 1} input cost`, 1_000_000);
    const outputCost = optionalNumber(
      target.outputCost,
      `Target ${index + 1} output cost`,
      1_000_000
    );
    const contextWindow = optionalInteger(
      target.contextWindow,
      `Target ${index + 1} context window`,
      10_000_000
    );
    const prompt = draft.strategy === "pipeline" ? target.prompt.trim() : "";
    if (prompt.length > 20_000 || prompt.includes("\0")) {
      throw new Error(`Target ${index + 1} requires a valid pipeline prompt`);
    }
    return {
      provider_id: providerId,
      model,
      ...(prompt ? { prompt } : {}),
      ...(weight === undefined ? {} : { weight }),
      ...(inputCost === undefined ? {} : { input_cost_per_million: inputCost }),
      ...(outputCost === undefined ? {} : { output_cost_per_million: outputCost }),
      ...(contextWindow === undefined ? {} : { context_window_tokens: contextWindow }),
    };
  });
  const targetKeys = targets.map((target) =>
    target.kind === "combo-ref"
      ? `combo\u0000${target.combo_id}`
      : `${target.provider_id}\u0000${target.model}`
  );
  if (new Set(targetKeys).size !== targetKeys.length) {
    throw new Error("A combo cannot contain the same provider and model twice");
  }
  if (
    draft.strategy === "weighted" &&
    targets.reduce(
      (total, target) => total + (target.kind === "combo-ref" ? 0 : (target.weight ?? 0)),
      0
    ) !== 100
  ) {
    throw new Error("Weighted target values must total exactly 100");
  }
  const auto =
    draft.strategy === "auto"
      ? {
          weights: {
            quota: requiredNumber(draft.autoWeights.quota, "Quota weight", 1),
            cost: requiredNumber(draft.autoWeights.cost, "Cost weight", 1),
            context: requiredNumber(draft.autoWeights.context, "Context weight", 1),
            load: requiredNumber(draft.autoWeights.load, "Load weight", 1),
          },
        }
      : undefined;
  if (auto && Object.values(auto.weights).reduce((total, weight) => total + weight, 0) <= 0) {
    throw new Error("Auto weights must be between 0 and 1 and contain a positive total");
  }
  const contextRelay =
    draft.strategy === "context-relay"
      ? {
          handoffThreshold: requiredNumber(
            draft.contextRelay.handoffThreshold,
            "Handoff threshold",
            0.94
          ),
          handoffModel: draft.contextRelay.handoffModel.trim() || undefined,
          handoffProviders: Array.from(
            new Set(
              draft.contextRelay.handoffProviders
                .split(",")
                .map((provider) => provider.trim().toLowerCase())
                .filter(Boolean)
            )
          ),
          maxMessagesForSummary: requiredNumber(
            draft.contextRelay.maxMessagesForSummary,
            "Maximum summary messages",
            100
          ),
          relayMode: draft.contextRelay.relayMode,
        }
      : undefined;
  if (contextRelay && contextRelay.handoffThreshold < 0.5) {
    throw new Error("Handoff threshold must be between 0.5 and 0.94");
  }
  if (
    contextRelay &&
    (!Number.isSafeInteger(contextRelay.maxMessagesForSummary) ||
      contextRelay.maxMessagesForSummary < 5)
  ) {
    throw new Error("Maximum summary messages must be an integer between 5 and 100");
  }
  if (contextRelay && contextRelay.handoffProviders.length > 10) {
    throw new Error("Context relay accepts at most ten handoff providers");
  }
  const fusion =
    draft.strategy === "fusion"
      ? {
          judgeModel: draft.fusion.judgeModel.trim() || undefined,
          minPanel: requiredInteger(draft.fusion.minPanel, "Minimum panel", 1, 8),
          stragglerGraceMs: requiredInteger(
            draft.fusion.stragglerGraceMs,
            "Straggler grace",
            100,
            30_000
          ),
          panelTimeoutMs: requiredInteger(
            draft.fusion.panelTimeoutMs,
            "Panel timeout",
            1_000,
            120_000
          ),
        }
      : undefined;
  if (fusion && fusion.stragglerGraceMs >= fusion.panelTimeoutMs) {
    throw new Error("Straggler grace must be shorter than the panel timeout");
  }
  if (
    fusion?.judgeModel &&
    !targets.some(
      (target) =>
        target.kind !== "combo-ref" &&
        (target.model === fusion.judgeModel ||
          `${target.provider_id}/${target.model}` === fusion.judgeModel)
    )
  ) {
    throw new Error("Fusion judge must be one of the combo targets");
  }
  const pipeline =
    draft.strategy === "pipeline"
      ? {
          maxRetries: requiredInteger(draft.pipeline.maxRetries, "Maximum retries", 0, 10),
          retryDelayMs: requiredInteger(draft.pipeline.retryDelayMs, "Retry delay", 0, 60_000),
        }
      : undefined;
  return {
    protocol: draft.protocol,
    strategy: draft.strategy,
    fallback: draft.fallback,
    targets,
    ...(auto === undefined ? {} : { auto }),
    ...(contextRelay === undefined ? {} : { context_relay: contextRelay }),
    ...(fusion === undefined ? {} : { fusion }),
    ...(pipeline === undefined ? {} : { pipeline }),
    enabled: draft.enabled,
  };
}

function quotaSummary(quota?: RustProviderQuota): string | null {
  if (!quota) return null;
  if (quota.limit_reached) return "quota exhausted";
  const values = [quota.session?.remaining_percent, quota.weekly?.remaining_percent].filter(
    (value): value is number => value !== undefined
  );
  if (values.length === 0) return null;
  return `${Math.min(...values).toLocaleString(undefined, { maximumFractionDigits: 1 })}% quota`;
}

function healthSummary(health?: RustProviderHealth): string | null {
  if (!health) return null;
  if (health.terminal_status) return health.terminal_status.replaceAll("_", " ");
  if (health.state !== "closed") return `breaker ${health.state.replaceAll("_", " ")}`;
  if (health.connection_retry_after_ms > 0) return "cooling down";
  if (health.model_lockouts.length > 0) return `${health.model_lockouts.length} model lockout(s)`;
  return "healthy";
}

export default function RustCombosPageClient() {
  const [combos, setCombos] = useState<RustCombo[]>([]);
  const [providers, setProviders] = useState<RustProvider[]>([]);
  const [quotas, setQuotas] = useState<Record<string, RustProviderQuota>>({});
  const [health, setHealth] = useState<Record<string, RustProviderHealth>>({});
  const [catalogs, setCatalogs] = useState<Record<string, RustCatalogProvider>>({});
  const [draft, setDraft] = useState<Draft>(EMPTY_DRAFT);
  const [editingId, setEditingId] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const providerById = useMemo(
    () => new Map(providers.map((provider) => [provider.id, provider])),
    [providers]
  );

  const reload = useCallback(async () => {
    const [comboResult, providerResult, quotaResult, healthResult] = await Promise.allSettled([
      listRustCombos(),
      listRustProviders(),
      listRustProviderQuotas(),
      listRustProviderHealth(),
    ]);
    if (comboResult.status === "rejected") throw comboResult.reason;
    if (providerResult.status === "rejected") throw providerResult.reason;
    setCombos(comboResult.value);
    setProviders(providerResult.value);
    if (quotaResult.status === "fulfilled") {
      setQuotas(Object.fromEntries(quotaResult.value.map((quota) => [quota.provider_id, quota])));
    }
    if (healthResult.status === "fulfilled") {
      setHealth(Object.fromEntries(healthResult.value.map((entry) => [entry.provider_id, entry])));
    }
  }, []);

  useEffect(() => {
    void (async () => {
      await Promise.resolve();
      await reload();
    })()
      .catch((cause) => setError(errorMessage(cause)))
      .finally(() => setLoading(false));
  }, [reload]);

  const loadCatalog = useCallback(
    async (providerId: string) => {
      const provider = providerById.get(providerId);
      if (!provider || catalogs[provider.provider]) return;
      try {
        const catalog = await readRustCatalogProvider(provider.provider);
        setCatalogs((current) => ({ ...current, [provider.provider]: catalog }));
      } catch {
        // Custom OpenAI-compatible providers may not have a models.dev namespace.
      }
    },
    [catalogs, providerById]
  );

  const reset = () => {
    setDraft({
      ...EMPTY_DRAFT,
      autoWeights: { ...EMPTY_DRAFT.autoWeights },
      contextRelay: { ...EMPTY_DRAFT.contextRelay },
      fusion: { ...EMPTY_DRAFT.fusion },
      pipeline: { ...EMPTY_DRAFT.pipeline },
      targets: [{ ...EMPTY_TARGET }],
    });
    setEditingId(null);
  };

  const edit = (combo: RustCombo) => {
    setEditingId(combo.id);
    setDraft(comboDraft(combo));
    for (const target of combo.targets) {
      if (target.kind !== "combo-ref") void loadCatalog(target.provider_id);
    }
    window.scrollTo({ top: 0, behavior: "smooth" });
  };

  const save = async () => {
    setSaving(true);
    setError(null);
    try {
      const input = comboInput(draft, providers, combos);
      await replaceRustCombo(draft.id.trim(), input);
      reset();
      await reload();
    } catch (cause) {
      setError(errorMessage(cause));
    } finally {
      setSaving(false);
    }
  };

  const disable = async (combo: RustCombo) => {
    if (!window.confirm(`Disable combo “${combo.id}”?`)) return;
    setSaving(true);
    setError(null);
    try {
      await disableRustCombo(combo.id);
      if (editingId === combo.id) reset();
      await reload();
    } catch (cause) {
      setError(errorMessage(cause));
    } finally {
      setSaving(false);
    }
  };

  const clearPin = async (combo: RustCombo) => {
    setSaving(true);
    setError(null);
    try {
      await clearRustComboRoutePin(combo.id);
      await reload();
    } catch (cause) {
      setError(errorMessage(cause));
    } finally {
      setSaving(false);
    }
  };

  const setTarget = (index: number, patch: Partial<TargetDraft>) => {
    setDraft((current) => ({
      ...current,
      targets: current.targets.map((target, targetIndex) =>
        targetIndex === index ? { ...target, ...patch } : target
      ),
    }));
  };

  const moveTarget = (index: number, offset: -1 | 1) => {
    setDraft((current) => {
      const destination = index + offset;
      if (destination < 0 || destination >= current.targets.length) return current;
      const targets = [...current.targets];
      [targets[index], targets[destination]] = [targets[destination], targets[index]];
      return { ...current, targets };
    });
  };

  return (
    <div className="flex flex-col gap-5 p-4 md:p-6">
      <div>
        <h1 className="text-2xl font-semibold text-text">Routing combos</h1>
        <p className="mt-1 max-w-3xl text-sm text-text-muted">
          Configure target order, fallback, quotas and resilience for each combo.
        </p>
      </div>

      {error && (
        <div
          className="rounded-lg border border-feedback-danger-border bg-feedback-danger-surface p-3 text-sm text-feedback-danger-foreground"
          role="alert"
        >
          {error}
        </div>
      )}

      <Card
        title={editingId ? `Edit ${editingId}` : "Create combo"}
        subtitle="One public model ID can route across up to eight provider connections."
      >
        <div className="grid gap-3 sm:grid-cols-2 lg:grid-cols-4">
          <label className={labelClass}>
            Combo ID
            <input
              className={inputClass}
              value={draft.id}
              maxLength={128}
              disabled={editingId !== null}
              placeholder="fast-coding"
              onChange={(event) => setDraft((current) => ({ ...current, id: event.target.value }))}
            />
          </label>
          <label className={labelClass}>
            Client protocol
            <select
              className={inputClass}
              value={draft.protocol}
              onChange={(event) =>
                setDraft((current) => ({
                  ...current,
                  protocol: event.target.value as RustComboProtocol,
                }))
              }
            >
              {PROTOCOLS.map((protocol) => (
                <option key={protocol.value} value={protocol.value}>
                  {protocol.label}
                </option>
              ))}
            </select>
          </label>
          <label className={labelClass}>
            Strategy
            <select
              className={inputClass}
              value={draft.strategy}
              onChange={(event) =>
                setDraft((current) => ({
                  ...current,
                  strategy: event.target.value as RustComboStrategy,
                  targets: current.targets.map((target) => ({
                    ...target,
                    weight: event.target.value === "weighted" ? target.weight : "",
                  })),
                }))
              }
            >
              {STRATEGIES.map((strategy) => (
                <option key={strategy.value} value={strategy.value}>
                  {strategy.label}
                </option>
              ))}
            </select>
          </label>
          <div className="flex flex-col justify-end gap-2">
            <label className="flex items-center gap-2 text-sm text-text">
              <input
                type="checkbox"
                checked={draft.fallback}
                onChange={(event) =>
                  setDraft((current) => ({ ...current, fallback: event.target.checked }))
                }
              />
              Try remaining targets after retryable failure
            </label>
            <label className="flex items-center gap-2 text-sm text-text">
              <input
                type="checkbox"
                checked={draft.enabled}
                onChange={(event) =>
                  setDraft((current) => ({ ...current, enabled: event.target.checked }))
                }
              />
              Enabled after save
            </label>
          </div>
        </div>

        {draft.strategy === "auto" && (
          <div className="mt-4 rounded-lg border border-black/10 p-3 dark:border-white/10">
            <div className="mb-3">
              <strong className="text-sm text-text">Automatic routing weights</strong>
              <p className="text-xs text-text-muted">
                Values are normalized automatically. Set a signal to zero to ignore it.
              </p>
            </div>
            <div className="grid gap-3 sm:grid-cols-2 lg:grid-cols-4">
              {(
                [
                  ["quota", "Quota capacity"],
                  ["cost", "Lower cost"],
                  ["context", "Context window"],
                  ["load", "Live concurrency"],
                ] as const
              ).map(([field, label]) => (
                <label className={labelClass} key={field}>
                  {label}
                  <input
                    className={inputClass}
                    type="number"
                    min={0}
                    max={1}
                    step={0.05}
                    value={draft.autoWeights[field]}
                    onChange={(event) =>
                      setDraft((current) => ({
                        ...current,
                        autoWeights: { ...current.autoWeights, [field]: event.target.value },
                      }))
                    }
                  />
                </label>
              ))}
            </div>
          </div>
        )}

        {draft.strategy === "context-relay" && (
          <div className="mt-4 rounded-lg border border-black/10 p-3 dark:border-white/10">
            <div className="mb-3">
              <strong className="text-sm text-text">Context relay handoff</strong>
              <p className="text-xs text-text-muted">
                Session affinity is persisted; these settings control structured summary
                generation and quota-triggered handoff.
              </p>
            </div>
            <div className="grid gap-3 sm:grid-cols-2 lg:grid-cols-3">
              <label className={labelClass}>
                Quota warning threshold
                <input
                  className={inputClass}
                  type="number"
                  min={0.5}
                  max={0.94}
                  step={0.01}
                  value={draft.contextRelay.handoffThreshold}
                  onChange={(event) =>
                    setDraft((current) => ({
                      ...current,
                      contextRelay: {
                        ...current.contextRelay,
                        handoffThreshold: event.target.value,
                      },
                    }))
                  }
                />
              </label>
              <label className={labelClass}>
                Maximum messages to summarize
                <input
                  className={inputClass}
                  type="number"
                  min={5}
                  max={100}
                  step={1}
                  value={draft.contextRelay.maxMessagesForSummary}
                  onChange={(event) =>
                    setDraft((current) => ({
                      ...current,
                      contextRelay: {
                        ...current.contextRelay,
                        maxMessagesForSummary: event.target.value,
                      },
                    }))
                  }
                />
              </label>
              <label className={labelClass}>
                Relay mode
                <select
                  className={inputClass}
                  value={draft.contextRelay.relayMode}
                  onChange={(event) =>
                    setDraft((current) => ({
                      ...current,
                      contextRelay: {
                        ...current.contextRelay,
                        relayMode: event.target.value as "standard" | "schema-locked",
                      },
                    }))
                  }
                >
                  <option value="standard">Standard</option>
                  <option value="schema-locked">Schema locked</option>
                </select>
              </label>
              <label className={labelClass}>
                Summary model override
                <input
                  className={inputClass}
                  type="text"
                  maxLength={200}
                  placeholder="Leave blank to use the active model"
                  value={draft.contextRelay.handoffModel}
                  onChange={(event) =>
                    setDraft((current) => ({
                      ...current,
                      contextRelay: {
                        ...current.contextRelay,
                        handoffModel: event.target.value,
                      },
                    }))
                  }
                />
              </label>
              <label className={`${labelClass} sm:col-span-2`}>
                Handoff providers (comma separated)
                <input
                  className={inputClass}
                  type="text"
                  placeholder="codex"
                  value={draft.contextRelay.handoffProviders}
                  onChange={(event) =>
                    setDraft((current) => ({
                      ...current,
                      contextRelay: {
                        ...current.contextRelay,
                        handoffProviders: event.target.value,
                      },
                    }))
                  }
                />
              </label>
            </div>
          </div>
        )}

        {draft.strategy === "fusion" && (
          <div className="mt-4 rounded-lg border border-black/10 p-3 dark:border-white/10">
            <div className="mb-3">
              <strong className="text-sm text-text">Fusion panel</strong>
              <p className="text-xs text-text-muted">
                The panel is queried concurrently and one configured target synthesizes the
                final answer.
              </p>
            </div>
            <div className="grid gap-3 sm:grid-cols-2 lg:grid-cols-4">
              <label className={labelClass}>
                Judge model override
                <input
                  className={inputClass}
                  value={draft.fusion.judgeModel}
                  maxLength={256}
                  placeholder="provider-id/model-id"
                  onChange={(event) =>
                    setDraft((current) => ({
                      ...current,
                      fusion: { ...current.fusion, judgeModel: event.target.value },
                    }))
                  }
                />
              </label>
              <label className={labelClass}>
                Minimum panel answers
                <input
                  className={inputClass}
                  type="number"
                  min={1}
                  max={8}
                  step={1}
                  value={draft.fusion.minPanel}
                  onChange={(event) =>
                    setDraft((current) => ({
                      ...current,
                      fusion: { ...current.fusion, minPanel: event.target.value },
                    }))
                  }
                />
              </label>
              <label className={labelClass}>
                Straggler grace (ms)
                <input
                  className={inputClass}
                  type="number"
                  min={100}
                  max={30000}
                  step={100}
                  value={draft.fusion.stragglerGraceMs}
                  onChange={(event) =>
                    setDraft((current) => ({
                      ...current,
                      fusion: { ...current.fusion, stragglerGraceMs: event.target.value },
                    }))
                  }
                />
              </label>
              <label className={labelClass}>
                Panel timeout (ms)
                <input
                  className={inputClass}
                  type="number"
                  min={1000}
                  max={120000}
                  step={1000}
                  value={draft.fusion.panelTimeoutMs}
                  onChange={(event) =>
                    setDraft((current) => ({
                      ...current,
                      fusion: { ...current.fusion, panelTimeoutMs: event.target.value },
                    }))
                  }
                />
              </label>
            </div>
          </div>
        )}

        {draft.strategy === "pipeline" && (
          <div className="mt-4 rounded-lg border border-black/10 p-3 dark:border-white/10">
            <div className="mb-3">
              <strong className="text-sm text-text">Sequential pipeline</strong>
              <p className="text-xs text-text-muted">
                Each target receives the previous stage output. The last target keeps the client
                streaming and tool contract.
              </p>
            </div>
            <div className="grid gap-3 sm:grid-cols-2">
              <label className={labelClass}>
                Transient retries per stage
                <input
                  className={inputClass}
                  type="number"
                  min={0}
                  max={10}
                  step={1}
                  value={draft.pipeline.maxRetries}
                  onChange={(event) =>
                    setDraft((current) => ({
                      ...current,
                      pipeline: { ...current.pipeline, maxRetries: event.target.value },
                    }))
                  }
                />
              </label>
              <label className={labelClass}>
                Retry delay (ms)
                <input
                  className={inputClass}
                  type="number"
                  min={0}
                  max={60000}
                  step={100}
                  value={draft.pipeline.retryDelayMs}
                  onChange={(event) =>
                    setDraft((current) => ({
                      ...current,
                      pipeline: { ...current.pipeline, retryDelayMs: event.target.value },
                    }))
                  }
                />
              </label>
            </div>
          </div>
        )}

        <div className="mt-4 flex flex-col gap-3">
          {draft.targets.map((target, index) => {
            const provider = providerById.get(target.providerId);
            const models = provider ? (catalogs[provider.provider]?.models ?? []) : [];
            return (
              <div
                key={`${index}-${target.providerId}`}
                className="rounded-lg border border-black/10 p-3 dark:border-white/10"
              >
                <div className="mb-2 flex items-center justify-between gap-2">
                  <strong className="text-sm text-text">Target {index + 1}</strong>
                  <div className="flex gap-1">
                    <Button
                      variant="secondary"
                      disabled={index === 0}
                      onClick={() => moveTarget(index, -1)}
                    >
                      ↑
                    </Button>
                    <Button
                      variant="secondary"
                      disabled={index === draft.targets.length - 1}
                      onClick={() => moveTarget(index, 1)}
                    >
                      ↓
                    </Button>
                    <Button
                      variant="secondary"
                      disabled={draft.targets.length === 1}
                      onClick={() =>
                        setDraft((current) => ({
                          ...current,
                          targets: current.targets.filter(
                            (_, targetIndex) => targetIndex !== index
                          ),
                        }))
                      }
                    >
                      Remove
                    </Button>
                  </div>
                </div>
                <div className="grid gap-3 sm:grid-cols-2 lg:grid-cols-3">
                  <label className={labelClass}>
                    Target type
                    <select
                      className={inputClass}
                      value={target.kind}
                      onChange={(event) =>
                        setTarget(index, {
                          ...EMPTY_TARGET,
                          kind: event.target.value as TargetDraft["kind"],
                        })
                      }
                    >
                      <option value="model">Provider model</option>
                      <option value="combo-ref">Nested combo (flatten)</option>
                    </select>
                  </label>
                  {target.kind === "combo-ref" ? (
                    <label className={labelClass}>
                      Referenced combo
                      <select
                        className={inputClass}
                        value={target.comboId}
                        onChange={(event) => setTarget(index, { comboId: event.target.value })}
                      >
                        <option value="">Select combo</option>
                        {combos
                          .filter(
                            (combo) =>
                              combo.id !== draft.id &&
                              combo.enabled &&
                              nestedProtocolAllowed(draft.protocol, combo.protocol)
                          )
                          .map((combo) => (
                            <option key={combo.id} value={combo.id}>
                              {combo.id} · {combo.strategy}
                            </option>
                          ))}
                      </select>
                    </label>
                  ) : (
                    <>
                      <label className={labelClass}>
                        Provider connection
                        <select
                          className={inputClass}
                          value={target.providerId}
                          onChange={(event) => {
                            setTarget(index, { providerId: event.target.value, model: "" });
                            void loadCatalog(event.target.value);
                          }}
                        >
                          <option value="">Select provider</option>
                          {providers.map((candidate) => (
                            <option
                              key={candidate.id}
                              value={candidate.id}
                              disabled={!candidate.enabled && candidate.id !== target.providerId}
                            >
                              {candidate.label} · {candidate.id}
                              {candidate.enabled ? "" : " · disabled"}
                            </option>
                          ))}
                        </select>
                      </label>
                      <label className={labelClass}>
                        Exact provider model ID
                        <input
                          className={inputClass}
                          list={`rust-combo-models-${index}`}
                          value={target.model}
                          maxLength={256}
                          placeholder="gpt-5.3-codex"
                          onFocus={() => void loadCatalog(target.providerId)}
                          onChange={(event) => setTarget(index, { model: event.target.value })}
                        />
                        <datalist id={`rust-combo-models-${index}`}>
                          {models.map((model) => (
                            <option key={model.id} value={model.id}>
                              {model.name ?? model.id}
                            </option>
                          ))}
                        </datalist>
                      </label>
                    </>
                  )}
                  {target.kind === "model" && draft.strategy === "weighted" && (
                    <label className={labelClass}>
                      Weight (all targets total 100)
                      <input
                        className={inputClass}
                        type="number"
                        min={1}
                        max={100}
                        step={1}
                        value={target.weight}
                        onChange={(event) => setTarget(index, { weight: event.target.value })}
                      />
                    </label>
                  )}
                  {target.kind === "model" && draft.strategy === "pipeline" && (
                    <label className={`${labelClass} sm:col-span-2 lg:col-span-3`}>
                      Stage instruction (optional)
                      <textarea
                        className={inputClass}
                        rows={3}
                        maxLength={20000}
                        value={target.prompt}
                        placeholder={
                          index === draft.targets.length - 1
                            ? "Synthesize the final answer for the client"
                            : "Review and improve the previous stage output"
                        }
                        onChange={(event) => setTarget(index, { prompt: event.target.value })}
                      />
                    </label>
                  )}
                  {target.kind === "model" &&
                    (draft.strategy === "cost-optimized" || draft.strategy === "auto") && (
                      <>
                        <label className={labelClass}>
                          Input USD / million
                          <input
                            className={inputClass}
                            type="number"
                            min={0}
                            step="any"
                            value={target.inputCost}
                            placeholder="models.dev when blank"
                            onChange={(event) =>
                              setTarget(index, { inputCost: event.target.value })
                            }
                          />
                        </label>
                        <label className={labelClass}>
                          Output USD / million
                          <input
                            className={inputClass}
                            type="number"
                            min={0}
                            step="any"
                            value={target.outputCost}
                            placeholder="models.dev when blank"
                            onChange={(event) =>
                              setTarget(index, { outputCost: event.target.value })
                            }
                          />
                        </label>
                      </>
                    )}
                  {target.kind === "model" &&
                    (draft.strategy === "context-optimized" || draft.strategy === "auto") && (
                      <label className={labelClass}>
                        Context window tokens
                        <input
                          className={inputClass}
                          type="number"
                          min={1}
                          max={10000000}
                          step={1}
                          value={target.contextWindow}
                          placeholder="models.dev when blank"
                          onChange={(event) =>
                            setTarget(index, { contextWindow: event.target.value })
                          }
                        />
                      </label>
                    )}
                </div>
                {provider && (
                  <div className="mt-2 flex flex-wrap gap-2 text-xs text-text-muted">
                    <span>{provider.provider}</span>
                    {quotaSummary(quotas[provider.id]) && (
                      <span>· {quotaSummary(quotas[provider.id])}</span>
                    )}
                    {healthSummary(health[provider.id]) && (
                      <span>· {healthSummary(health[provider.id])}</span>
                    )}
                    {models.length > 0 && <span>· {models.length} catalog models</span>}
                  </div>
                )}
              </div>
            );
          })}
        </div>

        <div className="mt-4 flex flex-wrap gap-2">
          <Button
            variant="secondary"
            disabled={draft.targets.length >= 8}
            onClick={() =>
              setDraft((current) => ({
                ...current,
                targets: [...current.targets, { ...EMPTY_TARGET }],
              }))
            }
          >
            Add target
          </Button>
          <Button loading={saving} onClick={() => void save()}>
            {editingId ? "Save combo" : "Create combo"}
          </Button>
          {editingId && (
            <Button variant="secondary" onClick={reset}>
              Cancel edit
            </Button>
          )}
        </div>
      </Card>

      <div className="flex items-center justify-between gap-3">
        <h2 className="text-lg font-semibold text-text">Routes</h2>
        <span className="text-xs text-text-muted">{combos.length} configured</span>
      </div>

      {loading ? (
        <Card>
          <p className="text-sm text-text-muted" role="status">
            Loading combos…
          </p>
        </Card>
      ) : combos.length === 0 ? (
        <Card>
          <p className="text-sm text-text-muted">No combos configured yet.</p>
        </Card>
      ) : (
        combos.map((combo) => (
          <Card
            key={combo.id}
            title={combo.id}
            subtitle={`${combo.protocol} · ${STRATEGIES.find((entry) => entry.value === combo.strategy)?.label ?? combo.strategy} · tenant ${combo.tenant_id}`}
            action={
              <span
                className={`rounded-full px-2 py-1 text-xs ${
                  combo.enabled
                    ? "bg-feedback-success-surface text-feedback-success-foreground"
                    : "bg-black/5 text-text-muted dark:bg-white/5"
                }`}
              >
                {combo.enabled ? "Enabled" : "Disabled"}
              </span>
            }
          >
            <div className="grid gap-2">
              {combo.targets.map((target, index) => {
                if (target.kind === "combo-ref") {
                  return (
                    <div
                      key={`combo-${target.combo_id}`}
                      className="rounded-lg border border-black/10 px-3 py-2 text-sm dark:border-white/10"
                    >
                      <span className="font-mono text-text">
                        {index + 1}. combo / {target.combo_id}
                      </span>
                      <div className="mt-1 text-xs text-text-muted">
                        Expanded by the proxy
                      </div>
                    </div>
                  );
                }
                const provider = providerById.get(target.provider_id);
                return (
                  <div
                    key={`${target.provider_id}-${target.model}`}
                    className="rounded-lg border border-black/10 px-3 py-2 text-sm dark:border-white/10"
                  >
                    <div className="flex flex-wrap items-center justify-between gap-2">
                      <span className="font-mono text-text">
                        {index + 1}. {target.provider_id} / {target.model}
                      </span>
                      <div className="flex flex-wrap gap-2 text-xs text-text-muted">
                        {target.weight !== undefined && <span>weight {target.weight}</span>}
                        {quotaSummary(quotas[target.provider_id]) && (
                          <span>{quotaSummary(quotas[target.provider_id])}</span>
                        )}
                        {healthSummary(health[target.provider_id]) && (
                          <span>{healthSummary(health[target.provider_id])}</span>
                        )}
                      </div>
                    </div>
                    {provider && (
                      <div className="mt-1 text-xs text-text-muted">{provider.label}</div>
                    )}
                  </div>
                );
              })}
            </div>
            {combo.auto && (
              <div className="mt-3 rounded-lg bg-black/[0.03] p-3 text-xs text-text-muted dark:bg-white/[0.04]">
                Auto weights: quota {combo.auto.weights.quota}, cost {combo.auto.weights.cost},
                context {combo.auto.weights.context}, load {combo.auto.weights.load}
              </div>
            )}
            {combo.context_relay && (
              <div className="mt-3 rounded-lg bg-black/[0.03] p-3 text-xs text-text-muted dark:bg-white/[0.04]">
                Context relay: threshold {combo.context_relay.handoffThreshold}, up to{" "}
                {combo.context_relay.maxMessagesForSummary} messages,{" "}
                {combo.context_relay.relayMode}
                {combo.context_relay.handoffModel
                  ? `, summary model ${combo.context_relay.handoffModel}`
                  : ", active model for summaries"}
              </div>
            )}
            {combo.fusion && (
              <div className="mt-3 rounded-lg bg-black/[0.03] p-3 text-xs text-text-muted dark:bg-white/[0.04]">
                Fusion: minimum {combo.fusion.minPanel} answers, {combo.fusion.stragglerGraceMs} ms
                grace, {combo.fusion.panelTimeoutMs} ms timeout
                {combo.fusion.judgeModel ? `, judge ${combo.fusion.judgeModel}` : ""}
              </div>
            )}
            {combo.pipeline && (
              <div className="mt-3 rounded-lg bg-black/[0.03] p-3 text-xs text-text-muted dark:bg-white/[0.04]">
                Pipeline: {combo.pipeline.maxRetries} transient retries per stage,{" "}
                {combo.pipeline.retryDelayMs} ms delay
              </div>
            )}
            {combo.last_known_good && (
              <div className="mt-3 rounded-lg bg-black/[0.03] p-3 text-xs text-text-muted dark:bg-white/[0.04]">
                Last known good: {combo.last_known_good.provider_id} / {combo.last_known_good.model}
              </div>
            )}
            <div className="mt-4 flex flex-wrap gap-2">
              <Button variant="secondary" disabled={saving} onClick={() => edit(combo)}>
                Edit
              </Button>
              {combo.last_known_good && (
                <Button variant="secondary" disabled={saving} onClick={() => void clearPin(combo)}>
                  Clear last-known-good
                </Button>
              )}
              {combo.enabled && (
                <Button variant="secondary" disabled={saving} onClick={() => void disable(combo)}>
                  Disable
                </Button>
              )}
            </div>
          </Card>
        ))
      )}
    </div>
  );
}
