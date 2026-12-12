# Rustify open work: checkpoint of 2026-12-03

This is the work list for anyone, human or agent, who picks up the TypeScript to Rust migration of Red Router from this checkpoint. Read [RUSTIFY_HANDOFF.md](RUSTIFY_HANDOFF.md) first for the goal, the rules and the CI; this file says what is left, in priority order, with enough detail to start an item without the history. The ledger [RUSTIFY_MIGRATION_QUEUE.md](RUSTIFY_MIGRATION_QUEUE.md) keeps the per-front detail of what is already ported.

## Local follow-up, 2026-12-12

The [dashboard and API catalog pass](RUSTIFY_DASHBOARD.md) starts at `97bec585`. It connects the Radar, feature flags, skills, API catalog and route trace pages to authenticated Rust handlers.

The [model and Radar pass](RUSTIFY_MODEL_PARITY.md) builds on `4b6381f7`. The follow-up from `53a0a34e` adds independent signed feeds, Radar settings import and local model state transfer. See the [current scope and verification notes](RUSTIFY_FOLLOWUP.md) before taking an item from the historical queue below.

The [next Rustify run](RUSTIFY_2026-12-12.md) starts at `037ed341`. It covers Codex images, effort-aware routing, the bundled Radar catalog and log delivery. Older entries below are historical leads. Verify the implementation before starting a port.

## Local follow-up, 2026-12-11

The work in `037ed341` built on `76df1761`. [This follow-up](RUSTIFY_2026-12-11.md) records the new translations, discovery, MCP and React delivery. The checkpoint below describes the earlier snapshot.

## Checkpoint

- **Commit:** `main` at `2872c332` (2026-12-03). Every track pull request up to #426 is merged; no track branch holds unmerged work except the item marked in progress below.
- **Gate:** every commit on `main` passed the `rust` and `checks` suites of `quality.yml` (unit tests, integration tests against mock upstreams, clippy with `-D warnings`, the Windows storage job, product checks).
- **What works at this commit**, by client:
  - An OpenAI chat client (`/v1/chat/completions`) reaches OpenAI-compatible, Anthropic, Gemini, Vertex, Antigravity and Responses accounts. The four translators are ports of the legacy ones, each pinned by a legacy oracle.
  - An Anthropic Messages client (`/v1/messages`, Claude Code) reaches Anthropic accounts directly and every other conversational account through the client translator.
  - An OpenAI Responses client (`/v1/responses`, Codex CLI) reaches Responses accounts directly and every other conversational account through the client translator.
  - Direct `provider/model` routes and model aliases serve all three clients. A combo may mix accounts of different protocols and falls back across them; it serves only clients of the protocol it was saved under (item 1 below lifts that).
  - Media (speech, transcription, images, video, music, OCR), the management MCP server, plugins, the modality bridges and the cutover importers are as the handoff and the ledger describe.
- **What this checkpoint does not prove.** Everything landed since 2026-12-01 was verified in CI only. The daemon has not served real accounts or real clients since the rehearsal host was dropped. Three gaps of the request path (single-protocol combos, the bounded Anthropic translator, clients other than chat) passed all of CI and were found only by reading the router. Item 2 below is the evidence that is missing.

## How to take an item

1. Pick an item whose status is **open** and whose dependencies have landed. Say so in the pull request title or in an issue, so two people do not take the same one.
2. Branch from `main` as `chore/<short-topic>` (or `feat/`), one item per pull request; stack only when an item depends on another unmerged one.
3. The legacy TypeScript is the specification. Pin behavior with a legacy oracle (`scripts/legacy-oracle`, set `DATA_DIR` to a scratch directory before importing legacy modules) and replay every case in a Rust unit test. Add an integration test with a mock upstream for anything on the request path. Where you depart from the legacy on purpose, write the difference in the module documentation and in the ledger row.
4. Run `rustfmt --edition 2021` on every file you touch, including files under `rust/red-routerd/tests/cases/` (they are pulled in with `include!`, so neither `cargo fmt` nor the CI format step sees them).
5. Dispatch `quality.yml` with `suite=rust` and `suite=checks` on your branch. A new dispatch on the same ref and suite cancels the run in progress, and a job's log opens only when the whole run ends. The lint step runs after the tests, so a branch whose tests fail has not been linted yet.
6. Update only the ledger rows your item touches, sentence by sentence. The handoff and this file belong to whoever coordinates; ask for them to be updated in your pull request description.
7. Merge when both suites are green on a head that contains `main`. Stacked pull requests land together through the top of the stack.

Recurring clippy findings on this codebase, worth scanning for before the first run: `type_complexity` (return types and test tuples), `result_large_err`, `map_entry`, `doc_nested_refdefs` (a documentation list item written `- [name]: text`), `manual_is_multiple_of`, `too_many_arguments`, a `match` on a bool, test-only items without `#[cfg(test)]`, and a value used after it was moved into a collection.

## Priority 0: needed before the daemon can replace the legacy in daily use

### 1. Combos served to every client protocol

- **Status:** landed. The mixed_protocol_combos HTTP suite covers shared round-robin and fallback across Chat, Messages and Responses for both newly saved and imported combos.

### 2. Rehearsal with real accounts and real clients

- **Status:** open, needs a maintainer (accounts and a host).
- **Why:** CI uses mock upstreams. Only real traffic shows a wrong header, a rejected field or a stream shape a real client refuses.
- **What to do:** run the daemon on a copy of the legacy store (the cutover never writes to the source), adopt the accounts, and drive it with the clients actually in use. Minimum matrix: Claude Code on a Claude account, on an OpenAI-compatible account, on a Gemini account and on a mixed combo; Codex CLI on a Codex account and on a non-Responses account; an OpenAI SDK client with tools, images and streaming on Claude, Gemini and Antigravity; a second tool turn on a Gemini 3.x model (thought-signature replay); one speech, one transcription and one image request.
- **Done when:** each cell is recorded as working or as an issue with the request, the answer and the daemon log line.

### 3. Reconcile the ledger with the code

- **Status:** open.
- **Why:** no ledger row is marked done, and several rows still describe as unported things that have landed (row 4 lists executors such as Kiro, Cursor, Kimi and Muse Code as unported in sentences older than their ports; rows 14 and 15 still carry "not yet ported" for plugins, the issue agent and the modality bridges). Until it is reconciled, the ledger cannot say how much remains, and priority 3 of this file is unverified.
- **What to do:** for each row, check every "not ported", "not yet", "open" and "pending" sentence against the code and the tests, delete or correct the stale ones, and state per row what is served, what is refused by name, what is absent by design and what is open. Then update priority 3 below.
- **Done when:** each of the 15 rows has a status a reader can trust and the open list of this file matches it.

## Priority 1: translation and routing parity remainders

Each item is independent unless noted. The translators live in `rust/red-routerd/src/`: `translation.rs` and `anthropic_stream.rs` (OpenAI to Anthropic), `gemini_translation.rs`, `antigravity_translation.rs`, `responses_request.rs` and `responses_stream.rs` (OpenAI to Responses), `messages_client_translation.rs`, `responses_client_translation.rs`, `responses_client_stream.rs`, and the hook `client_translation.rs`; routing rules are in `combo_protocols.rs`.

### 4. Gemini-format client reaching other accounts

- **Status:** local implementation in `gemini_client_translation`, including the two URL actions, Chat request conversion, JSON and SSE output, direct providers and mixed combos. Seven legacy JSON fixtures and five SSE sequences are replayed by the isolated Rust module. The local HTTP test exercises direct and mixed-combo JSON, SSE, usage, fallback and rejection of unsupported cached content. Unsupported features such as cached content or native Google tools require a native account.

### 5. The `proxy_` tool-name prefix on requests translated to Claude

- **Status:** ported locally. The translating attempt owns the reverse tool-name map. Whole responses try exact then case-insensitive lookup. SSE uses exact lookup. Native Messages passthrough is unchanged.

### 6. Messages client translator

- **Status:** local ports cover DSML, request aliases, optional system instruction and echo handling, missing usage estimates and empty stream errors. Signed tool history is scoped to the tenant and account. See the follow-up for differences and evidence.

### 7. Left-outs of the OpenAI to Anthropic translator

- **Status:** local ports cover cache marker placement and Vertex TTL exceptions, sanitizing Chat output, textual reasoning tags, and opt-in reasoning headers. The legacy client usage buffer is implemented for eligible translated JSON responses. Automatic promotion of textual tool instructions remains open. Usage sent to the ledger stays independent of presentation.

### 8. Left-outs of the Gemini, Antigravity and Responses paths

- **Implemented locally:** direct model discovery for translated accounts, Antigravity session derivation from the selected connection ID, and keepalive comments in translated Responses SSE. Translated JSON can also apply the client token buffer after settlement.
- **Open:** model limits beyond bundled specifications, coverage of account identity after legacy cutover and usage display on unsupported streaming or cache paths.

### 9. Nested combos judged by the accounts they hold

- **Status:** ported locally. Validation uses reachable leaf accounts and models, including nested provider pools. Changes to children must also satisfy their parents.

## Priority 2: providers and media

### 10. Vertex Veo video and Lyria music

- **Status:** local port in `vertex_media.rs`, `video_jobs.rs` and `music_media.rs`. Veo submits once and polls the operation. Lyria returns the first WAV. Check the Vertex service-account HTTP fixture. Provider acceptance still needs a live run.

### 11. Codex image generation and edits

- The local implementation uses native Codex accounts and honors the key's allowed connections for edits and generation. Live provider acceptance remains open. See the [image contract and batch limits](RUSTIFY_2026-12-12.md#codex-images).

### 12. Keyless speech accounts at cutover

- **Status:** cutover creates disabled Edge TTS and gTTS accounts for tenants with successful legacy speech calls. Existing source or destination connections win. Inspect `providers.keyless_review` for conflicts or calls with no surviving owner. Review and enable each new connection explicitly.

### 13. Connectionless providers

- **Status:** partial (ledger row 1). Cutover supports `uncloseai` and its `unc` alias as disabled connections for the default tenant.
- **Gap:** the legacy `enabledNoAuthProviders` setting serves providers without any connection (`NOAUTH_PROVIDERS` such as OpenCode Free and the Devin CLI bridge, `noAuth` and `anonymousFallback` registry entries such as kilocode and pollinations, keyless search endpoints), each through its own executor. Other opt-ins still require provider-specific contracts. Mixed lists containing unsupported providers fail the import.

### 14. Providers that need a pasted web-session cookie

- **Status:** declared gaps, refused by name; needs a maintainer decision before any port.
- **Items:** Adobe Firefly (upscale, edits, video), the UC persona path, Udio music, Veo AI Free.

### 15. Media route details

Custom video, music and image edit routes now distinguish cooldowns (429 with Retry-After) from missing credentials. Bare video names follow the legacy registry. Resolving an ID does not imply a native transport exists.

- **Status:** open, low priority.
- **Items:** the legacy cost headers and call log on the media routes, `GET` and `OPTIONS` on them, and custom image edits that do not require an endpoint declaration.

### Request compression and quota model discovery

- The Rust settings API, dashboard and cutover support `comboOverrides`, `autoTriggerTokens`, `autoTriggerMode` and `proactiveConfig.thresholdRatio`. The default token trigger is disabled and the default proactive ratio is 0.7. The accepted ratio is 0.1 through 0.99. Unsupported custom pipelines, active named profiles and adaptive modes still block import.
- Instance administrators can call `GET /api/quota/keys/{id}/models` or use **View models** in the saved pool details. Only virtual models of the saved key are listed, using the same authorized listing as `/v1/models`.

## Priority 3: other fronts, from the ledger and not yet re-verified

These come from ledger sentences that say "not ported" or "open". Item 3 has to confirm each before work starts, because some are stale.

- **Row 2 (models and parameters)** includes combo effort tiers, variant rows, imported catalog flags and learning on standard conversational HTTP requests. Check cross-proxy dialect normalization, internal fusion and pipeline members, signed requests and specialized transports.
- **Row 5 (cutover):** the retry for round-robin combos and the `failoverBeforeRetry` opt-in (refused at adoption); spend recorded by the legacy before the cutover is not carried into the native ledger, so day and week spend limits restart.
- **Row 6 (organizations):** the `/api/tenant/routing` portal; tenant MFA is absent by design in favour of OIDC, with `auth_mfa` rows refusing the cutover.
- **Row 7 (resilience):** the text-based quota cooldowns and the configured error rule table are ported and oracle-pinned but not wired, partly by maintainer decision (see the handoff's decisions); the Claude quota-scope cache.
- **Rows 8 and 12 (dashboard and playground):** navigation, onboarding, the remaining settings pages, the playground controls and the provider-scoped `/v1/providers/{provider}/images/generations`, `/limits` and `/voices` routes.
- **Row 9 (analytics):** the OTLP span exporter; the provider, model, key and account rows beyond the breakdown endpoint.
- **Row 10 (webhooks, quotas, proxies)** now honors `OMNIROUTE_LOG_EXPORT_CRON`. Verify soft-policy deprioritization of a combo step and the gate on Fusion panel members and embeddings.
- **Row 13 (cache and compression):** the per-key `cache_default_mode` bypass, custom compression pipelines and profile assignments, the local SLM tier.
- **Row 14 (MCP, skills, memory)** includes the read-only Radar catalog backed by the verified cache and local overrides. Remaining Radar work includes the other feeds and offline migration of old operator state. Check the two RTK tools, Notion, Obsidian and local corpus families, built-in skill handlers and sandbox, collector installers, agent-skills REST routes and smart routing decision history. Pool tools are absent by design.
- **Row 15 (agents and bridges):** the capacity adapter; the audio-track speech-to-text of the video bridge has no legacy caller and is absent by decision.

## Out of scope by maintainer decision

Documented, not to be ported: the MITM proxy and the agent bridge built on it; evals, chaos and the traffic inspector; playground presets; the full legacy `bin/cli` (only what the daemon needs).

## Decisions waiting for the maintainer

- **What "done" means now.** Either the daemon replaces the legacy in daily use (items 1 and 2, with the rest as a backlog) or every front reaches parity (all of this file, sized by item 3).
- **Web-session providers** (item 14): port, or keep refused.
- **Repository housekeeping:** the remote holds a few hundred merged `coord/*` and `chore/track-*` branches from the batch integration; they can be deleted once this checkpoint is accepted.
