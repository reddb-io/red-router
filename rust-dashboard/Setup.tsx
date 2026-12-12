import { steps as stepsAppearance } from "@reddb-io/design-system/base/recipes";
import { Icon, type IconName } from "./Icon";
import { useEffect, useState } from "react";
import {
  listRustClientKeys,
  listRustCombos,
  listRustProviders,
  readRustAuthConfig,
  readRustRuntimeStatus,
  type RustAuthConfig,
  type RustClientKey,
  type RustCombo,
  type RustProvider,
} from "./api/browserClient";
import { Card, Feedback, Link, PageTitle } from "./components";

export type SetupStepState = "done" | "todo" | "attention" | "optional";

export interface SetupStep {
  id: string;
  title: string;
  detail: string;
  state: SetupStepState;
  href: string;
  action: string;
}

export interface SetupInput {
  ready: boolean;
  providers: RustProvider[];
  keys: RustClientKey[];
  combos: RustCombo[];
  auth: RustAuthConfig | null;
}

function plural(count: number, word: string): string {
  return `${count} ${word}${count === 1 ? "" : "s"}`;
}

/** The first-run checklist the legacy onboarding wizard walked through. */
export function setupSteps({ ready, providers, keys, combos, auth }: SetupInput): SetupStep[] {
  const usable = providers.filter(
    (provider) =>
      provider.enabled && provider.has_credential && !provider.credential_expired && !provider.reauth_required
  );
  const broken = providers.filter(
    (provider) => provider.enabled && (provider.credential_expired || provider.reauth_required)
  );
  const activeKeys = keys.filter((key) => key.enabled);
  const activeCombos = combos.filter((combo) => combo.enabled);
  return [
    {
      id: "gateway",
      title: "Gateway is ready",
      detail: ready
        ? "The daemon answers its readiness check."
        : "The readiness check fails: storage or the control plane is not available yet.",
      state: ready ? "done" : "attention",
      href: "/dashboard",
      action: "Open overview",
    },
    {
      id: "providers",
      title: "Connect a provider account",
      detail:
        usable.length > 0
          ? `${plural(usable.length, "account")} can serve requests${broken.length ? `; ${plural(broken.length, "account")} needs sign-in again` : ""}.`
          : broken.length > 0
            ? `${plural(broken.length, "account")} needs sign-in again before it can serve requests.`
            : "Add an API key or sign in with an OAuth provider so the gateway has somewhere to send requests.",
      state: usable.length > 0 ? (broken.length ? "attention" : "done") : broken.length ? "attention" : "todo",
      href: "/dashboard/providers",
      action: usable.length > 0 ? "Manage providers" : "Add a provider",
    },
    {
      id: "keys",
      title: "Issue a client key",
      detail:
        activeKeys.length > 0
          ? `${plural(activeKeys.length, "enabled key")} can call the gateway.`
          : "Applications authenticate to the gateway with a client key.",
      state: activeKeys.length > 0 ? "done" : "todo",
      href: "/dashboard/api-manager",
      action: activeKeys.length > 0 ? "Manage keys" : "Create a key",
    },
    {
      id: "combos",
      title: "Group models into a combo",
      detail:
        activeCombos.length > 0
          ? `${plural(activeCombos.length, "combo")} route with fallback.`
          : "Optional: a combo falls back across models and providers under one name.",
      state: activeCombos.length > 0 ? "done" : "optional",
      href: "/dashboard/combos",
      action: activeCombos.length > 0 ? "Manage combos" : "Create a combo",
    },
    {
      id: "sign-in",
      title: "Set up single sign-on",
      detail: auth?.oidc_browser_login
        ? "Administrators can sign in with your identity provider."
        : "Optional: sign in with an OpenID Connect provider instead of the administrator key.",
      state: auth?.oidc_browser_login ? "done" : "optional",
      href: "/dashboard/oidc",
      action: "Open single sign-on",
    },
    {
      id: "test",
      title: "Send a test request",
      detail: "Try a model or combo with your client key in the playground.",
      state: usable.length > 0 && activeKeys.length > 0 ? "todo" : "optional",
      href: "/dashboard/playground",
      action: "Open playground",
    },
    {
      id: "endpoint",
      title: "Point your tools at the gateway",
      detail: "Copy the base URL and client configuration for OpenAI- and Anthropic-compatible tools.",
      state: "optional",
      href: "/dashboard/endpoint",
      action: "Open endpoint",
    },
  ];
}

const setupStyle = stepsAppearance();

const stateLabels: Record<SetupStepState, { label: string; icon: IconName; className: string }> = {
  done: { label: "Done", icon: "check_circle", className: "text-feedback-success-foreground" },
  todo: { label: "To do", icon: "radio_button_unchecked", className: "text-primary" },
  attention: { label: "Needs attention", icon: "error", className: "text-feedback-warning-foreground" },
  optional: { label: "Optional", icon: "circle", className: "text-ink-muted" },
};

export default function Setup() {
  const [input, setInput] = useState<SetupInput | null>(null);
  const [error, setError] = useState("");

  useEffect(() => {
    let active = true;
    const controller = new AbortController();
    Promise.all([
      readRustRuntimeStatus(controller.signal).catch(() => ({ ready: false })),
      listRustProviders(),
      listRustClientKeys(),
      listRustCombos(),
      readRustAuthConfig(controller.signal).catch(() => null),
    ])
      .then(([status, providers, keys, combos, auth]) => {
        if (active) setInput({ ready: status.ready, providers, keys, combos, auth });
      })
      .catch((cause) => {
        if (active) setError(cause instanceof Error ? cause.message : "Could not load the setup state.");
      });
    return () => {
      active = false;
      controller.abort();
    };
  }, []);

  const steps = input ? setupSteps(input) : [];
  const required = steps.filter((step) => step.state !== "optional");
  const completed = required.filter((step) => step.state === "done").length;

  return (
    <section className="space-y-6 p-6">
      <div>
        <PageTitle>Setup</PageTitle>
        <p className="mt-1 text-sm text-ink-muted">
          Get the gateway serving requests: connect a provider, issue a client key and send a first request.
        </p>
      </div>
      {error && (
        <Feedback as="p" role="alert">
          {error}
        </Feedback>
      )}
      {!input && !error && <p className="text-sm text-ink-muted">Checking your gateway…</p>}
      {input && (
        <Card
          title="Getting started"
          subtitle={`${completed} of ${required.length} essential steps complete.`}
        >
          <ol className={setupStyle.list()} aria-label="Setup steps">
            {steps.map((step) => {
              const state = stateLabels[step.state];
              return (
                <li key={step.id} className={setupStyle.item({ class: setupStyle.content({ class: "flex-wrap items-start" }) })}>
                  <span className={setupStyle.marker({ class: state.className })}><Icon name={state.icon} /></span>
                  <div className="min-w-0 flex-1">
                    <p className="font-medium">
                      {step.title} <span className={`ms-1 text-xs ${state.className}`}>{state.label}</span>
                    </p>
                    <p className="mt-1 text-sm text-ink-muted">{step.detail}</p>
                  </div>
                  <Link
                    href={step.href}
                    className="inline-flex min-h-10 items-center rounded border border-elevation-base-border px-3 py-2 text-sm font-medium hover:bg-muted/50"
                  >
                    {step.action}
                  </Link>
                </li>
              );
            })}
          </ol>
        </Card>
      )}
    </section>
  );
}
