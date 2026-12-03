# Rustify open work: checkpoint of 2026-12-03

This is the work list for anyone, human or agent, who picks up the TypeScript to Rust migration of Red Router from this checkpoint. Read [RUSTIFY_HANDOFF.md](RUSTIFY_HANDOFF.md) first for the goal, the rules and the CI; this file says what is left, in priority order, with enough detail to start an item without the history. The ledger [RUSTIFY_MIGRATION_QUEUE.md](RUSTIFY_MIGRATION_QUEUE.md) keeps the per-front detail of what is already ported.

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

### 1. Combos served to every client protocol (in progress)

- **Status:** in progress, branch `chore/track-ac-combo-clients`, based on `2872c332`.
- **Gap:** a combo keeps the client protocol it was saved under and a client of another protocol answers 404 `Unknown model route`. Legacy combos have no protocol, and the cutover adopts every legacy combo as `openai`, so Claude Code and the Codex CLI cannot use any adopted combo.
- **Plan in the branch:** at route compile, each conversational combo also compiles one client route per other conversational client protocol, each target rebuilt through `ProxyState::control_target` with `combo_protocols::attempt_protocol(client, account protocol)`; a target with no translation is dropped from that client route only. The rotation state (`cursor`, `last_good`, `sticky`) is shared between the combo and its client routes, with an index mapping so a dropped target does not shift positions. Every target dropped answers the legacy 404 `Combo has no executable targets`.
- **Done when:** one combo saved as `openai` over OpenAI, Anthropic and Gemini accounts serves chat, Messages and Responses clients, whole and streamed, with fallback, a shared round-robin position, a provider pool, a nested combo, a key restricted to the combo name and an adopted legacy combo, all in integration tests.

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

- **Status:** open. Depends on nothing.
- **Gap:** a client that speaks the Gemini API (`/v1beta/models/{model}:generateContent`, the Gemini CLI) reaches Gemini-protocol accounts only. The legacy translates it through the same hub (`open-sse/translator/`, the gemini to openai request translator and the openai to gemini response translator).
- **What to do:** a pure module with request, whole-answer and stream translation and an oracle, as `messages_client_translation.rs` did, then a `Gemini` variant of `ClientTranslator` and the rows in `combo_protocols::translation` and `direct_provider_targets_for`. Follow pull requests #421 and #425 as the pattern.

### 5. The `proxy_` tool-name prefix on requests translated to Claude

- **Status:** open.
- **Gap:** the legacy prefixes every tool name with `proxy_` on an OpenAI-format request it translates to Claude format, for every account kind, and restores the name on each `tool_use` of the answer (exact lookup in streams, case-insensitive for whole answers); the forced `tool_choice` name is left unprefixed. The native translator sends names as they are. No native code cloaks tool names for Claude OAuth accounts.
- **What to do:** carry the name map from the request translation to the answer path in `lib.rs` (the Antigravity tool-name map added by #424 is the pattern). The `anthropic-translation` oracle already holds 48 prefixed rows under `prefixed`, not replayed yet.

### 6. Left-outs of the Messages client translator

- **Status:** open.
- **Items:** the DeepSeek DSML text tool-call format (such a block reaches the client as text today); the two opt-in environment switches `OMNIROUTE_SYSTEM_INSTRUCTION_APPEND` and `OMNIROUTE_STRIP_SYSTEM_PREAMBLE`; request-side tool-name aliases (only the canonical Claude Code names are restored); the legacy stream layer's estimated usage and synthetic empty-response events; Antigravity thought signatures for a Messages client's tool history are looked up by the chat-form call ids only.

### 7. Left-outs of the OpenAI to Anthropic translator

- **Status:** open.
- **Items:** `prepareClaudeRequest` (the cache-marker rewrite after translation); the text sanitising of `sanitizeOpenAIResponse` and `applyClientUsageBuffer`; the textual `<think>` tag parser; the `x-omniroute-thinking-marker: on` opt-in; the Vertex exception to the `ttl: "1h"` cache marker. Translated requests carry `cache_control` with `ttl: "1h"` like the legacy; if an Anthropic-compatible upstream rejects the ttl, limit it to first-party Anthropic.

### 8. Left-outs of the Gemini, Antigravity and Responses paths

- **Status:** open.
- **Items:** the account-derived Antigravity session id (the translator is not given the account key, so the id is random); model limits beyond the bundled specs (the legacy also uses synced and learned limits); the legacy client usage buffer and the SSE heartbeat for a translated Responses client (the stream pump drops SSE comment events, which has no effect while the daemon sends none); Responses-protocol accounts are missing from the direct chat model listing (`direct_discovery_models` lists OpenAI, Anthropic and Antigravity accounts only).

### 9. Nested combos judged by the accounts they hold

- **Status:** open, after item 1.
- **Gap:** `combo_protocols::accepts_nested` decides by what a nested combo of that protocol could hold, not by what it holds. Since a Messages combo can hold every conversational account, an `openai-to-anthropic` parent can no longer flatten an `anthropic` combo that in fact holds only Anthropic accounts. Decide the nesting on the nested combo's actual targets, or drop unreachable targets as item 1 does for client routes.

## Priority 2: providers and media

### 10. Vertex Veo video and Lyria music

- **Status:** open. The Vertex credential landed (`google_service_account.rs`, `vertex.rs`).
- **What to do:** Veo through `predictLongRunning` and `fetchPredictOperation` in `video_jobs.rs`, Lyria through `predict` in `music_media.rs`, replacing their `No credentials` answers; oracles as `video-media` and `music-media`.

### 11. Codex image generation and edits

- **Status:** open.
- **What to do:** port the legacy `handleCodexImageGeneration` and `handleCodexImageEdit` onto the native Codex account; edits honor the key's allowed connections like the other image routes.

### 12. Keyless speech accounts at cutover

- **Status:** open, small.
- **Gap:** the legacy serves gTTS and Edge TTS with no connection at all; the native engines need an account, and the cutover creates none, so those requests answer `No credentials` after a cutover. Create the two keyless accounts at cutover when the legacy store used them, or always, and say which in the ledger.

### 13. Connectionless providers

- **Status:** open (ledger row 1).
- **Gap:** the legacy `enabledNoAuthProviders` setting serves providers without any connection (`NOAUTH_PROVIDERS` such as OpenCode Free and the Devin CLI bridge, `noAuth` and `anonymousFallback` registry entries such as kilocode and pollinations, keyless search endpoints), each through its own executor. The daemon serves configured connections only and the setting imports only when empty.

### 14. Providers that need a pasted web-session cookie

- **Status:** declared gaps, refused by name; needs a maintainer decision before any port.
- **Items:** Adobe Firefly (upscale, edits, video), the UC persona path, Udio music, Veo AI Free.

### 15. Media route details not ported

- **Status:** open, low priority.
- **Items:** the legacy cost headers and call log on the media routes, `GET` and `OPTIONS` on them, rate-limited accounts answered as 429 on the newer media routes (image upscale does it; the custom video and edit routes do not), and custom image edits that do not require an endpoint declaration.

## Priority 3: other fronts, from the ledger and not yet re-verified

These come from ledger sentences that say "not ported" or "open". Item 3 has to confirm each before work starts, because some are stale.

- **Row 2 (models and parameters):** the operator `thresholdRatio` of proactive compression; the combo `effort_tiers` listing and effort-variant rows; the cross-proxy dialect normalization.
- **Row 5 (cutover):** the retry for round-robin combos and the `failoverBeforeRetry` opt-in (refused at adoption); spend recorded by the legacy before the cutover is not carried into the native ledger, so day and week spend limits restart.
- **Row 6 (organizations):** the `/api/tenant/routing` portal; tenant MFA is absent by design in favour of OIDC, with `auth_mfa` rows refusing the cutover.
- **Row 7 (resilience):** the text-based quota cooldowns and the configured error rule table are ported and oracle-pinned but not wired, partly by maintainer decision (see the handoff's decisions); the Claude quota-scope cache.
- **Rows 8 and 12 (dashboard and playground):** navigation, onboarding, the remaining settings pages, the playground controls and the provider-scoped `/v1/providers/{provider}/images/generations`, `/limits` and `/voices` routes.
- **Row 9 (analytics):** the OTLP span exporter; the provider, model, key and account rows beyond the breakdown endpoint.
- **Row 10 (webhooks, quotas, proxies):** `GET /api/quota/keys/{id}/models`, the soft-policy deprioritization of a combo step, the gate on Fusion panel members and embeddings, the `OMNIROUTE_LOG_EXPORT_CRON` override.
- **Row 13 (cache and compression):** the per-key `cache_default_mode` bypass, the compression auto-trigger, compression combos and assignments, the local SLM tier.
- **Row 14 (MCP, skills, memory):** management MCP tools refused by name (`sync_pricing`, the two RTK tools, `radar_catalog`, the Notion, Obsidian and local corpus families; the pool tools are absent by design); the builtin skill handlers and their docker sandbox; the skills.sh and GitHub collector installers; the agent-skills REST routes; the routing-decision log of smart routing.
- **Row 15 (agents and bridges):** the capacity adapter; the audio-track speech-to-text of the video bridge has no legacy caller and is absent by decision.

## Out of scope by maintainer decision

Documented, not to be ported: the MITM proxy and the agent bridge built on it; evals, chaos and the traffic inspector; playground presets; the full legacy `bin/cli` (only what the daemon needs).

## Decisions waiting for the maintainer

- **What "done" means now.** Either the daemon replaces the legacy in daily use (items 1 and 2, with the rest as a backlog) or every front reaches parity (all of this file, sized by item 3).
- **Web-session providers** (item 14): port, or keep refused.
- **Repository housekeeping:** the remote holds a few hundred merged `coord/*` and `chore/track-*` branches from the batch integration; they can be deleted once this checkpoint is accepted.
