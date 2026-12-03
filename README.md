# RedRouter

<img src="docs/readme/hero.svg" alt="RedRouter: the control plane for AI model traffic" width="100%">

[![npm](https://img.shields.io/npm/v/%40reddb-io%2Fred-router?color=ff2056)](https://www.npmjs.com/package/@reddb-io/red-router)
[![Publish RedRouter](https://github.com/reddb-io/red-router/actions/workflows/red-publish.yml/badge.svg)](https://github.com/reddb-io/red-router/actions/workflows/red-publish.yml)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)

RedRouter is a self-hosted control plane for AI model traffic. Coding agents,
IDE plugins and applications connect to one gateway. RedRouter selects providers,
applies API-key policies, handles fallback, and records usage and cost.

RedRouter owns the product: its interface, workflows, configuration contracts,
documentation and release channel. It incorporates and improves capabilities from
[9router](https://github.com/decolua/9router),
[RedRouter](https://github.com/reddb-io/red-router) and
[LiteLLM](https://github.com/BerriAI/litellm).

## Integration status

The current development tree contains a large RedRouter integration. It has **not**
been established as a feature-preserving replacement for RedRouter `v0.33.0`.
The original RedRouter remains the product baseline. Existing upstream-derived
modules are implementation assets; their presence does not establish product parity.

Known gaps in preserving that baseline include the original dashboard experience,
SAML dashboard sign-in, usage-export transports, remote-router
catalog behavior, and the complete legacy client-discovery contract. The
`/v1/key`, `/v1/catalog` and `/v1/capabilities` routes are restored in the working
tree with partial compatibility; CI validation is pending. Some features,
including JEV/System One and white-label branding,
have implementations in the new tree but still require contract-by-contract comparison.
LiteLLM parity has not been established.

The [inheritance inventory](config/upstream/product-inheritance.json) records the
initial capability families, source snapshots, local evidence and unresolved work.
It is not an exhaustive feature list or a percentage-complete claim.

## Continuity

<img src="docs/readme/failover.svg" alt="RedRouter routes a request through a combo when providers are unavailable" width="100%">

The routing engine supports model and account fallback, circuit breakers,
connection cooldowns, model lockouts and quota-aware selection. Providers and
models must retain their distinct authentication, entitlement and transport
contracts; an alias alone does not make two products equivalent.

Optional JEV decision routing and the separate System One evaluation endpoint
are implemented in the source tree. Their presence does not prove real-provider
availability or complete compatibility with every client.

## Control and visibility

The source tree includes per-key policy enforcement, budgets, usage reporting,
provider quotas, a live console, OIDC dashboard authentication and white-label
configuration. Restoring the RedRouter product experience also requires verifying
these features against their earlier behavior.

Additional upstream capabilities include MCP, A2A, guardrails, caching,
compression, evaluations and multimodal endpoints. Each capability needs an
explicit RedRouter integration and behavioral validation before parity is claimed.

## Install the published RedRouter

The package is `@reddb-io/red-router`; the command is `red-router`.
Check the [release notes](https://github.com/reddb-io/red-router/releases) for the
version you intend to install. A successful upload job alone does not prove npm
registry availability.

```bash
npm install -g @reddb-io/red-router
red-router
```

Installation requirements and defaults differ between the earlier RedRouter and
the current integration. The current source requires Node.js
`>=22.22.2 <23 || >=24.0.0 <27`, as declared in [package.json](package.json).

The CLI restores the RedRouter v0.33 runtime defaults: port `25050`, loopback-only
binding (`127.0.0.1`) and data under `~/.red/router`.

```bash
red-router serve
red-router service install
red-router service status
```

On Linux, service installation also enables a separate `red-router-tray.service`
for the graphical session. The tray attaches to the existing server and survives
unattended package upgrades. It reports readiness after registering with the
desktop, restarts after a helper failure, and keeps its diagnostics in the journal.
`red-router service status` reports server and tray state separately, including
whether the tray is registered. Desktop autostart supplies the session environment;
headless installations wait for a desktop login. Set `RED_ROUTER_TRAY=0` when
installing the service to disable the tray.

```bash
red-router tray start
journalctl --user -u red-router-tray.service
```

Runtime diagnostics are local files, accessible even when the server cannot start.
The tray's **Open Diagnostic Logs** opens a text file in your desktop viewer.

```bash
red-router logs
red-router logs --open
red-router logs --path
red-router logs --follow --timeout 60000
red-router logs --source requests
```

Server and CLI output is retained in `${DATA_DIR}/server/runtime.log`, with three
rotated files of up to 4 MiB each. Credential redaction and private file permissions
apply to these diagnostics. `logs --open` and `logs --path` write a bounded snapshot
at `${DATA_DIR}/server/diagnostics.txt`, including the existing crash log and, on
Linux, the local server/tray journal. The default data directory is `~/.red/router`.
Explicit remote contexts, base URLs and request filters keep using the Router's
request-log API; use `--source runtime` to explicitly read this computer's files.
Dashboard request logs remain available while the server is running.

Use `--host 0.0.0.0` or `--expose` only when network access is intentional and
the inference API is protected. The inherited `OMNIROUTE_*` environment variables
remain compatibility aliases; new RedRouter configuration should prefer
`RED_ROUTER_*` names where available.

In **Settings > System & Storage > Retention**, choose an automatic SQLite history
window of **7 days**, **14 days**, **28 days**, or **Off**, then save. The selection
survives restarts and applies to operational logs, captured payloads and completed
task runs. Existing installations keep their per-category rules until a preset is
selected. Off stops this cleanup and the legacy compliance/call-log/job pruners.
The separate usage-history rule and financial ledger are preserved; this is not a
reset of credentials, provider configuration, tenants, users or monthly budgets.
Existing call-log row/file limits also apply while cleanup is enabled and may
remove entries before the age limit. Saving Off stops further deletion batches.
**Run cleanup now** applies the saved window immediately. Background passes run
six hours apart with bounded deletion batches and existing page reclamation;
large backlogs may require several passes. Full SQLite VACUUM keeps its separate
schedule and can be run manually from the storage page.

### Remote database for the Rust server

The Rust daemon and its Compose services default to SQLite. To use an existing
PostgreSQL or RedDB server, set `RED_ROUTER_DB_BACKEND` to `postgres` or
`reddb-remote` and set `RED_ROUTER_DATABASE_URL` to the matching connection URL.
The [database selection guide](rust/red-routerd/README.md#experimental-database-selection)
covers TLS, credentials, container configuration and backend-specific limits.

## API surfaces

These route implementations are present in the current source. Protocol and
provider parity must be verified separately.

| Interface           | Route                                   |
| ------------------- | --------------------------------------- |
| OpenAI chat         | `POST /v1/chat/completions`             |
| OpenAI Responses    | `POST /v1/responses`                    |
| Anthropic Messages  | `POST /v1/messages`                     |
| Model discovery     | `GET /v1/models`                        |
| Key discovery       | `GET /v1/key`                           |
| Grouped catalog     | `GET /v1/catalog`                       |
| Client capabilities | `GET /v1/capabilities`                  |
| Embeddings          | `POST /v1/embeddings`                   |
| System One          | `POST /v1/systemone` or `/v1/decisions` |
| MCP                 | `/v1/mcp`                               |
| Audio translation   | `POST /v1/audio/translations`           |

The product UI and CLI are English-only. Translation APIs are separate product
features and remain in scope.

### Client discovery compatibility

`GET /v1/key` requires a valid persisted API key. It returns only public key
identity, role, configured model-ID preference, and the loopback-only legacy MCP
endpoint metadata. Environment-only keys are not persisted MCP tenants and receive
401 here. Bearer, `x-api-key`, and `x-goog-api-key` header credentials are accepted;
URL credentials are not.

`GET /v1/catalog` groups the existing authorized `/v1/models` data by `owned_by`,
separating combo and alias entries without rewriting their routable IDs. It uses
the same catalog access policy, but always rejects an explicitly invalid key.
`GET /v1/capabilities` reports the same scoped System One model IDs, public routing
strategies and combo-scoped decision hints. Listing a System One model is not a
live availability check; its availability is explicitly `not_probed`.

`GET /v1/models?capabilities=decision` lists decision models for the caller's
connection. The equivalent `GET /v1/models/systemone` and `/v1/models/decisions`
return the same model kind. JEV through OpenRouter is advertised as
`openrouter/typesafe/jev-1.13`, with `type: "systemone"`,
`supported_endpoints: ["systemone", "decisions"]` and `capabilities.decision: true`.
Decision-only models do not advertise chat tools, chat reasoning or vision.

For generation models, use `GET /v1/models?capabilities=chat`. Optional filters
`reasoning`, `tools`, `vision` and `structured-output` match flags that are true
in the catalog; comma-separated or repeated values require all requested
capabilities, for example `?capabilities=chat,tools,vision`. Filtering preserves
API-key permissions and runs before `limit`/`after` pagination. Unsupported or
empty capability values return 400. Clients should select a connection first,
read its authorized catalog, then select an S2 generation model or an S1 decision
model from that list. S1 requests use `/v1/systemone` or `/v1/decisions`.

The `/v1/catalog` and `/v1/capabilities` documents accept only the optional `for`
client label and `variants=expand`.
Pagination, other filters and collapsed variants return 400 instead of silently
producing an incomplete discovery document. Responses are private and not cached.
Their opaque catalog version hashes the authorized entries, excluding generated
`created` timestamps; it is not the legacy shared `/v1/models` version header.

This is a partial restoration, not complete v0.33.0 compatibility. Recommendations,
account metadata, collapsed variants, per-key ID-format application to model lists,
stable instance identity, and the old global reasoning/session discovery fields
remain pending. `/v1/key` reports the stored ID-format preference; it does not imply
that `/v1/models` or `/v1/catalog` already applies that preference.

### Remote router catalogs

The internal `red-router` provider connects to another RedRouter using its URL
and API key. Public model routes use `red/` for each hop: a remote
`openrouter/typesafe/jev-1.13` becomes `red/openrouter/typesafe/jev-1.13`, then
`red/red/openrouter/typesafe/jev-1.13` through another router. The downstream ID
is preserved, and dispatch removes exactly one local prefix. Existing
`red-router/` and `redrouter/` request prefixes remain accepted.

Discovery persists chat and System One entries per connection, bound to the
remote URL and credential. Remote capabilities remain authoritative. Decisions
appear in `GET /v1/models?capabilities=decision` and `/v1/models/systemone`; native
`POST /v1/systemone` or `/v1/decisions` requests retain state, questions and
extension fields, using the selected connection's remote `/v1/systemone` endpoint.
A connection can dispatch only decisions present in its saved catalog. API-key
connection restrictions, outbound URL guards, proxies and lease isolation apply.

Automatic discovery is the default; `autoFetchModels: false` and `autoSync: false`
remain respected. Reads refresh after five minutes, and background refresh uses
the existing scheduler. Outages retain the same credential's saved catalog;
connection edits invalidate it. Catalogs exclude routes with eight or more router
prefixes to bound growth in cyclic connection graphs. Legacy embedded cache/proxy
migration remains pending; unsupported legacy proxy settings fail closed.

**System → Settings → Routing → Model visibility** controls transparency and
provider priority globally and per tenant. With transparency off, chat and
System One catalogs expose bare model names, and each protocol tries the visible
providers in that order. Owner pins override tenant choices; tenant choices apply
only when delegation is enabled. Models from other protocols keep their IDs.
Federation regressions run in CI with local HTTP fixtures; production credentials
are needed to validate an external chain end to end.

### Access management

The **Access** rail area contains **Tenants**, **Users** and **Roles**. Open
`/access/tenants` to create a tenant, assign an existing active admin as its owner,
record owner/technical/billing contacts and metadata, and review UTC monthly API
usage per tenant and per key. `/access/users` lists users across tenants, with
filters, invitations, role/status changes and session revocation. Invitation links
let users set a password and sign in to their tenant account. Tenant sessions retain
their existing API permissions; they do not enter the instance dashboard.

A tenant owner has tenant-admin permissions, without instance-wide access. Transfer
ownership before demoting, disabling or removing that user. Instance ownership
continues to use the instance sign-in. Role and status changes invalidate tenant
sessions.

Monthly reports aggregate retained request history and recorded costs separately.
New usage rows retain tenant attribution when a key moves or is deleted. Older rows
are backfilled from surviving keys at migration; rows with unknown ownership and
historical aggregates without key identity are excluded. Recorded cost is available
priced usage, not an invoice. `/system/tenants` redirects to `/access/tenants`.

## Persistence and scale

SQLite is the current local backend. The selected architecture keeps SQLite for
local/offline installations and adds an explicit RedDB or PostgreSQL choice for
connected/server installations. An experimental single-node slice can store combos and
model-combo mappings externally; other durable state remains SQLite. See the
[persistence decision](docs/architecture/persistence-backend-boundary.md) and
[experimental routing storage](docs/architecture/routing-storage-experimental.md) for
explicit initialization, scope, recovery and independent CI acceptance.

Backend selection belongs to installation configuration; losing database
connectivity does not imply switching to SQLite or synchronizing offline writes.
Some runtime coordination has optional Redis implementations. That does not make
the whole gateway safe to run as a cluster.

Shared durable storage, atomic budgets, distributed leases, idempotent usage
accounting and migration ownership require explicit implementation and
multi-replica validation. RedDB/PostgreSQL and replica support are integration objectives,
not a claim about the current release.

## Development and validation

```bash
npm ci
npm run dev
npm run build:release
```

The development server uses port `25050`. See
[CONTRIBUTING.md](CONTRIBUTING.md) for the test suites.

For the current integration work, validation runs through GitHub Actions.
Coverage percentages are not a release gate. Release validation must cover the
RedRouter contracts as well as upstream features, the packed artifact, registry
availability and the published installation.

## Documentation and provenance

- [Architecture](docs/architecture/ARCHITECTURE.md)
- [Existing 9router/OmniRoute assessment](docs/architecture/UPSTREAM_PARITY_ASSESSMENT.md)
- [Capability inheritance inventory](config/upstream/product-inheritance.json)
- [Changelog](CHANGELOG.md)
- [Third-party notices](THIRD_PARTY_NOTICES.md)

Upstream attribution and applicable licenses are preserved. Reusing an upstream
implementation does not transfer ownership of RedRouter's product direction to
that upstream. LiteLLM's enterprise directory has separate licensing; functional
requirements must be distinguished from permission to copy an implementation.
