import { Icon, type IconName } from "./Icon";
import { DashboardDialogs } from "./DashboardDialogs";
import {
  lazy,
  Suspense,
  useEffect,
  useState,
  type ComponentType,
  type MouseEvent,
  type ReactNode,
} from "react";
import { createRoot } from "react-dom/client";
import { breadcrumbs, logo, logoMark } from "@reddb-io/design-system/base/recipes";
import { applicationShell, navItem, sidebarLayout, sidebarNavigation, sidebarRail } from "@reddb-io/design-system/app/recipes";
import { Button, Divider, Feedback, LoadingStatus, SectionTitle, Tooltip } from "./components";
import {
  readRustAdminCsrfCookie,
  readRustAuthConfig,
  type RustAuthConfig,
} from "./api/browserClient";
import "./dashboard.css";
import { resolveSpaPage, spaPageRoutes, type SpaPageId } from "./routes";
import { isBatchPage, navigateBatchPage } from "./batchNavigation";
import { SignInScreen } from "./SignInScreen";
import { redRouterLogo } from "./brand";

const Overview = lazy(() => import("./Overview"));
const Endpoints = lazy(() => import("./Endpoints"));
const ApiEndpoints = lazy(() => import("./ApiEndpoints"));
const Radar = lazy(() => import("./Radar"));
const AgentSkills = lazy(() => import("./AgentSkills"));
const FeatureFlags = lazy(() => import("./FeatureFlags"));
const RouteTrace = lazy(() => import("./RouteTrace"));
const Mcp = lazy(() => import("./Mcp"));
const Playground = lazy(() => import("./Playground"));
const BatchWorkspace = lazy(() => import("./BatchWorkspace"));
const Providers = lazy(() => import("./pages/RustProvidersPageClient"));
const Combos = lazy(() => import("./pages/RustCombosPageClient"));
const Compression = lazy(() => import("./Compression"));
const Keys = lazy(() => import("./pages/RustApiManagerPageClient"));
const SharedBudgets = lazy(() => import("./SharedBudgets"));
const Pricing = lazy(() => import("./Pricing"));
const QuotaShare = lazy(() => import("./QuotaShare"));
const UsageSinks = lazy(() => import("./UsageSinks"));
const Webhooks = lazy(() => import("./Webhooks"));
const Guardrails = lazy(() => import("./Guardrails"));
const Memory = lazy(() => import("./Memory"));
const A2a = lazy(() => import("./A2a"));
const AcpAgents = lazy(() => import("./AcpAgents"));
const Conductor = lazy(() => import("./Conductor"));
const CloudAgents = lazy(() => import("./CloudAgents"));
const Plugins = lazy(() => import("./Plugins"));
const Orchestration = lazy(() => import("./Orchestration"));
const UsageReport = lazy(() => import("./UsageReport"));
const RequestLog = lazy(() => import("./RequestLog"));
const OidcSettings = lazy(() => import("./OidcSettings"));
const ModelCatalog = lazy(() => import("./ModelCatalog"));
const LegacyUsage = lazy(() => import("./LegacyUsage"));
const Organizations = lazy(() => import("./Organizations"));
const AuditLog = lazy(() => import("./AuditLog"));
const ProviderResilience = lazy(() => import("./ProviderResilience"));
const AccessTokens = lazy(() => import("./AccessTokens"));
const Relay = lazy(() => import("./Relay"));
const Skills = lazy(() => import("./Skills"));
const Proxies = lazy(() => import("./Proxies"));
const Settings = lazy(() => import("./Settings"));
const Setup = lazy(() => import("./Setup"));
const Translator = lazy(() => import("./Translator"));

const pageComponents: Record<SpaPageId, ComponentType> = {
  overview: Overview,
  endpoints: Endpoints,
  "api-endpoints": ApiEndpoints,
  radar: Radar,
  "agent-skills": AgentSkills,
  "feature-flags": FeatureFlags,
  "route-trace": RouteTrace,
  mcp: Mcp,
  playground: Playground,
  batches: BatchWorkspace,
  files: BatchWorkspace,
  providers: Providers,
  resilience: ProviderResilience,
  models: ModelCatalog,
  combos: Combos,
  compression: Compression,
  keys: Keys,
  budgets: SharedBudgets,
  pricing: Pricing,
  "quota-share": QuotaShare,
  "usage-sinks": UsageSinks,
  webhooks: Webhooks,
  usage: UsageReport,
  "request-log": RequestLog,
  "legacy-usage": LegacyUsage,
  organizations: Organizations,
  audit: AuditLog,
  guardrails: Guardrails,
  memory: Memory,
  a2a: A2a,
  "acp-agents": AcpAgents,
  conductor: Conductor,
  "cloud-agents": CloudAgents,
  plugins: Plugins,
  orchestration: Orchestration,
  oidc: OidcSettings,
  "access-tokens": AccessTokens,
  relay: Relay,
  proxies: Proxies,
  settings: Settings,
  setup: Setup,
  translator: Translator,
  skills: Skills,
};

interface NavigationArea {
  id: string;
  label: string;
  description: string;
  icon: IconName;
  pages: readonly SpaPageId[];
}

const navigationAreas: readonly NavigationArea[] = [
  {
    id: "home",
    label: "Home",
    description: "Runtime overview",
    icon: "space_dashboard",
    pages: ["overview", "setup"],
  },
  {
    id: "routing",
    label: "Routing",
    description: "Providers, models and fallback",
    icon: "alt_route",
    pages: ["endpoints", "mcp", "providers", "resilience", "models", "radar", "combos", "compression"],
  },
  {
    id: "access",
    label: "Access",
    description: "Clients, budgets and tenants",
    icon: "vpn_key",
    pages: ["keys", "budgets", "quota-share", "organizations", "relay"],
  },
  {
    id: "observe",
    label: "Observe",
    description: "Usage, exports, alerts and audit",
    icon: "monitoring",
    pages: ["usage", "pricing", "legacy-usage", "usage-sinks", "request-log", "route-trace", "webhooks", "audit"],
  },
  {
    id: "tools",
    label: "Tools",
    description: "Test your gateway",
    icon: "build",
    pages: ["playground", "api-endpoints", "batches", "files", "translator", "skills", "agent-skills"],
  },
  {
    id: "system",
    label: "System",
    description: "Settings, authentication and security",
    icon: "settings",
    pages: ["settings", "feature-flags", "guardrails", "memory", "a2a", "acp-agents", "conductor", "cloud-agents", "orchestration", "plugins", "oidc", "access-tokens", "proxies"],
  },
] as const;

const pageIcons: Record<SpaPageId, IconName> = {
  overview: "space_dashboard",
  endpoints: "cable",
  "api-endpoints": "terminal",
  "agent-skills": "smart_toy",
  radar: "radar",
  "route-trace": "alt_route",
  "feature-flags": "flag",
  playground: "science",
  batches: "stacks",
  files: "folder_open",
  mcp: "hub",
  providers: "dns",
  resilience: "health_and_safety",
  models: "database",
  combos: "account_tree",
  compression: "compress",
  keys: "vpn_key",
  budgets: "payments",
  pricing: "sell",
  "quota-share": "pie_chart",
  "usage-sinks": "output",
  webhooks: "webhook",
  usage: "monitoring",
  "legacy-usage": "query_stats",
  organizations: "business",
  "request-log": "checklist",
  audit: "policy",
  guardrails: "shield",
  memory: "psychology",
  a2a: "hub",
  "acp-agents": "smart_toy",
  conductor: "lan",
  "cloud-agents": "cloud",
  plugins: "extension",
  orchestration: "account_tree",
  oidc: "settings_account_box",
  "access-tokens": "terminal",
  relay: "swap_horiz",
  proxies: "lan",
  settings: "tune",
  setup: "checklist",
  translator: "translate",
  skills: "extension",
};

function BrandMark({ compact = false }: { compact?: boolean }) {
  return (
    <a
      href="/dashboard"
      className={logo({ interactive: true, class: compact ? "m-0" : "gap-[var(--reddb-spatial-gap-md)]" })}
      aria-label="RedRouter home"
    >
      <img src={redRouterLogo} width={36} height={36} alt="" className={logoMark()} />
      {!compact && (
        <span className="min-w-0">
          <span className="block truncate text-sm font-bold tracking-tight text-foreground">
            RedRouter
          </span>
          <span className="block text-[10px] font-medium uppercase tracking-[0.18em] text-ink-muted">
            AI gateway
          </span>
        </span>
      )}
    </a>
  );
}

const shell = applicationShell();
const rail = sidebarRail();
const sidePanel = sidebarLayout({ panelOpen: true });
const pageNavigation = sidebarNavigation();
const navigationPath = breadcrumbs();

function AreaRail({
  selectedId,
  onSelect,
}: {
  selectedId: string;
  onSelect: (id: string) => void;
}) {
  return (
    <nav
      aria-label="Product areas"
      className={rail.root()}
    >
      <BrandMark compact />
      <Divider />
      <ul className={rail.list({ class: rail.middle() })}>
        {navigationAreas.map((area) => {
          const selected = area.id === selectedId;
          return (
            <li key={area.id} className="w-full">
              <Tooltip content={area.label}>
              <button
                type="button"
                aria-label={area.label}
                aria-pressed={selected}
                onClick={() => onSelect(area.id)}
                className={rail.item()}
              >
                <span className={rail.fallback()}><Icon name={area.icon} /></span>
              </button>
              </Tooltip>
            </li>
          );
        })}
      </ul>
    </nav>
  );
}

function NavigationPanel({
  area,
  currentId,
  onNavigate,
}: {
  area: NavigationArea;
  currentId: SpaPageId | null;
  onNavigate?: () => void;
}) {
  return (
    <aside
      aria-label="Dashboard navigation"
      className={pageNavigation.root({
        class: [sidePanel.panel(), "h-full w-[264px] max-w-[calc(100dvw-4.5rem)] shrink-0 md:max-w-none"],
      })}
    >
      <div className="border-b border-elevation-sunken-border p-[var(--reddb-spatial-inset-lg)]">
        <p className="text-[10px] font-semibold uppercase tracking-[0.18em] text-ink-muted">
          Workspace
        </p>
        <SectionTitle className="mt-1 text-lg">{area.label}</SectionTitle>
        <p className="mt-1 text-xs leading-5 text-ink-muted">{area.description}</p>
      </div>
      <nav aria-label={`${area.label} pages`} className="custom-scrollbar min-h-0 flex-1 overflow-y-auto p-[var(--reddb-spatial-inset-sm)]">
        <ul className={pageNavigation.list()}>
          {area.pages.map((pageId) => {
            const page = spaPageRoutes.find((candidate) => candidate.id === pageId)!;
            const selected = currentId === pageId;
            const item = navItem({ current: selected });
            return (
              <li key={page.id} className={pageNavigation.item()}>
                <a
                  href={page.path}
                  onClick={(event: MouseEvent<HTMLAnchorElement>) => {
                    if (isBatchPage(currentId) && isBatchPage(page.id)) {
                      navigateBatchPage(event, page.path);
                    }
                    onNavigate?.();
                  }}
                  aria-current={selected ? "page" : undefined}
                  className={item.root()}
                >
                  <Icon name={pageIcons[pageId]} className={item.icon()} />
                  <span className={item.label()}>{page.label}</span>
                  {selected && <Icon name="chevron_right" className={item.trailing()} />}
                </a>
              </li>
            );
          })}
        </ul>
      </nav>
    </aside>
  );
}

function DashboardShell({
  currentId,
  onSignOut,
  error,
  children,
}: {
  currentId: SpaPageId | null;
  onSignOut: () => void;
  error: string;
  children: ReactNode;
}) {
  const currentArea =
    navigationAreas.find((area) => currentId && area.pages.includes(currentId)) ??
    navigationAreas[0];
  const [selectedAreaId, setSelectedAreaId] = useState(currentArea.id);
  const [panelOpen, setPanelOpen] = useState(true);
  const [mobileOpen, setMobileOpen] = useState(false);
  const selectedArea =
    navigationAreas.find((area) => area.id === selectedAreaId) ?? currentArea;
  const currentPage = spaPageRoutes.find((page) => page.id === currentId);

  return (
    <div className={shell.root({ class: "h-dvh min-h-0 flex-row overflow-hidden" })}>
      <div className="hidden h-full shrink-0 md:flex">
        <AreaRail
          selectedId={selectedArea.id}
          onSelect={(id) => {
            setSelectedAreaId(id);
            setPanelOpen(true);
          }}
        />
        <div
          inert={!panelOpen}
          className={`h-full overflow-hidden transition-[width] duration-200 motion-reduce:transition-none ${
            panelOpen ? "w-[264px]" : "w-0"
          }`}
        >
          <NavigationPanel area={selectedArea} currentId={currentId} />
        </div>
      </div>

      {mobileOpen && (
        <div className="fixed inset-0 z-50 flex md:hidden">
          <Button
            type="button"
            variant="ghost"
            className="absolute inset-0 h-full w-full rounded-none bg-scrim/60 hover:bg-scrim/60"
            aria-label="Close navigation"
            onClick={() => setMobileOpen(false)}
          />
          <div className="relative z-10 flex h-full max-w-[calc(100vw-2rem)] shadow-elevation-overlay">
            <AreaRail selectedId={selectedArea.id} onSelect={setSelectedAreaId} />
            <NavigationPanel
              area={selectedArea}
              currentId={currentId}
              onNavigate={() => setMobileOpen(false)}
            />
            <Button
              type="button"
              variant="ghost"
              size="sm"
              aria-label="Close navigation"
              onClick={() => setMobileOpen(false)}
              className="absolute end-3 top-3"
            >
              <Icon name="close" />
            </Button>
          </div>
        </div>
      )}

      <main id="main-content" className={shell.main({ class: "flex min-w-0 flex-col" })}>
        <header className={shell.header({ class: shell.headerContainer({ class: "flex items-center gap-[var(--reddb-spatial-gap-md)] px-[var(--reddb-spatial-inset-md)]" }) })}>
          <Button
            type="button"
            variant="ghost"
            size="sm"
            className="md:hidden"
            aria-label="Open navigation"
            onClick={() => setMobileOpen(true)}
          >
            <Icon name="menu" />
          </Button>
          <Button
            type="button"
            variant="ghost"
            size="sm"
            className="hidden md:inline-flex"
            aria-label={panelOpen ? "Collapse side menu" : "Expand side menu"}
            aria-pressed={panelOpen}
            onClick={() => setPanelOpen((open) => !open)}
          >
            <Icon name={panelOpen ? "chevron_left" : "chevron_right"} />
          </Button>
          <nav aria-label="Breadcrumb" className={navigationPath.root({ class: "min-w-0 flex-1" })}>
            <ol className={navigationPath.list()}>
              <li className={navigationPath.item()}>{currentArea.label}</li>
              <li className={navigationPath.item()}>
                <Icon name="chevron_right" className={navigationPath.separator()} />
                <span aria-current="page" className={navigationPath.current()}>
                  {currentPage?.label ?? "Dashboard"}
                </span>
              </li>
            </ol>
          </nav>
          <Button variant="secondary" size="sm" aria-label="Sign out" onClick={onSignOut}>
            <Icon name="logout" />
            <span className="hidden sm:inline">Sign out</span>
          </Button>
        </header>

        {error && (
          <Feedback as="p" role="alert" className="border-b">
            {error}
          </Feedback>
        )}
        <div className={shell.mainContainer({ class: "custom-scrollbar min-h-0 flex-1 overflow-y-auto overflow-x-hidden px-[var(--reddb-spatial-inset-lg)]" })}>
          <div className="mx-auto w-full max-w-[1920px]">{children}</div>
        </div>
      </main>
    </div>
  );
}

function Dashboard() {
  const [path, setPath] = useState(() => window.location.pathname);
  const [config, setConfig] = useState<RustAuthConfig | null | undefined>(undefined);
  const [session, setSession] = useState(() => Boolean(readRustAdminCsrfCookie()));
  const [error, setError] = useState("");
  useEffect(() => {
    const readPath = () => setPath(window.location.pathname);
    window.addEventListener("popstate", readPath);
    return () => window.removeEventListener("popstate", readPath);
  }, []);
  useEffect(() => {
    const controller = new AbortController();
    readRustAuthConfig(controller.signal)
      .then(setConfig)
      .catch(() => {
        if (!controller.signal.aborted) setConfig(null);
      });
    return () => controller.abort();
  }, []);

  const logout = async () => {
    setError("");
    try {
      const csrf = readRustAdminCsrfCookie();
      const response = await fetch("/api/auth/logout", {
        method: "POST",
        credentials: "same-origin",
        headers: csrf ? { "x-red-router-csrf": csrf } : {},
      });
      if (!response.ok) throw new Error("Unable to sign out.");
      setSession(false);
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : "Unable to sign out.");
    }
  };

  if (config === undefined) return <main className="p-6"><LoadingStatus>Loading RedRouter…</LoadingStatus></main>;
  if (!config?.control_plane_enabled)
    return <main className="p-6">Management interface is unavailable.</main>;
  if (config.local_setup_required || !session) {
    return (
      <SignInScreen
        config={config}
        onSignedIn={() => {
          setSession(true);
          if (config.local_setup_required) {
            setConfig({ ...config, local_setup_required: false, password_login: true });
          }
        }}
      />
    );
  }

  const current = resolveSpaPage(path);
  const Page = current ? pageComponents[current.id] : null;
  return (
    <DashboardShell
      currentId={current?.id ?? null}
      onSignOut={() => void logout()}
      error={error}
    >
      {Page ? (
        <Suspense fallback={<LoadingStatus className="p-6">Loading…</LoadingStatus>}>
          <Page />
        </Suspense>
      ) : (
        <div className="p-6">This page is not available yet.</div>
      )}
    </DashboardShell>
  );
}

createRoot(document.getElementById("root")!).render(
  <DashboardDialogs><Dashboard /></DashboardDialogs>
);
