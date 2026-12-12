# Dashboard and API catalog, 2026-12-12

This pass starts at `97bec585`. The browser is a static React application. It uses the vendored Design System and authenticated HTTP requests to the Rust process. No Next.js process, YAML parser or Node.js service is needed at runtime.

## Behavior

| Dashboard URL | What the operator can do | Rust backing |
| --- | --- | --- |
| `/dashboard/radar` | Enable Radar separately from opting into downloads, inspect four cache states, filter the catalog, edit model names and availability, hide and restore models, read feeds and manage the masked supporter key. | `/api/radar/*` and the Radar feature flag |
| `/dashboard/settings/feature-flags` | Inspect effective and inherited values, edit/reset flags, manage visibility and blocked providers, inspect Claude Code discovery counters, set provider and model overrides. | `/api/settings/feature-flags`, `/api/admin/global-settings`, `/api/settings/cc-discovery-metrics`, `/api/providers/{provider}/cc-alias` |
| `/dashboard/agent-skills` | Search, filter, preview, copy and download packaged Markdown. Coverage counts 45 first-party guides separately from 10 external references. | Read-only `/api/agent-skills`, metadata and raw documents |
| `/dashboard/api-endpoints` | Filter operations, inspect example bodies and copy the current origin's URLs. Chat, Messages and Responses include starter templates. | Admin-only `GET /api/openapi/spec` |
| `/dashboard/analytics/route-trace` | Filter logged requests and inspect the routing explanation for an attempt. The URL's `id` is the attempt row identifier. The request ID filter groups retries. | `GET /api/admin/request-log` and `GET /api/admin/request-log/{id}/explain` |

The historical `/dashboard/cache` URL opens cache settings. The [source inventory](LEGACY_RUST_PARITY_INVENTORY.md) counts 43 canonical pages, 37 historical destinations without a route, 67 with a candidate and two external links. It records route resolution only.

## Catalog provenance

The Rustify source is `src/app/api/openapi/spec/route.ts`. Regenerate the route inventory and catalog in order, using the [legacy oracle setup](../../scripts/legacy-oracle/README.md).

```sh
node --import tsx scripts/research/legacy-rust-parity.ts
node scripts/legacy-oracle/run-oracle.mjs api-catalog
```

The generator reduces the reference schemas to the data needed by the Rust example generator. It preserves property order for the first three optional fields and records TypeScript results in a separate test fixture. Rust initializes the response once per process. The snapshot has 62 registered client operations, with 47 matches to the historical OpenAPI document. It excludes preflight methods, deliberately unsupported MCP methods, internal routes and administration. Some historical descriptions were narrowed to avoid advertising legacy ports, authentication and provider defaults.

The API keeps `exampleBody` for comparison. On deeply nested schemas the legacy recursion limit leaves null fields, so `requestTemplate` supplies editable starters for the three main text protocols. Substitute a model ID available to the calling API key. Availability still depends on capabilities, policy and provider configuration.

## Local validation

The checks used at most two workers per invocation. Cargo used a locked debug test profile with debug symbols off. The production dashboard bundle used Vite. The local Windows host had other active projects, so elapsed times are unsuitable for benchmarking.

| Browser flow | SQLite | PostgreSQL 17 | RedDB 1.54.0, authenticated RedWire TLS |
| --- | --- | --- | --- |
| Copyable Chat template, local inference, request ID filter, attempt link and reload | Pass | Pass | Pass |
| Search, preview and download an internal guide and an external reference from the local bundle | Pass | Pass | Pass |
| Catalog flags, blocked providers, nested Claude Code overrides and restoration | Pass | Pass | Pass |
| Radar activation, model edits, persistence, reset and cache reads with sync paused | Pass | Pass | Pass |

Playwright used the locally installed Chromium headless shell (revision 1248) against isolated Rust servers. The 43-page navigation smoke test ran on SQLite. It also checked the annual token heatmap's 365 cells after scrolling the lazy-loaded chart into view. The first selector accidentally counted 20 rectangles in a different chart. The revised check selects the annual chart by accessible name.

The standalone dashboard type check (`tsc -p tsconfig.typecheck-rust-dashboard.json`), 13 native frontend contract tests and 125 UI tests passed. The Rust catalog tests include a comparison with the TypeScript oracle. It caught a case where the legacy schema contained required names but no properties. The Rust generator now returns the same empty object.

The final Rust build passed 42 library cases, eight selected control-plane HTTP cases and an additional SQLite request-log case. All six opt-in remote cases were then run individually on both PostgreSQL and RedDB, using a new server for each case. All twelve executions passed. They covered the request log, OTLP log export, Radar sync and import, cross-replica Claude Code discovery and model filtering with local Radar edits.

The 63 Rust executions, 13 native browser-client contracts, 125 UI tests, 12 browser flows and one navigation smoke test total 214 passing executions. This total excludes diagnostic reruns. The focused Rustify check reported 124 indexed modules with zero warnings and zero errors. The ledger has 64 ported, 59 in progress and one skipped. This check validates the recorded mappings. It does not certify product parity.

### RedDB startup observation

Two immediate cold starts of RedDB 1.54.0 and the router on Windows failed before any browser test with `database operation failed`. The setup opened and immediately closed a TCP socket on the RedWire TLS port to detect readiness. Both server logs showed a TLS EOF at the probe and another about 36 seconds later. One router log also reported `Learned queue caps unavailable: usage connection lost`. A run with a two-second pause succeeded.

Three more independent cold starts used a passive check of listening ports through Windows IPGlobalProperties. No probe connected to RedWire and there was no added pause. The router became ready in 21.6, 24.1 and 23.5 seconds. All four browser scenarios passed each time. The sample does not establish causation. Load from other projects varied. For further investigation, capture the failing operation category and timeout stage without logging statement arguments or connection strings. No retries of unacknowledged writes, changes to TLS or increases in application timeouts were made.

## Boundaries

- There is no generic request forwarding endpoint. Playground remains the interactive inference client. This catalog is a build snapshot without runtime edits to OpenAPI.
- Trace reads logged attempts within retention. It does not replay requests.
- The settings client checks for changes before writes. There is no atomic compare-and-set contract, so another administrator could write between that check and the update.
- The skills page does not generate files on the server. The reference documents are bundled locally. Radar activation and download consent are separate. Browser tests run with synchronization off.
- The remaining work in [the previous checkpoint](RUSTIFY_FOLLOWUP.md) still applies where these flows do not cover it.
