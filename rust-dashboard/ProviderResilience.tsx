import { useCallback, useEffect, useMemo, useState, type FormEvent } from "react";
import CredentialHealth from "./CredentialHealth";
import {
  clearRustProviderQuota,
  configureRustProviderHealth,
  configureRustProviderQuota,
  listRustProviderHealth,
  listRustProviderQuotas,
  listRustProviders,
  readRustRuntimeSettings,
  refreshRustProviderQuota,
  resetRustProviderHealth,
  saveRustRuntimeSettings,
  type RustProvider,
  type RustProviderHealth,
  type RustProviderQuota,
  type RustProviderQuotaWindow,
  type RustRuntimeSettings,
} from "./api/browserClient";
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
  TableCell,
  TableHeader,
  TableHeading,
  TableRow,
  TextInput,
} from "./components";

type HealthDraft = {
  failureThreshold: string;
  degradationThreshold: string;
  resetTimeoutSeconds: string;
};

type QuotaDraft = {
  sessionRemaining: string;
  sessionReset: string;
  weeklyRemaining: string;
  weeklyReset: string;
  limitReached: boolean;
  ttlSeconds: string;
};

type RuntimeSettingsDraft = {
  quotaPreflightEnabled: boolean;
  quotaPreflightThresholdPercent: string;
  oauthCooldownSeconds: string;
  oauthRetryHints: boolean;
  oauthMaxBackoffSteps: string;
  oauthBreakerFailureThreshold: string;
  oauthBreakerDegradationThreshold: string;
  oauthBreakerResetSeconds: string;
  apikeyCooldownSeconds: string;
  apikeyRetryHints: boolean;
  apikeyMaxBackoffSteps: string;
  apikeyBreakerFailureThreshold: string;
  apikeyBreakerDegradationThreshold: string;
  apikeyBreakerResetSeconds: string;
};

function runtimeSettingsDraft(settings?: RustRuntimeSettings): RuntimeSettingsDraft {
  return {
    quotaPreflightEnabled: settings?.quota_preflight_enabled ?? false,
    quotaPreflightThresholdPercent: String(settings?.quota_preflight_threshold_percent ?? 2),
    oauthCooldownSeconds: String(
      (settings?.oauth_connection_cooldown.base_cooldown_ms ?? 5_000) / 1_000
    ),
    oauthRetryHints: settings?.oauth_connection_cooldown.use_upstream_retry_hints ?? false,
    oauthMaxBackoffSteps: String(settings?.oauth_connection_cooldown.max_backoff_steps ?? 8),
    oauthBreakerFailureThreshold: String(settings?.oauth_provider_breaker.failure_threshold ?? 8),
    oauthBreakerDegradationThreshold: String(
      settings?.oauth_provider_breaker.degradation_threshold ?? 5
    ),
    oauthBreakerResetSeconds: String(
      (settings?.oauth_provider_breaker.reset_timeout_ms ?? 60_000) / 1_000
    ),
    apikeyCooldownSeconds: String(
      (settings?.apikey_connection_cooldown.base_cooldown_ms ?? 3_000) / 1_000
    ),
    apikeyRetryHints: settings?.apikey_connection_cooldown.use_upstream_retry_hints ?? true,
    apikeyMaxBackoffSteps: String(settings?.apikey_connection_cooldown.max_backoff_steps ?? 5),
    apikeyBreakerFailureThreshold: String(
      settings?.apikey_provider_breaker.failure_threshold ?? 12
    ),
    apikeyBreakerDegradationThreshold: String(
      settings?.apikey_provider_breaker.degradation_threshold ?? 7
    ),
    apikeyBreakerResetSeconds: String(
      (settings?.apikey_provider_breaker.reset_timeout_ms ?? 30_000) / 1_000
    ),
  };
}

function healthDraft(health?: RustProviderHealth): HealthDraft {
  return {
    failureThreshold: String(health?.failure_threshold ?? 5),
    degradationThreshold: String(health?.degradation_threshold ?? 2),
    resetTimeoutSeconds: String(
      Math.max(1, Math.round((health?.reset_timeout_ms ?? 30_000) / 1000))
    ),
  };
}

function dateTimeInput(unixMs?: number) {
  if (!unixMs) return "";
  const date = new Date(unixMs);
  const local = new Date(date.getTime() - date.getTimezoneOffset() * 60_000);
  return local.toISOString().slice(0, 16);
}

function quotaDraft(quota?: RustProviderQuota): QuotaDraft {
  return {
    sessionRemaining: quota?.session ? String(quota.session.remaining_percent) : "",
    sessionReset: dateTimeInput(quota?.session?.reset_at_unix_ms),
    weeklyRemaining: quota?.weekly ? String(quota.weekly.remaining_percent) : "",
    weeklyReset: dateTimeInput(quota?.weekly?.reset_at_unix_ms),
    limitReached: quota?.limit_reached ?? false,
    ttlSeconds: quota
      ? String(
          Math.max(1, Math.round((quota.expires_at_unix_ms - quota.observed_at_unix_ms) / 1000))
        )
      : "300",
  };
}

function formatDate(unixMs?: number) {
  return unixMs ? new Date(unixMs).toLocaleString() : "Not reported";
}

function formatWindow(window?: RustProviderQuotaWindow) {
  if (!window) return "Not reported";
  const reset = window.reset_at_unix_ms ? ` · resets ${formatDate(window.reset_at_unix_ms)}` : "";
  return `${window.remaining_percent.toFixed(1)}% remaining${reset}`;
}

function asPositiveInteger(value: string, label: string) {
  const number = Number(value);
  if (!Number.isSafeInteger(number) || number <= 0)
    throw new Error(`${label} must be a positive integer.`);
  return number;
}

function asNonNegativeInteger(value: string, label: string) {
  const number = Number(value);
  if (!Number.isSafeInteger(number) || number < 0)
    throw new Error(`${label} must be a non-negative integer.`);
  return number;
}

function optionalWindow(remaining: string, reset: string): RustProviderQuotaWindow | undefined {
  if (!remaining.trim()) return undefined;
  const percentage = Number(remaining);
  if (!Number.isFinite(percentage) || percentage < 0 || percentage > 100) {
    throw new Error("Quota remaining percentage must be between 0 and 100.");
  }
  if (!reset) return { remaining_percent: percentage };
  const resetAt = new Date(reset).getTime();
  if (!Number.isFinite(resetAt)) throw new Error("Quota reset time is invalid.");
  return { remaining_percent: percentage, reset_at_unix_ms: resetAt };
}

function errorMessage(cause: unknown, fallback: string) {
  return cause instanceof Error ? cause.message : fallback;
}

export default function ProviderResilience() {
  const [providers, setProviders] = useState<RustProvider[]>([]);
  const [health, setHealth] = useState<RustProviderHealth[]>([]);
  const [quotas, setQuotas] = useState<RustProviderQuota[]>([]);
  const [selectedId, setSelectedId] = useState("");
  const [healthForm, setHealthForm] = useState<HealthDraft>(() => healthDraft());
  const [quotaForm, setQuotaForm] = useState<QuotaDraft>(() => quotaDraft());
  const [runtimeSettingsForm, setRuntimeSettingsForm] = useState<RuntimeSettingsDraft>(() =>
    runtimeSettingsDraft()
  );
  const [loading, setLoading] = useState(true);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");

  const load = useCallback(
    () =>
      Promise.all([
        listRustProviders(),
        listRustProviderHealth(),
        listRustProviderQuotas(),
        readRustRuntimeSettings(),
      ]),
    []
  );

  useEffect(() => {
    let active = true;
    void load()
      .then(([nextProviders, nextHealth, nextQuotas, nextRuntimeSettings]) => {
        if (!active) return;
        const nextSelected = nextProviders[0]?.id || "";
        setProviders(nextProviders);
        setHealth(nextHealth);
        setQuotas(nextQuotas);
        setSelectedId(nextSelected);
        setHealthForm(healthDraft(nextHealth.find((item) => item.provider_id === nextSelected)));
        setQuotaForm(quotaDraft(nextQuotas.find((item) => item.provider_id === nextSelected)));
        setRuntimeSettingsForm(runtimeSettingsDraft(nextRuntimeSettings));
      })
      .catch((cause) => {
        if (active) setError(errorMessage(cause, "Could not load provider resilience."));
      })
      .finally(() => {
        if (active) setLoading(false);
      });
    return () => {
      active = false;
    };
  }, [load]);

  const selectedHealth = useMemo(
    () => health.find((item) => item.provider_id === selectedId),
    [health, selectedId]
  );
  const selectedQuota = useMemo(
    () => quotas.find((item) => item.provider_id === selectedId),
    [quotas, selectedId]
  );

  async function perform(action: () => Promise<string>) {
    setBusy(true);
    setError("");
    setNotice("");
    try {
      const message = await action();
      const [nextProviders, nextHealth, nextQuotas, nextRuntimeSettings] = await load();
      setProviders(nextProviders);
      setHealth(nextHealth);
      setQuotas(nextQuotas);
      setHealthForm(healthDraft(nextHealth.find((item) => item.provider_id === selectedId)));
      setQuotaForm(quotaDraft(nextQuotas.find((item) => item.provider_id === selectedId)));
      setRuntimeSettingsForm(runtimeSettingsDraft(nextRuntimeSettings));
      setNotice(message);
    } catch (cause) {
      setError(errorMessage(cause, "Provider resilience update failed."));
    } finally {
      setBusy(false);
    }
  }

  function saveHealth(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    void perform(async () => {
      await configureRustProviderHealth(selectedId, {
        failure_threshold: asPositiveInteger(healthForm.failureThreshold, "Failure threshold"),
        degradation_threshold: asPositiveInteger(
          healthForm.degradationThreshold,
          "Degradation threshold"
        ),
        reset_timeout_ms: asPositiveInteger(healthForm.resetTimeoutSeconds, "Reset timeout") * 1000,
      });
      return `Circuit-breaker policy for ${selectedId} saved.`;
    });
  }

  function saveQuota(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    void perform(async () => {
      const session = optionalWindow(quotaForm.sessionRemaining, quotaForm.sessionReset);
      const weekly = optionalWindow(quotaForm.weeklyRemaining, quotaForm.weeklyReset);
      if (!session && !weekly) throw new Error("Enter at least one quota window.");
      await configureRustProviderQuota(selectedId, {
        ...(session ? { session } : {}),
        ...(weekly ? { weekly } : {}),
        limit_reached: quotaForm.limitReached,
        ttl_seconds: asPositiveInteger(quotaForm.ttlSeconds, "Quota TTL"),
      });
      return `Quota override for ${selectedId} saved.`;
    });
  }

  function saveRuntimeSettings(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    void perform(async () => {
      const threshold = Number(runtimeSettingsForm.quotaPreflightThresholdPercent);
      if (!Number.isFinite(threshold) || threshold < 0 || threshold > 100) {
        throw new Error("Quota cutoff must be between 0 and 100 percent.");
      }
      await saveRustRuntimeSettings({
        quota_preflight_enabled: runtimeSettingsForm.quotaPreflightEnabled,
        quota_preflight_threshold_percent: threshold,
        oauth_connection_cooldown: {
          base_cooldown_ms:
            asNonNegativeInteger(runtimeSettingsForm.oauthCooldownSeconds, "OAuth base cooldown") *
            1_000,
          use_upstream_retry_hints: runtimeSettingsForm.oauthRetryHints,
          max_backoff_steps: asNonNegativeInteger(
            runtimeSettingsForm.oauthMaxBackoffSteps,
            "OAuth max backoff steps"
          ),
        },
        apikey_connection_cooldown: {
          base_cooldown_ms:
            asNonNegativeInteger(
              runtimeSettingsForm.apikeyCooldownSeconds,
              "API-key base cooldown"
            ) * 1_000,
          use_upstream_retry_hints: runtimeSettingsForm.apikeyRetryHints,
          max_backoff_steps: asNonNegativeInteger(
            runtimeSettingsForm.apikeyMaxBackoffSteps,
            "API-key max backoff steps"
          ),
        },
        oauth_provider_breaker: {
          failure_threshold: asPositiveInteger(
            runtimeSettingsForm.oauthBreakerFailureThreshold,
            "OAuth breaker failure threshold"
          ),
          degradation_threshold: asPositiveInteger(
            runtimeSettingsForm.oauthBreakerDegradationThreshold,
            "OAuth breaker degradation threshold"
          ),
          reset_timeout_ms:
            asPositiveInteger(
              runtimeSettingsForm.oauthBreakerResetSeconds,
              "OAuth breaker reset timeout"
            ) * 1_000,
        },
        apikey_provider_breaker: {
          failure_threshold: asPositiveInteger(
            runtimeSettingsForm.apikeyBreakerFailureThreshold,
            "API-key breaker failure threshold"
          ),
          degradation_threshold: asPositiveInteger(
            runtimeSettingsForm.apikeyBreakerDegradationThreshold,
            "API-key breaker degradation threshold"
          ),
          reset_timeout_ms:
            asPositiveInteger(
              runtimeSettingsForm.apikeyBreakerResetSeconds,
              "API-key breaker reset timeout"
            ) * 1_000,
        },
      });
      return "Global routing and cooldown policy saved.";
    });
  }

  const currentProvider = providers.find((provider) => provider.id === selectedId);

  function selectProvider(providerId: string) {
    setSelectedId(providerId);
    setHealthForm(healthDraft(health.find((item) => item.provider_id === providerId)));
    setQuotaForm(quotaDraft(quotas.find((item) => item.provider_id === providerId)));
  }

  if (loading) return <LoadingStatus className="p-6">Loading provider resilience…</LoadingStatus>;

  return (
    <section className="mx-auto max-w-7xl space-y-6 p-6">
      <div>
        <PageTitle>Provider resilience and quotas</PageTitle>
        <p className="mt-1 text-ink-muted">
          Manage circuit breakers, connection cooldowns and provider quotas.
          Changes are durable and affect routing on every proxy replica.
        </p>
      </div>

      {error && (
        <Feedback as="p" role="alert">
          {error}
        </Feedback>
      )}
      {notice && <p role="status">{notice}</p>}

      <CredentialHealth />

      <form className="space-y-4 rounded border border-elevation-base-border p-4" onSubmit={saveRuntimeSettings}>
        <div>
          <SectionTitle>Global routing resilience</SectionTitle>
          <p className="text-sm text-ink-muted">
            Skip connections whose fresh session or weekly quota is at or below the cutoff before
            reserving usage or calling the provider. Unknown and expired telemetry remains eligible.
          </p>
        </div>
        <FieldLabel className="block">
          <TextInput
            type="checkbox"
            checked={runtimeSettingsForm.quotaPreflightEnabled}
            onChange={(event) =>
              setRuntimeSettingsForm({
                ...runtimeSettingsForm,
                quotaPreflightEnabled: event.target.checked,
              })
            }
          />{" "}
          Enable quota preflight
        </FieldLabel>
        <FieldLabel className="block max-w-xs">
          Minimum remaining quota (%)
          <TextInput
            type="number"
            min="0"
            max="100"
            step="0.1"
            required
            value={runtimeSettingsForm.quotaPreflightThresholdPercent}
            onChange={(event) =>
              setRuntimeSettingsForm({
                ...runtimeSettingsForm,
                quotaPreflightThresholdPercent: event.target.value,
              })
            }
          />
        </FieldLabel>
        <div className="grid gap-4 md:grid-cols-2">
          <FieldGroup className="space-y-3 rounded border border-elevation-base-border p-3">
            <FieldLegend className="px-1 font-medium">OAuth connections</FieldLegend>
            <FieldLabel className="block">
              Base cooldown (seconds)
              <TextInput
                type="number"
                min="0"
                max="300"
                required
                value={runtimeSettingsForm.oauthCooldownSeconds}
                onChange={(event) =>
                  setRuntimeSettingsForm({
                    ...runtimeSettingsForm,
                    oauthCooldownSeconds: event.target.value,
                  })
                }
              />
            </FieldLabel>
            <FieldLabel className="block">
              Maximum backoff steps
              <TextInput
                type="number"
                min="0"
                max="16"
                required
                value={runtimeSettingsForm.oauthMaxBackoffSteps}
                onChange={(event) =>
                  setRuntimeSettingsForm({
                    ...runtimeSettingsForm,
                    oauthMaxBackoffSteps: event.target.value,
                  })
                }
              />
            </FieldLabel>
            <FieldLabel className="block">
              <TextInput
                type="checkbox"
                checked={runtimeSettingsForm.oauthRetryHints}
                onChange={(event) =>
                  setRuntimeSettingsForm({
                    ...runtimeSettingsForm,
                    oauthRetryHints: event.target.checked,
                  })
                }
              />{" "}
              Trust upstream retry hints
            </FieldLabel>
            <p className="border-t border-elevation-base-border pt-3 text-sm font-medium">Circuit breaker</p>
            <FieldLabel className="block">
              Failures before open
              <TextInput
                type="number"
                min="1"
                max="1000"
                required
                value={runtimeSettingsForm.oauthBreakerFailureThreshold}
                onChange={(event) =>
                  setRuntimeSettingsForm({
                    ...runtimeSettingsForm,
                    oauthBreakerFailureThreshold: event.target.value,
                  })
                }
              />
            </FieldLabel>
            <FieldLabel className="block">
              Failures before degraded
              <TextInput
                type="number"
                min="1"
                max="1000"
                required
                value={runtimeSettingsForm.oauthBreakerDegradationThreshold}
                onChange={(event) =>
                  setRuntimeSettingsForm({
                    ...runtimeSettingsForm,
                    oauthBreakerDegradationThreshold: event.target.value,
                  })
                }
              />
            </FieldLabel>
            <FieldLabel className="block">
              Reset timeout (seconds)
              <TextInput
                type="number"
                min="1"
                max="86400"
                required
                value={runtimeSettingsForm.oauthBreakerResetSeconds}
                onChange={(event) =>
                  setRuntimeSettingsForm({
                    ...runtimeSettingsForm,
                    oauthBreakerResetSeconds: event.target.value,
                  })
                }
              />
            </FieldLabel>
          </FieldGroup>
          <FieldGroup className="space-y-3 rounded border border-elevation-base-border p-3">
            <FieldLegend className="px-1 font-medium">API-key connections</FieldLegend>
            <FieldLabel className="block">
              Base cooldown (seconds)
              <TextInput
                type="number"
                min="0"
                max="300"
                required
                value={runtimeSettingsForm.apikeyCooldownSeconds}
                onChange={(event) =>
                  setRuntimeSettingsForm({
                    ...runtimeSettingsForm,
                    apikeyCooldownSeconds: event.target.value,
                  })
                }
              />
            </FieldLabel>
            <FieldLabel className="block">
              Maximum backoff steps
              <TextInput
                type="number"
                min="0"
                max="16"
                required
                value={runtimeSettingsForm.apikeyMaxBackoffSteps}
                onChange={(event) =>
                  setRuntimeSettingsForm({
                    ...runtimeSettingsForm,
                    apikeyMaxBackoffSteps: event.target.value,
                  })
                }
              />
            </FieldLabel>
            <FieldLabel className="block">
              <TextInput
                type="checkbox"
                checked={runtimeSettingsForm.apikeyRetryHints}
                onChange={(event) =>
                  setRuntimeSettingsForm({
                    ...runtimeSettingsForm,
                    apikeyRetryHints: event.target.checked,
                  })
                }
              />{" "}
              Trust upstream retry hints
            </FieldLabel>
            <p className="border-t border-elevation-base-border pt-3 text-sm font-medium">Circuit breaker</p>
            <FieldLabel className="block">
              Failures before open
              <TextInput
                type="number"
                min="1"
                max="1000"
                required
                value={runtimeSettingsForm.apikeyBreakerFailureThreshold}
                onChange={(event) =>
                  setRuntimeSettingsForm({
                    ...runtimeSettingsForm,
                    apikeyBreakerFailureThreshold: event.target.value,
                  })
                }
              />
            </FieldLabel>
            <FieldLabel className="block">
              Failures before degraded
              <TextInput
                type="number"
                min="1"
                max="1000"
                required
                value={runtimeSettingsForm.apikeyBreakerDegradationThreshold}
                onChange={(event) =>
                  setRuntimeSettingsForm({
                    ...runtimeSettingsForm,
                    apikeyBreakerDegradationThreshold: event.target.value,
                  })
                }
              />
            </FieldLabel>
            <FieldLabel className="block">
              Reset timeout (seconds)
              <TextInput
                type="number"
                min="1"
                max="86400"
                required
                value={runtimeSettingsForm.apikeyBreakerResetSeconds}
                onChange={(event) =>
                  setRuntimeSettingsForm({
                    ...runtimeSettingsForm,
                    apikeyBreakerResetSeconds: event.target.value,
                  })
                }
              />
            </FieldLabel>
          </FieldGroup>
        </div>
        <Button type="submit" disabled={busy}>
          Save global policy
        </Button>
      </form>

      {providers.length === 0 ? (
        <p>Add a provider before configuring resilience.</p>
      ) : (
        <>
          <FieldLabel className="block max-w-xl">
            Provider connection
            <SelectField
              value={selectedId}
              disabled={busy}
              onChange={(event) => selectProvider(event.target.value)}
            >
              {providers.map((provider) => (
                <option key={provider.id} value={provider.id}>
                  {provider.label} ({provider.id})
                </option>
              ))}
            </SelectField>
          </FieldLabel>

          <div className="grid gap-4 md:grid-cols-2 xl:grid-cols-4">
            <Surface as="article" className="p-4">
              <SectionTitle>Connection</SectionTitle>
              <p>{currentProvider?.enabled ? "Enabled" : "Disabled"}</p>
              <p className="text-sm text-ink-muted">{currentProvider?.provider}</p>
            </Surface>
            <Surface as="article" className="p-4">
              <SectionTitle>Circuit</SectionTitle>
              <p>{selectedHealth?.state ?? "closed"}</p>
              <p className="text-sm text-ink-muted">
                {selectedHealth?.failure_count ?? 0} failures ·{" "}
                {selectedHealth?.retry_after_ms ?? 0} ms retry
              </p>
            </Surface>
            <Surface as="article" className="p-4">
              <SectionTitle>Account state</SectionTitle>
              <p>{selectedHealth?.terminal_status ?? "available"}</p>
              <p className="text-sm text-ink-muted">
                cooldown {selectedHealth?.connection_retry_after_ms ?? 0} ms
              </p>
            </Surface>
            <Surface as="article" className="p-4">
              <SectionTitle>Quota</SectionTitle>
              <p>
                {selectedQuota?.limit_reached
                  ? "Exhausted"
                  : selectedQuota
                    ? "Available"
                    : "Unknown"}
              </p>
              <p className="text-sm text-ink-muted">
                {selectedQuota
                  ? `expires ${formatDate(selectedQuota.expires_at_unix_ms)}`
                  : "No snapshot"}
              </p>
            </Surface>
          </div>

          {(selectedHealth?.model_lockouts.length ?? 0) > 0 && (
            <Surface className="overflow-x-auto p-4">
              <SectionTitle className="mb-3">Model lockouts</SectionTitle>
              <DataTable className="w-full text-left">
                <TableHeader>
                  <TableRow>
                    <TableHeading className="p-2">Model</TableHeading>
                    <TableHeading className="p-2">Status</TableHeading>
                    <TableHeading className="p-2">Retry</TableHeading>
                    <TableHeading className="p-2">Until</TableHeading>
                  </TableRow>
                </TableHeader>
                <tbody>
                  {selectedHealth?.model_lockouts.map((lockout) => (
                    <TableRow key={lockout.model}>
                      <TableCell className="border-t border-elevation-base-border p-2">{lockout.model}</TableCell>
                      <TableCell className="border-t border-elevation-base-border p-2">{lockout.status}</TableCell>
                      <TableCell className="border-t border-elevation-base-border p-2">{lockout.retry_after_ms} ms</TableCell>
                      <TableCell className="border-t border-elevation-base-border p-2">
                        {formatDate(lockout.until_unix_ms)}
                      </TableCell>
                    </TableRow>
                  ))}
                </tbody>
              </DataTable>
            </Surface>
          )}

          <div className="grid gap-6 lg:grid-cols-2">
            <form className="space-y-4 rounded border border-elevation-base-border p-4" onSubmit={saveHealth}>
              <SectionTitle>Circuit-breaker policy</SectionTitle>
              <FieldLabel className="block">
                Failures before opening
                <TextInput
                  type="number"
                  min="1"
                  required
                  value={healthForm.failureThreshold}
                  onChange={(event) =>
                    setHealthForm({ ...healthForm, failureThreshold: event.target.value })
                  }
                />
              </FieldLabel>
              <FieldLabel className="block">
                Failures before degradation
                <TextInput
                  type="number"
                  min="1"
                  required
                  value={healthForm.degradationThreshold}
                  onChange={(event) =>
                    setHealthForm({ ...healthForm, degradationThreshold: event.target.value })
                  }
                />
              </FieldLabel>
              <FieldLabel className="block">
                Reset timeout (seconds)
                <TextInput
                  type="number"
                  min="1"
                  required
                  value={healthForm.resetTimeoutSeconds}
                  onChange={(event) =>
                    setHealthForm({ ...healthForm, resetTimeoutSeconds: event.target.value })
                  }
                />
              </FieldLabel>
              <div className="flex flex-wrap gap-3">
                <Button type="submit" disabled={busy}>
                  Save circuit policy
                </Button>
                <Button variant="secondary"
                  type="button"
                  disabled={busy}
                  onClick={() =>
                    void perform(async () => {
                      await resetRustProviderHealth(selectedId);
                      return `Health state for ${selectedId} reset.`;
                    })
                  }
                >
                  Reset runtime health
                </Button>
              </div>
            </form>

            <form className="space-y-4 rounded border border-elevation-base-border p-4" onSubmit={saveQuota}>
              <div>
                <SectionTitle>Provider quota</SectionTitle>
                <p className="text-sm text-ink-muted">
                  Session: {formatWindow(selectedQuota?.session)}
                </p>
                <p className="text-sm text-ink-muted">
                  Weekly: {formatWindow(selectedQuota?.weekly)}
                </p>
              </div>
              <div className="grid gap-3 sm:grid-cols-2">
                <FieldLabel>
                  Session remaining (%)
                  <TextInput
                    type="number"
                    min="0"
                    max="100"
                    step="0.1"
                    value={quotaForm.sessionRemaining}
                    onChange={(event) =>
                      setQuotaForm({ ...quotaForm, sessionRemaining: event.target.value })
                    }
                  />
                </FieldLabel>
                <FieldLabel>
                  Session reset
                  <TextInput
                    type="datetime-local"
                    value={quotaForm.sessionReset}
                    onChange={(event) =>
                      setQuotaForm({ ...quotaForm, sessionReset: event.target.value })
                    }
                  />
                </FieldLabel>
                <FieldLabel>
                  Weekly remaining (%)
                  <TextInput
                    type="number"
                    min="0"
                    max="100"
                    step="0.1"
                    value={quotaForm.weeklyRemaining}
                    onChange={(event) =>
                      setQuotaForm({ ...quotaForm, weeklyRemaining: event.target.value })
                    }
                  />
                </FieldLabel>
                <FieldLabel>
                  Weekly reset
                  <TextInput
                    type="datetime-local"
                    value={quotaForm.weeklyReset}
                    onChange={(event) =>
                      setQuotaForm({ ...quotaForm, weeklyReset: event.target.value })
                    }
                  />
                </FieldLabel>
              </div>
              <FieldLabel className="block">
                Snapshot TTL (seconds)
                <TextInput
                  type="number"
                  min="1"
                  required
                  value={quotaForm.ttlSeconds}
                  onChange={(event) =>
                    setQuotaForm({ ...quotaForm, ttlSeconds: event.target.value })
                  }
                />
              </FieldLabel>
              <FieldLabel className="block">
                <TextInput
                  type="checkbox"
                  checked={quotaForm.limitReached}
                  onChange={(event) =>
                    setQuotaForm({ ...quotaForm, limitReached: event.target.checked })
                  }
                />{" "}
                Force exhausted state
              </FieldLabel>
              <div className="flex flex-wrap gap-3">
                <Button type="submit" disabled={busy}>
                  Save manual snapshot
                </Button>
                <Button variant="secondary"
                  type="button"
                  disabled={busy}
                  onClick={() =>
                    void perform(async () => {
                      const result = await refreshRustProviderQuota(selectedId);
                      return result.refreshed
                        ? `Quota for ${selectedId} refreshed.`
                        : `Quota refresh: ${result.category}.`;
                    })
                  }
                >
                  Refresh from provider
                </Button>
                <Button variant="secondary"
                  type="button"
                  disabled={busy || !selectedQuota}
                  onClick={() =>
                    void perform(async () => {
                      await clearRustProviderQuota(selectedId);
                      return `Quota snapshot for ${selectedId} cleared.`;
                    })
                  }
                >
                  Clear snapshot
                </Button>
              </div>
            </form>
          </div>

          {(selectedQuota?.models?.length ?? 0) > 0 && (
            <Surface className="overflow-x-auto p-4">
              <SectionTitle className="mb-3">Model quotas</SectionTitle>
              <DataTable className="w-full text-left">
                <TableHeader>
                  <TableRow>
                    <TableHeading className="p-2">Model</TableHeading>
                    <TableHeading className="p-2">Session</TableHeading>
                    <TableHeading className="p-2">Weekly</TableHeading>
                    <TableHeading className="p-2">State</TableHeading>
                  </TableRow>
                </TableHeader>
                <tbody>
                  {selectedQuota?.models?.map((model) => (
                    <TableRow key={model.model_id}>
                      <TableCell className="border-t border-elevation-base-border p-2">{model.model_id}</TableCell>
                      <TableCell className="border-t border-elevation-base-border p-2">{formatWindow(model.session)}</TableCell>
                      <TableCell className="border-t border-elevation-base-border p-2">{formatWindow(model.weekly)}</TableCell>
                      <TableCell className="border-t border-elevation-base-border p-2">
                        {model.limit_reached ? "Exhausted" : "Available"}
                      </TableCell>
                    </TableRow>
                  ))}
                </tbody>
              </DataTable>
            </Surface>
          )}
        </>
      )}
    </section>
  );
}
