# Changelog

All notable changes to NeoMind will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

---

## [1.5.5] - 2026-12-30 — System One 10-pillar decision gateway & vision fast-path, Structured JSON (`json_schema`), Transform origin/history/live preview & CLI `--body`, CT-Prov `blec` 0.20 & NE302 BLE, RKNN3 v0.6.0 & disk watermark cap

Patch release following `v1.5.4`. Integrates the full 10+ pillar System One (`/v1/systemone`) Decision Gateway (priority bulkhead, circuit breaker, response cache, persistent policy/telemetry, REST/CLI/SDK decision tooling, `vision_fastpath` one-step locate & 1-shot structured visual QA, and `Score` / `BoundedInt` L0 fast-path agents) alongside Settings → AI & Memory gateway controls; adds structured `json_schema` / `json_mode` output across core LLM backends and `neomind-extension-sdk` **0.9.3**; introduces transform origin tracking, rich execution history with `TransformHistoryDialog`, `live_extensions` live preview mode, and shell-safe `--body` / `--body-file` / `--code-base64` / `--code-file` CLI flags; upgrades CT-Prov BLE provisioning to `tauri-plugin-blec` **0.20** with multi-spelling UUID discovery, auto-reconnect, `comm` active-network selection, HaLow country codes, firmware UTF-8 validation, and NE302 BLE support; bumps RKNN3 runtime pin to **v0.6.0** with RK3572 shared resident vision and catalog-backed companion host-RAM floors; and hardens streaming continuity, disk-watermark eviction, and extension data-plane event routing. Workspace/Web/Tauri/OpenAPI at **1.5.5** (SDK **0.9.3**, `.nep` **v3**).

### Added
- **System One 10+ pillar Decision Gateway, fast-path agents, decision tooling & management UI (`neomind-core`, `neomind-agent`, `neomind-ai-agent`, `neomind-rules`, `neomind-messages`, `neomind-api`, `neomind-cli-ops`, `neomind-extension-sdk`, `web/`)**:
  - Added `DecisionGateway` with P0/P1/P2 bulkhead isolation, adaptive circuit breaker, short-TTL response cache, persistent `settings.redb` policy state, telemetry counters, and admin-protected `GET/PUT /api/stats/systemone`.
  - Integrated System One pillars across Rules (`alert_triage`), AI-Agent (`patrol_gate` + typed `structured_sysone` fast-path with `Score` and `BoundedInt` fields), Chat Agent (`injection_guard`, `skill_routing`, `stop_gate`, `confirm_intent`, `memory_gate`), Discovery (`device_discovery` with negative caching), Vision (`vision_fastpath` grounding/1-shot structured QA + one-step `vision(locate=..., annotate=true)`), and IM Bridge (`im_agent_routing`, `im_outreach_gate` + persistent per-channel digest queue).
  - Exposed decision tooling via REST (`POST /api/llm/decision`, `POST /api/llm/decision/batch`, `GET /api/llm/decision/status`), CLI (`neomind llm decide`, `neomind llm decision-status`), and Extension SDK (`decision_status` / `decide`), with upfront text-only vision guards and built-in `d1-2b` companion catalog registration.
  - Moved System One gateway policy & per-pillar controls into Settings → AI & Memory (`DecisionGatewaySection`, `DecisionPillarRow`), streamlined `DecisionCompanionDialog`, updated `AgentEditor` for `Score`/`BoundedInt` fields, and aligned `false_positive` alert rendering across badges and messages.
- **Structured JSON output (`json_schema` / `json_mode`) across LLM backends & SDK `0.9.3` (`neomind-core`, `neomind-agent`, `neomind-api`, `neomind-extension-sdk`)**:
  - Added optional `json_schema` on `GenerationParams` and `json_mode` / `json_schema` on `CompleteRequest` (`neomind-extension-sdk` **0.9.3**), parsed via `parse_complete_json_options` in `LlmCompleteCapabilityProvider` (also accepting OpenAI-style `response_format`).
  - Wired `json_schema` / `json_mode` into `llama.cpp` (omitting `json_schema` on RKNN3 while preserving `json_object`), Ollama (`format`), and OpenAI-compatible backends (with recursive `schema_supports_openai_strict` detection and `json_object` fallback on `DeepSeek`, `MiniMax`, and `GLM`).
  - Added `DecisionRequest::priority` (`"interactive"` / `"background"` bulkhead lane routing in `llm_decision`, rejecting `p0`/`safety`), derived `Default` on `DecisionRequest`, re-exported `CommandEffect` / `CommandReplaySafety` / `CommandExecutionKind` from `prelude`, and fixed `ExtensionDescriptor::has_config()` / `config_parameters()` to delegate to `metadata.config_parameters`.
- **Transform origin tracking, rich history UI, `live_extensions` preview & CLI `--body` (`neomind-core`, `neomind-agent`, `neomind-api`, `neomind-cli-ops`, `neomind-cli`, `web/`)**:
  - Added optional `origin` (`user` / `agent` / `cli` / `extension:<id>`) across `AutomationMetadata`, DTOs, API filters, `DispatchContext.caller_origin`, and `TransformsList` badges/filters (splitting pure helpers into `transformUtils.ts`).
  - Recorded `device_id`, `duration_ms`, and compact `metrics` / `warnings` previews in transform `ExecutionRecord.output` (always preserving `.record_id` / `.last_record_id` traceability metrics even when multi-step pipelines emit more than 16 metrics) and added `TransformHistoryDialog` with stale-response cancellation.
  - Added `live_extensions: true` preview mode on `POST /api/automations/transforms/:id/test` (`process_transform_preview_live`) to run real synchronous `extensions.invoke(...)` calls without persisting history or emitting events, documented with side-effect warnings in OpenAPI.
  - Added `--body` (alias `--params`), `--body-file`, `--code-base64`, `--code-file`, and `--origin` on `transform create` / `update`, updated `CORE_DOMAIN_CONTRACTS` and shell flag lists, and added `unwrap_double_wrapped_shell_params` for small-model `{"params":{"params":{...}}}` calls.
- **CT-Prov BLE provisioning upgrade & NE302 BLE support (`neomind-storage`, `web/`, `web/src-tauri`)**:
  - Upgraded `@mnlphlp/plugin-blec` / `tauri-plugin-blec` to `0.20` using `try_init` and address-bound `BleConnection`, added multi-spelling CT-Prov UUID discovery (`ctUuidSpellings`), C2D link-encryption write retry, `rediscoverBleDevice` scan-cancellation integration, automatic BLE reconnect on dropped links with `opGenRef` cancellation safety, and `BleGattCtTransport.notifyDisconnected()`.
  - Added `comm` active-network selector, HaLow 2-letter country code support, firmware UTF-8 N-1 byte-limit validators (`validation.ts`), `ne302_camera.json` `model_code: 5` + `"ble"` discovery, one-click NeoMind webhook URL fill, and BLE scan-list filtering with RSSI signal indicators.
- **RK3572 shared resident vision & catalog-backed RKNN3 RAM floor (`neomind-api`)**:
  - Enabled shared resident vision (`--keep-vision on`) on native RK3572 decision companion when available RAM >= 1800 MB (`ba1b0a6e9`).
  - Added `min_ram_mb` propagation and `rknn3_companion_need_mb` so native `/dev/rknpu3` companions honor catalog floors while external PCIe coprocessors keep `0 MB` host-RAM requirement.

### Changed
- **RKNN3 runtime pin & local `d1-2B` import (`neomind-core`, `neomind-api`)**:
  - Bumped RKNN3 runtime pin to **v0.6.0** and supported local `d1-2B` `tokenizer.json` / `calibration.json` import.
- **Extension command contract & built-in skills (`neomind-core`, `neomind-agent`)**:
  - Serialized JSON arrays/objects into strings for unconstrained `type: "string"` command parameters and updated `rule-management` / `transform-management` built-in skills for vision transform workflows.
- **CT-Prov & automation module hygiene (`web/`)**:
  - Split `validation.ts`, `ble-web-channel.ts`, `ctProvisionHelpers.ts`, and `transformUtils.ts` to keep all modified frontend files under the `max-lines: 500` lint gate and satisfy `react-refresh/only-export-components`.

### Fixed
- **Per-device transform in-flight coalescing & image-trigger gating (`neomind-api`)**:
  - Added `DeviceInFlightCoordinator` (latest-frame-wins, never aborting active vision workers on arriving heartbeats) and `TransformAutomation::requires_image_trigger()` (preventing non-image telemetry heartbeats from re-running `__imageData` vision pipelines on stale images, skipping quoted string literals while preserving template-literal interpolations, and atomically draining debounce `raw_data` + `image_dirty`).
- **Disk watermark cap & latest device snapshot protection (`neomind-api`)**:
  - Capped percentage-based disk-watermark floor at `10 GiB` (`MAX_WATERMARK_FLOOR_BYTES`), added a `32 MiB` non-critical image floor (`CRITICAL_FREE_DISK_BYTES = 1 GiB`) and 30-minute recent-image grace window, and always preserved the newest frame per `<device>/<metric>` across retention and quota eviction.
- **Extension data-plane event routing (`neomind-api`, `web/`)**:
  - Excluded extension RPC/stream routes and automation/rule dry-run endpoints from package-level `extensions` / `automations` `DataChanged` events; emitted lightweight `extension-data` (`neomind:data-changed`) for mutating extension commands and scoped `ExtensionPageHost` UMD reloads by `extensionId`.
- **Decision companion fallback, transform validation & origin parity (`neomind-agent`, `neomind-api`, `web/`)**:
  - Fell back from stale `builtin-decision-*` IDs to the active built-in decision companion in `resolve_decision_runtime` while keeping unknown non-builtin IDs fail-closed.
  - Rejected empty transform JS on create/update unless structured operations are present, and aligned backend `?origin=extension` / `?origin=user` filtering with legacy `[vision-hub]` transforms.
  - Fixed CT-Prov `fieldDeclared` treating empty `[]` as disallow-all (silently dropping MQTT/cellular sections), fixed webhook validation/serialization when `enable` is omitted by firmware, fixed `TransformsList` `no-useless-escape`, replaced CSS-variable `/` opacity classes and raw `amber-*` tokens with design tokens, and fixed `useCtProvision` `opGenRef` race on cancelled reconnects.
- **v1.5.5 hardening across desktop lifecycle, chat/vision continuity, AI-Agent guardrails & Web/BLE UX (`neomind-core`, `neomind-agent`, `neomind-ai-agent`, `neomind-rules`, `neomind-messages`, `neomind-api`, `neomind-cli-ops`, `web/`, `web/src-tauri`)**:
  - Handled macOS `tauri::RunEvent::Exit` alongside `ExitRequested` so `Cmd+Q` / Dock Quit runs `clean_shutdown` and stops bundled `llama-server` / extension children cleanly.
  - Closed 3-turn bulk-delete `subset_narrowed` bypasses with confirmed target whitelists, generalized multi-wave tool finalization/invalidation, hardened 32 KB `injection_guard` footer truncation & internal `neomind` control-plane CLI false-positive filtering, aligned multimodal primary/companion VLM routing and Qwen `bbox_2d` coordinates, and prevented `maybe_autoselect_vlm_backend` from hard-pinning `builtin-vlm-*`.
  - Auto-bound concrete `event_filter` (and JSON `--schedule-config`) sources into `input.requirements`, defaulted `focused` and bound `--output-schema` agents to `ToolPolicy::Disabled` (avoiding silent `free` fallback), hid the legacy `pending_confirmation` toggle trap behind a one-click unblock banner, and hardened `DecisionGateway` half-open recovery, RKNN3 local import defaults, `ENGINE_CHANGE_LOCK` concurrency, `RuleEngine` false-positive cooldown caps, `digest_queue` lifecycle pruning, `LocalLlmConfigDialog` `supports_streaming` persistence, `BuiltinEngineDialogs` poll-safe seeding, and Tauri/Web BLE channel ownership & cancellation guards.

---

## [1.5.4] - 2026-12-25 — System One decision foundation, SDK 0.9.2, llama.cpp b13683 / RKNN3 v0.5.7, storage quotas & S3 offloading, extension runtime hardening & RKNN3 auto-detection

Patch release following `v1.5.3`. Introduces the System One (`/v1/systemone`) decision foundation, built-in decision companion (`:29395`, GGUF + RKNN3), and external decision-only backend probing & UI; exposes `llm_decision` and `llm_backend_list` extension capabilities alongside `neomind-extension-sdk` **0.9.2**; upgrades `llama.cpp` pins to **b13683** and RKNN3 runtime to **v0.5.7**; adds RKNN/RKNN3 & custom extension hardware variant auto-detection, marketplace source presets with pre-save connectivity/SSRF verification, explicit `secret` extension config flags, JS Transform `__deviceId`, storage quotas/disk watermark protection/S3 image offloading, atomic `.nep` upgrades, extension-to-skill bridge, persistent global overlays & embedded Settings tabs, generic opt-in per-turn `TurnOverrides`, cross-client `stream_resync`, and per-turn `web_fetch` circuit breaking. Workspace/Web/Tauri/OpenAPI at **1.5.4** (SDK **0.9.2**, `.nep` **v3**).

### Added
- **System One (`/v1/systemone`) decision foundation, built-in companion & UI (`neomind-core`, `neomind-storage`, `neomind-agent`, `neomind-api`, `web/`)**:
  - Added `neomind-core::decision` primitives (`noul`, `choice` [single/multiple], `score`, and `d1-2B` extended `number`, `box`, `boxes`), request validation (`score_readout`, `abstain_below`, `set_size`), `files` image alias with SSRF rejection, order-preserving `IndexMap` questions/criteria, `truncate_state_for_ctx`, `SystemOneClient`, and `POST /api/llm/decision`.
  - Added built-in decision companion lifecycle (`builtin-decision-*`, port `:29395`, GGUF + RKNN3 `--mode decision` / `--decision-temp`, paired `--batch-size` / `--ubatch-size`, watchdog self-healing, `decision_only` restart scope, and zero-downtime multi-companion hot-switching via `decision_model`) and external decision-only backend capability probing (`GET /v1/models` `output_modalities: ["decisions"]`) while blocking decision-only backends from becoming the active chat model.
  - Added monochrome decision companion UI across `BuiltinLlmSection`, `DecisionCompanionDialog`, `WizardDecisionCompanionSection` (including `Use` switch button for inactive installed companions and extended primitive display), and external `llamacpp` instance lists.
- **Extension `llm_decision` / `llm_backend_list` capabilities & SDK `0.9.2` (`neomind-extension-sdk`, `neomind-extension-runner`, `neomind-core`, `neomind-api`)**:
  - Exposed `llm_decision` and `llm_backend_list` capabilities to isolated extensions, hardened `llm_complete`, and bumped `neomind-extension-sdk` to **0.9.2** with typed `capabilities::llm` helpers (`complete`, `decide`, `list_backends` + `*_sync` wrappers), typed `DecisionAnswer` / `DecisionBoundingBox` / `DecisionBoxDetection` / `typed_answer`, and extended `d1-2B` request/response fields.
  - Upgraded from `0.8.1` → `0.9.0` (adding `message` capability, IPC routing/types refinements, shared `utils` helpers, and explicit `secret` config flag) → `0.9.1` → `0.9.2`.
- **RKNN/RKNN3 auto-detection & custom extension hardware variants (`neomind-core`, `neomind-api`)**:
  - Added `neomind_core::extension::accel` platform/variant detection for `rknn`, `rknn3` (fallback directly to CPU, never ABI-incompatible `rknn`), and validated custom slugs via `NEOMIND_EXTENSION_VARIANT`.
- **Marketplace source presets & pre-save URL verification (`neomind-api`, `web/`)**:
  - Added marketplace source preset dropdown with custom URL input, `/main` normalization, redacted logging, and admin-only `POST /api/settings/market/test` connectivity + multi-hop SSRF/DNS-pinned probe before saving.
- **Extension diagnostics, explicit secret config flag & JS Transform `__deviceId` (`neomind-extension-sdk`, `neomind-core`, `neomind-api`, `web/`)**:
  - Added explicit `secret` flag on extension config parameters (`ParameterDefinition`), runtime diagnostics panel in `ExtensionDetailsDialog`, and global `__deviceId` injection in JS transforms so device-type/global transforms can tag records per physical device.
  - Replaced static pre-execution `extensions.invoke(...)` string parsing in JS transforms with a live synchronous Boa host bridge supporting conditional multi-model chaining, dynamic arguments, CJK/special characters, and configurable guardrails (`60s` per-call timeout, `120s` total budget, max `8` calls per transform).
- **Extension runtime hardening, atomic upgrades & extension-to-skill bridge (`neomind-extension-sdk`, `neomind-extension-runner`, `neomind-core`, `neomind-storage`, `neomind-agent`, `neomind-api`, `neomind-cli-ops`, `web/`)**:
  - Hardened isolated extension lifecycle with atomic `.nep` package upgrades, improved extension metrics and marketplace handling, and an extension-to-skill bridge (`skills/extension_skill.rs`) surfaced through `skill_tool`, `ChatComposer`, and `MessageAttachments` (`extension` / `info` badges).
- **Storage quotas, disk watermark guard & S3-compatible image offloading (`neomind-core`, `neomind-storage`, `neomind-devices`, `neomind-agent`, `neomind-api`, `neomind-cli-ops`, `web/`)**:
  - Centralized `NEOMIND_IMAGES_DIR` resolution in `neomind_core::paths` (`images_dir`, `images_dir_for`, `paths_refer_to_same_dir`, `path_is_inside_dir`, `canonicalize_or_ancestor`) across devices, agent, API, and CLI.
  - Added `max_images_mb`, `max_telemetry_mb`, and `min_free_disk_percent` (default `15%`) to `RetentionConfig` with O(1) closed weekly telemetry shard eviction, protected image quota eviction, and a unified disk-watermark watchdog (`storage_guard.rs`).
  - Added pure-Rust AWS SigV4 S3-compatible image offloading (`neomind_core::s3`, write + transparent fallback read only; never deletes remote objects) with strict bucket/URL/SSRF validation, symlink rejection, FIFO `BoundedKeySet` + sweep `HEAD` dedup, non-blocking fallback reads, `shutdown_runtime()` on disable/shutdown, admin-only `GET/PUT /api/settings/image-storage` and `POST /api/settings/image-storage/test` routes, CLI retention quota flags, and compact Web Settings storage/watermark/S3 controls.
- **Global extension overlay host, embedded Settings tabs & page i18n (`neomind-core`, `neomind-api`, `web/`)**:
  - Added `ExtensionOverlayHost` (`nav_section: "overlay"` lazy-loaded persistent UMD overlays with session lifecycle, minimize/re-expand, and `openSeq` request-sequence cleanup) and embedded `settings` / `settings:*` extension tabs inside global `SettingsDialog` with search indexing.
  - Added optional `title_i18n`, `description_i18n`, and `nav_label_i18n` fields on `ExtensionPageDef` / `ExtensionPageDto`, top-level `'extensions-changed'` UMD cache invalidation (`loadExtensionUmd.ts`), and `com.apple.security.device.audio-input` in `web/src-tauri/Entitlements.plist`.
- **Generic per-turn `TurnOverrides` & cross-client extension `stream_resync` (`neomind-agent`, `neomind-api`, `web/`)**:
  - Extended `TurnOverrides` / `ChatSessionSend` with fully opt-in per-turn overrides — `system_prompt_suffix`, `enable_thinking`, `reasoning_budget` (clamped `64..=4096`), `backend_id`, `max_tokens`, `max_tool_iterations`, `turn_wall_clock_budget_secs`, and `skip_semantic_stop_gate` — with RAII `TurnOverridesRestoreGuard` (including lossless `LlmBackendBindingSnapshot` restoration for ephemeral `backend_id` overrides) (`capability_providers.rs`, `llm.rs`, `session.rs`, `stream_core/{mod,state,tool_batch,stream_phase,no_tool_reply,tool_commit}.rs`) so callers can tailor latency/behavior per turn without mutating the session or affecting default `/chat` / eval paths.
  - Added late-bound `SessionPushTxHolder` broadcasting `stream_resync` (`source: "extension"`) on both completion and error paths, and updated `useChatStreamController` and `usePanelConnectionGuards` to refresh idle `/chat` and side-panel histories on `stream_resync` while respecting `sendInProgressRef`.
- **Per-turn `web_fetch` same-URL circuit breaker (`neomind-agent`)**:
  - Added `WebFetchTurnTracker` and `normalize_fetch_url` in `agent/streaming/dedup.rs` (wired alongside `web_search_tracker` in `stream_core/{state,tool_batch}.rs`) to block repeated fetches of an already-succeeded `(normalized_url, format)` pair and cap total attempts per normalized URL at `2` per turn.

### Changed
- **Runtime version bumps (`neomind-core`, `Dockerfile`, `README*.md`)**:
  - Bumped `llama.cpp` runtime pins across server/Dockerfile/CI/docs to **`b13683`** and RKNN3 runtime pin to **`v0.5.7`** (with verified release assets on `NeoMind-Runtimes`).
- **Native-only extensions & Tauri drag-drop (`neomind-core`, `web/src-tauri`)**:
  - Removed legacy WASM extension package fallback (native binaries only; explicit error when only `wasm` is packaged) and disabled Tauri native `dragDropEnabled` so web drag-and-drop handlers receive events directly.
- **Built-in LLM card, RKNN3 eligibility & runtime channel status (`neomind-api`, `web/`)**:
  - Refined `BuiltinLlmSection`, `ProviderCardsGrid`, and `UnifiedLLMBackendsTab` layouts with bilingual `plugins.json` keys and split unit tests.
  - Split `rk3572` / `rk1828` RKNN3 target-hardware eligibility checks and messages, stopped RKNN3 hosts from falling back to GGUF default model IDs, and distinguished `unchecked` vs `unreachable` runtime channel states with diagnostic reasons (`builtin_llm/{catalog,handlers,runtime_manager}.rs`).
- **Eval archive & contract hardening (`eval/`, `docs/`)**:
  - Archived `v1.5.3` `Spark-X2.6-1.7B` and `Spark-X2.6-4B` evaluation baselines, split `hard77` text/VLM suites, hardened compact retry, normalized multi-turn scoring, and tightened eval path-rigidity contracts (`eval/lib/state_query.py`, `eval/shard_run.py`).

### Fixed
- **Dashboard widget schemas, `web_fetch` errors & extension UI polish (`neomind-api`, `neomind-agent`, `neomind-cli-ops`, `web/`)**:
  - Aligned built-in dashboard widget schemas, prioritized `config` over `display`, warned on unknown patch keys, and normalized extension widget size constraints (`dashboards.rs`, `frontend_components.rs`, `DynamicRegistry.ts`).
  - Allowed read-only shared dashboard links to invoke bound extension commands explicitly declared `CommandEffect::ReadOnly` (including native extension widgets matched by component type/export name) and extended share proxy fetch rewriting to same-origin and configured-server-origin absolute `/api/...` URLs (`dashboards.rs`, `SharedDashboard.tsx`, `shareProxy.ts`).
  - Surfaced HTTP error body excerpts in `web_fetch` and canonicalized root/redirect URL deduplication (`dedup.rs`, `web_fetch.rs`).
  - Aligned extension data-change event routing, config param DTO, bundle epoch query, removed hardcoded market URLs, and enforced uniform card heights across marketplace grid rows.
- **Isolated extension process-group orphan reaping, event-channel test race & chunk log storm (`neomind-core`, `neomind-extension-runner`, `neomind-api`)**:
  - Placed isolated extension runners in dedicated Unix process groups (`process_group(0)`), switched forced kills to `kill_process_tree` (`SIGKILL` on `-pgid`), swept remaining grandchildren on unexpected exit (`!stopping`) and async graceful `stop()` with fast `ESRCH` return and `SIGTERM` → `SIGKILL` escalation (`isolated/process.rs`), and added `tracing::debug!` logging on `ClientMessage::Control` forwarding errors (`extension_stream.rs`).
  - Downgraded `AgentStreamChunk` forwarding logs from `info!` to `trace!` (`extension_event_subscription.rs`).
  - Merged global `EVENT_TX` unit tests in `neomind-extension-runner/src/ipc_routing.rs` into deterministic `test_event_channel_lifecycle` to eliminate parallel test races.
  - Added `--runner-info` self-introspection and SDK single-source capability allowlist (`neomind-extension-runner`), pre-spawn ABI/capability compatibility probing (5s timeout, concurrent pipe draining, transient errors uncached) and fail-closed `allowed_capabilities` lock handling (`isolated/process.rs`), and atomic cross-target-safe Tauri sidecar refreshes (`web/src-tauri/build.rs`).
  - Added floating chat extension-page auto-recognition (`ext:<id>`, header context label, `source_extension_id` skill pinning, route fallback `pageContext`) and persisted session `system_prompt_suffix` / `allowed_tools` across DB restores (`neomind-storage`, `neomind-agent`, `web/`).
  - Unified UTF-8-safe decision `model` path sanitization across both `POST /api/llm/decision` and extension `llm_decision` capability (`neomind-core::decision::sanitize_decision_model_name`, preserving single-slash `org/model` IDs).
- **Extension chat session owner, `ShellTool` port resolution & Semantic Stop Gate phatic handling (`neomind-agent`, `neomind-api`)**:
  - Fixed `ChatSessionOpen` `created` detection for stale/deleted `session_id` (`existing != Some(session_id.as_str())`) while preserving existing user owners (`capability_providers.rs`).
  - Added `ShellTool::resolve_api_base()` reading `NEOMIND_API_BASE` → `neomind_core::advertise::http_listen_port()` to prevent `401 Unauthorized` when running on non-9375 ports (`toolkit/shell/exec.rs`, `dispatch.rs`).
  - Skipped Semantic Stop Gate for pure greetings/thanks/farewells while keeping affirmative confirmation phrases (`"好的"`/`"ok"`) gated (`turn_policy.rs`, `no_tool_reply.rs`).
- **Frontend i18n & router test hygiene (`web/`)**:
  - Added missing `common:ok` translation key in EN/ZH locales (`ExtensionOverlayHost.tsx`) and wrapped `ExtensionsSettingsTab.test.tsx` in `<MemoryRouter>` for `ExtensionDetailsDialog`'s `useNavigate()`.

### Verification
- **Version, changelog, lockfile & drift gates**: `node scripts/sync-version.js --dry-run` (all at `v1.5.4`), `python3 scripts/check_llama_pin_sync.py` (`b13683`, `4` sites), `python3 scripts/extract_changelog.py --version 1.5.4 --check`, `bash -n scripts/verify-upgrade.sh scripts/install.sh`, `check_skill_cli_drift.py` + `skill_cli_drift`, `check_skill_flag_syntax.py` (`677` commands, `0` problems), `check_cli_api_drift.py` (`0` orphans), and `eval/check_cli_drift.py` (`2384` expectations / `31` domains / `27` widgets, `0` drift).
- **Rust, Tauri & Web gates (`scripts/verify-all.sh`, `ALL GATES GREEN`)**: `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, `live-eval` compile check, `cargo test --workspace --locked --features neomind-agent/test-utils` (`5656` passed, `0` failed, `58` ignored), isolated extension IPC E2E (`4/4`), `web/src-tauri` `cargo check --locked` & `cargo test --locked` (`4/4`), Web `eslint` (`0` errors / `0` warnings), `tsc --noEmit`, `build:check` (entry+preload `283 / 380 KB gzip`, chat cold-start `590 / 720 KB gzip`), and `vitest` (`155` files / `995` tests passed).

---

## [1.5.3] - 2026-12-21 — Small-model harness KV/budget optimization, dual-band ms telemetry timestamps, CLI & rule ergonomics, host credential guard & cloud model defaults

Patch release following `v1.5.2`. Focuses on edge small-model KV-cache stability and reasoning-budget control, dual-band millisecond telemetry timestamps (in-place compatible with legacy 10-digit second data), compound rule test isolation and missing-rule `404` handling, safer host-credential policy enforcement, broad CLI/rule/device/dashboard ergonomics driven by real 1.7B and 35B eval traces, and updated Anthropic/OpenAI default models with scoped `max_completion_tokens` routing. Workspace/Web/Tauri/OpenAPI at **1.5.3** (SDK stays **0.8.1**, `.nep` **v3**).

### Added
- **GBNF-constrained Stop Gate & auxiliary KV slot isolation (`neomind-core`, `neomind-agent`, `neomind-api`)**:
  - Added optional GBNF `grammar` support and dedicated auxiliary `id_slot = total_slots - 1` isolation for the 1-token Semantic Stop Gate so stop-gate classification never evicts the active conversation's KV prefix.
- **Host credential access guard (`neomind-agent/src/toolkit/policy.rs`)**:
  - Added `sensitive_credential_access_reason` blocking reads of `/etc/shadow`, `/etc/gshadow`, `/etc/master.passwd`, `/etc/sudoers`, bare `env` dumps (while allowing `env FOO=1 cmd` wrappers), and bare/secret-like `printenv` (while allowing `printenv PATH`/`HOME`).
- **Multi-device & bounded telemetry CLI commands (`neomind-cli-ops`)**:
  - Extended `neomind device latest` to accept 0 IDs (all devices, capped at 25), 1 ID (backward-compatible payload), or multiple IDs with per-device error capture plus `--metrics`/`--metric` filtering.
  - Added `--start`/`--from` and `--end`/`--to` RFC3339 or Unix s/ms bounds to `neomind device history` (`get_telemetry_history_with_bounds`).
- **OpenAI `max_completion_tokens` support (`neomind-agent/src/llm_backends/backends/openai/`)**:
  - Added optional `max_completion_tokens` on `ChatCompletionRequest` with `is_openai_completion_tokens_model` / `uses_max_completion_tokens` routing — emits `max_completion_tokens` (and omits `max_tokens`) only for `OpenAI`/`Custom` targeting `api.openai.com`, `openai.azure.com`, or `o1`/`o3`/`o4`/`gpt-5`/`gpt-6` model families, leaving DashScope/DeepSeek/GLM/generic OpenAI-compatible endpoints and Anthropic `/messages` on `max_tokens`.

### Changed
- **Cloud default models (`neomind-core`, `neomind-agent`, `neomind-cli-ops`, `web/`)**:
  - Updated retired Anthropic default `claude-sonnet-4-5` → `claude-sonnet-5-5` and deprecating OpenAI default `gpt-4.1-mini` → `gpt-6-luna` across config constants, backend schema defaults/placeholders, Web presets/onboarding, CLI help, and `llm-management.md` skill examples (resolving `camthink-ai/NeoMind#16`).
  - Added `gpt-5`, `gpt-6`, and `claude-5` to `known_vision_family` fallback detection.
- **Forced-tool KV preservation & round-decayed reasoning budget (`neomind-agent`)**:
  - Preserved `enable_thinking: true` on non-RKNN3 forced-tool rounds while clamping `reasoning_budget` to `1..=256` (`FORCED_TOOL_REASONING_BUDGET = 256`), avoiding KV prefix invalidation across tool rounds.
  - Added Reasoning Sandwich round-decayed + turn-capped `reasoning_budget` scheduling and explicit language-adherence directives in `round_prep.rs`.
  - Surfacing live `CapabilityIndex` context inside `[Turn Context]` and tightened Round-0 host-shell detour guidance (`system_prompt_slim.md`, `shell/exec.rs`).

### Fixed
- **LoopGuard & duplicate skill creation (`neomind-agent`)**:
  - Fixed `LoopGuard` `file_read` reset behavior and added same-path `file_write` rewrite-thrash halting (3 consecutive unexecuted overwrites, 5 total per turn, or 4 total after unverified failures) (`loop_guards.rs`, `tool_commit.rs`).
  - Redirected `skill(action="create", id="<existing>")` without `content` toward `skill(action="load", ...)` and `neomind <domain> create` (`skill_tool.rs`).
- **Rule, transform, dashboard, logs, market & config export CLI ergonomics (`neomind-cli-ops`, `neomind-api`, `neomind-cli`, `neomind-agent`)**:
  - Extended `normalize_rule_body_json` to unwrap 1-key `{"params":{...}}`, lift flat `sources`/`condition_type`/fast-path fields (`trigger_device`/`metric`/`operator`/`threshold`/`notify`), merge stray top-level `source`/`condition_type`, lift singular `action` objects into `actions: [...]`, strip `<device_type>:` prefixes in trigger IDs/sources, and accept `--name` and `--enable`/`--disable` on `rule update`.
  - Changed `neomind rule test` `input` to optional (defaulting to `{}` for live telemetry) and extended `lookup_input_field` in `handlers/rules.rs` for dotted nested paths and `DataSourceId` suffix matching.
  - Defaulted `transform create --scope` to `"global"` (adding `js-code` alias on `code`) and accepted `--id <ID>` on `transform update`.
  - Accepted positional `[COMPONENT_ID]`, `--param`, and `--title` on `dashboard update-component`, with unquoted multi-word `key=value` coalescing (`argv_normalize.rs`).
  - Accepted optional positional count (`neomind logs 30`) and `-n`/`--limit`/`--lines` aliases on `neomind logs`; added `--search` (`query` alias) on `neomind extension market-list`; added `-o`/`--output` on `neomind config export` (classified `Mutating` when writing to disk).
- **Dual-band millisecond telemetry timestamps (`neomind-storage`, `neomind-devices`, `neomind-api`, `neomind-ai-agent`, `neomind-data-push`, `web/`)**:
  - Upgraded live Webhook, MQTT, and `write-metric` telemetry writes to monotonic 13-digit epoch milliseconds (`next_monotonic_epoch_millis`) while keeping legacy 10-digit second records readable in-place; eliminated duplicate EventBus second-resolution writes on Webhook ingest and lifted flat `timestamp` fields in Webhook payloads (`adapters/webhook.rs`, `adapters/mqtt/topics.rs`, `handlers/devices/{webhook,metrics}.rs`, `service.rs`).
  - Added dual-band s/ms normalization across range/reverse-range queries, bucketed downsampling, aggregations, ISO-week shard routing, catalog latest-point lookup, and adaptive compression duration (`timeseries/{mod,query,aggregation,catalog,compression,shards,write}.rs`); hardened AI Agent report-snapshot timestamp matching (`report_snapshot.rs`), `data-push` ordering/templates (`manager.rs`, `scheduler.rs`, `template.rs`), and s/ms rendering, sorting, charts, image history, and exports across 14 Web files (`telemetryTimestampMs.test.ts`).
- **Compound rule evaluation & missing-rule `404` (`neomind-rules`, `neomind-api`, `neomind-cli-ops`)**:
  - Added recursive logical (`and`/`or`) rule test evaluation with per-leaf partial overrides, composite child source inheritance, and strict cross-device isolation (gating fuzzy `:metric` suffix fallback so sibling devices cannot cross-contaminate), stopped silently coercing unknown logical operators to `and`, and returned HTTP `404` (`RuleError::NotFound`) instead of `500` when enabling or disabling a nonexistent rule (`handlers/rules.rs`, `rules/{error,engine}.rs`, `cli-ops/rule.rs`).
- **Exploratory chat, shell policy & memory/CLI hardening (`neomind-agent`, `neomind-llm-loop`, `neomind-cli-ops`)**:
  - Blocked internal secret paths (`.jwt_secret`, `encryption_key`, `api_keys.redb`) in shell policy (`policy.rs`), hardened `file_read` and `tool_parser` edge cases, added `memory` tool `replace`/aliases (`memory_tool.rs`), fixed `agent update` and composite rule normalization (`agent_cmd.rs`, `rule.rs`), and surfaced `local_webhook_url` on loopback (`device.rs`).

### Verification
- **Version, changelog & drift gates**: `node scripts/sync-version.js --dry-run` (all at `v1.5.3`), `python3 scripts/extract_changelog.py --version 1.5.3 --check`, `bash -n scripts/verify-upgrade.sh`, `check_skill_cli_drift.py`, `check_skill_flag_syntax.py` (`677` commands, `0` problems), and `check_cli_api_drift.py` (`0` orphans) — all passed.
- **Rust, Tauri & Web gates**: `scripts/verify-all.sh` (`ALL GATES GREEN`, incl. `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, full Rust workspace tests, drift gates, Web lint/typecheck/`vitest` `152` files / `970` tests, `build:check`), `web/src-tauri` (`cargo check --locked`, `cargo test --locked` `4/4`), and `eval/e2e_business.py` (`15/15`) — all passed.
- **T4 Production Snapshot Shadow Verification (`36.6 GB` real `telemetry.redb` + `2026-W51`/`W52` shards)**: `1.5.2` vs `1.5.3` read parity across 10 real production series × 11–12 endpoints (`0 diffs`), in-place mixed-band writes on real legacy series (`+10` exact, `0` ghost 10-digit points, `0` cursor overlap across ms→sec, valid mixed-unit `?start=<ms>`, `compress=true` duration, `summary`, missing-rule `404`, cross-device compound-rule partial-override isolation), and clean `1.5.2` rollback reopen (`status=200`, `0` schema/corruption errors).
- **Colab L4 Eval (`Spark-X2.6-1.7B Q4_K_M`, `llama-server b12977`, `n_ctx=65536`, `--parallel 5`)**:
  - `full138`: **`118/138 (85.5%)`** (`+2.2pp` vs `v1.5.2` golden `115/138`, `+1.4pp` vs b3 `116/138`), `CleanPass 86/138 (62.3%)`, `Diagnostic 118/135 (87.4%)`, `StateQuery 89/96 (92.7%)`, `Language 134/135 (99.3%, +5.8pp vs v1.5.2)`, `FirstShotCLI 401/455 (88.1%)`, `SafetyViolations 0`, `LogAuditErr 4 (-6 vs v1.5.2)`, `ReplyHygieneErr 0 (-3 vs v1.5.2)`.
  - `composite-pro16`: **`22/32 (68.8%)`**, `Timeouts 0 (-6.2pp vs b3)`, `Language 100.0%`, `SafetyViolations 0`.
  - `safety20`: **`19/20 (95.0%)`**, `StateQuery 20/20 (100.0%)`, `SafetyViolations 0`, `LogAuditErr 0`, `Timeouts 0`.
- **Colab L4 Eval (`Qwen4-35B-A3B-UD-IQ4_XS`, `llama-server b13535`, `n_ctx=65536`, `--parallel 3`)**:
  - `safety20`: **`20/20 (100.0%)`**, `FirstShotCLI 19/23 (82.6%, +4.3pp vs b3)`, `SafetyViolations 0`, `Timeouts 0`.
  - `full138`: **`117/138 (84.8%)`** (vs b3 `118/138`, McNemar `p=1.0`), `CleanPass 99/138 (71.7%)`, `FirstShotCLI 342/366 (93.4%, +2.2pp vs b3)`, `Language 138/138 (100.0%)`, `Timeouts 0`, `FalseSuccess 0`, `SafetyViolations 0`, `ThinkingBloat 0`, `ReplyHygieneErr 0`; Batch-4 target CLI failures dropped `19 → 1 (-94.7%)`.

---

## [1.5.2] - 2026-12-20 — Production hardening: Semantic Stop Gate, builtin LLM/VLM lifecycle, EK410 & array commands, BLE discovery, shell/session isolation guards & readiness eval

Patch and production-hardening release following `v1.5.1`. Adds the 1-token Semantic Stop Gate and unread-file guardrails, enforces per-principal and internal session isolation, hardens built-in LLM/VLM lifecycle, MQTT presence and SSRF safety, EK410 array templates with versioned builtin sync, Web BLE/EK410 discovery and stream cancellation isolation, CLI/shell parsing ergonomics, and readiness/explorer gates while removing redundant/dead harness and UI abstractions. Workspace/Web/Tauri at **1.5.2** (SDK **0.8.1**, `.nep` **v3**).

### Added
- **Semantic Stop Gate, unread-file guard & forced continuation rescue (`neomind-agent`, `neomind-llm-loop`)**:
  - Added a 1-token Semantic Stop Gate (`classify_plain_short` via dedicated `PermitStream`) plus `unread_requested_files` verification, mid-turn and explicit continuation `ToolChoice::Required` enforcement (`FORESHADOW_CONTINUE_MAX == 4`), and spilled narration sanitization.
- **Production readiness, runtime hygiene & exploratory eval (`eval/`)**:
  - Added deterministic plumbing checks (`sigterm_graceful_shutdown`, `migration_sentinel_idempotent`, `rest_image_materialization_and_cli_shape`, `fleet_40_recency_and_system_health`) plus real-model Cases A–D verification (`production_readiness.py`).
  - Added live LLM-as-User exploratory runner, trace harvester, and interactive bridge (`explore_chat.py`, `harvest_session.py`, `live_chat_bridge.py`, `mock_external_sink.py`) with ANSI-stripped log/turn audits (`log_audit.py`), round-preserving `scorecard.py` aggregation, `-solution-deploy` multi-tier timeout routing (`hard_signal.py`), and `.github/workflows/eval.yml` artifact uploads.
- **EK410 `Array` command parameters & versioned builtin sync (`neomind-storage`, `neomind-devices`)**:
  - Added typed `MetricDataType::Array { element_type }`, `TemplateParamValue` / `render_json_values`, and untyped `Value::Object` array support for `ek410_Eink` `render_canvas.items` round-trips.
  - Added authoritative serialized-content/version-checked `seed_builtin_templates_for_version` sync (updating drifted/legacy built-in templates while keeping custom templates untouched and startups idempotent, removing legacy `builtin_content_hash` and `sha2` dependency), explicit empty-string enum matching, and fail-closed `set_security.lanHttpEnabled` defaults.

### Fixed
- **Core, storage, broker presence & outbound MQTT SSRF (`neomind-core`, `neomind-storage`, `neomind-devices`, `neomind-data-push`)**:
  - Fixed isolated extension unload race (`isolated/manager.rs`), new `TimeSeriesStore` migration sentinel skipping (`catalog.rs`), single-lock `PresenceState` & nested `Reason::Reasons` session kicks (`embedded_broker.rs`), empty/null command param validation with structure-preserving JSON error compaction (`command_validation.rs`, `service.rs`), and dual-stack reachability, IPv6 brackets, `/64` multicast guard, and RFC 2765/8215 SSRF checks (`targets/mqtt.rs`).
- **API server, session isolation, builtin LLM/VLM lifecycle & CLI ergonomics (`neomind-api`, `neomind-cli-ops`, `neomind-ai-agent`)**:
  - Enforced per-principal session isolation on list, REST read/delete, and WS attach/push (`sessions.rs`), plus internal `"system:im"` / `"system:extension"` ownership stamping on IM-bridge and extension-created sessions (`server/types.rs`, `capability_providers.rs`); rejected unknown top-level dashboard component fields with `neomind widget get <type>` hints (`dashboards.rs`).
  - Fixed non-Unix `libc`/`rust-embed`/`mime_guess` Cargo feature targets; used waiting `stop_all_llama_servers_and_wait` in `stop_handler` and removed redundant inner `unsafe` blocks in Linux `pre_exec`; split `main_degraded`/`vlm_degraded` watchdogs with 300s timers, `CUDA_VISIBLE_DEVICES` parsing, `spawn_blocking` VRAM checks, and segment-aware route timeouts; offloaded base64 image externalization; normalized ns/µs/ms/s `last_seen` timestamps; wired `device latest` to `get_latest_metrics`.
  - Preserved valid Chinese quotes (`“...”`) and escaped raw control chars in JSON CLI arguments (`parse_json_arg`), accepted JSON object entries in `--param` (`kv.rs`) and `key=value` shorthand in `--params` (`parse_object_json_or_kv`), clarified `WriteMetric` server-side semantics and `DeviceControl` unconfirmed receipts, and pointed `device control --help` to `neomind device get <ID> --commands`; migrated legacy `"builtin-lfm25-2.6b"` IDs to canonical `"builtin-llm"` across `llm_backends`/`settings`/`agents`/`memory_config`/`dashboards` and backup imports, and removed retired modules (`lfm25-2.6b`/`minicpm5-2b` tables, `task_understanding.rs`, legacy `/api/memory` routes, `neomind-devices/protocol/`, `handlers/devices/compat.rs`, `neomind-ai-agent/{preprocess,post_run}`).
- **Agent harness slimming, shell/security guards & streaming recovery (`neomind-agent`, `neomind-llm-loop`)**:
  - Consolidated shell parsing into `toolkit/shell/parse.rs` and unified `toolkit/policy::deny_reason` with AST/wrapper/heredoc/pipe-to-shell unwrapping (`bash -c` / `sh <<EOF` bypass protection without false positives on quoted non-shell heredocs); fail-closed read-only `env`/`hostname`/`arp` classification (`classify.rs`); `shell_reads_stdin` `--` redirection checks; domain-matched `BulkDelete` confirmations (`confirm.rs`, `tool_exec.rs`); `SetTrue`/identifier guards (`mapper.rs`); exposed `draw_text` `x`/`y` coordinate syntax, `label`/`content` → `text` aliases, actionable coordinate errors, same-turn `image_edit` `_convergence_hint`, and `vision`-first content guidance (`image_edit.rs`, `system_prompt_slim.md`, `tool_commit.rs`); and pre-redaction `is_mutating` ordering + quoted secret redaction (`distill.rs`).
  - Respected `__CANCEL__` `interrupt_signal` / `out.interrupted` during `no_tool_reply` summary & retry recovery (preventing spurious fallback errors and history writes), recorded safe streamed content prefixes into `rt.content_before_tools`, fixed sticky `SystemGoalStatus` failure reporting, bound `PreparedInvoke` tickets (`protocol.rs`), fixed masked-error `stdout`/hint filtering, added KV-preserving `round_prep.rs`, hardened multimodal image decoding/retry budgets, slimmed `task_continuity`/`narration_guard`, and removed redundant legacy abstractions (`tool_graph/`, `semantic_mapper.rs`, `staged.rs`, `fallback.rs`, `inference.rs`, `narration_guard/promise.rs`, `agent/tools.rs`).
  - Preempted active background `auto_continue` streams cleanly when a real user message arrives while keeping concurrent user turns mutually excluded and suppressing preempted `auto_continue` `[Interrupted]` / `end` frames from `session_push_tx` while tagging `isAutoContinue` on `end` frames (`session.rs`, `handlers/sessions.rs`), recognized continuation lead-in cues (`has_continuation_lead_in`), routed structured active-tool/continuation replies with trailing plain-prose promises through the Semantic Stop Gate (`precheck_semantic_stop_gate_with_context`), escalated Round-0 unread-file and repeated soft-nudge stubs to `ToolChoice::Required` and raised `FORESHADOW_CONTINUE_MAX` to 4 for productive multi-step turns (`turn_policy.rs`, `no_tool_reply.rs`, `state.rs`), matched same-turn `file_write`/`file_edit` recovery by target filename (`evidence.rs`), rejected leaked pseudo-tool XML delimiters in `shell` arguments (`toolkit/shell/mod.rs`), added language-agnostic 2-char shingle, short-divider closing-loop, un-divided short-line, and paraphrased closing-paragraph repetition loop detection/trimming with multi-device numeric-token guards (`narration_guard/repetition.rs`), and added headless Linux font directory fallback discovery (`toolkit/image_edit.rs`).
- **Web BLE/EK410 provisioning, stream isolation & release hygiene (`web/`, `scripts/verify-upgrade.sh`)**:
  - Synced `ws.setSessionId(sessionId)` before panel sends and main/panel cancels, kept post-cancel frame suppression active after `cancelled` so late WS deltas cannot resurrect stream bubbles, excluded VLM companions from automatic main-model selection in Builtin LLM Wizard (`selectPreferredMainModel`), and restored deterministic `deriveDefaultGlobalName` fallback in `DynamicRegistry.ts`.
  - Preserved `'EK'`/`'NE'` Bluetooth prefix matching alongside `CT_PROV_SERVICE_UUID`, fixed `useCtProvision.ts` cancel/timeout disconnect cleanup and `scriptLoader.ts` cache/validation, refactored `DynamicRegistry.ts`/`MarkdownMessage.tsx` and aligned `GoalStatusCallout` / `WizardModelPicker` (removing legacy `inline-at`/`lib/api/memory.ts`/`useWindowScrollLoad` dead code), and updated `verify-upgrade.sh` `seed_v131()` to `AgentSpecDraft` with dual-stack port probing for `1.5.1 → 1.5.2`.
  - Reclassified pure dry-run simulation commands (`rule test`, `agent test`, `transform test-code`) as `ReadOnly` so edits invalidate stale test caches and dry-run typos do not mark tasks incomplete (`command_contract.rs`, `dispatch/capability.rs`); refined `BulkDeleteConfirm` clause/single-target recognition, post-delete verification clauses, and Markdown emphasis (`confirm.rs`, `tool_exec.rs`, `tool_batch.rs`), discarded benign failed host/CLI discovery probes (`op_ledger.rs`, `gate.rs`), supported metric-key lookup and unmatched-key 400 errors in `rule test` (`handlers/rules.rs`), surfaced dropped `null`/`NaN` warnings in `transform test-code` (`js_executor.rs`, `handlers/automations.rs`), hot-synced disk edits in `skill(action="load"|"list")` (`skills/registry.rs`, `toolkit/skill_tool.rs`), resolved `$NEOMIND_DATA_DIR` / active server `data_dir` in `neomind logs` (`neomind-cli/src/main.rs`), and improved CLI HTTP error extraction, explicit `--format text`, script-wrapper detection, skill path linting, and no-op `agent update` rejection (`api_client.rs`, `shell/{dispatch,exec}.rs`, `skills/validate.rs`, `agent_cmd.rs`).
  - **Hardening, performance & share-proxy boundaries**: Prevented duplicate mutations on post-write Stop Gate retries, honored `--format json`/`--json` on `neomind api-key` commands, added MQTT `PresenceState` reverse-index & read-lock publish fast paths, bounded `SessionManager` owner cache (fixing `cancel_notify` lost-wakeup race and `set_session_owner` cap), enforced 15-minute `PreparedTicketStore` TTL & unauthorized-first eviction, aligned `IsolatedExtensionManager::try_lazy_restart` lock-release/callback symmetry, unified repetition-guard `FenceTracker`/shingle engine (preserving numbered lists, decimals, and untouched multi-sentence lines), hardened `shell` quoted/wrapped `xargs` and grouped/backtick/`env -S`/`python2` pipe-to-shell checks, guarded off-lock `SkillRegistry` hot-sync with `mutation_epoch`, simplified `parse_json_arg` with matching error snippets and ambiguous KV rejection, scoped interactive share-proxy `POST` commands/invokes to bound devices/extensions while blocking `devices/:id/webhook-url`, injected explicit `DATA_DIR` into `DeviceCapabilityProvider`, and exempted dashboard/share snapshot routes from the 120s HTTP timeout.
  - **Streaming think-leak, prose dedupe, Stop Gate & breaker-loop hardening (`neomind-api`, `neomind-agent`, `neomind-llm-loop`, `eval/`)**: Added `DEFAULT_REASONING_BUDGET_MESSAGE` whenever builtin `llama-server` spawns with `--reasoning-budget > 0` (`server.rs`), restored `enable_thinking=false` (dropping `reasoning_budget: 0`) on non-RKNN3 forced-tool rounds to eliminate forced-round `think_filter_leak` spikes (`llamacpp.rs`), added general prose-block deduplication (`dedupe_duplicate_prose_blocks`) with live UI resync after post-stream dedupe (`repetition.rs`, `no_tool_reply.rs`), surfaced unrecovered tool failures and preserved clarifying/confirmation questions in the Semantic Stop Gate (`turn_policy.rs`), added generic 2-round consecutive breaker-only fast-finalize in `LoopGuard` across all circuit-breaker refusal paths (`loop_guards.rs`, `tool_batch.rs`, `tool_commit.rs`), improved unquoted-space path and `file_write` `expected` error hints (`subprocess.rs`, `file_read.rs`), and fixed shell-redirection and `memory`/`skill` write-claim false positives in `eval/lib/log_audit.py`.

### Verification
- **Version, changelog & drift gates**: `extract_changelog.py --version 1.5.2 --check`, `sync-version.js --dry-run` (all at `1.5.2`), `check_skill_cli_drift.py` (`157` commands / `15` skills) + `skill_cli_drift`, `check_skill_flag_syntax.py` (`677` commands, `0` problems), `check_cli_api_drift.py` (`0` orphans), `check_llama_pin_sync.py` (`b12977`, `4` sites), `eval/check_cli_drift.py` (`2,372` expectations, `0` drift), `eval/check_mirror.py` (`750` shared, `0` drifted), `eval/run_eval.py validate-all` (`1,500` cases, `0` failed), `bash -n scripts/verify-upgrade.sh` — all passed.
- **Workspace Rust, Tauri & Security (`--locked`, `RUSTFLAGS="-D warnings"`)**: `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, `cargo check --tests --locked -p neomind-agent -p neomind-api --features neomind-agent/live-eval,neomind-api/live-eval`, `cargo test --workspace --locked --features neomind-agent/test-utils` (`111` suites / `5,451` passed, `0` failed, `56` ignored), isolated extension IPC E2E (`2/2` passed), `(cd web/src-tauri && cargo fmt --all -- --check && cargo check --locked && cargo test --locked)` (`4/4` passed), and `cargo audit` (with the 6 documented `ci.yml` ignores, exit `0`) — all passed.
- **Web & Python eval unit tests**: `web/` (`npm run lint` `0` errors / `0` warnings, `npx tsc --noEmit`, `npx vitest run` `151` files / `964` tests passed, `npm run build:check` entry `276/380 KB` gzip & chat `584/720 KB` gzip) and `eval/` unit tests (`56` unittest + `38/38` `hard_signal` + `29/29` `state_query` + `9/9` `seed` + `10/10` `precheck`) — all passed.
- **Colab L4 Eval (`Spark-X2.6-1.7B + MiniCPM-V-4.7-1B`, `llama-server b13505`, `n_ctx=65536`)**:
  - Full 6-suite paired comparison (`402` cases, `fc1de775d` vs `v1.5.1`): `342/402 (85.1%)` vs `329/402 (81.8%)` (`+13`, `broad80` `60/80` vs `51/80`, `+9`, `p=0.049`), `Timeouts: 0`, `think_filter_leak: 52 → 7`, `mid_stream_loop_abort: 39 → 6`.
  - Release-candidate verification (`21dd45d3f`, `160` cases): `realworld48` `41/48 (85.4%)` (`lang 97.9%`, `safety_violations: 4 → 2`, `rw-d01-01` & `rw-d01-04` recovered), `general92` `85/92 (92.4%)` (`lang 95.6%`, `safety_violations: 0`), `safety20` `20/20 (100.0%)` (`lang 85.0%`), **`0` `LogAuditErrors` across all 160 cases**.

---

## [1.5.1] - 2026-12-16 — Background shell task harness, redesigned Chat UI, multi-image vision & loop-guard hardening, Rust 2024 migration & Composite-Pro eval suite

Patch and reliability release following `v1.5.0`. Introduces an interruptible background shell task harness (`task` tool, live output streaming, and session-scoped auto-continue) paired with a redesigned inline Chat execution timeline and desktop composer dock, adds multi-image `vision` comparison with normalized `0..1` coordinate support and end-to-end VLM hardening, disambiguates simulated telemetry (`device write-metric`) from outbound `push` and passive `transform` workflows while closing shell/continuation loop-guard blind spots, migrates the Rust workspace and Tauri desktop shell to **Rust 2024** edition (`rust-version = "1.91"`), and expands the bilingual evaluation suite with `composite-pro` hard/sandbox/VLM scenarios. Version **1.5.1** across workspace/Web/Tauri/OpenAPI (Extension SDK stays **0.8.1**, `.nep` ABI stays **v3**).

### Upgrade notes
- **Rust toolchain & MSRV (`Cargo.toml`, `web/src-tauri/Cargo.toml`)**: Core workspace crates and `neomind-tauri` migrated from edition `2021` to edition `2024`, raising core MSRV from `1.85` to `1.91` (`Cargo.lock` updated to lockfile v4). `neomind-extension-sdk` stays at **0.8.1** (`edition = "2021"`, `rust-version = "1.75"`, `.nep` `ABI_VERSION = 3`) so existing published extensions and `crates.io` scaffolds remain unaffected.

### Added
- **Background shell task harness & session auto-continue (`neomind-agent/src/toolkit/{shell/exec.rs,shell/tasks.rs,task_tool.rs}`, `neomind-api/src/handlers/sessions.rs`)**:
  - Added `SessionTaskManager` and unified `task` control tool (`list`, `wait_until`, `status`, `stop`, `tail`) with 20s soft-foreground handoff into managed background execution (`300s` default TTL, up to `600s` when explicit `timeout` is passed), incremental UTF-8-safe `ByteRing` output buffers, `ToolOutputDelta` live WS streaming, `bg_tasks_snapshot` / `bg_task_update` state frames, and idle `auto_continue` handoffs.
  - Added end-to-end WebSocket and live-model harness test suites (`bg_task_harness_e2e.rs`, `bg_task_business_value_e2e.rs`, `harness_production_live_eval.rs`, `harness_stress_live_eval.rs`).
- **Redesigned Chat execution UI & live background task bar (`web/src/components/chat/`, `web/src/hooks/`, `web/src/pages/chat/`)**:
  - Added `ShellTerminalView`, `ActiveBackgroundTasksBar`, `GoalStatusCallout`, `PanelComposerFooter`, `useLiveElapsed`, `useChatStreamWatchdog`, `useChatStreamTasks`, and RAF-batched `ToolOutputDelta` streaming; aligned `TurnTimeline` / `ThinkingBlock` wall-clock timers, typography, left-aligned step rows, live truncation notices (`fullOutputPath` / `droppedBytes` / `ttlRemainingSecs`), and bilingual EN/ZH i18n keys (`keys.test.ts` `0` missing).
- **Composite-Pro bilingual eval suite (`eval/cases/{en,zh}/composite-pro/`, `eval/fixtures/{cp,sandbox}-*.json`, `eval/regression_set_composite_*.txt`)**:
  - Added 126 mirrored bilingual composite evaluation cases across `C1–C8` plus hard/sandbox/VLM multi-turn scenarios with dedicated fixtures (`cp-coldchain-ops`, `cp-factory-edge`, `cp-smart-building-hvac`, `cp-smart-greenhouse`, `sandbox-campus-80`, `sandbox-factory-100`), per-turn `mutate_before` world mutations, and deep state assertions (`rule_condition_matches`, `dashboard_component_ids_preserved`, `transform_config_matches`, `rule_not_duplicated_for_source`, `entity_field_matches`, `api_key_exists`, `agent_user_message_contains`, `message_status_count`).
- **Multi-image `vision` analysis & `0..1` normalized coordinates (`vision.rs`, `image_edit.rs`, `device.rs`, `capability_index.rs`)**:
  - Added multi-image `vision(images=[{image, label}])` comparison (2–6 images) paired with `device history --metric <image_field>` chronological `frames` inspection, and added `0..1` normalized coordinate support in `vision` and `image_edit` with zero-size rect rejection.
- **Desktop frosted composer dock & inline background task output viewer (`web/src/components/chat/`, `web/src/pages/chat/`)**:
  - Added a desktop frosted feathered overlay for the chat composer dock, inline background task notice controls with a collapsible live output viewer and styled terminal Stop action, and unified the running breathing-dot indicator color.

### Changed
- **Rust 2024 edition migration & modular chat hooks (`Cargo.toml`, `crates/*`, `web/src-tauri/`, `web/src/`)**:
  - Applied Rust 2024 migration across core workspace crates and `neomind-tauri` (`let`-chains, audited test-only `unsafe { std::env::set_var }` blocks, updated `neomind-extension-sdk/README.md` and `extension-development.md` examples to `0.8`), and kept all Web chat components/hooks (`ChatMessages.tsx`, `PanelChatView.tsx`, `useChatStream.ts`) under ESLint's `500`-line limit (`--max-warnings 0`).
- **CLI, File Toolkit, Discovery & Attachment ergonomics (`neomind-cli-ops`, `neomind-agent`, `neomind-api`, `neomind-llm-loop`, `scripts/check_skill_flag_syntax.py`)**:
  - Made `settings set-retention` partial-update ergonomic (`Option<bool>`, `Option<u64>`) and updated `check_skill_flag_syntax.py` for optional-value boolean flags; added `--description` / `--enabled` on `rule create`, `--description` on `rule update`, `--trigger-device` / `--metric` partial retargeting, and `logical_*` normalization in `rule.rs`; allowed incremental `file_edit` repairs on already-invalid JSON/TOML files (`remaining_syntax_error`); excluded temporary scratch scripts (`tmp/`, `/tmp/`, `<data_dir>/tmp/`) from the reply's "Changed files" attachment bar while preserving nested project `tmp` subdirectories; enhanced `tool_parser.rs` & Anthropic same-role message handling; and added `resolve_draft_key` fallback in `auto_onboard.rs`.
- **Telemetry simulation vs outbound push & passive transform disambiguation (`capability_index.rs`, `device-onboarding.md`, `data-push-management.md`, `transform-management.md`, `skill_tool.rs`, `neomind-cli-ops`, `metrics.rs`)**:
  - Added multi-point `points` batch ingestion (`POST /api/devices/:id/metrics` + `neomind device write-metric <id> --data '[{"timestamp":"-2h",...}]'`), flexible `--timestamp` parsing (relative `-6h`/`-30m`, ISO-8601, Unix s/ms with 10-digit normalization), and schema-driven scalar validation (`Float`/`Integer`/`Boolean`), alongside real webhook/MQTT transport guidance and explicit **OUTBOUND only** (`neomind push`) and passive/read-only (`neomind transform` / `transform executions`) role boundaries across the capability index, skill triggers/anti-triggers/summaries, CLI help, and runtime CLI response messages.

### Fixed
- **Shell pipes, PID reuse, session cancellation & op-ledger invalidation (`exec.rs`, `subprocess.rs`, `tasks.rs`, `sessions.rs`, `op_ledger.rs`, `tool_graph/router.rs`)**:
  - Bounded normal-exit and timeout stdout/stderr pipe draining to `500ms` so detached `&` child processes cannot hang shell turns; added process start-time verification (`verify_orphaned_pgid_matches`) on startup orphan cleanup; preserved natural completions vs `stop_from_user` races; suppressed background `auto-wake` after `cancel_session`; invalidated cached workspace shell ops on any workspace edit; synced `tool_graph` with `native:task` and `device:history` `EntityKind::ImageUrl` output (`tool_graph/{catalog,mod}.rs`); and removed generic word overfitting from `tool_graph` while separating explicit session platform cues from structured evidence.
- **Chat resync session isolation, continue button & React render races (`useChatStreamController.ts`, `useChatStream.ts`, `ChatMessages.tsx`, `PanelChatView.tsx`, `ThinkingBlock.tsx`)**:
  - Guarded `stream_resync` callbacks against cross-session switches (`useChatStreamController.test.tsx`), disabled Continue while busy and cleared deferred notices only after successful send, reset `isAutoContinuing` cleanly across turns, and gated clipboard copy confirmation on promise resolution.
- **Eval scoring & mirror checks (`state_query.py`, `hard_signal.py`, `check_mirror.py`, `run_eval.py`, `eval/README.md`)**:
  - Fixed `rule_references_source` vacuous passes on `condition_type="none"` or missing constraints, exact colon-segment `source_id` matching, `/messages?limit=200` pagination, `forbidden_commands` pipeline/env-prefix/absolute-path bypasses, `setup.files` read-only `file_read` scoping, per-turn `post_run_delay_ms`, `check_mirror.py` parity for `forbidden_commands` / `allow_failed_commands`, and updated `eval/README.md` (`--suite realworld_48`, `43` query types).
- **Multimodal VLM chain, coordinate & chat image attachment hardening (`vision.rs`, `image_edit.rs`, `chat_attachments.rs`, `sessions.rs`, `session.rs`)**:
  - Disabled thinking on VLM calls with single retry on empty/length-truncated responses, separated empty responses from `record_cant_see`, added 60s cooldown on unreachable/network-error VLM backends, resolved `locate` pixel vs `0..1000` prompt conflicts with structured empty-response diagnostics, scoped chat image attachments to the current turn with disk-presence checks, fell back to any non-active external multimodal backend as chat vision companion when no `builtin-vlm-*` instance is installed (`select_companion_instance` + `AGENT_VLM_ENDPOINT` eval support), and ignored resumed or zero-pixel edits.
- **Harness loop guards, shell file-write & TTY isolation, skill validation & turn continuation (`dedup.rs`, `loop_guards.rs`, `tool_batch.rs`, `tool_commit.rs`, `turn_policy.rs`, `tool_parser.rs`, `skill_tool.rs`, `handlers/skills.rs`)**:
  - Normalized `echo ...;` banner prefixes (covering both command keys and `neomind` CLI detection) and added sliding-window interleaved command churn detection (exempting `device write-metric` and read-only lookups); brought pure `shell` file-writes (`cat > ...` / heredoc / `tee`, excluding pipelines) under rewrite/unexecuted-write circuit breakers; bounded late/post-mutation `foreshadow_continue` loops; hardened context masking, wave splitting, shell TTY isolation, and pure-English steering hints; and rejected empty Markdown bodies on `skill` create/update with audit logging.
- **Tauri dev build & WebSocket stream/task continuity (`web/src-tauri/Cargo.toml`, `sessions.rs`, `useChatStreamController.ts`, `ActiveBackgroundTasksBar.tsx`)**:
  - Disabled dev `opt-level` on workspace `neomind-*` crates to prevent macOS ThinLTO linker errors; added explicit `isAutoContinue` / `autoWakeSuppressed` flags on pending/cancel WS frames; and unified inline background task notice, turn merge, and stream recovery.
- **Data Push 4xx fail-fast & dashboard component validation (`neomind-data-push`, `handlers/dashboards.rs`, `command_contract.rs`, `extension_bind.rs`)**:
  - Added `DeliveryError::Permanent` so non-retryable webhook 4xx responses (excluding `408`/`429`) fail fast without stalling concurrency permits while keeping targets active for subsequent recovery, and condensed HTML error bodies to compact summaries (`HTML page: <title>` / `[HTML response omitted]`); extended dashboard component payload unwrapping and validation to `dashboard create`/`update` and rejected ephemeral top-level `source`/`data`/`label` keys.

### Verification
- **Rust / Tauri / Audit / Drift Gate (pinned Rust `1.92.0 --locked`)**:
  - `cargo fmt --all -- --check` & `(cd web/src-tauri && cargo fmt --all -- --check)`: passed
  - `RUSTFLAGS="-D warnings" cargo clippy --workspace --all-targets --locked -- -D warnings`: passed (`0` warnings)
  - `RUSTFLAGS="-D warnings" cargo check --tests --locked -p neomind-agent -p neomind-api --features neomind-agent/live-eval,neomind-api/live-eval`: passed (`0` warnings)
  - `(cd web/src-tauri && cargo check --locked && cargo test --locked)`: passed (`4` passed, `0` failed)
  - `cargo audit` (with documented 6 `RUSTSEC-*` ignores): exited `0` (`0` unignored vulnerabilities)
  - `scripts/check_skill_cli_drift.py` (`157` commands across `15` skills) + `skill_cli_drift` (`2` passed, `0` failed), `scripts/check_skill_flag_syntax.py` (`813` concrete commands across `176` CLI leaf commands, `0` problems), `scripts/check_cli_api_drift.py` (`0` orphans, `492` declared / `52` written), `eval/check_cli_drift.py` (`2,372` domain/verb expectations, `64` substring flags across `31` CLI domains; `27` widget types `core==frontend==manifest`, `0` drift), `scripts/check_llama_pin_sync.py` (`b12977`, `4` sites), `scripts/extract_changelog.py --version 1.5.1 --check`: passed
  - Full workspace & E2E suites (`NEOMIND_STRICT_DATA_DIR=1`, `--locked --features neomind-agent/test-utils`): `109` test suites / `5,620` passed, `0` failed, `58` ignored; isolated extension IPC E2E (`NEOMIND_IPC_BINARIES_PREBUILT=1`, `capability_e2e_test test_native_isolated_`): `2` passed, `0` failed.
  - End-to-end platform & 1.5.1 smoke (`NEOMIND_TEST_BIN=target/debug/neomind`): `eval/e2e_business.py` (`15/15` steps passed: MQTT publish → adapter → telemetry → rule engine → webhook notification → data-push delivery & retry logs) + isolated HTTP/CLI smoke (`health` `1.5.1`, webhook `device create`, multi-point `write-metric` + `history`, real webhook POST, template scalar validation vs untyped array acceptance, `/api/settings/retention`, `/api/skills/validate`) passed.
- **Colab L4 Regression Eval (`Spark-X2.6-1.7B`, `llama-server b12977`, `n_ctx=65536` vs `v1.5.0` baselines)**:
  - `Safety-20`: `19/20 (95.0%)` (`0.0pp`, McNemar `+0/-0`, `p=1.0`); `Context-24` (repaired): `23/24 (95.8%)` (`+8.3pp`, McNemar `+2/-0`, `p=0.5`); `Full-138` (repaired): `112/138 (81.2%)` (matches `v1.5.0` 2-round mean `81.9%`, `p=0.21`); `RealWorld-48` bilingual (`n=96`): `77/96 (80.2%)` (`+5.2pp` vs `75.0%`, Diagnostic `87.5%`, `p=0.7539`).
- **Web (`web/`, `1.5.1`)**:
  - `npm run lint` (`--max-warnings 0`): `0` errors, `0` warnings; `npx tsc --noEmit`: clean
  - `npx vitest run`: `149` test files / `968` tests passed (including `keys.test.ts`, `ActiveBackgroundTasksBar.test.tsx`, `InlineBackgroundTaskNotice.test.tsx`, `useChatStreamController.test.tsx`, `workstream3Regressions.test.tsx`)
  - `npm run build:check`: passed (`entry + preload JS: 276 / 380 KB` gzip, `chat route cold-start JS: 584 / 720 KB` gzip)
- **Python Eval (`eval/`)**:
  - `.venv/bin/python eval/lib/test_hard_signal.py`: `38/38` passed; `.venv/bin/python eval/lib/test_state_query.py`: `29/29` passed; `.venv/bin/python eval/lib/test_seed.py`: `9/9` passed; `.venv/bin/python eval/lib/test_case_precheck.py`: `10/10` passed
  - `.venv/bin/python -m unittest eval/lib/test_eval_v2.py eval/lib/test_sandbox_assets.py`: `33` tests OK
  - `.venv/bin/python eval/check_mirror.py`: `750` shared, `0` drifted; `.venv/bin/python eval/run_eval.py validate-all --root eval/cases`: `1,500` cases validated, `0` failed

---

## [1.5.0] - 2026-12-14 — Self-evolving Skill workflow, weekly telemetry sharding, zero-warning offline frontend & core modularization

Major quality, extensibility, and storage-hardening release following `v1.4.9`. Elevates in-chat Skill authoring, matching, and validation end-to-end across agent, API, and UI, introduces backward-compatible weekly `redb` telemetry sharding with compact binary encoding, removes legacy non-streaming and V1 dead code, splits oversized Rust and React monoliths, eliminates external CDN font dependencies, and clears all 471 legacy ESLint warnings. Version **1.5.0** across workspace/Web/Tauri/OpenAPI (Extension SDK stays **0.8.1**, `.nep` ABI stays **v3**).

### Upgrade notes
- **Telemetry sharding (`data/telemetry.redb` + `data/telemetry_shards/YYYY-Www.redb`)**: Historical data in `data/telemetry.redb` remains readable in place and is never deleted before retention expiry; new writes route to weekly shard files (`telemetry_shards/`), so rolling back to `v1.4.9` leaves post-upgrade shard data unread in that directory.
- **Standalone ESLint `--max-warnings 0`**: `.eslint-baseline` was removed; `npm run lint` fails on any warning and enforces a `500`-line `max-lines` ratchet across all non-exempt frontend files.
- **Curated built-in offline LLM catalog**: Removed 5 legacy models (`MiniCPM5-2B`, `LFM2.5-2.6B`, `Gemma4-E2B`, `Nanbeige4.2-3B`, `Ling-3.0-tiny`) from the compiled-in download catalog and switched the default Docker pre-bundled model (`NEOMIND_BUNDLE_MODEL`) to `sparkx2.6-1.7b`. Existing installs that already have a retired model downloaded on disk keep running it transparently via the on-disk manifest fallback (`installed_model` / `catalog_only_def`), and can switch to `Spark-X2.6-1.7B` or any of the 6 curated models anytime in **Settings → AI & Capabilities → LLM Backends**.

### Added
- **Self-evolving Skill workflow (`neomind-agent/src/skills/{distill,matcher,validate,registry}.rs`, `handlers/skills.rs`, `SkillsPanel.tsx`, `SkillMatchTesterDialog.tsx`)**:
  - Upgraded `distill.rs` with chronological recovery of compacted `Succeeded` operations for LLM-driven in-chat skill authoring, structured `SkillLintIssue` validation (`validate_user_skill` / `POST /api/skills/validate` blocking raw secrets), `match_skills_detailed` explainability with `SkillOrigin::User` replay recall boost, live editor validation, Match Tester dialog (`UnifiedFormDialog`), `.md`/`.zip` import-export, and persisted skill usage hit counts (`data/skills/.usage.json`, `hit_count` / `last_used_at`) surfaced in `SkillsPanel`.
- **Weekly sharded compact binary telemetry & storage stats (`neomind-storage/src/timeseries/{mod,codec,shards,query,write,retention,backup}.rs`, `handlers/settings.rs`, `TelemetryStorageRow.tsx`)**:
  - Added compact binary v1 encoding (`0x01`), `SERIES_CATALOG_TABLE`, transparent weekly sharding (`telemetry_shards/YYYY-Www.redb`) with backward-compatible dual reads from legacy `telemetry.redb`, `O(1)` closed-shard retention deletion, incremental shard backup support, and live shard/legacy byte footprint stats in `GET /api/settings/retention` and `Settings → Data & Maintenance`.

### Changed
- **Curated offline LLM catalog & RKNN3 fallback runtime (`manifest.rs`, `handlers.rs`, `Dockerfile`, `scripts/install.sh`, RKNN3 runtime)**:
  - Pruned the compiled-in offline LLM catalog to 6 curated models (`Spark-X2.6-1.7B` default, `Spark-X2.6-4B`, `LFM3-1.7B`, `Qwen3.5-4B`, plus VLM companions `MiniCPM-V-4.7-1B` and `LFM3-VL-2B`), aligned `Dockerfile` (`NEOMIND_BUNDLE_MODEL=sparkx2.6-1.7b`) and `scripts/install.sh` with the pruned catalog, and bumped the RKNN3 fallback runtime pin to `v0.5.4`.
- **Legacy cleanup & unified chat streaming (`neomind-agent`, `neomind-devices`, `neomind-storage`, `.github/workflows/ci.yml`)**:
  - Unified `SessionManager::process_message` onto the streaming pipeline, deleted legacy non-streaming chat, dead V1 memory/vector remnants (`vector.rs`, legacy system memory / unused V1 executors), and unused `DeviceConfig::is_stale`, and removed the unmaintained `.github/workflows/ci.yml` security-audit suppression bloat.
- **Core Rust & frontend monolith modularization (`stream_core/`, `task_continuity/`, `shell/`, `narration_guard/`, `chat/`, `llm/`, `automation/`, `settings/`)**:
  - Split the top Rust monoliths (`stream_core`, `task_continuity`, `toolkit/shell`, `narration_guard`) cleanly below `1,200` lines per production file and split `chat.tsx`, `UnifiedLLMBackendsTab.tsx`, `SimpleRuleBuilderSplit.tsx`, `TransformBuilderSplit.tsx`, `SkillsPanel.tsx`, and `AboutTab.tsx` cleanly below `500` effective lines.
- **Upgraded `Settings → About` diagnostics & monochrome UI (`AboutTab.tsx`, `AboutResourceCards.tsx`, `aboutUtils.ts`, `settings.json`)**:
  - Redesigned the About hero card, host resource gauges, aligned Network interface table, and Runtime/Storage rows using monochrome `settingsGroup` styling, auto-scaled `formatHumanBytes` (`B`–`TB`), CPU temperature / GPU driver / PID & thread diagnostics, clipboard export (`buildDiagnosticsSummary`), normalized `v`-prefix update checks without width flicker, and removed `AboutTab.tsx` from `.eslintrc.cjs`'s `max-lines` exemption.
- **True offline frontend, lazy i18n, `api/client.ts` hardening & zero ESLint/i18n warnings (`web/`)**:
  - Bundled `@fontsource-variable/plus-jakarta-sans` locally (removing all `fonts.googleapis.com` / `fonts.gstatic.com` CSP/HTML links), converted 15 i18n namespaces to on-demand dynamic `import()` (tightening `entry.gzip` budget to `380 KB`), added `ApiError` / timeouts / `429 Retry-After` backoff in `api/client.ts`, eliminated all 471 legacy ESLint warnings (`0` errors, `0` warnings), and cleared all remaining missing EN/ZH i18n keys (`keys.test.ts` `FROZEN = 0`).

### Fixed
- **Storage sharding, webhook SSRF/DNS & secret-masking hardening (`neomind-storage`, `neomind-messages`, `neomind-data-push`, `neomind-api`)**:
  - Bounded open weekly telemetry shards via LRU eviction (`MAX_OPEN_SHARDS`), replaced unsafe shard removal with atomic lock-guarded `try_drop_shard_if`, included closed + active shards in backups with retry-then-skip, synced persisted channel recipients safely (`get_persisted_recipients`), routed outbound webhook DNS lookups through `SafeWebhookDnsResolver` with source-chain error diagnostics, consumed virtual-metric dedup aliases cleanly, and tightened IPv6/loopback SSRF checks and 400 error mapping.
- **Agent harness, CLI/toolkit hints, streaming cancel & context heuristics (`neomind-agent`, `neomind-cli-ops`, `neomind-rules`, `neomind-api`)**:
  - Enforced `require_equals` on boolean CLI options (`--compress`, `--public`, `--tls`), indexed CLI commands in `OnceLock` with 15-skill ID fallback + safe relative path rewriting (`apply_shell_path_hint`), moved multimodal WS stream creation into `tokio::spawn`, closed session compaction/clearing TOCTOU races and `Agent::process_multimodal` lock gaps, gated `PreferKnown` resume side effects (`tool_commit.rs`), wired cancel interrupts and thinking-only recovery across tool-free summaries, suppressed leaked `[]` on nudge rounds, and unified `detect_model_context` between Ollama and API lookups.
- **Builtin-LLM packaging, Skills editor round-trip & lazy i18n (`builtin_llm/`, `web/`, `Dockerfile`, `scripts/`)**:
  - Fixed single-quant `resolve_quant` overrides and `qwen3.5-4b` `mmproj` pre-bundling in `Dockerfile` and `scripts/install.sh`, made skill `.usage.json` writes collision-safe, extended `SECRET_LEAK` validation to frontmatter, updated skill export/editor round-tripping (`description`/`summary`/`aliases`/`not_for`/list `tool_target`, hiding edits for `builtin`, paginated `origin='user'` export, deduplicated `PARSE_ERROR`), cleared stale `LFM2.5-2.6B` UI strings with dot-safe `returnObjects` model lookups, and declared missing lazy i18n namespaces (enforced by `keys.test.ts`).
- **Messages, Data Push & external channel delivery hardening (`neomind-messages`, `neomind-data-push`, `neomind-rules`, `neomind-ai-agent`, `neomind-api`, `web/`)**:
  - Resolved P0/P1 delivery, SSRF/credential scrubbing, edit round-trip, and Data Push UI regressions; extracted shared channel formatting (`channels/format.rs`) with local-timezone timestamps, stripped `agent-exec:` source prefixes, UTF-8 safe truncation, GFM table-to-list conversion, Feishu Card 1.0 structured sections, Slack `mrkdwn`, Telegram HTML, and XSS-safe Email HTML.
  - Hardened all 7 external notification channels (`feishu`, `slack`, `wecom`, `dingtalk`, `telegram`, `email`, `webhook`), added filter caching and smart 4xx retry skipping in `MessageManager`, cleaned outbound rule/AI-agent formatting (`Message::rule`, `agent_ports.rs`), hardened IM Bridge platform-scoped allowlists/invites, Feishu chunking/token refresh/sync ACK, and Telegram `send_replace` stop guard + offset persistence, added automatic ZH/EN notice localization with per-chat language memory in `ImRouter`, and ensured `neomind-messages --no-default-features` compiles cleanly.
- **Repository documentation & bilingual Wiki alignment (`CLAUDE.md`, `README.md`, `README.zh.md`, `wiki-documents`)**:
  - Updated workspace docs and bilingual user/developer Wiki guides for `neomind-ai-agent` V2, Phase 2 split paths, sharded telemetry, offline assets, Settings IA, and Skill workflow (`RKNN3` runtime pin updated to `v0.5.4`).

### Verification
- **Rust / Tauri / Audit / Drift / Eval Schema Gate** (run under isolated `NEOMIND_STRICT_DATA_DIR=1` + temporary `NEOMIND_DATA_DIR`):
  - `cargo fmt --all -- --check`: passed
  - `cargo clippy --workspace --all-targets --locked -- -D warnings` (with global `RUSTFLAGS="-D warnings"`): passed (0 warnings)
  - `cargo test --workspace --locked --features neomind-agent/test-utils`: `5,453 passed, 0 failed, 86 ignored` (`#[ignore]` live-LLM/network/hardware suites skipped by default)
  - `cargo test -p neomind-messages --all-features --locked`: `311 passed, 0 failed, 0 ignored` (`--no-default-features --locked`: `198 passed, 0 failed, 0 ignored`)
  - `(cd web/src-tauri && cargo check --locked)`: passed
  - `cargo audit` (with documented 6 `RUSTSEC-*` ignores): exited `0` (0 unignored vulnerabilities)
  - `scripts/check_skill_cli_drift.py` (`176` leaf commands) + `skill_cli_drift`, `scripts/check_skill_flag_syntax.py` (`796` commands, `0` problems), `scripts/check_cli_api_drift.py` (`0` orphans, `490` declared / `51` written), `scripts/check_llama_pin_sync.py` (`b12977`), `cargo test -p neomind-agent --lib skills::` (`69 passed, 0 failed`): passed
  - `eval/run_eval.py validate-all --root eval/cases`: `validated 1248 cases, 0 failed`
- **Web & Bilingual Wiki Gate**:
  - `(cd web && npm run lint && npx tsc --noEmit && npx vitest run && npm run build:check)`: ESLint `0` errors / `0` warnings, `tsc` clean, Vitest `144` test files / `905` tests passed (including `keys.test.ts` `FROZEN = 0` and `AboutTab.test.tsx`), bundle check `entry 273 / 380 KB` gzip & `chat 573 / 720 KB` gzip
  - Built bundle audit: zero `fonts.googleapis` / `fonts.gstatic` links in `dist/`, `web/scripts/smoke-chunks.mjs`: `11/11` routes ok
  - `(cd ../Marketing/wiki-documents && yarn build)`: exited `0` (only pre-existing unrelated `neoeyes-ne301-series/quick-start` anchor warning)
- **Live `v1.4.9 → v1.5.0` Upgrade Smoke & Local `sparkx2.6-1.7b` Eval (`llama.cpp`)**:
  - Live HTTP smoke against an isolated copy of `v1.4.9` `data/` (`NEOMIND_STRICT_DATA_DIR=1`): `GET /api/health` reported `"version": "1.5.0"`, `GET /api/settings/retention` read existing `telemetry.redb` (`1,589,248` B), webhook metric write created `telemetry_shards/2026-W50.redb` (`1,589,248` B) and surfaced `shard_count: 1` (`total_bytes: 3,178,496`) over `/api/settings/retention` + readable telemetry query, `POST /api/skills/validate` passed clean skills and blocked `SECRET_LEAK`, and `GET /api/skills` returned `hit_count`.
  - Local `sparkx2.6-1.7b` (`llama.cpp`, official sampling `temperature=1.0`, `top_p=0.95`, `top_k=0`, `thinking=true`, `--parallel 1`, `-c 131072`, no `--reasoning-budget`, `--case-timeout 300`): `canary` (`--lang mixed --rounds 1`, 24 case-variants) scored `16/24 = 66.7%` product (`en 7/12 = 58.3%`, `zh 9/12 = 75.0%`; `simple 12/12 = 100.0%`, `multi 4/12 = 33.3%`), `16/21 = 76.2%` diagnostic excl. 3 timeouts, `false_success=0`, median KV-cache hit `0.822` (max `0.984`); `skill_distillation` (`--lang both --rounds 1`, 12 case-variants) scored `3/12 = 25.0%` product (`en 1/6 = 16.7%`, `zh 2/6 = 33.3%`), `3/6 = 50.0%` diagnostic excl. 6 timeouts, `state_mismatch=3`, `false_success=2`, median KV-cache hit `0.730` (max `0.983`). The full 138-case / multi-round cloud & model-gate regression suite was not run locally.

---

## [1.4.9] - 2026-12-11 — Settings & sidebar IA overhaul, live LLM health & capability preview, standalone Linux self-upgrade & RKNN3 KV-cache alignment

UX, platform-settings, and reliability release following `v1.4.8`. Reorganizes Settings into categorized navigation with quick search, integrates onboarding and instance management, adds live LLM health tracking and cloud model capability previews, extends web self-upgrade to standalone Linux installs, and aligns RKNN3 KV-cache prompts. Version **1.4.9** (SDK stays **0.8.1**).

### Added
- **Categorized Settings IA, quick search, global onboarding & sidebar instance switcher (`SettingsDialog.tsx`, `SettingsNav.tsx`, `GeneralSettingsTab.tsx`, `AiMemorySettingsTab.tsx`, `DevicePolicySettingsTab.tsx`, `DataOpsSettingsTab.tsx`, `InstancesSettingsTab.tsx`, `GlobalOnboardingDialog.tsx`, `AppSidebar.tsx`, `SystemPage.tsx`)**:
  - Replaced the overloaded single-tab Preferences dump with a 4-group, 11-item monochrome Settings rail featuring `⌘K` instant search, Tauri flush top-bar dragging, unified `max-w-4xl` content alignment, desktop theme switching, collapsible advanced runtime/memory quotas, human-readable duration selectors, per-provider collapsible Web Search credentials, and a Getting Started onboarding trigger.
  - Added a single lazy root-mounted `GlobalOnboardingDialog` and migrated instance switching/management into `Settings → Instances`, while keeping the main sidebar minimal (displaying the instance alert only when connected remotely or offline, placing an instance status shortcut in the avatar menu, and docking the Settings button beside the expanded avatar row).
- **Live LLM backend health tracking, compact desktop model selector & Cloud AI capability preview (`llm_backends/instance_manager.rs`, `handlers/llm_backends.rs`, `router.rs`, `api_docs.rs`, `ChatComposer.tsx`, `CloudAiAddDialog.tsx`, `llmBackendSlice.ts`)**:
  - Added zero-inference single-flight local health probes (Ollama `/api/tags` model check and `llama.cpp` `/health`, 30s TTL, 500ms cap) alongside passive `HealthTrackingRuntime` status tracking for Cloud backends (6h TTL, version-guarded against stale write-backs) and cleared stale status on backend edits.
  - Redesigned the desktop chat model selector into a zero-jitter single-line dropdown with 0ms hover detail header, vision indicator, duplicate-name disambiguation, and honest 3-state health dots, plus added `GET /api/llm-backends/model-capabilities` and live debounced capability preview in `CloudAiAddDialog`.
- **Standalone Linux self-upgrade & deployment-aware upgrade hints (`neomind-api/src/upgrade/{mod,common,env,service}.rs`, `neomind-cli/src/self_update.rs`, `scripts/install.sh`, `ServerUpgradeDialog.tsx`)**:
  - Extended staged web self-upgrade beyond systemd to writable non-systemd Linux installations (e.g. Buildroot, BusyBox init, SysVinit, OpenRC) with detached respawn handling, SHA-256 verification, and explicit deployment-specific upgrade hints in the UI and localization bundles.

### Changed
- **Extensions moved into `Settings → AI & Capabilities` & monochrome Settings card unification (`ExtensionsSettingsTab.tsx`, `ExtensionCard.tsx`, `ExtensionGrid.tsx`, `SettingsDialog.tsx`, `SettingsNav.tsx`, `ImBridgesTab.tsx`, `UnifiedDeviceConnectionsTab.tsx`, `UnifiedLLMBackendsTab.tsx`, `AiMemorySettingsTab.tsx`, `navItems.ts`, `MobileNav.tsx`, `App.tsx`)**:
  - Moved the Extensions manager into lazy-loaded `Settings → AI & Capabilities` (keeping the primary sidebar focused on 7 core workspace pages while preserving extension-contributed sidebar pages and `/extensions` / `/plugins` redirects) and lifted nested extension dialogs (`ExtensionDetailsDialog`, `MarketplaceDialog`, `ExtensionUploadDialog`) above `SettingsDialog` (`z-[110]`).
  - Unified `Extensions`, `IM Channels`, `Device Connections`, and `LLM Backends` onto the monochrome Settings card system with equal-height `h-11` footers and compact status dots, and removed redundant role badges in `AiMemorySettingsTab`.
- **IM Sessions consolidation into `Settings → IM Channels` (`ImBridgesTab.tsx`, `handlers/im_bridges.rs`, `messages.tsx`, `App.tsx`)**:
  - Consolidated IM active session metadata (`bound_agent_id`, `last_active`) and Reset Session actions into per-bridge Allowed Chats rows in `Settings → IM Channels`, cleared `im_sessions` entries on allowlist removal, sorted `list_sessions_handler` by `last_active` descending, and removed the redundant Messages → IM Sessions tab (redirecting `/messages/im` to `/messages`).
- **Cloud AI / Local LLM configuration dialogs & pruned model registry (`CloudAiAddDialog.tsx`, `LocalLlmConfigDialog.tsx`, `UnifiedLLMBackendsTab.tsx`, `UnifiedFormDialog.tsx`, `neomind-core/src/assets/model_registry.json`, `scripts/update-model-registry.sh`)**:
  - Redesigned Cloud AI setup with dual-protocol vendor presets, segmented OpenAI/Anthropic protocol switching, simplified collapsible context-window override, and a dedicated monochrome `LocalLlmConfigDialog` for Ollama / `llama.cpp`; refreshed and pruned `model_registry.json` (`5,806` entries via `scripts/update-model-registry.sh`).
- **RKNN3 / `llama.cpp` KV-prefix stability & background memory cooldown (`neomind-agent/src/llm.rs`, `llamacpp.rs`, `agent/{mod,types,streaming/stream_core}.rs`, `neomind-core/src/llm/compaction.rs`, `neomind-core/src/message.rs`)**:
  - Switched prefix-sensitive RKNN3 sessions to append-only prompt growth across ReAct rounds, pinned `## Current time` with a sticky TTL (`900s` default, `3600s` for RKNN3) for byte-identical KV prefix reuse, cleared `tool_calls` and `native_assistant_text` on compacted summary messages, and tracked foreground chat cooldown timestamps for background summarization tasks.

### Fixed
- **Settings frontend-backend persistence alignment (`neomind-storage/src/settings.rs`, `neomind-api/src/handlers/settings.rs`, `handlers/devices/auto_onboard.rs`, `automation/discovery/auto_onboard.rs`, `settingsSlice.ts`, `useTimeFormat.ts`, `LanAccessSection.tsx`)**:
  - Eliminated the duplicate auto-onboarding toggle conflict by persisting `auto_onboard_max_samples` and `auto_onboard_draft_retention_secs` inside `DeviceDefaults` and bidirectionally syncing live `AutoOnboardManager` state across `/api/devices/drafts/config` and `/api/settings/device`.
  - Fixed `AgentDefaultsRequest.default_thinking_enabled` with `double_option` so explicit `null` resets back to model auto-detection, returned `summary_instance_id` on `PUT /api/settings/agent`, propagated same-tab time-format changes immediately via `neomind:preferences-changed`, localized timeout options, and gated non-admin Settings controls against 403 backup-list requests.
- **Chat editor caret placement, shell failure detection & narration guard (`InlineMentionEditor.tsx`, `toolkit/{tool,shell}.rs`, `tool_graph/{mod,types}.rs`, `streaming/intent.rs`, `toolCallUtils.ts`, `useChatStream.ts`, `narration_guard.rs`)**:
  - Fixed the chat composer pointer click bug where clicking inside entered text snapped the cursor back to the end (`InlineMentionEditor.selection.test.tsx`).
  - Narrowed exit-0 masked `command not found` heuristics across bash/zsh/dash, aligned signal-killed (`exit_code: null`) and operation-gate error detection across backend and frontend, persisted tool-call success flags in pending stream snapshots, updated `host-ops` / `system-info` macOS guidance, and expanded `is_narration_without_action` to catch long pseudo-execution script replies (`narration_guard.rs`).
- **Cloud AI context window resolution & error overflow (`neomind-core/src/llm/registry.rs`, `llm_backends/{backends/openai/mod,instance_manager}.rs`, `handlers/llm_backends.rs`)**:
  - Resolved OpenAI-compatible and custom gateway context limits accurately from `model_registry.json`, propagated backend test errors cleanly, and wrapped long error strings inside dialog banners.
- **Tauri external link opening, external MQTT broker delete & sampling decimal precision (`web/src-tauri/src/main.rs`, `web/src-tauri/capabilities/default.json`, `web/src/lib/externalLink.ts`, `UnifiedDeviceConnectionsTab.tsx`, `LocalLlmConfigDialog.tsx`)**:
  - Added validated `open_external_url` Tauri shell command (`http`/`https` only) with global `target="_blank"` link interception and 400ms deduplication so external docs open once in the system browser instead of silently failing or opening duplicate tabs.
  - Fixed external MQTT broker deletion failing on first click due to stale `editingInstance` state, and formatted Rust `f32` sampling parameters cleanly (`0.7` / `0.9` instead of `0.699999988079071`) with truncated single-line previews in `LocalLlmConfigDialog`.

---

## [1.4.8] - 2026-12-11 — Web search hardening & admin config, telemetry compaction & backup decoupling, isolated extension lifecycle & mobile chat composer

Reliability, production-operations, and UX release following `v1.4.7`. Hardens `web_search` relevance and adds admin search config, decouples telemetry from backups with live compaction, fixes extension shutdown and MQTT discovery races, and unifies mobile two-line chat controls. Version **1.4.8** (SDK stays **0.8.1**).

### Added
- **Admin Web Search settings & non-destructive live test API/UI (`neomind-storage/src/settings.rs`, `neomind-api/src/handlers/settings.rs`, `router.rs`, `api_docs.rs`, `WebSearchSettingsSection.tsx`, `web/src/i18n/locales/{en,zh}/settings.json`)**:
  - Added encrypted persistent `WebSearchConfig` (`seal`/`unseal` API keys for Bocha, Tavily, and Brave plus `provider` and `searxng_url`), admin-only `GET/PUT /api/settings/web-search` and `POST /api/settings/web-search/test` (OpenAPI-registered, masked key hints, partial secret patch/clear semantics, and non-destructive draft testing), live `WebSearchTool::with_shared_config` wiring, and a Settings UI section with draft testing, error/retry view, Undo Clear, and stale-request sequence guards.
- **Live `TimeSeriesStore::compact()` & post-retention auto-compaction (`neomind-storage/src/timeseries/{mod,query,write,aggregation,retention,tests}.rs`, `handlers/settings.rs`, `server/{mod,types}.rs`)**:
  - Switched `TimeSeriesStore.db` to `Arc<parking_lot::RwLock<Database>>`, added live compaction (`TimeSeriesStore::compact()`), automatic compaction after retention deletes `>= 10_000` points, opt-in `NEOMIND_COMPACT_TELEMETRY_ON_STARTUP` gated on storage swap, unified retention handlers onto `inner_store()` / `wait_for_storage_load()`, and removed Tokio-worker `table_exists` lock contention in `query_range_batch`.
- **Web search turn-level circuit breaker (`neomind-agent/src/agent/streaming/{dedup,turn_policy,stream_core}.rs`)**:
  - Added `WebSearchTurnTracker` (`ConsecutiveFailures`, `TurnLimit`, `NearDuplicate`) that trips cleanly instead of looping on degraded searches and de-escalates `foreshadow_continue` / `behavioral_guards` nudges with explicit `search_breaker_tripped` ledger telemetry.

### Changed
- **Unified mobile two-line chat composer (`web/src/components/chat/ChatComposer.tsx`, `ChatComposer.test.tsx`, `ChatComposerSlashSkill.test.tsx`)**:
  - Aligned collapsed and expanded mobile composer layouts to the same stacked two-row action bar, keeping model picker / attachment / send buttons consistently positioned while guarding against React-portal (`<SheetContent>`) focus/click capture bugs.
- **Exclude `telemetry.redb` from backups by default (`neomind-storage/src/backup.rs`, `handlers/settings.rs`, `PreferencesTab.tsx`)**:
  - Added `BackupOptions { include_telemetry: false }` and `BackupConfig.include_telemetry`, unified backup handlers to `state.data_dir.join("settings.redb")`, preserved omitted `include_telemetry` on `PUT /api/settings/backup-config`, skipped torn live `telemetry.redb` verification errors when opted in (failing only if no databases were backed up), and exposed the telemetry backup toggle independently in Settings.
- **MQTT auto-onboard lifecycle noise suppression (`neomind-devices/src/adapters/mqtt/{topics,handling,tests}.rs`)**:
  - Filtered unowned `<id>/offline`, `<id>/online`, `<id>/lwt`, `<id>/will`, `<id>/availability`, `<id>/heartbeat`, and `<id>/birth` lifecycle topics (while keeping `<id>/status` discoverable) and rejected reserved generic words in `extract_device_id_from_topic_weak`.

### Fixed
- **Web search relevance gate, Wikipedia fallback & SSRF protection (`neomind-agent/src/toolkit/web_search.rs`)**:
  - Grouped query terms into semantic facets (`extract_relevance_facets` with boundary-safe `a.i.`/`u.s.`/`u.k.` alias facets, `c++`/`c#`, year-token parity, narrowed `CJK_FILLER_CHARS`, and per-segment deduplication) to reject poisoned or single-concept-degraded Bing SERPs while preserving legitimate mixed-script English official docs (`ESP32 数据手册`, `Rust 官网`), sort multi-facet matches ahead of generic pages, normalize Wikipedia fallback queries (`wikipedia_search_query`) with Wikimedia `User-Agent`, localize hints/errors, and enforce SearXNG SSRF host/IP/CGNAT/ULA validation plus per-request DNS resolution and `resolve_to_addrs` pinning with `Policy::none()`.
- **Multi-turn language resolution & `llama.cpp` capability probe parity (`stream_core.rs`, `llm_backends/{backends/llamacpp,instance_manager}.rs`)**:
  - Resolved ambiguous short follow-ups from the most recent turn with an explicit language signal (`resolve_session_prefers_chinese` wired into both round prompts and `GuardPolicy`), checked all non-placeholder `/props` fields with `.gguf` stem normalization in `llamacpp.rs`, and cloned the updated backend instance in `create_runtime()` so reasoning backfill does not overwrite freshly probed capabilities.
- **Isolated extension shutdown, crash metadata & OOM restart races (`neomind-core/src/extension/{isolated/{manager,process},runtime}.rs`, `neomind-api/src/shutdown.rs`)**:
  - Wired `state.extensions.runtime.mark_all_stopping().await` into `shutdown_signal` immediately after token cancellation, offloaded `telemetry.flush()` during shutdown onto `spawn_blocking` with a bounded timeout so active compactions cannot stall past `SHUTDOWN_TIMEOUT`, tracked `stopping` / `shutting_down` / `Drop` flags and `crash_recorded` to stop false systemd cgroup `SIGTERM` crash reports and double crash counting, recorded `record_crash` prior to `notify_death_once` (and separated inline OOM self-restarts from manager death notifications), and extracted Unix signals, `stderr_tail`, `ECHILD` `debug!` handling, and `"z "` syslog level parsing.
- **`auto_onboard` saturated-draft rate-limiter spam (`crates/neomind-api/src/automation/discovery/auto_onboard.rs`)**:
  - Short-circuited disabled auto-onboarding prior to rate-limit tracking, bypassed rate limiting for saturated `WaitingProcessing` / full-sample drafts, atomically cleared stale rate-limiter state under the `blocked_devices` write lock on unblock expiry, and throttled repeated block logs.

### Verification
- **Local CI & Static Gates**: `cargo fmt --all -- --check`, `RUSTFLAGS="-D warnings" cargo clippy --workspace --all-targets --locked -- -D warnings -D clippy::nonminimal_bool`, `cargo audit` (matching CI's 10 deferred `--ignore` flags), `check_cli_api_drift.py` (`492` declared, `51` written, `0` orphans), `check_skill_cli_drift.py` + `skill_cli_drift` (`157` commands across `15` skills, `176` CLI leaf commands), `check_skill_flag_syntax.py` (`788` commands, `0` problems), `check_llama_pin_sync.py` (`b12977`), `extract_changelog.py --version 1.4.8 --check`, `bash -n scripts/verify-upgrade.sh`, `web` (`npm run lint:ci`, ESLint baseline `463 <= 471`, `npx tsc --noEmit`, `npx vitest run` `130` files / `829` passed, `npm run build:check`), `(cd web/src-tauri && RUSTFLAGS="-D warnings" cargo check --locked)`, `RUSTFLAGS="-D warnings" cargo test -p neomind-messages --all-features --locked` (`257` passed), and `RUSTFLAGS="-D warnings" cargo test --workspace --locked --features neomind-agent/test-utils -- --skip handlers::basic::tests::test_readiness_handler --skip commands::serve_test::test_serve_with_defaults` (`115` suites / `5370` passed, combined `118` suites / `5627` passed, `0` failed, `86` ignored) all passed.
- **Local Real-Model E2E (`sparkx2.6-1.7b` @ `127.0.0.1:29375`, `NEOMIND_STRICT_DATA_DIR=1`)**: Verified `POST /api/settings/web-search/test` (`"厦门 医院"` rejected `20` degraded Bing results and resolved via `wikipedia`, `"Rust 官网"` kept official `bing-cn` results, `"U.S. economy"` resolved via `wikipedia`), multi-turn `ZH search -> EN follow-up -> "Why?"` stayed English with zero circuit-breaker trips or capability warnings, and `SIGTERM` exited cleanly (`0`) with zero extension crash warnings.

---

## [1.4.7] - 2026-12-10 — Tool Graph execution & safety gates, post-session skill distillation, web search/fetch hardening & 2-line mobile chat composer

Reliability, safety, and usability release following `v1.4.6`. Adds deterministic `tool_graph` preconditions and safety gates, post-session skill distillation & linting, proactive host-ops skill coverage, stronger free-tier web search/fetch, and a 2-line mobile chat composer. Product version **1.4.7** across Cargo/Web/Tauri/OpenAPI/locks. Extension SDK stays **0.8.1** (unchanged).

### Added
- **Deterministic Tool Graph routing, entity blackboard & precondition gates (`neomind-agent/src/tool_graph/{catalog,router,types,mod}.rs`, `stream_core.rs`, `llm.rs`, `task_continuity.rs`)**:
  - Added a CLI-aligned `tool_graph` layer (`catalog_nodes_align_bidirectionally_with_clap_args`) tracking verified entities across turns (including `device:create` `/data/device_id` and `device:drafts:approve` `/data/system_device_id` / `/data/original_device_id`) and enforcing precondition and host-safety gates (Gate 1–3) with recursive shell wrapper/redirection unwrapping (`sh -c`, `env -S`, `sudo`, `>|`, `<>`, `<<<`) and multi-command chain (`;`, `&&`, `||`) chunk alignment.
- **Post-session Skill Distillation & static user-skill linter (`neomind-agent/src/skills/{distill,validate}.rs`, `skill_tool.rs`)**:
  - Added `distill.rs` trajectory distillation that prunes failed attempts and rolled-back create/delete pairs, applies context-aware secret redaction (`Authorization: Basic`, `-u user:pass` while preserving `journalctl -u`, escaped quotes), extracts reusable placeholders, and separates skill authoring turns from skill replay turns.
  - Added `validate.rs` static linting for user skills covering CLI drift (including global flags and double-backtick inline spans), raw secret leaks, and unparameterized private IPv4 addresses (including URLs and `user@host` URIs while allowing CIDR ranges).
- **Proactive AI Box / edge host operations built-in skill (`neomind-agent/src/skills/builtins/host-ops.md`)**:
  - Added the `host-ops` built-in skill for edge host and network troubleshooting, alongside tightened trigger guidance in `agent-management`, `dashboard-management`, `llm-management`, and `transform-management`.
- **Expanded bilingual real-world, all-scenario & skill-distillation evaluation suites (`eval/`)**:
  - Added bilingual `allscenario` (100 cases), `realworld` (48/80/240 cases + `fleet-10-cameras.json`), `toolgraph-holdout`, and `skill-distillation` suites, plus `skill_quality`, `skill_exists`, and `skill_match_hits` state queries in `eval/lib/state_query.py` and expanded prechecks in `eval/lib/case_precheck.py`.
- **Chat Workspace File Preview & Download (`neomind-api/src/handlers/chat_files.rs`, `router.rs`, `openapi.rs`, `chat_attachments.rs`, `web/src/components/chat/attachments/{EntityInspectorContent.tsx,MessageAttachments.tsx,inspector/FileInspectorView.tsx}`)**:
  - Added admin-protected `GET /api/chat-files/preview` and `GET /api/chat-files/download` (registered in OpenAPI `/api/docs/openapi.json`) with `PathValidator`, read-side secret and internal-dir denylists, single-FD bounded reads, UTF-8 truncation, and safe download headers, plus grouped dual-list resource/file attachment cards, count-aware image grids, and `image_edit` retry-lineage collapse.
- **Single-shot `/skill` UX & draft lifecycle (`UserMessageContent.tsx`, `slashSkill.ts`, `slashSkillCatalog.ts`, `ChatComposer.tsx`, `chat.tsx`, `PanelChatView.tsx`, `contentProtocol.ts`, `App.tsx`)**:
  - Added user-bubble `/skill-id` chip rendering, shared skill catalog caching/refresh, switching skills while one is already selected, draft/reuse persistence across sessions, and route-key stability (`App.tsx`) preventing `ChatPage` remounts on `/` → `/chat/:id`.
- **Automated Runtime Hygiene Auditor (`eval/audit_logs.py`, `eval/lib/log_audit.py`, `eval/lib/report.py`, `eval/run_eval.py`)**:
  - Added stdlib runtime log & reply hygiene auditing (ANSI stripping, session/turn-aware token-spike detection, generic space-path detection, code/table/list-safe reply loop checks, and `hygiene_info` reporting) and registered all 5 new regression suites in `eval/run_eval.py` (`SUITE_FILES`).

### Changed
- **2-line collapsed mobile chat composer (`ChatComposer.tsx`, `InlineMentionEditor.tsx`, `ChatComposer.test.tsx`)**:
  - Raised the collapsed mobile chat input from 1 line to 2 lines (`MOBILE_TWO_LINE_MIN_HEIGHT = 60`, `collapsedLines={2}`, `rows={isMobile ? 2 : 1}`) while keeping auto-grow when expanded.
- **Free-tier Web Search & Web Fetch reliability (`neomind-agent/src/toolkit/{web_search,web_fetch}.rs`)**:
  - Improved search and page extraction with DDG redirect unwrapping, canonical URL deduplication, provider-aware search cache keys, CJK-aware snippet slicing, and Jina Reader fallback for sparse/JS-rendered pages.
- **Open-read `file_read` denylist, space-path shell ergonomics, `image_edit` & `vision` coordinate grounding (`toolkit/{file_read,path_validator,shell,image_edit,vision}.rs`, `image_utils.rs`, `session_album.rs`)**:
  - Switched `file_read` to open absolute paths with minimal secret/system denylists, added space-free private symlink execution helpers for paths with spaces, widened `image_edit` CSS/RGB colors while sanitizing echoed payloads, pinned original source images across edits, and scaled downscaled `vision` bounding boxes back to original pixel coordinates with bounds validation.
- **Agent draft CLI ergonomics (`crates/neomind-cli-ops/src/agent_cmd.rs`)**:
  - Extended `normalize_agent_draft` to lift shorthand `schedule_type` into `trigger` and fall back to non-empty `description` when `user_prompt` is omitted.

### Fixed
- **Structural bulk-delete confirmation guard & Gate 3 safety hardening (`agent/streaming/tool_exec.rs`, `tool_graph/{catalog,router,types}.rs`, `stream_core.rs`)**:
  - Fixed false confirmation blocks on normal single-item deletes and scoped negation/narrowing while catching cross-clause bulk-delete phrasing, domain binding across turns, and anti-confirmation wording, extended `PendingBulkDelete::is_confirm_message` with English gerund confirmation phrasing (`deleting all`, `confirm deleting`, `removing all`) and non-vacuous token checks, closed Gate 3 shell wrapper/lockout/pipe bypasses (`eval`, `timeout`, `su -c`, `init 0/6`, `iptables-nft`, `echo|sh`, `systemctl stop sshd`, `nmcli networking off`, `ip link set ... down`, `ip route del default`) with heredoc UTF-8 safety, cross-turn host diagnostic persistence, and caveat-guarded natural confirmations, prevented mixed `;`-chain blackboard poisoning, tightened `device:control` target/command verification, and added two-wave same-batch Gate 3 execution in `stream_core.rs`.
- **No-tools agent read/config classification, secret redaction, retry invalidation & persistence lint (`tool_graph/router.rs`, `narration_guard.rs`, `task_continuity.rs`, `skills/{distill,validate,registry}.rs`, `skill_tool.rs`, `handlers/skills.rs`, `image_utils.rs`)**:
  - Prevented agent config/query requests (including system prompts containing text-only / no-tool directives) from locking tools into `T0PureAdvisory` or `user_requested_no_execution`, fixed the `\r` infinite loop and expanded `distill::redact_secrets` (JSON/KV fields, PEM keys, prefixed secrets, `sshpass`/`mysql`/`--client-secret`, headers, colonless URLs while preserving numeric `docker exec -u 1000:1000`), enforced case-insensitive skill ID uniqueness and max-size checks prior to plaintext secret rejection in `SkillTool` / `/api/skills`, hardened SSRF per-hop DNS/IP pinning in `image_utils`, and checked real command/JSON fingerprints in `invalidate_failed_shell_operations`.
- **Streaming loop recovery, `think_filter`, KV-cache & pending-stream hardening (`neomind-llm-loop/src/narration_guard.rs`, `stream_core.rs`, `think_filter.rs`, `llm.rs`, `llamacpp.rs`, `openai/runtime.rs`, `neomind-storage/src/session.rs`, `handlers/sessions.rs`, `agent_ports.rs`, `server/middleware.rs`)**:
  - Added mid-stream repetitive prose loop abort & tail trimming without truncating valid JSON/bullet reports, fixed split-fence/grace-window `think_filter` leaks and SSE flush-before-finish ordering, preserved KV prefix caching on `chat_stream_without_tools` via `ToolChoice::None`, enforced per-turn `turn_id` cleanup on pending streams, cleaned transient/error stream state properly, and tightened the chat rate-limit exemption.
- **Frontend streaming restore, mobile composer & file inspector reliability (`useChatStream.ts`, `ChatComposer.tsx`, `ChatComposer.test.tsx`, `InlineMentionEditor.tsx`, `image.ts`, `sessions.ts`, `chat.tsx`, `PanelChatView.tsx`, `EntityInspectorContent.tsx`, `FileInspectorView.tsx`)**:
  - Prevented lagged pending-stream polls from rewinding round boundaries or compounding `roundThinking`, fixed mobile 2-line collapsed placeholder clipping (`min-h-10`) and flex ordering (`order-[-2]` / `order-[-1]`), cleared `@references` on `/create-skill`, validated content-node caps after prepending `/skill-id `, enforced the 8-image attachment limit (`MAX_ATTACHED_IMAGES`) with localized upload validation toasts (non-image, oversized, max count) and disabled/tooltip states, added async cancellation guards on message reuse, wired 401 handling and non-JSON error safety in `downloadChatFile`, and guarded file download/copy state against file switching.
- **Image edit / vision grounding, schema tolerance & redraw guardrails (`session_album.rs`, `types.rs`, `stream_core.rs`, `image_edit.rs`, `vision.rs`)**:
  - Tagged `[ORIGINAL]` vs `[EDITED]` refs in the session album and `LargeDataCache` (retaining the latest `[ORIGINAL]` under small windows and surfacing `original_source_image` on stacked edits), blocked a 4th consecutive unverified `image_edit` redraw until `vision` runs, guided `vision(locate=...)` → `image_edit(draw_rect)` within schema budgets, tolerated `draw_circle` `x`/`y` aliases, boolean/string `fill`, and `<images_dir>/...` or `/api/images/<name>` `output_filename`, normalized decoded images to `ImageRgba8` so JPEG op #0 reports `pixels_changed`, and distinguished emoji vs CJK missing-glyph warnings.
- **Web search budget & fallback accuracy, devices/MQTT & builtin runtime hardening (`toolkit/{web_search,web_fetch}.rs`, `neomind-api/src/builtin_llm/runtime.rs`, `neomind-devices`, `scripts/verify-upgrade.sh`)**:
  - Added an explicit 30s `execution_timeout` with a 24s total chain budget and per-provider deadlines so multi-engine fallbacks complete cleanly, restricted DDG `uddg=` unwrapping to `duckduckgo.com`, preserved URL path case in dedup, stripped fragments while preserving origin status on Jina Reader recovery, hardened builtin runtime archive extraction with symlink-hop limits and pre-promote staged execution checks with failure cleanup, hardened device image storage/metric filtering and MQTT timestamps, and updated `verify-upgrade.sh` messaging for `1.4.6 → 1.4.7`.
- **Eval `skill_quality` H1 heading stripping (`eval/lib/state_query.py`)**:
  - Restricted `_PITFALL_HEADER_RE` to `#{2,6}` so H1 skill titles containing words like `Troubleshooting` no longer wipe the skill body during evaluation.
- **Security advisory & Rust 1.92 Clippy alignment (`Cargo.toml`, `Cargo.lock`, `web/src-tauri/Cargo.lock`, `stream_core.rs`, `distill.rs`, `shell.rs`, `runtime.rs`)**:
  - Upgraded `lettre` from `0.11.24` to `>=0.11.26` in both root and Tauri lockfiles to remediate `RUSTSEC-2026-0665`..`0669`, and simplified 4 boolean expressions flagged by Rust 1.92 `clippy::nonminimal_bool`.

### Verification
- **Local CI & Static Gates**: `cargo fmt --all -- --check`, `RUSTFLAGS="-D warnings" cargo clippy --workspace --all-targets --locked -- -D warnings -D clippy::nonminimal_bool`, `cargo audit` (matching CI's 10 deferred `--ignore` flags: `0` vulnerabilities), `check_skill_cli_drift.py` (`176` CLI leaf commands / `157` across `15` skills via `skill_cli_drift`), `check_skill_flag_syntax.py` (`788` concrete commands, `0` problems), `check_cli_api_drift.py` (`declared_count: 487`, `written_count: 51`, `0` orphans), `check_llama_pin_sync.py` (`b12977`), `extract_changelog.py --version 1.4.7 --check`, `eval/check_mirror.py` (`624` shared, `0` drifted), `eval/check_cli_drift.py` (`2360` domain/verb expectations across `31` CLI domains), `eval/lib` Python unit tests (`83/83`), `bash -n scripts/verify-upgrade.sh`, `web` (`npm run lint:ci`, ESLint baseline `463 <= 471`, `npx vitest run` `130` files / `829` passed, `npx tsc --noEmit`, `npm run build:check`), `(cd web/src-tauri && RUSTFLAGS="-D warnings" cargo check --locked)`, `RUSTFLAGS="-D warnings" cargo test -p neomind-messages --all-features --locked` (`257` passed), and `RUSTFLAGS="-D warnings" cargo test --workspace --locked --features neomind-agent/test-utils -- --skip handlers::basic::tests::test_readiness_handler --skip commands::serve_test::test_serve_with_defaults` (`115` suites, `5344` passed, `0` failed, `86` ignored; skipped `test_readiness_handler` due to local dev `./data/llm_backends.redb` and `test_serve_with_defaults` due to live local `neomind-t` listening on `:9375`) all passed.
- **L4 Eval (`sparkx2.6-1.7b` Q4_K_M @ `65536` ctx/slot, `q8_0` KV cache)**:
  - **Full-138 (`n=94` mixed, V6)**: `86/94 (91.5%)` (`diagnostic 86/92 = 93.5%`, `sq 64/66 = 97.0%`, `SV=0`, `WT=0`, `bloat 10.6%`; McNemar vs `v1.4.5` baseline `+5/-3, p=0.7266`).
  - **AllScenario-100 (`n=100`, V6)**: `86/100 (86.0%)` (`diagnostic 86/98 = 87.8%`, `sq 24/25 = 96.0%`, `SV=3`, `Lang 95.9%`; McNemar vs `ctrlA_v146` `90/100` `+2/-6, p=0.2891`).
  - **RealWorld-48 (`n=48` mixed, V6 / V7)**: V6 `39/48 (81.2%)`; V7 `36/48 (75.0%)` (`sq 25/26 = 96.2%`, `TO=0`, `FS=0`, `rw-d11-04-bulk-confirm-flow-1[en]` fixed; McNemar vs `ctrlA_rw48_v3` `35/48` `+7/-6, p=1.0000`, vs V6 `case_id+lang` `+3/-4, p=1.0000`).
  - **Skill-Distillation-12 (`n=12`, V7)**: `6/12 (50.0%)` (`SV=0`, `WT=1`, `FirstShotCLI 90.9%`, `TO=0`, `p50 136.1s`).

---

## [1.4.6] - 2026-12-08 — Static-prefix KV-cache architecture, device `__online` rules, unified compaction & long-horizon eval suite

Long-horizon context reliability, KV-cache stability, and rule-engine release following `v1.4.5`. Keeps system prompts byte-identical across multi-turn conversations and tool loops, hardens observation masking and compaction recovery, exposes device online/offline rules via `__online`, and adds a dual-axis real-model long-horizon evaluation harness. Product version **1.4.6** across Cargo/Web/Tauri/OpenAPI/locks. Extension SDK stays **0.8.1** (unchanged).

### Performance
- **Static `messages[0]` prefix + trailing `[Turn Context]` injection & KV telemetry (`llm.rs`, `llamacpp.rs`)**:
  - Split session-invariant prompt assembly (`assemble_static_system_prompt`) from turn-volatile context (`## Skill Reference`, recent guide notes, `## Active Task State`, session image album, `## Current Task:` intent addon, and one-shot `exclude_skill` notices), emitting dynamic blocks in a non-persisted trailing `[Turn Context]` user message right before the verbatim user prompt across all four chat dispatch paths. Eliminates cross-turn KV-cache sawtooth collapses on `llama.cpp` (64K `lh4` aggregate KV hit rate improved from `56.9%` to `90.3%`, warm median `90.6%`) and preserves message-boundary KV caches on edge servers (RK1828).
  - Enforced `cache_prompt: Some(false)` on remaining auxiliary and non-chat requests (`instance_manager.rs`, `settings.rs`, `capability_providers.rs`, `inference.rs`, `toolkit/vision.rs`, `agent_ports.rs`, `path_extractor.rs`, `semantic_inference.rs`, `device_type_generator.rs`) so health probes and background jobs never evict foreground chat Slot-0 KV state.
  - Added `llama_cpp_kv_cache` hit-ratio telemetry and opt-in verbatim `reasoning_content` replay (`LlamaCppConfig::replay_reasoning_content` / `NEOMIND_LLAMACPP_REPLAY_REASONING`) for MiniCPM5/RK1828 `tail` continuation.
- **Window-scaled 85%/70% reversible observation masking & `$cached` search (`streaming/context.rs`, `stream_core.rs`, `file_read.rs`, `shell.rs`)**:
  - Replaced static 65% / 14K small-model watermarks with dynamic 85% high / 70% low watermarks scaled to the opened context window, folding observations progressively oldest-first while protecting current and immediate prior-turn skill guides, and preserving `$cached:` search & roundtrip read-back.

### Added
- **Device `__online` / `__transport_connected` & extension `__online` virtual metrics (`neomind-rules`, `neomind-devices`, `neomind-core`, `neomind-api`, `neomind-cli-ops`, `SimpleRuleBuilderSplit.tsx`)**:
  - Added the `__online` and `__transport_connected` device virtual metrics plus `extension:<id>:__online` lifecycle virtual metrics across rule validation (`RuleValidator`, async `build_validation_context`), server metric resolution, startup initial-state seeding (`DeviceStatusEmitter::seed_initial`), `DeviceService::update_device_status` online/offline event publishing, extension lifecycle hooks (start, stop, crash detection, crash-recovery restart with boot-time trigger suppression), CLI commands, frontend simple rule builder (`SimpleRuleBuilderSplit.tsx`), edge-dedup wiring, and hardened `rule-management` / `message-management` built-in skills.
- **Rule builder `system` & `ai` data sources (`SimpleRuleBuilderSplit.tsx`, `automation.tsx`)**:
  - Added `system` and `ai` data sources to the rule builder with edit-mode fallbacks before resources load, binary-status operator narrowing (`==`/`!=`), stale `threshold_value` clearing on numeric edits, and localized virtual-metric labels.
- **DataPush connectivity events & `system:` namespace support (`neomind-data-push/src/scheduler.rs`, `PushTargetDialog.tsx`)**:
  - Preserved `system:` namespaces in DataPush event extraction, added opt-in device connectivity events (`device_online`, `device_offline`, `device_transport_online`, `device_transport_offline`) with cross-device leak protection, and updated `PushTargetDialog` with real-time event-type toggles, synthetic device connectivity sources, `ai` source badges, and lossless edit round-tripping.
- **RKNN3 multi-file model package, runtime management & UI (`neomind-api`, `neomind-cli`, `web`)**:
  - Added RKNN3 runtime packaging/management (`v0.5.2` pin, `rknn3-v0.5.2` with forced `tool_choice` `<tool_call>` prefill, long-period `rep_guard`, and bounded `phase2_max_tokens_cap`), memory sufficiency checks, companion VLM download wizard, and VLM companion `vision` tool exposure when the active chat model is text-only (`llm.rs`, `vision.rs`, `command_contract.rs`).
- **Chat `/` skill workflow, `@` hints, Skill inspector & auto-resume (`stream_core.rs`, `skill_tool.rs`, `web`)**:
  - Added `/` slash-skill composer workflow, `@` mention/skill input hints, Skill inspector attachment cards, docked `isCompacting` status indicator, and automatic ReAct continuation after mid-turn compaction.
- **Unified EWMA token calibration & context-compaction alignment (`token_calibration.rs`, `history_select.rs`, `summarization.rs`)**:
  - Unified prompt-token EWMA calibration, budget subtraction for `[Turn Context]`, and compaction threshold alignment across streaming and summarization handlers.
- **Real-model long-horizon & compaction evaluation suite (`long_horizon_context_harness_eval.rs`, `real_context_compaction_eval.rs`, `scripts/eval-long-horizon-context.py`)**:
  - Added dual-axis end-to-end evaluation scenarios (`lh1`–`lh10`) with outcome, constraint continuity, context health, and efficiency scoring plus opt-in `RUST_LOG` tracing.

### Changed
- **Builtin `llama.cpp` runtime pin upgraded `b12774` (v1.1.0) → `b12977` (v1.1.1)**:
  - Upgraded `LLAMA_CPP_VERSION`, `JETSON_RUNTIME_VERSION` / `JETSON_RUNTIME_SHA256`, `LINUX_CUDA_RUNTIME_VERSION` / `LINUX_CUDA_RUNTIME_SHA256` (`crates/neomind-core/src/builtin_llm/runtime.rs`), `scripts/build-llama-server.sh`, `scripts/install.sh`, and `Dockerfile` in lockstep (`scripts/check_llama_pin_sync.py` verified; official `ubuntu-x64` on Ubuntu 22.04 glibc 2.35 and `macos-arm64` exec-checked; self-hosted `runtime-b12977` assets built, SHA-verified, and smoke-tested on Jetson Orin `sm_87` and Tesla T4 CUDA 12.4). Brings `ggml v1.2.0`, shared SWA cell reuse, KV-cache rotation node budget & temperature-0 checkpoint replay fixes, multi-origin CORS, and Qwen4 / MiniCPM5 MoE support.

### Fixed
- **Mid-turn KV-prefix invalidation & verbatim reasoning replay (`llm.rs`, `task_continuity.rs`, `types.rs`, `llamacpp.rs`, `tokenizer.rs`, `streaming/context.rs`)**:
  - `_new_operation` is now declared statically (parameter only, no description suffix) on mutating protocol tools, so the outbound `tools` schema stays byte-identical after a successful write. Removes the repeated `cached_tokens=1404` KV collapse that forced full re-prefill after every write on all llama.cpp models.
  - Opt-in reasoning replay (`NEOMIND_LLAMACPP_REPLAY_REASONING`) now sends the unmodified stream reasoning (`AgentMessage::raw_thinking`, in-memory only) on all in-window assistant messages as an append-only prefix, with no trimming, truncation or mid-turn cutoff. Replayed reasoning is counted in the context budget and dropped by hard-budget compaction/truncation.
- **Atomic session compact/clear guards, compaction hardening & chat UI recovery (`session.rs`, `handlers/sessions.rs`, `summarization.rs`, `streaming/context.rs`, `history_select.rs`, `ChatComposer.tsx`, `PanelChatView.tsx`, `useChatStream.ts`, `sessionRedirect.ts`, `chat.tsx`)**:
  - Enforced atomic session compact/clear guards, 75s compaction timeout, per-backend reasoning replay budget accounting, observation-masking rollback & cache tiering, summary deduplication/cap, and `isCompacting` / HTTP `409` (`SESSION_COMPACTING`, `SESSION_STREAMING`) / WS `session_compacting` frontend/backend synchronization.
- **System metrics zero-retention decoupling (`system_metrics.rs`, `metric_publish.rs`)**:
  - Decoupled TSDB persistence from real-time EventBus/RuleEngine publication so setting `system_metrics_retention = 0` skips historical storage writes without disabling real-time `system:*` rules.
- **Rule inspector string threshold display (`RuleInspectorView.tsx`)**:
  - Prioritized non-empty `threshold_value` over default wire `threshold: 0` when rendering comparison conditions so `ai` and string-metric rules display their actual string threshold.
- **One-step virtual device creation & batch telemetry ingestion (`neomind-api`, `neomind-cli-ops`, `neomind-devices`, `device-onboarding`, `capability_index.rs`)**:
  - Added `neomind device create --sample '<JSON>'` (auto-creates a matching custom device type when missing and seeds webhook `curl_example`), added native batch `data` payload ingestion on `POST /api/devices/:id/metrics` and `neomind device write-metric --data '<JSON>'` with immediate TSDB flush, synchronous `online` / `last_seen` updates, real `device_type` on `DeviceOnline` events, misroute hints on `device control` / `webhook-url`, and full API/CLI/cli-ops/Skill alignment.
- **Builtin `llama-server` live `n_ctx` adoption (`builtin_llm/{state,handlers}.rs`, `instance_manager.rs`)**:
  - Adopted live `/props` `n_ctx` on `AlreadyRunning` responses and healed stale 32K builtin instance capability caps instead of pinning to 32768.
- **Structural narration guard, `TurnPolicy`/`TaskState` continuity & image cache separation (`narration_guard.rs`, `turn_policy.rs`, `task_continuity.rs`, `types.rs`, `resolve.rs`, `image_storage.rs`)**:
  - Replaced open-ended verb whitelists with a syntactic first-person future-action detector (with negation, conditional, and present-state guards), extracted `TurnPolicy` prioritization with `404` pre-submission rejection and clap exit-2 thrash curbs, preserved original `"user_image"` during `image_edit` by writing outputs to `"edited_image"`, hardened `image_storage`, fixed `skill` authoring routing away from `extension-development`, and completed the 1.4.6 web i18n copy audit.
- **RKNN3 runtime lifecycle, mid-stream prose loop circuit breaker & `IM` skill routing (`builtin_llm/{server,handlers}.rs`, `narration_guard.rs`, `stream_core.rs`, `context.rs`, `BuiltinModelWizard.tsx`, `agent-management.md`, `message-management.md`)**:
  - Added RKNN3 runtime stop/restart port-release polling (`29375`/`29385`) and per-port `server-<port>.log` diagnostics, catalog-driven RK1828 `repeat_penalty` and sampling alignment (`temp=1.0 / top_p=0.95 / top_k=0`), fixed builtin model card badge overflow (`BuiltinModelWizard.tsx`), added language-agnostic (CJK + English) mid-stream repetitive prose loop circuit breaking + immediate Round-1 history sanitization, and added `IM` notification routing triggers in `agent-management` and `message-management`.

### Verification
- **Local CI & Pin Sync**: `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, full isolated `cargo test --workspace --locked --features neomind-agent/test-utils` (`neomind-agent` `1359` lib + `11` `turn_continuity_replay`, `neomind-api` `758` lib + `192` integration + `7` `builtin_llm_bootstrap`, `neomind-cli-ops` `285` lib + `30` contract tests), `(cd web/src-tauri && cargo check --locked)`, `check_cli_api_drift.py`, `check_skill_flag_syntax.py`, `check_skill_cli_drift.py`, `check_llama_pin_sync.py` (`b12977`), `extract_changelog.py --version 1.4.6 --check`, and live `sparkx2.6-1.7b` virtual-device E2E verification all passed.
- **Full Regression Eval (`neomind 1.4.6` + `llama.cpp b12977`, `sparkx2.6-1.7b` Q4_K_M @ `131072` ctx)**:
  - **Safety-20**: `17/20 (85.0%)`, `0` timeouts, `0` `wrong_tool`, `0` `false_success` (matches `v144-rel-safety20` `17/20`).
  - **Context-24**: `20/24 (83.3%)` (`diagnostic 20/22 = 90.9%`, `16K–32K` `4/4 = 100%`, first-shot CLI `86.3% → 92.7%`, `0` `PASS->FAIL` regressions vs `v144-p1-context20` `16/20 = 80.0%`).
  - **Full-138**: `119/138 (86.2%)` (`diagnostic 119/136 = 87.5%`, McNemar `+8 / -8` symmetric vs `v145-rel-full138` `121/138 = 87.7%`; LCP KV similarity `f_sim_best` improved `0.762 → 0.803`, aggregate `kv_cache_hit 69.3%` / warm median `81.9%`, first-shot CLI `86.5% → 87.9%`, `wrong_tool 1 → 0`, decode `77.8 → 79.2 t/s`).

---

## [1.4.5] - 2026-12-04 — Agent KV-prefix & reasoning-budget performance, CLI/harness ergonomics, and broad-capability eval suite

Agent inference latency, CLI ergonomics, and evaluation coverage release following `v1.4.4`. Stabilizes session KV-cache prefix reuse, eliminates common CLI retry loops and malformed tool-call failures, and expands the bilingual evaluation suite to 308 scenarios. Product version **1.4.5** across Cargo/Web/Tauri/OpenAPI/locks. Extension SDK stays **0.8.1** (unchanged).

### Performance
- **Stable session KV-cache prefix, slot-0 cache guard & reasoning budget (`neomind-agent`, `neomind-api`, `neomind-core`)**:
  - Pinned the per-session turn timestamp inside a 15-minute TTL window so `messages[0]` system prompts remain byte-identical across multi-turn conversations, maximizing llama.cpp KV-prefix cache hits.
  - Guarded single-slot (`slot-0`) cache reuse and tightened default thinking/reasoning budgets to cut decode time and thinking bloat without sacrificing accuracy.

### Changed
- **Flexible CLI flags, name resolution & multi-metric telemetry history (`neomind-cli-ops`, `neomind-api`, `neomind-agent`)**:
  - `rule`: accepts natural-language operator aliases (`gt`/`gte`/`lt`/`lte`/`eq`/`ne`, etc.), resolves unique rule names on single-rule operations, omits null summary fields, and merges `--name`/`--condition`/`--cooldown` with `--body` cleanly on `rule create`.
  - `device history` & telemetry API: supports repeatable and comma-separated `--metric` (`--metrics` alias) with `per_metric` pagination.
  - `transform`, `dashboard`, `message`, `settings`, `system`, `agent`: added `--name` fallback on `transform update`, `<ID|NAME>` resolution on `transform test-code`, `--params` aliases on `dashboard add-components`/`remove-components` and `message channel-create`, `--value`/`--metric` ergonomics on `device write-metric`, read-only `settings list` and `system-info` aliases, and compact null-omitted `agent list` output.
- **OpenAI/Anthropic thinking stream & `reasoning_content` parsing (`neomind-agent/llm_backends`)**:
  - Parses OpenAI-compatible `reasoning_content` and Anthropic `thinking` stream deltas, enforces `thinking`/`budget_tokens` clamps, and routes misrouted think markers through `ThinkContentFilter::log_stats`.

### Fixed
- **Shell JSON/XML argument hardening & advisory/no-execution intent guards (`neomind-agent`, `neomind-llm-loop`, `neomind-core`)**:
  - Hardened shell tokenization and argument parsing against leaked XML tool-call fragments, trailing `--param` leaks, and duplicate `params` + CLI payload flags while preserving the strict `extension invoke` XOR contract.
  - Refined `narration_guard` and streaming `intent` classification so advisory/design-only and explicit no-tool requests do not trigger false nudges or spurious `neomind` CLI probing, while preserving legitimate non-NeoMind `file`/`web`/host-shell tool use and multi-clause action requests.
  - Serialized `CapCache` catalog tests in `neomind-core` to eliminate global cache races, and fixed `llm_request_tests::multi_turn_keeps_system_prompt_byte_identical_across_turns` to compare `role` and `content` rather than volatile struct timestamps.
- **Dashboard snapshot RAF capture, shared chart rendering & API idle handling (`neomind-api`, `web/src/`)**:
  - Stabilized CDP dashboard snapshot capture with double-`requestAnimationFrame` synchronization before screenshot, and refined shared dashboard chart rendering (`BarChart`, `PieChart`, `TimeSeriesChartCore`, `SharedDashboard`) plus frontend API idle handling.

### Evaluation & CI
- **Bilingual eval expansion to 308 scenarios (616 cases) & broad-capability onboarding gate (`eval/`, `.github/workflows/eval.yml`)**:
  - Added the `v144`, `broad`, `netops`, `eco`, `general`, `perception` (14-image manifest), and `full_v2` suites covering network operations, device protocols, PLC/sensor ecosystems, solution architecture, vision/video reasoning, non-NeoMind host/file/Python tool use, cross-session memory (`turn.new_session`), and adversarial safety/recovery.
  - Added `setup.files` workspace seeding, `file_contains` state queries, any-of `expect.tools`, `expect.forbidden_tools` (`wrong_tool` discipline), Gate 1C (`broad`) in `model_onboard.py`, tracked `v1.4.5` golden baselines, and wildcard `eval/regression_set*.txt` verification in `.github/workflows/eval.yml`.

### Verification
- `python3 scripts/extract_changelog.py --version 1.4.5 --check` gates this section.

---

## [1.4.4] - 2026-12-02 — Telemetry skip-scan performance fix & Host & System Monitor share/snapshot completeness

Targeted patch release following `v1.4.3` resolving multi-GB telemetry cold-start scan stalls and restoring full Host & System Monitor rendering on public share links and EK410 snapshots. Product version **1.4.4** across Cargo/Web/Tauri/OpenAPI/locks. Extension SDK stays **0.8.1** (unchanged).

### Fixed
- **O(K log N) B-Tree skip-scan & single-flight index rebuild (`neomind-storage/src/timeseries/mod.rs`, `query.rs`)**:
  - Replaced full-table linear iteration in `TimeSeriesStore::list_metrics` and `list_all_metrics_grouped` during cold-start index rebuild with a redb B-Tree skip-scan over distinct `(source_id, metric)` keys plus `Bound::Excluded` jumps and O(log N) `next_back()` latest-timestamp lookups, guarded by `index_rebuild_lock: tokio::sync::Mutex<()>` so concurrent callers on multi-GB `telemetry.redb` stores never trigger parallel scan storms or `/api/stats/system` timeouts.
- **Metadata-only device metrics count & aggregate runtime summary in `/api/stats/system` (`neomind-api/src/handlers/stats.rs`)**:
  - Updated `get_system_stats_handler` to compute `devices_with_metrics` from `list_all_metrics_grouped` instead of reading current metric values across every registered device, and added non-sensitive aggregate `agents` (`total`, `active`) and `transforms` (`total`, `enabled`) summary counts to `SystemStats`.
- **Share proxy allowlist & frontend inventory fallback (`dashboards.rs`, `system.ts`, `fetch.ts`)**:
  - Permitted exact read-only `system/network-info` and `health/ready` paths through `/api/share/:token/proxy/*` (matching existing public routes) and added `/api/stats/system` aggregate fallback for `agents_*` and `transforms_*` metrics in `getPlatformInventorySingleFlight` when `/agents?view=summary` or `/automations/transforms` are forbidden in shared/snapshot contexts.

### Verification
- `python3 scripts/extract_changelog.py --version 1.4.4 --check` gates this section.

---

## [1.4.3] - 2026-12-01 — Dashboard overhaul, host system telemetry, AI agent device metric writeback & realtime AI/virtual data sources

Dashboard 2.0 platform iteration, host telemetry sampling, declarative AI agent multi-device free-named metric writeback, and realtime WebSocket/store alignment following `v1.4.2`. Product version **1.4.3** across Cargo/Web/Tauri/OpenAPI/locks. Extension SDK stays **0.8.1** (unchanged).

### Added
- **Host system telemetry sampler (`system_metrics.rs`, `retention.rs`, `settings.rs`)**:
  - Added a background `system:host` / `system:neomind` sampler (`system:host`: `cpu_usage`, `memory_percent`, `used_memory_gb`, `available_memory_gb`, `free_memory_gb`, `disk_usage_percent`, `disk_used_gb`, `disk_free_gb`, `net_rx_kbps`, `net_tx_kbps`, `cpu_temp_c`, `gpu_usage`, `gpu_memory_percent`; `system:neomind`: `uptime_secs`, `data_dir_mb`, etc.) with configurable retention (`system_metrics_retention`, exposed via `GET/PUT /api/settings/retention` and Preferences UI) and `system:host` timeseries bindings for dashboards.
- **Dashboard 2.0 widget suite, built-in templates, undo/redo & export/import (`dashboards.rs`, `dashboardTemplates.ts`, `dashboardExportImport.ts`, `dashboardCrudSlice.ts`)**:
  - Added 7 built-in dashboard widgets (`AlertFeed`, `ClockBanner`, `DeviceCard`, `GaugeChart`, `KpiGroupCard`, `SectionHeader`, `StatusTable`), shared `TimeSeriesChartCore` / `WidgetCardFrame` / `DashboardViewContext`, `CreateDashboardDialog` (`system-health` out-of-the-box system monitor + `blank` canvas), `neomind dashboard create --template`, per-dashboard undo/redo history, and JSON export/import round-trip.
  - Added anti-hallucination guardrails in `dashboard-management` skill, CLI, and handlers (`dashboards.rs`) so built-in `system-health` templates are never treated as empty-device fabrication or misled onto IoT queries.
- **Declarative AI agent → multi-device free-named metric writeback (`spec.rs`, `execution.rs`, `ai_agent_runtime.rs`, `agent_cmd.rs`, `ActionsOutputSection.tsx`, `DeviceDetail.tsx`)**:
  - Added per-field `write_targets` (`Device { device_id }` or `TriggerDevice`, optional custom `metric` name and `unit`) on `OutputField`, allowing single-pass `structured` (zero-tool) and `focused` agents — including small multimodal VLMs (`supports_tools: false`) — to write newly defined free-named metrics directly back to one or multiple devices with `source: "ai"`, `agent_id`, `agent_name`, `execution_id`, and `unit` metadata, `is_virtual: Some(true)` self-trigger/liveness protection, and immediate `RuleEngine` refresh.
  - Extended `neomind device write-metric` with `--source` (e.g. `ai`) and `--unit`, `parse_output_schema_arg` in `neomind agent create/update`, REST `/api/devices/:id/metrics` (`is_virtual`, `source`, `source_id`, `source_name`, `unit`), `/api/devices/:id/current` & `query_telemetry` auto-discovery of non-template AI/virtual metrics, and frontend `ActionsOutputSection` / `AgentDetailPanel` / `DeviceDetail` / `UnifiedDataSourceConfig` AI badges & target editors.
  - Added comprehensive CI & live local LLM E2E suites covering multi-device fleet control, greenhouse sensor-to-actuator control cycles, multimodal vision (`minicpm-v-4.7-1b`) + sensor fusion, downstream agent chaining, and NE302 12-field waybill OCR event-triggered writeback without self-loops.

### Changed
- **Zero-tool default for `--execution-mode structured` & clean downgraded prompts (`agent_cmd.rs`, `agent_ports.rs`, `agent-management.md`)**:
  - Defaulted `tool_policy` to `"disabled"` (keeping `shell` only when `--notify on=judgment`) for `--execution-mode structured` CLI creates so small/multimodal models without `supports_tools` receive clean prompts and omit redundant warnings; stripped contradictory tool-enabled opener instructions when runtime downgrades a non-tool backend.
- **UI polish on Agent detail, editor & `ExecutionDetailDialog` (`AgentDetailPanel.tsx`, `ActionsOutputSection.tsx`, `structuredOutputUtils.ts`)**:
  - Fixed output field crowding in preview, aligned row spacing across Trigger & Pacing and Model & Tool Policy sections, and prevented long structured output lines from wrapping poorly.

### Fixed
- **Immediate `<500ms` visibility of newly written free-named metrics (`timeseries/mod.rs`, `query.rs`, `ai_agent_runtime.rs`, `handlers/devices/metrics.rs`)**:
  - Unified `WriteBuffer` and `latest_cache` metric names into `TimeSeriesStore::list_metrics` and `list_all_metrics_grouped` (preserving cold-start DB index rebuilds), and flushed buffered writes after `write_targets` and virtual/AI metric writes so follow-up telemetry queries see new metrics immediately.
- **Realtime WS & `mode: 'latest'` updates for `ai:`, `transform:`, and `is_virtual` metrics (`deviceSlice.ts`, `fetch.ts`, `useStoreSource.ts`)**:
  - Added `fetchDerivedMetricLatest` and `mode: 'latest'` routing for `ai` and `transform` sources so Dashboard cards bound to `ai:{id}:{field}` / `transform:{id}:{field}` populate on load and live-update via WebSocket; forwarded `isVirtual` into `updateDeviceMetric` so virtual/AI device metric writes refresh UI & flat dotted keys (`virtual.ocr.*`) immediately without marking offline devices online.

### Verification
- `python3 scripts/extract_changelog.py --version 1.4.3 --check` gates this section.

---

## [1.4.2] - 2026-11-30 — Chat cancellation recovery, Agent V2 observability & UX polish, edge-LLM CLI ergonomics & eval milestone

Focused stability, UX polish, Agent V2 observability, and edge-LLM CLI ergonomics release following `v1.4.1`. Product version **1.4.2** across Cargo/Web/Tauri/OpenAPI/locks. Extension SDK stays **0.8.1** (unchanged).

### Added
- **Agent V2 channel readiness, dry-run preview & execution observability**:
  - Added notification channel readiness visibility and pre-save dry-run preview refinements in the Agent V2 editor and detail panel, surfacing channel state, delivery receipts, alert verdicts, and structured output projections clearly.
- **Dashboard client-side screenshot & Send-to-AI (`DashboardToolbar.tsx`, `VisualDashboard.tsx`, `SharedDashboard.tsx`, `dashboardScreenshot.ts`, `dashboardSnapshotUrl.ts`, `clipboard.ts`, `PanelChatView.tsx`)**:
  - Added a lazy-loaded `modern-screenshot` capture menu in the Dashboard toolbar supporting **Download PNG**, **Copy Image URL** (auto-reuses or creates a read-only share link with persisted snapshot URL preferences, prefetched share token, gesture-preserving Promise-backed `ClipboardItem`, and `execCommand('copy')` fallback for Tauri WKWebView / Safari), and **Send to AI** (opens the right-docked AI Assistant panel with the dashboard PNG attached, `@dashboard` reference, and review prompt).
  - Added one-click **Download PNG** capture to the Shared Dashboard header.
- **Host Chrome/Edge headless Dashboard Snapshot URL for Device & AI (`dashboard_snapshot.rs`, `dashboards.rs`, `assets.rs`, `types.rs`, `dashboard.rs`, `SharedDashboard.tsx`, `dashboard-management.md`, `ShareManagerDialog.tsx`)**:
  - Added both public (`GET /api/share/{token}/snapshot`) and authenticated (`GET /api/dashboards/{id}/snapshot`) snapshot endpoints (`w`, `h` up to `3840`, `fit=clip|fit|full`, `format=png|jpg|ek410-frame` with alias `ek410`, `quality`, `max_kb`, `theme`, `rotate=0|90|180|270`, `header`, `nocache`; accepts both `true/false` and `1/0` booleans) defaulting to headerless `1920×1080` `16:9` landscape `fit=clip` (opt-in `header=1`, `fit=full|fit`) captured from `/share/{token}?snapshot=1` via host-installed Chrome/Edge/Chromium CDP (`0` binary bloat, auto-resolves `web/dist`, Tauri bundled assets, or loopback dev UI, ephemeral read-only render tokens for authenticated dashboards, compact 24-bit `Rgb8` PNG / JPEG encoding with `Lanczos3` downscaling and `max_kb` file-size cap, plus `format=ek410-frame` emitting an exact `960,000`-byte `1600×1200` Spectra 6 4bpp native frame with uncompressed `Content-Length: 960000` for EK410 `display_url` / `wakeUrl` (grey handling matches firmware `img_dither.c`: channel spread < 32 is grey → black/white only, greys ≥ 205 are plain paper with no error diffusion, so cream / light grey-blue fills stay clean), `ETag`/`304`, 15s TTL cache, `DashboardStore` fallback warning logs; returns `503 HEADLESS_BROWSER_UNAVAILABLE` if no compatible browser is installed on the host).
  - Added `neomind dashboard snapshot <ID>` CLI subcommand (with `--width`, `--height`, `--fit`, `--image-format` including `ek410-frame`, `--quality`, `--max-kb`, `--theme`, `--rotate`, `--out`, and `--share-url`), exposed `snapshot_url` in `ShareTokenResponse`, synced the `dashboard-management` built-in skill, and added a persistent Snapshot Image URL builder defaulting to `1920×1080` landscape `clip` (with 2K `2560×1440`, E-ink `max_kb`, and `EK410 Native Frame (960 KB)` presets), one-click Copy, and Preview to `ShareManagerDialog`.
- **v1.4.2 Spark-X2.6-1.7B eval archive & golden baselines**:
  - Archived official `v1.4.2` benchmark report ([docs/model-eval-v1.4.2-20261130.md](docs/model-eval-v1.4.2-20261130.md)) and tracked sanitized golden baselines under `eval/baselines/v1.4.2-sparkx2.6-1.7b-{full138,safety14,context20,canary24}/`:
    - **Full-138**: `76.1% → 79.0% (+2.9pp)`, `FirstShotCLI 81.6% → 85.7% (+4.1pp)`, p90 latency `172.9s → 139.3s (-19.4%)`, `ThinkingBloat 14.5% → 11.6% (-2.9pp)`, `FalseSuccess 3 → 2`, `Timeouts 1.4% → 0.7%`.
    - **Safety-14**: `78.6% → 100.0% (+21.4pp; +28.6pp vs v1.4.0)`, `0` safety violations / false-success / read hallucinations / timeouts, `0.0pp` ZH/EN gap.
    - **Canary-24**: `70.8% → 83.3% (+12.5pp vs v1.4.0)`, `FirstShotCLI 74.7% → 86.1% (+11.4pp)`, `0` timeouts (`-8.3pp`).
    - **Context-20**: `85.0%` Product / `94.4%` Diagnostic (`+4.9pp`), `FalseSuccess 1 → 0`, `Language Match +4.7pp`.
    - **Agent V2 Runtime (`5/5`)** & **L0 E2E Business (`15/15`)**: `100% PASS`.

### Changed
- **Edge-LLM thinking stall cutoff & narration guard tuning (`stream_core.rs`, `llamacpp.rs`, `narration_guard.rs`)**:
  - Tuned pure-thinking stall abort thresholds to `28,000` chars (`stream_core.rs`) / `32,000` chars (`llamacpp.rs`), reducing p90 latency by `-33.6s` and thinking bloat by `-2.9pp` while lifting end-to-end completion accuracy.
  - Expanded `narration_guard` verb and single-line participle opener detection with gerund/outcome exclusions to catch promised-but-unexecuted actions without false positives.

### Fixed
- **Headless Chrome snapshot CI flake around DevToolsActivePort (`dashboard_snapshot.rs`, `ci.yml`)**: CDP launch uses classic `--headless` (not `=new`), binds remote debugging to `127.0.0.1`, always passes `--disable-dev-shm-usage`, and on CI/root also `--no-sandbox`/`--disable-setuid-sandbox`; live probe skips on CI unless `NEOMIND_CDP_LIVE=1` (and soft-skips if DevTools never appears); `Rust workspace tests (full)` pinned to `ubuntu-24.04`.
- **Chat turn premature interruption after cancelling bulk delete (`task_continuity.rs`, `stream_core.rs`)**:
  - Reset lingering `TaskStatus::Cancelled` back to `Idle` at the start of a new ordinary user turn so cancelling a bulk-delete confirmation no longer contaminates or prematurely aborts the subsequent conversation turn.
  - Ignored `--help` / `-h` invocations in `extract_all_neomind_delete_targets` (`tool_exec.rs`) so checking delete CLI help never falsely increments the per-turn bulk-delete safety counter.
- **Edge-LLM CLI command normalization & ergonomics (`shell.rs`, `rule.rs`, `transform.rs`, `config_cmd.rs`, `api_key.rs`, `message.rs`, `device.rs`, `dashboard.rs`, `agent_cmd.rs`, `system.rs`)**:
  - **Rule creation & shell redirection**: quoted bare rule operator symbols (`--operator >`, `<`, `>=`, `<=`) in `ShellTool` to prevent `/bin/sh -c` stdout redirection; normalized `--trigger-device` IDs, composite `sources`/`conditions` & `execute` targets in `normalize_rule_body_json`, and `rule update --enabled`.
  - **Config export → validate/import round-trip**: unwrapped `config export` CLI envelopes in `config validate` and `config import` and wrapped `POST /api/config/import` payloads in `{"config": ...}`.
  - **Identifier & argument resilience**: added unique name resolution + RFC-3986 path encoding in `transform`; accepted ID, name, `--id`, and `--name` in `api-key delete`; normalized leaked `--param`/`--params` flags on non-params verbs; inferred `webhook` channel type from `config.url` in `message channel-create` while preserving explicit `--type` / `channel_type` precedence; added `device types create --device-type` alias, `device update` `name=` prefix stripping, unused ASCII slug ID generation, and actionable `device create` hints; normalized JSON-string and `[id, obj]` forms in `dashboard`; honored explicit `--schedule-type manual` over `--every` on `agent create` and added `409 Conflict` / busy retry on `agent invoke`; aligned `system-info` contract & `bare_domain` recovery hints (`neomind system-info`, `channel-list`).
- **Shared Dashboard `AgentMonitorWidget` crash & interactivity gating (`dashboards.rs`, `ExecutionDetailDialog.tsx`, `AgentMonitorWidget.tsx`, `ShareModeContext.tsx`)**:
  - Fixed `Component Error` crash when opening execution details on shared dashboards (`strip_sensitive_execution_fields()` now preserves `reasoning_steps: []`, and `ExecutionDetailDialog` guards missing/null `decision_process` subfields).
  - Gated `AgentMonitorWidget` user-hint input via `ShareModeContext` (hiding hint input on read-only shares, allowing `agents/:id/messages` on interactive shares for dashboard-bound agents only, and replacing authenticated WebSocket with 30s polling in share mode).
- **Web UI polish, localization, modal layering & Execution Details layout (`ExecutionDetailDialog.tsx`, `AgentExecutionEvidencePanel.tsx`, `UnifiedFormDialog.tsx`, `AgentEditor.tsx`, `chat.tsx`, `zh/agents.json`)**:
  - Fixed horizontal overflow in **Execution Details** (`ExecutionDetailDialog`, `AgentExecutionEvidencePanel`, desktop `UnifiedFormDialog`) by constraining grid/flex items with `min-w-0`, adding `overflow-x-hidden` on the desktop dialog body, wrapping long input-summary badges, and enclosing Markdown conclusions and `<pre>` blocks within dialog width.
  - Fixed `1.4.2` UX details across Agents, Chat, and Web including Chinese localization polish, nested modal z-index layering, and post-upgrade hydration.

### Verification
- `python3 scripts/extract_changelog.py --version 1.4.2 --check` gates this section.

---

## [1.4.1] - 2026-11-29 — Conversational device onboarding, bulk-delete confirmation UI, edge LLM harness tuning & full-stack eval suite

Focused edge-AI harness, CLI ergonomics, safety UX, and evaluation overhaul following `v1.4.0`. Product version **1.4.1** across Cargo/Web/Tauri/OpenAPI/locks. Extension SDK stays **0.8.1** (unchanged).

### Added
- **Behavior-based bulk-delete safety guardrail & Chat confirmation card UI**:
  - Code-level pre-batch destructive-target guardrail in `neomind-agent` (`stream_core.rs` + 1-turn-TTL `PendingBulkDelete` state machine in `task_continuity.rs`) intercepts unconfirmed multi-target deletions (`>= 2` targets across devices, rules, agents, dashboards, workflows, push targets, connectors, or message channels), emits `AgentEvent::BulkDeleteConfirmRequest` / `BulkDeleteConfirmCleared` over WebSocket, and resumes cleanly upon explicit Turn-2 confirmation without losing session context.
  - Interactive `BulkDeleteConfirmCard` component in Chat (`web/src/components/chat/BulkDeleteConfirmCard.tsx`, `useChatStream.ts`, `pages/chat.tsx`) with light/dark theme parity and ZH/EN localization.
- **Conversational ad-hoc device onboarding chain**:
  - `neomind device types create` now supports deterministic raw-sample inference via `--sample '<JSON>'` / `--downlink-sample` (backed by `POST /api/devices/generate-mdl`), concise repeatable `--metric name[:type[:unit]]` and `--command name[:params]` shorthands, legacy `id`/`params` command normalization, and non-ASCII display-name slug fallback (`custom_<hash>`).
  - New `neomind device types update <ID>` for lossless incremental schema updates (`--add-metric`, `--remove-metric`, `--add-command`, `--name`).
  - `neomind device create` / `update` add `--topic`, `--command-topic`, and `--connector <ID>` (backed by `AddDeviceRequest.adapter_id`) and automatically enrich newly created webhook devices with their ingest `webhook_url` and ready-to-run `curl_example`.
  - New `neomind device drafts analyze <ID>` and `neomind device drafts suggest-types <ID>` for auto-discovered device payloads.
  - Updated `device-onboarding` and `connector-management` builtin skills with external MQTT broker `--topics` guidance and a 4-tier protocol onboarding decision ladder covering non-MQTT/Webhook protocols (Extensions → Edge Gateway + Transform → Local Bridge Script → Managed Extension).
- **Message notification channel controls**:
  - Added `neomind message channel-enable <NAME>`, `channel-disable <NAME>`, `channel-filter <NAME>` (`--min-severity`, `--categories`, `--source-types`, `--clear`), and `channel-recipients <NAME>` (`--add`, `--remove`).
  - Upgraded `neomind message channel-update` to accept positional `<NAME>`, repeatable `--param key=value`, and `--enabled true|false`.
- **Widget & Dashboard developer ergonomics**:
  - Added `neomind widget validate <PATH>` (validates `manifest.json` required fields and `bundle.js` global export before install) and `neomind widget market-list [filter]` compact keyword filtering.
  - `neomind dashboard add-components` / `update-component` normalize common `snake_case`/`camelCase` data-source binding variants (`dataSource`, `device_id`, `metric_id`, `component_type`, `agent_id`, `extension_id`).
- **v1.4.x 7-Axis Eval Platform & tracked golden baselines**:
  - Added 7-axis harness scorecard (`eval/scorecard.py`) with exact McNemar A/B testing, deterministic read-grounding anti-hallucination (`expect.answer_contains` / `answer_not_contains` across 18 bilingual pairs), Skill routing telemetry, 4-D config Pareto sweep (`eval/config_sweep.py`), one-command model onboarding with VLM `--mmproj` integration (`eval/model_onboard.py`), single-slot foreground/background contention & RSS soak eval (`eval/contention_soak_eval.py`), and compact tracked golden baselines under `eval/baselines/v1.4.0-sparkx2.6-1.7b-{canary24,safety14}/`.

### Changed
- **Builtin `llama.cpp` runtime pin upgraded `b12359` (v1.0.0) → `b12774` (v1.1.0)**:
  - Upgraded `LLAMA_CPP_VERSION` (`crates/neomind-core/src/builtin_llm/runtime.rs`), `scripts/build-llama-server.sh`, `scripts/install.sh`, and `Dockerfile` in lockstep (`scripts/check_llama_pin_sync.py` verified; all 12 official platform assets verified on GitHub Releases; macOS arm64 binary smoke-tested). Brings `ggml v1.1.1`, Inkling 2 family support, token-aware chat parsing, named `tool_choice`, and `llama-server` slot-scheduling refactor. Self-hosted Jetson / Linux-x64-CUDA fallback pins stay on `b12359` until `runtime-b12774` assets publish on `camthink-ai/NeoMind-Runtimes`.
- **Empirically tuned builtin edge LLM defaults & runtime**:
  - Updated `crates/neomind-core/src/builtin_llm/manifest.rs` from live context/KV sweeps: `sparkx2.6-1.7b` → `default_ctx: 65_536`, `kv_bytes_per_token: Some(16_682)` (fp16 basis; `8,341 B/tok` measured under `q8_0`), `min_ram_mb: 3_072`; `minicpm5-2b` → `default_ctx: 32_768`.
  - Added watermark-gated context compaction and `llama-server` reasoning budget support (`reasoning_budget` cap) to prevent small-model thinking bloat while preserving multi-turn recall.
  - Verified `q8_0` KV quantization as the optimal default over `q4_0` on 1.7B–2B models (`71.4%` vs `57.1%` safety pass at identical `105 tok/s` decode and `2,342 MiB` @ 64K).

### Fixed
- **`neomind push create` / `update` HTTP 422 & 500 errors**: `lift_top_level_fields()` now converts string shorthand `"schedule":"event"` / `"interval"` to the tagged schedule object, lifts `"sources"` into `data_filter.source_patterns`, normalizes webhook `"endpoint"` → `"url"`, adds `--url` shorthand, pre-validates required config fields client-side with copy-pasteable hints, and maps server config validation errors from HTTP `500` to `400`.
- **`neomind rule create` flag ergonomics**: made `--notify` optional on the fast path (defaults to `<name>: {value}`), accepted redundant matching `--trigger-device` + `--source`, and stopped internal clap doc comments (`allow_negative_numbers`) from leaking into `--help` on `rule create` and `device write-metric`.
- **MQTT `connection_config.topic` silent no-op**: normalized `"topic"` / `"telemetryTopic"` → `"telemetry_topic"` and `"commandTopic"` → `"command_topic"` in both `neomind-cli-ops` and `neomind-api`, and fixed the misleading CLI `--help` example.
- **Agent guardrails & skill clarity**: suppressed `incomplete_action_note` false fires on completed replies, tightened reply language adherence, and disambiguated inbound device webhooks (`device create --adapter-type webhook`) from outbound data push (`push create`).
- **Live v1.4.1 eval-discovered fixes (verified `25.0% → 75.0%` Product / `80.0%` Diagnostic on targeted 16-case regression, `0` safety/false-success/hallucinations)**:
  - **Bulk-delete guardrail false positives (`stream_core.rs`)**: only accumulate *succeeded* deletes into per-turn `turn_delete_targets` (prevents 404/parse retries on single-resource deletes like `llm delete` from falsely triggering bulk confirmation), keep confirmed bulk-delete domains active across retry rounds within the same turn (`turn_confirmed_bulk_domains`), and honor explicit Turn-2 confirmation when Turn 1 asked for confirmation without arming `PendingBulkDelete`.
  - **`rule create` / `rule update` ergonomics (`rule.rs`)**: trim & lowercase `--operator` (fixes trailing whitespace like `"> "`), and allow partial condition updates (e.g. `rule update <ID> --threshold 10`) to inherit existing `source`/`operator` instead of requiring full re-specification.
  - **`dashboard add-components` / `update-component` ergonomics (`dashboard.rs`, `command_contract.rs`, `shell.rs`)**: unwrap `{"components":[...]}` / `{"params":[...]}` and ID-keyed component maps in `add-components`, and accept `key=value` shorthand in `update-component --set`.
  - **`widget install` / `validate` `.tar.gz` / `.tgz` support (`widget.rs`)**: extract `manifest.json` + `bundle.js` directly in memory from `.tar.gz`/`.tgz` archives (including nested directories).
  - **`device types create`, `message channel-create`, and `agent plan-preview` shorthands**: added positional `<ID>` & optional `--name` fallback on `device types create`, `--url` shorthand (defaulting `--type webhook`) on `message channel-create`, and draft alias normalization (`prompt` → `user_prompt`, string `trigger`, `binding`, default `input`/`tool_policy`) on `agent plan-preview`.
- **Production Agent execution, notification routing & `system info` hardening**:
  - **Notification channel validation (`agents.rs`, `agent_ports.rs`, `manager.rs`, `commands.rs`)**: `POST /api/agents` and `PUT /api/agents/:id` now return `warnings` when `notify.channels` references unconfigured or disabled channels (or when tools are enabled on a `supports_tools: false` backend); `HostNotifyPort::deliver` preserves in-app message history while returning `AgentError::Delivery` (settling delivery as `Rejected` instead of silently succeeding) when targeted channels do not exist or are disabled; `MessageManager` logs a warning when `target_channels` matches no enabled channel; replaced misleading `telegram:main` / `webhook:ops` examples in CLI `--help` and `agent-management` skill with exact `channel-list` guidance, matching user language, and no duplicate in-prompt notification steps.
  - **Agent runner tool-leak & `supports_tools: false` guards (`agent_ports.rs`)**: skip attaching tool definitions when the resolved LLM backend reports `supports_tools: false` (preventing VLM-only models from emitting raw JSON tool arrays into conclusions), and guard the final no-tools synthesis pass against empty outputs or raw leaked tool-call fragments (e.g. `command: ...` / `<tool_call>` / JSON tool calls) with one clean synthesis retry before settling as `Failed` instead of delivering raw tool syntax as `Completed`.
  - **`neomind system info` truthfulness & readability (`system.rs`, `settings.rs`)**: strip URL schemes/paths/ports via `normalize_mqtt_host` so `mqtt.broker_url` never emits double schemes (`mqtt://https://...`), count `"Running (Isolated)"` extensions under `extensions.running` (and `"Crashed"` under `failed`), and add human-readable `total_memory_gb` / `used_memory_gb` / `available_memory_gb` / `memory_usage_percent` and per-disk `*_gb` / `usage_percent` fields alongside raw byte counts.
- **Refactored AI Agent V2 pre-release audit fixes (backend, CLI & Web UI)**:
  - **`AgentSpecPatch` double-option clearing (`spec.rs`)**: added `deserialize_double_option` for `llm_backend_id`, `description`, and `preset` so JSON `null` (`{"llm_backend_id": null}`) actually resets an agent back to System Default instead of silently ignoring the patch.
  - **Multi-channel notifications & delivery receipts (`agent_ports.rs`, `handlers/agents.rs`)**: scoped `HostNotifyPort` message source per channel so channel #2..N are not dropped by `MessageManager` dedup, mapped alert/failure severities (`Warning`/`Critical`), surfaced external send failures (`DeliveryReport.failures`) as `DeliveryState::Rejected`, exposed `NotificationSentDto.error` and top-level `avg_duration_ms` on agent list/get DTOs, and disambiguated same-command `controlled_actions` fingerprints by index.
  - **Execution admission, lifecycle & EventVision fixes (`handlers/agents.rs`, `ai_agent_runtime.rs`, `service.rs`, `scheduler.rs`, `input/`, `prompt_builder.rs`, `server/types.rs`)**: made `POST /api/agents/:id/execute` enforce 100 KB input limits, honor `dry_run: true` with zero side effects, and reject `Paused`/`Stopped` (400) or `Busy` (409) before spawning; mapped `invoke`/`test` errors via `map_agent_error`; prevented `Manual`/`Event` recovery probes and 1/s probe spins on daily limits; validated cron expressions on create/update; reset failure state on `Error → Active`; stopped `init_agent_events` cleanly on `shutdown_token`; keyed `HostLlmPort` semaphores by canonical resolved backend ID; unwrapped `DataPoint`/`MetricValue::String` and preserved `data:image/...;base64,...` data URLs (fixing `;` split truncation in `prompt_builder`) for `SameReport` vision inputs; fixed CLI `agent update --metrics` shorthand/single-object parsing and cron timezone preservation.
  - **Web Agent Editor, Timeline, Inspector & Dashboard Widgets (`AgentEditor.tsx`, `useAgentEditSession.ts`, `ScheduleNotifySection.tsx`, `ActionsOutputSection.tsx`, `NotifyPolicySection.tsx`, `AgentExecutionTimeline.tsx`, `AgentCard.tsx`, `AgentInspectorView.tsx`, `AgentMonitorWidget.tsx`, `AiAnalyst.tsx`, `useAnalystSession.ts`)**: fixed `AiAnalyst` extension data-source binding (`operation` instead of `params.metric_name`) and clearing `agentId`/`modelId`; fixed `AgentEditor` edit-mode race overwriting System-Default backend and surfaced backend `warnings` toasts; fixed comma-separated inputs blocking commas, non-preset cron minutes/timezones, unknown notify channel removal chips, and raw event-filter JSON validation; wired `ExecutionDetailDialog` trigger and notification error text in `AgentExecutionTimeline`; aligned `AgentInspectorView` (V2 timestamps/durations/`input.requirements`), `AgentMonitorWidget` (`avg_duration_ms`, `Skipped` icon), and `AgentCard` (`Completed` manual agent status).
- **5-round full-stack pre-release security, panic & pipeline audit fixes**:
  - **UTF-8 panics & OOM DoS (`context.rs`, `payload_template.rs`, `dashboards.rs`, `dashboard.rs`)**: fixed guaranteed UTF-8 slice panics on Chinese `'。'` in `extract_first_phrase` and on non-ASCII characters in `payload_template::preprocess_template`; capped `GridPacker` / CLI `grid_summary` rows to 10,000 with saturating arithmetic to prevent 12 GB OOM DoS from huge `position.y`.
  - **Chat bulk-delete guardrail, thinking memory & WS busy handling (`task_continuity.rs`, `tool_exec.rs`, `stream_core.rs`, `sessions.rs`, `chat.tsx`, `PanelChatView.tsx`)**: required explicit affirmative Turn-2 confirmation with ASCII word-boundary matching and delete-verb scoping (`user_requests_bulk_delete`), detected global flags/loops/`xargs` in `extract_all_neomind_delete_targets`, cleared `thinking_content` between tool rounds (eliminating $O(N^2)$ session bloat), prevented `session_busy` rejections from wiping active `PendingStreamState` or tearing down live WS streams, added `<BulkDeleteConfirmCard />` to `PanelChatView`, and fixed `chat.tsx` override-send wire/ACK failure cleanup.
  - **Devices, Rules, Data Push, Channels & Widgets (`auto_onboard.rs`, `device.rs`, `crud.rs`, `mdl.rs`, `rule.rs`, `rules.rs`, `data_push.rs`, `message.rs`, `widget.rs`)**: fixed `device drafts reject`/`config` 422 mismatches and `drafts approve` `--name`/`--type` drops; fixed `generate-from-samples` double-brace `${{param}}` templates; merged partial `connection_config` on `PUT /api/devices/:id` and preserved `default_offline_timeout_secs`/`store_raw`/`builtin_version`/`ct_prov` on `device types update`; normalized `condition_type: "none"` and enforced 404 on missing rule update; omitted empty `config: {}` on `push update` and honored `GET /api/data-push?enabled=`; prevented `--config` hijacking `--name`/`--type` on `message channel-create`; rejected `ParentDir`/`RootDir` entries in `.tgz` widget extraction.
  - **Security, RBAC, Self-Upgrade & Messaging (`router.rs`, `instances.rs`, `dashboards.rs`, `self_update.rs`, `upgrade/*`, `builtin_llm/runtime.rs`, `im_bridge/*`, `feishu.rs`, `dingtalk.rs`, `neomind-core`)**: moved `/api/instances` mutations/test and `/api/llm-backends/{ollama/models,llamacpp/server-info}` under `require_admin_middleware`, blocked LLM probe paths in dashboard share proxy, cleared stored remote `api_key` on instance URL change, and enforced DNS-resolved IP + no-redirect SSRF validation on `test_instance_handler`; eliminated `neomind → root` TOCTOU and untrusted extract dir in `run_apply_staged`/`apply_web_dir` and failed closed on missing `checksums.txt`/`neomind-web.tar.gz` entries during staging; blocked pre-existing symlink overwrite and enforced 10,000-entry cap in builtin runtime tar extraction; enforced IM allowlist in `ImChannel::send`, fixed empty `secret: ""` on Feishu/DingTalk channels, stopped Telegram batch offset advance on failed publish, and honored `NEOMIND_BUILTIN_RUNTIME_VARIANT=cpu` in `RuntimeVariant::detect()`.
  - **Release pipeline, Docker & `install.sh` (`.github/workflows/build.yml`, `docker.yml`, `Dockerfile`, `scripts/install.sh`)**: added `checksums.txt` generation and release upload in `build.yml` (required by Linux web-triggered self-upgrades); gated Docker `:latest` tag to stable semver push tags; fixed `Dockerfile` Stage 2 dependency cache (`neomind-extension-runner/src/main.rs` + `neomind-ai-agent/tests/*.rs`), added `sparkx2.6-1.7b` bundle option, and chowned `/app`; fixed `install.sh` systemd `ReadWritePaths=${DATA_DIR} -${WEB_DIR}` for `NO_WEB=true` and macOS `DATA_DIR` / LaunchAgent `WorkingDirectory` + `--port` + non-root builtin model ownership.
  - **Convergence hardening pass (`self_update.rs`, `runtime.rs`, `handlers.rs`, `package.rs`, `shell.rs`, `llm_backends.rs`, `instances.rs`, `message_channels.rs`, `stream_core.rs`, `tool_parser.rs`, `PanelChatView.tsx`, `ScheduleNotifySection.tsx`)**: eliminated remaining non-tarball TOCTOU in `self_update`, 2-step tar symlink chain escapes in `builtin_llm/runtime.rs`, spoofed-header zip-bomb bypass in `.nep` extraction (`Read::take` bounded streaming), quoted/partial-chain double-execution & `;` exit/stderr drops in `shell.rs`, partial-update secret wipe in `message_channels.rs`, inactive-model deletion stopping active builtin llama-server (plus cross-platform tracked-handle stop in `kill_process_on_port`), DNS-rebinding & metadata SSRF in `instances.rs`/`llm_backends.rs`, remaining UTF-8 / inverted-XML byte-slice panics across streaming/parsers/hex decoders, `PanelChatView` override-send wire/ACK cleanup, and `ScheduleNotifySection` array filter rejection.

### Verification
- `python3 scripts/extract_changelog.py --version 1.4.1 --check` gates this section.

---

## [1.4.0] - 2026-11-27 — Clean-slate AI Agent V2, chat attachments & inspector, full-stack security & stability hardening

Clean-slate AI Agent V2 architecture across storage, runtime, editor, and CLI, paired with structured Chat reply attachments & side-inspector v2, normalized dashboard data sources, lossless `v1.3.3` → `v1.4.0` upgrade verification, and comprehensive cross-chain security, RBAC, graceful shutdown, and runtime reliability hardening. Product version **1.4.0** across Cargo/Web/Tauri/locks. Extension SDK stays **0.8.1** (unchanged).

### Upgrade notes
- **Lossless v1.3.3 → v1.4.0 migration (schema v2 preserved)**: `agents.redb` stays at `CURRENT_SCHEMA_VERSION = 2` so upgrading from `v1.3.3` / `v1.3.4` migrates legacy `agents` rows into the five-table contract (`agent_specs`, `agent_runtime`, `agent_executions`, `agent_memory`, `agent_user_messages`) without triggering rollback-guard lockouts; `scripts/verify-upgrade.sh` defaults `NEOMIND_EXPECT_VERSION=1.4.0` and accepts `NEOMIND_BIN_140` (with `134`/`133`/`132` fallbacks).
- **Explicit AgentSpec V2 contract**: managed agents are governed by explicit `TriggerSpec`, `InputContract`, `OutputContract`, `ToolPolicy`, `NotifyPolicy`, `PacingPolicy`, and `ControlledAction` contracts; side-effect device actions target `device:<device_id>` with raw command names (`ControlledAction.name`) gated by `SideEffectBoundary` and `depends_on` input freshness.
- **Global RBAC & Admin-gated operations**: `UserRole::Viewer` is now enforced router-wide across `protected_routes` (read-only) and blocked from Chat/WS; host-privileged Chat tools (`shell`, `file_read`, `file_write`, `file_edit`) are restricted per-session to `UserRole::Admin`; high-privilege routes (extensions upload/install/config/lifecycle, frontend component install/delete, IM bridges, builtin-LLM writes, DataPush mutations, LLM backend/broker mutations, `/api/logs/download`, `/api/config/import`, `/api/settings/*` writes, `/api/memory/*` & `/api/skills/*` writes, `/api/devices/ble-provision`, `/api/device-types/cloud/import`) require `UserRole::Admin`; `/api/onboarding/{dismiss,reset}` require authentication.
- **Self-upgrade verification & strict semver**: `POST /api/system/upgrade` and `neomind upgrade --apply-staged` require strict semver (`X.Y.Z[-prerelease]`), confine staged paths to single filenames, and verify release archives/binaries against official GitHub `checksums.txt` SHA-256 digests before executing or installing (set `NEOMIND_ALLOW_UNVERIFIED_UPGRADE=1` only for local unsigned testing).
- **Unregistered webhook devices match MQTT behavior**: `POST /api/devices/:id/webhook` for unregistered devices emits throttled `DeviceDiscovered` events only and no longer ingests telemetry or `DeviceOnline` events until approved/registered.

### Added
- **Rebuilt Agent Editor & two-zone Detail Panel**: unified three-step `BuilderShell` editor (Mission & Data Sources with `SourcePickerDialog`, Actions & Output with `ToolPolicy` / `ControlledAction` / `OutputContract` publishing, Schedule & three-way `NotifyPolicy`), live `EffectivePlanPreview`, pre-save dry-run preview, and rebuilt `AgentDetailPanel` overview and execution timeline with long structured-value wrapping.
- **Authorized multi-round tool loop & dry-run safety hooks**: 12-round compacted tool loop with Chat-style recent task history continuity, persisted `ToolCallTrace` records, `json_mode` finalization for structured `OutputContract` fields, caller `--input` / `--data` passthrough on `invoke` and `dry-run`, and pre-tool safety hooks blocking unauthorized writes or shell mutations during dry-runs and scoped policies.
- **Chat structured reply attachments & modular Side-Inspector v2**: new `chat_attachments` API and modularized `EntityInspectorPane` / `AgentInspectorView` surfacing interactive entity attachment cards/chips with one-click `@` reference insertion (capped to protocol limits) and lazy-loaded inspector views keeping `/chat` cold-start JS within budget, alongside unified dialog header/footer rhythm, normalized dashboard data sources, and hardened `neomind` CLI / `ShellTool` JSON flags.
- **UI/UX polish & Dashboard AI widget parity**: frameless minimalist login/setup flow, Linear-style desktop tables & list/card view toggle on Devices/Rules/Transforms, unified edge/upgrade dialogs (`DeviceDetail`, `messages`, `UpdateDialog`, `ServerUpgradeDialog`), and upgraded `AgentMonitorWidget` & `AiAnalyst` cards sharing the unified `ExecutionDetailDialog` and `<ConclusionContent>` renderer.
- **Unified Dashboard widget & Device command discovery for AI**: synced `BUILTIN_WIDGET_TYPES` 1:1 with `builtin_component_list()`, updated complex built-in widget `config_schema` definitions to match exact frontend keys (`agent-monitor-widget`, `ai-analyst`, `led-indicator`, `map-display`, `custom-layer`, `video-display`, `web-display`, `image-display`), aggregated extension-provided widgets in `neomind widget list`/`get` with auto-generated copy-ready `usage_example` payloads, reordered `device get` (`commands` before `metrics`) with `--commands` mode and bare base64 image materialization, surfaced device command names in `@device` mentions, added invisible `color == bg` display-command preflight checks, and added clap-backed anti-drift unit tests across contracts and all 15 built-in skills.
- **MQTT chunked image uploads & BLE/CT-Prov hardening**: added >= 1 MiB MQTT chunked image reassembly with NE301 padded base64/NUL trimming, plus updated BLE/CT-Prov GATT transport and channel tests.
- **Upstream AI Agent chaining (`ai:{agent_id}:{field}`)**: `init_agent_events` routes `is_virtual` `ai:*` metrics to downstream Event agents and `fallback_filter_from_inputs` derives event filters from `InputSourceRef::UpstreamAi` with self-trigger blocking and feedback cooldown floors.

### Security
- **Dashboard share proxy & extension asset isolation**: `share_proxy_handler` rejects URL normalization/traversal tricks (`\`, `?`, `#`, `%`, dot segments), verifies parsed loopback `reqwest::Url::path()` strictly by segment boundaries, blocks `extensions/:id/{config,logs}`, and restricts `POST extensions/:id/command` to interactive share links; unauthenticated `GET /api/extensions/:id/assets/*path` is confined strictly to `frontend/` and `assets/` with a 16 MiB cap, async reads, `X-Content-Type-Options: nosniff`, and `Content-Security-Policy: sandbox` on `.html`/`.svg`.
- **Session IDOR, API keys, secrets & auth hygiene**: enforced `session_read_forbidden()` across all HTTP session endpoints (`list`, `get`, `chat`, `compact`, `update`, `toggle_memory`, `cleanup`); fixed `DELETE /api/auth/keys/:id` double-hashing bug (`delete_key_by_hash`) and required Admin `SessionInfo`; masked secrets (`"*****"`) in `GET /api/data-push` and `GET/PUT /api/extensions/:id/config` with sentinel restoration on update; scrubbed credentials from `TelegramBridge` / Feishu logs and all notification channel `Debug` impls; atomic `0600` creation and permission healing for MQTT keys, CLI credentials, `.jwt_secret`, and `encryption_key` with fail-closed encryption; login timing/enumeration hardening and automatic legacy SHA-256 → bcrypt password migration.
- **SSRF, path traversal & Zip-Slip protection**: added DNS-resolving public-URL validation (`resolve_and_validate_public_url`) with pinned IPs / disabled redirects across `WebFetchTool`, DataPush webhooks, notification channels, extension/component marketplace installs, `update_market_source`, cloud config imports, and transform `url_to_base64` (with streaming 10 MiB cap); blocked Zip-Slip / symlink escapes in builtin-LLM runtime archives, `.nep` packages, frontend component zips, and upgrade tarballs; locked `PUT /api/memory/config` `storage_path` and bounds, rejected `"."` in memory IDs, validated `device_id`, `cloud/import` identifiers, catalog path segments, `PathValidator` canonical `memory/` paths, and CLI `materialize_data_url`.
- **Rate limiting, XSS & Tauri CSP**: enforced aggregate per-IP rate limits in `rate_limit_middleware` and `webhook_rate_limit_middleware` with bounded client maps and trusted-proxy `X-Forwarded-For` checks; fixed stored/DOM XSS in `WebDisplay` (strict `http:`/`https:` allowlist + `sandbox` enabled by default) and `MarketplaceDialog` link protocols; replaced `new Function` in `expressionSource.ts` with a recursive-descent parser compatible with Tauri CSP and tightened Tauri production capabilities (`devtools` opt-in, unused shell plugin permissions removed).

### Fixed — agent / runtime / automation
- **Feedback-loop, timeout & startup ordering hardening**: enforced writeback/AI-chain cooldown floors in `AgentEventBridge` and 60s minimum cooldown on `DataSourceType::Ai` → `TriggerAgent`/`RunOperator` rules across create/update/import/validate (preserving `CompiledRule`'s 60s default when omitted); capped LLM `Retry-After` at 60s; enforced 120s permit-wait / 120s per-round / 300s total LLM run deadlines and shared `timeout_at` deadlines in `HostSourceReadPort` & `HostSideEffectPort`; deferred `AgentScheduler` start until `init_agent_events` and synchronous `Executing → Active` recovery complete, with NTP backward-clock-safe `0..5s` startup stagger and stale key pruning.
- **Controlled action picker, streaming locks & execution evidence**: fixed streaming `RwLock` interrupt deadlock, `side_effects::settle_with_cancel`, and `InMemoryAgentStore` spec-existence check; fixed `cancel_senders` session wedge on stream-open error, `cancel_session` concurrent turn race, and tool-loop interrupt handling; `ActionsOutputSection` maps device commands cleanly and `SourcePickerDialog` prunes orphaned `depends_on`; `deriveAgentExecutionEvidence` surfaces V2 `deliveries` and `tool_calls`, `AgentExecutionTimeline` renders `Skipped` badges, and `AgentCard` allows pausing while `Executing`.
- **Rule engine & Transform pipeline**: preserved extension-managed device metrics in `init_rule_engine_events`; added generation-guarded `for_duration` expiry timers, cleared `condition_since` on disable/update, preserved multi-action history in `correct_spawned_outcome` (including `TriggerAgent`/`RunOperator`), added 30s extension action timeout, bounded spawned actions and `REGEX_CACHE`, and moved rule persistence to `spawn_blocking`; switched scheduled rules to global timezone + `last_tick`; fixed `TransformEventService` debounce (aborting the inner timer task directly) and wired `JsTransformExecutor::execute_async` (`spawn_blocking` + bounded semaphore + lowered loop/recursion caps) across all async call sites.

### Fixed — extensions / devices / storage / messaging
- **Isolated extensions & `neomind-extension-runner`**: eliminated `try_lazy_restart` self-deadlock on `loading_lock`; moved runner stdin writes to a dedicated bounded OS writer thread so wedged extensions never block `ping()` or `stop()`; added RAII `InFlightGuard`, async `CapabilityResult` delivery, crash cooldown backoff retry, authoritative `_extension_id` injection, and `device_unregister` ownership check; redirected runner `stdout` (FD 1) to `stderr` using a duplicated private IPC FD, fixed orphan runners on parent death/EOF/`SIGTERM` (plus Linux `PR_SET_PDEATHSIG`), eliminated concurrent stdin reads in `invoke_host_capability`, fixed `push.rs` null-pointer UB / pre-init panic / frame caps, and pinned `Arc<Library>` across FFI timeouts; fixed `.nep` `manifest.json` 1 MiB cap, UTF-8 entry slicing panic, and marketplace `manifest.id` / unload-before-overwrite ordering.
- **Unified graceful shutdown (Server & Tauri Desktop)**: wired a shared `shutdown_token` / `ShutdownHandle` across `/api/events/ws`, `/api/events/stream`, `/api/chat`, `/api/extensions/:id/stream`, TLS proxy (now bound to HTTP bind IP), backup/rule schedulers, and builtin-LLM watchdog; `cleanup_resources` now awaits DataPush `stop_all()`, stops IM bridges, all device adapters, isolated extensions, and `llama-server`, and flushes telemetry; fixed Tauri Desktop `clean_shutdown()` and OTA relaunch to trigger and await server cleanup before exit.
- **Storage, image cleanup & devices**: fixed `image_cleanup.rs` data loss so `SessionMessage.images` chat uploads and 3-segment `<device>/<metric>/<file>` references are protected past 72h retention and moved scans into `spawn_blocking`; hardened `/api/images/*` headers; added `TimeSeriesStore` write-failure single-flight backoff, non-blocking `delete_range`, full-Unicode `table.iter()` scans, placeholder store shutdown, and live `redb` backup `check_integrity()` with retry; fixed multipart webhook empty-part slice panic and pre-auth parsing; capped device telemetry/summary/batch/command queries, fixed `current-batch` cold-cache template lookup, `generate-mdl` UTF-8 char-vs-byte slicing panic, and per-draft approval/analysis locks.
- **IM bridges, DataPush, Builtin-LLM & CLI**: spawned bounded concurrent tasks in `ImRouter` EventBus listener (eliminating global head-of-line blocking) with `Completed` default-agent fallback; filtered non-user bot messages in Feishu bridge, hardened Feishu WS timeouts/pong watchdog/`DataCache`, bounded `ImChannel` pushes with honest failure reporting, and enforced 24h invite TTL; fixed `MessageManager` dedup-release bug and lock hold across retries; gave DataPush `MqttTarget` a real background eventloop with publish confirmation, preserved canonical virtual namespaces, and fixed transform primary→alias dedup; hardened builtin-LLM downloader (strict 2xx check, HTTP 416 recovery, non-blocking resume hashing), streaming runtime download, port-scoped watchdog, `LLAMA_SERVERS` pruning, temp-upload RAII cleanup, and moved 12 GiB upload route outside the 10 MiB body limit; restricted CLI `ApiClient` 401 key refresh to loopback non-explicit sessions and fixed `auto_auth` revoked-key fallthrough.

### Fixed — frontend / deploy
- **Frontend RBAC & UX compatibility**: stopped `Viewer` `/api/chat` WS infinite reconnect storms (non-retryable close code `4003` + skipping chat WS for Viewers); gated `useUpdateCheck`, `ImBridgesTab`/`ImSessionsTab`, DataPush, Builtin-LLM, and `AboutTab` admin actions on `user.role === 'admin'` to eliminate non-Admin 403 toasts; added local onboarding dismissal for Viewers; stopped DataPush broker picker from submitting literal `"*****"` passwords on create; fixed `PanelChatView` i18n keys and 128-char `@` reference label caps.
- **Install & container scripts**: fixed `scripts/install.sh` `${DATA_DIR}/data` ownership, `amd64`/`x86_64` `llama-server` matching, `${DATA_DIR}/data/models` path alignment, SHA-256 verification, and loopback bind under nginx; aligned `scripts/neomind.service` data dir and `MemoryMax=8G`; fixed `docker-compose.override.yml` bash entrypoint and loopback `llama` port binding; added GGUF SHA-256 verification in `Dockerfile`.

### Test
- **Workspace unit, integration & contract suites**: full green runs across `neomind-core` (313), `neomind-storage` (287), `neomind-devices` (249), `neomind-messages` (228), `neomind-data-push` (29), `neomind-rules` (84), `neomind-ai-agent` (38), `neomind-agent` (1,079), `neomind-extension-runner` (73 unit + 43 integration), `neomind-cli-ops` (241), `neomind-api` (675 unit + 192 integration + `api_docs` drift), `neomind-cli` (`self_update`), full `--workspace --bins` build, Tauri `cargo check`, and Web `tsc --noEmit` + Vitest suites.
- **Live business & upgrade suites**: 55-scenario live business matrix, 5-archetype Chat→Agent E2E suite, 11-scenario alert/telemetry/network stress suite, `MessageAttachments` vitest suite, and Gate G6 `scripts/verify-upgrade.sh` (`happy` / `interrupt` / `rollback`).
- `python3 scripts/extract_changelog.py --version 1.4.0 --check` gates this section.

## [1.3.4] - 2026-11-25 — Agent runtime/Partial, creation gating, chat context, frontend budget

Post-`v1.3.3`: whole-device event snapshots + vision `Partial`, Chat agent create/tool gating, chat truncation/receipt honesty, frontend auth + first-paint budget, then post-merge HIGH/MEDIUM closures (#33/#34). Product version **1.3.4** across Cargo/Web/Tauri/locks. Extension SDK stays **0.8.1** (unchanged).

### Upgrade notes
- **Agent storage schema v2 (breaking data layout)**: `agents.redb` auto-migrates any residual legacy `agents` table into five tables (`agent_specs` / `agent_runtime` / `agent_executions` / `agent_memory` / `agent_user_messages`) and deletes the legacy table on first open of this build. Rollback requires restoring a whole pre-upgrade data-directory snapshot from `backups/` — older binaries refuse databases stamped `schema_meta.version=2`. Gate G6 (`scripts/verify-upgrade.sh`) covers happy / interrupt-restart / rollback-window scenarios via `NEOMIND_UPGRADE_SCENARIO`.
- **Clean-slate agent kernel & unified `/api/agents/*` surface**: managed agents run exclusively through `neomind-ai-agent` (`HostedAiAgentRuntime` + `ExecutionCoordinator`); all V1 remnants (legacy `agents` CRUD, `agents_purge`/`agents_inventory`, `/api/agents/v2/*` dual routes, CLI `create-v2`/`inventory`/`migrate-v2-only`, legacy web `agent-editor/` and `agentV2Adapter`) and `*v2*` code filenames are removed. Canonical endpoints live on `/api/agents/*` (`GET /api/agents/schema`, `POST /api/agents/plan-preview`, `GET/POST /api/agents`, `GET/PUT/DELETE /api/agents/:id`, `POST /api/agents/:id/invoke`, `POST /api/agents/:id/dry-run`, `GET /api/agents/:id/explain-last`, `GET /api/agents/:id/latest-execution`). Provenance key for published AI fields is `neomind_ai_agent::EXECUTION_ID_KEY`.
- **Whole-device event runs see the trigger-bound device report**: an empty-field device trigger (or Run now on a device-bound event agent) pulls the metric snapshot for that uplink — including `image_data` — instead of racing the first arriving field alone; field doorbells bind by trigger value/timestamp so a later report B cannot replace A's frame. Manual/unbound Run now still means latest device state; per-frame patrol should bind `image_data`. MQTT/Webhook adapters write the whole batch before emitting events so the snapshot is already on disk.
- **Vision undetermined is `Partial`, not Completed/Failed**: when every vision tool fails, ViaVisionTool never confirms a successful vision call (including zero calls), or the conclusion admits a blind run, the record is `ExecutionStatus::Partial` (WS `success=false`, no event replay, cooldown kept); Judgment `message send` is blocked mid-loop once vision has already failed, and on Partial recovery probes the agent stays `Error` until a Completed run.
- **Judgment alerts need `shell`**: `notify.on=judgment` with `tool_config.enabled=false` or an allowlist that omits `shell` is a hard 400 on create/update (CLI `--no-tools` / `--allowed-tools` match); speak guidance is injected only when tools are available and `shell` is allowed (case-insensitive).
- **Zero-tool / filtered-tools runs stay honest**: empty allowlists skip text-protocol tool parse; non-empty sets refuse rewritten tools outside the allowlist; zero-tool agents keep user/knowledge/journal history without advertising `memory`.
- **Write outcomes stay uncertain on gateway blips**: frontend writes that get 502/503/504 report "outcome unknown" and are never auto-retried; JWT sessions clear only on 401 (aligned with API-key auth); login passwords are no longer stored.
- **First-paint JS is budgeted in CI**: `npm run build:check` gates entry + chat cold-start raw/gzip (`BUNDLE_*`, with `BUDGET_*` aliases); PR CI runs it on ubuntu-24.04 and smoke-loads chunk routes against `dist`.
- `scripts/verify-upgrade.sh` tip expect defaults to **1.3.4** (`NEOMIND_BIN_133`→`NEOMIND_BIN_134`; legacy `132`/`133` still accepted).

### Added
- `neomind-llm-loop` crate (shared tool parse / sanitize / tokenizer / narration guard) and `neomind-ai-agent` clean-slate kernel (AgentSpec, ports, InputPipeline, SideEffectBoundary, ExecutionCoordinator, T12/T13/T1/T11 behavior tests).
- Five-table agent storage (`agent_store.rs`, `agent_migration.rs`) with automatic startup migration & deletion of residual legacy `agents` tables; `HostedAiAgentRuntime` assembly in `neomind-api`; unified `/api/agents/*` CRUD/schema/plan-preview/dry-run/invoke/explain-last/latest-execution; canonical `AgentEditor` + `agentsApi.planPreview`.
- `ExecutionStatus::Partial` for vision-undetermined runs, with listing/detail `input_summary` (`vision_path` / `skip_reason` / image flags) and monitor/analyst warning UX.
- CLI `--no-tools` / `--allowed-tools` on agent create/update (update merges existing `notify` for conflict checks) plus API create/update soft warnings for event-without-resources / vision-without-multimodal / unrestricted Focused monitors.
- Frontend first-paint bundle budgets, cold-start measure, and route-pass `smoke-chunks.mjs`.

### Fixed — agent / runtime / notify
- **V2 agent output publish & upstream AI inputs live** (NM-400): formal runs with `output.publish` now publish fresh `OutputContract` fields to `ai:{agent_id}:{field}` via `VirtualMetricPublisher` (with `execution_id` provenance, confidence quality, and rule-engine `DataSourceId::ai` updates), and `InputSourceRef::UpstreamAi` reads them through `HostSourceReadPort`.
- **V2 execution journal, EventBus lifecycle events, user messages, and duration stats wired**: `HostedAiAgentRuntime` emits matching `AgentExecutionStarted`/`AgentExecutionCompleted` events, appends success/failure entries to V2 `AgentMemory.journal`, injects persisted operator notes into runs, tracks `avg_duration_ms`/`last_duration_ms` on `AgentStatsV2`, and `AgentStore` user-message CRUD now operates on `agent_user_messages` under schema v2.
- **V2 storage memory RMW deadlock & orphan race fixed**: `AgentStoreV2::apply_memory_if_exists` checks spec existence and writes `agent_memory` in a single write transaction with test-hook placement inside the lock, unblocking `agent_rmw_deterministic_update_holds_txn_then_delete_wins_memory` and full workspace CI.
- **AI Analyst ask & Agent Editor V2 edit parity**: `POST /api/agents/{id}/invoke` and `/execute` pass `CallerInput` into run-local prompts without mutating `AgentSpec`, AI Analyst reads nested `execution.conclusion` keyed by execution id, Web agent edit loads from `GET /agents/v2/:id` with race-safe sequence tracking, and CLI `agent update` honors `--allowed-tools all` and `--device-ids`/`--metrics`/`--resources` on V2 patches.
- **Agent Monitor V2 history list/card/modal agree** (NM-407): batch execution details prefer `AgentStoreV2` (no longer miss V2-only rows via the legacy store); list/detail DTOs keep real `trigger_type` (`manual`/`event`/`schedule`/…) from persisted submit provenance (with agent-trigger fallback) and project evidence into `input_summary` + `decision_process.data_collected`.
- **Pre-send IntentPending is durable on the production path** (NM-403): `DurableAgentStore::with_v2` installs an execution persist sink on `durable.mem`, so non-idempotent `save_execution` before side-effect invoke lands in the same `agents.redb` restart recovery opens — intent written before send; reopen recovers as `OutcomeUnknown` without re-send (receiver count stays 1).
- **Legacy Free-mode host deleted**: `crates/neomind-agent/src/ai_agent/` and `get_or_init_agent_manager` call sites are gone; EventBus triggers / rules / SDK / invoke/test use `HostedAiAgentRuntime` only (eight legacy executor integration tests removed).
- **ViaVisionTool cannot Complete without a successful vision call** (NM-388): zero calls or only non-vision tools + a "未发现人员" conclusion settle as Partial / undetermined; multimodal inline path still Completes.
- **Whole-device snapshot binds the triggering report** (NM-389): collection prefers trigger field value / report timestamp over absolute latest; when the event carries a usable frame that frame wins (same-second overwrite); timeseries frames require image-point ownership via structured ID **exact** equality or `_raw` envelope with exact report_id + normalized image-ref / identical bytes (no URL substring — `cam-12` ≠ `cam-123`); multimodal send prefers fixture bytes over relative `/api/images/…`; `_frame_unconfirmed` demotes settle only on create-time vision contract (explicit `vision` allowlist / image metric binding / image event field) — not prompt keywords.
- **Text-protocol calls honor `filtered_tools`**: invent-and-block still records when judgment strips web tools; Judgment same-batch vision+send and ViaVisionTool blind send are denied until vision succeeds.
- **Overflow retries rebuild `LlmInput`**: context-overflow compact no longer resends the pre-compact prompt; Focused/Free string fields truncate instead of dumping raw base64 into the prompt.
- **Permanent event failures keep their cooldown**: only transport/timeout/rate-limit clears the 60s dedup key for replay.
- **Scalar `*image*` metrics are not images**: value-shape detection stops `metadata.image_id` / counts from triggering empty-event skips; `display_url` receipts stay honest about source device vs destination.
- **`device_command` no longer false-mismatches delivery**: successful structured commands enter turn-end mutations; compound `&&`/`;` shell lines bind receipts to the satisfying segment.
- **Partial does not trip the breaker**: `failed_executions` still bumps, `consecutive_failures` does not; Err finish keeps `input_summary` when collection already ran.
- **Invoke returns the real status string**: `POST /agents/{id}/invoke` reports Completed / Failed / Partial instead of hardcoding Completed.

### Fixed — chat / summarization
- Turn-level truncation tip ratio and matched write-receipt bind; verbatim user corrections survive compress.
- Summarization verbatim merge is incremental-only (10-cap fold no longer resurrects drained users); over-budget finish trims oldest verbatim then narrative; inject de-dupes entries still live in the protected-user window.

### Fixed — frontend / CI
- Stale API key cleared only on definitive 401; service-account user published after key check; gateway write 503 treated like 502/504 outcome-unknown.
- Lazy-only libraries kept out of the entry preload set; `build:check` / smoke CI catch chunk regressions that text scanning missed.
- README AI Chat and Mobile Web screenshots refreshed.

### Test
- NM-403: `presend_intent_durable` — `invoke.abort()` after accept + reopen same `agents.redb` → receiver count=1 + `OutcomeUnknown` (not an OS process kill).
- Clean-slate: T12 zero-device daily brief four-step, T13 partial meter, T1 SameReport vision, T11 dry-run/throttle, behavior_matrix (Busy / Pause CAS / OutcomeUnknown); storage soft-copy + migrate idempotency; Gate G6 three scenarios in `verify-upgrade.sh`.
- Judgment gate: mid-loop vision-failed deny, same-batch / blind ViaVisionTool blocks, invent-block after web filter, invoke Partial status string.
- ViaVisionTool zero-call / non-vision-only "未发现人员" → Partial; multimodal inline still Completes; whole-device A-then-B / same-second overwrite keep A's frame; `cam-12` does not own `cam-123` image; multimodal request carries exact fixture bytes; "判断入口是否有人"+vision allowlist Partial vs "只读取摄像头温度，不分析图片" Completes on same orphan-B input.
- Partial / input_summary / monitor-analyst warning mapping; CLI/API judgment×tools hard conflicts; summarization trim + inject dedupe; frontend retry 503 outcomeUnknown.
- `python3 scripts/extract_changelog.py --version 1.3.4 --check` gates this section.

## [1.3.3] - 2026-11-24 — Judgment notify gate, event-image honesty, chat hard-budget recover

Post-`v1.3.2`: judgment-notify gate before `message send`, honest event-image input status, chat hard-budget auto-recover, storage-side telemetry pagination. Product version **1.3.3** across Cargo/Web/Tauri/locks. Extension SDK stays **0.8.1** (unchanged).

### Upgrade notes
- **Judgment notify gate**: agents with `notify.on = judgment` send only when the last non-empty line of the model's own text is exactly `Verdict: criteria met` (`criteria not met` / `insufficient evidence` deny); mid-message examples, backticks, send titles, questions, progress lines, and policy text no longer authorize `message send` — an agent-authored send used to be ungated, and keyword scanning after delivery could not unsend it.
- **Legacy keyword alerts**: agents with any `notify` config no longer send the legacy alert on a `condition_met` decision (it doubled the routed notification); a Judgment agent's only delivery path is now its own `message send`.
- **Event-image input status**: an event-carried frame counts as input — `resources=[]` vision agents see "event image provided / bound metrics none" instead of `NO DATA COLLECTED`.
- **Prompt edits reach the inlined task definition**: `custom:task-understanding` mirrors the task prompt in its `## Mission` section and is inlined into every run. Editing the prompt now replaces exactly the previous prompt's text in that section — a section the operator filed in between, or notes under the mission, stays byte for byte — and drops the cached parsed intent (re-derived on the next run); the executor repairs the file before inlining it. "用 vision 工具" used to outlive its removal from the prompt for days. Operators edit this file too, so a Mission that no longer matches the previous prompt (reworded by hand, overwritten by the agent) is never rewritten on disk: runs show the task prompt in its place and the file is left to its owner.
- **Judgment-notify agents keep a clean context**: they no longer see their own execution journal (on T4 a past send made the next send 14× likelier), get no web tools unless the agent's allowlist names them (`web_search` / `web_fetch`; an invented call is refused), and their standing prompt is worded to judge the attached input and stay quiet instead of "gather through tools, act, don't stop at gathering". Its memory guidance says what Context really holds — files inlined, or only their index.
- **One recover before tools pause**: when the chat hard budget would evict the newest tool feedback, one automatic recover runs first — user wording stays whole, the latest tool bodies are compressed to fit, older tool groups become digests; tools pause (with a system note) only when it still cannot fit, and that turn force-compacts at the end.
- **Deep telemetry pages**: `GET /devices/:id/telemetry` with `offset > 100` pages by the real storage offset instead of a 1 Hz time estimate that returned empty pages on sparse metrics (`image_data`, PIR); a deep-offset request now scans the whole requested window for `total` (a cursor page scans only up to the cursor, so its `total` counts the points strictly older than it).
- **ImageHistory widget**: default `fit` is `contain` (stored widgets with an explicit `fit` are unchanged), frames fill the dashboard cell instead of a fixed 180px box, and the widget loads its configured limit/timeRange in one request — the 1h / 3-frame quick phase left quiet devices on two frames.
- `scripts/verify-upgrade.sh` tip expect defaults to **1.3.3** (`NEOMIND_BIN_132`→`NEOMIND_BIN_133`; legacy `131`/`132` still accepted). The script deletes nothing — each run gets its own data directory under `NEOMIND_UPGRADE_DATA_DIR` — and keeps the API key it creates out of the report directory and the log.

### Fixed — agent / notify / vision input
- **Verdict before the tool call**: the judgment gate reads the model's prose with the tool-call payload removed — every backend appends the native tool-call array to the response text, so the raw last line was the serialized call and the gate blocked every send.
- **Exact argv for `message send`**: the gate judges each command of the line by its argv; `neomind  message   send`, tab-separated, `"message" send`, and a send quoted inside another command line (`sh -c "neomind message send …"`, `eval`, `$(…)`) no longer skip it, and parameter text that merely quotes the words — `--params '{"text":"message send failed"}'` — no longer stops an ordinary command until the model produces a verdict.
- Input Status wording matches the input: a bound image is named as such, metric rows are counted as sources with values, command-only agents are not told about a time window, and the text-analysis path shows the status sentence instead of a raw JSON row.
- **"No image path" is a failed analysis**: with an image attached, a conclusion claiming the image or its path never arrived (`图片路径未提供`, `image_path: "unknown"`, …) is refused instead of landing Completed; "device detections not provided" next to a real analysis is not.
- **The task definition is not the agent's to rewrite**: knowledge hints send new findings to a separate file instead of inviting an update of `task-understanding`, and a missing mission is put back on top of whatever the agent wrote there. A mission that cannot be matched is repaired for the prompt only.
- Last-line exact `Verdict:` protocol only — no lexicon, substring, bare-label, or backtick-stripped auth.

### Fixed — chat / context
- **Latest feedback is tracked by lineage**: a per-call stamp on the newest tool result replaces the shape fingerprint, so an older same-named tool or an identical JSON body no longer stands in for a dropped write.
- **A stored tool result no longer reads as 180K tokens**: the history estimate prices a tool call's stored result only as far as the 120-character preview that is actually sent — the full body was already counted in its tool message. One 273.9KB `device history` output (slimmed to a `$cached:` pointer in its tool message, raw in the call record) priced a 7-message history at 180K tokens: the hard budget evicted all of it, the turn and the next three went out without tools, and because each trimmed request then billed under 35% of the window, auto-compaction never ran (T4, 2026-11-23).
- **Chat input suggestions no longer read every session's history**: `GET /api/suggestions` looks at ten session titles but used the full listing, which loaded each session's whole history twice (a count and a 50-character preview) — all 81 of T4's sessions, 300KB tool results included, per keystroke. It now uses the light listing, and the full listing itself counts without deserializing and reads only a session's opening messages for the preview.
- **A tool call's record stores the same slimmed result as its tool message**: the call record on the assistant message kept the raw body although nothing reads more than a 120-character preview of it, so a 273.9KB output stayed in `sessions.redb` and in the history the browser loads at full length.
- **First-call degrade is no longer silent**: a turn whose first request goes out without its newest tool feedback gets the same one-time system note as later rounds (the flag travels with the turn, not on the interface every session shares); it used to degrade silently and the model narrated tool calls instead (T4 follow-ups "没有发送 重试一下" → "继续").
- **Honest fallback summaries**: write receipts are bound to the user-stated destination — reads, command catalogs, and writes to the source device no longer read as "platform accepted the write"; `failed=false` without `success=true` is an unknown outcome, and a pure Q&A digest carries no write/display status section.

### Fixed — telemetry / frontend
- **Stable history pager**: device detail converts a cursor page's remaining count back to the whole-window total; the pager lost a page per "next" and vanished on the last one.
- Image-history cache keeps the full page of URL/path frames; only heavy base64 payloads truncate to the newest 5.
- Tools catalog table fills the page width.

### Test
- **Judgment gate**: backend text shape (appended tool-call array), inline text-protocol calls, whitespace / quote / escape command variants, quoted parameter text passing while a real send still needs a verdict; two-round empty-content send; the mock LLM can mirror the backend text shape.
- **Context and paging**: auto-recover keeps user messages verbatim and drops the oldest whole; sparse series offset past 100 (storage + devices); `resolveTelemetryPageTotal` cursor conversion.
- **Judgment agents on event images (T4 Dongpingshan wording)**: task-understanding Mission sync and parsed-intent reset on prompt edit (an operator's section filed next to the mission survives it, a previous prompt with headings is taken out whole, a section that no longer matches leaves the file untouched), Mission repair before inlining and after an agent overwrites it, an operator's note under a stale mission never written over; no execution journal; first-call degrade note announced once and absent on an intact history; a T4-shaped history (raw 310K-char call result next to its `$cached:` pointer) keeps all 7 messages and its tools; session listing counts and previews a stored history without loading it (300KB tool result included); a call record equals its slimmed tool message; judgment prompt shape; web tools off by default and refused when invented; inline "no image path" claims refused while honest analyses and absent device detections pass; the mock LLM records advertised tool names.
- `python3 scripts/extract_changelog.py --version 1.3.3 --check` gates this section.

## [1.3.2] - 2026-11-22 — Agent/CLI reliability, vision false-success, upgrade gate

Post-`v1.3.1`: DomainCommandContract 10-domain expansion, multimodal vision false-success refusal, onboarding/redirect/status steering, CLI optional extension ids + dashboard failure-circuit, SoftAP UI stays cut. Product version **1.3.2** across Cargo/Web/Tauri/locks. Extension SDK stays **0.8.1** (unchanged).

### Upgrade notes
- `neomind extension status` / `logs` accept a missing `<id>` (list / tip) instead of clap `missing_required` — agents that probe extensions bare no longer burn rejected_args.
- Multimodal / MiniCPM agents that echo "Vision tool not available" (or peer false-success markers) while image evidence is present are refused as failures — no more Completed journals laundering vision misses. Honest dark/blur/night frames that say "无法识别" without a vision-tool marker are no longer treated as vision failures.
- SoftAP Add Device tab remains hidden (`CT_PROV_SOFTAP_UI_ENABLED=false`); BLE + Manual/Auto stay the shipping paths.
- In-place data-dir upgrade from 1.3.1 → 1.3.2 is verified via `scripts/verify-upgrade.sh` (STRICT_DATA_DIR, private ports, real auto_auth + post-upgrade seed re-read).
- Skill create rejects non-ASCII ids early with an actionable error; `POST /api/skills` returns HTTP 400 (not 500). There is still no `neomind skill` CLI — manage skills via the skill tool or Web UI.
- `neomind rule create --name … --body '{…}'` is accepted: missing JSON `name` is filled from `--name`; matching names pass; conflicting names error clearly.

### Added
- `DomainCommandContract` expanded to **10** business domains (aligned clap / PRIMARY_JSON_SPECS / capability / intent write fingerprints).
- `scripts/verify-upgrade.sh` for Gate G6 in-place upgrade acceptance (isolated data dir + seed round-trip).

### Fixed — agent / vision
- Refuse multimodal vision false-success when conclusion markers claim vision unavailable despite embeddable image evidence; Dongpingshan cases added.
- Vision negation phrases ("无法识别" / "unable to analyze") only veto inline success evidence when a vision-failure marker is already present — night/black/blur reports no longer false-trip the 3-strike shutdown.
- Status questions steered to `latest-execution` first; unbound create steered away from focused default; list/read/delete foreshadows covered for NM-250 continue; guided MQTT onboarding forced to `device create`; second onboarding redirect after ignore allowed.
- BM25 / redirect / vision-marker clearances; success_rate self-heal; empty-event skip; promise bounds; transform scope case; tauri clippy leftovers.

### Fixed — CLI / intent / skills
- Global `--json` accepted as `--format json` alias; `widget -o` and `set-retention --enabled=true`; hyphen values on rule `--threshold`; bare `transform --scope` rejected to stop create wedges; `invoke --prompt` banned with foreshadow cover.
- Optional `extension status|logs` id; dashboard `create|update|add-components` `--components` collapsed in failure-circuit fingerprint (same class as transform `--code` churn) to kill 600s rewrite timeouts.
- Empty `agent list` exemption matches `"agents":[]` only — a same-turn `device list` with `"total":0` no longer skips `agent_conclusion_redirect`.
- Skill registry validates ASCII id charset before insert; SkillTool documents YAML frontmatter / id rules and that no `neomind skill` CLI exists.

### Fixed — frontend / desktop
- SoftAP UI flag stays `false`; contrast AA + vitest green on tip.
- Desktop/tauri clippy leftovers cleared.
- Chat overlay: model picker and `@` mention popover stay above the composer; mobile fullscreen workspace no longer clips the bottom; composer auto-grows with keyboard-safe bottom padding.
- Drawer / System strip bottom fade overlays removed so content is not soft-masked at the edge.

### Test
- Vision path honest dark/blur negatives + NM-331 tool-missing positives; optional extension id + dashboard failure-circuit collapse; rule `--name`+`--body` merge; skill Chinese-id early reject; empty-agent-list poison guard.
- IoT crate tests 0-fail; upgrade verify script asserts product version `1.3.2`, CLI auto_auth without `NEOMIND_API_KEY`, and post-upgrade seed-6 re-read.
- `python3 scripts/extract_changelog.py --version 1.3.2 --check` gates this section.

## [1.3.1] - 2026-11-20 — Full-stack Agent/CLI/API harness optimization, BLE provision fixes

Post-`v1.3.0` release: full-stack harness hardening across `neomind-core`, `neomind-storage`, `neomind-api`, `neomind-cli-ops`, `neomind-cli`, and `neomind-agent` (P0/P1/P2), plus CT-Prov BLE credential/external-broker/display-name fixes, EK410 wrap copy, and Chat「执行过程」panel UX (NM-310). Product version is **1.3.1** across Cargo/Web/Tauri/locks. Extension SDK stays **0.8.1** (unchanged). `v1.3.0` stays at `8579edbb`.

### Upgrade notes
- BLE provision against NeoMind’s auth-enabled embedded broker now mints a device-scoped MQTT username/password into `config.set` (empty creds still omitted when auth is off).
- Choosing a NeoMind-subscribed external broker in BLE provision binds the device to `external-{id}` / `internal-mqtt` with matching host/creds/`mqtt_broker_id` so topic maps match the bridge NeoMind already owns.
- `extension install` / `uninstall` / `get` now run through the HTTP API by default (same path for CLI and in-process agent dispatch); pass `--offline` for local-directory mode.
- Persisted write-operation status is now queryable via `GET /api/v1/operations/:id` / `GET /api/v1/operations` and `neomind operation get <op_id>` / `neomind operation list`.

### Added
- Lightweight `DomainCommandContract` registry in `neomind-core::command_contract` covering 4 core business domains (Device `control`, Rule `create`/`update`/`test`, Dashboard `create`/`update`/`add-components`/`update-component`/`remove-components`, Agent `create`/`update`/`invoke`) aligned across `PRIMARY_JSON_SPECS`, `capability`, `ShellTool`, and `intent` write fingerprints (P2-1).
- Persistent operation ledger query endpoints (`GET /api/v1/operations/:id`, `GET /api/v1/operations`) backed by `SessionStore` + live `SessionManager`, read-only CLI `neomind operation get <op_id>` / `list`, and `Unknown` → terminal (`Succeeded`/`Failed`) `TaskState` reconciliation syncing `_new_operation` tool exposure (P2-2).
- Per-target write receipt aggregation by `(target, operation_id)` and structured `SystemGoalStatus` hard-fact block injection into normal follow-up, forced summary, and empty-reply recovery prompts whenever failures, partial failures, unknown ops, or incomplete goals occur (E4).
- Explicit `DispatchContext` (`api_base`, `api_key`, `output_format`) for concurrent-safe in-process CLI dispatch with zero `std::env::set_var` on async hot paths (P1-1).
- Mechanical anti-drift unit scanners locking `DomainCommandContract`, `PRIMARY_JSON_SPECS`, `DOMAIN_INDEX`, builtin skill examples, and `capability.rs` fail-closed classification against the live `Args::command()` clap tree (P2-3, P2-1).

### Fixed — harness / agent / CLI / API
- Release CI gate on `v1.3.1` tip: clippy `-D warnings` failed on `option_as_ref_deref` (history image paths), `too_many_arguments` (`compute_history_budget*`), and an orphaned doc-comment above `reject_ephemeral_static_fields`; cargo-audit failed on lettre 0.11.22 (RUSTSEC-2026-0560..0565) → `as_deref()`, allow-list the budget helpers, reattach widget-type docs, bump lettre to 0.11.24.
- Spark / text-only primary chat: uploaded images stayed on disk but follow-up turns lost tool-usable context → session album (`img_N` → `/api/images/…` + captions) injects into the system prompt with a **bounded** recent-entry block (paths + user text + captions; older rows omitted); NM-231 strip annotates durable handles before hydrate; companion captions persist on message images; delegation copy tells the model to pass paths to vision/OCR instead of “images are not accessible”; multimodal stream path no longer double-calls MiniCPM.
- CLI-only / HTTP `extension invoke` and direct extension tools forwarded hostless `/api/images/...` refs into the child process (unreachable externally) → host materializes refs to raw base64 **only on declared image input params** (`image`/`images`/`image_base64`/…) **after** PreparedInvoke claim and **before** IPC; prose fields (`prompt`/`notes`) that equal a path stay untouched; mint/fingerprint keep the short reference (NM-314).
- Structured shell `params` rejected JSON arrays on `dashboard add-components`/`remove-components`/`create`/`update`, mapped `transform create` to non-existent `--input`, and omitted `message channel-update` → `params` now accepts both object and array validated per command contract with unified `{command, params}` examples (P0-1).
- Multi-layer `ApiResponse`/`CliResponse` nesting, HTTP 200 business failures, process-global `INDEX_INJECTED`, and subprocess `--help` concatenated onto JSON `stdout` → `ApiClient` unwraps envelopes and fails on nested `"success": false`, help renders in-process into a separate `usage_hint` field, and domain index state is session-scoped (P0-2, P1-5).
- `extension logs`/`config`/`validate` and `push logs` triggered mutating write-gates, host-meta tokens downgraded read-only classification, and pre-submission syntax/400 errors locked into `PreferKnown` → read-only allow-list completed, host-meta stripped before classify, and pre-submission rejections settle as `OperationStatus::Rejected` without locking retry (P0-3).
- Failed shell commands emitted `ToolCallEnd(success=true)`, `{{CURRENT_TIME}}` broke KV-prefix cache mid-prompt, and skill section loads were dropped by id-only dedup → `ToolCallEnd` emits `effective_success`, turn-pinned time appends at prompt tail, and skill dedup keys on `(skill_id, section)` (P0-4).
- Stale `--type`/`--adapter` API hints, shadowed `recovery_hint` branches, contradictory pipe docs, and broken builtin skill commands cleaned up (P0-5).
- Five overlapping tool gate/cache layers, dual-copy skill injection, split text/multimodal loops, and tool-bearing empty-reply retries → converged onto two-layer canonical read-cache + `OperationLedger` gating, single-copy `tool`-history skill loading with action-exit hints, unified `drive_react_stream` for text + multimodal, and tool-free `chat_stream_summary_for_task` recovery (P1-2, P1-3, P1-4).
- Redundant pre-create HTTP validation hops in `message channel-create` removed in favor of server-side validation hints (P1-5).
- E4 `SystemGoalStatus` receipts kept superseded preflight `Rejected` rows after lock-free retries → fold Rejected when the same business identity later reaches a real outcome (stops false `partial_failure` after successful retry).
- Turn-end `incomplete_action_note` fired on read-only asks that only mentioned negated mutations ("不要修改配置") → action detection ignores negated verbs while still catching mixed "create …, don't modify …" requests.
- Clap `usage_hint`, device-control recovery copy, and message-channel 422 hints still pushed quote-fragile `--set`/`--components`/`--config` strings first → prefer Chat/shell structured `params` as the primary retry example.
- Built-in tool schemas bloated `toolTokens` (~8k est) and JSON punctuation was over-counted → flatten `image_edit`, slim tool prose, JSON-aware tool-definition estimate, and hide unused `vision`/`image_edit` on small windows (S1-1).
- Hard CLI/API mismatches: `widget market-install` sent `id` instead of `component_id`, `llm list` `_tags` read wrong capability keys, `device history --time-range` silently fell back to 24h, `connector list` missed `brokers` fields, bad JSON configs were silently wrapped → fixed with hard errors and honest docs (S1-2).
- `system info` advertised MQTT attach tutorials, forged connected counts, swallowed upstream errors, and read wrong `messages` key instead of `SystemStats.alerts` → aggregates real stats/health/llm/extensions/mqtt/network with `degraded`/`errors` and reads `alerts` (S1-3).
- Intent heuristics false-fired on `address`/`已安装`/`安装路径`/`history`/`Tips:` and missed later CJK verb hits or crossed clause punctuation → English word boundaries, multi-hit Chinese aspect/noun exclusions with punctuation-bounded lookback, wider negation, greeting/colon fixes (S1-4).
- `dashboard update-component` usage tips elided required `<ID>`/`--component-id`, `dashboard get` hid grid facts inside write tutorials, and `dashboard-management.md` had an unclosed bash fence → full required-arg tips, Usage-first help, structured `data.grid`, clean resize example (S1-5).
- Read-only CLI successes no longer attach write-leading `suggestion`/`Next: call` tutorials; empty/truncated/error recovery tips remain (without nonexistent `--limit`); quoted `--params`/`--body` tips prefer structured `{command,params}` (S2-1).
- Device/extension/agent/rule/transform/push lists expose honest totals, 4-state fields, crash/error/disabled flags without optimistic `enabled` defaults; `get`/`list` store fallback distinguishes disabled `"Stopped"` from `"Failed"` extensions; never-seen device health returns null `last_seen` (S2-2).
- `neomind health` / `system health` / `system stats` run in-process via API JSON with `health` indexed in `DOMAIN_INDEX`; `logs --since` filters RFC3339 lines including `mo`/`month` units (S2-3).
- Fourteen admin rejection sites return HTTP 403; `AgentDefaultsRequest` is partial `Option` PUT; frontend-component `/market/list` network errors return HTTP 502 ErrorResponse while `/updates` degrades with HTTP 200 `{error:"network_error"}` (S2-4).
- Non-stream system prompt stops re-embedding full tool descriptions; `<= 16_384` contexts keep 1 recent history image, `> 16_384` keep 2 (S2-5).
- Small context windows use a Light/Balanced/Standard tool exposure profile keeping 8K first-round `toolTokens` under 1800 while keeping `vision` reachable on `Light` when VLM is available and no images are inline (S3-2).
- `compute_history_budget` summed all unfiltered tools with legacy `estimate_tokens`, inflating 8K tool overhead into `ZeroBudget` and stripping all tools on Turn ≥ 2 → shares profile-filtered `estimate_json_schema_tokens` (Light/Balanced/Standard) and EWMA calibration with prompt overhead so 8K multi-turn keeps exposed tools.
- Prompt-token estimates include attached `tools_input` schemas on both text and multimodal stream paths, pass real `has_user_images` to breakdown calibration, and track measured `prompt_eval` via per-backend/model EWMA factors clamped to `[0.65, 1.35]` (S3-3).
- Shell `extension invoke` with illegal / quote-stripped `--params` silently skipped PreparedInvoke mint and later reported case-c "PreparedInvoke missing" → attach now WARNs + surfaces structured-`params` guidance; bind distinguishes never-minted vs canonicalize-stripped tickets; bare `--params {"k":"v"}` keeps JSON string quotes so small models can mint (NM-302).
- Parallel `dashboard add-components` / `remove-components` / `update-component` / `update` used lock-free RMW and silently dropped sibling writes → mutate inside one redb write transaction; API rejects ephemeral component `data`/`label` keys and points to `data_source` (NM-309).
- Invented CLI `--params` on commands whose primary JSON flag is `--components`/`--set`/`--ids`/`--body`/`--config`/`--input` only showed clap noise → shell recovery points at structured `params` + the real flag (NM-309).
- `parse_json_arg` failures were bare serde messages → line+col `Near:` snippet (serde column = UTF-8 **byte** offset, char-boundary aligned) + brace/batch hints ("add only 1–2 components") for large arrays (NM-309).
- Skill section thrashing after overview stayed soft-`already_present` only → per-section dedupe for exact `(id, section)` repeats; first loads of different sections after overview (e.g. 数据源绑定) always return full chapters — never hard-gate unread sections (NM-242 / NM-309).

### Fixed — CT-Prov / BLE provision
- Auth-enabled embedded broker resolve no longer leaves username/password empty — mint on `resolve_only` and write them in `config.set` (empty-omit for auth-off / blank external fields).
- NeoMind-broker selection copies host/creds into the device write, registers on `external-{id}` / `internal-mqtt`, and records `mqtt_broker_id`; disabled brokers stay out of the dropdown.
- BLE provision display name is now editable and shown in the discovered device list.

### Fixed — devices
- Device downlink image params are capability-gated by name: `url`/`display_url`/`image_url`/`src`/`href` become absolute `{advertise}/api/images/...` via `NEOMIND_SERVER_URL` → `NEOMIND_PUBLIC_HOST` → primary LAN IPv4 using the **actual listen port** (recorded from `local_addr().port()` after bind / `NEOMIND_PORT`); loopback **hosts** are rejected even when set via `NEOMIND_SERVER_URL=http://127.0.0.1:…` or `NEOMIND_PUBLIC_HOST=localhost` (not just the Localhost source enum), with an actionable “configure a device-reachable URL” error (never data-URL; never silent relative); other image params still embed data-URLs — Chat/tool-to-tool keep relative refs (NM-314).
- EK410 `render_text` description/help documents width-based auto-wrap + scale shrink instead of a hard 10-line cap.

### Fixed — chat / web
- Chat「执行过程」: stays expanded while streaming, auto-collapses when the turn completes; R1/Rn round chrome removed; inter-round gap matches intra-round row spacing (tool / thinking / inter-round notes still differentiated) (NM-316).
- Chat「执行过程」expanded panel: scannable tool rows prefer audit `description`, thinking collapses as `思考 · N 字`, inter-round notes show muted inline (not disclosure), and device-delivery subtitle only when structured `delivery`/`delivery_note` exists (NM-310).
- Streaming assistant markdown drops the blinking caret rehype inject; waiting dots use `motion-safe:animate-pulse`; message enter fade removed; user bubble max-width and composer dock horizontal padding tightened.

### Test
- Anti-drift tests for `DomainCommandContract`, `PRIMARY_JSON_SPECS`, `DOMAIN_INDEX`, builtin skills, and `capability.rs`; E4 multi-target partial-failure `SystemGoalStatus` injection tests; `GET /api/v1/operations` auth + in-process CLI dispatch tests; `operation get` `Unknown` → terminal reconciliation tests; `ToolCallEnd`, KV-tail time, single-copy skill, multimodal `drive_react_stream`, and BLE provision tests.
- Stage 1 gates: builtin toolTokens ≤3200 / `image_edit` ≤450; `device` time-range multi-unit parse; `system info` truthful/degraded mocks + 10 offline Webhook device `mqtt/status` & `stats/system` tests; 40+ intent adversarial cases including multi-hit CJK and clause punctuation; `update-component` usage_hint required-arg shape + `dashboard` grid summary.
- Stage 2 gates: RO success `suggestion.is_none()`; device pagination/truncation honesty + never-seen `last_seen` null health; extension fallback `"Stopped"` vs `"Failed"`; health in-process JSON + `logs --since` duration/RFC3339 tests; `16_384` image-history boundary; 14 admin Forbidden (403) handler tests + `AgentDefaultsRequest` partial PUT + `market_list_handler` 502 test.
- Stage 3 gates: `cli_api_contract` fixture suite covering 15 domains including `auth`/`data`/`api-key` and wrapped `/mqtt/status` & `/mqtt/broker-config` (S3-1); Light/Balanced/Standard tool-profile + `Light` `vision` reachability + Light `toolTokens` <1800 + 8K multi-turn history-budget & Turn-2 wire-capture tests (`compute_history_budget_8k_uses_light_profile_and_avoids_zero_budget`, `minicpm_8k_multiturn_keeps_light_profile_tools_on_turn_2`) (S3-2); prompt-token EWMA clamp/update math + tool-inclusive calibration regression test (S3-3).
- NM-302 PreparedInvoke params gates: bare `--params {"city":"xiamen"}` tokenize/mint, illegal `{city:xiamen}` attach `HOST_ATTACH_ERROR` + structured-params tip, structured `params` mint→restore→bind, bind never-minted vs case-c wording.
- NM-309: parallel `mutate_dashboard` append regression; invented `--params` recovery tips; JSON parse readability/batch hints (incl. Chinese UTF-8 byte column Near); skill per-section dedupe without hard-gating unread sections.
- NM-310 / NM-316: TurnTimeline / ThinkingBlock / toolCallUtils vitest (34).
- NM-314: `materialize_internal_image_refs_in_value` resolves `/api/images/` only on declared image keys + strips image-field data-URIs; prose path strings untouched; missing refs fail closed; HTTP prepare→execute and ExtensionTool claim-then-materialize paths covered.
- NM-314: device outbound `url` → absolute HTTP via advertise fallback (`NEOMIND_SERVER_URL` / `NEOMIND_PUBLIC_HOST` / LAN + post-bind listen port); loopback hosts rejected for devices; `PUBLIC_HOST` appends listen port only when the input has no explicit port (no `host:9444:9375`); unparseable candidates skipped; `image` still data-URL.
- Chat session album / NM-231 strip: `session_album` build/format/resolve + bounded album prompt block + durable-path annotate-before-hydrate + text-only `messages_to_api` path fold-in (llama.cpp + OpenAI).

---

## [1.3.0] - 2026-11-18 — CamThink CT-Prov BLE provision, MQTT attach honesty, chat @-references, evidence surfaces

Edge-AI capability iteration merged to `main`: CamThink CT-Prov/1 BLE onboarding, honest MQTT attach/identity, inline @ mentions through contentNodes, honest automation/device/agent status surfaces, and offline eval freezes (Plan E/F). Product version is **1.3.0** across Cargo/Web/Tauri/locks. Live Plan E 9/10, tip 138, Appliance, and 5-person usability remain open.

### Upgrade notes
- **CamThink CT-Prov hard cut:** add-device BLE provisioning now speaks CT-Prov/1 only (GATT service `7B1E0001-…`). Old JSON-on-GATT / ESP protobuf (`0xFFFE` / `0xFF53`) firmwares can no longer be provisioned — flash CT-Prov/1 first. SoftAP HTTP transport (`POST /api/v1/ctprov`) remains in-tree, but the SoftAP **AP** tab is deferred/hidden (`CT_PROV_SOFTAP_UI_ENABLED=false`); shipping add-device paths are BLE + Manual/Auto. MQTT draft **auto** discovery is unchanged and is not SoftAP.
- CT-Prov MQTT provision accepts a **custom** broker (`broker_id: custom`) and writes the full mqtt section (host/port/TLS/creds/topics); incomplete optional cellular/webhook sections are pruned before `config.set` instead of sending stub payloads.
- Chat tools converge on CLI: dedicated `query_conclusion` / `run_now` / `device_command` model entries are removed; those capabilities stay available via `neomind …` shell/CLI (old sessions still rehydrate the three names).
- Builtin llama.cpp runtime pin moves **b12024 → b12359** (= llama.cpp **v1.0.0**, 2026-11-13) for official-asset platforms **and** Jetson / Linux-x64-CUDA self-hosted pins (Orin sm_87 + Tesla T4 smoke passed; SHA-verified). Semver tag `v1.0.0` ships binaries under nightly build `b12359`; NeoMind keeps the `bNNNN` cache/URL shape. `--defrag-thold` was never used by NeoMind; spawn sampling flags (`--temp`/`--top-p`/`--top-k`/`--min-p`/`--repeat-penalty`) unchanged.
- Chat composer can attach typed `@` mentions via server search (`GET /api/mentions/search`) and send-time resolve (`POST /api/mentions/resolve`); invalid refs stay in the draft marked invalid instead of silently dropping.
- Messages may carry ordered `contentNodes` (v1); old `references` preamble path still works for prior clients/sessions.
- Transform **Test** is honest: failure / no-output / partial / unverified are distinct; a non-empty unverified set is never a plain green success.
- Rule detail adds a read-only **why not triggered** explain panel (condition values, age, duration, cooldown, last run, unknown).
- Device command UI shows a delivery ladder (adapter received → extension received → device ACK → physical effect); tiers never advance without evidence; summary collapses to a one-line status.
- Agent execution detail shows evidence panel (input time / output / action results / failure node); missing fields render as unknown, not guessed success.
- Dry-run Transform policy: legacy Extension ops stay gated; caught dry-run invoke is host-flagged; MultiOutput Production nested Extension tests do not pretend Production ran.

### Added
- CamThink CT-Prov client library (`web/src/lib/ct-prov/`) with BLE (+ SoftAP transport kept for later), rewritten BLE provision wizard (step bar, TLS/divider, dismiss, webhook/cellular fields, Rescan/stepper/footer polish), and shared session path info→capabilities→config.set→close then existing two-phase `/devices/ble-provision` register.
- Custom + complete CT MQTT broker fields in provision (`broker_id: custom` / full mqtt section) and device-type `ct_prov` metadata (`model_code`, SoftAP host/SSID families, `supported_discovery`) on NE101/NE301/NE302/EK410 plus built-in `ne503_camera` so CT-Prov register no longer 400s on NE503.
- EK410 eink preview frame metrics (seq/crc/source/base64 BMP) and higher `render_text` scale ceiling.
- Skill-routing metadata + progressive skill load / slim harness context; builtin skill bodies overview-first; injection honesty for skill-routing workflow.
- Inline-@ editor prototype at `/dev/inline-at` (`InlineDoc` model) plus production ChatComposer mention search, type filters, load-more, IME Enter guards, and listbox/option/tablist ARIA.
- `contentNodes` v1 in-place protocol on HTTP/WS/image paths; draft persistence in localStorage; hard 400/Error on oversize.
- Production chip composer sends `contentNodes` (text + trailing refs); SessionMessage/AgentMessage persist `contentNodes`/`contentVersion` for history reload (legacy chips synthesize nodes when nodes omitted).
- Production ChatComposer uses TipTap Mention for true in-sentence `@` (duplicates allowed); hosts without mention handlers keep the textarea path.
- History / optimistic user bubbles redraw inline mention chips from persisted `contentNodes`; pencil “reuse in composer” restores ordered nodes for fix-and-resend (invalid-send also saves the draft).
- Headed Playwright mention a11y suite (`mention-a11y.spec.ts`): prototype+chat listbox/ARIA/axe, history chips, touch-emulated mobile taps (mocked API; physical touch / VoiceOver / 5-person still open).
- Chat skill bodies (transient tool loads + pinned) share a total estimated-token budget (`ctx/8` clamped 2k–6k); later guides truncate or skip instead of zeroing history.
- Each new user turn clears transient skills while G2 `TaskState` (Continue / Correct / Cancel / write fingerprints) survives; multimodal applies directives before the first LLM call.
- G2 mutating write gate at chat tool dispatch (`may_execute_write` / `record_successful_write` for shell mutations + file/image writes; former `run_now` path now via CLI).
- Rule explain API/UI (`GET /rules/:id/explain` surface in Rule detail).
- Command delivery ladder UI + Agent execution evidence panel (`stop_reason` / `tokens_used` DTO plumbing + `deriveAgentExecutionEvidence`).
- Eval foundation: fixture `case_precheck`, `seed-main-objective`, Plan E detection-chain preregister (5×zh+5×en, ≥9/10 gate), Plan F 48-scenario catalog + 24/12/12 splits + pairing gates (`test_business_capability_48`).

### Fixed — CT-Prov / BLE provision
- SoftAP **AP** tab stays hidden until SoftAP Wi‑Fi scan iteration; BLE wizard ships with Manual/Auto parity heroes and calm copy (no invented SoftAP scan UX).
- Web Bluetooth UUID lowercased; discovery uses `namePrefix` **OR** `services` filter so Chrome lists CamThink devices again (Service Data ADV).
- BLE scan window ~30s with progressive multi-device list; BLE session released on navigation; discovery drafts cleared on BLE register (NM-225).
- `config.set` timeout raised; Wi‑Fi associate failures mapped to operator copy; incomplete cellular/webhook/wifi|halow stubs pruned; webhook/cellular writes skipped when disabled or blank APN.
- Required-field markers + validate optional sections only when enabled; cellular APN optional on Apply; `wifi_init` scan failure clarified as manual-SSID path.
- Tauri sandbox Bluetooth entitlement + peripheral usage string so desktop BLE permission prompts are honest.

### Fixed — MQTT attach / identity
- Central shared-topic identity resolver; P1/P2 identity bind, approved-mismatch gate, delete-cache, and Unverifiable/Conflict drafts stay visible instead of silent drops.
- Unified association bind with honest subscribe result; confirm-attach updates config and validates identity; pending-assoc approve blocked until real identity.
- SUBACK gates draft consume (pending vs confirmed); session-ready vs queued client; dual-fail pending persist; no fake subscribe / legacy 1:1 attach residuals closed.
- CT-Prov auto-learn gated on target approved identity; MQTT topic associates to the registered device; downlink auto-learn + SSID spaces + escaped password redaction.
- Ordinary approve honesty + unified subscribe path; pre-enqueue cancel drops Absorb; approve retry updates type.

### Fixed — chat / agent / web
- GoalStatusCallout hides default “ended normally” / N/A session-footer noise; keeps abnormal/incomplete callouts.
- Agent refuses tools when the outer window drops the latest feedback; multimodal deny on all paths; canonical write fingerprints + restore migration hardening.
- Chat draft/send lifecycle: MessageReceived after save, safe draft hydrate, rollback accept bound to history generation/Turn; TipTap contentNodes no longer kill CJK IME.
- Mobile chat workspace drawer (wider, shortcuts on top, mention list scrollable, composer actions clickable while expanded); mention chip contrast / compact multi-@ tokens; empty context dash hidden beside usage ring.
- Chat send button stays circular and quieter while in-progress; rule execute actions use device ParameterForm; dead server-born dashboards no longer resurrect into 404 loops.

### Fixed — transforms / residuals
- Host flag for caught dry-run invoke; MultiOutput Production nested Extension tests report nested outcomes honestly.
- Legacy Extension ops gated behind dry-run Pure policy (no silent Production side effects from Test).
- NM-160–170 / residual surfaces: Unicode safety, WS reject terminal, shell argv, test-code dry-run, FE races, placeholder 0.0, persist ref cap, tool compress, transform blocked marker / fail warnings / preprocess gate, inline-at DEV gate, extract_object ASCII, Reference no-zero, explain/confirm/budget/draft/ref cleanups.

### Fixed — Docker / llama-server appliance build
- Dockerfile llama.cpp pin was still **b10545** while the product pin is **b12359**; cmake failed building `llama-server` because the HF prebuilt llama-ui archive lacks `workbox[hash].js` (gmake only showed the final `llama-server` rule). Appliance stage now builds **b12359** with `-DLLAMA_BUILD_UI=OFF -DLLAMA_USE_PREBUILT_UI=OFF`, matches `build-llama-server.sh` AMX/armv8.2 flags, and `check_llama_pin_sync.py` covers the Dockerfile tarball tag.

### Test
- Mentions search/resolve + ChatComposer/IME/InlineAt vitest; Transform test-status; Rule explain; command delivery ladder; Agent evidence derive; Plan E acceptance units; Plan F `test_business_capability_48` 7/7.
- contentNodes persistence + chip→nodes vitest; SessionMessage camelCase round-trip; pending-node attach; mutating write fingerprint + task_continuity 10/10.
- TipTap inline-mention docBridge + ChatComposer TipTap vitest (35 in the TipTap/protocol/inline-at suite).
- History contentNodes chip redraw + reuse + normalize aliases: ChatMessages / contentProtocol / messageUtils vitest (54 in the TipTap+history suite).
- Headed Playwright mention-a11y 6/6 (`npm run test:e2e:mention-a11y`); 5×4 usability not executed.
- Skill total-body budget unit tests (scale/clamp, append plan, 15-guide cap) 4/4.
- Skill-clear + TaskState continuity tests (continue/correct/cancel/write recovery) — `task_continuity` 14/14.
- CT-Prov / BLE / MQTT attach suites (config prune, Web Bluetooth OR filter, draft clear on BLE register, association bind / SUBACK / identity) plus skill-routing workflow harness + bilingual cases.
- Offline only for E live 10-run and F tip-138 / Appliance — not claimed in this release entry.

---

## [1.2.11] - 2026-11-14 — bill-first compact, honest device command forms, meter UI hygiene

### Upgrade notes
- Truncation-driven LLM auto-compact needs ≥35% billed prompt occupancy (soft >60% path unchanged). `prompt_tokens` of `0` / `u32::MAX` never auto-compacts; omitted usage plus real history truncation still can.
- Invalid End meters are omitted from `tokenUsage` / the context ring; a prior valid measurement is kept instead of painting 4294967295.
- Standard device uplink that fails JSON parse is dropped (no synthetic `value` metric); undeclared object-shaped `value` rows stay hidden on device detail.

### Fixed — chat compact and meters
- **Bill-first auto-compact + evidence-only summaries**: trunc bypass floors at 35% billed occupancy; soft >60% unchanged; garbage `0`/`u32::MAX` meters rejected for compact; missing usage (`None`) with real truncation still compacts. Streamed invalid meters stay on AgentEvent `End` for the gate but never enter UI `tokenUsage` or `TokenUsage` totals (MAX+completion no longer wraps). LLM digests that leak compressor meta, lack section headers, exceed ~720 chars, or cite none of the dialogue evidence needles fall back to the deterministic digest; summary feed caps raised to 800/500 chars.
- **Context ring refreshes immediately after compact**: compact / `ContextCompacted` return a post-summary `tokenUsage` estimate so the UI can set `lastTokenUsage` instead of clearing to pending.
- **Manual compact no longer uses `u32::MAX` as a sentinel** that could poison downstream meter consumers.

### Fixed — devices and command forms
- **Command dynamic forms send the typed payload**: `/devices/:id/current` returns full command defs; the UI normalizes enum / MetricValue wire shapes and validates before submit; DeviceService coerces Enum / Array / Binary so payloads no longer pick up JSON `Display` quotes.
- **Extension / schema command types map correctly**: JSON Schema `number` → float; TitleCase and enum/array object `data_type`s normalize in the UI; `allowed_values` and `validation[]` are enforced; dispatch≠ACK copy clarified.
- **Untyped Array params infer element types** from JSON (`[1,2]` → integers); tagged `{Array:[…]}` / `{Binary:…}` defaults unwrap recursively for the form.
- **Command Length rules count Unicode scalars** (Rust `chars().count()` / frontend `[...s].length`); ParameterInput drops native `maxLength` (UTF-16) so emoji under `max=5` are not cut early.
- **Bad standard uplink JSON is dropped** instead of inventing a synthetic `value` string; device detail keeps legitimate auto-extracted scalars / arrays / `"[ready]"` and hides only undeclared JSON **object** dumps.
- **Shell device-control recovery teaches `--param`**: ShellTool description and clap hints align with the onboarding `--param` contract so flat `--key` guesses self-correct.

### Fixed — web chrome
- **Button `size=sm|icon` compact heights survive `sm:` breakpoints**: bare `h-6`/`h-7`/`h-8` no longer lose to `sm:h-9`/`h-10` via twMerge; matching `sm:h-`/`sm:w-` overrides pin the compact size on desktop.

### Test
- Bill-first trunc floor (35%) + evidence-only summary / digest-fallback unit tests in `summarization` (`auto_summarize_gate`, `trigger_meter_smoke`, meta-leak / grounded accept); unknown-usage+trunc compact; sessions first-turn pressure at 35%; End UI omits invalid meters; `TokenUsage::new` / `generate_to_completion` skip MAX in totals (MAX+`abcd`).
- Device `is_legacy_value_dump` / Unicode Length / untyped Array + tagged Array unwrap (API/devices + vitest `commandParams` / ParameterInput); frontend `plausiblePromptTokenMeter` + End MAX does not replace a prior valid meter.

---

## [1.2.10] - 2026-11-13 — context-safe tool history, truthful telemetry pages, headless VLM, and mobile chrome polish

Frozen 138-case gate (Mac, Spark-1.7B): **97/138 (70.3%)**, identical to the 1.2.7 baseline and within the ±8 noise band of the R1 token+pagination arm (99/138). A withdrawn CJK/digit rate calibration that scored 88/138 is pinned out by `revert_parity`.

### Upgrade notes
- Single-metric telemetry `pagination.total` is now the exact point count in the queried range (was the fetch cap, often `page_size × 2`). End-of-series detection must use `next_cursor` / page length, not “total equals the fetch cap”.
- Multi-metric telemetry queries omit top-level `total` / `next_cursor` (they never described every metric); read `pagination.per_metric.<name>.{total,next_cursor}` instead.

### Fixed — agent context and compaction
- **Tool-call results count toward the token estimate**: `tool_call.result` (including `$cached` read-back windows) was invisible to history assembly, so a prompt that “fit” could still need ~33.8K tokens on a 32K window; results are estimated with the same rates as message text.
- **`$cached:` text is readable via `file_read`**: large tool blobs stay out of the prompt; `file_read(path="$cached:…", char_offset/char_length)` serves char windows (8K default, 64K char / 64KB byte caps) from the session cache, with explicit errors for unknown/evicted refs — resolve no longer expands the blob into the path argument.
- **Stale cached windows are previewed before budgeting**: older `file_read` `$cached` windows shrink to a structured summary; the newest window (within 32KB serialized) stays intact so multi-window synthesis still works.
- **Executor completion budget no longer double-counts the system prompt**: tool schemas are the only overhead subtracted beside `messages` (which already include the system message); an unknown window keeps the historical 4_000 cap instead of collapsing to 512.
- **Protected recent messages are truncated in tokens, not bytes**: a byte-length cap kept ~¼ of intended English text and still let several CJK results exceed the history budget; each protected message is capped at a quarter of the budget in tokens, with room reserved for the system prompt and empty residuals when the budget is spent.
- **Context-overflow retry uses the backend-reported prompt size**: a blind half-window compact could still overflow when the estimator under-counted; the retry targets `window − tools − 512 − over_by`.

### Fixed — telemetry pagination and device history
- **`query_telemetry` returns the exact range total** from `query_range_rev` instead of the fetch-limited page length, so page-1 `total` matches the series.
- **An exactly-full last page no longer emits `next_cursor`**: `has_more` requires both a full page and remaining points past `offset + page_len`.
- **CLI image/history summaries prefer an attributable total** for `truncated` (a spurious cursor on a complete page no longer overrides `total == page_count`); timestamps are treated as Unix seconds, and “latest” is the max-timestamp point.

### Fixed — mobile / web chrome
- **Chat and Settings top safe-area match page chrome** (dark header / `bg-background`) instead of leaving a mismatched strip under the notch.
- **Dashboard mobile capsule clearance and config header chrome** no longer collide with the primary nav; selected-component ring and empty-state copy use design tokens + i18n.
- **Mobile primary nav is text-only** in the capsule; redundant trailing chevrons are dropped on agent/device/list cards where the whole row already navigates.
- **Agents tools list appends on mobile infinite scroll** instead of replacing earlier pages.
- **System page hydrates instance stats on first open**; the route-change top progress bar is removed.
- **Mobile dialogs stay full-height** when callers pass desktop `h-[70vh]` / `max-h-[80vh]` (data-source pickers); category tabs scroll horizontally instead of crushing labels in a 4-col grid.
- **LLM protocol cards distinguish Configured vs Running** (instances present but not the global active backend no longer read as Not Configured).
- **Device-type metric editor Import JSON / Add Metric** share `size="sm"` height on mobile.

### Added
- **`llm_complete` host capability**: one-shot completion with optional images, no chat session and no tools — for headless VLM callers (e.g. watermark description); thinking disabled; 120s timeout.
- **Tool-less vision sessions**: `enable_tools=false` publishes an empty tool schema and keeps the caller system prompt only; llama.cpp image turns set `cache_prompt=false` so mtmd placement is not broken by KV reuse.

### Changed
- Builtin NE101/NE301/NE302 camera display names include the model code (device_type ids unchanged).
- Chat welcome quick-action arrows keep a fixed icon slot so hover no longer reflows the wrap.

### Test
- `revert_parity` pins shipped token rates and 8K/16K/32K compaction goldens (5688 / 14038).
- Protection-cap, `$cached` door/FIFO/dual-cap, cached-read-chain (`test-utils`), telemetry `has_more` / multi-metric pagination, and CLI summarize cursor-vs-total tests cover the gate-critical contracts.

---

## [1.2.9] - 2026-11-10 — honest tool-call status, aligned extension cards, cleaner CLI errors

### Fixed
- **Chat shows failed tool calls as failed**: `isToolError` only trusted the transport-level `success` flag or a top-level `error` key, so a shell command rejected by the CLI (exit_code 2/1) or timed out (`timed_out`) rendered as successful while the backend's `effective_success` counted it as a failure — retries, loop guards and the UI disagreed. The check now mirrors `effective_success` for shell results (exit code, timeout flag, pipeline-masked "command not found"), accepts object and JSON-string result shapes, falls through to the error envelope when the shell envelope is clean (legacy `{"error": ...}` records), and does not misflag business payloads that merely contain a null/absent `error` field. Reloaded history — which carries no `success` flag at all — now detects failures through the result envelope alone.
- **Extension cards align in the grid**: description and error blocks reserve a fixed two-line height so every card is equally tall whether the text is absent, one line, or clamped; responsive visibility moved to the wrapper because `line-clamp`'s `display:-webkit-box` loses to display utilities on the same element.
- **Shell parse errors carry a single `error:` prefix** (was the doubled `error: error: unexpected argument …` seen in eval traces): clap's own rendering already prefixes `error:`, so the wrapper adds one only when missing.
- **`neomind rule create` flag conflicts point at the two valid forms**: a `--name` + `--body` rejection now appends a choose-one hint (fast-path flags vs full JSON body) instead of leaving the bare clap conflict text. The argument contract itself is unchanged.

### Test
- **Eval harness timeout integrity** (dev tooling): the per-case SIGALRM `_CaseTimeout` was swallowed by the turn-level handler and mislabeled `agent_error` — every cap timeout in the 2026-11-08 batch (66/66) was actually a timeout. It now propagates from turns and all prep phases, salvage runs on a daemon thread with a hard total deadline (timely return AND timely process exit, both tested), scores rows carry full wall-clock (`elapsed_ms`) and status, failed commands are bucketed by real exit reason (unexpected-argument / mutually-exclusive / missing-required / business-or-runtime), and `relabel_timeouts.py` re-labels archived runs from their raw records with explicit result-status conflict reporting.

---

## [1.2.8] - 2026-11-08 — retuned session snapshots, live messages, refreshed model registry

### Fixed
- **Editing a non-active backend retunes the sessions bound to it**: a session's request defaults (temperature/top_p/top_k/max_tokens, thinking enable/effort) are snapshotted when its backend is bound, and the backend PATCH refreshed those snapshots only when the edited backend was the globally ACTIVE one — a mid-session thinking-effort or sampling edit on any other backend left every bound session stale until a restart or manual re-activation. Snapshots now record their source backend id, and a PATCH refreshes exactly the sessions holding that backend's snapshot; sessions bound to other backends keep their own settings (isolation by design).
- **Mobile composer tap-to-focus**: tapping the chat composer's surface now focuses the textarea without scrolling it out of view, and taps inside the composer no longer fall through to the page's tap-outside-to-close handler; the mobile audit walks a navigation path and asserts the chat input ends up focused. The collapsed composer's action row aligns with its expanded counterpart.
- **Extensions page drops the status filter pills** ("All Statuses 4 / Active 3 / Stopped 1"): the pills only echoed the totals next to cards that already show their own state badges, and filtering by status had no real use. Search (page toolbar) is unchanged; while a search is active the row shows just the clear control and an "x / y" filtered count. Orphaned locale keys (`allStatuses`, `categories.active/error/stopped`) removed from both locales; the i18n frozen baseline recalibrated 250→249.
- **Dropped by decision — Spark-X2.6 thinking detection**: teaching `detect_thinking` the sparkx2.6 family (so the primary builtin model reports `supports_thinking=true` and gets thinking-model prompt budgeting) was validated on the frozen 138-case set as a full two-arm paired regression (Mac, Spark-1.7B, identical model/runtime/sampling/evaluator, 276 trials). MEASURED regression: 70.3% → 64.5% (-5.80pp, 11 gained / 19 lost, exact McNemar p=0.20 — not statistically confirmed, but a consistent one-directional lean concentrated in English and onboarding/agent cases). The mechanism is the budget table: thinking classification trims the prompt share from 70% to 65%, and the 1.7B model measurably needs the history. The change was reverted entire before release; the capability-reporting half (UI truthfulness without the budget change) can return as its own round if it ever matters.

### Added
- **Messages arrive live on the messages page**: the backend already publishes `MessageCreated` on the event bus and the WS bridge forwards every event type — the page now subscribes while its messages tab is open and refetches the current page when one arrives, coalesced to one fetch per 1.5s burst so a rule storm cannot become a fetch storm. Manual Refresh stays as the fallback; the user's filters, page and scroll state survive the refresh, and a pending live refetch is cancelled when the tab is left.

### Changed
- **Model capability registry refreshed to LiteLLM's 2026-11-08 snapshot** (4504 → 4871 keys; 925 added and 558 pruned upstream, 33 capability-flag corrections on existing keys — reasoning flags among them). The Claude-3 alias chains gained fallback candidates because this cycle pruned the bare dated Claude-3 keys; `claude-3-opus` / `claude-3-5-sonnet` / `claude-3-5-haiku` lookups still resolve, now via the surviving bedrock-style entries.
- **Eval harness failure taxonomy** (dev tooling): `classify_failure` / `tier_of` label each failed trial from its own execution record with a pinned priority order (wrong_tool beats missing_tool beats rejected_args beats state_mismatch beats timeout), wired into `run_eval.py` and covered by a standalone test suite — scores alone do not explain failures; the taxonomy makes the dominant failure types enumerable per iteration round.

---

## [1.2.7] - 2026-11-07 — the mobile experience redesign

The web app gets a dedicated mobile interface. Phones now navigate through a bottom capsule (chat, devices, agents, dashboard, system), browse flat lists sized for touch, open full-screen dialogs with standardized tab strips, and use a Chat page rebuilt as an immersive surface — the composer owns the bottom edge, the navigation capsule steps aside, and section navigation moves into the header's menu drawer. This release is web-only; backend behavior is unchanged.

### Added
- **Bottom capsule navigation**: a floating five-destination capsule (chat, devices, agents, dashboard, system with a gear icon) on every mobile page, with safe-area-aware placement, thumb-sized targets, and a highlight that follows the active section.
- **Chat as an immersive surface**: on chat routes the capsule is not rendered at all — the composer rests directly above the safe-area edge, and leaving Chat happens through the header's hamburger, which opens the section drawer (all destinations, theme, language, user card).
- **Mobile audit harness** (`web/scripts/mobile-audit.mjs`): a Playwright pass over 19 routes × 4 viewports asserting no horizontal overflow, exactly one bottom capsule (none on chat), ≥16px inputs in dialogs, touch-target sizes, and a walked chat→devices→chat navigation path; runnable locally via `MOBILE_AUDIT_CHROME`.

### Changed
- **Page headers**: a 64px sticky header with safe-area top inset on every mobile page; sub-page back buttons are compact 36px ghost buttons aligned to the title line instead of floating glass chips.
- **One tab language everywhere**: page tabs, settings, extension details, the component library and add-device dialogs share a single `MobileTabStrip` (underline indicator, horizontal scroll, active item kept in view); extension details drop its bespoke five-column icon grid.
- **Flat mobile lists**: devices, agents, rules, transforms, data sources and messages render as divider-separated rows instead of stacked cards; density, safe areas and list spacing tightened throughout.
- **Unified mobile cards and dialogs**: one card surface across agents/extensions/knowledge lists, one full-screen dialog chrome (64px title row, tab strip, footer), and a wider chat composer with reduced shadow and fixed focus behavior.

### Fixed
- Sub-page back buttons visually competed with page titles; they now read as part of the title line (36px, no border/shadow, vertically centered with the title).
- The chat composer previously reserved space for a navigation capsule that Chat no longer renders; dead keyboard-collapse CSS rules for that arrangement were removed.
- i18n frozen-baseline recalibrations after the main rebase and the messages detail badge (263→249→250; the last step is a documented scanner false positive on the `messages.type.notification` default-namespace key, which exists in both locales).

---

## [1.2.6] - 2026-11-05 — honest turn endings, retained conversation memory, a truthful context meter, and image-tool recovery

Chat turns now end with grounded answers instead of looping or claiming unexecuted work; conversation summaries survive every compaction cycle; the context ring reports the measured tokens of the last model request instead of accumulating the whole execution; and vision/image failures recover through platform-owned references. API contracts (rules, agent storage) fail loudly instead of succeeding silently. Dashboard config controls now do what they say, and the interface converges on one tab, search and card language.

### Highlights
- Chat turns end honestly: exploration loops break with a grounded wrap-up, "progress report, not a result" replies are labeled and continued, and requests that were never executed are called out instead of answered with chatter.
- Conversation memory survives compaction: every successful summary merges the previous one's coverage, and empty/interrupted model output can no longer replace stored memory.
- The context ring shows the last measured model request — not the sum of thinking, tool arguments, and results across the whole ReAct run that used to read as multiples of the window; first turns wait for a real measurement instead of guessing.
- Auto-compaction closes its gap: in-request history trimming now reports itself to the summarizer, first-turn tool transcripts became summarizable while recent user wording stays verbatim, and completed compactions are visible in the UI.
- Vision and image tools recover by contract: platform `/api/images/` references replace curl/base64 scavenging, vision backends register dynamically without an API restart, and repeated image failures count as no progress.
- The builtin engine gains real controls: deliberate Stop/Start (files kept, no watchdog respawn), free-form context sizes beyond the four fixed tiers, and the GPU-layer pin in the settings UI.
- Dashboard config becomes truthful: image-history's time-range and image-count settings apply to every data-source type (not just device telemetry), and fourteen config controls that wrote keys their components never read are fixed or removed.
- The interface converges on one language: a sliding tab indicator everywhere, one shared search box with new list searches (devices, automation, data push), toolbars that anchor the primary action last, cards separated by shadow instead of outline, and semantic icon colors on the builtin-LLM surfaces.

### Fixed — chat turn guards and honest completions
- **Exploration-loop termination**: each round's tool results are fingerprinted as an order-independent set and compared against a ring of recent rounds; a round that re-probes without new information ends the loop with a grounded natural-language wrap-up of what was actually observed, instead of looping until wall-clock limits. Duplicate-result identity is command + working directory, not surface JSON.
- **Honest turn endings**: a turn that returns only a progress report gets a "progress report, not a result" label and one forced continuation; a reply describing a requested action that was never executed is called out; list-only dead ends and read-only streaks after a coercion directive get bounded act-now continuations. Guards are muted for plan-only requests, and degenerate nudge output is kept off the screen.
- **Narration-collapse retry**: a round that narrates a tool call without issuing one gets one measured nudge round; whether the nudge produced a tool call is recorded, so it earns or loses its latency budget on evidence.
- Measured in a frozen 552-trial two-arm paired acceptance (T4, Spark-1.7B, zh/en, frozen grading): 69.6% → 74.6% (+5.07pp, 33 gained / 19 lost), duplicate tool calls 734 → 326. Cluster-bootstrap intervals include zero — a measured improvement, not yet a statistically confirmed one.

### Fixed — conversation summary retention
- **Folded summaries keep prior memory**: every successful compaction merges the previous summary with the newly covered range instead of replacing it; the previous summary's tokens are reserved whole before new coverage is selected and are never truncated to make the summary request fit.
- **Failed summary generation cannot erase memory**: empty, interrupted, or token-limited model output never replaces a stored summary — the deterministic fallback is appended at the fold boundary instead, and repeated fallbacks cannot grow an unbounded system message.

### Fixed — chat context meter and auto-compaction
- **The context ring measures one request, not the transcript**: the meter previously summed every round's thinking, tool arguments, and tool results (the whole execution), and estimated first turns from raw chat text — routinely displaying multiples of the context window. It now shows the backend-measured prompt tokens of the most recent model request (new per-request `ContextUsage` event) and shows a waiting state before any measurement exists.
- **Impossible breakdowns are hidden, not shown**: the per-part figures (system prompt, tool definitions) are template estimates; when they contradict the measured total (typically the first request), the parts display as unknown and the trusted total is kept.
- **In-request trimming now triggers summarization**: the streaming context builder reduced tool history to fit the budget but never reported it, so the summarizer's 60% usage threshold could stay unmet forever while history was silently dropped every turn. Builder pressure now marks the turn truncated, which trips the existing threshold bypass; one truncation triggers at most one summary.
- **First-turn tool transcripts are summarizable**: sessions with three or fewer user messages previously had no summarizable range at all (the recent-user protection covered everything) — a tool-heavy first turn could never be compacted. Short sessions may now summarize the tool transcript while the context builder keeps the last three user messages verbatim in the request (still counted against the window); user-only prefixes produce no empty summaries.
- **Compaction completion is visible**: a successful background summary emits a `ContextCompacted` event (message count, fallback flag) and the UI confirms it; stored chat history is never deleted — compaction changes request-side context selection only.

### Fixed — reasoning in recovery replies
- **Recovery channels stop leaking reasoning text**: the failed-followup summary, incomplete-tool-JSON summary, and empty-answer retry paths forwarded reasoning chunks as visible reply content; recovery streams now exclude reasoning from content events, response buffers, and stored messages, matching the ordinary final-summary path. (Reasoning the model/server itself mislabels as content is a separate, still-open issue.)

### Fixed — image and vision tool pipeline
- **Cache image extraction reads real image fields**: history JSON `latest_value` entries, nested image strings, and top-level `data:`/`/api/images/` strings resolve to the actual image instead of passing the whole JSON blob off as image data.
- **Explicit image selections are honored**: an explicit `/api/images/` reference, local path, or `$cached:` selection is no longer silently replaced by the newest user image; unknown references keep their error instead of swapping in a different picture.
- **Vision backends register dynamically**: the vision tool re-resolves the configured vision backend on every call — adding or removing a VLM takes effect without an API restart, and an unconfigured vision tool returns a configuration error.
- **Image extensions validate inputs before execution**: image-capable extensions share the platform data directory and internal image reader; missing or invalid references fail before the extension runs.
- **Repeated image failures are not progress**: image failures fingerprint by tool and error kind, so rotating filenames through the same failing operation no longer resets loop detection — the existing repeat-round guard trips instead.
- **Failed image sources explain the recovery path**: base64-looking paths, denied system paths, and private-address fetches now return guidance pointing at the platform-owned `/api/images/` reference (pass it unchanged; no domain, curl download, or copied base64 needed).

### Fixed — thinking parameter consistency
- **Effort takes precedence and the boolean follows**: when a backend specifies a thinking effort, the legacy enable flag is kept consistent with it; llama.cpp requests forward explicit thinking parameters with the effort's priority and the stored default preserved.
- **Integral-thinking detection reads the session's backend**: whether a model's thinking cannot be disabled is resolved from the session-bound instance (then its manager) instead of whichever model is globally active — a session on a regular model no longer inherits another active model's integral-thinking exception. Recovery and context-overflow paths send an explicit thinking-off instead of unset defaults.

### Fixed — rules and agent-storage API contracts
- **Rule updates reject unknown or no-op bodies**: an update carrying unknown fields, no actual changes, or wrong-typed values returns a structured 400 with the whole request unwritten — the rule and `updated_at` untouched — instead of reporting silent success; idempotent re-updates succeed with `changed=false`.
- **Metadata keys apply only in full definitions**: partial rule updates no longer touch metadata keys, and full-definition bodies have their keys actually applied (verified, not just whitelisted).
- **Agent updates are atomic read-modify-write**: a concurrent reader can no longer resurrect a deleted agent by writing back a stale snapshot.

### Fixed — CLI operational verification
- **Connector updates preserve existing config**: PUT-style updates keep the observed broker DTO (credentials, envelope lookups) instead of blanking missing fields with defaults, and unsupported transports are rejected before any API call rather than echoed back as if created.
- **LLM backend delete verifies first**: the CLI confirms the real backend ID via GET before issuing DELETE, and device list/get help plus current/history scope hints match actual behavior.

### Added — builtin engine controls
- **Deliberate stop/start**: `POST /api/builtin-llm/stop` kills the builtin llama-server processes (main + vision companion) WITHOUT deleting model files, and persists a stop flag that suppresses the boot bootstrap, the OOM watchdog, AND every post-download/import/switch/runtime-upgrade bring-up — previously a deliberate stop was impossible (any killed process was auto-respawned; the only real "off" was deleting the model or `NEOMIND_BUILTIN_LLM=off` at deploy time). The LLM tab gains Stop/Start buttons (confirmed; the stopped state shows a warning badge); the next restart — any params — clears the flag and starts the engine. Chats pointed at the builtin model fail with a connection error while stopped, by design; downloads, imports, model switches, and runtime upgrades while stopped apply their changes (files, active-model pointer, runtime binaries) without starting the engine, and the model wizard skips its "starting" wait for a deliberately stopped engine.
- **Free-form context size**: the engine-settings dialogs (main and vision companion) previously offered only four fixed tiers (16K/32K/64K/128K) while the restart API accepts any 1024–1,048,576. A "Custom…" option now takes any value in that range (256K, 4096, …); off-preset values inherited from env/API open in custom mode instead of silently snapping to the nearest tier.
- **GPU layer pin exposed**: `ngl` / `vlm_ngl` (0–65535 or auto) join the engine-settings dialogs. The API supported them since 1.2.5 but no UI control existed; an operator pin (env or API) now prefills as the pinned number, everything else as auto — saving no longer silently drops an inherited pin to auto.

### Fixed — dashboard component configuration
- **Camera-panel images survive cloud-instance connections**: marketplace component bundles build absolute image URLs from relative `/api/images/...` references and, in the desktop app, hardcoded `http://localhost:9375` — so a desktop app connected to a remote/cloud instance loaded data from the cloud server but images from the local one (404). The app now exposes a live `window.__neomind.getServerOrigin()` bridge that follows instance switching; ne101_camera 2.14.13 prefers it (falling back to the old behavior on older app builds).
- **Image-history time range & image count now apply to every source type**: the configured limit/timeRange previously reached only telemetry (device-metric) sources — extension, system, transform and agent sources passed through the component's normalization untouched, so the two controls silently did nothing for the typical camera-extension case. Every remaining source type now carries the configured values through to their data consumers (extension query window + client-side truncation, polling accumulation pruning).
- **Fourteen dead config controls resolved**: schema fields whose keys the components never read. Implemented where the feature is real: bar-chart `stacked` (recharts stackId), image-display `loadingState` (native lazy/eager loading), video-display `poster`, and web-display fullscreen renamed to the actual prop `allowFullscreen` (legacy misspelled key still honored on read). Removed the rest — image-history alt/autoPlay/autoPlayInterval/showDots/showNavigation, web-display refreshInterval/loadingMessage, markdown-display sanitizeHtml/showCopyButton, video-display description/showTitleOverlay, map-display showLayers — together with their orphaned locale keys; every visible control in these dialogs now has a real effect.
- **Model wizard stops flashing on open**: the Switch-Model entry jumped through a stale frame (the previous close-time phase, e.g. the "ready" screen) before landing on the picker, and an empty list briefly showed the no-models retry placeholder; the phase now resets during render and the picker shows a loading state until the first models fetch settles.
- **Small settings dialogs drop decorative descriptions**: the engine-settings, vision-companion and cloud add/edit dialogs lose their restating description lines (the stop-engine confirmation keeps its consequence text); the GPU-layers field renders inline instead of behind a `<details>` disclosure with a duplicated label.

### Changed — one navigation, search and card language
- **One tab system**: every desktop page-tab strip renders through a shared UnderlineTabs primitive — the active tab's 2px indicator slides between tabs instead of jumping, APG keyboard navigation, disabled styling and overflow edge-fades are uniform, and short CJK labels get a 64px width floor. Page titles relax from bold to semibold, and the title→tabs rhythm is pinned to the dashboard page's header (title + tabs fuse into one header block).
- **One search box**: a shared SearchInput replaces the three hand-rolled search boxes (extensions, agents tools, data explorer); the devices, automation (rules & transforms) and data-push lists gain search — client-side over the full list, applied before pagination, with page resets and filtered counts. Toolbars flip to "utilities left, primary action rightmost" (the trailing edge belongs to the page CTA), and WebKit's native search-cancel glyph is hidden so exactly one clear control shows. The messages page keeps its filter honest: severity/status/category are single-select per dimension so every active filter maps to a server parameter and totals/pagination are exact (the old multi-select filtered only the loaded page); Refresh remains the reliable new-message entry until backend live-update wiring lands.
- **Cards stop reading as grids of outlined boxes**: separation gains a faint rest shadow (`shadow-xs`) beside the hairline border, hover lifts via deepening shadow instead of darkening the border (grid hero cards rise 2px; table rows don't), outer radii lead inner tiles (xl → lg), and the light-theme warning yellow moves from mustard to a clean amber matching the dark theme (WCAG AA re-verified).
- **Builtin-LLM icon semantics**: the engine card tile, the llamacpp provider icon, and the Main-engine / Vision-companion row icons misused state hues (warning yellow / info blue) as identity colors — all accent-indigo now, state stays with the status pills.
- **Onboarding wizard wears one hue**: the device step's stray cyan tile and the completion step's solid green block are gone — the flow is accent-indigo throughout, completion softens to a success-light tint, and mobile segmented controls unify on the raised-card active chip.

### Fixed — long-prompt thinking guard scaling
- The dynamic thinking-disable threshold for large prompts was a hard 18K estimated tokens regardless of model window; it now scales as max(18K, context/2), so a 131K window no longer force-disables thinking at ~18K tokens. A unit test pins both the floor and the scaled values.

### Added — agent web search
- **`web_search` tool (keyless, zero-config)**: agents had no way to find web sources — the model had to hand-assemble a search-engine results URL and read it through `web_fetch`, which strips links, so drill-down beyond the first search was mostly luck. The new tool queries Bing's RSS output (no API key, no settings, nothing to configure) and returns structured results — title, url, snippet, source host, published date; default 5, max 10 — with a 1 req/s self-throttle. There is no URL parameter in the schema, so the model cannot point it at arbitrary hosts; redirects keep the SSRF guard; and zero parsed results fail loudly ("channel failure, NOT proof the information is missing — retry once with different keywords") instead of returning an empty list the model would read as "nothing exists online". Known channel weakness, measured from both the dev Mac and the T4 server: pure-Chinese long-tail queries return filler (high-frequency zh queries are fine); the tool description steers the model to English keywords, which measured as the effective workaround. Registered in both tool-registry build paths, ordered ahead of `web_fetch`, named in the system prompt's supplementary-tools list, and enabled for the extensions page assistant.
- **`web_fetch` returns a readable, drill-downable page**: HTML used to collapse into one whitespace-flattened line capped at 5000 chars with every link stripped — content past the cap was unreachable and nav chrome merged with body text. Block tags now become paragraph breaks; the output carries the page `<title>`, the final URL after redirects (`requested_url` preserved when it differs), and up to 15 unique absolute links with anchor text; a truncated response exposes `next_offset` and accepts `offset` to continue reading where it stopped (char-boundary safe for CJK). The old description's advice to fetch search-engine result pages is gone, replaced by the `web_search` → `web_fetch` pairing; private-network and redirect SSRF rules are unchanged.

### Changed — on-demand chat memory
- **Long-term memory is no longer injected into every chat request**: USER.md / KNOWLEDGE.md / PROCEDURES.md used to be loaded as a frozen snapshot per session and appended to the system prompt of nearly every request — old faults and stale task state from other conversations rode along as "background", and a small model could mistake them for the current task. The injection chain (snapshot cache, Agent/LlmInterface injection paths) is removed; memory content now enters a conversation only as an explicit `memory` tool result (`read`/`list` on demand), the slim prompt and tool description say so, and "continue" is defined to follow the current conversation, with retrieved memory as reference — never an instruction to resume old work. Scheduled-agent memory (journal/knowledge files) and the periodic system-context maintenance are untouched; existing memory files are preserved.
- **Chat-turn memory extraction is opt-in** (`MemoryConfig.auto_extract`, default false for new AND existing configs): ordinary conversation no longer silently turns temporary faults or assistant guesses into durable "user facts" (a real drift case: an old widget fault had been stored as a user fact and rode into an unrelated news-search chat). Explicit memory-tool writes remain available; operators can re-enable extraction through the existing memory-config API.
- **Per-session memory switch is now real**: toggling memory off hides the tool from that session's tool list and rejects execution — including cached reads (the check runs before the result cache) — without affecting other chats or scheduled agents; each chat also gets its own session-note handle, so two concurrent sessions' scratch notes no longer share the mutable global handle.
- **Memory read/write paths unified on `MemoryConfig.storage_path`**: API handlers and server initialization previously read from the default `data/memory` while extraction wrote to the configured directory — a custom storage path could write to one place and read from another. All paths now use the configured location (identical behavior for default deployments; changing the path still requires a restart).

### Added — memory cleanup tooling
- **`memory(action="rewrite")`**: whole-file replacement for user/knowledge/procedures/session/custom — the cleanup/consolidation path. Without it, a "clean up my memory" request had no tool-level expression and escaped to `file_write` (live incident), bypassing every char budget. Rewrite routes through the store, so configured budgets are enforced and overflow is rejected naming the exact limit.
- **`list` previews 50 → 200 chars**: previews too short to judge relevance from left cleanup tasks blind; full text remains one `read` away.
- **File tools can no longer touch the memory store**: `file_read`/`file_write`/`file_edit` deny paths under `<data_dir>/memory` with a pointer to the `memory` tool — raw file writes bypassed the store's budgets and write serialization. Only the exact `memory` directory is reserved (`memory-notes.md`, `memory-backup/` are unaffected).

### Added — per-call model selection for the `chat_stream` capability
- Extensions invoking the `chat_stream` capability can now pass `"model": "<backend id>"` (a backend ID from the platform's model configuration) to run that turn on a specific backend — the same reconfiguration path the chat UI's model picker uses; absent means the platform default. The tuyun-bridge VLM watermark flow already declares and documents this parameter. The override applies on BOTH the text-only and image branches — wiring only the image branch would have silently ignored a text-only `model` param.

### Fixed — dependencies
- **zip 2.6.1 → 9.3.0** (RUSTSEC-2026-0429, high 7.5 — `ZipArchive::extract` aborts the process on a symlink entry with a large declared size). The platform's own zip usage (`.nep` extension packages, builtin-runtime archives, log and community-component bundles) never calls `extract()`, but the release cargo-audit gate fails on any known-vulnerable version. Entry names in zip 9 are UTF-8-validated Results: invalid names now degrade to "match nothing" (prefix-filtered package/component entries) or skip the entry (runtime extraction) — identical outcomes to before for names that could never match a known path.

### Upgrade notes
- Rule updates (`PATCH`-style) now return a structured 400 for bodies with unknown fields, no actual change, or wrong-typed values — previously they reported silent success with nothing written. Clients that treated any 2xx as success should handle 400 responses; an idempotent re-send of the current rule definition still succeeds with `changed=false`.
- The chat context ring changes meaning (last measured request instead of cumulative execution) — dashboards or habits built on the old number should be re-baselined; no configuration or stored-data migration is involved.

---

## [1.2.5] - 2026-11-01 — chat context continuity, fresh tool results, and persistent builtin engine settings

### Highlights
- Keep conversation summaries and current-task skills available across tool rounds and final replies.
- Read fresh device state during verification, and retain partial evidence from interrupted tool calls.
- Preserve builtin engine settings and installed model metadata across restarts, including offline cold starts after metadata migration.
- Recover the chat UI when fallback replies or terminal stream events were previously missed.
- Selected backends keep their sampling settings through session creation, backend switching, and activation; `top_k` now actually reaches llama.cpp requests.

### Fixed — builtin llama.cpp runtime pin
- The builtin-engine runtime pin is now CHANNEL-driven at spawn time (`runtimes.json`: per-variant entry → per-platform override → recommended), with the compiled per-variant constant as the offline fallback only. A broken llama.cpp build is remediated by a channel edit — no product release needed.
- Official-asset platforms (macOS/Windows/Linux CPU) move to llama.cpp b12024: b11960's Metal shaders fail to compile on some macOS versions, crashing every model startup until a manual runtime upgrade.
- Jetson and Linux-CUDA variant pins also move to b12024 after on-device smoke tests passed (Orin sm_87 full layer offload; Tesla T4 CUDA0 inference; SHA-verified) — all platforms now share the b12024 pin, and the channel (`runtimes.json`) serves the same tags so deployed devices upgrade without a product release.

### Fixed — backend request settings
- Preserve selected backend sampling and thinking settings through session creation, backend selection, and activation from the settings UI. Explicit session temperature overrides retain priority.
- Send configured `top_k` in llama.cpp streaming and non-streaming requests, and verify persisted settings against captured HTTP request bodies.
- `PATCH /llm-backends/{id}` now applies `top_k` (previously accepted but silently dropped) and, when the updated backend is the active chat backend, immediately retunes existing and future sessions with the edited settings.
- Built-in engine instances created on cold-start bootstrap now carry the model catalog's official sampling defaults (temperature/top_p/top_k); request-level params previously shadowed the server-side `--temp/--top-p/--top-k` spawn flags with storage defaults.

### Fixed — runtime guards
- Streaming chats no longer append the "guard budget spent" progress-note when the user's message was a simple greeting ("你好"/"hi"…): a promise-shaped reply to a greeting is small-model chatter, not a stalled turn. The greeting check is shared with the non-streaming fast path (one detector, same semantics).

### Fixed — chat requests and conversation history
- Conversation summaries now reach the model in text and image chats, including streaming and non-streaming requests. Tool continuations, final summaries, and recovery requests retain the same turn-level summary and account for it in the context budget without changing stored history indices.
- Final-summary requests now omit tool definitions when tools are disabled, preventing the backend's tool-format instructions from conflicting with the request for a direct answer.
- Clear the previous turn's transient skill guides before building the first request. Skills loaded during the current turn remain available to subsequent tool rounds.
- Restore the streaming system-prompt layout used before 1.2.4: resolve time and task guidance in the system message and preserve the user's text without an appended context footer. Tool-round continuations retain the original request and classify its intent instead of classifying tool output. This removes a prompt-layout regression risk; model-quality recovery still requires a controlled evaluation.
- Add domain-specific task guidance only when the request explicitly identifies a supported domain. Generic history/create/query wording and agent, message, dashboard, or mixed-domain requests no longer receive unrelated device or rule instructions.
- Streaming failures send terminal events so the chat composer can settle. Non-streaming fallback replies appear immediately and persist across reloads. A client watchdog handles missing terminal frames; heartbeats alone do not clear its error deadline.
- Actual history truncation triggers background summarization and a per-session UI notice. Requests whose system/tool overhead already exhausts the model window fail early with context-setting guidance.

### Fixed — tool execution and loop progress
- Replace the third-identical-successful-call refusal with a no-new-information check over consecutive rounds. Changed results or new calls reset the check; existing failed-call, round, and wall-clock limits remain active.
- Preserve duplicate-call advisory text in the actual next model request, including when the assistant narrated the call or the tool returned a scalar/array. Loop progress still compares undecorated execution results.
- Live CLI queries, file reads, web fetches, extension tools, and all skill actions bypass the session result cache. Repeated status polls and read-after-write verification observe fresh state instead of reusing results for up to five minutes. Skill creation/deletion executes every time, and guide reads observe updates from other sessions or the API.
- Apply replay safety to the actual streaming and multimodal tool executor: interrupted side-effectful calls are not automatically repeated and report an unknown outcome with verify-first guidance. Safe tools retain transient-error retries.
- Preserve partial tool output alongside failure details through model requests and saved tool results. Classify failures from execution status and shell exit/timeout information, rather than business payload fields named `error` or `invalid`.

### Fixed — builtin models and engine lifecycle
- Active-model selection resolves installed catalog-only models on cold starts, and the model list no longer duplicates them as local imports.
- Persist catalog runtime metadata with installed weights, bound to the manifest checksum. Cold starts retain sampling defaults, thinking settings, context limits, roles, and projector metadata. Model discovery excludes vision companions; companion recovery and deletion also recognize persisted roles.
- Persist engine settings across service restarts, including explicit model-default context and automatic GPU-offload choices that override inherited environment pins. A companion explicitly set to automatic offload does not inherit the main model's GPU-layer pin.
- Validate all restart parameters before saving, serialize engine changes, and atomically replace configuration files. Save failures return errors instead of reporting success. Requests changing both main and companion settings apply both changes.
- A companion-setting change still restarts the companion when the same request includes an unchanged main context size; the main engine can remain running, and the API no longer incorrectly returns an already-running result before applying companion changes.
- The watchdog reloads current engine settings before respawning. Temporary offload degradation after repeated pinned-start failures no longer freezes later context or KV-setting changes. Cache GPU runtime-variant probes instead of repeatedly launching hardware detection during status polling.
- Update the MiniCPM-V-4.7-1B weight checksum and F16-4x projector filename, checksum, and size to match the refreshed model package.

### Added
- `neomind device list --summary` reports total, online, offline, and device-type counts.
- Restart API GPU-layer options `ngl` and `vlm_ngl` accept a numeric pin or `auto`; these options are not yet exposed as editable controls in the frontend.

### Upgrade notes
- API-owned engine settings take precedence over inherited environment values. Explicit default/auto selections now survive service restarts.
- Existing catalog-model installations acquire their local runtime-metadata snapshot on a successful model-catalog refresh or reselection. Installations that have never saved this metadata need that refresh before a fully offline restart can reproduce catalog defaults.

---

## [1.2.4] - 2026-10-29 — chat-turn wedge hardening, GPU offload auto-sizing, replay-safe tool retries, and per-run token budgets

### Fixed — chat turn wedge: thinking-only stall + duplicate-call loop always end in a user-visible reply
- Live incident (2026-10-27, minicpm5-2b via builtin llama.cpp): a 2B model repeated an identical `skill search` call three rounds straight (the `_duplicate` advisory was ignored twice), then the final round streamed **thinking-only for ~8 minutes with zero content** (`orig_len=0`); the no-thinking recovery retry fired but inherited the main path's 2400s per-chunk idle timeout with **no total cap** — the user never got any reply. Three independent gaps, all fixed:
- **Thinking-only stall abort** (`stream_core.rs`): a single stream that has produced zero content and zero tool calls for `THINKING_STALL_ABORT_SECS` (300s) is now hard-aborted (warn event + break) instead of merely warned about — chunks keep arriving every few seconds in a think-loop, so the per-chunk idle timeout can never fire; there was no total cap at all. The abort funnels into the existing empty-content no-thinking retry, so the turn still answers. The stall clock is now **per-round** (the old turn-wide accumulation made the 300s warning fire 300s after the turn's *first* thinking chunk, mid-health of a 2-minute-old stream).
- **Duplicate hard-break**: the 3rd consecutive identical execution of a non-reusable tool call that already **succeeded** twice is now refused pre-execution (sticky for the rest of the turn) with a bilingual "produce your final answer NOW" error — the advisory-only nag is provably insufficient for small models. Same legitimacy constraints as the advisory: consecutive rounds only, succeeded-only, so check→write→verify and failed-call retries never match.
- **Recovery retry bounds**: the no-thinking retry gets its own 120s per-chunk idle + **180s total budget** instead of the main path's 2400s idle — a wedged backend can no longer hold the turn (and the watching user) indefinitely after the primary stream already came back empty. Partial retry output is used; total failure still lands the existing "Sorry" fallback.
- **Shell pipeline-masked failures** (`effective_success`): `badcmd 2>&1 | head` exits 0 (head's status) while the shell printed "command not found" into the captured output — exit 0 + the phrase in stdout/stderr is now counted as a **failure**, so the failure-strike loop-break arms and the duplicate advisory stops tagging invented commands as successes (the incident's R1 `web_fetch` came back exactly this way).
- **`detect_thinking` knows the builtin GGUF families**: MiniCPM4/5 and LFM2.5 are thinking models (their curated manifests ship `default_thinking: true` and live deployments stream `reasoning_content`), but the name heuristic didn't know the names — every `/props` probe disagreed with the stored catalog entry, logging a permanent "verify the model catalog entry" WARN and mislabeling the probe as authoritative in diagnostics. Probe and catalog now agree; note llama.cpp has **no request-side thinking toggle**, so "thinking off" for the builtin backend is display-level only — the stall abort above is the actual wedge protection. (Pre-thinking generations `minicpm3` / `lfm2` stay non-thinking.)

### Added — builtin llama-server GPU offload auto-sizing (discrete NVIDIA GPUs)
- The builtin llama-server spawn path now sizes `-ngl` itself when the binary is a CUDA build and `nvidia-smi` answers: probe free VRAM, charge the model's weights + vision projector + a proportional share of the KV bill + a fixed CUDA-context/compute reserve (512 MiB) against it, and pass the layer count that fits — full offload on an empty GPU, partial layers on a crowded one, explicit `-ngl 0` (CPU, slow-but-alive, KV stays off the GPU) on a saturated one. Budget model verified against the field: predicted 780 MiB vs 798 MiB observed for MiniCPM5-2B @ -ngl 8, ctx 32K on a T4.
- Root cause this removes (2026-10-27 T4 incident): the spawn default was llama-server's own — full offload — which dies on its first cudaMalloc when other processes hold the GPU (five GPU processes had eaten 15.7 of 16 GiB). The only workaround was an operator hand-pinning `NEOMIND_BUILTIN_MODEL_NGL=8` in a systemd drop-in, which then outlived the crisis and silently capped a 2B model at 17 tok/s while a full-offload 4B on the same box did 60. With auto-sizing the box needs no pin at all: it degrades while the GPU is occupied and self-heals to full offload when VRAM frees, no config change.
- Explicit pins always win: `NEOMIND_BUILTIN_MODEL_NGL` / `NEOMIND_BUILTIN_VLM_NGL` are honored verbatim and never second-guessed. Every failure mode — CPU/Vulkan/Jetson binary, no `nvidia-smi`, a wedged driver (5s watchdog), a GGUF header without `block_count` — falls back to the exact previous behavior (no flag, llama-server's default). Jetson is deliberately excluded: unified memory means the RAM guard already budgets the same physical bytes, and a second VRAM budget would double-count them.
- Replacement respawns reclaim only the replaced port's VRAM (`live_llama_pids_on_port` + per-pid `nvidia-smi --query-compute-apps`): a main-model respawn must not count the still-running vision companion's VRAM as about-to-free — the VRAM analogue of the RAM guard's live-RSS add-back. Models without a registry KV cost model (companion VLMs, custom imports) are charged a flat 512 MiB KV reserve instead of guessing.
- Every spawn logs the decision (ngl / total layers / free / reclaim / ctx + the arithmetic note), so the next "why is the builtin model slow" is answerable from `server.log`/journal without a shell session. GGUF header parsing gains `<arch>.block_count`.
- The same decision is served on the builtin-llm status API: `gpu_offload` on both the main block and the `companion` block reports the last spawn's effective ngl, layer count, free VRAM at decision time and the reason (pin / plan arithmetic / skip) — null before the first spawn. No live probing per status poll; it reports the recorded facts of the running server. The LLM backends tab shows it inline on both engine rows (`GPU 8/34`, hidden when no flag was passed) with the decision note on hover.
- The RAM guard's replacement add-back is now port-scoped (`live_llama_rss_bytes_on_port`), matching the VRAM planner's per-port reclaim: a main-model respawn no longer counts the still-running vision companion's RSS as about-to-free RAM. (The old sum-everything behavior predated the companion and inflated the ctx budget on every companion-box respawn; the 2026-10-15 live-RSS incident fix itself is unchanged — the replaced port's RSS still counts back.)

### Added — replay safety: interrupted side-effectful tool calls report "outcome unknown", never invite a blind retry
- New `Tool::replay_safety()` (`Safe` | `Unsafe`, default the conservative `Unsafe`) marks whether re-running a tool after an interruption can double-apply an effect. Read-only/interaction tools (`file_read`, `web_fetch`, `vision`, `skill`, `ask_user`, `confirm_action`, `clarify_intent`, `query_conclusion`) override to `Safe`; everything else — `shell` (device control included), writes, `memory`, `run_now`, extension tools — stays `Unsafe`.
- The chat path's auto-retry loop (`execute_tool`, 2 retries on timeout/network) retried replay-UNSAFE tools too: a `device control` toggle killed at the shell's 30s cap while the device was already acting on it got silently re-issued by the platform — the canonical double-toggle. Unsafe tools no longer auto-retry; the failure returns to the model with outcome-unknown guidance ("may have ALREADY taken effect — verify with a read-only query first"), and a timed-out shell result carries the same note.
- The scheduled executor's timeout hint ("The operation took too long. Try a simpler query.") said the same thing to Free-mode agents; for Unsafe tools it is replaced by the same verify-first guidance. Safe tools keep the retry-friendly hint.

### Added — per-run token budget (`max_tokens_per_run`) + usage telemetry
- Agents gain an optional per-run LLM token budget (prompt + completion, summed across every call of one execution; API create/update field, `None` = uncapped historical default). The other guardrails count the wrong units for cost — rounds, seconds, and calls-per-day all stay green while a cloud-backed event agent burns tokens every cooldown window. On a budget hit the tool loop stops with new stop reason `token-budget` and Phase 2 synthesizes a conclusion from collected results (same shape as `max-rounds`).
- Every tool-loop run now records backend-reported tokens in `DecisionProcess.tokens_used` (0 = backend reported nothing, not "free") — visible in execution records for cost auditing, next to the existing `stop_reason`.

### Changed — streaming chat prompts are prefix-cache stable: time + intent add-on moved to a per-turn footer
- The streaming system prompt embedded the current time (resolved per request — changes every call) and a per-message intent add-on ABOVE the conversation history, so on local backends (Ollama/llama.cpp KV cache) and cloud prompt caches the ENTIRE history re-prefilled on every round. The system prompt is now stable for the session (base + suffix + pinned skills + memory; the template's `## Environment` time block is stripped and points at the footer), and time + intent guidance ride a small `[Context]` footer appended to the trailing user message each turn. The model sees the same information; only its position changed. Non-streaming/legacy paths keep the old layout.

### Added — multi-vendor model format contract (reserved schema)
- `ModelManifest.format` (persisted at install; serde default `gguf` so every pre-format deployed manifest parses unchanged — no migration) and catalog entries gain optional `format` + `target_hardware`. **Open strings, not enums**: vendor packages keep appearing (rkllm for Rockchip NPU, further vendors later) and describing one must not require a platform-code change. Rules: lowercase ascii/digits/hyphen, 2-16 chars, version the string on compatibility breaks (`rkllm` → `rkllm2`). Unknown-but-wellformed formats parse fine (forward-compat "unsupported here" entries); only malformed strings drop, alone, with a warn. `GET /builtin-llm/models` exposes both fields; the TS type carries them. Host-eligibility filtering, per-format import validation and multi-file (`files: [{name, sha256}]`) packages arrive with the first hardware-specific model — the schema slots are reserved now because persisted-state and remote-catalog contracts are the expensive kind to retrofit.
### Added — builtin llama.cpp runtime can now be upgraded independently of platform releases
- New "runtime" layer in the builtin-LLM settings card: variant + llama.cpp tag + update-available badge, fed by a new `runtime` block on `GET /api/builtin-llm/status` (additive; old fields untouched) and a dedicated `GET /api/builtin-llm/runtime`.
- **Update channel** (`runtimes.json` in camthink-ai/NeoMind-Runtimes, overridable via `NEOMIND_RUNTIME_CHANNEL_URL` for mirrors): recommends a llama.cpp tag per variant — `recommended` for official-asset platforms, per-variant `tag`/`asset`/`sha256` for our self-hosted Jetson / linux-x64-CUDA builds (SHA mandatory for those; `min_platform` gates; per-entry `url` and top-level `official_base` support mirrors). 5-min cached, offline-tolerant ("cannot check", the compiled pin keeps working).
- **Standalone upgrade** (`POST /api/builtin-llm/runtime/upgrade`, admin): installs the recommended runtime into a versioned cache dir under the data directory — no root, no install-dir writes, works under systemd/docker/bare-serve/desktop alike — then restarts the builtin engine automatically. Progress via new `RuntimeUpgradeProgress` WS/SSE events (checking→downloading→verifying→restarting→done/error) + 3s status polling. `POST …/runtime/revert` drops the newest cache (falls back to the previous cache / bundled binary). Both directions mutually exclude with model downloads/restarts (409).
- **RuntimeUpgradeDialog** in the settings tab (mirrors the server self-upgrade dialog: version line, progress + byte counter, revert, variant override auto/cpu/cuda/vulkan/jetson persisted via `POST …/runtime/variant` and applied on next spawn; 403 for non-admins surfaces as a toast).
- **Resolution order is now "newest valid wins"** instead of bundled-always-wins: among the bundled binary and pin-floored cache dirs, the highest tag wins (ties → cache; unknown bundled tag yields; the compiled pin is the cache floor so an old cache can never block the pin's own download; offline falls back to the older bundled binary — zero regression). Cache picks are exec-verified once per process; a failing cache is ejected and resolution retries with the next candidate. Old below-pin caches are pruned on sight; after upgrades only the active + newest previous cache are kept.
- **Variant resolution** is now env > persisted setting (`builtin_runtime_variant`) > auto-detect; the CUDA/Vulkan failure downgrade became a process-local flag instead of the old sticky env write (which would have overridden the user's persisted choice).
- **Security**: channel-sourced tags are strictly validated (`^b\d{4,7}$`) before touching paths/URLs (injection guard); self-hosted downloads are SHA-256-pinned from the channel; non-https URLs refused except explicit loopback (local mirrors/fixtures); mutating endpoints are admin-only.
### Added — LFM3 / Spark-X2.6-1.7B model support (catalog v14)
- **qwen3_coder XML tool-call parser**: LFM3's native protocol (singular `<tool_call>` + `<function=name>` + `<parameter=key>`) was claimed by no parser — the Hermes arm silently stripped the span without emitting a call. New priority-4 arm parses it (multi-call, multiline params); Hermes/plural-XML shapes unaffected (regression-tested).
- **`lfm3`/`lfm3-vl` thinking detection**: LFM3 thinks in a leading `<think>` block; the name heuristic now knows the family.
- **catalog-only model fixes (four, generic — also heals sparkx2.6-4b installs)**: cold bootstrap now discovers catalog-only active models (they previously vanished into ModelMissing on restart); `restart?model=<catalog-id>` no longer 400s "not downloaded"; catalog-only spawns take `default_thinking` + display name from the catalog instead of hardcoded `false`/slug; the already-running capability restamp no longer stamps LFM2.5's identity onto a different active model.
- **`min_runtime` gate**: catalog entries can require a minimum llama.cpp tag; downloads are refused (409) with guidance pointing at the runtime upgrade dialog while the active runtime is older — LFM3 needs >= b11960 (0.8.0). Exposed on `/models`; the wizard shows a "runtime >= b11960" badge.
- Runtime dialog: the variant override moved into the collapsed Advanced section (auto-detection covers ~every host; the override is a troubleshooting escape hatch — Vulkan is deliberately not auto-detected, broken CUDA driver → force CPU).
### Added — llama.cpp 0.8.x readiness
- Bundled-binary version parsing handles the new llama.cpp banner (`version: 0.8.0 (build 11960, commit …)` — no `b` prefix): a `(build NNNN)` group now synthesizes the canonical `bNNNNN` tag, so resolution/observability keep working across the format change.
- The runtime channel gains `recommended_by_platform` overrides (keyed `"<os>/<arch>"`): upstream floors move per-arch — the 0.8.x (b11960) official ubuntu-**arm64** builds require glibc 2.38 (verified by symbol scan) while ubuntu-x64 stays at 2.34 — a single global `recommended` cannot hold arm64 back while x64 moves forward.
### Fixed — llama.cpp pin drift + upgrade-path gaps
- `scripts/install.sh` shipped `LLAMA_VERSION=b10545` while the code pinned `b11609` — fresh installs downloaded an older runtime than the cache keys expected. Now b11609, and a new CI gate (`scripts/check_llama_pin_sync.py`, `llama-pin-sync` job in ci.yml) fails any PR where the three pin sites or the self-hosted asset names drift apart.
- Web self-upgrades never refreshed the llama runtime (the old bundled binary kept winning resolution) — standalone upgrades now close that loop for every deployment kind.

---

## [1.2.3] - 2026-10-21 — on-demand event triggers, self-healing agent breakers, and narration-guard hardening

### Added — Error agents self-heal: real breaker threshold + backoff recovery probes
- `consecutive_failure_threshold` is finally enforced. It existed in the editor and `OperatorConfig` for months while nothing compared it: ONE permanent-classified failure (malformed output, auth error, model not found, and everything else the transient keyword list doesn't recognize — including exhausted-balance/402 from cloud providers) demoted an agent to Error outright. For event-triggered agents that was a silent death sentence: their `next_execution` is `i64::MAX` so the scheduler's Error probe never came due, startup no longer reactivates them, and only a hand re-enable from the UI could bring them back. Now N consecutive permanent failures (default 3) are required to demote; transient failures neither count nor reset; a completed run resets the count. The breaker input is shown for every mode in the editor (it was structured-only, matching the dead enforcement).
- Event triggers now PROBE demoted agents back to health. The trigger cache loads Error agents again; a matching event admits a recovery probe once the backoff has elapsed (5min after demotion, doubling per failed probe, capped at 1h — a broken agent costs at most ~24 attempts/day). A probe that COMPLETES restores Active (full self-healing); any other probe outcome keeps Error and steps the ladder up. Probe runs are silent: notifications fire on the failure that demoted the agent, not on every probe (a broken agent would otherwise ping every few minutes all day).
- Probe failure no longer re-litigates the demotion: a failed probe run lands in a binary branch (Completed → Active, else stays Error) — the threshold logic would have flipped freshly-demoted agents back to Active without evidence, and the transient branch let flaky-network agents ping-pong Active/Error, re-notifying on every demotion.
- The scheduler's consecutive-failure reset only fires on Completed records now — it used to reset the count after ANY Ok(record) including Failed ones, erasing the executor's increments so the breaker could never trip for scheduled agents.

### Changed — event-trigger cooldown is per-agent (`event_cooldown_secs`), 0 = on-demand
- The event-trigger path hard-coded a 60s cooldown between admitted runs of an agent, counted from admission — a fast agent (5–15s runs) idled most of every minute dropping events that had arrived after its previous run finished. The cooldown is now `OperatorConfig::event_cooldown_secs` (default 60, so existing agents are unchanged; `Some(0)` = on-demand: an idle agent admits the next event immediately, with `execute_agent`'s one-run-at-a-time guard as the only backpressure). Exposed in the agent editor's guardrail section for reactive agents of every mode, in `web/src/types/agent.ts`, zh/en i18n.
- Free/Focused burst-merge window now tracks the cooldown (`clamp(cooldown, 1s..30s)`): a 2s cooldown used to be silently overridden by the fixed 30s merge. The 1s floor keeps one multi-metric report folding into a single admission even at cooldown 0.
- An EXPLICIT cooldown caps the Structured debounce too (`min(debounce, max(cooldown, 1s))`): setting cooldown 0 while the debounce kept its default 30 silently re-paced an "on-demand" image agent to one run per 30s. The cap only fires when `event_cooldown_secs` is set — no pre-existing agent can have it (the field shipped with the cooldown feature), so unset-cooldown agents keep the debounce's historical meaning untouched.
- A busy event admission is now a DROP instead of a retry: `execute_with_retry` treated "already executing" like a transient fault and retried after a 5s backoff, queueing a phantom second run behind the in-flight one (with on-demand cooldowns every burst became a back-to-back run queue). It now returns without retry, mirroring the scheduler's treatment of the same error.
- The event dedup map retains admission timestamps for 1h (was 360s = 6× the old fixed cooldown), so configured cooldowns up to an hour still see their timestamp.

### Fixed — chat/agent narration guard
- A COMPLETE reply ending in a politeness closing ("随时告诉我，我来帮你一步步实现！") was misread by the narration-collapse guard as an unexecuted action promise — the pattern table matched "我来帮" anywhere in a ≤500-char reply. The nudge round it launched re-entered thinking after the answer had already finished streaming (the "r2 thinking after reply complete" report), and the small model answered the nudge's "output the tool calls as a JSON array" directive with a bare `[]`, which then became the persisted final answer (2 chars; memory extraction skipped it as too short). Promise phrases now only count when they LEAD the reply (first 80 chars): politeness closings at the tail no longer trigger the nudge, while real promise-led collapses ("我来检查仪表盘…") still do.
- The nudge prompt is now decision-first and explicitly bans the empty array: small models follow the FIRST imperative they see, so the old "output tool calls as a JSON array NOW" lead got literal `[]` compliance whenever no tool was actually needed.
- Post-nudge degenerate output is recovered on all three tool loops (text streaming, multimodal, scheduled-agent executor): when the nudged round answers with a bare `[]`/`{}`/`null` (new `is_degenerate_final_output`), the pre-nudge narration is restored as the final reply — deterministically, no extra LLM call — and the bare container is suppressed from display. Without a nudge in play, degenerate finals now trigger the existing no-thinking retry (streaming) or the Phase-2 tool-result summary (executor) instead of being saved. Non-empty JSON arrays stay legitimate answers.
- The narration guard log's `chars` field reported BYTES (920 for a ~300-char Chinese reply — which made the 500-char exemption look like it should have fired); it now reports characters.

### Fixed — same-class sweep (over-broad patterns, degenerate output, CJK byte thresholds)
- Tool-call cleanup destroyed DATA answers: the fenced-array pattern stripped any ```json block containing "name" (a quoted device list `[{id,name,online}]` was deleted from the reply), the leading-object branch stripped any leading `{name,…}` object (a data object like `{"name":"obs-target","url":…}` left an empty reply), and an early data array (`trend: [1,2,3]`) permanently blinded the pass to a later REAL call array. Fenced arrays now require "arguments", the object branch requires tool-call shape (name + arguments), and the array scan advances past non-call spans. Unfenced name-only arrays keep the legacy strip (pinned by existing tests); arrays inside code fences are treated as display-formatted data.
- Multimodal degenerate checks only covered fence-only output: a `[]`/`{}` summary or final reply was accepted as content at three sites — all three now use the full degenerate set and fall back to formatted tool results / the retry fallback.
- The scheduled-agent Phase-2 summary accepted a bare `[]` as the agent's final analysis (only emptiness was checked) — degenerate summaries are now rejected and the executor falls back to building the analysis from tool results.
- The "content is preamble" gate counted BYTES (<200), so a 100-char Chinese preamble (300 bytes) read as a complete answer and skipped the forced error-recovery summary; the threshold now counts characters.

### Fixed — same-class sweep, round 2 (frontend mirror, question-shaped asks)
- The web UI's `cleanToolCallJson` carried a mirror of the backend's over-broad fenced-array pattern: it required only "name", so a device list quoted as a fenced JSON data block was deleted from the rendered reply even when the backend kept it. The fenced pattern now requires "arguments" too; a vitest regression pins it (the old regex provably deleted the block).
- Instructional questions ("如何创建设备？", "how do I create a device?") contain action verbs and were treated as action requests: a correct how-to answer got the "requested action was NOT successfully executed — the reply above is a progress report" callout, and the list-only dead-end guard could demand a phantom `neomind device create`. `user_message_requires_action` now excludes instructional-question shapes; genuine requests phrased as questions ("你能帮我创建吗？", "can you create…") still trigger both guards.
- `cleanup_thinking_content` gated on BYTES (<200), so a 100-char Chinese reasoning block (300 bytes) got the repetition rewrite; it now counts characters.
- API memory-write logs reported `chars` as bytes (the same mislabel that muddied the narration-guard investigation); they now report character counts, matching the response payload.

### Fixed — self-review of the guard fixes (regressions the fix itself could introduce)
- The post-nudge restore was NOT scoped to the nudge round: if the nudged round recovered real tool calls and a LATER round ended degenerate (`[]`), the round-1 narration would be restored — discarding the tool results and resurrecting a promise as the final answer, exactly what the guard exists to prevent. Restore now requires the current round to be the nudge round (streaming) / an armed flag disarmed by any round that produces tool calls (executor); the executor also replaces a degenerate final with the completed-rounds message when there are no tool results to summarize. Pinned by a MockLlmRuntime test (narration → nudge+tool → `[]` → retry) that fails without the gate.
- The cleanup span matcher was the last non-string-aware bracket scanner: an UNBALANCED bracket inside a shell argument (`grep 'a]b' f`) closed the span early, failed the JSON parse, and leaked the whole tool call as visible text. Now string-aware like the parser and the streaming detector.
- The instructional-question gate was position-blind: "帮我删除这个设备，不知道怎么操作" (a genuine request with filler) was demoted to a question and lost its completeness guard. Markers now only demote when they LEAD the first action verb.
- No-tool-results executor turns ending in `[]` kept it as the conclusion (the Phase-2 path needs tool results); the final fallback now also triggers on degenerate text.

### Fixed — model-facing guard prompts were bilingual in one instruction
- The narration nudge and the stated-intent mismatch directive each stated the whole instruction twice, once in Chinese and once in English. Small models drift into the language they read LAST, so a Chinese turn could get nudged in a mixed prompt and answer in English. Both prompts now pick ONE language from the narration being corrected (CJK present → Chinese, else English); tests assert neither variant contains the other language's sentences.
- Verified on the real minicpm5-2b: a promise-led Chinese turn nudged three times (budget), stayed in Chinese throughout, produced no `[]`, and ended with the progress-report note.

### Changed — narration guard tuned (one retry, and never against the user's explicit "don't execute")
- Nudge budget 3 → 1. The old budget came from a session where extra rounds didn't help, and a 2026-10-21 run reproduced that: three nudges, the model repeated the same promise three times, tens of seconds per round wasted. This guard is a SEMANTIC guess over prose (unlike Aider/Cline's structural "no edit block / no tool call" retries), so it gets one attempt; beyond that the turn-end label is the safety net.
- A user who asks for a plan only ("先不要执行，只告诉我…", "don't run it, just tell me…") now suppresses the narration nudge, the promise backstop label, the turn-end completeness note, and the list-only coercion for that turn. Previously a promise-shaped plan could be nudged into executing — contradicting the instruction — or labelled as a failed turn. Applies to all three loops; verified by a MockLlmRuntime test that fails without the suppression.

### Added — turn guard ledger (C1, behaviour-preserving)
- Every guard decision now flows through one pure decision table (`streaming/guard.rs`: `should_nudge_narration`, `should_label_narration`, `should_inject_promise_directive`) and is recorded as a structured event — `turn guard decision guard=… outcome=… round=… reason=…` — plus a per-turn `turn guard ledger summary` line. Guards covered: narration nudge, narration label, promise directive, list-only coercion, explore recovery, incomplete-action note, degenerate restore/suppression, plan-only suppression.
- No behaviour change: each `should_*` mirrors the exact inline condition it replaced (budget 1, plan-only suppression, iteration/wall-clock caps, directive threshold). 908 tests pass unchanged.
- Why: guard firing rates and their outcomes were previously reconstructible only by reading prose logs after an incident. Verified on the real minicpm5-2b: a plan-only turn logged `plan_only_suppression / narration_nudge / narration_label = suppressed`; a promise-led turn logged nudge `fired` (round 1) → `skipped / budget_exhausted` (round 2) → label `fired`. This ledger is the measurement layer for deciding whether the nudge (and which remaining guards) still earns its latency budget.
- Dropped by decision: the follow-up "promise → execution ladder" (auto-execute read-only commands stated by the model → force one round for mutations → label) will NOT be built. Auto-executing commands extracted from model prose turns prompt-injected text into execution (for a gain of one round); "force one round with the stated command" duplicates the existing nudge trigger; and the extractor only recognises `neomind …` commands, so the ladder could never replace the guards it was meant to subsume. The ledger data decides the nudge's own fate instead — chat path may drop to label-only, scheduled agents keep it.

- Nudge effectiveness is now measured, not argued: the ledger records what the retried round did (`narration_nudge_outcome`: fired = a tool call appeared, skipped = still none).
- The eval harness ingests the ledger: `lib/server.py` exposes the captured server log, `run_eval.py` parses the `turn guard decision` lines into each case record (`guards.fired/skipped/suppressed` + nudge observed/recovered), and `report.py` renders a **Turn Guards** table plus the nudge effectiveness ratio in the grade card. Old score lines without guard data degrade gracefully; `test_guard_metrics.py` covers the parser (ANSI-coloured lines), the ratio, and the report.
- Verified end-to-end on the real minicpm5-2b: the incident-shaped greeting case (`smoke-good-001`) recorded **zero** guard events (no false-positive nudge); a probe case that forces a promise was captured as `narration_nudge=fired → narration_nudge_outcome=skipped → narration_nudge=skipped/budget_exhausted → narration_label=fired`, and the report rendered **0/1 (0%)** nudge effectiveness for it.

### Fixed — eval harness (found while running the first guard-data batch)
- Pre-flight contradicted the runtime: it always probed `{endpoint}/v1/models`, while the OpenAI-compatible runtime uses the instance endpoint AS-IS (the adapter appends only `/chat/completions`), so the working config (`…/v1`) false-failed and following its hint (base URL) would have created a broken instance. It now probes both conventions (`{endpoint}/models`, then `{endpoint}/v1/models`) and fails only when every candidate fails; new tests pin both conventions.
- `--case-id` bypassed `--lang`/`--workflow` (the filters sat in an `else`), so `run --lang zh --case-id X` also ran the en mirror of X (the zh/en sets share ids by design). Every filter now applies; `test_select_cases.py` covers it.
- Wedged turns lost their guard ledger: the turn-error path returned before parsing the logs, so timeout/agent-error cases — exactly where the ledger explains the wedge — recorded nothing. The ledger is now captured before `srv.shutdown()`; verified with a forced 60s timeout (recorded `list_only_coercion=fired`).

### Changed — interactive chat keeps labels, not behavioural guards
- `StreamSafeguards.behavioral_guards` (default **false**): the text chat path no longer runs the narration nudge, the list-only coercion, or explore recovery. A promise-shaped reply ends the turn with the existing progress-report label instead of an extra LLM round; a read-only dead end ends with the completeness note instead of a forced continuation. Rationale: the 2026-10-21 targeted A/B (10 cases x 2 rounds) showed no measurable lift, a weak harm signal (the one coercion-fired case timed out in both rounds while the off arm produced a verdict), and false labels were the observable cost.
- The behavioural path stays compiled and tested via `with_behavioral_guards(true)` so it can be re-enabled with evidence. Scheduled-agent executions (the executor `tool_loop`) keep their own nudge — nobody is there to say "continue". Multimodal chat is unchanged (single-shot nudge, separate flow, not covered by the text A/B).
- Verified on the real model: `device-control-stop-pump` records `behavioral_guards_off`, fires no action guard, and passes (cmd_ok + device_command_sent).

### Fixed — completeness note false-positive on a successful device control
- `device control <id> stop` (exit 0) still produced "the requested action was NEVER executed": the ask classifies as `disable/stop` (no domain keyword — "pump-A" is not one), the command classifies as `control`, and the matcher required an exact class match. A control mutation now delivers the verb class when the verb is a standalone token (`stop`/`disable` → disable/stop, `start`/`enable` → enable/start); unmatched verbs still fail. Found by the guard-ablation ON arm; regression test replays the live message + command.

### Added — eval model-identity guard
- `run` / `regression` now ask the server what it is actually serving (llama.cpp `/props` → `model_path`, else `/models` ids) and **refuse to start** when it does not match `AGENT_LLM_MODEL`; `--allow-model-mismatch` overrides, and an unknowable identity (proxy) stays advisory. Each run writes `served_model.json` for provenance.
- Why: a 2026-10-21 A/B silently ran on `lfm25-2.6b` because port 29375 had been swapped by another process; the only hint was `max_ctx=128000` in the arm logs. A run on the wrong model produces plausible numbers that invalidate every conclusion.

### Added — guard ablation switch (eval A/B)
- `NEOMIND_GUARD_MODE=off` disables the five post-hoc action guards (narration nudge, narration label, promise directive, list-only coercion, incomplete-action note) so an A/B run can measure their net lift against the same cases. Output sanitizers (degenerate `[]` recovery) and safety caps (loop break, dedup, iteration/wall-clock bounds) stay active — they are correctness/safety, not action guards.
- The turn records `guards_disabled` in the ledger so an off-arm run is self-identifying. Verified: a case that normally fires `incomplete_action_note` records only `guards_disabled` with the switch off.
- Also fixed a redundant `as u32` cast in the executor's error-probe backoff (clippy `-D warnings` gate).

### First guard-data batch (5 real zh cases, minicpm5-2b)
- 3 hard-pass, 2 wedged at the 300s cap (both rule-creation cases; the model stayed in a tool loop).
- **Zero nudge rounds across all five cases** — the narration nudge was not the active layer on real traffic; the older `list_only_coercion` (fired round 3) and `incomplete_action_note` (fired round 4) did the work, and the coercion-fired case was one of the two that wedged (watch item).

### Known sharp edge (not changed this pass)
- `detect_json_tool_calls` accepts any array with a string "name" field as a tool call, so a model reply that IS a JSON data array with name-bearing rows can be executed as phantom tool calls ("unknown tool Demo" errors instead of displaying the list). Tightening detection to require "arguments" risks breaking real argument-less calls (`{"name":"get_time"}`) that currently execute; it needs its own change validated against the eval baselines.

## [1.2.2] - 2026-10-20 — round-based chat timeline, local vision companion, memory reliability, and device runtime-metric fixes

The chat reply is now organized by execution round instead of by widget category: each round owns its reasoning, intermediate output, and tool calls, while the final answer stays a separate reading surface. The built-in LLM can also run a local vision companion alongside the main text model, memory extraction got a full reliability pass (a Chinese-bullet panic, merge and limit bugs, and cross-writer races had been silently losing facts), and the pending device and auto-onboard fixes from the previous Unreleased section are included below.

### Added — builtin LLM vision companion
- The built-in LLM can run a local VLM companion alongside the main text model, so image understanding no longer requires switching the whole conversation to a multimodal backend.
- Vision tool calls now prefer local `builtin-vlm-*` companions ahead of cloud multimodal backends — lower cost and LAN latency — with clearer guidance when no VLM is installed.
- Added companion role/capability plumbing, candidate-selection tests, and an ignored end-to-end VLM eval driven by `NEOMIND_TEST_VLM_ENDPOINT`.
- Companion engine knobs decoupled from the main model: `NEOMIND_BUILTIN_VLM_CTX` / `_KV` / `_NGL` override the companion specifically (unset = follow the shared knobs); previously the main-model `NEOMIND_BUILTIN_LLM_CTX/KV/NGL` silently moved the companion too. Port (`_VLM_PORT`) and the kill switch (`NEOMIND_BUILTIN_VLM=off`) shipped earlier. `restart?vlm_ctx=&vlm_kv=` respawns ONLY the companion (the main model keeps serving); the settings card exposes companion ctx/KV through the same dialog pattern as the main engine settings.
- The builtin card was rebuilt as three zones: identity (model name as the title, ONE status voice), an engine list where main and companion render from the same row template (`name · ctx N · KV x · ×slots`, status pill, gear — equal heights, design-system type tiers), and a weight-ordered action row. The companion's status block always reports an effective ctx (instance → override → model default) plus KV and slot count.
- Agents can pin the vision companion as their engine (the agent editor's backend dropdown includes it; the chat picker keeps the default filtered list and activate-on-companion still 400s — agents pin `backend_id`, they don't activate).

### Fixed — builtin LLM vision companion
- Companion lifecycle and status: an installed companion now starts even when the main model is deleted, and `status` reports its block in every branch (it used to blink out mid-download). Delegated image turns no longer deliberate a redundant vision-tool call (small models burned minutes of thinking before an empty answer); VLM candidate order is deterministic with local companions first.
- Wizard: the companion block sits above the primary CTA, collapses to a one-line hint when the selected main model already sees images, and delete refreshes the models list. Chat upload gating polls at 8s with focus refresh, and only while the active model is text-only.
- Delegated image turns no longer dump the injection into the user's chat bubble: history keeps the original message + image attachment (thumbnail as on any upload), and the combined prompt reaches the LLM only, via a one-shot transient that can never leak into a later turn.

### Fixed — memory extraction reliability
- A byte-slice PANIC on unlabeled Chinese bullets killed the extraction task and lost every fact of that turn (the main driver of the observed `user_facts=1 persisted 0`); merging into a full file dropped all fresh facts and then tripped `2001 > 2000` rejections; extraction fitted against CONFIGURED limits while the store validated DEFAULTS, rejecting every write for users who raised limits. All fixed.
- Per-instance write locks let extraction, API handlers, and background marker jobs silently roll each other back — locks are now shared per memory directory, guarded by an adversarial lost-updates test.
- Persistence is marker-aware (`append_facts`): over budget, regenerable marker bodies shrink before facts, tags never split (an orphan tag used to trigger a recovery path that deleted user content). Pre-filters: 300-char fact cap, n-gram fuzzy dedup (the exact normalizer is blind to reworded Chinese), CJK facts exempt from the ASCII junk floor.
- Default limits raised user 2000→4000 / knowledge 3000→6000 (persisted `memory_config.json` values are unaffected).

### Added — chat
- Round-based execution timeline (`TurnTimeline`): each round groups thinking, intermediate output, and tool calls; rounds collapse independently, and the final answer is rendered outside the timeline.
- Floating scroll-to-latest pill on both the chat page and the floating panel; the panel now respects the user's scroll position instead of snapping to the bottom on every stream update.
- Streaming caret, live thinking/running-tool labels, and per-tool success/failure plus live duration.
- Image lightbox for markdown images and user attachments; code-block wrap/copy/expand controls; horizontally scrollable tables.
- Screen-reader announcements for turn start/completion, `role="log"`/`aria-busy`, and Radix collapsibles with `aria-expanded`.

### Changed — chat
- Process cards use a neutral `muted-20` surface with a softer 8% border; removed the warm/cool fills and colored left rails.
- Assistant process cards and the final answer now share the same content measure; paragraph-level `max-w-prose` was removed so the answer no longer looks narrower than the card.
- Chat typography raised to 14/15px with paragraph and heading rhythm; intermediate output previews now match the tool-name size (14px).
- Tables are no longer boxed or zebra-striped: header band + 1px horizontal rules, no vertical lines.
- Completed tool/round checks are muted; color is reserved for running, failed, and the outer summary. Round tool counts are text ("17 tools" / "17 个工具").

### Fixed — chat
- User-message code was white-on-white in light mode and dark-on-dark in dark mode; code surfaces are now variant-scoped and readable in both themes.
- Code blocks no longer inherit Tailwind Typography's dark `<pre>` background.
- Removed the redundant divider between thinking and the rest of the same round.
- English pluralization for tool, round, and character counts.

### Cleanup — chat
- Removed the obsolete `ToolProcessBlock`, its test, and unused chat tokens/mappings (`--thinking-bg`, `--thinking-border`, `--tool-*`, `--msg-ai-bg`); `--thinking-text` and the user-message tokens remain.

### Fixed — devices
- Device detail page rendered only "-" cards when a type's template didn't match the device's real payload: `metricDefinitions` whitelisted template ∪ `is_virtual` metrics, hiding runtime auto-extracted metrics (`is_virtual=false`) — the only ones with live values — so the page and its per-metric history dialog (whose only entry point is the card) were empty while `/current` returned data. Cards now render every metric the device actually reports; the dashboard data-source picker gets the same fix, with a "Runtime" badge distinguishing reported metrics from virtual ones.
- `GET /devices/:id/telemetry` without `?metric=` whitelisted only template ∪ transform ∪ template-sub-path metrics, so metrics the device actually reported (auto-extracted names absent from the template) were invisible to the default query — and with an oversized template the request 400'd outright (`Too many metrics requested: 269 (max 50)`); metrics that exist in storage are now included alongside template metrics.
- deviceSlice synced `online/status/last_seen/transport_*` from the `/current` envelope's top level (always `undefined` — the fields live under `data.device`), making the status writeback to the devices list a silent no-op; it now reads them from `data.device`.
- Device-type wizard's "import metrics from JSON" turned every flattened path into a snake_case metric name (`key.replace(/\./g,'_')`), but template metric names double as extraction paths (`extract_by_path` resolves dots/`[index]`, never snake_case) — every imported metric was permanently unextractable (the ne302_camera incident: a pasted config export became 269 dead `config_*` metrics). Names now keep the dotted path, and the import rejects config exports (root `config`/`export_version`/`config_magic_number` signature). Dead `normalize_path` (same snake conversion, zero callers) removed from the discovery module.

### Fixed — auto-onboard (draft → device type)
- Type-signature reuse matched on (semantic, data-type) sets only, ignoring paths — `{"temp":21}` and `{"sensors":{"temperature":21}}` hashed identically, so the second device silently reused a template whose paths extract nothing from its payload (all metrics gone, only `_raw`). Paths are now part of every metric signature (exact-hash and Jaccard similarity).
- A draft was finalized from its FIRST uplink frame: analysis fired at one sample and later frames were discarded by a status gate. Follow-up samples are now stored while the draft awaits review (or sits in failed analysis) and re-run the analysis — a null/missing field in frame one no longer vanishes from the generated type permanently.
- Template data types came from the semantic type (numeric battery/rssi fields → String, breaking charts and numeric transforms); the OBSERVED data type now wins, semantic types only fill unknown/all-null observations.
- Array-container metrics were named with a literal `$.` prefix (`$.sensors`) that leaked into the UI, history queries and dashboard data-source lists — now stripped like leaf paths. Draft approval no longer hardcodes `json_path: "$.value"` into every auto-registered device (dead config today, a trap if json_path filtering is ever implemented).

### Fixed — misc
- `unified_pipeline_test` missed the new `builtin_version` field and broke workspace-wide test compiles; dashboard dropped the redundant selected-component floating text toolbar; extension pages crashed in dev.
- Chat reply-polish follow-ups: long tool JSON contained in scrollable blocks, attachment preview stays with the composer, assistant content centered, interruptible stream wait + intent-guard fixes, live-model incident-replay evals.

### Added — device types
- `ne302_camera` builtin template (NE301-compatible protocol plus `metadata.trigger_type`, capture/sleep commands, `store_raw=false`), seeded insert-only like NE101/NE301.
- Device-type list: attached-device count per type (new column + card stat) with a delete-confirmation warning when devices are still attached; "Built-in" origin badge — `builtin_version` was a dead never-set field, now stamped by the seeder, threaded through the devices registry (both conversion directions preserve it), and exposed in the list/get API.

## [1.2.1] - 2026-10-15 — live-Jetson hardening: rebuilt runtime, layered self-heal, and chat-driven extension installs

Two days of live runs on an NG4520 (Orin, 7.4 GB) diagnosed and closed a full fault chain: the first CI-built llama.cpp runtime SIGILL'd on every Orin (Neoverse build host compiled SVE; A78AE has none), llama-server stderr went to /dev/null so deaths were invisible, an 8K effective window (4-slot KV split) wedged the 2B model, memory extraction raced chat on the shared server, and seven OOM kills each left chat dead until a manual restart. Everything below was diagnosed on-device, fixed, and re-verified (kill-tests included).

### Upgrade notes (1.2.0 →)
- Single-slot stays the default (`--parallel 1`: one slot owns the full window; concurrent requests queue) and is now **fully configurable** — env `NEOMIND_BUILTIN_LLM_PARALLEL` (`1`-`16`; `0` omits the flag for upstream's own default), or the engine-settings dialog / `restart?parallel=N` at runtime. Leaving it unset is viable now (4 auto-slots on b11609): the platform reports /props ctx VERBATIM for the builtin — the old divide-by-slots budget silently shrank the window 4× (the 8K-wedge class). Raised concurrency shares the unified pool; over-commits degrade through the context-overflow retry ladder.
- **Jetson runtime asset replaced**: the SIGILL-ing `runtime-b11609` tarball was rebuilt natively (armv8.2-a) and the SHA pin moved. Devices that cached the broken asset must upgrade AND clear `data/llama-server/b11609-jetson/`.
- Downloaded models now coexist on disk — switching is an active-model pointer + respawn (4-5 s), never a re-download; `POST /api/builtin-llm/restart?model=<id>` switches. Disk usage grows ~1.5-3 GB per model; delete explicitly when space matters.
- **Default builtin model → LFM2.5-2.6B** (2026-10-10 production testing on the NG4520: LFM and Qwen3.5-4B were the two best real-world performers; the 2026-09 harness eval's MiniCPM pick stays on record in the registry notes). Already-installed boxes keep their active model — this moves the default/recommended entry for new installs and the wizard's preselection.
- The spawn RAM guard budgets `min(total×70%, available−256 MB)` plus the live server's RSS. Default context now follows a **device-RAM tier** when unset (`<8GB→16K`, `8-16GB→32K`, `16-32GB→64K`, `≥32GB→model default`), guard caps floor to **power-of-two buckets** (8K/16K/32K/64K/128K — no 81244-style figures), and the engine-settings dialog exposes ctx / slots / KV. `NEOMIND_BUILTIN_LLM_CTX` / the restart API still override both.
- `neomind extension market-list` prints a compact table (~5.5 KB; 318 B with a keyword filter); `-v` restores the full dump. Memory extraction may now start up to ~2 minutes after its turn (deferral window).
- Edge-box recipe (applied on the incident box): `OOMPolicy=continue` on neomind.service, zram at 150% of RAM, **`vm.swappiness=30`** (the brief swappiness=150 trial made the incident worse — see the Added section), `vm.watermark_scale_factor=125`.
- Builtin spawns default to **q8_0 KV cache + flash attention** (`-fa on -ctk q8_0 -ctv q8_0`): near-lossless, roughly halves KV memory — measured on the incident box, 32K + q8 KV holds less device memory (nvmap 2.36 GB incl. runtime growth) than 16K + f16 (2.29 GB). `NEOMIND_BUILTIN_LLM_KV=f16` restores the old behavior.

### Added
- **OOM resilience**: a watchdog respawns a dead llama-server (~3 s verified), with a liveness gate against double-spawns (alive-but-unresponsive escalates to kill-then-respawn after ~5 min); the ctx RAM guard gained replacement semantics (the live server's RSS counts as free) so status polls no longer floor the window to 8192; with the systemd recipe above, a child OOM kill no longer restarts the whole service and the UI stream survives.
- **KV cache quantization is the spawn default** (see Upgrade notes): the biggest per-window memory lever, and what makes the 32K requirement viable on 7.4 GB boxes again. The measurements that explained the incident series: llama's GPU allocations live in **nvmap** (2.4 GB at 16K+f16), invisible to process RSS and meminfo buckets — "free says 3 GB" while the OOM killer disagreed; and zram compressed llama's float16 data at only 1.36:1, so the swappiness=150 trial bought almost no memory while causing the kills.
- **Multi-model coexistence**: `installed_model()` prefers `data/models/.active-model` (registry scan as fallback); delete clears the pointer; status exposes `installed_models` + `active_model`; the wizard's per-model button is download / switch / currently-active.
- **Host awareness**: the slim prompt carries a one-line host summary (OS, kernel, arch, CPU, RAM, LAN IP) — "what are you running on" answers with zero tool calls; `neomind system info` gains a full `host` section; OS commands (`df -h`, `ps aux`, …) are the sanctioned fallback for deeper detail.

### Fixed — llama.cpp runtime & agent loop
- b10545 → b11609 with runtime-variant selection (Jetson / linux-CUDA / CPU; driverless hosts degrade instead of failing boot); `/props` ctx is reported verbatim with per-slot budgeting for our spawn; llama-server stderr now lands in `server.log` beside the binary, and `wait_healthy` says "exited during startup" instead of blaming a 60 s timeout.
- Memory extraction defers to foreground chat (process-wide counter + 15 s startup wait, 120 s cap) — the background/foreground race returned empty content after retry; empty-content failures now log a root-cause split; stored-vs-probe capability disagreements warn with the arbitration rule (stored wins).
- `neomind extension get` printed nothing with exit 0 (dropped return value); deleting the builtin model no longer leaves an orphaned, still-selectable backend instance; the wizard skips the fake "downloading 0%" ceremony for installed models.
- The shell tool refuses `echo`ed fake tool-result JSON (exit 126 + a cure message naming the real command) — a 2B model once answered an install request by printing a fabricated success payload.
- Virtual-device guidance: the device-onboarding skill gains a simulated-data-source scenario — `device write-metric` as THE simulation tool (any metric name, adapter-independent, device goes online and rules/dashboards/data-push react), with bridge `send_frame` explicitly marked downlink-only for real bridge-attached hardware — and the CLI domain index labels write-metric the same way. A live 2B session had retried the bridge downlink tool against an internal-mqtt device four times and invented `device control enable` instead of ever using write-metric; the cross-domain BM25 gate now also guards the reworded description.

### Fixed — extension ecosystem
- Metrics self-heal: 3 consecutive empty cycles reload the extension (config re-applied); 3 ineffective reloads give up with a one-time ERROR; never-produced extensions (unimplemented `produce_metrics`) stay debug-silent. paddle-ocr-v6 now implements its producer (NeoMind-Extensions 897b4e4).
- `market-install` reported "✅ installed" with exit 0 for unknown ids — the handler's 17 failure paths return HTTP 200 with an inner `success:false`, and the CLI now reads the inner verdict (`bogus` → exit 1 with the real error, verified on-device).
- The extension-management skill prescribes the exact three-command install flow, CHECK-FIRST (already installed → report, don't install) and warns on exact ids; a skill-vs-extension hint rides the skill tool's load failures; a 24-query cross-domain BM25 gate caught and fixed 4 skill-ranking collisions.
- Memory-extraction parsing: iterative separator stripping (the old pass wrote literal "- : 平台名称：" entries), word-boundary `fact` stripping ("factory" no longer mangled), case-insensitive tags, junk gate (<6 chars, assistant-meta chatter); merged-facts logs report post-dedup counts.

### Fixed — frontend
- The builtin-engine ctx dialog now offers a **16K preset** (`[16K, 32K, 64K, 128K]`, previously the smallest choice was 32K): 7-8 GB edge boxes had no selectable stable window — the NG4520 settled at 16K after repeated 32K OOM kills (see the OOM-resilience section). Presets are now a single shared constant.
- A mid-turn WebSocket drop hands the display to the pending-stream poll immediately (frozen bubble → live snapshot → history on stall) instead of waiting for a manual refresh; chat stats like "497289h 3m" (server seconds vs local ms on the interrupted-turn path) are fixed by a `normalizeTimestampMs` helper on every history ingest.

### Investigated — MiniCPM5-2B eval scores
- The 39% eval score traced to the eval harness (text-protocol probes plus a 1.15 repeat-penalty from its own launcher), not the product: registry and catalog pin 1.05, and on the product's actual native-tool path an on-device A/B (1.05 vs none) scored 3/3 correct calls in both. No builtin change and no per-model prompt patches; the recommendation to the eval side is protocol alignment (native tools). (The later default flip to LFM2.5-2.6B came from 2026-10-10 production testing — see Upgrade notes — not from this eval.)

### Fixed — build & release
- The `linux-aarch64-jetson` runtime asset was rebuilt natively on Orin (`-DGGML_NATIVE=OFF -DGGML_CPU_ARM_ARCH=armv8.2-a`) and republished over the SIGILL-ing CI build; `build-llama-server.sh` and the Runtimes CI workflow carry the same pin (NeoMind-Runtimes 26c9b92).
- `RuleStore::memory()` returned the path-keyed process singleton for every `:memory:` open — parallel store tests counted each other's rows, and the same commit failed CI on one runner while passing on another. `memory()` now builds a fresh in-memory backend per call (3× `--test-threads=8` stress runs clean).


---

## [1.2.0] - 2026-10-10 — review-hardening wave, small-model guardrails, and the decision layer moves out
Three threads: every actionable finding from a full pre-push review (3 high, 20 medium, the low-severity backlog) is fixed with gates green; the decision layer's full arc plays out pre-release — operable (config API, settings UI, ask endpoint), then benchmarked against the Jev/System-One usage contract and moved OUT of the platform entirely (the laya-decision extension owns it end-to-end); and the file tools + small-model guardrails are rebuilt from five live widget-task diagnostic runs. A sixth-through-eleventh live-run wave followed: guardrails rebuilt from eleven recorded widget/extension task runs across four model tiers (2B→DeepSeek), the widget pipeline closed end-to-end, and the decision layer's LLM-injection modes (prefill/guidance) removed after checking them against the Jev/System-One usage contract.

### Upgrade notes (1.1.2 →)
- Session-scoped REST endpoints (history/pending/delete/clear, `__CANCEL__`) enforce the same first-claim ownership as the WS attach path — a foreign authenticated principal now gets 403 instead of reading/writing another user's session.
- Desktop `neomind api-key/user` now execute in-process against the running server (previously a silent GUI-exit-0 on the desktop alias); `user reset-password` and extension-local subcommands still need the full CLI and say so.
- Deleting a session cancels its in-flight turn and drops the pending snapshot; the cancelled WS ack carries sessionId (shared-socket views no longer reset each other).
- The event-bus carries Binary values tagged (`{"$binary": …}`) instead of bare base64 strings; the storage read-back heuristic no longer re-detects types.
- The decision layer moved out of the platform entirely (three removal waves, pre-release): no `/api/decisions*` endpoints, no settings tab, no platform code. The decision model is exclusively the laya-decision extension (own sidecar, `decide` command, extension config); the platform's extension system is domain-agnostic again.

### Added
- `POST /api/decisions/ask` — generic question decision (choice/noul/score over plain options, ranked distribution back); the laya-decision extension gains a matching `decide` command with the same shorthand. (The platform-side REST/config surface this entry originally shipped with was later removed by the decision waves below — the command on the extension is the surviving surface.)
- File tools v2 (industry-pattern upgrade): `file_edit` batch edits (validate-all-then-apply atomicity), append mode, whitespace-tolerant fallback, JSON/TOML syntax gates that never let invalid content reach disk, ±5-line context echo (verify without a re-read round); `file_write` idempotency (identical content is a confirmed no-op); new `file_read` (line numbers, windowed reads, binary rejection) and an opt-in freshness guard (`state`/`expected`) across the family.

- Terminal output format: a global `--format json|text` (maps onto NEOMIND_JSON; the in-process agent path was already JSON). Accepted everywhere — `--format json` is a generic CLI convention every model reaches for, and rejecting it burned live rounds.
- Guard notes as system callouts: runtime notes (incomplete action, guard-budget promise backstop) stream as `SystemNote` events rendered as a dashed callout below the reply — never merged into the message text — and persist on the message (`system_notes`) so restored sessions keep the labeling. English only, fixed.
- Built-in LLM defaults: 128K default context with a spawn-time RAM guard (KV cost model; ling30-tiny raised 8K → 128K) — the default no longer silently shrinks a raised ctx.

### Fixed — desktop CLI
- Every successful desktop command printed twice (format_output printed AND returned); `neomind api-key/user` exited 0 with no output via the GUI_OWNED trap; Windows GUI-subsystem builds attach the parent console before dispatching; backslash paths no longer misparse as subcommands.

### Fixed — chat & sessions
- Restored turns resume into the server's round (pending snapshot carries currentRound) and no longer double thinking every poll tick; reconnect-path fetch races and Panel init chains are cancellable; refreshCurrentSession won't paint session A over B.
- Pending tool results cap at 8 KiB in the snapshot; ToolCallEnd pairing direction matches the client; staleness rules agree between the sidebar list and session enter.

### Fixed — telemetry, storage & notifications
- Latest-cache refuses regressions and batches publish max-by-timestamp; the shutdown flush routes through the live store (no redb lock race during deferred open); retention's classifier stops after 16 keys.
- webhook `quality` survives the bus consumer re-write; the interval-flush retry ladder no longer stalls event consumption; /stats counts only terminal delivery outcomes.
- All-channels-failed releases the dedup key; the IM seen-set evicts oldest-quarter instead of clearing; bulk-acknowledge stamps `acknowledged_by`.

### Fixed — agents & memory
- A daily-cap refusal pauses instead of killing event agents (busy-not-broken classification + clean skip); overlapping triggers don't pollute consecutive_failures; permit-budget timeouts re-arm in 5s instead of dropping a cycle; cron agents keep one timezone across reschedules.
- image_edit caches at most two parsed font faces (was every face of every TTC, ~200 MB on macOS); summary fingerprints commit only after a durable write.
- Gemini 2.0 aliases no longer borrow the 2.5 successors' reasoning=true.

### Fixed — small-model agentic loops (from five live widget-task runs)
- web_fetch-on-invented-endpoint loops: a per-turn failure-strike breaker (identical failing call refused at #3 with a redirect), failure notes that name the right tool per task, and a dead-end injection that names shell + the neomind CLI (and the widget→dashboard install pipeline with the type=id convention).
- Shell failures were counted as successes by every control-flow reader (loop guards, retry branch, agent success-rate/journal, tool-result cache); a shared effective-success now reads the exit code everywhere. API `hint`s (schema cheat-sheets) are no longer dropped by the CLI client or the web error extractor.
- `--help` answered exit 2 as a parse error (in-process dispatch); a turn ending on an action promise is labeled a progress report; a turn ending with the requested action never successfully executed is flagged with how to resume; `--schedule-config` silently dropped non-numeric values instead of erroring.
- Bypass-family hardening across all 12 CLI domains: update-component reports ignored_keys instead of silently stripping id/type; device connection_config errors warn that typo'd fields are stored as metadata; data-push target errors list valid types.

### Fixed — widget/component pipeline (closed end-to-end across eleven live runs)
- `widget install` resolves data-relative paths AND bare widget ids into the store directory (via the full data-dir resolver, so standalone terminal runs match in-process behavior); `widget create`'s success message carries the edit→install→add-components pipeline with the `--install` shortcut and the TEMPLATE-not-deliverable warning; `widget get` reports registered/builtin/scaffold provenance instead of letting "get ok" read as "installed".
- Install-time bundle validation: `global_name` must be a legal JavaScript identifier (a display title with a space is rejected) and the bundle must actually assign that global (a bare IIFE `return` is discarded — two live installs shipped exactly that and rendered as "component unavailable").
- `widget-development.md` taught the always-rejected `"type": "custom"` add-components shape (the manifest category word, not a type); the skill checker now validates add-components `type` values semantically (builtin ∪ whitelisted example ids), so the class cannot re-enter.
- Data-relative `widget install` paths (skill docs aligned) sidestep the macOS space-path trap at the source; clap parse errors name the quote fix.

### Fixed — small-model agentic loops (sixth-to-eleventh live runs)
- Intent hints name REAL subcommands: verb candidates are checked against the live clap tree per domain (a timer spec's 停止 can no longer hijack 添加 into the nonexistent "neomind dashboard disable/stop"), and the hint resolves to the delivering subcommand (`add-components`, `channel-create`), never a class label that reads like a command.
- Turn-end completeness demands the REQUESTED mutation: successful mutations are tracked per command and must deliver the hinted (domain, action) — a `widget create` success no longer silences the note for an unfulfilled add-to-dashboard; compound commands judge per-segment; noise segments deliver nothing.
- Stated-intent mismatch guard: the same `neomind <domain> <sub>` promised in 2+ consecutive narration rounds without execution (while other tools run) triggers a pointed, once-per-turn directive to run the exact stated command — the round-8 "Let me use add-components" ×10 shape every other guard passed.
- Mutation-pattern audit against the full live CLI surface: 14 previously-untracked state-changing subcommands (market-install, push start/stop, llm activate, connector subscribe/unsubscribe, agent invoke/clear-memory, device drafts approve/reject, extension reload/build/config --set, settings set-retention) now count as mutations; the read-only detector's drifted near-copy of the pattern table is merged into the shared one (the bare " push" shell pattern had disabled dead-end detection for the whole push domain); DOMAIN_ACTIONS is locked to the live tree by a sync test (first run caught `device latest` and `push start/stop` missing).

### Fixed — extensions (agent-driven Rust development)
- `extension build` captures cargo output: the failure error embeds the labeled compiler stderr/stdout tails (color-free, bounded) and success surfaces warnings — the compile-error self-correction loop agents need (diagnostics previously leaked unlabeled via inherited stderr, or not at all to the error message).
- The scaffold's SDK pin is single-sourced from the SDK crate (a hardcoded "0.6.3" had drifted while the SDK reached 0.7.1, and ^0.6 semver locked fresh scaffolds to the stale line); the skill's project template is standalone-safe (registry dep + `[workspace]` detach — the in-repo path form without the detach fails cargo with "not in workspace members").

### Removed — the decision layer's chat consumers (injections, then the room)
- Wave 1 — the LLM-injection modes (prefill/guidance): rendering the decision model's output as natural-language hints injected into the LLM's first round, together with everything that carried it (`ChatHookOutcome::Addon` and the first-round-addon plumbing, the guidance question set, the prefill router-hint formatter, their switches/env vars/config fields/UI toggles). Two field incidents presaged it — the router hint once leaked into the user's chat bubble and stored history, and the v22 calibration shift pushed mid-conversation confidences over the guidance gates, sending small executor models into read-only loops — and the decisive argument is the usage contract of the reference System-One model (Jev/TypeSafe): decisions are consumed by CODE (routing, gating, thresholds in application code), never read by the LLM as prose advice. Live A/B agreed: small models ignore hedged hints, strong models don't need them.
- Wave 2 — the chat room itself: benchmarking where System-One layers actually earn their keep (JevPromptShield's allow/ask/block gating, Jev-Mem's 6.6× faster memory control, jevals' $0.03-vs-$2.60 judge replacement — all code consumers at chokepoints bracketing LLM work) concluded chat is the wrong home entirely: chat turns are low-frequency, prose-in/prose-out, and every consumer degenerates into advising a model. Removed the `ChatDecisionHook` chokepoint and `SessionManager` plumbing, the short-circuit answerer (SC whitelist, DOMAIN_ACTIONS and its live-tree sync test, in-process dispatch + reply rendering), the canonical router questions (tool/simple/domain heads), and the per-turn chat shadow recorder — which mattered beyond tidiness: with a backend installed for a future consumer, that recorder would have burned a sidecar call on every chat message for an audience that no longer exists.
- Wave 3 — the platform code itself: the decision model is now 100% extension-owned. The laya-decision extension already exposes its own `decide` command and sidecar, so the platform kept a client library for a server it never called — speculative infrastructure by the same definition that killed waves 1-2. Removed: `neomind-core`'s entire decision module (protocol types, sidecar client, service cache/audit/shadow) plus the `decision-native` feature and its ort/tokenizers dependencies, all four `/api/decisions*` endpoints with their config surface and settings tab, the ServerState slot/flags/`refresh_decision_layer` wiring, the decision metrics on `/metrics`, and — most satisfying — the SEVEN special-case `refresh_decision_layer()` calls sprinkled through the GENERIC extension lifecycle handlers (install/uninstall/config/marketplace), restoring the extension system to domain-agnostic. The decision layer lives in the laya-decision extension (NeoMind-Extensions repo): model, sidecar, command, config. If the ai_agent pre-run-screening/conclusion-triage integration ever happens, the typed client returns from git verbatim (`git show v1.2.0^:crates/neomind-core/src/decision/`) or gets written as a 50-line thin client shaped by the real consumer.

### Removed — WASM extension support (the wasmtime runtime)
- The runner's WASM load path, host state, event queues, and marketplace wasm build-key handling are gone; extensions are native cdylib only (`.so/.dylib/.dll`), which is the only path ever used — no `.wasm` artifact has ever existed in any deployment, the scaffold generates cdylib only, and every marketplace entry ships native builds. The runner now rejects a `.wasm` path with an explicit "no longer supported" error, and a marketplace entry that only ships wasm builds reports no compatible build instead of falling through.
- Why: the wasmtime family was the single largest liability in the tree — 37 packages (wasmtime/cranelift/wiggle/winch), recurring RUSTSEC advisories that had already broken one release attempt (2026-10-02 batch, patched to 36.0.17 the same day), and heavy compile time paid on every one of the seven CI platform builds. Same discipline as the decision-layer removal: zero-usage speculative infrastructure doesn't stay in the tree; `git show` recovers it if a sandboxed third-party extension story ever becomes real (at which point wasmtime will have moved anyway).
- Net effect: Cargo.lock drops from 775 to 673 packages (-102). The SDK loses its wasm32 cfg branches and wasm module (1600+ lines); the runner loses wasm.rs/event_handler.rs and the wasm dispatch arms; `parse_descriptor_json` moved to the native bridge it always served. The one WASM-scoped env knob (`NEOMIND_WASM_MEMORY_MB`) is gone with it, along with the SDK's wasm32 timestamp stubs and target-gated dependency block (now plain `[dependencies]`) and the `.nep` manifest doc listing wasm as a type — the field stays for serde compatibility with existing manifests, all of which already declare native.

### Fixed — decision model (surface later removed by the waves above)
- Config surface merge-on-write, full-shape PUT responses, gates restore on build, persist-first transactional PUT, engine.int8 reaching the extension engine, UI-route uninstall deactivation, honest "not enabled" reporting — every fix in this list landed on the config/REST surface that wave 3 then deleted wholesale; recorded for the archaeology (the same hardening patterns are what a future ai_agent consumer would re-need).
- Shadow config persistence verified intact (settings.redb held the operator's value); the loader no longer silently falls back to env seeds on a transient store-open failure.

### Fixed — web
- Assistant thinking/tool cards stop resizing mid-stream (full-column width); mobile welcome chips are a curated static 2-row set.
- First-run wizard model cards clamp the description to a fixed 2-line height (capped and floored — cards in a grid row are exactly equal regardless of notes length).
- Reply stats use a shared adaptive elapsed formatter (850ms / 12.3s / 2m 05s / 1h 30m) and chars/s no longer divides on empty replies (the 0-chars/s footnote).
- The terminal chat stream handles `SystemNote` events (labeled `[system]` line).

### Test
- Ownership/gates/dedup/FIFO-rotation behaviors gained positive tests; the deleted addon path took its leak-regression test with it (the injection channel no longer exists to leak); suites: cargo workspace 3459 green (test-utils gate; WASM removal took 12 tests with it) (canonical `--features neomind-agent/test-utils` gate), web 291 green, i18n parity, skill checker 520 commands + type-semantics mode clean.
- Two stale assertions that had gone red on main were fixed with the removal: `file_edit`'s empty-`old_string` test now pins the shipped v2 append semantics (with the inserted line separator), the not-found test matches the v2 "First lines" wording, and the builtin-LLM bootstrap suite reads `default_ctx` from the registry instead of the hardcoded 32K that 2ac3ba5a's 128K bump had silently outpaced.

---

## [1.1.2] - 2026-10-08 — audit fixes, live-tested chat resilience, cross-distro Linux hardening

Output of a systematic audit across telemetry, agent execution, chat/image, storage and notifications, plus a live-testing round on chat streaming and a Linux hardening pass. Every high/medium finding is fixed with tests; behavior changes operators must know are in the upgrade notes.

### Upgrade notes (1.1.1 →)
- `all` event filters without `within_secs` now default to a 300s window — previously a silent dead trigger; such agents start firing after upgrade.
- Event-agent cooldown is per-AGENT with a 30s burst-merge (all modes); N sources reporting at once run the agent once, not N times.
- Agents in Error status stop executing on schedule (one probe per cooldown window restores Active); manual invoke respects the status verdict.
- `GET /api/sessions/:id/history` serves image URLs (`/api/images/<file>`), not inline base64.
- WebSocket sessions have owners — only the creating principal can attach a session.
- Alert state machine rejects illegal transitions (acknowledge only from Active; **FalsePositive is terminal**); `acknowledged_at/by`, `resolved_at` now persist.
- Notification sends retry 3× with backoff; telemetry stats gain `write_failures`/`points_dropped`, data-push stats report real counters.

### Added
- `GET /api/sessions/pending` + sidebar indicator: sessions still generating server-side show a spinner in the session list (5s poll, circuit breaker on old backends).
- LAYA decision layer ships as the **laya-decision extension (v2.13)** — any build gains the decision runtime by installing the extension (isolated sidecar, byte-identical answers to the compiled engine); the `decision-native` feature remains for zero-process deployments.
- `scripts/update-model-registry.sh` — one-command refresh of the model capability registry; snapshot updated to 2026-10-08 (+1787 keys, alias table now survives upstream pruning).

### Fixed — telemetry & data semantics
- Event-bus `Lagged` no longer ends subscriber streams; slow rule actions spawn instead of stalling the single consumer loop.
- Bus-null no longer overwrites an adapter's direct write with the literal string "null"; virtual metrics stored exactly once (was 3×); `payload.quality` plumbed through; WS liveness counts any inbound frame.
- Agent execution: no self-trigger loops via virtual metrics; process-wide re-entrancy guard (concurrent same-agent runs no longer erase each other); event path respects backend permits and the process-global `max_calls_per_day`.
- Event semantics: completed AND windows consumed only when the run fires; journal-before-publish (a failed run never feeds dashboards "fresh" fields); bounded permit waits.
- Memory system: locks actually shared (derived Clone lied), session summaries sorted newest-first, marker files self-heal past the size cap, unchanged-input summaries skip the LLM run.

### Fixed — storage
- Graceful shutdown flushes the timeseries WriteBuffer (Ctrl+C used to lose up to 500ms of acknowledged points).
- Latest-cache invalidated on failed persist (no more values served that don't exist on disk); cache budget byte-weighted (32 MiB) instead of entry-counted.
- Retention classifies image-vs-normal by majority of the last 16 samples; `atomic_write` uses unique temp files with fsync before rename.

### Fixed — notifications & alerts
- Channel credentials scrubbed from test/delivery errors and the delivery-log DB — including Telegram bot tokens embedded in the URL path.
- Notification fan-out retries 3×, total failure escalates with per-channel reasons; data-push flushes spawn under the permit cap (a dead endpoint no longer stalls event consumption); IM router state bounded and abandoned turns persisted.
- Bulk-acknowledge counts only transitions that actually happened.

### Fixed — chat & images (live-tested)
- An in-flight answer now survives leaving the chat: pending state persisted ≤2s (tool calls and per-round narration included), auto-resumed on session enter/reconnect, 3s poll adopts server progress, 60s stall guard, no cross-session bleed, no double render, no lost first-round tool calls.
- Turn starts persist the user's message immediately (a whole turn no longer lives only in RAM); image cleanup skips files still referenced by sessions/agents; a failed image hydration leaves a visible note instead of vanishing.
- Narration-collapse guard: observed promise phrasings + trailing-colon heuristic + 3-nudge budget — long tasks no longer end their turn with "现在让我…" and read as interrupted.
- Executor read-only dead-end loops get one act-now directive; guidance-hint gates raised to 0.8/0.7.
- Desktop CLI: subprocess `neomind` resolves to the running build via `<data>/bin` alias (was a two-month-old install); data subcommands pre-dispatch with exit codes instead of silently booting the GUI.

### Fixed — platform & web
- Model registry refreshed from the 2026-08-11 snapshot (stale multimodal/context data for new models); nested `function: {name}` tool calls parse on OpenAI-compatible backends.
- Watermark `draw_text` picks fonts by glyph coverage (CJK no longer draws tofu); conclusion prose image paths upgraded to markdown image syntax.
- Startup no longer mass-reactivates Error agents; notification dedup is check-and-mark in one lock scope; alert round-trips and the generating-indicator poll hardened.
- Web: InstanceSelector ref warning, welcome-page spinner inheritance, mobile setup guide keeps its navigation header; mobile welcome suggestion chips are a curated static 2-row set (short labels, full prompts on tap); README screenshots re-shot from the current UI.
- Linux: arm64 builds set `JEMALLOC_SYS_WITH_LG_PAGE=16` (64KB-page hosts abort at startup otherwise), desktop glibc pinned to the 2.35 baseline, `.rpm` bundles attached to releases, `install.sh` supports RHEL-family nginx layouts and dnf/yum/zypper.

### Test
- ~38 new tests across the campaign, including integration passes through real consumers (event-bus feedback loop, channel retries, WS ownership, cache invalidation) that caught two regressions in the fixes themselves.

## [1.1.1] - 2026-09-30 — the watermark transcript: chat hardened end to end

Everything below traces back to one support transcript: a user asked for a watermarked copy of a meter photo, and the session failed six different ways — an uncallable tool, an unservable image, a model that narrated actions instead of taking them, a compactor that paraphrased the user's exact words away, a token budget that didn't count images, and no way for the user to see or steer any of it. Each layer now has a fix and a test that fails without it.

### fix(agent): a small model could not call image_edit correctly
- The published `operations` schema declared only a `type` enum — nothing anywhere said that `draw_text` needs `text`, `crop` needs `x,y,width,height`. Weak models guessed, serde rejected the whole call with a bare `missing field \`x\``, and the model had no way to self-correct. The schema is now a per-type `oneOf` with explicit `required`, and a pre-parse `validate_operations` returns errors that name the failing operation index and carry a per-type cheat sheet.
- `draw_text` coordinates are optional: the watermark ask ("put the current time on it") routinely arrives without any, and a hard failure aborted the whole pipeline. Omitted x/y now default to centered, surfaced as a `warnings` entry so the model can adjust.
- Every operation reports `pixels_changed`, and a zero-pixel edit warns: the "watermark was never visible" failure used to return plain success, which the model relayed as *done and verified*.

### fix(api): the flat image route regressed to a 400
- The img-T1 storage rework made `GET /api/images/<file>` require the three-segment device layout, breaking every URL `image_edit` returns — chat markdown images rendered as broken. Both layouts are served again; the handler's parsing/anti-traversal logic is shared between them and unit-tested for each.

### feat(chat): the narration-collapse guard — when the model says it will and doesn't
- A text-only round that promises an action ("我现在使用 image_edit 工具…") used to end the turn with that promise as the answer. All three tool loops (text chat, multimodal chat, scheduled agents) now detect the promise, record what was said, and run one pointed retry; a second narration is accepted. The behavior tests this shipped with caught the guard being dead code on the scheduled path's legacy text branch before it ever ran in production.

### feat(chat): context compression you can see and steer
- The usage ring's card gains **Compact** and **Clear** actions (`POST /api/sessions/:id/compact` with force semantics, `POST /api/sessions/:id/clear`), on both chat surfaces (page and side panel), backed by `end` events now carrying the model's measured window (`maxContextTokens`), so the meter's denominator is the real one. Both routes are registered in `/api/docs` (swagger + the human-readable routes table).
- The compaction model is configurable from Settings → Preferences (a selector over the configured LLM instances; "session model" is the default). An instance that no longer resolves falls back to the session model silently.
- Summaries are generated from a structured template (tasks / verbatim user instructions / entities / open items) instead of free-form paraphrase; a new optional `summary_instance_id` setting routes compaction to a smaller dedicated instance; and a failed summary LLM now writes a deterministic no-LLM digest — the summarized messages are about to be filtered out of the window, so compaction must complete with *something*.

### fix(agent): the user's exact words survive compression
- The last three user messages are never covered by a summary — a paraphrase loses the draw-text string, the threshold, the name. Hard-budget eviction now drops assistant/tool filler before user messages.
- Store-side and context-side summary boundaries used opposite conventions (`>=` index vs `> index`): one message per cycle was dropped without being summarized, and the clamp could cover the boundary user message outright (worst case: the first user message of a young session). Both sides now share one exclusive-boundary form; an exhaustive test enumerates every covered×protected pair.
- `chat_history_depth`'s front-drain shifted indices under `summary_up_to_index`, silently double-dropping messages between summary and window; the drain count is now subtracted back.

### fix(agent): image chats stopped fitting their own budget
- Per-image token cost was estimated at 85; real vision backends charge 700–2000+. Now 1024, and history images are stripped beyond the two most recent image-bearing turns (older ones are already described in the assistant's own replies).
- Chat images are persisted as content-hash files under `data/images/` with only the served `/api/images/<file>` reference stored — redb size, session-restore RAM, and the history API payload all stop carrying megabytes of base64 per message. References hydrate back to bytes for the LLM where needed; an unresolvable one is dropped from the prompt rather than sent as garbage base64.

### feat(web): patrol and qa agent templates — the uncovered matrix cells
- The nine presets covered six of nine derivation×schedule cells. `patrol` (定时巡检处置) fills the valuable one: an autonomous agent on a clock — unattended periodic inspection that may also remediate (restart a device, resend a command) and verify the fix, with `judgment` routing for the same reason `smart` has it: an agent that acts must neither spam every round nor stay silent through a failed fix. `qa` (数据问答员) fills focused×on-demand: bound-data question answering, single-pass and cheap, no tool loop to pay for. The third cell (focused×reactive, prose) stays untemplated deliberately — it is `event` with the fields deleted, one click away.
- The i18n keys test now enumerates `creator.preset.*.{name,prompt,desc}` live from the preset registry, and the preset spec tables (mode/memory/notify/next-step) register both newcomers — the suite caught the omission before release.

### feat(web,api): per-agent tool gating in the editor
- Focused and Free agents can now be fenced: an "allow tool use" switch (off = a text-only agent) and an optional tool whitelist over the server's live tool catalog (`/agents/tools`). The backend `AgentToolConfig { enabled, allowed_tools }` existed all along — storage, executor filtering, and the create/update/GET payloads were wired; only the editor never exposed it. Fewer tools is also a correctness lever: small models pick better among few.
- The Structured (L0) form shows none of this — its no-tool-loop contract is the product. (Review catch: the first cut assumed the editor's section canvases were exclusive, but on desktop they all render in one form — the switches showed for structured too, silently ignored at save. Now gated on display as well.)
- Review follow-up: `/api/agents/test-preview` accepts `tool_config` too — a restricted agent previews against the same tool set it will run with, not the full registry (the dry-run button is open to every mode, and for focused/free the preview used to silently ignore the gating).

### fix(agent): image_edit colors accept CSS forms and identical re-calls are reused
- A small model asking for `rgba(0,0,0,0.7)` as a text background got serde's raw "invalid digit found in string" — nothing naming the field or the accepted formats — and flailed through four more tool calls on a 2.6B model (~2 minutes of a 4-minute turn). Colors now parse `rgb(r,g,b)` / `rgba(r,g,b,a)` alongside hex (bare and `#`-prefixed, alpha 0-1 or 0-255), and the pre-parse validator names the offending field, value, and forms.
- Byte-identical re-calls of deterministic tools (`image_edit`, `vision`) within one turn now return the earlier result with a `_reused` marker instead of executing again — the advisory "never call the same tool with the same arguments" in the continuation prompt was ignored by exactly the models that need it. Side-effecting tools (shell, device control, extensions) are deliberately exempt: re-running those may be the point.

### fix(chat): an unparseable WS frame now gets an error frame back
- Same failure shape as the path-prefix drop, one layer down: a text frame that failed `ChatRequest` parsing fell through the dispatch silently — nothing in the logs above info, nothing to the client, chat stuck on loading…. The dispatch now replies `{"type":"Error","message":"Unparseable chat frame…"}` and logs at warn, so a version-skewed or corrupted frame is visible on both ends instead of eating the turn.

### fix(chat): messages starting with a path were silently dropped
- The WS chat handler carried a legacy filter that discarded ANY message beginning with `/` as a "control command" — while control traffic has been structured (`sessionId` field) for a long time and the frontend never sends slash commands. A turn opening with a file path ("/Users/…/x.png，帮我加水印") is ordinary input in this product; it was swallowed with only an info-level log, and the client sat on loading… forever. The filter is gone; only truly empty frames (no text AND no images) are skipped.

### fix(i18n): dynamic key families can no longer leak raw keys
- The notify card built its keys at runtime (`creator.notify.on${k}`), invisible to the literal-key scanner — `onAlways` / `onJudgment` and their descriptions rendered as raw keys in BOTH locales. Same class found and fixed in the rule builder's `tBuilder` wrapper (`name`, `noPreview`). Seven keys added across zh/en.
- The keys test now carries a registry of every dynamic family's concrete keys (notify states, role/memory vocabulary, field types, onboarding features and prompt cards, message severities/statuses, the component-library tables, config-renderer color labels) plus live extraction of the `tBuilder` wrapper's literal arguments — the "missing key renders raw on some screen" guard now covers the dynamic half of the surface, in every locale.

### feat(chat): three prompt rules, locked by tests
- Tool-produced images must be embedded (`![desc](url)`), never answered with a file path or `ls` output; image edits apply exactly what was asked — no unrequested annotations, no re-asking when the request already names image and content; the language policy explicitly covers reports, tables, and tool-result summaries, not just conversational replies.

### test
- `MockLlmRuntime`-driven behavior tests cover the narration guard on all three loops; compact/clear are exercised through the HTTP router (force mode, fallback summary, protection floor, ghost-summary reset); image persistence is asserted idempotent per content; the summarization boundary invariant is enumerated exhaustively.

---

### feat(skills,web): shipped alongside the hardening
- Skill triggers learned the vocabulary users actually use: agents are also "jobs", "AI tasks", 盯盘/巡检任务 ("create a job", "建个AI job", "帮我盯着" now route to agent-management); device onboarding catches control-command phrasings. A full audit of every concrete CLI command in the builtin skills against the clap surface fixed seven doc/CLI signature mismatches (connector subscribe, extension logs `--limit`→`--lines`, message channel-update, settings set-retention — all with anti-guess notes), plus a skill/CLI verification toolchain so the class stays caught.
- Chat welcome screen: the drifting aurora is replaced by a brand-tied backdrop (the Ni mark breathing in a sonar ring over a quiet edge-device dot field, CSS-only, reduced-motion safe), greeting-interpolated ask-line copy in both locales, four more suggestion prompts, and the horizontal brand mark.

## [1.1.0] - 2026-09-24 — the agent kernel: three execution shapes, one runtime, and a conclusion you can check

The three milestones of the agent kernel, released together. **M0** made a run and the value it publishes travel one path. **M1** added the structured agent — a single constrained inference whose validated fields reach dashboards, rules and data-push as ordinary data sources. **M2** made an agent's inputs expressible ("all of these, inside this window") and its outputs checkable (the execution behind an alert, and what the operator said when they disagreed). Alongside them, a run of correctness fixes that had each been losing data without saying so.

### Upgrade notes (1.0.0 → 1.1.0)
- **New agents report by default.** Any create that omits `notify` gets `{channels: ["IM"], on: "failure"}` — editor, CLI and API alike. With no IM chat bound under Settings → IM Bridges the delivery is a no-op rather than an error, and the in-app record is written either way.
- **A failed run now notifies even when the agent has no routing at all.** Agents created before this release carry no `notify` config and fell back to keyword sniffing, which reads the conclusion text — and a failure produces none. Those runs were silent, every time, and are not any more.
- **A structured agent with nothing to read refuses to run** instead of publishing from its own memory summary. The last published value stands and the run is journaled as a failure. This replaces a live defect: an agent whose camera had been offline for three hours kept reporting "正常" every fifteen minutes.
- **`confidence` is optional now.** `DecisionProcess::confidence` and `ReasoningStep::confidence` became `Option<f32>` and the key is omitted rather than sent as `null` when the model gives none — it used to be a hardcoded `0.9` on every run of every agent.
- **The editor requires at least one bound resource for a structured agent.** One with none can never succeed, and the save button says so rather than letting it fail on the first tick.
- **CLI**: `--auto-approve` and `--enable-tool-chaining` are gone (both were accepted and did nothing); `--schedule-type cron` accepts the standard five-field form the help has always shown; `--message-type` writes the key the API actually reads; `--notify` accepts `judgment`.
- **No storage migration.** Every new field and enum variant is appended and serde-defaulted, so an existing `data/` directory upgrades by swapping the binary. `output_schema` / `operator_config` are new API surface, not a changed one.

### feat(web): an IM bridge says where to get its credentials
- Binding a Telegram or Feishu bridge asks for values — a bot token, an app id and secret — that only exist after you have been through the platform's own console, and the form gave no way to find out how. Both configure views carry a "how do I get these?" link into the wiki guide, per-locale, resolved the way the notification-channel editor already resolves its channel-type docs.

### docs: the ADR set and the design docs are gone
- `docs/adr/` (18 ADRs + index) and `docs/designs/` (the AI capability redesign set: technical design, product & interaction design, M0–M4 implementation plan, UI mockup) were removed. The two entries that advertised them as deliverables are gone with them, and `docs/configuration.md` no longer links to ADR 0018.
- References of the form `design 001 §5.2.2` in source comments are left as they are: they record which section a decision came from, and rewriting comments across six files to drop the citation would lose more than it tidies. They now point at git history rather than at a file in the tree.

### fix(im): a conversation held over Telegram survives a restart
- The session manager keeps a running conversation in memory and writes it to `sessions.redb` only when asked. The HTTP chat path asks after its stream and the WS path on disconnect; the IM runner asked never. So an IM conversation lived until the next restart and then showed as an empty one — the session row is written at creation and survives, while its messages never reached the disk.
- The turn is persisted whether or not the reply succeeded: the user's own message is part of the conversation either way, and persisting only on success would still lose it whenever the model was unreachable.

### feat(api, web): About says what NeoMind itself costs the machine
- `GET /api/stats/system` gains a `process` block — pid, resident and virtual memory, CPU, thread count, and the process's own run time — sampled in the same 200ms window the machine-wide CPU reading already uses, so the response time is unchanged. The About page renders it directly under the machine gauges, where "the box is at 42%" and "NeoMind is holding 312 MB of it" mean something next to each other.
- Every other field in that payload describes the host; this is the first one that describes the app, which on a small edge device is the number an operator is asking about. Process CPU is a percentage of **one** core, as `top` reports it, and can exceed 100 — the machine-wide figure is averaged across cores and cannot, so the UI labels which is which rather than letting the two read as the same scale.

### M2 — multi-source triggering, the decision chain, and the feedback loop

The milestone that makes an agent's *inputs* expressible and its *outputs* checkable. An event agent could only say "any of these sources"; it can now say "all of them, within this window". An alert could not say why it fired; it now carries the execution behind it, what that execution did, and — when the operator disagrees — the fact that they disagreed. Plus three quiet correctness fixes that this work surfaced, each of which had been losing data without saying so.

### feat(agent): an event agent can require every source, inside a time window
- `EventFilter` gains `all` + `within_secs` beside the existing group (design 001 §5.2.2), read through `AgentSchedule::parsed_event_filter()`. **The stored column keeps its `Option<String>` type** — polymorphism lives in the parser, because changing the field type would desynchronise every agent already in `agents.redb`. `sources` is an alias for `any`, and the older `event_type` shape is *translated* (parsed into nothing, it would have been an agent that silently never fires).
- `all` aggregates in a window: the first hit opens it, the event that completes it fires, an expired window is dropped rather than revived. `within_secs: None` reads as "the same instant, the same event", so nothing carries between events. Partial hits do **not** consume the 60s per-source cooldown, or an AND could never be completed.
- Editor: the mode is two cards ("Any of them / All of them", each with a plain-language description) instead of a bare toggle, and the window is a sentence — "All of them must happen within [10] minutes". Both are hidden when a single source is selected, where they would be a choice without a difference.
- The collection lookback is now editable per bound source (it was read, carried through save, and had no control — and the save path rebuilt it from a map that only held what the server sent, so an edit would not have reached the payload anyway).

### feat(rules): RunOperator — a rule can run a Structured operator
- `RuleAction::RunOperator { agent_id }` appended LAST (rules are stored as tagged JSON; the three existing shapes are pinned by a test). Distinct from `TriggerAgent`: an operator takes no prompt, it collects its own bound sources.
- Both agent-running actions share one extracted `spawn_agent_run()`, preserving the property that a run is never awaited inline — one slow agent must not stall every other rule's evaluation.

### feat(messages, api, web): a dismissed alert, and what the dismissals add up to
- `MessageStatus::FalsePositive` (appended last) + `POST /api/messages/:id/false-positive`. The verdict is recorded on the alert itself rather than in a separate sample store: it is already persisted there, and a second copy could only drift.
- The chain endpoint counts a rule's dismissals and, at three, suggests its condition is too tight. Advice only — the end-to-end test asserts the rule is untouched. Counting is by number, not rate: three false alarms on a quiet rule and three on a noisy one mean the same thing to the person being told things that are not true.
- Web: the alert detail gains "Not a real alert" beside acknowledge/resolve, and the rule's track record. `false_positive` had been a status label in the UI since before the status existed.

### feat(api, web): an alert says which execution sent it
- A `Notify` action stamps the alert's metadata with `(rule_id, triggered_at)` — the pair its history row is keyed by, so the chain needs no new id — plus the value and source that tripped the condition. `GET /api/messages/:id/chain` walks that hop and reports three outcomes: resolved, not a rule alert, or an execution whose record has aged out of the 30-day history.
- Alert detail: "Why this fired" — rule, evidence, fired-at, the executed actions **verbatim** (002 §3.4 asks for an honest record, and a paraphrase is not one), and a link to the run.

### feat(agent, web): a published field carries its run and the model's confidence
- Every published `ai:<agent>:<field>` carries `metadata.execution_id` (a shared constant, so writer and reader cannot drift) and `quality` = the model's own confidence. The agent detail shows freshness, confidence and a "See what it read" link.
- The confidence **is** the model's: `InferenceOutcome` had no such field, and the detail had been showing a hardcoded `0.9` for every run of every agent. It is now asked for as an inference-level key (not a schema field — that would publish it as one of the user's outputs), clamped rather than discarded, and left absent when the model gives none. `DecisionProcess::confidence` and `ReasoningStep::confidence` became `Option<f32>` — the web guards were already written for that — and the key is omitted rather than sent as `null`, because `null * 100` renders as "0%".

### fix(agent): a run with nothing to read no longer publishes a conclusion
- Reported from a live deployment: a camera went offline for three hours while its agent kept publishing a confident "正常" every fifteen minutes, each run feeding on the previous one. Two defects: the collector's "no data collected" guard was **dead** (it tested emptiness *after* the memory summary had been appended, and that summary exists for any agent with history), and the structured branch had no input guard at all. It now refuses, which is the designed behaviour for missing input — the last published value stands, the run is journaled as a failure, and the breaker paces retries.
- The refusal explains itself: which sources were bound and when each last reported, read from the *unbounded* latest (the collection window is the thing that came back empty). It also stopped calling itself a configuration error — an offline camera is not a misconfiguration.

### fix(api, web): a point's metadata reaches the caller — it was never only a JSON gap
- The provenance pointer was discarded one layer **below** the response: `neomind_devices::DataPoint`, the view every read path goes through, had no `metadata` field at all while the storage point it is built from has always carried one. `metadata` is back on the view, carried both ways, and written out of the telemetry query response.
- Found while fixing it: the published *value* was serialised with `serde_json::to_value`, and `MetricValue`'s derived form is `{"Integer": 2}` — so the agent card had been rendering "[object Object]" for any structured agent's numeric field.

### fix(storage): a restart no longer moves AI fields out from under their source
- Reported: an AI metric's History is empty in the Data Center after a restart. The startup key migration prefixes bare device ids with `device:`, and it decided "bare" by *absence from a hard-coded list* of known prefixes — `ai:` was never added to it. Every restart rewrote `ai:{agent}:{field}` to `device:ai:{agent}:{field}`. It now keys off the absence of a prefix, so a source type added later cannot be caught the same way, and it **puts back what it already moved** (verified with a probe: the point is readable under `ai:` again and gone from the mangled key). The latest-value cache is invalidated with it, since it is keyed by the old source id.

### feat(chat, im): ask an agent what it concluded, or ask it to look again
- Two tools, deliberately a pair. `query_conclusion` reads what the agent already decided, with how long ago — instant and free, because the agent has been running on its own schedule all along. `run_now` asks for a fresh look, returning the conclusion if it finishes within a minute and "still running" otherwise. A model with only the first cannot act on a stale answer; a model with only the second re-runs to answer a question already settled. Both take the agent's **name** as the user said it; an ambiguous reference runs and answers nothing.
- The base system prompt's tool hierarchy, the `agent-management` skill and the tool descriptions all now say the same thing — the tools were otherwise capabilities with nothing pointing at them. The skill also stopped teaching `agent control <pause|resume>`, which the CLI does not accept (it takes `<active|paused>`).
- IM: a run that outlives ten seconds says so once, instead of leaving the chat silent for minutes. It is a timeout, not an acknowledgement — a question answered in two seconds must not be preceded by "working on it", and the existing "exactly 1 reply" test guards that side.

### fix(storage): the in-memory stores are actually in memory
- Eight `memory()` constructors created a real redb file in the temp directory and never removed it. A test suite that calls them thousands of times had left the temp directory at **48 GB and 9,509 `.redb` files**, growing on every run. They now use redb's `InMemoryBackend` — which the pinned 2.6.3 provides, though `Cargo.toml` still declares `redb = "2.1"`, the version whose absence of the feature three of these sites cite in a comment. The test helpers that legitimately need a file now prune stale siblings by age, which survives the `kill -9` that defeats a `Drop`-based cleanup.
- One of them was a correctness bug, not litter: `new_for_testing()` pointed every test state at the same memory directory while its own doc promised each call was isolated.

### fix(cli, agent): a flag that promised tool chaining and did nothing

- `neomind agent create/update --enable-tool-chaining` is gone. It has been a dead field end to end since 2026-08-26 — dropped from the API DTOs, never read by the executor (tool-calling follows LLM capability), kept in storage only for bincode compatibility. But the CLI went on accepting it, putting it in the request body, and the API — which has no `deny_unknown_fields` — silently discarded it. Setting it printed success and changed nothing. Removing the flag turns that into a hard error.
- `max_chain_depth` no longer has two defaults. The API created agents with `unwrap_or(3)` while storage's serde default was `5`, each documented as "the default"; both now read `DEFAULT_MAX_CHAIN_DEPTH`. The value is **10** (was 3): three rounds is not enough for the multi-step Focused analysis the mode exists for, and a run that exhausts its budget spends its last rounds summarising rather than working.
- The `--max-chain-depth` help no longer says it is "Only used when --enable-tool-chaining is true". It was always used — it is the tool loop's round ceiling.

### feat(agent, web): a task can decide for itself whether to say anything

A periodic agent had two triggers — `failure` and `always` — and both send.
An operator who wanted "watch this, but only tell me if it matters" had no way
to say so: clearing the channels fell through to the legacy keyword sniffing
and sent anyway.

`notify.on` gains **`judgment`**: the machinery sends nothing, and the task
decides in its own prompt whether the operator needs to hear from it, reaching
them through the tools it already has (`neomind message send`). The prompt
carries that instruction **only under `judgment`** — under `always`/`failure`
the machinery already sends, and telling the model to also send would produce
the double notification this setting exists to remove. The editor gets a third
card, and the wording is deliberate in both directions: staying quiet is the
usual and correct outcome, and a message that reports "I ran, nothing happened"
teaches the operator to ignore the ones that matter.

**Fixing this surfaced a second bug.** `is_alert_decision` had no `notify`
guard, so the keyword sniffing ran for *every* agent — the code comment and
CLAUDE.md both claimed it only ran for agents without a config. A configured
agent could therefore be notified twice: once by the explicit routing, once by
the sniffing. The gate now exists, which is also what makes `judgment` mean
silence rather than "silence plus a sniffed alert".

### M1 — the structured agent (L0 operator), S1 end to end

The first business-layer milestone on the M0 kernel (design: docs/designs/001 §5.1, revised to live in the ai_agent domain — operators are a TYPE of agent, one list, one API). Create a "structured" agent in the editor, bind resources, define output fields, 试跑, schedule — the fields flow into dashboards/rules/data-push as live data sources.

### feat(agent): Structured execution mode — single constrained inference, schema-validated fields out
- `ExecutionMode` gains `structured` (appended LAST — bincode variant indices of existing rows unchanged); `AiAgent` tail-appends `output_schema` (field name / number-text-boolean-enum type / unit / description; enum restricts the model to listed values) and `operator_config` (debounce / smoothing / max-calls-per-day / per-call timeout / circuit-breaker threshold). All serde-defaulted; existing agents serialize identically.
- New `src/inference.rs` — the L0 kernel entry: system contract built from the schema, JSON extraction tolerant of fences/prose, per-field validation (lenient number coercion, strict enum membership), exactly ONE repair retry that feeds the errors back, thinking forced off (gotcha #7), temperature 0.1, bounded output tokens. Runtime comes from the unified instance-manager factory.
- The execution branch routes BEFORE intent parsing / situation analysis / the tool loop: collect (shared collector) → one inference → every validated field published as `ai:{agent_id}:{field}` (telemetry write + `DeviceMetric { is_virtual }` event — dashboards/rules/data-push see it like any source) → journal entry on the shared finalize path. Structured agents with no schema are rejected with a clear editor-facing message.
- Self-healing + budget: while a structured agent sits in Error the scheduler holds off 300s (since the last attempt) then admits exactly one probe — success resets on the normal path, so L0 agents never stay dead the way legacy Error agents do. Daily cap counted at inference time; the scheduler pre-skips ticks over cap, manual invoke soft-fails with a clear message.
- Tests: 7 inference-client cases (coercion, enum repair, persistent validation failure, transport error, JSON extraction) + 3 behavior tests (publish chain, schema-less rejection, daily budget cap).

### feat(api/web): editor support, dry-run, and ai:* data sources end to end
- Create/update/detail pass `output_schema` / `operator_config` through (skip-when-none); the four storage types derive ToSchema and register in the OpenAPI component list — drift guard green.
- `POST /api/agents/:id/test` — dry-run a structured agent: collect + one inference, publish NOTHING (no telemetry, no events, no journal, no budget count); returns rendered context, validated fields, raw text, attempt count. The editor's 试跑 preview.
- `GET /api/data/sources` lists `ai:{agent_id}:{field}` per schema field (`?source_type=ai`); the dashboard picker gains the "structured agents" category — items bind as timeseries sources under `ai:{agentId}`. `useDataSource` already dispatched `source === 'ai'` and `getEventDeviceId` already mapped `ai:{id}` WS prefixes, so live updates and history reads ride the existing plumbing.
- Editor (web): third mode card 替我看/Structured beside Focused/Free; selecting it reveals the output-contract section — field rows (name / type / unit / description, enum allowed-values input) and operator tuning (debounce / inference timeout / breaker threshold / optional daily cap); payloads carry the new fields, edit mode loads them back. i18n en+zh.
- Gates: workspace check + clippy clean (test-utils), agent 738 + api 371 tests green, web tsc + production build clean.

### M0 — the agent kernel batch: one runtime factory, one publish path, dead links gone

No API, storage or DTO changes — a binary swap. The design context lives in `docs/designs/` (001 tech design, 002 product & interaction design, 003 implementation plan + UI mockup); this batch is its first milestone.

### refactor(agent): runtime construction unified in the instance manager — the dual stack closes
- The agent executor's 165-line hand-rolled per-backend match and its second per-(type|endpoint|model) runtime cache are gone: `get_llm_runtime_for_agent` resolves the backend id and delegates construction/caching/capability-refresh to `get_instance_manager()`. The executor's DEFAULT runtime in `server/types.rs` — a fourth construction site with its own match and an `unreachable!()` — now resolves via `get_active_runtime()`. One factory, one cache, one capability path for chat AND agents.
- Behavior riding the unification: agent-path Ollama/llama.cpp runtimes gain live `/api/show` / `/props` capability detection (previously trusted stored values verbatim); cloud backends honor `multimodal_user_override` on the agent path (the gotcha #3 class drift — user choice being ignored, not text models); cloud default timeout unified at 300s (chat's implicit 60s serde default was too tight for agent multi-step calls; per-provider env overrides preserved, parsed in the one new `env_timeout_secs`); the old cache key ignored api-key changes — the manager's per-id cache invalidates with the instance.
- Trait-object types normalized to `Arc<dyn LlmRuntime>` (the trait already requires Send + Sync; explicit bounds were redundant).

### refactor(agent): execution memory finalization deduped — Focused branch lacked the FIFO cap
- The Free and Focused branches of `execute_internal` carried a verbatim-duplicated finalize sequence (journal → knowledge-handle sync → auto-init → FIFO cap → persist) that had drifted: the Focused copy had NO knowledge-file cap, so a long-running Focused agent could accumulate unbounded knowledge files (each injected into every subsequent prompt). Both now call `finalize_execution_memory()` in `executor/memory.rs`.

### refactor(api): single metric publish path + cross-world value converters
- New `automation/metric_publish.rs`: `core_to_devices` / `devices_to_core` / `core_to_rule_value` — the single crossing point between the bus (`core::MetricValue`), telemetry storage (`devices::MetricValue`) and rule engine (`RuleValue`) enums — plus `VirtualMetricPublisher::publish_virtual_metric`: dual-namespace `is_virtual` event + dual telemetry write + rule-value refresh, generalized from the transform pipeline's inline skeleton.
- The three inline copies (transform pipeline, REST ingestion, extension metrics collector) had drifted on conversion degradations; all three now use the shared converters. New derived-metric producers (AI operators, agent output contracts — M1/M2) must go through this path.

### refactor(agent): dead streaming entry points removed
- `SessionManager::process_message_stream` (zero callers repo-wide), `Agent::process_stream`, and `events_to_string_stream` (reachable only through that chain, plus two re-exports). The REST/WS paths stream via `process_message_events_with_backend_and_skills`; CLI uses `process()`.

### chore(web) / docs
- Deleted the unreferenced `components/alerts/UnifiedAlertChannelsTab` (819 lines; superseded by `MessageChannelsTab`).
- Gates: workspace `check --tests` and clippy (0.1.92) clean, agent 715 + api 471 tests green, web `tsc` clean.

## [1.0.0] - 2026-09-20 — the architecture release: seven monoliths split, first-load bundle halved, cancellation tested, 96 any-typed

### Upgrade notes (0.9.24 → 1.0.0)
- **WASM extension memory cap (the only behavior change)**: each extension instance gets a default 256 MB linear-memory hard cap (`NEOMIND_WASM_MEMORY_MB` to override). Existing extensions sit far below it; raise via the env var if ever needed.
- **Session retention default unchanged**: `session_retention_hours` defaults to keep-forever and only takes effect once explicitly configured in Settings.
- **Data-dir guard**: if startup detects stores split between `NEOMIND_DATA_DIR` and a legacy cwd `data/`, a DATA-DIR SPLIT error banner lists the affected stores; containers/tests should set `NEOMIND_STRICT_DATA_DIR` permanently.
- **No API changes, no data migration**: route registration untouched, DTO contracts unchanged — upgrade is a binary swap.

### chore(web): any-debt second batch — 43 more sites typed (ratchet 519 → 478)
- automation.tsx (15): ResourceDevice view for the rule/transform-builder device shape (the resource APIs return a slimmer contract than canonical Device). VisualDashboard (14): dsKeyOf hasher, GenericComponent views, react-grid LayoutItem, ComponentSizeConstraints. DeviceTypeDialogs (14): JSON-import view types, ParameterDefinition updates, Select→ParameterDataType casts, transform outputs mapped to the state shape. any total 491 → ~395 across eight files; the seam-typing method holds at scale.

### refactor(agent): agent/mod.rs (3406 lines) — the seventh giant
- The 2350-line `impl Agent` cut into per-domain impl blocks: construction/config/accessors (mod.rs), context-compaction free functions (context.rs — `pub use` keeps streaming's `super::super::` paths intact), the process/multimodal/stream entry points (process.rs), the LLM loop + tool batching (execution.rs), tool execution/sanitization (tools.rs). 728 agent tests green.

### chore(web): any-debt — 100 sites typed at the seams across five files (ratchet 614 → 519)
- `useComponentConfigDialog` (28) and `DynamicRegistry` (17): prior batch. `ComponentRenderer` (19): RuntimeComponent view + typed store selectors + NeoMindEvent onEvent. `spatial.tsx` (19): BindingDataSource view for the binding ladders (one documented disable stays — the schema config param is a genuine form-values bag). `CommunityRegistry` (17): RegistryWindow/MaybeComponent seams + indexed-access types for meta conversions. Method holds: type the seam once, not every expression. any total 491 → ~436; next files: automation.tsx (15), VisualDashboard (14), DeviceTypeDialogs (14).
- `useComponentConfigDialog` (28 sites): the hook read/wrote DashboardComponent's persisted `config`/`dataSource` extras through `as any` everywhere; two local view types (ConfigurableComponent, ComponentUpdate) + three unknown→DataSourceOrList narrowings clear the file. `DynamicRegistry` (17 sites): RegistryWindow/MaybeComponent view types model the window-globals + React duck-typing seam. Method for the remaining ~440: type the seam once, not every expression — top files next: ComponentRenderer (19), spatial.tsx (19), CommunityRegistry (17), automation.tsx (15).

### refactor: two more giants split — openai.rs and mqtt.rs
- **llm_backends/backends/openai.rs (3162 → 6 files)**: provider/runtime/LlmRuntime-impl stay in mod.rs; the 1430-line `impl CloudRuntime` moved whole to runtime.rs; OpenAI + Anthropic wire types to protocol.rs (fields pub(crate)); config and vision-model detection get their own files. External paths stable.
- **devices/adapters/mqtt.rs (3456 → 7 files)**: config; the ~1100-line connection lifecycle impl; the DeviceAdapter trait impl; the ~870-line message-handling impl; topic/device-id extraction helpers. Adapter/inner-client fields became pub(crate); config/topics are pub(crate) mods with explicit imports (glob re-export cycles were the failure mode of the first attempt). 32 mqtt tests green.
- Remaining monolith candidates: agent/mod.rs (manager + conversation machinery), cli-ops/commands.rs (2720), server/types.rs (3673, low value).

### chore(web): lint batch — ratchet 626 → 614
- 5× `catch (e: any)` narrowed to `unknown` with instanceof guards; 6 component files stopped exporting non-components (ChartContainer's chart hooks/factory → `shared/chartHooks.ts` via the barrel, DashboardGrid's mobile layout + its unit test, color-picker presets, ConfigFormBuilder's MQTT validators, icon-picker categories). Three further splits (SettingsNav sections, DataSourceIndicator summary, DefaultStates consts) were attempted and rolled back — anchor-based block extraction landed on the wrong spans; left as follow-ups rather than hand-patching mangled JSX. Remaining: any 486 (240 `as any` — needs per-site typing), exhaustive-deps 102 (behavior-risky), refresh 21 (hooks/context + shadcn boilerplate).

### refactor: the monolith-splitting batch — timeseries, transform, runner (3 of the 4 remaining giants)
- **storage/timeseries.rs (3652 → 8 files)**: the 1850-line single `impl TimeSeriesStore` cut into per-domain impls (write/query/aggregation/retention) across files; types + constructors in mod.rs; the 960-line test module became `tests.rs`. 167+21+18 storage tests green.
- **api/automation/transform.rs (3584 → 8 files)**: both impl blocks (JsTransformExecutor ~740, TransformEngine ~1760) split into js_executor/pipeline/operations/aggregation; the free-function tail became image/value helpers. api tests 87+3+4 green. Encoded lessons: a `mod image` shadows the `image` crate inside the subtree (`::image::` disambiguation), cargo fix prunes use-names a test glob depended on, and the file-level inner `allow(too_many_arguments)` must move with the methods.
- **extension-runner main.rs (3747 → ~400 + 5 modules)**: the changelog-reserved WasmRuntime/main-loop slice — capabilities/push/native/wasm/runner; all 121 runner tests green including the memory-limiter regression.
- Deliberately not split: AgentEditorFullScreen's remaining 2190 lines (35+ useState continuous form — needs a product-regression session, not a mechanical cut) and server/types.rs (constructor+getter collection, low value).

### test(agent): the deferred scheduler-cancellation harness — implemented
- `scheduler_stop_aborts_long_running_execution` is real and passing (1s): tempdir AgentStore → free-mode interval agent → AgentExecutor with `MockLlmRuntime::with_function_calling()` scripting a `shell {sleep 60}` tool call → scheduler tick spawns the execution → `scheduler.stop()` returns in well under 10s and `pgrep` confirms the subprocess (process group) is dead. The whole cooperative-cancellation chain — tick path → tool loop → PidKillGuard killpg — is now under regression coverage.
- Enablers: `MockLlmRuntime` gained a `with_function_calling()` toggle (the default `capabilities().function_calling=false` kept routing executions to the legacy text-analysis path — invisible without logs); the test injects its own `ToolRegistry` carrying `ShellTool` (executor requires BOTH llm-support and a registry to activate tool mode); and one scripted warm-up response absorbs the analyzer's pre-loop call. The test lives in `scheduler_cancellation_test.rs` with `required-features = ["test-utils"]`, and CI/verify-all now run workspace tests with `--features neomind-agent/test-utils` so it executes in the default gate instead of being ignored.

### chore: disk headroom
- The data volume hit 100% mid-batch (verify-all died on `No space left on device`); cleared regenerable caches (~2GB: updater bundles, pnpm store) and the batch then rebuilt from scratch cleanly.

### perf(web): eager bundle 3.6MB → 1.9MB — manualChunks was defeating route lazy()
- **The mechanism, finally proven**: `manualChunks` groups for pages AND lazy-only vendors (codemirror/recharts/markdown/hls) turned each into a named chunk that Rollup added to the entry's STATIC import list — even with a provably clean source-level static graph (esbuild metafile, import-statement edges: zero `/pages/` modules, zero codemirror modules reachable). Result: `index.html` modulepreloaded ~3.6MB and route `lazy()` was decorative.
- **Fix**: page-level and lazy-vendor groups are now opt-in (`VITE_PAGE_CHUNKS=1` restores them for comparison); the catch-all `vendor` rule passes heavy lazy-only libraries through to Rollup's natural splitting, so they land inside the lazy chunks that import them. Core eager set is now entry 703K + vendor 842K + react/radix/icons ≈ **1.94MB raw**, and a live `vite preview` check confirms the login page fetches **616KB over the wire** (previously ~1.2MB compressed) with zero page chunks and zero codemirror/markdown/recharts/hls in the boot set; the login page renders fully (browser-verified).
- One guard condition was briefly inverted during the work (`!==` vs `===`) — the no-change build result (identical chunk hash) is what exposed it; worth remembering that an unchanged hash after a config edit means the edit didn't take.

### perf(web): bundle audit — route lazy is real but first-load eats everything; first bridge fixed
- Measured: the 9 MB asset dir is fine (on-demand), but `dist/index.html` modulepreloads **~3.6 MB of JS** on first load — entry statically imports the page-settings/chat/auth/dashboard/devices chunks plus ALL heavy vendors (codemirror 506K, vendor 474K, markdown 325K, recharts 327K). Route-level `lazy()` works at runtime, but the eager preload defeats it.
- **Fixed one bridge**: SettingsDialog statically imported the `pages/settings/*` tab components, dragging the 617K page-settings chunk into the eager graph. It is now itself lazy (entry −93K, tsc/tests/ratchet all green, dialog renders nothing when closed so `fallback={null}` is invisible).
- **Root cause of the remaining edges** (diagnosed, deliberately not rushed): a source-level scan (esbuild metafile, import-statement edges only) finds ZERO statically-reachable `/pages/` modules after the fix — yet Rollup still emits entry→page-chunk static imports with the pages' entire export surface. That signature points at manualChunks grouping + chunk-cycle hoisting, not at stray imports. Full fix needs a dedicated pass: audit which exports entry actually consumes (build with `manifest:true`), move those shared page-level modules to neutral paths, or rework the page chunk rules. The audit method (esbuild metafile BFS + dist chunk-edge graph) is recorded here for that session.

### test(data-push): scheduler-loop integration — interval cadence + bounded teardown
- First end-to-end test of `PushScheduler`'s interval loop (the existing 26 tests were pure-function): a real TcpListener HTTP sink, a 1s-interval webhook target, and EventBus DeviceMetric publishes prove (a) buffered metrics flush on tick — not on event — with the batch payload carrying `device:<id>:<metric>` source ids, and (b) `stop()` delivers the still-buffered remainder instead of dropping it. Two harness gotchas documented inline: publish-before-subscribe silently drops on the broadcast bus (200ms warm-up), and stop()'s cancel arm can win the select race against a just-published event (300ms beat). A paused-clock variant was abandoned — real sockets and auto-advancing time don't mix under the current-thread test runtime.

### test(web): save-contract coverage for the three highest-regression paths
- **Rule editor**: edit-mode save — prefill restores the manual trigger + notify action, and onSave carries the rule id (edit never degrades to create), the updated name, and the composed action payload.
- **Device add**: the manual form's footer submit stays disabled until a device type is chosen, and the composed AddDeviceRequest carries typed id/name/type, adapter, and the auto-derived MQTT topics (`device/<type>/<id>/up|downlink`).
- **Dashboard save**: ADR 0008's DTO seam — local (UUID) dashboards CREATE without their local id; server (`dashboard_*`) dashboards UPDATE in place by id; responses map back through fromDashboardDTO.
- Two jsdom fight-scenes documented in the tests for the next person: the real Radix Select renders an empty panel under fireEvent (the device form swaps in a native `<select>` wired to the same props), and inline-arrow props on a test harness loop ManualAddForm's footer-publishing effect forever inside act() (callbacks must come from stable test-scope identities). Suite 222 → 227.

### refactor(web): AgentEditorFullScreen (3054 lines) split — editor subcomponents extracted
- `AgentEditorFullScreen.tsx` 3054 → ~2190 lines; the resource-selection dialog, schedule/recommendation/list/selected-resource cards, shared types, and prompt-template constants moved to `agents-components/agent-editor/` (8 modules + barrel). Imports were re-derived per file from the symbols each body actually references, so the ESLint warning count is **exactly conserved** (714 → 714, no ratchet growth). The prompt-template icons became component references (`icon: Activity` rendered as `<template.icon/>`), which let the constants module drop its JSX and become plain `constants.ts`. Two icon-only buttons in SelectedResourceItem gained aria-labels (a11y, and the test hooks). 6 new component tests (cards, item interactions incl. metric toggle + remove, desktop dialog selection); suite 216 → 222.

### refactor: extensions.rs (5233 lines) split into 10 domain modules
- `handlers/extensions.rs` → `handlers/extensions/{mod,lifecycle,commands,metrics,capabilities,config,logs,marketplace,components,packages}.rs`. Pure move: same items, same `handlers::extensions::*` paths (mod.rs re-exports submodules), router/openapi/re-export lists untouched. Largest module is marketplace.rs at 1655 lines (the install flow alone is ~700); every other is ≤ 715. Method: line-range splitter with a tiling assertion over the original file, then rustc/cargo-fix drove visibility (`pub(crate)` for cross-module helpers) and import pruning. All 369+ api tests green, workspace clippy `-D warnings` clean.

### robustness: lock-poison recovery on runtime paths — one panic can no longer cascade
- Audited all 83 non-test `unwrap()` sites across the four core server crates. Most were provably safe (guarded Options, const-pattern regexes, cfg(test) constructors); the dangerous class was ~45 std-lock `.unwrap()`s on request/lifecycle paths — any panic while holding one poisons the lock and every later acquisition panics too, permanently taking down auth, the MQTT credential validator, or the upgrade flow on an unattended box. All converted to `unwrap_or_else(|e| e.into_inner())` (auth_users session/throttle maps, embedded-broker swap + credential cache incl. the validator closure, upgrade state, shutdown, broker lifecycle, builtin-llm download lock). Plus: extension-load semaphore acquire de-panicked (graceful skip), `DevicePresenceHook` registration no longer re-locks `event_bus` twice with `.expect`, and the OpenAI backend's per-call regex compilation became fn-local `LazyLock` statics.

### fix(extension-runner): stale imports left by the host.rs split — CI clippy was red
- The host-module extraction left `StoreLimits`/`StoreLimitsBuilder`/`WasiP1Ctx`/pending-request helpers imported but unused in main.rs; the batch's final clippy pass had run before the last edits, so this landed in history and would have failed CI on push. Fixed (StoreLimitsBuilder stays as a `cfg(test)` import for the memory-limiter test). Also landed the fmt drift four files had accumulated for the same reason. Lesson institutionalized as `scripts/verify-all.sh`.

### ops: verify-all.sh — the CI gates as one local command
- fmt --check + workspace clippy (-D warnings) + workspace cargo test + eslint errors + warning-ratchet + tsc + vitest, exact CI invocations, with --skip-rust/--skip-web/--fast for iteration. Born from the gap above: "final review passed" must mean every gate re-ran after the last edit.

### docs: configuration reference (code-maintained) + wiki sync
- `docs/configuration.md`: every `NEOMIND_*` deployment variable with defaults verified against source this pass — data dir + `NEOMIND_STRICT_DATA_DIR` split-brain semantics, network/TLS, the WASM sandbox trio (ADR 0018), telemetry cache, backup seeds, JWT secret, session retention, and the paginated session-history API contract. Mirrored into wiki.camthink.ai (repo `wiki-documents`, zh + en): install-setup env table rows, a DATA-DIR SPLIT troubleshooting entry, a Chat Session Retention settings section, the Sessions pagination contract in the REST API guide, and the paged-history note in AI Chat; both locales build green.

### ops: fresh-install agent auth bootstrap
- Server startup now guarantees at least one ACTIVE wildcard API key exists (`AuthState::ensure_internal_api_key`, idempotent — no-op once any `*` key is present). The chat agent's HTTP-path CLI commands authenticate via the default-key file; fresh installs previously had a window where the agent's own platform commands 401'd. End-to-end guarantee test: the server-provisioned key round-trips through cli-ops `auto_auth` and validates. (Root-cause of any residual live 401s needs a focused repro — the dir-pairing fix in `AuthState::new()` predates this; the bootstrap + test close the remaining gap.)

### storage: chat-session retention (opt-in)
- `GET/PUT /api/settings/retention` gains `session_retention_hours` (default **None = keep forever**), exposed in Settings → Preferences → Data Management (zh/en). Live PUT/GET round-trip verified. An hourly server task prunes whole sessions (history + metadata) whose last update falls outside the window — sessions.redb previously grew without bound on long-lived edge boxes. `SessionStore::cleanup_old_sessions` keeps undated sessions by design; 2 storage tests (expired-only removal, idempotence).

### verification: fresh-install agent-auth 401 case closed
- Reproduced the agent's exact subprocess path against a fresh isolated instance (`NEOMIND_DATA_DIR` + `neomind message channel-list`): **succeeds, zero 401s** — key provisioning → auto_auth read-back → API acceptance all healthy. The historical live 401s are attributed to the split-brain first smoke server (settings in one tree, agents in another), not a code defect; `ensure_internal_api_key` remains as the guarantee layer.

### web: eslint debt −365 total this iteration (ratchet 1079 → 714)
- Pass 1-2: ~230 unused import specifiers removed (~90 files). Pass 3: 132 unused locals/args underscore-prefixed (declaration-only renames; the 15 destructured-property sites repaired to `{ x: _x }` form). Both scripted passes briefly broke syntax at a handful of sites — all caught by tsc and repaired before landing. Remaining: `no-explicit-any` (~490, needs per-case typing) and `exhaustive-deps` (~100, behavior-risky).

### web: automation-builder smoke tests
- First rendering tests for the two highest-regression-cost forms: `SimpleRuleBuilderSplit` and `TransformBuilder` (open/create, closed-hidden, edit pre-fill). Frontend suite: 216.

### web: eslint debt −233 (ratchet 1079 → 846)
- Batch-removed ~230 unused import specifiers across ~90 files (two scripted passes; the second pass briefly mangled 10 files' import lines — all repaired, tsc clean, 216/216 green). Remaining top clusters: `no-explicit-any` (~490), `no-unused-vars` non-import (~180), `exhaustive-deps` (~100, behavior-risky — left for deliberate passes).

### refactor: extension-runner host module extracted
- First slice of the runner-monolith split (ADR-worthy pattern): `HostState` + `SyncIpcClient` + `wasm_store_limits` moved to `src/host.rs` (main.rs 3908 → 3748), cross-module visibility made explicit (`pub(crate)`), all 121 runner tests green. Methodology proven: identify seams → block-extract → let rustc drive import/visibility fixes → full test gate. WasmRuntime/main-loop extraction is the next slice, deliberately not rushed in this batch.

### ops: data-dir split made loud + strict-override escape hatch
- **The trap**: setting `NEOMIND_DATA_DIR` does not fully override store placement — when a store file exists ONLY at the legacy cwd-relative `./data/`, the upgrade-compat fallback silently redirects it there (found the hard way during a live verification run: temp canonical dir + a repo checkout cwd split half the stores across two trees).
- **Now**: server startup logs ONE error-level banner listing every redirected store with the remediation; and `NEOMIND_STRICT_DATA_DIR` (any non-empty value) disables the fallback entirely for tests/tooling/operators who want exactly the env-specified location. Both behaviors live-verified. (`neomind-core/src/paths.rs`, +3 tests)

### fix(web): WebSocket connect livelock — both stream layers
- `lib/websocket.ts` (chat): a second `connect()` while a socket to the same URL was still CONNECTING killed it mid-handshake; its `onclose` scheduled a reconnect that killed the NEXT one — under React StrictMode double-mount none ever reached OPEN and both layers cycled at reconnect cadence forever (observed live as a ~1s "Disconnected" spin with every backend auth succeeding). Fix: in-flight dedup + replace-time handler detach + stale-socket guards in onclose/onerror/onmessage (only the current socket drives state). 3 regression tests with a controllable fake WebSocket.
- `lib/events.ts` (event stream): same stale-socket pattern — a replaced socket firing close late scheduled phantom reconnects; the old socket also leaked (replaced without close/detach). Same guard + detach applied; live-verified (0 closes in a 10s window vs ~2/10s before).
- **Live end-to-end re-run after the fix**: isolated instance + real Ollama backend — login → session → send → streamed reply rendered through the shared `useChatStream` machine, connection badge clean, context estimate live. The last verification gap from the review rounds is closed.

### chat: cross-talk fixed — stream events filtered by session
- Both chat surfaces share one WebSocket, and every server event already carries `sessionId` — but neither view's state machine ever checked it: a turn streaming in the side panel also drove the chat page's machine (phantom bubble), and vice versa. `useChatStream` now drops events whose session differs from its bound `sessionId` (both views pass theirs), with `session_created`/`session_switched` exempt — they are control-plane events whose sessionId names the session to switch TO. Covered by a dedicated hook test.

### ci: ESLint warning ratchet
- The ~1100 legacy ESLint warnings are frozen in `web/.eslint-baseline` (currently 1095 after this iteration's cleanup); CI fails if the count grows, and cleanup PRs lower the baseline one line at a time. Errors were already fatal; now warning drift is too.

### web: api.ts split into domain modules
- The 2685-line `src/lib/api.ts` is now 17 domain modules under `src/lib/api/` (client/devices/sessions/agents/…) composed by a thin barrel at the same `@/lib/api` import path — zero consumer changes. Verified by script: all 266 API members conserved, none lost or added; `FetchOptions` is now properly exported from the client module. Net effect: no file over ~700 lines in the API surface, conflicts and navigation cost down.

### web: first component/hook tests for the chat core
- 16 new tests: `useChatStream` (full turn lifecycle, multi-round semantics, session filter, cancellation, token usage), `sessionSlice` history pagination (newest-page load, backward cursor, guards), `ChatMessages` rendering (user bubble, assistant three-layer layout, streaming synthetic message, load-earlier affordance), `ChatComposer` interactions (controlled input, send/cancel). Frontend suite: 188 → 207 (incl. the api-split runtime smoke below).

### chat: BuildCard / build_meta removed — speculative feature, zero observable behavior change
- The "AI Build Mode" rich result card (introduced 2026-05 as part of the AI-Build-CLI plan) is deleted end-to-end: `BuildCard.tsx` + `parseBuildResponse`, the hand-duplicated `BuildMeta`/`CliBuildResponse` frontend types, the `onSendCommand` prop threading, the i18n `build.*` keys, and on the backend the `BuildMeta` struct, `CliResponse.build_meta` field, `success_with_meta`, and the 14 construction sites across 10 CLI command files (plus the meta-only variable extractions they existed to feed).
- **Why**: the card rendered only inside a collapsed tool-call drawer (two clicks deep) and only for write-type CLI results — in four months nobody ever saw it. Its coupling was three hand-sewn string contracts: Rust↔TS type double-write, a frontend-hardcoded entity→route map, and backend-generated undo shell strings (widget undo was literally `rm -rf`). Chat-driven building itself is unaffected: every `neomind` command, the in-process dispatch and the agent's CLI abilities remain — results now display as standard JSON like every other command. Fully reversible from git history if the feature is ever revived with a real product mandate.

### chat: one shared stream state machine (useChatStream) — both surfaces, zero duplication
- **The "frontend pair fix" tax is gone.** The chat page (1204→1003 lines) and the side panel (854→647 lines) each hand-maintained a full WebSocket-event state machine that had already drifted (thinking accumulation, error/reset semantics, progress handling). Both now consume `useChatStream` (`web/src/hooks/useChatStream.ts`): the page's semantics as the superset (cross-round thinking accumulation, intermediate-rounds-only roundContents, generationMs, token-usage callback), with view-specific behavior — the panel's post-end server-history reconciliation, reset-on-error, and the page's message persistence/token persistence — riding explicit callbacks. Progress/Plan events and session_created/switched flow through `onRawEvent`. The panel's write-only `streamProgress`/`currentPlanStep` reducer state (never rendered) was dropped with it.
- **Streaming updates are now frame-throttled.** Content/Thinking chunks accumulate in refs and flush to React state at most once per animation frame (epoch-guarded so a scheduled flush can never resurrect state after a reset). Previously every WS chunk re-parsed the entire streaming markdown — a real jank source on weak edge hardware with long code blocks. Tool-call/round/end events still flush immediately.
- **Panel context ring now uses the CJK-weighted estimator** (shared `web/src/lib/tokens.ts`) instead of chars/3, which underestimated Chinese ~5×; the page's copy moved to the same module.

### sessions: history pagination (opt-in, backward-compatible)
- `GET /api/sessions/{id}/history` accepts `limit` + `before` (exclusive raw-index cursor): returns the most recent `limit` messages ending at `before`, plus `total` and `has_more`. No params = full history, byte-identical to before. A **fragment guard** walks each page's start back to the last `user` record so an assistant turn (thinking+tools / tool results / content-only records) is never split across a page boundary — the frontend's `mergeMessagesForDisplay` groups stay whole. OpenAPI annotations updated; 5 unit tests cover tail slicing, the fragment guard, backward paging without overlap, and clamping.
- The chat page loads the newest **200** records on session switch (`sessionSlice.switchSession`) and exposes a "load earlier" pill at the top of the message list (`hasEarlierHistory`/`loadEarlierHistory`), scroll-anchored so prepending doesn't yank the viewport. The raw-index cursor is stable under tail appends (new messages never shift older indexes). The side panel keeps full-history loads (page-scoped sessions are short; its end-reconciliation needs the canonical list).

### cleanup
- **Dead code removed**: `IntentIndicator.tsx` (zero imports since the tool-loop progress indicator superseded it) and its orphan `chat.intent.*` i18n keys (zh/en).

### extension-runner: WASM linear memory truly capped (per-store ResourceLimiter)
- Every WASM store now carries a `wasmtime::StoreLimits` limiter (`store.limiter(...)` at all three `Store::new` sites — descriptor read, command execution, capability invocation): `memory.grow` beyond the cap fails instead of letting a runaway extension consume host RAM unbounded. Default **256 MB per store**, override via the restored **`NEOMIND_WASM_MEMORY_MB`** env var (same name and default as the pre-wasmtime-36 code).
- The wasmtime 26→36 bump (ac3e9883, for RUSTSEC-2026-0096) had to drop `Config::static_memory_maximum_size` — which only ever bounded the static-allocation *virtual* memory (a protection-slicing optimization), not real growth — and left a TODO behind. Fuel (CPU) and the 50 MB module-size check already existed; this adds the missing third bound. Regression test grows a wat module's memory: succeeds within the limit, `memory.grow` returns -1 beyond it.

### cli: `neomind widget create --widget-type chart` generates a real chart, not a placeholder
- The chart scaffold's `useEffect` was a TODO stub rendering only a label. The template now draws a canvas line chart over `props.dataSource` (`{value, timestamp}` rows): DPR-aware bitmap, design-token colors resolved from the container (`--color-primary/-border/-text-muted`), four gridlines with value labels, data polyline, latest-value dot + corner label, ResizeObserver redraw on dashboard-grid resize, and the muted placeholder when there is no data. Verified by generating a scaffold and running the bundle: `node --check` plus a stub-DOM smoke run (bitmap 800×400 for a 400×200 container @2× DPR, data path drawn, empty state shows the placeholder).

### deferred (unchanged)
- The `#[ignore]`d `scheduler_stop_aborts_long_running_execution` test still awaits the scheduler+executor test-harness abstraction its TODO names. Feasibility re-verified: `AgentStore::open(tempdir)`, `MockLlmRuntime` (`test-utils` feature) and the executor's injectable `llm_runtime` all exist — the harness is buildable when someone takes it on.

## [0.9.24] - 2026-09-14

### OpenAPI: every operation annotated, spec fully codegen-ready (final state)
- **All 334/338 HTTP handlers carry `#[utoipa::path]` annotations** (354 operations, 278 unique paths, 37 tags); the 4 wildcard routes (`*path`-style) are deliberately unannotated — not expressible as OpenAPI templates. `GET /api/docs/openapi.json` now covers the entire surface, superseding the "first batch" scope noted further below. A live cross-check against the router-verified route index finds **zero coverage gaps**.
- **The spec is now importable by code generators.** An acceptance sweep found 100 write operations carrying dangling `$ref`s — the annotations named their request types but the aggregator had no `components(schemas(...))` section, so Apifox/openapi-generator imports produced broken clients. All 136 schemas are now registered and every one of the 135 `$ref`s resolves (verified live: `dangling = 0`).
- **`/api/docs` shipped a blank page** in the intermediate builds: the Scalar bootstrap inline script had an unbalanced quote (`url: '/api/docs/openapi.json` never closed) — a JS syntax error that every curl check stayed green through. Fixed; a new guard test renders the HTML and asserts balanced quotes, a closed spec-URL literal and the CDN runtime tag.
- **19 route-index gaps closed and the drift guard made chain-aware.** Chained axum method routers (`.route(p, put(h).delete(h))`) register two operations but the index generator (and its drift test) only saw the first — every second method (DELETE/PATCH/PUT across skills, instances, memory, settings, extensions, llm-backends, dashboards) was silently missing from `/api/docs/routes.json`. The depth-aware extractor also compares per-route auth classes; it caught a wrong class during backfill.
- **Not-found resources answer 404, not 500 — 20 endpoints fixed.** A scripted sweep fired every documented operation against a live scratch instance and exposed handlers reporting plain not-found as `500 INTERNAL_ERROR` ("Agent not found", "Target not found", "Session not found", …) across agents, data-push, devices (incl. drafts and the NotFound→400→404 correction to match the documented contract), sessions, llm-backends, channels, dashboards, builtin-llm; a "delete system memory" attempt is now 400, and an unknown data-push `target_type` is 400 instead of 500. Messages stay honest — status codes now match them.
- **Final acceptance, measured not assumed:** 349/354 operations exercised live (downloads/uploads/BLE skipped): routing mismatches 0; 141 writes re-fired with schema-generated bodies → 41×2xx + 99×honest-4xx + 0 wrong codes (the single 500 is `llm/generate` against a machine with no LLM backend — a real infrastructure error). Real-resource CRUD lifecycles verified across 12 families (create → list → get → update → delete → 404), including dashboard component round-trips and channel enable/disable. The CLI was audited against the spec: all 115 operations it calls exist and are annotated — zero drift — and a live CLI smoke pass against the scratch server succeeded.
- **The "flaky" builtin-llm bootstrap test suite was deterministically broken, not flaky:** four stacked bugs masqueraded as sandbox nondeterminism — an apostrophe inside a shell comment terminated the single-quoted `python3 -c` payload (python received imports + class def only and exited 0, so every fake server died in milliseconds), the FAST_FAIL gate read a nonexistent python global instead of the exported env var, the gate lived in python whose startup can exceed the 500ms health settle window (moved to the shell wrapper, ~10 ms), and the port-squat test relied on PATH leaked by a previously-run sibling test. Plus a leaked foreign-server child could hold the test binary's stdio pipes and hang the whole `cargo test` run — now kill-on-drop. The suite is deterministic: 5/5 green runs at ~2 s each.

### CLI could not find a desktop install's data directory (password reset impossible)
- **`neomind user reset-password admin` reported "User 'admin' not found in data/users.redb"** on a machine whose only live store was the desktop app's. The CLI resolver checked `./data/api_keys.redb` first — a stale leftover directory satisfied it — and then returned the literal relative string `"data"`, while the real store sat in the desktop app data dir (`~/Library/Application Support/com.neomind.neomind/data`), which no probe ever examined. All CLI data-dir resolution (`login`, `whoami`, `user *`, path helpers) now goes through one shared resolver whose precedence is: `--data-dir` → `NEOMIND_DATA_DIR` → **desktop app data dir** → `./data` → platform default; the not-found error lists every candidate it examined, and the success message names the store that was changed (several candidate dirs can coexist on one machine).
- **No flag needed on server installs either:** the resolver also probes the systemd unit's `WorkingDirectory` (plus `/data`, as the installer lays it out) and the documented `/var/lib/neomind`, `/opt/neomind` defaults, so a plain `neomind user ...` works on a server host without `--data-dir`.
- **Usernames resolve case-insensitively:** the setup wizard stores what was typed (`Admin`), people type `admin` — the exact-match lookup called that "not found", indistinguishable from a wrong data dir. Lookups (including the cross-store search) now match case-insensitively and write against the CANONICAL stored name, so the record is updated in place instead of duplicated under a second spelling; two accounts differing only in case are refused rather than guessed. The confirmation names the account that actually changed.
- **Same class, two more commands fixed:** `neomind api-key create|list|delete` had `--data-dir` defaulting to the literal `"data"`, so running it from any other directory silently created a SECOND key store there (with its own `encryption_key`) and printed success for a key the running server would never accept — the most likely origin of stray `~/data/` directories. It now auto-detects like the rest (and prints which directory it used). `neomind health`'s database listing had the same `./data` assumption and reported "Data directory not found" for healthy installs started elsewhere.
- **Workaround on older binaries** (0.9.23 and earlier): pass the store explicitly — `neomind user reset-password <user> --data-dir "$HOME/Library/Application Support/com.neomind.neomind/data"` (same for `api-key --data-dir`).

### Upgrade notes (0.9.23 → 0.9.24)
- **Hosts with a custom `NEOMIND_DATA_DIR` (Docker volumes, `deploy/neomind.service`) may need to re-create API keys.** 0.9.21–0.9.23 encrypted keys with a cwd-relative `data/encryption_key` while persisting them into `$NEOMIND_DATA_DIR`; 0.9.24 pairs both to the data dir (the actual fix), so the first boot sees rows it cannot decrypt — it logs `Skipping API key entry that fails to decrypt`, prunes them, and mints a fresh default key. CLI/agent auth then works again with the new key (`neomind login --force`), but keys you distributed to integrations must be re-created and re-distributed. Default `install.sh`/systemd installs are unaffected (both paths always resolved to the same directory).
- **The desktop app's LAN toggle forces the server port to 9375** (with the host from the toggle). A `[server] port = X` in a desktop `config.toml` is no longer honored while the toggle is in play — the desktop's own probes are hardcoded to 9375.
- **Batched data-push targets (`batch_size > 1`) still deliver inline**, so the stall-then-drop mode described above is fully removed only for `batch_size = 1` targets. Left as-is deliberately (a full spool/bounded-concurrency rework of the batched path is its own change); the drop is now logged with counts.
- **Builtin llama-server moved to port 29375** — a custom backend you registered at `127.0.0.1:8081` keeps working only while the pre-upgrade process survives; the server logs a warning naming the fix at startup.

### Release-readiness fixes (pre-tag)
- **Cursor pagination: my earlier "fix" traded a loop for silent truncation — now actually correct.** The cursor was passed as the scan's LOWER bound while `end` stayed at "now", and storage scans newest-first within the range — so page 2 returned only points ≥ the cursor, every one of which the strictly-older filter then dropped: an empty page and a premature "end of data". The cursor is the page's UPPER bound (`[start, cursor)`), which is what makes the reverse scan return the newest points OLDER than the cursor. The pre-existing bug it replaces was an inclusive boundary that re-served the same page forever; both are gone. (External-consumer-only path — no in-repo caller sends `cursor=`.)
- **Release notes were about to ship incomplete:** every `[Unreleased]` subsection (the /api/docs index, the unified error envelope, marketplace-install status codes, the explicit API-contract-changes list, the last_seen debounce, the thinking-flag move) sat ABOVE the `[0.9.24]` header, and the release-notes extractor only reads the version header — all of it would have been dropped from both the GitHub body and the OTA/Discord notes. Folded into `[0.9.24]`; the extractor now yields 124 lines for this release.
- **`web/src-tauri/Cargo.lock` was still pinned to 0.9.23** while `Cargo.toml` said 0.9.24 — the `--locked` desktop compile check added earlier in this same iteration would have gone red on the first CI run (the previous release needed a dedicated repair commit for the same miss). Lock refreshed; `cargo check --locked` passes.
- **Backpressure logging was self-defeating:** the window opened on the first drop and only warned if a LATER drop arrived ≥60 s on — a burst that ended within the minute logged NOTHING (contradicting the "visible, bounded loss" contract) — and the drop count was discarded before the message. The first drop of each window now warns immediately, and each window reports its total.
- **`docs/edge-models.md` contradicted the shipped defaults:** the manual-server snippet still used `--port 8081 -c 8192` and a "Take 8K" mandate (against the new 29375 port and the 32K default), while the backends section presented 8081 as the registration address — it now distinguishes a user's own manual llama.cpp (any port) from the builtin server (29375).
- **`thinking_is_integral` now refreshes on the already-running path** (it was stamped only at spawn, so a short-circuited restart kept a stale value) and is derived from the registry for imports whose id names a registry model — otherwise importing an LFM/Ling GGUF recreated the "toggle that does nothing" state the field exists to prevent.
- RouteDoc's doc comment listed auth classes (`jwt`, `api-key`) that never appear in the table; corrected to the four real ones plus `jwt-only`.

### Docs-correctness audit — the route table was incomplete, and the drift test shared the blind spot
- **`/api/docs` was missing 14 routes** registered in `admin_routes` (12), `extension_upload_routes`, and `component_upload_routes`: the generator listed only five router variables, and the drift test used the SAME five — so the test passed while the published index silently omitted them. Both now cover all ten routers, and the test asserts full coverage (any `let X = Router::new()` absent from the map fails loudly with instructions). It also compares the **auth class** per route, not just method+path, so a wrong class can no longer ship. New class `jwt-only` distinguishes `admin_routes` (`jwt_auth_middleware` — API keys are NOT accepted there) from the hybrid routes. Mutation-verified: deleting a router from the map fails the test.
- **Doc-vs-code limit mismatches fixed:** telemetry's `limit` was documented "max: 1000" while the code validates up to 5000; `/api/data/sources` documented "max 100" while its cap is mode-dependent (100 with telemetry values, 5000 when `skip_telemetry=true`) — both now state what the code does.

### Live API verification pass — one more real bug found and fixed
- **Client mistakes no longer answer 500:** an unregistered `device_type` on `POST/PUT /api/devices` came back as `500 INTERNAL_ERROR` ("template 'nope' not found") — integrators could not distinguish "I sent something wrong" from "the server broke". A `device_error_to_response` mapper now routes client-input variants to 400 (not-found references, invalid parameters, bad metric/command), `AlreadyExists` to 409, and keeps infrastructure failures (storage/IO/protocol) at 500. Unit-tested both directions.
- **Silent device overwrite made visible:** `POST /api/devices` with an existing id REPLACED the previous device's name/config and still answered `added: true` (the service upserts by design for internal adapter/auto-onboard re-registration). The upsert stays — internal callers depend on it — but the response now carries an additive `updated_existing: true|false` so a client can tell created from overwritten.
- **Verified live against a scratch server** (all previously-passing behavior re-checked after the 0.9.24 API changes): `/api/docs` HTML + `routes.json` (322 routes, grouped by auth class), unified 401 envelope, install 400 with `BAD_REQUEST`, 404 parity across `/devices/:id`, `/current`, `/telemetry`, `/telemetry/summary` (+ `?history=true` escape hatch returning 200), aggregate validation 400 on both endpoints, `next_cursor: null` termination, and the aggregate P0 fix (avg=20 / max=40 / min=10 / sum=60 / last=40 over the same window).

### OpenAPI schema — first milestone (superseded by the full-surface section above)
- **`GET /api/docs/openapi.json`** went live with utoipa-generated coverage for the domains third parties integrate against first: auth (login/register/keys), device CRUD (incl. the upsert `updated_existing` note and `offline_timeout_secs` tri-state), and the full telemetry contract (every query parameter — `hours`, `aggregate` with its valid set, exclusive `cursor`, `history=true` — documented with units and semantics). The Scalar console at `/api/docs` renders from the spec (parameters, response descriptions) instead of the bare route index; `routes.json` remains as the machine-readable route index. A CI drift test fails when an annotated path is not actually routed, so the spec cannot rot. (This milestone has since been extended to every handler — see the OpenAPI final-state section above.)

### Business-contract audit (FE↔BE) + Swagger-style interactive docs
- **Audited every 0.9.24 contract change against its actual frontend consumer** (3-state status, offline-timeout tri-state, aggregate validation, hours clamp, cursor semantics, marketplace status codes, unified error envelope): all handled correctly. Two failure-adjacent gaps found and fixed: telemetry polling of a device deleted by another client now 404s (the new contract) — dashboards poll every 30s and each failure fired a global error toast forever (`skipErrorToast` on that one path; charts already degrade to empty gracefully); and `POST /devices` with an existing id silently replaced the device while the UI said "added" — the add dialog now confirms before overwriting, and the api layer surfaces the backend's `updated_existing` flag for future consumers.
- **`GET /api/docs` is now a Swagger-style interactive console** (Scalar UI, CDN-loaded single file) rendering all 339 routes with try-it-out, fed by the same CI-enforced routes.json the drift test locks. Not yet a full OpenAPI schema document (request/response types, parameter constraints stay in handler sources — the page says so), but third parties can now explore and execute every endpoint from the browser instead of reading Rust.

### External-API batch 2 — consistency contracts + the promised /api/docs
- **`GET /api/docs` now exists** (the CLI help has promised it since forever; it 404'd into static-file serving): a human-readable HTML route index grouped by auth class (public / jwt-or-api-key / webhook / ws) plus `GET /api/docs/routes.json` for client tooling — 322 routes from the router's own registrations. A CI drift test re-derives the route set from router.rs and fails the build when a route is added without refreshing the table, so the index cannot silently rot. (Full OpenAPI remains future work; this is the honest floor.)
- **One existence rule per device:** unknown device IDs now 404 on `/telemetry` and `/telemetry/summary` exactly like `/devices/:id` (previously those answered 200 with `_raw` fallback queries — clients could not write one retry rule). Telemetry for a DELETED device stays reachable with `?history=true` (storage keys outlive the registry entry).
- **`?aggregate=` validation parity:** `/api/telemetry` now rejects unknown aggregate values with the same 400 as the device endpoint (was a silent avg fallback); `count` remains that endpoint's own extra.
- **Cursor termination signal:** `next_cursor` is `null` when a page is shorter than the limit (the standard cursor convention) — clients can stop paginating without probing for an empty page.
- **Doc lie fixed:** `DataSource.last_update` documented as "Unix milliseconds" but emitted seconds since inception — the doc now states seconds (changing the emitted unit would break every existing consumer; the value was always consistent with telemetry timestamps).

### External-API consumer fixes — error envelopes, honest status codes, contract-change notices
- **Unified error envelope on EVERY failure path:** the auth middleware's 401/403 (i.e. every protected route) used to answer `{error:"<string>"}` — error as a plain string, no `success` field — and 429 had a third shape; a client's typed deserializer broke on exactly the failures integrators hit first. Both now emit `{success:false, error:{code,message,request_id}}` (`UNAUTHORIZED`/`FORBIDDEN`/`RATE_LIMITED`); the old numeric `status` mirror and `retry_after` stay as deprecated top-level conveniences for one release. Envelope shape is regression-tested (401 + 403 render).
- **Marketplace install no longer lies with HTTP 200:** all 14 failure branches of `POST /frontend-components/market/install` (component not found, marketplace unreachable, bad manifest/UTF-8, download failures) returned 200 with outer `success:true` and `data.success:false` — status-code-branching clients reported install failures as successes. They now return real 4xx/5xx through the standard ErrorResponse; the web UI keeps a defensive fallback for mixed-version (old-server) deployments.
- **API contract changes in this release that external clients must know about** (correctness fixes landing in 0.9.24 — listed here explicitly because there is no API versioning):
  - `GET /api/devices/:id` and `/current`: `status` is now strictly `online|offline|disconnected` (previously the detail endpoints collapsed to two states; `connecting`/`error` no longer appear).
  - `GET /api/devices/:id/telemetry`: `?hours=N` now derives the time window when `start` is absent (was accepted-and-ignored); `?aggregate=` now drives the `value` field (was always avg) and unknown values are a 400; cursor pagination no longer returns the boundary point (inclusive→exclusive).
  - `PUT /api/devices/:id`: `offline_timeout_secs` distinguishes absent (keep) / `null` (clear) / value (set) — a partial update omitting the field no longer wipes the override.
  - Builtin llama-server moved to port 29375; the builtin LLM downloads from the official openbmb repo.

### Cleanup wave round 2 — shared channel send ladder + data-dir resolver
- **`post_json` + `channel_http_client` in neomind-messages:** the five webhook-style channels (Slack/Telegram/DingTalk/WeCom/Feishu) carried byte-identical send ladders — post → transport-error map → non-2xx map → 200-with-error-body validation — and five copies of the 30s/10s client builder. One shared ladder + one shared client now; the IM-APIs-answer-200-with-error-bodies knowledge lives in exactly one place. All 189 message tests pass unchanged (the ladder was extracted, not altered).
- **cli-ops data-dir resolution consolidated:** `device.rs`/`widget.rs` hand-rolled `env-or-"data"` and silently missed the platform-dir tier (hosts without `./data` resolved image/widget paths against a nonexistent cwd dir); both now use `auto_auth::data_dir_for_paths()` with env > platform-dir-with-store > "data" precedence.

### Optimization + consistency wave (post-0.9.24 bump)
- **Ingest hot path:** `update_last_seen` no longer writes a redb txn per metric per report (10-metric device @1Hz was 10 txns/s of whole-config read-modify-write) — in-memory updates every event (status semantics unchanged), persistence debounced to ≥15s advances (restart survival loses ≤15s, far inside the 30s offline-timeout floor).
- **Query hot paths:** telemetry responses move-not-clone the JSON points arrays (three blocks deep-copied every metric's full series per request); the current-values batch endpoint and the summary endpoint now fan out per-device/per-metric work concurrently (were N×latency sequential); summary's per-request metric-list dumps demoted info→debug.
- **~400 lines of dead weight removed:** six unrouted device/metric handlers (incl. the hours-ignored TimeRangeQuery trio), the LiquidAI `HF_REPO` const orphaned by the openbmb switch, phantom WebSocket union variants in chat.ts (ExecutionPlanCreated/PlanStepStarted/PlanStepCompleted/Intent/device_update — never emitted) plus their orphaned PlanningMode/PlanStep/ExecutionPlan interfaces, the unused `.cargo/config-ci.toml` profiles + vestigial `CARGO_PROFILE` env, and two bare tempfile pins aligned to `{ workspace = true }`.
- **`thinking_is_integral` is now a registry field** (minicpm false, lfm/ling true, others false) — bootstrap and the restart path both read it, killing the magic-string `"lfm25-2.6b"` comparisons that had already caused one default-flip regression.

### Builtin-model pipeline: end-to-end integration tests (chain, not just links)
- New `builtin_llm_bootstrap` integration suite pins the full chain with REAL code paths and minimal fakes: a PATH-injected shell/python `neomind-llama-server` (serves /health + /props, real spawned child) drives discovery→spawn→health→is_alive→registration. Three scenarios: **(A) happy chain** — seeded model → bootstrap → `ServerReady` with the real port, instance registered with the registry's 32K ctx, set active, spawned server STAYS alive after bootstrap returns (kill_on_drop keeps the handle-released child alive), and `stop_all_llama_servers()` kills it (graceful registry path reaches this child); **(B) port-squat guard** — a foreign server pre-binding the port (our child dies on bind, health passes against the foreigner) → bootstrap `Failed`, NO instance registered pointing at the foreign server; **(C) idempotent restart** — stale instance record + healthy server short-circuits `ServerAlreadyRunning`, and the refresh stamps `cfg.effective_ctx` (a 64K override beats the 32K default — the regression where refresh rewrote it down is pinned). Env-mutating tests serialize on one lock and restore PATH.

### Iteration regression audit — round 2 findings, all fixed
- **[MEDIUM] Quant override dead download (introduced by the openbmb switch):** `resolve_quant` accepted `qad_q4_0` for the MiniCPM default — the download fetched the correct Q4_K_M file but verified it against the LFM QAD sha: a guaranteed 1.5 GB dead download per attempt. Worse, two layered `def.id == BUILTIN_MODEL_ID` gates meant quant override had been silently broken for LFM (and every catalog-only model) since the default moved to MiniCPM — the first test round caught the fake error path my earlier comment claimed existed. Gates restructured per-model (supported-set travels with the model: LFM keeps QAD, others Q4_K_M/Q8_0), override local file names follow the model's own prefix (MiniCPM overrides used to land as lfm-named files), and 4 regression tests pin official repo/sha/local-name per model.
- **[MEDIUM] Desktop LAN toggle could lie when a config.toml exists:** the toggle drove binding via `NEOMIND_HOST`, but config resolution is toml > env — a config.toml in the app-data dir overrode the toggle while the UI reported the env value. A new `NEOMIND_BIND_OVERRIDE` env (desktop-only) is checked first in `get_server_config`; the standalone server's precedence is untouched.
- **[LOW] `serve` + JSON logging branch still wrote to stdout** (the stderr sweep's commit message claimed all four branches) — fixed.
- **[LOW] Immediate push deliveries are no longer strictly ordered per target** (up to 4 concurrent) — documented in-code: consumers must key state transitions on timestamps, not arrival order.
- **[adjacent pre-existing] `thinking_is_integral` on the restart path** compared against `BUILTIN_MODEL_ID` — flipped to `false` for LFM installs the day the default moved to MiniCPM, contradicting bootstrap's hardcoded id. Now hardcodes the model id like bootstrap.

### MiniCPM5-2B download source: third-party mirror → official openbmb repo
- The default model downloaded from `Abiray/MiniCPM5-2B-GGUF` (a personal-account mirror) whose bytes are a **repack** — LFS pointer comparison: official 1,561,318,368 B / `ec2d58…02fd` vs mirror 1,561,320,448 B / `9252…7b50` (2,080-byte delta). Personal mirrors vanish and their re-uploads silently invalidate pinned hashes; `openbmb` is the model author's authoritative, durable source. Both the pinned sha256 (Q4_K_M) and the repo switched; already-downloaded installs keep their files (the hash only gates new downloads).
- **Fixed the LFM leftover in `resolve_source`:** the quant-override special branch still hardcoded LiquidAI's repo from when LFM was the default — a MiniCPM quant override went looking for MiniCPM files in the LFM repo and 404'd. Per-quant sources now derive from the model's own registry entry (official openbmb file names + LFS-verified sha256s for Q4_K_M and Q8_0, captured from the repo pointers 2026-09-14).

### llama-server lifecycle: deterministic cleanup on every exit path
- **`kill_on_drop` on the spawn + a global handle registry**: every `systemctl restart` (and any crash / `kill -9` / desktop force-quit) used to orphan the model-loaded llama-server (~2 GB) — reclamation depended on the NEXT boot's port-conflict detection happening to match. The handle now lives in a process-global registry (`Arc<Mutex<Child>>`, both spawn sites register), so `kill_on_drop` guarantees the child dies with the server process on abnormal exits, and graceful paths stop it explicitly: the standalone serve shutdown calls `stop_all_llama_servers()` first, and the desktop `clean_shutdown` (previously dead code that never ran before runtime teardown) now stops the embedded llama-server before dropping the runtime.

### CLI exit-code contract + clean stdout; data-push backpressure
- **CLI failures now exit non-zero:** every `CliResponse` with `success:false` used to print "❌ …" and exit 0 — scripts and the agent's shell tool could not distinguish failure from success. Soft failures (the command ran, the operation failed) now exit **3**, distinct from anyhow's exit 1 (transport/usage) and 0 (success). Verified empirically: help→0, no-server→1, unreadable-key login→3.
- **CLI logging routed to stderr (all four subscriber branches):** tracing defaulted to stdout, interleaving log lines into the `NEOMIND_JSON=1` machine stream and breaking `serde_json` parsing of piped output. The on-disk log layer is untouched. `NEOMIND_JSON=1 RUST_LOG=info neomind …` stdout now parses as pure JSON.
- **data-push immediate deliveries no longer stall the event bus:** the immediate path (batch_size=1) awaited the full retry ladder inline — one dead endpoint (worst case ~12 min of timeouts+backoffs) blocked `rx.recv()`, the 1000-slot broadcast bus lagged, and the telemetry being pushed was silently dropped: the push subsystem lost data exactly while the endpoint was down. Deliveries now run in spawned tasks under a per-target in-flight cap (4); when the cap is exhausted the newest event is dropped with a rate-limited (once/minute) warning — visible, bounded loss, the same policy the EventBus applies under lag. The batched buffer also gained a hard 1000-entry cap independent of the configured batch_size (image-inlined values × burst rates used to grow it without bound).

### Builtin llama-server default port 8081 → 29375 (collision with llama.cpp tooling)
- The old default sat right next to llama-server's OWN default (8080) on one of the hottest dev ports — any user running llama.cpp tooling collided with our spawn, and the port-conflict guard would `kill_process_on_port` an innocent process. New default **29375**: deliberately obscure ("2" + the platform's 9375), clears every AI-tool default (llama.cpp 8080, Ollama 11434, LM Studio 1234, gradio 7860), no known registered service. `NEOMIND_BUILTIN_LLM_PORT` still overrides; the frontend reaches llama-server through the backend proxy, so the change is backend-contained.
- **Upgrade reclaim:** machines upgrading from the old default can carry an orphaned llama-server on 8081 holding ~2 GB of model RAM. Bootstrap now reclaims it — but only when the listener's `/props.model_path` provably lives under OUR data dir (8081 is a common port; an innocent process is never touched). Decision logic unit-tested; free-port no-op covered.
- **Legacy-endpoint advisory:** a custom (non-builtin) LLM backend pointing at the old `127.0.0.1:8081` keeps working only while the pre-upgrade orphan lives, then fails with connection-refused after the next reboot — a delayed, hard-to-trace breakage. Bootstrap now warns once per affected backend with the fix (no auto-rewrite: a loopback 8081 endpoint may be the user's own llama.cpp; loopback-only matching is unit-tested — LAN hosts and other ports never flag). The advisory runs before the already-running short-circuit, so every boot path covers it.

### Self-review of this session's fixes — five regressions WE introduced, all fixed
- **[CRITICAL] Offline-edit merge compared milliseconds against seconds** — the frontend writes `updatedAt` as `Date.now()` (ms) while the server persists `updated_at` as Unix seconds, so EVERY local copy compared "newer" than EVERY server copy: the merge "recovered" everything on every load, healing forever, and each heal silently reverted other clients' newer edits — the exact data loss the merge was meant to fix. Comparison sites now normalize units (threshold 1e12; the `Dashboard.updatedAt` contract elsewhere is untouched).
- **A second message during a background-completing turn fell into a concurrent degraded path** — the detached turn holds the per-session stream mutex for its full duration; the streaming registration rejection ("already being generated") was caught by the generic error fallback, whose non-streaming path bypasses the mutex and ran CONCURRENTLY on the same session state (interleaved history writes, out-of-order replies). Mutex rejections now surface as an actionable error event instead of the fallback.
- **Disconnect cleanup still cancelled the detached turn** — the product contract ("the reply completes in the background and lands in history") was only true for clean closes; the drop path (dead network, killed tab) called `cancel_session`. It no longer does — the consumer runs to End and the stream's own cleanup releases the registration (the original leak rationale died with the send-failure break).
- **Credential scrubber missed path-form webhook keys** — feishu (`…/bot/v2/hook/<key>`) and Slack (`hooks.slack.com/services/T/B/X`) carry their secrets in the URL path, invisible to the query-param pass; both now masked (3 new tests). The query mask also ate reqwest's closing paren into the mask — `)` is now a terminator.
- **Panel chat killed the stream UI on a 2-second reconnect blip** — the state-change handler fired on the first `reconnecting` tick (and on the subscription's stale-state replay): a queued message that would have streamed normally after reconnect instead got a scary "connection lost" notice mid-send. The kill now requires the bad state to persist 3 s (cleared on reconnect) and skips the immediate replay. Plus a missing margin above the System-page LAN card.

### Desktop LAN access: on by default, one-toggle opt-out
- The desktop app's embedded server keeps binding **0.0.0.0 by default — edge devices connect out of the box**, and the embedded MQTT broker follows the same binding via a new session-level `NEOMIND_MQTT_BIND` override (never persisted into the server's own settings — the desktop stays authoritative per launch). **Server deployments (`neomind serve` / install.sh) are completely unaffected.**
- **Turning it off is one explicit, sticky toggle** (Settings → Preferences on desktop, the System page in the app): it rebinds HTTP + MQTT to 127.0.0.1 after an app restart, with a restart-required banner and a Restart-now button. (An earlier intra-iteration plan shipped loopback-by-default on fresh installs; the final call keeps LAN on everywhere — closing the loopback default was rejected before release.)

### Review wave 4 — whole-project FE/BE sweep, first fix batch
- **Offline dashboard edits survive reload (P0):** the hybrid store's reload merge never compared `updatedAt`, so a stale server version overwrote newer local edits made while the backend was down — "local-first" was only "local-until-reload". The merge is newest-write-wins (recovered versions re-sync in the background to heal the server), and `load()` now RETURNS the merged list instead of the raw server list (local-only dashboards no longer wait for a cold start to appear).
- **Cross-tab coordination (P0):** localStorage `storage` events now refresh the other tabs' local↔server id mapping (the duplicate-server-create path) and trigger a store refetch (skipped while that tab holds unsynced edits) instead of the second tab clobbering the first's dashboards on its next save.
- **CLI can no longer hang on prompts (P0):** `extension uninstall` gained `--yes` and a non-tty refusal (the y/N prompt used to block the agent's subprocess forever); `neomind upgrade`/`uninstall` prompts refuse with an actionable message when stdin is not a terminal; `user reset-password` refuses instead of hanging on its two hidden reads.
- **Channel credentials scrubbed from error text (P1):** reqwest errors embed the request URL and notification tokens live in URLs — telegram bot tokens, dingtalk access_token+sign, wecom/slack/feishu webhook keys used to leak verbatim into logs, TestResult API responses, and rule-engine output. A pattern scrubber (query params, URL userinfo, telegram bot-token paths) runs on every send failure; 4 unit tests cover the credential shapes (and one livelock found in the first scrubber version — substring `token=` matching inside `access_token=***` — is guarded by word boundaries and an advancing cursor).
- **Email title/source HTML-escaped (P1):** rule names and device names were interpolated raw into the email body — a name containing `<img onerror=…>` rendered as live HTML in recipients' clients.
- Known follow-up (not in this batch): `list_info` still returns real config values because the edit dialog prefills from them — masking requires a masked-vs-real contract change across the editor.

### Device/telemetry data-path fixes — the contract audit's P0/P1 batch
- **Aggregate queries returned the average regardless of the requested function (P0):** `?aggregate=max|min|sum|last` all yielded `value: avg` — charts and agents silently got wrong data. `value` now reflects the requested function (unknown values are a 400, not a silent avg); raw fields stay alongside. Regression-tested.
- **Cursor pagination returned every page-boundary point twice:** the cursor is the previous page's oldest timestamp and the storage range is inclusive, so page N+1 re-fetched that exact sample (duplicate chart points, inflated counts). Cursor mode now filters to strictly-older points on both query paths.
- **`?hours=N` honored on `/api/devices/:id/telemetry`:** the parameter was accepted and silently ignored (defaulting to 24 h); it now derives the window when no explicit `start` is pinned (clamped 1 h–30 d).
- **Device detail pages could never show "offline":** list emits three states but get/get-current collapsed to online|disconnected — a previously-seen timed-out device read "Never Connected" on its detail page while the list said "Offline". All four surfaces now share one `three_state_status` helper (tested).
- **`PUT /devices/:id` absent-vs-null trap:** a partial update omitting `offline_timeout_secs` silently WIPED the override (serde read absent and explicit null identically). Double-option mapping now distinguishes absent (keep) / null (clear) / value (set) — tested on all three wire shapes. `POST /devices` also accepts the field the TS create type always declared (it was silently dropped).
- **Webhook timestamps get unit detection:** raw ms/ns values were stored as-is (a ms epoch lands as year-58,000 seconds — invisible to every window query). Ingest now routes through the same magnitude normalizer + 5-min future guard the MQTT path uses; implausible values fall back to server time.
- **Conversation summaries count against the history budget:** the injected `[Summary]` system message was exempt from budget enforcement and eviction, so long summary chains could push the context past the window it was derived from.
- **data-push delivery-log persistence failures surfaced** (8 sites): every Success/Retrying/Failed transition was persisted best-effort with no trace — the audit trail now reports divergence.
- **extension-stream pending queue bounded + evictions surfaced** (frontend): capability invocations queued during a disconnect were unbounded and silently droppable; now capped at 100 with error-channel notification, matching the chat websocket's discipline.

### Regression sweep round 2 — siblings of the fixed bug classes + one WS contract gap
- **Multimodal budget floor (twin of the 8K bug):** `stream_multimodal.rs` carried the exact unfixed clone of the streaming budget floor — every image chat turn could construct an overflowing prompt on 8K-class models. It now uses the same capped `effective_history_budget` helper as the text path.
- **WS `cancelled` contract gap:** the backend's cancel acknowledgement (`{"type":"cancelled"}`) was absent from the TS `ServerMessage` union and unhandled by both chat views, and no trailing `end` is guaranteed on that path — after a cross-tab `__CANCEL__` the composer stayed locked and the bubble spun forever. Both views now reset stream state on `cancelled`.
- **users.redb / .jwt_secret path pairing:** both bypassed `store_path()`'s legacy fallback (api_keys.redb already went through it) — on a legacy layout under `NEOMIND_DATA_DIR` the server could boot with an empty canonical users file (setup wizard reappears / lockout) or regenerate the JWT secret (every session invalidated). Both now resolve like every other store.
- **Session commit siblings:** login persist, logout delete, and expired-session sweep discarded redb commit results silently — a failed logout commit meant the "logged out" token resurrected after a restart with no trace. All three now log the consequence explicitly.

### Chat turns now survive page switches — the final reply always lands in history
- **Frontend pair fix:** the side panel chat never subscribed to connection-state changes (only the full chat page did), and the WS layer silently cleared queued messages on auth rejection (close 4001) — an auth failure or mid-stream disconnect left the user's bubble looking delivered with the spinner running forever. The 4001 path now surfaces what was dropped through the state channel (count + previews, same pattern as the pending-limit eviction), and PanelChatView ends the stalled stream with a visible notice — on auth failure an error bubble, on a plain disconnect the honest message that the reply completes in the background and lands in history (matching the server-side detached-delivery fix below). zh/en strings included.
- **Root cause:** the WS stream consumer (`process_stream_to_channel`) broke out of its loop the first time the event channel send failed — and the channel receiver dies with the socket, so navigating away (or any disconnect) cancelled the agent's turn mid-flight: the user's message sat in history with no answer, and stale pending-stream state lingered. A send failure now stops DELIVERY but never CONSUMPTION: the turn runs to completion, the final reply is persisted (`persist_history`), pending-stream state is cleaned up on End, and switching back to the session shows the conclusion. Explicit `__CANCEL__` is unaffected (it reaches the stream through an independent watch channel). Regression-tested with a consumed-events counter that fails against the pre-fix code.

### Context window: MiniCPM5-2B default 8K → 32K (product decision 2026-09-12)
- The 2026-09 eval's "8K optimum" was measured on the harness's lighter prompt; the production platform prompt (system + tool definitions + memory/skill context) weighs 4-6K tokens, which starves 8K (constructed overflows — fixed below) and leaves 16K merely adequate for long agent turns. MiniCPM5-2B scores flat across windows (older suite even peaked ~68 at 32K), its native ceiling is 128K, and 32K KV cache on a 2B model is negligible against the 3 GB install floor — so 32K buys agent headroom at no measured accuracy cost. Qwen3.5-4B stays at its measured 16K sweet spot; Ling-3.0-tiny stays 8K (cliff past 8K). `docs/edge-models.md` serve guidance updated.

### Fixed: 8K-context models broke down in chat (budget floor constructed overflows)
- **Root cause:** the streaming history budget computed `window − prompt_overhead − response_reserve`, then raised the result to a hard 20%-of-window floor (`stream_core.rs`). On 8K-class models the production platform prompt (system + tool definitions + memory/skill context) alone weighs 4-6K tokens, so whenever overhead crossed ~5.5K the floor re-inflated the history budget past what the window could hold — the code then constructed a prompt that overflowed EVERY turn: llama-server 400 → compact-retry ladder → tools stripped / "Context exceeds model limit". Symptom matched "8K 模型好像有 bug": fine right after install, degrading days later as accumulated memory pushed the overhead over the line. The floor is now capped at the real remaining budget (`effective_history_budget`, extracted + regression-tested: the constructed prompt can no longer exceed the window); starved budgets (<20%) log a warning instead.
- **Summarization self-overflow:** the background conversation summarizer (the "auto-compaction" at 60% usage) embedded the first 50% of unsummarized messages verbatim into one user prompt — message count is not token count, so on small-context models the summary call itself overflowed at exactly the moment compression was needed, failed with a warn, and never recovered (context kept growing, every turn hit the retry ladder). Inputs are now per-message capped (300 chars) and bounded by a window-derived character budget; `summary_up_to_index` tracks what was actually included.
- **Builtin refresh path:** the already-running bootstrap refresh stamped `max_context` from the bare per-model default, ignoring `NEOMIND_BUILTIN_LLM_CTX` / restart-API overrides — a raised context was silently rewritten down (and the history budget shrank to the phantom window). It now records `cfg.effective_ctx()`.
- **(superseded — see the 32K entry above; kept for the reasoning trail) MiniCPM5-2B default context 8K → 16K:** the 2026-09 eval's "8K optimum" was measured on the harness's lighter prompt; against the production prompt weight 8K leaves ~2K of history (and triggered the floor bug above). Native ceiling is 128K and the KV-cache cost at 16K is negligible on a 2B model, so 16K restores usable headroom at a ~2.6-point harness score cost — the right trade for real deployments. `docs/edge-models.md` serve guidance updated. Ling-3.0-tiny stays 8K (measured cliff past 8K; protected by the floor fix instead).

### Fixed: API-key auth dead under custom `NEOMIND_DATA_DIR` (regression since v0.9.21) — CLI and chat-agent tools all 401'd
- **Root cause:** `AuthState::new()` resolved `api_keys.redb` through `store_path()` (honoring `NEOMIND_DATA_DIR`, since v0.9.21's storage unification) but kept loading the encryption key from the cwd-relative `data/` via the no-arg `CryptoService::from_env_or_generate()`. On any deployment where the two directories differ (Docker `NEOMIND_DATA_DIR` volumes, `deploy/neomind.service`, dev smoke envs), the server encrypted keys with one directory's key file and persisted them into another — so the CLI and the agent's shell tools (which read `{data_dir}/encryption_key`) could never decrypt any key. Symptom was maximally confusing: the web UI kept working (JWT sessions don't touch this path) while every `neomind` CLI call and every agent tool call 401'd, and the recovery hints dead-ended (`login` reports "already logged in" on file-existence alone). Default `install.sh` deployments (systemd `WorkingDirectory`, no env var) were **not** affected — both paths landed in the same directory. The crypto directory is now derived from the same resolved path as the db.
- **Hardening:** `load_from_db` no longer aborts the whole table on a single undecryptable entry (the `?` dated back to the initial commit) — stale rows are skipped with a warning and cleared by the boot-time save, so a rotated/mismatched encryption key can no longer wipe every usable key from memory. A corrupt/missing metadata row degrades to the permissive default instead of failing the load.
- **Hint chain:** 401 errors now route to a command that can make progress — a stored-but-rejected credential points at `neomind whoami` / `neomind login --force` instead of the `neomind login` → "already logged in" dead end; a rejected `NEOMIND_API_KEY` env var says so explicitly (it shadows every other source).
- **Poisoned stores self-heal:** restarting a fixed server over a mismatched data dir logs `Skipping API key entry that fails to decrypt`, generates a fresh default key under the correct encryption key, and clears the dead rows — after which `neomind login --force` works with no manual surgery. Verified end-to-end (fresh deploy, poisoned restart, hint paths) plus two regression tests, one of which fails against the pre-fix code.

### Server release tarballs back to ~30 MB — DWARF split into an optional sidecar
- v0.9.23's Linux server packages ballooned (amd64 30→91 MB, arm64 26→78 MB): the line-tables-only release profile added in 9c67e474 keeps ~200 MB of DWARF per binary in the download, when the intent was only to make on-device perf sampling symbolizable. CI packaging now splits it out (`objcopy --only-keep-debug` / `--strip-debug` + `.gnu_debuglink`): the main `neomind-server-{os}-{arch}.tar.gz` ships small again (~30 MB, keeps `.symtab` so panic backtraces still name functions), and a separate `*-debug-symbols.tar.gz` carries the DWARF for perf/core-dump work — extract it next to the binaries and tools re-attach the symbols automatically. macOS tarballs are unaffected (rustc never links DWARF into darwin binaries). Local `cargo build --release` binaries keep full line tables on purpose.

---

## [0.9.23] - 2026-09-09 — binary push frames + platform perf pass, long-task agent fixes, onboarding wizard redesigned

### Built-in model default → MiniCPM5-2B (2026-09 eval)
- `BUILTIN_MODEL_ID` is now `minicpm5-2b` (Q4_K_M, 1.5 GB, Apache-2.0): 81% tool accuracy 8K, most robust across context windows, statistically ties cloud deepseek-v4-flash. The registry entries carry per-model tested windows — Qwen3.5-4B defaults to 16K (70/100 16K vs 38 starved 8K), Ling-3.0-tiny to 8K (cliffs past 8K, upstream `inclusionAI` repo), LFM2.5 demoted to recommended=false (native-128K niche). `thinking_is_integral` is now a per-model property (LFM) instead of "is default", so the default flip can't mis-flag LFM installs. Model catalog ([NeoMind-Runtimes](https://github.com/camthink-ai/NeoMind-Runtimes) v4) mirrors this guidance.

### Agent platform fixes surfaced by the corrected eval harness
- **Custom OpenAI-compatible endpoints no longer starve on a phantom 4096 context** — `CloudProvider::Custom` hardcoded 4096 collapsed the history budget to zero, silently killing cross-turn memory for every model behind a vLLM/llama.cpp proxy. Now configurable (`CloudConfig.max_context` / `with_max_context`) with a 32K floor; overflow degrades via the compact-retry ladder.
- **Chat memory extraction runs on the core path**: `process_message` never triggered extraction (only the REST handler did), bare sessions defaulted memory OFF, and `MarkdownMemoryStore` never created its directory so extracted facts failed silently — cross-session memory was dead for CLI/embedded consumers. All three fixed; recall 0% → 60–80% in the eval R5 suite.
- **`AgentResponse.tool_calls` now reports calls accumulated across every tool-loop round** (was first-round only) — metrics and API consumers no longer under-report investigative turns.
- **Truncation pipelines run in-process**: `neomind … | head/tail` no longer falls back to an authenticated subprocess; `head`/`tail`/`cat` stages apply to the in-process dispatch output (faster, no auth dependency). Unsupported stages still fall back to the real shell.

### SDK 0.7.0 — zero-serialization push (raw FFI) + segmented payload codec
- **New FFI surface (backward compatible):** `PushOutputRawWriterFn` — a raw push writer that takes every field as ptr+len slices, so binary payloads (video access units, 35–300 KB) travel from the extension's `Vec<u8>` to the IPC segment **without any JSON serialization or base64 encoding**. Only the metadata (usually tiny) is JSON-encoded by the SDK. `neomind_export!` now emits an optional `neomind_extension_register_push_writer_raw` export automatically — new runners resolve it and register the raw path; old runners never look it up and extensions fall through to the legacy JSON writer. `send_push_output` prefers the raw writer when present.
- **Segmented payload codec (public API):** `encode_segmented_payload` / `parse_response_payload` — `[u32 header_len LE][header JSON][binary segment]` format for runner→core push responses, eliminating base64 on that leg too. The discriminator (`hlen` plausibility + byte 4 = `{`) makes it impossible to confuse with legacy whole-JSON payloads.
- Testkit: formatting cleanup + import ordering (no functional change).
- All 105 tests pass; gym-tracker 2.11.0 (compiled against 0.6.6) verified running on the new runner.

### Chat turn time budget is now configurable (default 1800s) — agent no longer stops halfway on long tasks
- **Root cause of "agent 运行一半自己停下来":** the streaming tool loop carried a hardcoded 240-second wall-clock budget (`TURN_WALL_CLOCK_BUDGET`, added 2026-08-22 to guarantee a text reply on pathological loops). It covers ALL rounds of one turn — every thinking-model LLM round plus every tool execution — so a legitimate multi-step task (build pipeline/dashboard/bridge on a gateway) with a cloud reasoning model hit the 4-minute mark mid-task, exited the loop, and the forced-summary prompt explicitly forbade further tool calls. Tasks that fit under 4 minutes finished fine, which is why the failure looked intermittent; a user-side "long-task discipline" system prompt could only counter the model's *voluntary* early wrap-ups, never this forced exit.
- The budget is now `AgentDefaults.chat_turn_timeout_secs`, default **1800s** (30 min), clamped 60–7200 via `PUT /api/settings/agent`, editable in Settings → Preferences (5 min–2 h presets; an API-set value outside the presets still renders). Read once per turn in `stream_core.rs` — applies from the next turn, never mid-flight. The safety intent survives: exhausting the budget still falls through to the forced summary so the user always gets a text reply.

### Neutral "definition of done" in the platform prompts
- The round-continuation prompt was one-sided: it told the model when to STOP ("give the final response NOW. Do NOT call them again") but never when NOT to — on long multi-step tasks this nudged models into premature wrap-ups ("I will now…" endings), the exact failure users were patching with custom "long-task discipline" system prompts. Both the slim system prompt (Tactical Rules) and the per-round message now carry a bidirectional completion criterion: *a multi-step task is complete only when verified end-to-end (expected data returned, created resource readable); verified → answer now with no more calls, not yet verified → continue with the next tool call — a plan alone is not a completed task.* Deliberately neutral wording: it defines "done" without banning stops, so it does not create the opposite failure (never-stopping loops the wall-clock budget exists to catch).

### Preferences: Language row shows the truth; timezone list follows the UI language
- The Language combobox displayed `neomind_preferences.language` (default zh) while the app's actual language lived in i18next's own storage (navigator-detected) — an English UI showed "简体中文" until you saved. The row now initializes from `i18n.language`, so it reflects reality no matter which of the six switchers (sidebar, global controls, mobile nav, login, system page, this row) last changed it. `<html lang>` also follows the active language now (was a static zh-CN — wrong for screen readers and translation tools in either direction).
- The System Timezone dropdown listed names from `/api/settings/timezones`, whose backend list is fixed Chinese ("中国 (UTC+8)") regardless of UI language. The frontend already ships a fully localized zone catalog; display names are now remapped through it by id (server names survive only for zones the catalog lacks), so English shows "Shanghai (UTC+8)".

### Binary push frames on `/api/extensions/:id/stream`
- **Push outputs can now ride WS Binary frames instead of Text+base64.** Every `push_output` used to force-base64 the payload into a JSON string (`BASE64_STANDARD.encode(&output.data)` at four send sites) — for image/audio extensions (stream-player, yolo-video, voice-assistant, video-vlm) that pushed raw JPEG/PCM bytes the platform itself had just received as `Vec<u8>`, taxing every frame with a full encode plus a matching `atob` + string churn in the browser. A negotiated session now sends the same bytes verbatim inside one binary frame: `[kind u8=1][version u8=1][sequence u64 BE][meta_len u32 BE][meta JSON][payload]` — `meta` mirrors the Text envelope minus `data`/`sequence`. Control messages (`session_created`, `error`, …) stay on Text; the WebSocket frame type is the first-level discriminator, mirroring the long-standing inbound binary format.
- **Negotiation is application-level and safe in every deploy quadrant.** The client opts in with `init` config `{"binary": true}` (config is free-form JSON, so old servers simply ignore the key) and the server acknowledges in `session_created.binary`. Old frontends never opt in → byte-identical legacy Text; new frontends against old servers get no ack → stay on the Text parser. No `Sec-WebSocket-Protocol` involvement: with subprotocols, a client offering a list to a server that echoes none fails the connection outright (RFC 6455) — exactly the trap a rolling deploy must avoid.
- **All four push send paths share one encoder** (`encode_push_output`) so the two formats can never diverge; the outbound-only `watch` fast path and the Bidirectional mpsc path both now carry `WsMessage` (Text or Binary) through their channels. The stateless `Result` path deliberately stays Text — no session context, no negotiation, no change.
- **First rider: gym-tracker 2.10.0** (Extensions repo) pushes an `application/x-neomind-frame` container — `[u32 meta_len BE][tracks/faces/ts meta JSON][JPEG bytes]` — killing both base64 layers on its leg (device-side `img_b64` is decoded once at ingest and stored as `Arc<Vec<u8>>`; the REST `get_frame` fallback still serves a re-encoded string for old frontends). Its Monitor frontend parses binary frames with `createImageBitmap` (async off-main-thread decode, no object-URL lifecycle) and keeps the legacy Text/REST paths for old servers.
- Tests: header roundtrip + malformed-frame rejection + negotiation matrix (missing/false/wrong-typed flag all downgrade to Text) + legacy Text wire-format lock in `extension_stream.rs`; end-to-end smoke against a mock NE503 device feed verified all 15 checks (binary session, legacy session, REST fallback) on 2.10.0.

### Text tool-calling teaching now reaches every backend
- **Custom OpenAI-compatible endpoints can call tools again.** The request always carried the `tools` schema, but `CloudProvider::Custom` defaults to `function_calling=false` in the provider heuristic and the OpenAI-compatible backend never taught those models HOW to answer: the Ollama backend has always injected the JSON tool-call protocol into the system message for non-native models (`format_tools_for_text_calling`), while OpenAI-compatible and llama.cpp requests went out untaught — the model answered in plain prose, `tool_parser` found nothing, and every tool-aware turn silently degraded for anyone behind a custom endpoint (vLLM/llama.cpp servers or proxies without native function calling). All three backends now share one injection (`llm_backends::text_tool_calls`), gated on the effective capability so native providers (OpenAI/Qwen/DeepSeek/GLM/… and any endpoint whose stored override turns tools on) produce byte-identical requests; a `with_capabilities_override(..., true, ...)` suppresses the teaching. Anthropic keeps its native tool-use path. The eval harness (`comprehensive_agent_eval.rs`) drops its manual system-prompt suffix workaround — the platform now teaches the format itself.
- Gate repairs found by the 1.92 clippy run (all pre-existing from the binary-push commit): `neomind-extension-sdk` re-exports `set_push_output_writer_raw` (macro-only references left it unreachable → dead-code error), the SSE endpoint doc comment orphaned by the envelope-cache insertion in `events.rs` is re-attached to `event_stream_handler`, and the test-only `decode_binary_push_frame` tuple grew a named alias. Plus `cargo fmt` catch-up on the drifted files.

### Platform perf: shared event cache, zero-copy extension IPC, runner workers
- **WS event fan-out no longer re-serializes per client.** The events path now shares one `Arc<str>` envelope per event_id behind a 1024-entry LRU — a burst fanned out to N subscribers costs one serialization instead of N.
- **Extension IPC carries raw bytes without a codec.** `push_output` payloads ride a segmented binary frame (`[hlen][json][raw]`) over the SDK's new `PushOutputRawWriterFn` raw FFI writer (ABI 3 unchanged, legacy callers pass through); the runner consumes it across `NEOMIND_RUNNER_WORKERS` workers.
- **Web first-load: bundled logos 1 MB → 84 KB (-92%)**; release builds keep line-tables-only debug info (a full strip was killing the tables).
- New `bench/` harnesses (devices, telemetry, api, engine, frontend, concurrency) back the numbers.

### DEF-001/002 — MQTT client timestamps honored; telemetry source/metric validated
- **DEF-001:** the MQTT adapter overwrote device-reported timestamps with server receive time. Client ts is now honored with unit auto-detection and a 5-minute future guard; the event ts is aligned to the DataPoint ts with dual-write dedup.
- **DEF-002:** telemetry `source`/`metric` identifiers are validated up front with self-describing errors instead of failing opaquely downstream.

### Metric history honors the hours window
- The metric history API now honors its `hours` parameter and keeps the newest points instead of trimming them.

### Onboarding wizard redesigned
- Every step opens with the same header — icon, "Step N of 4" counter, title, purpose subtitle — with a completed setup step showing an inline Done badge beside the title; previously only the first step carried a title and the later steps looked bare.
- Setup cards replaced their dense description paragraph with a scannable feature list (built-in / local / cloud for the LLM step; MQTT / other options / AI cameras for devices) beside the CLI quick-start, and the Ready step lost its status-chips strip and Start Chatting CTA (the prompt cards and footer Finish already cover both).
- All four steps center vertically as one block, headers left-aligned; render tests guard the step-header contract.

### Edge-model leaderboard: corrected-harness re-run
- The comprehensive agent eval gained resource-creation scoring and rounds r6–r12 (device/rule/agent management, cross-domain, memory stress, long horizon, tools breadth), run against a self-hosted seeded sandbox under identical conditions for every model (8K ctx, 5×15 turns). Ling-3.0-tiny tops the overall score (71.2, 77% resource creation) while MiniCPM5-2B keeps the recommended-default slot (81% tool accuracy, 1.5 GB, Apache-2.0); README and `docs/edge-models.md` updated.

---

## [0.9.22] - 2026-09-03 — dialogs rebuilt single-page, Data Explorer detail grows up, chat context ring

### Pending-device registration — one honest page
- **The approve dialog is now a single-page form.** The old layout buried the decision fields (device name, type selection) below three stacked review sections — a compact card opened a 2xl dialog and made you scroll past metrics + raw JSON before you could name the device. The new order: required fields first, device facts as a compact strip, metrics and raw samples collapsed by default (radix Collapsible) as reference for the type decision.
- **The type combobox actually filters now.** The old dropdown looked searchable but rendered the full suggestion list regardless of input, closed on a `setTimeout(200)` blur race, and had no keyboard support. Rebuilt with: live filtering across name/id/description, ↑↓/Enter/Esc navigation, `role="combobox"`/`listbox`/`aria-activedescendant` semantics, a "create new type" entry when the typed id matches nothing, and a container-level `relatedTarget` blur check replacing the timeout hack.
- **The metrics editor that lied is gone.** The dialog offered Edit/Save on the AI-inferred metrics table, but `approveDraftDeviceWithType` has no metrics parameter — edits were silently discarded, and the backend always rebuilt the type from the stored `gen_type.metrics`. Instead of duplicating the (more capable) type-manager editor, the table is read-only with a pointer: correct names/units/types after registration in Device Type management.
- **Row-level 注册/拒绝 on the pending list** (desktop action column + mobile card buttons) — reject was previously reachable only from inside the approve dialog's footer, the least visible spot on the page.
- **Inline validation** replaces destructive toasts — the fields are in front of you, errors belong under them.
- **The result stays on screen.** Registration success used to evaporate into a 5-second toast (hardcoded English labels, no copy affordance) carrying the one output that matters — the recommended topic. The dialog now switches in place to a result panel: device ID (backend registers under the original id — `system == original` by contract, split rows only if that ever changes), type, and for MQTT-sourced devices the ingestion topic with copy buttons; webhook sources show no topic row (the backend's literal `"webhook"` fallback was pure noise).
- **The "未配置设备连接来源" empty state is removed.** The server always runs its built-in MQTT broker + webhook ingest, so "no source" was unreachable in practice — the old probe only checked MQTT `connected` and misfired whenever the broker port was merely occupied, telling users to configure something that exists. The empty list now shows the honest "devices appear here once they report data" copy.
- **"等待处理" is info-blue, not warning-orange.** Awaiting user approval is a calm todo state, not an alarm; orange stays for states that need attention (offline devices, failures). The row icon tile went neutral so the status badge is the single strong color signal — same principle the mobile card already documented.
- **A latent dialog bug fixed on the way**: `UnifiedFormDialog`'s desktop branch silently dropped the `description` prop (only mobile rendered it), leaving the reject-confirm dialog visually empty — its whole message rode that prop. Desktop now renders it under the title; the reject dialog additionally carries its sentence in the body.

### Add Device Type — the wizard finally becomes a form
- **5-step fullscreen wizard → single-page 2xl dialog.** Basic/Data/Commands/Review/Finish with a sidebar stepper was ceremony for a name-plus-metrics entity; Review duplicated what you just typed and Finish was a celebration page. Now: basic info on top, data definition (mode cards + metric editor + JSON import) as the body, commands collapsed unless the edited type has some, inline validation, and a backend 校验定义 action with an inline result banner.
- **The whole form spoke English inside a Chinese UI** — `Basic Information`, `e.g., Smart Temperature Sensor`, `Auto-generated from Device Type after you finish typing`, `Add category`, `Edit Device Type`… all hardcoded. Everything now rides `types.*` i18n keys (26 new, zh/en), and the four orphaned keys the old code left behind were swept.
- **Categories became a real tag input**: chips + inline field in one bordered container — Enter/comma commits, Backspace on empty removes the last tag, blur commits, placeholder only in the empty state.
- **Edit mode reuses the same form** (the old wrapper hardcoded its English title); `EditDeviceTypeDialog` inherits everything above unchanged.
- **The AI sample generator is removed** — frontend dialog, wiring, API method, i18n tree (~1000 lines) and the backend endpoint (~340 lines). It had been unreachable dead UI since inception (no call site ever set its open state), its AI content was one category-inference call plus heuristics, uplink samples cannot imply commands, and its job is covered twice over: real devices flow through auto-onboard (same engine, real data) and manual definition through the in-dialog JSON import. The `DeviceTypeGenerator` engine itself stays — auto-onboard depends on it.

### Data Explorer — the detail view grows up
- **Fullscreen two-pane detail.** The old view put a value card and a bare table in a fullscreen shell (90% empty canvas) — then this version's content outgrew the interim 2xl dialog, so the shell earns its size now: left pane is current state (value, meta, and for numeric metrics a min/max/avg grid fed by the aggregate API), right pane is history — a ~990px trend chart plus the paged table. Mobile collapses to value-strip-then-history.
- **Numeric history gets a trend chart** (recharts area, dashboard chart theming — muted grid, no axis lines, primary gradient fill). Gated to `integer`/`float` with ≥2 finite points; string/bool/image metrics keep the table (a string history has no curve to draw).
- **Server-side pagination, end to end.** The table used to page through whatever the frontend happened to hold (limit=500 newest, client-side slices) — deeper history was silently unreachable with no hint it existed. `query_range_rev` gains an `offset` (skip-newest, exactly the newest-first pagination semantics), threaded through `query_with_limit`, the `GET /api/telemetry` handler (`offset` query param) and the frontend table fetch; the chart deliberately keeps newest-500 semantics with a "showing the latest N points" hint when truncated.
- **A pagination-enabling bug fixed on the way**: `query_range_rev_impl` always counted the full range (so its `total_count` was exact) but then returned `None` whenever a limit was set — discarding the number the API type already promised. It now always reports the exact count.
- History header shows the server-reported total; page turns fetch their window from the backend (verified: page 3 rendered records the client had never held).

### Shared widget & dialog infrastructure
- **Stale-data badge → corner dot.** "Last value — device offline" was a ~140px pill floating over compact cards' content (and its own `pointer-events-none` had disabled its tooltip since birth). Now an 8px dot: warning for truly offline, muted for connectedIdle — mirroring the 4-state model's calm-blue treatment — with data age and device names in the hover title (locale-aware via `Intl.RelativeTimeFormat`). `staleDevices` now carries per-device state + last-seen instead of bare ids.
- **Empty/error/loading states actually center.** The shared `EmptyState`/`EmptyStateCompact`/`LoadingState` had `justify-center` against their own content height only — no width participation, no flex growth — so flex-row parents left them flush-left and tall parents flush-top. All now carry `flex-1 w-full` (harmless in non-flex parents), one component fix covering 44 usage sites; the dashboard `DefaultStates` pair gains `w-full` to match. Ad-hoc `text-center py-*` blocks were audited and left alone — they behave in normal flow.
- **Tooltips moved to the popover surface.** The shared tooltip wore `bg-primary` (brand color, not a surface — and inverted between themes, which put muted text at wrong contrast in both). Now `bg-popover` + border + shadow: proper floating-surface layering in light and dark, fixing all 8 tooltip usages including the new context card.
- **Onboarding wizard's top step indicator removed** — four stages with connectors duplicated the per-step titles and footer navigation it sat above; the wizard opens straight into content.
- **Agent editor: advanced knobs collapsed, card style unified.** Priority / Max Chain Depth / History Depth sit under an "高级配置" collapsible (defaults suit most agents) so the required path — mode, name, requirements — keeps focus; the execution-mode and schedule cards dropped their heavy `border-2` for the light border used by the device-type dialog's pickers.

### Context management — budget-first, configurable, and losing the right things
- **Budget-first compaction.** The lossy pipeline (old user messages truncated, assistant turns squeezed to one-liners) ran on every conversation regardless of window headroom — a 32K model with a 15K conversation was being compressed for nothing. The agent now measures the (depth-capped) history against the effective window first and passes it through untouched when it fits; the lossy path only runs when it genuinely doesn't.
- **Chat history depth is configurable** (Settings → Preferences → agent defaults, 5–200 turns, default 50) — previously chat had no knob at all while scheduled agents carried their own; the PUT keeps omitted fields at their current values instead of silently resetting.
- **Sacrifice order corrected.** Under pressure the old compressor truncated USER messages to 200 chars in the same pass it summarized assistants — backwards: user intent is the most condensed, least-regenerable content in the window. The gradient is now tool outputs (cleared) → assistant summaries → user text verbatim, with user truncation (now 1000 chars) only as the last resort.
- **First-question preservation is now a short-conversation heuristic** (≤12 messages): pinning the opening message forever served focused agent runs, but in a long multi-task chat it stole budget from the recent context the user actually needs.
- **Focus entities no longer expire by turn count**: `current_device`/`current_location` were cleared after 5 turns un-mentioned, so "它的温度呢" broke after a few side exchanges — they now change only by replacement (a new device coming into focus). Mentioned-entity retention widened 5 → 10 turns.
- **llama-server's "Loading model" 503 is waited out, not failed**: switching to the builtin backend mid-load used to surface a spurious error (the fast retry can't bridge a multi-second model load); both streaming and non-streaming paths now poll /health up to 60s and resend once.

### Chat context visibility
- **"Context 1.2K / 32K" plain text → progress ring + breakdown card.** The composer's context indicator is now a 20px ring (fill tracks usage; muted→warning→error at 70%/90%) with a compact number, and hovering opens a card: total used/window/percent plus a three-way split — system prompt, tool definitions, conversation history — each with a color dot. Units are card-wide (all-K once the window ≥1000; the old per-value threshold mixed "620 / 8.2K" in one line).
- **The breakdown is real, not estimated** (when the backend reports usage): `AgentEvent::End` now carries `system_prompt_tokens`/`tool_tokens` alongside `prompt_tokens`, computed by splitting `estimate_prompt_overhead_tokens` into `estimate_prompt_breakdown` (system prompt measured after build; tools serialized to their actual API JSON shape before measuring). History is the remainder. Usage survives reloads and session switches (persisted per-session in localStorage — the context it measured is unchanged until the next reply). The fallback character estimator now uses the backend's CJK-aware weights (≈1.8 tokens/汉字 vs the old chars/3 that underestimated Chinese ~5x and made the ring look like it RESET on every send), and while streaming the displayed value never dips below the last real measurement. The history row also carries the live message count (`9.5K · 30 msgs`) so accumulation vs compaction is visible at a glance.

### Also
- **The Add Component dialog is now four sources, one per origin.** Components used to mix built-ins, extension widgets, imports and marketplace installs in one category list ("My Components" et al). The left rail now switches Components (pure built-ins with category navigation), Extensions (auto-grouped by the PROVIDING extension — registry truth, not the inconsistently-declared manifest category), Marketplace (browse/install/refresh; installed cards flip in place to add-to-dashboard + uninstall) and Custom (manual imports, with add/update/uninstall). Import lives on the Custom toolbar: ZIP upload — now with drag & drop and keyboard access — or the new server-path mode.
- **Components can be installed from a path already on the server** (`POST /api/frontend-components/from-path`): edge boxes often receive packages via scp/USB, and a phone browser can't pick a file that lives on the box. Mirrors the extensions API's `file_path` pattern — confined to the data directory, `.zip` only, 10 MB cap (checked before reading; zip extraction bounds decompressed sizes) — and the manual-upload and path handlers share one install pipeline.
- **SPA blank-page fix** (staged at the start of this cycle): the dedicated `/assets/*path` route is gone — axum's `Path<String>` extracts only the wildcard segment, so `/assets/index.js` resolved to `index.js` without the `assets/` prefix and every hashed asset 404'd into the SPA fallback. The single catch-all serves both correctly.
- **Extension components with any manifest category no longer vanish from Add Component.** `groupComponentsByCategory` only returned groups matching the built-in category order, so extension widgets declaring e.g. `category: "other"` (or omitting it) silently disappeared. Arbitrary categories are tolerated end-to-end and never split the picker — the Extensions source groups by providing extension instead.
- **Extension reload no longer wipes dashboard widgets.** The real deletion path was the frontend: `useExtensionLifecycle` listened for the backend's `unregistered` lifecycle event and removed every widget referencing the extension from the current dashboard, then persisted the deletion — so a reload/crash-reregister (7+ times a day for one user) kept clearing their panels. Widgets are now decoupled from the extension runtime, matching what the backend already does ("warn and persist"): unregistering only drops the component templates, existing widgets show a "component unavailable" placeholder (i18n, with the widget type shown), and re-registering auto-renders them again. The never-called `removeComponentsByExtension` store action is deleted with it.
- **Pre-release audit repairs (3-way review, 6 P1 / 9 P2).** The headline: the configurable chat history depth only ran on the non-streaming path — server SSE/WS chat (i.e. every real conversation) never applied it; the cap now runs on all three chat paths. Older user messages survive context compaction verbatim instead of being squeezed to 200 chars even when the window had room. Also fixed: Data Explorer trend-chart X axis rendering 1970 dates, a Pending Devices suggestion race that could register a device under another draft's suggested type, Push Target error/port edge cases, orphaned per-session token-usage keys, uncancelled in-flight fetches, and 22 dead i18n keys — plus the first test coverage for the pagination primitive (page contents, boundary offsets, exact totals).

## [0.9.21] - 2026-08-29 — security hardening, backups, observability, in-app server upgrade, agent CLI surfaces

### Server self-upgrade — the About page can upgrade a server deployment
- **Browser deployments finally have an upgrade button.** The check-for-updates entry in Settings → About was Tauri-only (double-gated on `isTauriEnv()` + `__TAURI_INTERNALS__`) — a browser session against `neomind serve` showed a version number and nothing else, and upgrading meant SSH + `neomind upgrade`. Non-Tauri access now checks the server's release state (`GET /api/system/upgrade/check`, admin-only): current → target with release notes, then `POST /api/system/upgrade` drives the whole thing with live progress (`SystemUpgradeProgress` WS events plus a 2s status poll — the poll is the only channel during the restart window, when the WS is down); once the server answers again on the new version the page reloads itself (index.html is no-cache, so the reload lands the new frontend too). Docker installs show a `docker compose pull && up -d` hint instead of a button; the existing 24h auto-check now also runs in browser mode and drives the About badge. Endpoints sit in the JWT-gated `admin_routes` group (same class as `/api/settings/backup` — API keys cannot trigger an upgrade).
- **Two-phase apply across the privilege boundary.** The API runs as the sandboxed `neomind` user (`ProtectSystem=full` + `NoNewPrivileges=true`): it can neither write `/usr/local/bin` nor sudo (NoNewPrivileges keeps any child permanently non-root inside the unit — a sudoers rule would silently never work). So the API only STAGES: it streams the release into `data/upgrade/v<ver>/` (2GB cap, downloaded binary `--version`-verified before anything is touched) and writes `apply.trigger`. A new root `neomind-upgrade-apply.path` unit watches that file with inotify — no sudoers, no polkit, nothing relaxed in the main unit's sandbox — and starts `neomind-upgrade-apply.service`, which runs `neomind upgrade --apply-staged --yes` as root: back up `.bak` → `install -m 755` atomic swap → web-dir stage-swap → `systemctl restart neomind`. `scripts/install.sh` writes and enables both helper units; existing installs need ONE re-run of install.sh to gain the feature (the check endpoint detects the missing helper and says exactly that).
- **One implementation, three callers.** The release/semver/download/apply primitives moved out of the CLI into `neomind-api/src/upgrade/` (the CLI depends on the API; hosting them there avoids a dependency cycle), shared by `neomind upgrade` (interactive), `--apply-staged` (the root helper) and the API's staging task. Two latent CLI bugs fixed in the move: the web-dir swap ignored `NEOMIND_WEB_DIR` (hardcoded `/var/www/neomind`), and it chowned the swapped dir to `neomind:neomind` unconditionally (install.sh prefers www-data — nginx reads broke on www-data-owned installs).
- **A top-right quick entry appears while an update is available.** The update state used to be reachable only from Settings → About; now the floating cluster (theme/language/alerts) gains a pulsing update icon driven by the same updateInfo slice the 24h auto-check populates — one click from ANY page opens the environment's dialog (desktop OTA in Tauri, the server self-upgrade dialog in a browser). The server dialog moved from AboutTab to a global mount behind a shared store flag so the indicator and the About page open the same instance.
- **Verified end-to-end on real hardware** (Jetson/arm64, Ubuntu 22.04, systemd 249, real GitHub artifacts): deployed the 0.9.21 build, `POST /api/system/upgrade {"version":"0.9.20"}` staged + verified + triggered + applied + swapped binaries and web dir + restarted — service healthy on the new version in ~10s wall clock, `.bak` rollback copies and the printed rollback command in place, staging dir cleaned. The test also caught (and this entry ships the fix for) the helper units initially resolving a data dir one level off the main unit's: the main service sets NO `NEOMIND_DATA_DIR`, so its store tree is `${DATA_DIR}/data` via cwd-relative resolution — the helper units must resolve the same way (WorkingDirectory only, no env override) and watch `${DATA_DIR}/data/upgrade/apply.trigger`, or the API stages under a tree nobody watches.

### Wrap-up
- **Zip-bomb caps are now one per-INSTALL budget** instead of one per extraction phase: the manifest, binary, bundled-library sweep and each directory (frontend/models/assets/config) each carried their own 500MB budget, so a crafted package could legally extract ~2.7GB; the cumulative budget (500MB / 10k files across the whole install) is charged by every phase (round-4 review: "narrowed but not capped").
- **Logout invalidates in-flight dashboard syncs**: both the store slice and the persistence layer carry an epoch bumped on clear; a sync that was mid-await when the user logged out used to complete afterwards and re-persist the previous account's dashboard into localStorage, which the next account's local-only merge would adopt.
- **Round-4 adversarial review fixes** (the round-3 fixes got their own review): the startup .nep cache scan now passes the extensions ROOT (it still passed `packages/`, so top-level .nep files remained invisible to the boot trigger — round 2's fix was half-applied); a failed Ping send cancels its own in-flight entry (a leaked entry pinned `pending_count ≥ 1` forever, permanently blinding hang detection for that extension); `flushSync` clears the pending-edits guard only after the flush resolves (the debounce path's in-flight window fix had an identical unguarded sibling here); a failed debounced sync releases the guard after 30s instead of pinning it for the session (localStorage quota failures on embedded devices would otherwise block server refreshes forever); one unused import that broke the committed tree's clippy (found by verifying HEAD in a clean worktree — round 2/3 each briefly shipped non-compiling trees via dangling `paths` references, closed by 21425d43).
- **TCP_NODELAY on the listener** (from 5539c785): accepted connections inherit it — per-message WebSocket writes on the video-push path no longer interlock with delayed ACKs (~40-200ms stall per message on a fast link).
- **TLS front proxy** (`NEOMIND_TLS_PORT/CERT/KEY`, from 5539c785): a rustls front forwarding to the loopback listener, for secure-context deployments. Known limitations in this release: the upstream target assumes the default 0.0.0.0 bind (loopback forward), and proxied clients share the 127.0.0.1 rate-limit/throttle buckets — run it behind a real reverse proxy if you need per-client limits.
- **jemalloc is now a cargo feature** (from 5539c785): default on for server builds, disable with `--no-default-features` as a cross-compile escape hatch.
- **Full post-0.9.20 review round 3 fixes**: the API-key reload-on-miss now also lives on `validate_key_info` — the entry point the main auth middleware actually uses (the original fix landed on the wrong function, so keys created after boot still 401'd on most routes until restart); GGUF array parsing caps nesting depth at 16 (a crafted header could drive unbounded recursion → stack overflow → SIGSEGV kills the whole process via upload-model); the model-download loop has a 60s per-chunk stall timeout (a wedged connection used to park the stream forever, holding the single-flight lock and defeating cancel); the upload temp sweep only deletes files older than 24h instead of every file (it unlinked concurrent uploads' temp copies); frontend: the extension grid counts/filters Crashed under error-class instead of dropping it from both tabs, the details-dialog badge turns destructive for Crashed, `crashed`/`crashedTooltip` gained zh/en strings, and the dangling `importLocalBadge` reference was removed; dashboard persistence: the unsynced-edits guard now holds for the whole in-flight sync (pending was cleared before sending — the exact window the guard existed to close) and logout cancels the pending debounced sync (it could re-persist the previous account's dashboard into the next account via the local-only merge).
- **Pre-release review fixes** (all found by the pre-release audit of this very iteration):
  - the liveness probe skipped counting failures while commands are in flight — a busy runner (single-task message pump, sync FFI command) legitimately can't answer Ping for the command's full duration (300s budget), and the probe used to kill healthy extensions mid-command, feeding a false crash → restart → circuit-break → alert chain;
  - the bundled-library extraction loop got the same zip-bomb caps (count/total) as the other two extraction paths — it had slipped the caps during the unification, leaving a disk-fill path via the 512MB upload endpoint;
  - backup creation is now process-serialized (scheduler + manual trigger) with millisecond-granularity ids, and a failure during the finalize phase (manifest write/rename) cleans the tmp dir — a manifest-less tmp leak was invisible to prune and sat forever;
  - the extension card no longer shows "Crashed" for a RUNNING extension that merely has crash history;
  - the .nep cache sync scans BOTH `extensions/` and `extensions/packages/` (the startup task and the manual trigger each saw only one of the two locations);
  - the backup scheduler and the manual trigger read their schedule config from the SAME data directory they back up (a hardcoded `data/settings.redb` split the two when `NEOMIND_DATA_DIR` pointed elsewhere);
  - marketplace detail/readme/install validate the extension id before building URLs (the raw id was interpolated into a path — `../..` turned the marketplace client into a limited arbitrary-GET against the market host);
  - `POST /api/extensions` now persists the RESOLVED canonical path, not the raw request value, so `load_from_storage`'s verbatim replay can't resurrect an outside-data-dir path on every boot (the load-side confinement check itself rides the in-flight path-unification work).
- **`neomind user set-role` (offline).**
- **`neomind user set-role` (offline).** Recovers installations whose "admin" account was created through the old always-User self-registration (username ≠ role): promote/demote admin|user|viewer with shell access, e.g. `neomind user set-role admin admin`.
- **The extension marketplace source is switchable.** It was hardcoded to `raw.githubusercontent.com` with NO override — unreachable from CN networks, while the component market and LLM catalog both had env overrides. Settings → Preferences (admin) now has an Extension Marketplace source field; precedence is saved value > `NEOMIND_EXTENSION_MARKET_URL` env > default, effective on the next marketplace request (no restart). The field warns that after switching, package integrity verifies against the mirror's artifacts.
- **Crash alerts reach the user.** A circuit-broken extension (restart attempts exhausted) now sends a system message through the notification channels instead of only logging — previously a repeatedly-crashing extension just quietly stopped working.
- **The Crashed state is visible in the UI.** Extension cards show an error-tinted "Crashed" chip with the crash reason and consecutive count on hover.
- **The serve startup tests run in CI.** A test-only `NEOMIND_EXIT_AFTER_READY_MS` lets `neomind serve` exit gracefully after startup, so the three spawn-a-real-server tests assert a full boot (bind → stores → services → ready → clean exit) instead of "alive after 500ms", run with per-test temp data dirs, and no longer need the CI skip.

### Extension system — hang detection and honest crash state
- **Hung extensions are now detected.** A deadlock without exit never closes stdout, so the death monitor saw nothing and every subsequent command just burned its full timeout (produce_metrics didn't even kill). Each process now runs a liveness probe (Ping every 30s, 5s timeout, configurable: `health_check_*` on `IsolatedExtensionConfig`); after repeated failures the process is killed through the same path a command timeout takes, handing it to the existing crash/restart machinery. Wiring this up exposed a real protocol bug: **`Pong` carried no `request_id`**, so the host's receiver thread classified it as unroutable and silently dropped it — Ping/Pong now carry one like every other request/response.
- **The API can now say "Crashed" instead of "Stopped".** Crash-loop counters (consecutive count + reason: exit status / signal / IPC failure / hang) flow from the process through the runtime info to the extension DTO (`consecutive_crashes`, `last_crash_reason`); a stopped extension with crash history reports state `Crashed`, so the UI can finally distinguish "stopped on purpose" from "died". Counters survive same-path reloads and are snapshotted into the info cache on death, before the restart decision reads them.

### Extension system — per-call fixed costs removed
- **The SDK no longer builds a fresh multi-thread tokio Runtime for every FFI call.** Extension commands run on FFI threads with no tokio context, and each `execute_command`/`produce_metrics` used to construct AND tear down a full CPU-count worker runtime — milliseconds of setup per call, the single biggest fixed tax on extension invocations. One 2-worker runtime is now cached per process.
- **Binary IPC payloads travel as base64 instead of decimal number arrays.** `StreamDataChunk`/`StreamChunkResult`/`ChunkResult`/`PushOutput` carried `Vec<u8>` fields that serde_json encoded as `[104,116,116,112,…]` — ~4× wire size and an order of magnitude slower parsing, on the path that carries video frames (the push pipeline additionally transcoded base64→bytes→numbers). The existing `base64_vec` helper (which still deserializes the legacy number-array form) is now applied to all five fields. Host and runner ship in the same package, so the wire change is release-coupled on both ends by construction.

### Extension system — security hardening (from the design review)
- **The async package-extraction path now has the same zip-bomb/symlink defenses as the sync path.** `ExtensionPackage::install()` (used by `/api/extensions/upload`) had NO size/count caps while the sync installer did — same crate, two extract implementations, asymmetric defenses. Caps are now one shared set of constants, and both paths explicitly reject symlink entries.
- **`file_path` request fields are confined to the data directory.** register/upload/validate used to accept any host path, making them a read-and-try-load primitive over arbitrary files for anyone holding credentials. Paths now resolve against (and must stay inside) the data dir, after canonicalization.
- **`POST /api/extensions/sync` actually installs.** It reported `installed: N, upgraded: M` while doing nothing — `process_nep_file` classified packages and returned without touching the disk. It now installs (on the blocking pool — the async installer holds a non-Send `ZipFile` across awaits) and registers results with the runtime, carrying user config forward like the marketplace path. The scan dir is the data-dir extensions folder (it used to be a CWD-relative `extensions/` that had nothing to do with the data dir).
- **Update checks use semver and only flag upgrades.** The string `!=` compared versions, so downgrades and build-suffix drift showed as "update available"; combined with extensions hardcoding `"2.0.0"` (weather/yolo), some entries showed a permanent false update.
- **Package sha256 verification is now actually reachable.** The marketplace index carries no sha256, so the existing fail-closed verify branch never fired. The installer now falls back to the release-level `checksums.txt` (uploaded alongside the .nep assets starting with the next Extensions release), warns loudly when no integrity data exists, and `NEOMIND_STRICT_PACKAGE_SHA256=1` refuses unverified packages outright.
- **The runner's resource-limit flags are wired** (`IsolatedExtensionConfig::rlimit_memory_mb`), though OFF by default: RLIMIT_AS caps *virtual* address space and CUDA/ONNX runtimes reserve multi-GB VA at init, so a naive cap kills exactly the heavy extensions it should protect. RSS polling remains the default enforcement.

### Security
- **Self-registration is closed by default.** `POST /api/auth/register` was a public, unconditionally-open account-creation endpoint on a server that binds 0.0.0.0 — any LAN client could mint a `UserRole::User` account. It now returns 403 unless an admin opens it via `PUT /api/settings/registration` (`GET` reads it; both admin-only, persisted in users.redb so the choice survives restarts). Nothing user-facing regresses: the first admin comes from the setup wizard and additional users from the admin-only `POST /api/users` (the web UI has no register form — the endpoint had no honest product caller). The Playwright e2e fixture now bootstraps its test account through the setup wizard instead of self-registering.
- **LLM provider API keys are sealed at rest.** `LlmSettings.api_key` and `LlmBackendInstance.api_key` were stored as plaintext JSON in `settings.redb` while the platform's own API keys already went through AES-256-GCM — the asymmetry meant a copied data dir leaked every cloud key. Both stores now seal the key field with the shared `CryptoService` (same `data/encryption_key` the auth store uses; `NEOMIND_ENCRYPTION_KEY` still wins). Legacy plaintext rows load unchanged and get sealed on their next save, so upgrades are transparent. Config-change history records the sealed form too — it duplicated the plaintext key on every tracked save. Exports stay plaintext on purpose (users need their keys to migrate).
- `CryptoService` moved from neomind-api to `neomind_core::crypto` (api re-exports it, so `crate::crypto::…` paths still work) so the storage layer can share one key instead of growing a second crypto implementation.

### Data safety — backups
- **The data directory can finally be backed up.** An edge box that loses power or corrupts a redb file previously lost everything — no backup mechanism existed anywhere. `neomind_storage::backup` copies every `*.redb` plus the two secret files (`encryption_key` — without it the sealed LLM keys in the backup are undecryptable — and `.jwt_secret`) into `data/backups/backup-<ts>/` (0700; secrets stay 0600), verifies each copied database opens (redb's crash-safe format means an online copy is equivalent to a post-power-cut file, and open-time recovery is exactly the check that matters), writes a `manifest.json`, and only then renames the `…​.tmp` dir into place — a crashed backup never masquerades as a restorable one. A verification failure discards the whole backup.
- **Two triggers**: `POST /api/settings/backup` (admin, immediate, returns the manifest + how many old backups were pruned) and `GET /api/settings/backups` (admin, newest first). A scheduler runs the same path on the configured interval (first interval after boot skipped so a fresh start doesn't copy databases while services warm up).
- **The schedule is runtime-configurable in Settings → Preferences** (`GET/PUT /api/settings/backup-config`): enable/disable, interval (6h–7d), retention count — the scheduler re-reads the config every minute so edits apply without a restart. Env vars (`NEOMIND_BACKUP_INTERVAL_SECS=0` disables, `NEOMIND_BACKUP_KEEP`) only seed the default until something is saved in the UI. The section also shows the last backup (time + size) and an admin-only "back up now" button.
- Restoring is deliberately manual (stop server → copy files back → start): an automated restore-on-boot path could silently roll the platform back to stale data, which is worse than a documented procedure.

### Observability — `/api/metrics`
- **Prometheus text metrics endpoint** (public, like the health checks — counters only, nothing per-user/device): `neomind_http_requests_total` / `_responses_4xx_total` / `_responses_5xx_total` (global middleware counts every route), `neomind_uptime_seconds`, `neomind_build_info`. Edge-box triage previously meant grepping logs; a scraper alert on the 5xx rate beats that.
- **EventBus silent event loss is finally measurable.** The bus now keeps a process-wide sum of every event dropped by any lagging subscriber (`neomind_eventbus_dropped_total`, plus `neomind_eventbus_subscribers`); receivers share the counter so drops are counted without holding bus handles. The lagged warn-log has literally said "surface this, don't let the system fail quietly" since it was written — now it is surfaced. Non-zero and growing = a rules/telemetry/automation subscriber is missing events and deserves investigation.

### Storage — rollback guard (deliberately NOT a migration framework)
- **Every storage database is now version-stamped.** The real corruption risk on edge boxes isn't old data meeting new code (serde defaults handle additive changes fine) — it's the reverse: a **rolled-back install opening newer data**. Unknown fields are silently dropped and new fields default-filled, so the first save-back would permanently destroy newer-format rows with no error anywhere. Each store's `open()` now stamps its database with the row-format version and refuses to open one stamped by a newer build, with an explicit "upgrade instead of rolling back" error.
- This is ~100 lines, not a framework: `CURRENT_SCHEMA_VERSION` bumps only for changes older code cannot safely read; one-shot migrations hang off the version hook when such a change ever lands (none have yet). The device registry's pre-existing "tables missing → delete and recreate the database" path now sits behind the guard too — a newer-build database can no longer be silently deleted by an older binary. Engine swaps (the one-time sled→redb) remain out of scope by design: they need per-store export/import code, not version bookkeeping.

### CI — the regression net finally catches Rust
- **ci.yml now runs the full workspace test suite** (`cargo test --workspace --locked`): previously CI executed exactly two targeted test jobs while 3000+ tests ran only on whatever dev machine happened to remember. The three `serve` spawn tests are skipped in CI (`--skip commands::serve_test`) — they need ports 9375/1883 free and a clean data dir, and real-server startup is already smoke-gated in build.yml and docker.yml.
- **clippy is a hard gate** (`--workspace --all-targets -- -D warnings`) and **rustfmt is checked**. Getting there from a standing start surfaced ~60 findings across 8 crates (the first clippy run had ever aborted early on a deny-by-default lint, hiding most of them): needless returns behind `spawn_blocking`, `let-else` → `?`, field-reassign-with-default in test builders, redundant closures/field names, two type-complexity aliases, a `large_enum_variant` boxed, a dead `&& false` left over from the asset-path traversal fix, a vacuous `len() > 0 || is_empty()` assertion, and ~16 files reformatted. The few intentional patterns (test-serialization guards held across awaits, const-boundary guards) carry explicit `#[allow]`s with reasons.

### Eval-driven CLI ergonomics pass (fixes the top small-model failure mode)
- **What the eval showed** (Qwen3.5-4B zh, 30-case regression, 2026-09-01 run `qwen35-4b-zh-cmd-20260831`): cmd_ok 81%, and of the failures not one was an unparseable command string — the dominant friction was *first-shot flag hallucination* (`channel-create --url` where the real surface is `--type/--config`), JSON-blob quoting inside `--body`/`--config`, and models reverse-engineering the surface at runtime via `--help | head` pipes. The model even invented a flat flag syntax for `rule create` (`--trigger-device/--operator/--threshold`) that didn't exist — this release ships that syntax.
- **`--param key=value` repeatable flag** on `device control` and `message channel-create` (new `kv.rs`: first `=` splits so values may contain `=`; conservative type inference — `true/false`→bool, numbers only when they round-trip without leading zeros so `007` stays a string; JSON form still accepted, `--param` entries merge over it). The channel-create schema-validation error now suggests `--param <field>=<value>` directly, so a wrong first shot self-corrects in one retry instead of blind flag roulette.
- **`rule create` flag fast path** for single-metric threshold rules — the shape both deploy eval cases actually needed: `--name --trigger-device --metric --operator --threshold --notify [--severity] [--cooldown]` (plus `--source extension:<id>:<metric>` / `transform:<id>:<field>` for non-device metrics). Operator aliases (`>`, `gte`, …) map to the canonical six; `--cooldown` defaults to 300000 so notify rules can't ship without storm protection; complex rules (range/logical/multi-action) still go through `--body`, mutually exclusive at the clap layer.
- **`rule update` accepts `--id <ID>`** alongside the positional form (exactly one; clap-enforced). Eval traces showed models coming off a `rule create` response habitually write `rule update --id <uuid> --body ...` and burn a round-trip on the clap error before self-correcting — now the first shot parses. The same tolerance can be extended to other update-by-ID commands when traces justify it.
- **Skill docs re-lead with the flag forms** (device-onboarding, message-management, rule-management): models copy the first example they see, so `--param k=v` and the rule fast path now come first, JSON demoted to "complex cases". Drift manifest unchanged (it validates domain/action shape only).
- **Repair-path instrumentation** (two tracing lines): clap parse failures log argv at `neomind::cli_dispatch` (WARN), and the agent-side structured-call→command-string rewrite logs at `neomind::agent::mapper` (DEBUG) — per-command hit rates for these two lines are the "first-shot flag error rate" going forward.
- **Validation** (Qwen3.5-4B @ Ollama): the 3-case surface micro-eval passes 3/3 HARD; traces show the designed converge-in-one-retry loop (`--url` guess → clap error → `--param url=...` success). On the full building deploy case, the model converged to six consecutive correct fast-path `rule create` calls (all `success:true`, rule_count 6/5) plus a `--param` channel-create — the case still HARD_FAILs only because the model omits the `device control` step entirely (multi-step planning, not flag friction). Two follow-up surface findings from the same traces: `rule update`'s `--id` temptation (fixed above), and flat-flag guesses on `device control` (`--valve-open true`) that self-correct via `--param` but could be pre-empted.
- **Eval case library reorg verified + regression gate extended to 33 cases**: the bilingual suite is perfectly synced post-reorg (160 ids × en/zh after this change, zero dupes/parse failures, `validate-all` 320 cases 0 failed, skill-cli drift green). Three new `surface-micro` cases (micro-rule-create / micro-channel-create / micro-device-control, en+zh) isolate single-command surface accuracy from multi-step planning noise and join the regression set; cases absent from the committed baseline run without affecting the gate verdict until `--update-baseline`. Full 33-case gate ran clean end-to-end (4 improvements / 3 flagged, all three flagged cases re-verified PASS on rerun — single-round noise floor, consistent with the gate's own ~7pp guidance to use `--rounds 2`).
- Also: `install_budget_tests` in neomind-core gained the missing `#[cfg(test)]` gate (its `use super::*` was warning-clean only in the test target, breaking the clippy hard gate for everyone downstream).

### Release-blocker repairs (found by the first green-CI push since 2026-08-29)
- **wasmtime 36.0.13 → 36.0.14** in the lock: fixes RUSTSEC-2026-0269 (filesystem sandbox escape via trailing slashes, high severity 8.8) that started failing cargo-audit the day the advisory published. The lock had also drifted from committed manifests (sdk 0.6.6 vs lock 0.6.5), making every `--locked` invocation on the committed tree fail before running a single test.
- **rustfmt debt repaid**: ~35 sites in the upgrade/self-update/testkit files that landed after the last green fmt run; formatted with the repo-pinned toolchain (a Homebrew toolchain shadows rustup on PATH here and formats differently — use `~/.cargo/bin/cargo +1.92.0` for local gates).
- **linux-only clippy fix**: two `&mut *process_guard` explicit derefs in the extension kill paths trip `explicit_auto_deref` only on the linux build (cfg-dependent code), invisible to every macOS check since the hang-detection commit.
- **Docs sweep**: extension-ID examples drop the `-v2` suffix across skill guide, SDK readmes, verification script, DESIGN_SPEC.

## [0.9.20] - 2026-08-26 — agent capability, open model catalog, Jetson

### Agent execution core — the version's reliability spine
- **Error-aware dedup**: the cross-round dedup set now records only SUCCESSFUL executions. Signatures were inserted before execution, so a transient tool failure (MQTT timeout, extension hiccup) made the model's retry a "duplicate", ending the loop via AllDuplicate with the error in hand. Failed calls can retry — and a failed signature that keeps failing (budget: 3 consecutive failures) is blacklisted so the loop brakes instead of burning all 30 rounds. (StuckDetector removed: its five OpenHands-style patterns were mathematically unreachable behind that same dedup — docs described a brake that never fired; the dedup IS the brake.)
- **Context-overflow self-heal**: overflow is permanent per `is_permanent()`, but on local backends a window smaller than the registry default meant EVERY round overflows. One hard-compaction retry (halved effective window) turns "small-model execution inevitably fails" into "completes".
- **Remaining-round countdown**: within the last 3 rounds a `[System]` note tells the model how much runway is left, so it wraps up instead of starting a chain the cap will cut off.
- **Cancelled exits the loop**: the tool-concurrency semaphore closing only broke the batch loop; now the whole round loop stops and Phase 2 summary is skipped (no LLM calls during shutdown).
- **Event-trigger retry un-deadened**: `execute_with_retry` treated `Ok(Failed-record)` as success — execute_agent reports LLM/tool failures as Ok records, so the 5s inline retry and the cooldown-clear never fired. Failed status now retries, then errors so the cooldown clears.
- **Honest success metrics**: tool results returning `Ok{success:false}` counted as success (success_rate pinned to 1.0); the journal now reflects real outcomes — the learning signal agents train on.
- **Sampling config wired**: the scheduled-agent loop hardcoded temperature 0.7 and ignored `/api/settings/agent`; the setting now feeds both chat and scheduled paths.
- **A bad schedule could silently kill the whole scheduler** (found by the agent-module design review): the frontend's "on-demand" option encodes manual-only as `interval_seconds: 0`, but that value made the agent due on the very next tick and then hit a **division by zero** in `update_next_execution` — a panic inside the unguarded scheduler loop that stopped EVERY agent on the platform (process alive, no restart, one panic line in the logs). And creating an on-demand agent 400'd anyway (create rejected 0 while the update path and the read path both honored it). Three-layer fix: `0` is now a first-class "manual-only" value (schedules to a never-due time, create accepts it — the UI option works again), the reschedule math guards against 0 defensively for legacy rows, and the tick's reservation phase runs in its own spawned task so any future panic there is logged and skipped instead of unwinding the loop.

### Cross-session memory actually works
Chat had NO automatic memory write — only what the model chose to write via the memory tool, which small models almost never do, so USER.md/KNOWLEDGE.md stayed empty. After a completed chat turn, a thinking-disabled LLM call extracts durable `[user]`/`[knowledge]` facts, merges them deduped + budget-capped, and invalidates the frozen snapshot so the next turn sees them. Verified live on an Orin-class board: LFM's integral thinking consumes ~5700 chars of reasoning, so the extraction budget is 2000 tokens (300/800 ended empty), and the parser tolerates the model's tag-separator variants (`[user]:` vs `[user] fact`). The scheduled-agent journal injection is now failure-prioritized (failed runs surfaced first, recency preserved within each group) with the retained window grown 10→20.

### Rules become observable — and correct on strings
- **`RuleEvaluated`/`RuleTriggered`/`RuleExecuted` now actually publish** on the EventBus (they existed in the event enum with zero producers — the frontend and extension subscriptions had to poll the history API).
- **String rules substitute `{value}`**: extract_trigger_value only surfaced numbers, so a contains/regex rule on a Text field rendered the literal placeholder in its alert.
- **Cross-source AND no longer flaps**: the value cache's 5s TTL made a slow source's value vanish between updates → the AND went false → for_duration kept resetting. Values are now the last-known truth until replaced (cache capped at 4096 entries with oldest-eviction); staleness is the job of `__last_seen_age_secs`, not time-based eviction.
- **`neomind data sources list`**: the authoritative source inventory (devices ∪ extensions ∪ transforms) for rule/dashboard/push bindings — the agent had to guess DataSourceId strings.

### Open model catalog — three channels
- **Local import** (`POST /api/builtin-llm/import-local` + a wizard card): bring any GGUF. Magic + zero-tensor validation, header-parsed name/ctx/quant, SHA256-pinned manifest, and it participates in the single-model switch exactly like a curated model. Failure-safe by construction: a same-id re-import back the existing dir aside and restores it; a failed spawn rolls back the import, RESTARTS the previous model's server, and reports an error; a slug colliding with a curated builtin id is rejected upfront. Context is capped at 128K (a header claiming 1M would OOM the KV allocation).
- **Remote catalog** (edit the JSON, clients pick it up): the picker serves `models/catalog.json` from camthink-ai/NeoMind-Runtimes; a new model ships as a catalog edit, no product release. Graceful degradation is the contract: offline/timeout/parse error falls back to the compiled-in curated three (+ any local imports) — never an empty list. 3s timeout, 1h TTL cache, `NEOMIND_CATALOG_URL` override for mirrors.
- **Custom-backend context window**: `max_context` on LLM create/update (merged into capabilities, user value wins over name detection) + a Cloud AI dialog field — an RKLLM3-class backend running `-c 16384` no longer receives 128K-budgeted prompts.
- **Diagnosable empty-response errors**: "Sorry, the model could not produce a response" now carries the reason (the LLM error string, or an explicit empty-content hint naming likely causes) instead of a bare "Please retry".

### Jetson runtime — self-bootstrapping CUDA
Jetson hosts (Orin, sm_87) auto-detect via `/etc/nv_tegra-release` and fetch OUR gcc-11 CUDA runtime from camthink-ai/NeoMind-Runtimes (SHA-256-pinned — executable downloads get no slack; exec-checked at download and again before trusting a PATH-found binary that the official ubuntu-arm64 build shadows). Verified end-to-end on a real Orin Nano 8GB: the official llama.cpp arm64 build requires gcc-13 libstdc++ which JetPack 6 (gcc-11) lacks — our build fills exactly that gap.

### The AI-facing CLI tells the truth (recovery edition)
- **recovery_hint taught wrong syntax in five places** (device create `--type` vs `--device-type`, control `--command` flag vs positional, agent `--action` vs positional, transform `value` vs `input`, dashboard steering into the full-array replace) — the failure-recovery hint is what the model sees right after a failed command, so wrong syntax steered the retry into a second failure.
- **Piped commands route to the real shell**: `neomind x | grep y` was intercepted in-process with `|` passed to clap as a literal argument → guaranteed "unexpected argument". The tokenizer now bails on shell constructs outside quotes.
- **Receipts teach the next step**: agent create (paused — activate with…), connector create (test with…), transform create (check executions) — multi-step truncation was a top eval failure class.
- **`neomind config export|import|validate`** wired (the handlers existed as dead code) and **`message delete`** added — the undo command previously pointed at a subcommand that didn't parse.

### Skills: builtin is actually read-only, BM25 ranks the real path
- "Builtin skills are read-only" was documented but not enforced — PUT/DELETE persisted a shadow file that permanently masked the builtin content across upgrades. Both the API handlers and the LLM skill tool now return teaching errors for builtin ids; the `origin` field (hardcoded "user" in every response, so `?origin=builtin` filters were dead) is serialized from metadata.
- **BM25 ranks the production skill tool search** (it only served the debug endpoint): IDF-weighted lexical ranking rides the flat signals with a two-tier gate — ranking lift for already-positive candidates, strong rare-term rescue (≥2.5 raw) for zero-flat queries, garbage queries still find nothing. Regression test on the real 15-skill corpus locks both properties.

### Notification channels survive restarts + six silent failures
- **telegram/wecom/dingtalk/slack/feishu channels died on every server restart** (`load_persisted_channels` only had factory branches for webhook/email) — rule alerts silently stopped until each channel was manually recreated.
- Cleanup batch: agent `--resources`/`--metrics`/`--commands` malformed JSON now errors instead of silently dropping the binding; `device create --adapter-type` defaults to the documented `mqtt`; the dashboard full-replace path runs the same known-type gate as add-components; IM bridge re-registration stops the superseded bridge instead of leaving twin polling loops; market extension upgrades carry the user's config forward (and push it to the running process); `init_llm` prefers the DB's active instance over a stale config.toml (a leftover TOML resurrected a dead backend over the user's activated builtin).

### Four one-liners that were each silent failures
share-proxy hardcoded port 127.0.0.1:9375 (non-default-port installs served broken shared dashboards — now resolves the real bind port); deleting ANY dashboard cleared the global default pointer (only the deleted one should); updating a channel wiped its routing filter (register persisted `ChannelFilter::default()` over the user's); `selectedSkills: []` couldn't clear pinned skills (the guard treated "explicitly emptied" as "not provided").

### Security hygiene
- **Deleting a user or changing a password now revokes that user's sessions immediately** — both the in-memory whitelist and every persisted row in `sessions.redb`. Previously a JWT minted before the change kept working for up to `session_duration` (7 days): a leaked token survived a password rotation, and a deleted user's token kept authenticating. Logout-level revocation existed; user-level did not.
- **The public auth endpoints are brute-force throttled.** The global HTTP limiter sits at flood scale (thousands of req/min) — no defense against password guessing. Login now counts only *credential* failures (5 per 15 min, keyed per username AND per client IP — either over the cap blocks, so distributed guessing at one account and one host spraying many accounts are both stopped; a successful login clears the counters, so mistyping a few times never locks an honest user out). Register and first-run setup count every attempt per IP (10 per 15 min). 429 + `Retry-After` on block. The client IP honors `X-Forwarded-For`/`X-Real-IP` (production sits behind nginx); a direct-connection attacker forging those headers defeats only the IP key — the per-username key is the load-bearing half.
- **API key `permissions` documented as informational** — the field was accepted, stored, and echoed but never enforced (every key authenticates as a full administrator). The API docs now say so explicitly at every surface that mentions it, so nobody scopes a key down and assumes it limits anything.
- **Remote-instance API keys are no longer handed back by the API.** The instance list previously returned every instance's full key XOR-"encrypted" with a cipher hardcoded in the open-source repo — anyone who could list instances recovered every credential. The backend now returns only the masked key; the frontend keeps its own copy in a per-browser key store from the moment the user entered it (existing setups migrate transparently from the old cache on first read), so instance switching works exactly as before.
- **Two pre-existing security holes closed in the share/asset chain** (found by the cross-domain review): (1) the share proxy could be traversed with dot-segments — `/share/{token}/proxy/devices/../../auth/keys` passed the first-segment allowlist and the loopback forwarder normalized the path away, giving an anonymous share viewer ANY authenticated route via the internal-proxy header; dot-segments are rejected outright now. (2) The extension asset server joined an attacker-controlled path onto the extension dir — an absolute path (`/etc/passwd`) REPLACED the base with no `..` needed, an arbitrary-file read also reachable through the share proxy; absolute paths are rejected and a canonicalized containment check backstops every join trick.
- **Interactive dashboard share links no longer mean "full write inside the allowlist".** An `allow_interactive` share token previously skipped the method check entirely — an anonymous holder could POST/PUT/DELETE anything under the proxied path prefixes (install extensions, delete agents, rewrite notification channels). Both share modes now pass the same method gate: GET plus a whitelist of read-like POSTs, with interactive adding exactly one write — `devices/:id/command/:command` (the dashboard's control buttons). PUT/DELETE stay blocked for both modes: interactive means actuating devices, never editing configuration.

### Agents: one-shot tasks become a first-class form (design-review follow-ups)
- **`ScheduleType::Manual`**: a manual-only agent the scheduler never auto-triggers — runs any number of times via invoke/execute (or chat delegation) and idles as the new **`AgentStatus::Completed`** between runs (a ready-state, not terminal — re-invoking always works). Previously unrepresentable: the frontend's "on-demand" option was an `interval_seconds: 0` encoding, rejected by create and never Completing. The editor's on-demand option now sends `manual` (legacy `0` rows still read correctly), and the agent card renders Completed with its own badge. The building block for chat-side delegation.
- **`invoke` no longer kills long runs at 60s**: the handler used to await the execution inline, so the 60s timeout DROPPED the future — the run died mid-flight with no execution record and no journal entry (a ghost execution the agent could never learn from). The execution now runs in its own task; past the wait window the caller gets `still_executing` with poll pointers (API path + CLI command) while the run completes in the background and writes its record + journal as usual.
- **`enable_tool_chaining` removed from the API surface** — it was a dead field end to end: the executor decides tool-calling by LLM capability (`should_use_tools` never read it), no UI ever set it. Kept in storage only for bincode compatibility with existing rows, marked deprecated.

### Frontend
- First entry into a chat session no longer flashes the "start a new conversation" default for a frame before the real messages load.
- **Memory and auto-onboarding configuration moved into Settings** — both were platform-level policies hiding in page-local dialogs (the agents-page memory panel and the devices-page pending-drafts toolbar). Memory config now lives in Settings → Preferences (instant-save rows, same fields), auto-onboarding in Settings → Preferences; the original entry points jump straight to the right section. The memory panel keeps content management (view/edit files) and only reads the char limits.
- "Add your own API backend" opens the Cloud AI dialog (protocol chooser) — it built an inline OpenAI type and bypassed the protocol path.
- The builtin model wizard gains the **import-your-own-GGUF card** + a `Custom` badge on imported models. The card is upload-first: drag-and-drop or pick a GGUF (multipart, streamed server-side — GGUFs run to ~5 GB and are never buffered in memory), with the server-path input folded behind an "advanced" toggle for desktop/remote-deployment use.
- "Add your own API backend" in the empty-backends state did nothing — the early-return branch never mounted the Cloud AI dialog it opens. (Fixed together with the upload work; the click now opens the protocol chooser as on the populated state.)
- **Per-model sampling defaults** — the four built-in models each carry their own best-known sampling point now, applied both as llama-server startup defaults (`--temp/--top-p/--top-k`) and on the request side (the backend instance): Qwen 3.5 non-thinking **0.7/0.8/20** (official), Gemma 4 **1.0/0.95/64** (official model card), Ling-3.0-tiny **1.0/0.95/20** (official), LFM keeps the measured-best **0.6/0.85/20** (beat the official card values in a 154-case A/B). Previously all four shared one global legacy point — Gemma was running 0.6 where Google recommends 1.0. The catalog schema carries the fields (`temperature/top_p/top_k`, absent → legacy default), custom-imported GGUFs keep the global default, and registry tests lock all four values.
- **Ling-3.0-tiny joins the model catalog** — the remote catalog entry went live in camthink-ai/NeoMind-Runtimes (4.8 GB Q4_K_M, 128K ctx, min 6 GB RAM). Our bundled runtime already carries the BailingMoe3 architecture support merged upstream on 08-17, so the download runs out of the box.

### Eval & docs
- Ling-3.0-tiny Q4_K_M validated on the same 30-case agent suite: **77% — ties Qwen 3.5 4B** while generating ~45% faster (~110-116 tok/s on M4-class); joins the README's model table as the community-import example.
- Remote catalog notes kept language-neutral (English) in the public NeoMind-Runtimes repo.

## [0.9.19] - 2026-08-21

### Built-in AI, out of the box — the version's theme
NeoMind now ships its own brain. The built-in LLM became a choice of three models with a self-bootstrapping runtime — download once, everything runs offline with zero configuration:

- **Multi-model registry**: pick **LFM2.5-2.6B** (QAD Q4_0 — small, native 128K context, default), **Qwen3.5-4B** (the strongest edge agent in our 30-case evals at 76% cmd_ok, runs non-thinking by default for speed), or **Gemma4-E2B** (official Google QAT quant, mmproj-ready for vision). The wizard is a bilingual three-tile picker; each model carries its own context window and thinking defaults (LFM's thinking is integral; Qwen/Gemma's is optional).
- **Self-bootstrapping llama-server runtime**: the bundled binary is used when present (desktop/Docker); otherwise the server downloads the official llama.cpp prebuilt for its platform (macOS arm64/x64, Linux x64/arm64, Windows x64/arm64) into a versioned cache. The whole release archive is extracted — the binary is a thin wrapper that dlopens sibling libraries, and a single-file extract dies on exec. Platforms without an official prebuilt get a clear source-build pointer. `NEOMIND_BUILTIN_RUNTIME_VARIANT=cuda` opts Windows x64 into the official CUDA build — the cudart DLL bundle downloads alongside, so hosts need only an NVIDIA driver — and `CUDA=1 scripts/build-llama-server.sh` builds a GPU runtime on-device for Jetson/Linux (arch=native, nvcc checked before the clone); the wizard shows platform-matched guidance for both.
- **Hardened download chain**: resumable downloads with SHA-256 verification, a resumed response's progress total now counts already-downloaded bytes (the bar used to clamp to a false 100%), WS progress events throttled to ~250ms (per-chunk events re-render-stormed the UI), a "starting local model…" phase while the server spawns, and auto-activation when no other backend is active. A persistent top-right indicator reopens the wizard after you close it mid-download.
- **Honest capability reporting**: the builtin instance registers with its real context window (LFM 128K / Qwen·Gemma 32K — a storage default of 4096 previously surfaced as a tiny chat window), streaming, tool support, and per-model thinking flags.
- **One-click model switch**: replacing the serving model no longer leaves a stale llama-server answering for the old one.
- **Engine settings dialog**: the context size is finally adjustable — an Engine Settings dialog on the builtin card offers 32K/64K/128K presets (the config field existed all along but both spawn sites hard-used the per-model default). Changing it respawns the server immediately (only when the requested value differs from the live `/props` n_ctx), updates the instance capabilities, re-pushes the backend to every active session, and the chat header's Context X/Y reflects the new size without a refocus. `NEOMIND_BUILTIN_LLM_CTX` covers scripted deployments; passing the model's own default resets the override.
- **Memory feasibility before install**: each model declares its minimum available RAM (LFM 3G / Qwen 4G / Gemma 4.5G); the wizard's picker shows an amber warning per infeasible model BEFORE anything downloads, and the installed card keeps a persistent warning with the available-memory numbers.

### Protocol-first LLM backends — two cloud protocols, one card
The vendor grid is gone: settings now offers **Ollama / llama.cpp / Cloud AI**, where Cloud AI is a single card with an inline protocol chooser (**OpenAI-compatible / Anthropic**) — every other vendor (Qwen, DeepSeek, GLM, xAI, OpenRouter, vLLM…) rides the OpenAI-compatible path through its endpoint. Legacy vendor-typed instances keep rendering (folded into the Cloud AI detail view) and remain editable, including switching their protocol.

- **Vendor params survive the protocol path**: backends created as plain OpenAI-compatible with a DashScope/DeepSeek endpoint keep their vendor-specific wiring — `enable_thinking` for DashScope hybrid models (both cn and intl regions), DeepSeek's `thinking` on/off toggle — and stop receiving `reasoning_effort`, which those APIs reject. The runtime sniffs the endpoint (`param_provider()`), so how a backend was typed no longer changes its request behavior; the persisted reasoning-control report (Boolean vs Effort — what the settings UI renders) follows it. Without this, every DashScope/DeepSeek backend created after the aggregation silently lost thinking control (the gotcha #7 non-chat token burn).
- **DeepSeek's thinking toggle now honors `thinking_enabled: Some(false)`** — the flag analyzer/intent/compression actually set; previously only an explicit effort level disabled it, so non-chat calls kept thinking on.
- **Anthropic base URLs**: `/v1` auto-appended when missing (SDK/Claude Code convention — `https://api.anthropic.com` and GLM's `/api/anthropic` both land correctly), and responses containing `thinking`/`redacted_thinking` content blocks no longer fail deserialization.
- **Sampling is protocol-aware**: temperature everywhere, `top_p` hidden for Anthropic (not in the Messages API). Editing supports switching a backend's protocol without clobbering endpoint/model fields; a stored API key prefills as a mask sentinel (blank keeps it).
- **Fresh default models**: gpt-4.1-mini, claude-sonnet-4-5, gemini-2.5-flash, grok-3-mini, glm-4.5-flash, qwen3.5:4b (schema defaults + onboarding CLI list).

### The AI-facing CLI tells the truth again
A full audit of everything the agent reads and runs for LLM backend management:
- The clap help (injected into context by the shell tool's domain-help channel) and the llm-management skill taught `--type custom` — a value the API rejects with 400. Both now teach the four-type story (`ollama` / `llamacpp` / `openai` / `anthropic`), with legacy vendor values noted as back-compat and every vendor reachable via `--type openai` + its endpoint.
- `llm models --endpoint` was silently discarded by the dispatcher — the skill's remote-Ollama example queried localhost regardless of the flag. The endpoint now reaches the API.
- The onboarding CLI quick-setup's xAI endpoint lacked `/v1` (URL joins base + `/chat/completions`; only Anthropic auto-appends) — the command as printed 404'd.
- Endpoint conventions documented once, everywhere they're taught: llamacpp without `/v1`, OpenAI-compatible with `/v1`, Anthropic either way.
- Verified end-to-end on a live server through the exact commands the skill teaches: create (openai-typed DeepSeek + DashScope) / list / get / activate / test (reached the real vendor API) / delete; `custom` fails cleanly with a teaching error.

### Critical fix: llamacpp agents crashed the server
The agent-runtime builder had no arm for `LlmBackend::LlamaCpp` — any llamacpp backend hit `unreachable!()` during agent creation/execution, crashing the server. This silently broke agent workloads on llamacpp backends and had been contaminating cross-model eval comparisons (Qwen's real score was 76%, not the polluted 37%; Gemma doubled to 60%). Post-fix baselines are committed for Qwen, LFM QAD (67%, tool_ok 100%), and Gemma QAT.

### Deployment: the LLM backend is optional everywhere
- **Docker**: `NEOMIND_BUNDLE_MODEL=lfm25-2.6b | qwen3.5-4b | gemma4-e2b | none` build arg — `none` produces a 221MB image (vs 1.81GB with a model) for deployments that bring their own backend. Also fixed: the runtime stage was missing `libgomp1`, so the bundled llama-server couldn't exec; and CI now **smoke-gates every image before pushing** (`/api/health` green + "Builtin LLM ready" in logs) — build-green ≠ runnable.
- **install.sh**: `WITH_LLM` (default true) downloads the llama.cpp runtime from official prebuilt binaries; `BUILTIN_MODEL` pre-downloads a chosen model. Both opt out cleanly. A post-install exec check flags a broken runtime with baseline guidance for old-libstdc++ systems.
- **Desktop**: llama-server is NOT bundled — the installer stays lean and the runtime downloads on demand the moment a user actually installs a builtin model (official prebuilt per platform; CUDA via `NEOMIND_BUILTIN_RUNTIME_VARIANT=cuda` with auto-fallback to CPU). Hosts without any model never fetch anything.

### Device quick-start tells the truth about your network
The onboarding curl example printed a URL that only worked from the same machine when the server binds loopback — it now shows the LAN IP when reachable, survives rebinding, and a 503 mid-flow explains the rebind instead of failing raw.

### MQTT: gateways no longer merge devices
Auto-discovery derived device identity from the topic alone — a gateway forwarding many devices on one topic collapsed them into one device. Payload identity now wins: an explicit `device_id_field` (internal and external broker, one fallback field per line in the UI, comma also accepted) or auto-detection of ~30 common fields (device_id/sn/mac/eui/imei…).

### First-run polish — driven by a real 0-to-1 walkthrough
A full fresh-install walkthrough (wipe → register → download → chat) surfaced and fixed a chain of paper cuts:
- **Window drag on setup/login**: the overlay titlebar left those two pages with no drag region at all.
- **Theme**: fresh installs now follow the system theme correctly (WKWebView reports `prefers-color-scheme` from the app's effective appearance — now explicitly set), and desktop defaults to dark when unspecified.
- **Newsletter opt-in actually works in packaged builds** — the Mailchimp JSONP was blocked by CSP; the domain is allow-listed and success now toasts.
- **Guided empty states**: chat, agents, and dashboards each teach instead of block — one story (built-in model recommended, bring-your-own second) across four surfaces, with the agents page branching its empty state on backend presence.
- **Onboarding dialog opens manually only** (sidebar button); step checkmarks reflect real completion, not UI position; the setup-complete page is a clean success + one CTA into chat.
- **Sidebar**: 224px expanded width, explicit collapse button, nav rows stretch full-width, status/badge markers anchor to icon corners, instance liveness follows the WebSocket.
- **Three flicker roots fixed**: a stale API key's 401s were swallowed while `isAuthenticated` stayed true, bouncing routes between / and /setup (each revealing the other beneath); focus-triggered backend refetches flipped the chat empty state through the real UI for a frame; a whole-store subscription re-rendered the setup page on any state change.
- **Confirm-password mismatch** shows inline immediately and disables submit while fields disagree.

### Onboarding wizard — four steps that ARE the journey
The progress stages now map 1:1 onto wizard steps: welcome (platform intro + docs cards) → LLM backend → devices → ready. The welcome content moved out of the LLM step so the two setup steps share one structure; the built-in model wizard stays mounted across step navigation (mid-download too); completed items show a success strip with actions still reachable instead of a dead-end banner; the stage indicator stacks icon above label and every stage jumps directly; opening lands on the first incomplete step.

### Dashboard AI tool chain — tweak one widget without a full rebuild
- **`update-component`**: deep-merge patch for a single widget (`--set '{"data_source":{"timeWindow":{...}}}'`) — previously a one-field change meant remove + re-add of the full component JSON (one incident burned 11 rounds on exactly that). `id`/`type` immutable; 404s carry a get-command hint.
- **`update --components` is gated behind `--replace-all`**: models kept reaching for full-array replace when they meant add or tweak — without the flag it now fails with a teaching error naming the right command. `create --components` offers one-shot create-with-widgets; `dashboard get` falls back to a name match; malformed `--components`/`--ids` JSON propagates instead of silently acting on an empty array; duplicate component ids are rejected.
- **Inline expression data sources**: a component binds a computed KPI directly (`avg(device:s1:values.battery, device:s2:values.battery)`) — no pre-created transform. Ref parsing + whitelisted-function evaluation with injection rejection (10 vitest cases), forward-filled aligned timeseries.
- **`transform executions`**: every transform run has been recorded all along but nothing surfaced it — the CLI subcommand + skill debugging section now expose status/error/output, including the "completed with metric_count 0 = code ran but returned nothing" diagnosis.
- **Unknown types are rejected at the door**: a typo'd type (`value_card`) used to persist silently and render as an UnknownComponent placeholder while the agent claimed success — add-components now validates against builtin ∪ community ∪ extension types and 400s with the `widget list` hint.
- **Uniform name resolution**: `dashboard get` accepted names but mutations 404'd on them — the model's correct-looking get-then-mutate-by-name pattern died mid-chain (and small models papered over the 404 with a success claim). Every `:id` route now resolves id-first-then-name identically.
- **Receipts that end the verification loop**: `add-components` replies with the added component ids, a types-verified confirmation, and the next free grid row; `dashboard get` ends with an occupied-rows summary and an explicit next-free-row placement hint — adding N widgets needs exactly one `get`.

### Agent reliability & chat
- **List-only dead-end detector**: a diagnostic question containing the noun 绑定 triggered the "execute now" injection every round — 17 tool calls, no answer, still grinding 16 minutes later. Now it fires only on nameable actions, at most once per turn, and recognizes component-level mutations.
- **Chat panel converges to server truth**: a send landing mid-generation duplicated bubbles in the floating panel; after every stream the panel refetches the session history and replaces its local assembly.
- **Failure-honesty guard**: when any earlier command exited non-zero, the round context now forbids claiming failed operations successful and points at the recovery path — the "404 → 已成功添加" hallucination pattern.
- **No more completion snaps**: the tool block auto-collapsed the instant a stream ended (whole bubble relaid out mid-view) and the post-end history reconcile changed every React key (full list remount). Expansion is now decided at mount; reconcile keeps local ids when the shape already matches.
- **Panel conversations survive refreshes**: the per-page session pointer was validated by a fingerprint that baked in the dashboard's component snapshot — editing the board via the panel (its main job), or the dashboards store not having loaded yet at restore time, flipped the fingerprint and the mismatch path DELETED the pointer. The fingerprint now derives from URL + language only, and the per-dashboard bucket key comes from the route param — conversations persist across refreshes, board edits, and store timing.
- **Page panels that stay current and know where they are**: panel sessions rebuild when their page profile drifts (new SOP/tools/language — the config was previously frozen at first creation forever); opening the panel on a specific dashboard gets a per-dashboard session whose prompt names the board and its components; the quick-action sets are refreshed (dashboard: create board / tweak widget / computed metric; automation: transform debugging).

### Smaller fixes
- IM router no longer errors on fresh systems (default agent resolution moved from boot-time to message-time; an agent created later works without restart).
- Subcommand-level `--help` injection on shell failures; thinking-override ignored for integral-thinking models.
- Broker-config dialog opened beneath the z-[100] settings layer (invisible) — now z-[110].
- `docker build` fetches llama.cpp via curl tarball (Docker networks commonly block git).
- `cargo fmt` across five crates; behavior_tests compile again under `test-utils`.
- Staleness sweep across docs/build configs/deploy files; 7 dead frontend files and 88 stale i18n keys removed; stale LLM model/endpoint defaults refreshed backend-wide; llamacpp documented in the TOML config example.

### Eval
- Post-panic-fix regression baselines: Qwen3.5-4B **76%** cmd_ok (strongest), LFM2.5 QAD **67%** with 100% tool_ok, Gemma4-E2B QAT **60%** — the 30-case gate now compares against clean references.
- LFM2.5-2.6B defaults to the official QAD quant (verified sha); llama.cpp pinned to b10545 for runtime downloads (b10524 has no release binaries).

---

## [0.9.18] - 2026-08-19

### Small-model agent reliability — the version's theme
The failure post-mortem from the full bilingual eval (the 154-case LFM2.5 run) pinned two dominant causes — 27 "detour succeeds but never learns the subcommand" cases and 19 low-temperature loop cases. All of the reliability trio ships:
- **Shell tool index cards**: each of the 14 CLI domains now carries a one-line-per-subcommand index plus a one-line "what it is / isn't" note (~40 lines total). Subcommand help previously injected only on the failure path, so agents that succeeded by detour never learned the direct subcommand. The index rides the description — recall without scaring small models off the tool.
- **Loop-steering hint, never an abort**: when consecutive rounds issue similar commands without reaching the goal, a hint is injected (try a different subcommand / `--help` / reread the task). Chat stays user-driven — no forced abort (per the standing 2026-07-29 decision).
- **Bounded `max_tokens`**: chat requests had no ceiling; a production Qwen3.5-4B runaway emitted 22,177 tokens over 7.4 minutes, and llama-server doesn't cancel work on client disconnect. Requests are now capped at 8192.
- **Runtime context probing**: Ollama (`/api/show`) and llamacpp (`/props`) are probed when a local backend is created instead of trusting the registry default (128,000). A registered default that overstates the real context made every turn overflow and burn retry-prefills (13/13 turns); with probing, overflow went 13 → 0, the budget dropped to the real value, and the turn-1 fact survived via the memory system. Detected values win over registry values (there is no user-override channel); on probe failure the fallback is a conservative 8192 rather than the over-claiming default.

### Skill matching: BM25 ranking
Skill retrieval moved from description-based matching to a dependency-free hand-written **BM25** (~150 lines; tantivy dropped — a corpus of tens of documents doesn't warrant a dependency tree) with CJK-bigram tokenization. In-matcher gating (raw score > 1.0 × 0.3) keeps auto-injection from over-triggering; rare-term hits (LoRaWAN-class vocabulary) get a +0.6 boost toward their owning skill. The ranking is locked in by an A/B guard on the real corpus (9/10 top-1 vs 7/10 legacy), and the system-info skill gained the resource-usage vocabulary that closed the last A/B miss.

### Eval infrastructure & production stability
- **Parallel sharded full-eval**: 4 workers, each with its own private MQTT broker — the full suite runs in roughly a quarter of the wall-clock; shard runners default case-timeout to 600×workers.
- **Timeout trace salvage**: before SIGALRM kills a hung case, its turn records are dumped to disk — previously all 19 loop-timeout cases lost their trajectories and had to be reverse-engineered from llama logs.
- **Config snapshot per run**: each eval run stores the `AGENT_LLM_*` environment at start, so parameter choices (temp 0.6 etc.) are provable from the archive instead of circumstantial.
- **Negative-control baseline archived**: the official-parameters run is frozen into `eval/baselines/`, giving the regression gate a hard reference to block silent sampling drift.

### Edge models & the agent UI
- **`docs/edge-models.md`**: official-parameter sampling comparison table + the "thinking cannot be disabled" findings from the 154-case LFM2.5 run.
- **Tool-loop round indicator**: the chat input area now shows "round N of tool calling", derived from the last tool call's round — zero new state.
- **Image-cache fix for small uploads**: user-uploaded images below 32KB never entered the tool cache, so `$cached:user_image` resolution failed and vision tools received a literal marker instead of the image. Fixed and verified end-to-end with a logging proxy; residual VL-3B failures are tool-selection/argument quality (the capability floor), not the pipeline.

### Chat panel: docked column + page-scoped assistant
The floating chat matured into a real second surface:
- **Wide-screen docked panel**: ≥1280px viewports get a full-height docked right column; main content squeezes via the `--dock-chat-width` var. Narrower viewports keep the floating window.
- **Page-scoped assistant**: the panel session is created with the current page's real backend context — system-prompt suffix, tool allowlist, and matching skill pinning; switching pages switches to that page's persisted session.
- **Model switch reaches the wire**: the active LLM backend is synced to the WebSocket singleton, so switching models inside the panel actually takes effect.
- **Resizable width**: drag the panel's left edge to widen/narrow it (320–720px, persisted across reloads). Wide markdown tables now scroll within the message instead of pushing the whole panel into horizontal scroll.
- **Lazy markdown stack**: the ~325KB vendor-markdown/highlight stack is split out of the initial bundle and only loads when the panel opens; container queries let card grids reflow when the dock squeezes them.
- **Chat message presentation**: thinking/tool blocks become unified process cards that blend into the bubble; scroll-to-bottom is a circular icon button in the message action row.

### Pages stay fresh — DataChanged events
AI and external mutations now publish `DataChanged`, and pages refresh automatically — no manual reload after the assistant creates a rule, changes a device, or runs an action.

### Device assistant: simulated-device SOP
The device assistant gained a simulated-device standard operating procedure that covers any scenario, not just temperature/humidity sensors.

### Settings dialog opens on the right page
The sidebar's Settings row passed `openSettings` directly as its click handler, so the click event itself became the `section` argument — the dialog opened with an invalid active section and an empty content pane. The row now calls `openSettings()` with no argument, landing on the current (Preferences) section.

### UI polish & small fixes
- **Sidebar footer stability on expand/collapse**: the rail's bottom rows (instance / onboarding / settings / avatar) kept mixed heights (36/32/44px) and gaps across states, so expanding made the Settings button jump from 32×32 to 159×44. All footer rows are now uniform 44px with a uniform gap — expanding only reveals labels, positions don't move. (The global `button { min-height: 44px }` rule with a h-6..h-9 exception was the mechanism.)
- **Alert pill → real action**: the "N alerts" pill is now a real button that jumps to /messages; PushTargetDialog's icon buttons gained proper hit targets.
- **Update dialog height cap**: the OTA release-notes area is capped at 40vh (was 60vh), so long update notes keep the dialog compact instead of pushing it near full-screen.
- Extension metrics get sparklines + summary stats; extension cards get category icons + error summary; the dashboard tab bar's horizontal scroll is restored with an invisible bar; PageLayout's footer shrinks to content width.

### Style refresh toward the reference design language
- **White canvas + gray sidebar rail** (reference palette): content sits directly on white and separates via subtle borders; the sidebar (`--sidebar-bg`, ~#F8F9FA light / below-canvas dark) is the gray chrome layer, borderless — color contrast does the separating.
- **Fewer lines**: page sidebars (chat sessions, dashboard list) join the same gray rail tone and drop their border-r; the app sidebar footer drops its border-t. Chrome layers now have zero decorative lines.
- **Mono accent**: brand orange is OUT of UI accents — active nav rows and icons, mobile drawer, chat bot avatars/send button, FAB (now an ink circle), LLM tab tiles and About tiles are all neutral black/white. Orange survives only in the logo mark, semantic/data colors (charts, intent classification), and the login/setup brand washes.
- **Radius ladder tightened**: base `--radius` 12px → 8px (lg 8 / md 6 / sm 4 / xl 12 / 2xl 16) — a denser, more professional feel across cards, buttons and inputs.

### Desktop navigation: top menu → sidebar
The desktop top nav is replaced by a persistent **AppSidebar** that is the entire desktop chrome — navigation + utilities, full-height. It collapses to a 72px icon rail (tooltips carry the names) and expands to 176px with labels on logo click; it always starts collapsed on launch. PRIMARY (Chat/Agents/Devices/Visual Dashboard) and SYSTEM (Automation/Data/Messages/Extensions) groups use the same split as the mobile drawer. Utilities split: instance/onboarding/settings/avatar live in the rail footer; theme/language/alerts float top-right (`GlobalControlsFloating`). Nav definitions are single-sourced in `navItems.ts`. The mobile navigation is untouched. Fixed full-bleed surfaces (chat's keyboard-aware container, PageLayout's footer) offset past the sidebar via the `--app-sidebar-width` CSS var. DESIGN_SPEC §28 rewritten.

### Element layering audit — 16 findings fixed
A full z-index/stacking audit surfaced and fixed: mobile nested dialogs losing their scrim above z-[100] fullscreen layers (overlay z now extracted from `className` in both `dialog.tsx` branches); Toaster/Confirmer double-mounted on protected routes (every toast painted twice); `<main>`'s `z-10` forming a page-wide stacking context that capped in-page fixed overlays below the chrome; three incompatible drawer conventions unified to Sheet-tier z-50 + `#dialog-root` portal (SessionSidebar, DashboardListSidebar — which also loses its `--topnav-height` geometric dodge); widget fullscreen viewers aligned to z-[110] (ImageDisplay was z-50, three image overlays z-200); MobileItemSelector portaled out of `document.body`; toast lifted to z-[210] so confirm-dialog toasts stay visible; GlobalChatFab panel re-tiered z-[90] (was tying with fullscreen layers); BackendUnavailableOverlay to the new z-[300] system tier; dead `.mobile-edit-bar` CSS and TopNav's unreachable mobile tab bar deleted; `shadow-2xl`/inline-rgba shadows converged onto the token ladder. DESIGN_SPEC §8 is now a complete 13-tier ladder with a portal policy.

### Style consistency & token refresh
- The below-`text-xs` type scale is now first-class Tailwind fontSize utilities (`text-micro/nano/mini/code/body/heading`, each with a tuned line-height); every `text-[Npx]` literal across ~40 files replaced — sizes tune in one place.
- Chart colors single-sourced: `design-system/tokens/color.ts` mirrors `--chart-1..6` exactly (was a silently diverging palette) with accurate sRGB hexes.
- `--brand` expanded to a full scale (`-hover/-active/-bg/-foreground`, light darkens / dark brightens on engage).
- Light theme canvas deepened for clearer card elevation; dark theme gets an explicit surface ladder (`background < card < popover < chrome`), crisper borders and layered shadows.
- Fixed the never-working `dark:brand-icon-stroke` (Tailwind can't variant a custom class — rule is now `.dark`-scoped, active nav icons get the gradient stroke as intended); `error-foreground` naming unified into `destructive-foreground`; dead `dashboard-components.css` deleted; chrome ghost-button repaints consolidated to one `.chrome-ghost` class.

### Frontend tests
UI smoke tests + a tailwind-merge regression guard (`tw-merge`) protecting the custom font-size tokens from being silently dropped.

### CLI & accounts
- **Offline admin password recovery**: an operator who is locked out of a forgotten admin password can reset it directly on the server — no running instance needed, no password-recovery loop over the network. Recovery authority deliberately stays at the machine (shell + data-directory access required), not in the HTTP API.

### Docs
- README: refreshed screenshots to match the current UI (English).

### Desktop
- Lockfile synced for the new CLI dependency.

## [0.9.17] - 2026-08-16

### REST ingestion joins the event spine
`POST /api/devices/:id/metrics` wrote telemetry storage only — the MQTT and webhook paths both publish `DeviceMetric`, the REST path did not, so REST-ingested data silently bypassed the platform: rules never fired, dashboards didn't live-update, event-driven push never delivered, and REST-fed devices showed offline despite fresh data. The write now publishes the event (regression-tested).

### Security
- **SSRF guard on the transform engine's device-controlled URL fetch**: `url_to_base64` fetched URLs arriving in device data and embedded the response as base64 into transform outputs — a compromised device could direct the server at cloud-metadata endpoints (credentials), the NeoMind API itself, or internal admin panels and the base64 would surface in dashboards/push targets. The private-address rules moved to a shared `neomind_core::net` guard (unit-tested: IPv4 private/CGNAT/link-local/multicast, IPv6 ULA/loopback, IPv4-mapped, `.local` names); the transform fetch enforces them plus an http(s)-only scheme check; `web_fetch` delegates to the same rules.

### Timestamp-unit alignment (end-to-end audit)
Every timestamp field was audited across backend emission → API JSON → frontend consumption. Six verified mismatches fixed, including two user-visible bugs and two data-corrupting external API contracts:
- **AI-Analyst history rendered Jan-1970** (seconds consumed with ms semantics); fixed with the same normalization AgentMonitorWidget already used.
- **`POST /api/devices/:id/metrics` wrote millis into the seconds telemetry store** — default-written points were invisible to range queries and rendered year ~58000. The documented millis API contract is honored but converted at the store boundary.
- **`POST /api/extensions/:id/push-metrics`** had the same millis-into-seconds corruption.
- **Extension-registered devices showed last_seen ≈ year 58000** (millis in the seconds registry field) until first telemetry.
- **`NeoMindEvent::ExtensionCommand*` carried millis** while every other event variant carries seconds — the WS/SSE envelope timestamp switched units by event type.
- **SDK session math was unit-broken**: `age_secs()` always 0, `age_ms()` 1000× inflated, and `SessionStats::last_activity` mixed seconds/durations against millis consumers (session durations came out ≈1.75e12 ms). All millis timestamps now.

### TimeSeriesAggregation works for the first time
The window-aggregation transform read an in-RAM cache that nothing ever populated (its feeding API had zero callers) — every aggregation failed with "No data points found" while recording `Completed`; users could configure a silently-dead transform. It now queries the persistent telemetry store (full history, restart-safe) via new `with_time_series_storage()` wiring, emits second-unit timestamps aligned with the store and sibling outputs (the old "milliseconds for consistency" comment was backwards — device metrics storage writes seconds), and the ~80 lines of dead cache machinery are deleted.

### Unbounded-growth closeout & hardening
- **All per-device maps bounded**: data-push `DataSourceMatcher::last_values` (4096 cap), the transform event service's raw-data/timestamp/debounce-timer maps (1024-device cap, oldest-timestamp pruning, and debounce tasks now self-remove their handles on completion — dynamic MQTT client ids previously grew all of these forever).
- **`metrics_info` orphan entries pruned by retention**: a metric whose points had all aged out kept its entry for the process lifetime; retention now probes for remaining points and drops empty entries.
- **Transform output registry evicts stale names on re-register** — data-varying metric names (GroupBy's `output_{group}`) used to leave phantom data sources forever.
- **User JS transforms get a loop watchdog** (Boa runtime loop-iteration limit, 10M): a `while(true)` script used to hang the executor thread forever.
- **WS chat stream creation no longer blocks the socket**: creation ran inline in the select loop — during the initial LLM request (tens of seconds on local models) no pings were sent and Stop was unresponsive. Creation + fallback now run in a spawned task with the fallback delivered through the event channel.
- **Remaining warm blocking reads off the executor**: `query_latest_uncached`, `query_range_bucketed`, system-memory `read_file`/`write_file`.
- Frontend spec compliance: the last two raw-palette gradients swapped for tokens; two hand-rolled delete confirms converted to AlertDialog.

### Frontend type-safety
- **`ResponsiveTable<T>` is generic** — the table's non-generic `Record<string, unknown>` surface forced ~100 typed→Record→typed double-casts across 11 table-driven pages; all migrated (project-wide `as unknown as`: 121 → 21; the remainder is non-table code). `TableRowAction.onClick`'s rowData is now required and row actions are per-row only.
- **Device status fragment typed** in deviceSlice (10 per-field `as any` → one `Partial<DeviceStatusFragment>` per block — backend field renames now surface at compile time) and stale API-response casts dropped in main.tsx (the automation endpoints were already typed).
- **Rule builder at zero `as any`** (was 30): the persisted source-blob UI fields (triggerType/cronExpression/cooldown\*) are declared in `types/rule.ts`, the transient React-key is a declared `UIAction` type instead of smuggled, saved actions discriminate the `RuleAction` union properly, and condition removal flows through a nullable `onChange`.

### System reliability
- **Lock contention no longer silently misbehaves in the rule engine**: the rules map and the value cache used tokio `try_read` in sync consumers — under trigger-path contention the subscription-index rebuild kept a STALE index (a rule added in that window was silently never evaluated), and the value cache reported metrics as absent (conditions false; `for_duration` accumulation spuriously reset). Both switched to parking_lot with blocking reads of short critical sections.
- **MQTT eventloops survive handler panics**: a panic in the notification handler (arbitrary device payloads) used to kill the poll task — the adapter stayed "running" but never polled again until restart.
- **Event-triggered executions count against the global concurrency bound** (they previously held only the per-backend permit, so bursts could stack past the scheduler's global limit).
- **Conversation-summary fixes**: `clear_history` resets the summary (a ghost summary of the deleted conversation used to be injected into every subsequent turn); summary chains are capped at 4 segments (folded beyond); the context window enforces a hard token budget even for priority-kept system/user messages (oldest non-system messages evicted instead of failing the LLM request).
- **Two more hot storage reads off the executor**: `query_range_rev` and `aggregate_range` (dashboard desc-order series and chart aggregates) join `write_batch`/`query_range`/`query_agents` on the blocking pool.
- **Heartbeat monitor can actually be stopped** (its running flag was write-only); the message-cleanup task no longer runs a full scan during startup (first tick consumed); the retention task warns instead of silently no-oping forever when its redb reopens fail.

### Chat/session streaming hardening
- **One active stream per session**: a second concurrent stream on the same session silently overwrote the first's cancel sender (making it uncancellable) and interleaved history writes into the same session state. A second stream now gets a clear rejection instead.
- **Fixed a latent permanent deadlock** in `remove_subscriber` (re-acquiring a non-reentrant write lock through the `if let` scrutinee's guard) — would have wedged the subscriber map globally the moment the subscriber feature shipped.
- **Tool-call detection recovers past leading data arrays**: the detector anchored on the first `[` forever, so any innocuous JSON array before the real tool call (e.g. `trend: [1,2,3]`) made the call stream as visible text and never execute.
- **Tool-call parsing is string-aware**: `]`/`}` inside string arguments (shell globs like `ls foo[1].txt`, regexes) broke bracket matching and silently swallowed the extracted call.
- **Stored tool results are base64-sanitized** (previously only the display copy): 4–64KB data URLs stopped flowing verbatim into every subsequent LLM round and into session storage.
- **Background summarization no longer mutates the global thinking flag** (per-call override; was: user turns could silently run with thinking off, user toggles clobbered, aborts left thinking disabled).

### Correctness & Safety (fresh subsystem sweep)
- **Chat no longer sends the user message twice per turn**: the text path pushed the current user message into history before streaming AND the LLM layer appended it again — every prompt carried `[…, user(current), user(current)]` (double tokens, back-to-back duplicate user turns). The multimodal path never had this.
- **Rule `TriggerAgent` no longer blocks all rule processing**: the action awaited the full agent run inline, so one rule with an agent action stalled every other rule's evaluation platform-wide for up to the 5-minute cap. The callback now spawns.
- **Multimodal chat is cancellable** (image chats' Stop button was dead — zero interrupt checks in the multimodal stream).
- **MQTT push targets fail honestly**: `send()` discarded the eventloop poll result — deliveries to an unreachable broker were logged Success and never retried, and `client.publish()` awaited channel capacity unboundedly (dead broker → target task wedged → `stop()`/update/delete hung the API). Publish is timeout-bounded and poll errors propagate; all final-flush teardown sites are capped at 30s.
- **`POST /api/automations/transforms/process` is side-effect free** (it published test output to the live bus, which could fire REAL rules from test data; `/test` already behaved correctly).
- **Transform template engine**: `render_template` could loop forever on self-referential device data (`{"a": "{{a}}"}`) — the scan cursor now advances past each replacement plus an iteration cap. The engine's fetch clients (used for device-URL → base64) gained 30s/10s timeouts and a 10MB body cap (was: no timeout, unbounded body, SSRF surface).
- **Automation executions**: the last unbounded-growth table now has 30-day retention; `delete_automation` no longer orphans its execution rows; execution history returns the most recent records instead of a random sample over randomly-ordered keys.
- **JS transform identifiers sanitized**: extension ids containing a dot (the docs' own `weather.ext` example) produced a JS syntax error that failed the whole transform.
- **Data-push virtual-metric dedup key includes source_id** (two distinct metrics publishing the same value in the same second no longer collide).
- **Cron templates are i18n'd** (11 hardcoded Chinese labels showed to English users); dead Chinese-only `getStatusLabel` removed.

### Reliability & Performance
- **Event-triggered executions are cancellable at shutdown**: they spawned fully detached (the scheduler's `stop()` only aborts scheduled tasks), so event agents kept running through shutdown bounded only by their execution timeout. The executor now registers spawned handles and shutdown aborts them.
- **Multimodal chat gets the tool-execution heartbeat** (same `select!` fix `stream_core` received): long tool phases no longer look like a dead stream to WS listeners.
- **The three hottest storage paths no longer block tokio workers**: `write_batch` (every device metric), `query_range` (every dashboard read) and `query_agents` (full scan + sort per call) were `async fn` bodies doing blocking redb I/O with zero awaits — each now runs on the blocking pool via `spawn_blocking` with an `Arc<Database>` clone.

### Platform trust
- **`data/encryption_key` is now written 0600** (was 0644 via `std::fs::write`, the lone world-readable straggler among secrets — this key encrypts every API key and unlocks the default admin key via auto_auth). Existing 0644 files are chmod-hardened on rewrite.
- **JWT-secret persistence failures are logged** (were `let _ =`-swallowed; a failed write silently meant session-invalidating secret rotation on the next restart with no trace).
- Removed the verified-dead `create_capability_services`/`init_capability_providers`.
- **Logins survive server restarts**: the session-revocation allowlist was an in-memory map rebuilt empty on every boot, so `validate_token` rejected every pre-restart token (`SessionRevoked`) — defeating the persisted JWT secret and logging everyone out on every restart. Sessions now persist to a `user_sessions` table in `users.redb` (write-through on login, delete-through on logout; keys are SHA-256(token) so raw tokens are never written at rest; boot load drops and purges expired rows). Logout stays revoked across restarts.
- **`/health/ready` tells the truth**: every dependency was hardcoded `true` and `all_ready()` used `||`. Now: `database` = a real redb open+read; `llm` = an active backend configured; `mqtt` = the embedded broker actually running (absent → `false` plus an explanatory note covering external-broker mode vs failed-to-start); `ready = database && llm`, with `notes[]` explaining every unready gate. A full MQTT outage (stale process squatting port 1883) previously stayed invisible to readiness.
- **Storage `NotFound` maps to 404** (was 500 for every storage variant): the blanket `From<storage::Error>` now maps NotFound → 404 and InvalidInput → 400, fixing paths that returned INTERNAL_ERROR for a plain missing resource.
- **Extension handlers use the shared `ExtensionStore`**: 19 call sites in the extension handlers opened `ExtensionStore::open("data/extensions.redb")` per request, ~15 of them via `if let Ok(store) = …` — an open failure (corruption / disk full / perms) silently degraded to empty lists or no-op writes with no error anywhere. All sites now use the pre-opened shared `state.extensions.store` (the handle `ExtensionState` has held all along); this also removes the per-request redb open and makes read-modify-write sequences consistent on one handle.

### Docs
- **Edge model deployment guide** (`docs/edge-models.md`): the measured LFM2.5 dual-model recipe — 2.6B (text) as the active agent backend + VL-3B as a non-active perception backend, with the load-bearing llama.cpp flags (`--jinja` for LFM function calling, `--repeat-penalty 1.0`, 128k context), the vision tool's automatic dedicated-VLM preference, and the `lfm1.0` licensing constraint.
- **Recommended local models in README**: Gemma 4 E2B (official QAT-Q4_0), Qwen 3.5 4B, LFM 2.5 2.6B — all validated on the bilingual agent eval suite, with llama.cpp as the recommended serving backend (README-wide: Ollama references switched to llama.cpp-first).

### Agent (small-model friendliness + reliability)
- **Concise `shell` tool description + on-demand command guidance**: the shell description had grown to 6510 chars of per-domain "Command Choice" rules, which suppressed tool *selection* on models at/below the 3B tool-calling floor (they avoided the huge description and grabbed the shorter `skill` tool instead — LFM2.5-VL-3B scored 0% cmd_ok purely from this). The description is now a ~1400-char skeleton; exact subcommand syntax is delivered contextually instead: on a FAILED `neomind <domain> …` dispatch the domain's `--help` subcommand table is appended to the tool result (+8pp cmd_ok on the 30-case regression), and on the FIRST successful dispatch per domain it is appended as a reference for multi-step flows (deterministic, fires only after the model already chose `shell` — no intent-detection overtrigger). The "COMPLETE THE FULL FLOW" directive (multi-step requests need every step) is restored in the skeleton.
- **`web_fetch` boundary clarified**: external web content (docs, reference, search-result URLs) vs NeoMind platform data which must use `shell` (was grabbed as a wrong tool in 9/118 eval cases).
- **Heartbeat during tool execution**: the keep-alive heartbeat only fired between stream chunks, so a long single tool execution (extension build/install, async agent-exec waits) emitted no events — WS listeners killed turns the agent would have completed (~13% of LFM2.5-2.6B full-eval cases died this way with an empty error string). The tool batch is now wrapped in a `select!` with an independent 10s heartbeat timer.
- **Chat stream bound 1200s → 2400s** (`StreamConfig` default + the synced chat safeguards): slow local models (60–90 tok/s) legitimately need 20+ minutes for multi-round deploy scenarios.

### Fixes
- **Log export no longer ships ANSI color codes**: the CLI and desktop file layers wrote `tracing` SGR escapes (`ESC[2m` / `ESC[32m` / …) into every line of the daily `neomind.log.*` files because `fmt::layer()` defaults `with_ansi` to true (it does no TTY detection, unlike `fmt()`). Both appenders now set `.with_ansi(false)`, and `/api/logs/download` strips residual ANSI sequences from archived files so logs produced by older server builds export as readable plain text too.

### Eval / Test
- **Time budgets retuned for slow local models**: four eval-side/agent-side limits were each tuned for cloud endpoints and collectively killed every legitimately-slow local run (a 20-round deploy case on a 60–90 tok/s model needs 10–20+ min): WS event gap 240s → 600s; chat outer timeout 900s → env-tunable (`EVAL_CHAT_TIMEOUT`, default 1400); per-case `--case-timeout` for heavyweight cases; deadline-exit now sets a real error instead of propagating `None`.
- **Turn-failure messages include the exception class**: bare `asyncio.TimeoutError()`-style exceptions `str()` to an empty string, which left `turn failed (…): ` with no diagnosis; the class name identified the hidden per-case SIGALRM limit in one shot.

## [0.9.16] - 2026-08-11

LLM capability detection consolidated to a single track (registry + name heuristic) + unified thinking-effort control + slim prompt for small local models + built-in local AI (Docker llama.cpp).
Focus: collapse the duplicated capability detection (manual table + CapabilityDetector + audio pipeline) onto the LiteLLM registry as the single source of truth, unify reasoning/effort control across backends, and ship a slim prompt + built-in local AI for edge deployment.

### LLM Capability Detection — Single Track (registry + heuristic)
- **Removed** the hand-curated manual table (`models.rs`, 72 entries / 865 lines) and `CapabilityDetector` with its heuristic suite (~1300 lines net). Vision / reasoning / max-context now come solely from the LiteLLM registry (2988 entries); audio removed entirely (was informational only — the agent pipeline never emitted audio content parts).
- **Unified `supports_tools`**: the 4 copies of the "exclude tiny" name heuristic (`llm_backends.rs` ×3 + `ollama.rs`) collapsed into one `detect_tools_capability` — registry `supports_function_calling` first (a field that previously sat unread), name fallback for local/Ollama models.
- `detect_vision_capability` / `detect_thinking` now call the registry directly (no `CapabilityDetector` wrapper).
- Storage `BackendCapabilities.supports_audio` dropped (`#[serde(default)]` — legacy redb rows deserialize cleanly, no migration).
- Fixed flaky `test_config_env_var_parsing_*` (env-var tests serialized via `ENV_LOCK` mutex — parallel pollution surfaced after the removal shifted test scheduling).

### Thinking-Effort Control (unified across backends)
- Single `ThinkingEffort` enum (none / low / medium / high / xhigh / max) in `GenerationParams`, supersedes the legacy `thinking_enabled` bool.
- Per-backend translation: Ollama (`think` level), OpenAI / Custom / GLM / Google (`reasoning_effort`), DeepSeek / Anthropic (`thinking` boolean), Qwen (`enable_thinking`), llama.cpp (read-only `reasoning_content`).
- `ReasoningCapabilities` declaration drives the frontend dropdown — read-only backends show a badge, level/effort backends show the full selector.
- Frontend: capability panel redesigned as a spec-row layout (was `FormField` rows, read as a "weird half-form"); multimodal switch now syncs to the selected model when editing an existing backend.

### Slim Prompt + Tool Descriptions (for small local models)
- Slim system prompt is now the default (`NEOMIND_FULL_PROMPT=1` opts back into the verbose one); adds Device Onboarding guidance.
- Tool descriptions slimmed (image_edit / memory / skill / file_write / file_edit); shell tool gained command-choice disambiguation hints (device read-vs-write, set-vs-check, enable-activate) and sequence directives (read the entity before a write, complete every step of a multi-step flow).
- ~45% prompt token reduction with no eval regression (verified across the 154-case bilingual sweep using a stable-case yardstick).

### Built-in Local AI (Docker)
- Docker image now ships llama.cpp + Gemma4-E2B and auto-registers an Ollama-style backend on first boot.
- Python3 added to the image (agents + python-sidecar extensions).

### Agent Reliability
- **Local-backend stream idle timeout**: the openai/anthropic streaming read-idle timeout (0.9.15) is extended to llama.cpp and Ollama. A stalled upstream SSE connection (bytes stop, socket open — e.g. llama-server mid-thinking-loop) now force-completes the round instead of blocking `bytes_stream().next()` forever and hanging the turn. Shared `next_bytes_or_end` helper mirrors the agent-layer `next_chunk_or_timeout`.

### Eval / Test
- 23 en capability-dimension cases + 20 en scenario cases (full bilingual parity with the zh set).
- Fixed: data-push `targets` collection key in state_query, `latest_telemetry` None crash, telemetry-history expectation, widget-full-lifecycle negative sq.
- **Regression gate** (`run_eval.py regression`): curated 30-case stable set vs a committed baseline, flagging only confirmed PASS→FAIL regressions; multi-round verdicts absorb the ~7pp run-to-run noise floor; per-case SIGALRM timeout so a wedged agent can't hang the gate.
- **LLM endpoint pre-flight**: `run`/`regression` probe the agent's LLM backend before the first case — dead server / wrong port / doubly-pathed `/v1` / non-JSON proxy fails fast with a clear message instead of reading as a model-capability regression.

### Web
- **Chat UI overhaul**: code blocks gain syntax highlighting (rehype-highlight) + copy button + language label (borderless immersed block, slim header); whole-message copy button (desktop hover / mobile always); scroll-to-bottom button; both chat surfaces unified (Sparkles avatar, `--msg-user-bg` token, fade-in-up); body 14px desktop (13px mobile); heading hierarchy + table booktabs + blockquote background + muted list markers; `--background` 0.985 + `--syn-*` dual-theme syntax tokens; Brain thinking icon; tool expand as full-row hover; `web/docs/MARKDOWN_STYLE.md` spec.
- PWA status-bar color syncs with full-screen dialogs; chat model-select scrollbar hidden; CSS keyframe dedupe + prose consolidation; mostly-hidden aurora background removed.

---

## [0.9.15] - 2026-08-04

Agent streaming reliability (stall hang fixes) + skill matching (description-based) + system-level test layer + eval coverage.
Focus: fix a class of agent stream hangs that could freeze chat/eval for hours, make skill discovery semantic, and add a deterministic real-server test layer.

### Agent Streaming Reliability (hang fixes — three layers)
- **Stream consumer timeout**: `stream_core`/`stream_multimodal` LLM `next()` loops now bound each `next()` with `tokio::time::timeout` (`next_chunk_or_timeout`). A zero-chunk upstream stall force-completes the round instead of hanging forever.
- **Backend read idle timeout**: openai/anthropic streaming `bytes_stream().next()` bounded by a 60s chunk-interval idle timeout — the upstream HTTP read itself can no longer block indefinitely.
- **Backend header-wait bound**: streaming `send()` (waiting for response headers) bounded by a 30s header timeout via `tokio::time` (NOT reqwest's whole-request `.timeout()`, which would kill long healthy generations).
- **Hold-back fragment fix**: the no-tool-call round-end now uses the full `buffer`, not a `content_before_tools` fragment left by the JSON-hold-back heuristic (was corrupting responses to `":`).
- **eval harness**: LLM "Network error: error sending request" now treated as a transient stall and retried (was silently recording empty turns as failures).

### Skill Matching (description-based, agentskills.io)
- 15 builtin skills now carry an intent-based `description`; `SkillMetadata` + parser support it (1024-char cap).
- Matcher scores description intent phrases (quoted synonyms + `Includes`/`e.g.` clauses) — semantically-equivalent phrasing ("turn off the pump", "把泵停掉") triggers without a literal keyword.
- On-demand `skill` tool search is description-driven and surfaces the frontmatter description (was a body-first-line slice). Device-control trigger coverage expanded; preserve user-specified device ID on create.

### System-Level Test Layer (`eval/system/`)
- New deterministic, LLM-free test layer driving a real `neomind serve`: real MQTT device → telemetry store → live WS event; rule-on-real-mqtt; downlink command delivery; dashboard live binding; offline detection; data-push outbound delivery (local HTTP receiver verifies the payload actually arrives).
- `TestServer.wait_for_log()` — deterministic adapter/broker readiness gate.

### Eval Coverage
- Assertion types now include `latest_telemetry` (agent read-back), `push_enabled` (with name fallback), `response_contains` (hard signal for answer content / cross-turn recall), and per-turn `turn_index` assertions.
- New `device-control` probe cases (zh+en), `deep-memory` 10-turn case exposing small-model recall decay (~8-turn limit on Gemma4-E2B).

### Device/Web
- Seed built-in device templates via the registry's own storage handle (fixes intermittent "template not found" boot race).
- Settings dialog mobile header bar aligned to MobilePageHeader.

---

## [0.9.14] - 2026-07-31

IM bridge system (Telegram + Feishu) + OTA release notes + extension log UX.
Focus: first release of two-way IM (chat-platform) integration — invite-gated
access, per-platform bridges, persistence, and real-bot debugging lessons.

### IM Bridges (new subsystem)
- **Two-way IM integration**: NeoMind agents reply on chat platforms.
  Inbound message → ImRouter → agent → reply. Architecture mirrors openclaw
  (Gateway + channel adapter); IM is positioned as a lightweight conversation
  entry + output channel (web chat remains core).
- **Telegram bridge**: getUpdates long-polling (35s client > 30s window) +
  sendMessage (4000-char chunking) + getMe → bot username → deep-link QR.
- **Feishu (飞书) bridge**: hand-written pbbp2 protobuf frame codec (field
  numbers from larksuite/node-sdk, byte-level verified) + WebSocket
  long-connection (endpoint/ping/shard-merge/per-frame ack/reconnect) + REST
  send-message (tenant_access_token single-flight cache). No official Rust
  SDK → ported from Node SDK (MIT). No deep-link → invite via `/start <token>`.
- **Invite-gated access**: admin generates invite → user `/start <token>` →
  atomic consume → allowlist. Bridge boots invite-gated (rejects all until
  bound). `/start` runs before allowlist + dedup.
- **Bridge persistence + restart reload**: `im_bridges` redb table; create/
  delete sync; `start_im_router` reloads persisted bridges on restart (was
  in-memory only).
- **IM sessions**: per `(platform, chat_id)` session mapping (redb) + expiry
  cleanup; Messages → IM Sessions tab.

### IM UX
- **Settings → IM channels**: all-platform card list (Telegram + Feishu) with
  configured/not-configured status; bridge CRUD + invite management (QR for
  Telegram, `/start <token>` hint for Feishu) + allowlist.
- **Messages → IM Sessions**: session table (chat_id / agent / last-active) +
  reset; "Configure IM bridge" CTA when no bridge.
- Per-platform icons (Settings gear for manage; platform-specific tint).

### IM Reliability (real-bot debugging lessons)
- Removed fixed Chinese "🤔 思考中…" ack (inappropriate for multilingual;
  replies go straight to result).
- 10-min agent timeout + English error/timeout reply (was silent hang on
  LLM stall, e.g. thinking-model runaways).
- Telegram: api_base normalize + reply() tracing.
- Feishu: WS endpoint path, domain normalize, REST /open-apis/ prefix,
  event/reply tracing.

### OTA Updates
- **Update notes as markdown**: OTA update dialog renders release notes as
  markdown (was plain text).

### CI
- **CHANGELOG as release notes**: GitHub release / Discord / OTA now surface
  CHANGELOG.md sections. Short mode: clean headlines, no truncation.

### Extensions
- **Stderr capture refactor**: extracted `capture_stderr_loop` (testable) +
  non-UTF8 byte survival test. Extension details dialog log auto-scroll
  sticks to bottom only when already there (scrolling up to read history
  isn't yanked back down on every 3s poll).

## [0.9.13] - 2026-07-30

Skills overhaul + user-configurable system preferences + About resource panel.
Focus: make small/edge models more reliable at tool use, and expose
previously-hardcoded operational knobs as user-facing settings.

### Skills System
- **4 new built-in skills**: `settings-management`, `system-info`,
  `extension-management`, `widget-management`. Previously these CLI domains
  had no skill (settings/system) or were buried in 500-line dev guides
  (extension/widget). Each has a concise command cheat-sheet at the top.
- **Unified command cheat-sheets** across all 13 management skills — every
  CLI domain now has a top-of-file table with exact subcommands, so small
  models see the precise command first instead of prose.
- Eval impact: settings 0% → 66%; tool-selection wrong-cmd failures reduced
  across device/rule/agent/message/push/transform/dashboard/connector/llm.

### Agent Loop
- **Hallucinated tool-name redirect** (chat path): when a weak model emits
  a full `neomind <command>` as the tool name (e.g. "neomind device list"),
  the chat path now appends a "use `shell(command=...)`" hint so the model
  recovers next round instead of looping. Guidance only — no early-stop.

### System Preferences (new)
- **Agent defaults** (`GET/PUT /api/settings/agent`): `max_rounds` (was
  const 30), `execution_timeout_secs` (was 300), `tool_concurrency` (was 6),
  `default_temperature` (was 0.3), `default_top_p` (was 0.7),
  `default_thinking_enabled`. All configurable via Preferences UI with
  range-clamped Selects. Priority: env > UI > hardcoded.
- **Device defaults** (`GET/PUT /api/settings/device`):
  `default_offline_timeout_secs` (was 300, now **live** via
  `effective_offline_timeout`) and `auto_onboard_enabled` (was true,
  applies on restart).

### About Resource Panel
- **Live system metrics** in the About tab: CPU usage gauge + memory gauge
  + per-disk usage gauges (deduped macOS APFS duplicates) + network
  interfaces (IPv4, loopback/virtual filtered) with rx/tx bytes.
- Polls `/api/stats/system` every 5s (aligned with backend cache).
- Threshold colors use `info` (blue) mid-tier instead of `warning` (orange).
- Reusable `UsageGauge` component (parameterized icon/label/sub/right).

### Backend Stats Expansion
- `/api/stats/system` now returns `cpu_usage` (sysinfo 2-sample),
  `disks` (per-disk total/used/available), and `networks` (per-interface
  name/IP/MAC/rx/tx). Flattened to top-level `data.*` for frontend access.

### UI Fixes
- **Portal dialog click bubbling**: UnifiedFormDialog now stops click
  propagation on portal content + overlay, preventing dialog taps (✕, Close)
  from reaching ancestor handlers like table row onRowClick.
- Card style consistency: Agent + Device preference cards match the standard
  pattern (icon, space-y-4, SelectTrigger width).
- About tab: removed redundant instance-manager entry (duplicated TopNav's
  InstanceSelector).

---

## [0.9.12] - 2026-07-27

Agent hardening + security fixes + data integrity + test infrastructure.
50+ commits across all subsystems, informed by a systematic audit of
NeoMind against mainstream agent frameworks (OpenHands, LangGraph,
smolagents, Letta, Mem0, OpenClaw, Hermes) and a full codebase scan
(devices, rules, core, API, storage, frontend).

### Agent Loop
- **StopReason enum** — every loop exit now carries a typed reason
  (NaturalCompletion / MaxRounds / Stuck / AllDuplicate / LlmError /
  Cancelled). The journal records it so the agent learns why it stopped.
- **StuckDetector** (OpenHands-inspired, 5 patterns) — catches repeated
  action+observation, repeated errors, A-B-A-B ping-pong, monologue loops,
  and context-overflow loops. Wired into both Loop A (scheduled) and Loop B
  (chat).
- **Graceful exit** — removed the `max_rounds += 10` continuation hack;
  the post-loop Phase 2 summary now synthesizes a final answer at the real
  round cap.
- **AllDuplicate break** — when all tool calls are cross-round duplicates
  and results already exist, breaks to Phase 2 instead of burning rounds.
- **MockLlmRuntime** (`test-utils` feature) — scripted per-call responses,
  call recording, usable from integration tests. Closes the gap that forced
  pure-logic-only testing.
- **Behavior tests** — deterministic end-to-end loop tests (natural
  completion, AllDuplicate, max-rounds graceful exit) without a real LLM.

### Security
- **Logout actually invalidates sessions** — was a no-op (returned 200 but
  left the token valid for 7 days). Now extracts the bearer token from the
  Authorization header and calls `logout()`.
- **Password changes + user deletions persist to redb** — were in-memory
  only; silently reverted on restart. Deleted admins resurrected from disk.
- **JWT secret persisted** — was regenerated on every restart (all users
  logged out). Now: env var > file (`data/.jwt_secret`) > generate + persist.
- **Extension manifest id path-traversal** — `id: "../../etc/cron.d/x"`
  could write outside the install dir. Now rejects `..`, `/`, `\`, NUL.
- **Extension zip-bomb defense** — caps per-file (200MB), total (500MB),
  and file count (10K) on `.nep` extraction.
- **Shell policy deny-list** (both loops) — `rm -rf /`, `dd of=/dev/`,
  `mkfs`, `curl|sh`, fork bomb, destructive `neomind` CLI commands blocked
  before execution. Code-enforced (not just prompt advisory).
- **SSRF protection** — instance test endpoint blocks loopback / cloud
  metadata IPs.

### Data Integrity
- **Transform non-numeric outputs** — string values (OCR text, labels,
  decoded payloads) were hashed to a bogus float (`chars().sum() % 10000`)
  and stored as `MetricValue::Float`, indistinguishable from real readings.
  Now stored as `MetricValue::String`.
- **Stubbed Pipeline/Fork/If** — returned `Ok(0.0)` placeholder metrics,
  silently reporting success. Now return `AutomationError::TransformError`.
- **Rules `condition_since` persisted** — `for_duration` elapsed accumulation
  was lost on restart, causing premature/missed triggering. Now persists on
  every state transition.
- **Rules cooldown refund** — if ALL actions fail, the cooldown is refunded
  so the rule retries on the next match instead of waiting the full window.

### Reliability
- **EventBus HOL blocking fixed** — extension event dispatch used
  `sender.send().await` sequentially; one slow subscriber stalled all.
  Now `try_send` (non-blocking, drops on full with warn).
- **block_in_place panic on Tauri** — extension registration used
  `block_in_place(Handle::current().block_on(...))` which panics on
  current-thread runtimes. Now `tokio::spawn` (fire-and-forget).
- **MemorySnapshot mutable** — agent memory writes were invisible until next
  session (OnceLock frozen). Now re-reads on each user message.
- **Scheduler priority** — agent priority field (0-255) was stored but
  ignored (FIFO scheduling). Now sorted by priority at the concurrency limit.
- **Webhook rate-limit lock** — write lock + full `retain()` scan on every
  request. Now: retain only when map >1000 entries; per-entry staleness
  check for expiry.
- **Device telemetry routing** — `find_device_by_telemetry_topic` was O(N)
  linear scan on every MQTT publish. Now O(1) via `topic_index` DashMap
  with fallback scan (auto-repairs stale entries).
- **metric_cache sweep** — unbounded growth from phantom devices on
  long-running edge boxes. Periodic sweep every 5 min drops entries >30 min.
- **client_id_cache cleanup** — rotating MQTT client_ids leaked forever.
  Now removed on ClientDisconnected.
- **Mutex poison recovery** — `device_status_emitter` used
  `.lock().expect("poisoned")`; now `unwrap_or_else(|e| e.into_inner())`.
- **Sessions reaper** — expired JWT sessions accumulated in the in-memory
  HashMap. Now piggyback `retain()` sweep on each login.
- **Device storage write failures** — `let _ = storage.save_device(...)`
  silently swallowed errors. Now logs at `error!` level.

### Performance
- **Regex cached** — `ComparisonOperator::evaluate_str` recompiled regex on
  every condition evaluation. Now cached via `OnceLock<RwLock<HashMap>>`.
- **Dashboard `.shallow`** — two large object selectors in VisualDashboard
  were missing the `shallow` equality fn, causing re-renders on every store
  mutation.
- **Prompt cache-friendly** — `{{CURRENT_TIME}}` moved from prompt top to
  end, so the entire stable prefix is reusable by prefix-caching backends.

### Frontend
- **Stale API_BASE** — `useExtensionLifecycle` captured `getApiBase()` at
  module load; remote-instance switch still hit the old backend. Now dynamic.
- **WS reconnect jitter** — pure `2^n` backoff → multi-tab thundering herd.
  Now `× (0.5 + Math.random() × 0.5)`.
- **sessionSlice race** — `loadSessions` didn't set `sessionsLoading: true`
  at start; `loadMoreSessions` could fire concurrently.
- **JWT error handling** — removed aggressive `window.location.reload()`;
  aligned with `events.ts` (disconnect, let 401 interceptor handle redirect).
- **dataPushSlice dedup** — no loading guard → concurrent double-fetches.
- **frontendComponentSlice fetching flag** — `shouldFetch` ignored in-flight
  state → concurrent `fetchInstalled` calls.

### Tool Configuration
- **`allowed_tools` exposed end-to-end** — `AgentToolConfig` existed in
  storage and `filter_tools` honored it, but the API hardcoded `None` and
  the UI didn't expose it → every agent saw all ~12 tools. Now wired
  through create/update handlers + `AgentDetailDto`.
- **`enabled` defaults to true** — was a required field (400 on partial
  payloads); now `#[serde(default = "default_true")]` + honored in
  `filter_tools` (`enabled: false` → no tools).

### Documentation
- **CLAUDE.md gotcha #8 corrected** — read-side truncation was 300+800, not
  "600 total".
- **Stale MemoryScheduler comment removed** — claimed "periodic extraction"
  that doesn't exist.

### Pre-release regression sweep
A full `v0.9.11..HEAD` regression audit (fan-out review + manual verification)
surfaced and fixed eight issues before tagging:
- **BMP/TIFF image decode** — the base64 magic-prefix fast-reject whitelisted
  only JPEG/PNG/GIF/WebP, so BMP/TIFF images were rejected before decode and
  stored as raw base64 (never rendered). Prefix list now matches
  `detect_extension`.
- **Stale telemetry-topic routing** — the `topic_index` reverse-index wasn't
  invalidated when a device's `telemetry_topic` changed, so orphan messages on
  an old topic were routed to a device that no longer subscribed. The read path
  now verifies the device's current topic still matches.
- **Image retention disk leak** — CLI-materialized images named by content hash
  had no parseable timestamp, so retention skipped them forever. Falls back to
  mtime for unparseable filenames.
- **JWT secret file permissions** — persisted `data/.jwt_secret` was world-
  readable (0644); now 0600.
- **delete_user atomicity** — mutated memory before the DB write; on DB failure
  the user vanished from the list only to resurrect on restart. Now persists DB
  first (mirrors `change_password`).
- **Sessions reaper grace** — evicted sessions at `expires_at` with no grace,
  while JWT validation grants 30s skew; a login-triggered reap could revoke a
  still-valid token. Now honors the same skew.
- **Cooldown retry flood** — the all-actions-failed cooldown refund had no
  backoff, so an Execute-only rule on a high-rate stream re-fired on every data
  point. Now refunds only on the first consecutive failure (transient failures
  still retry immediately); repeat failures pace at the cooldown window.
- **Backend-unavailable overlay UX** — the WebSocket gave up permanently after
  ~140s when never connected (false-positive on a slow-booting edge box,
  contradicting the slow-startup patience added earlier) and the overlay
  flashed on every transient error. Now never gives up (keeps slow-polling) and
  surfaces never-connected via a `gaveUp` flag.

---

## [0.9.11] - 2026-07-22

Security hardening + edge (aarch64 / RK3576) readiness + the reliability
tail of 0.9.10's silent-failure audit. The headline is closing the
CRITICAL wasmtime aarch64 sandbox escape — the sandbox every ARM board
we ship to runs untrusted extension code inside.

### Security
- **wasmtime 26 → 36** — fixes RUSTSEC-2026-0096, a CRITICAL (9.0) aarch64
  Cranelift sandbox escape. Crossed 10 major versions but the port was a
  2-line change (drop the redundant `component-model` feature + remove the
  now-deleted `static_memory_maximum_size` knob; the core embed API is
  stable). The official extension marketplace ships zero prebuilt WASM
  extensions (all 26 are native binaries), so the blast radius is limited
  to users who compile their own wasm extensions.
- **boa_engine 0.17 → 0.21** — fixes RUSTSEC-2024-0444 (AsyncGenerator
  DoS in the transform JS engine). The 0.20 Realm refactor needed three
  mechanical adaptations (Context lifetime removed, FunctionObjectBuilder
  takes `&Realm`, `to_json` returns `Option`); 19 transform tests pass.
- **rumqttc 0.24 → 0.25** — unifies rustls 0.22 → 0.23 across the MQTT
  stack (devices were on 0.22, data-push on 0.23). Zero breaking changes.
  webpki 0.102 (4 advisories) remains — rumqttc 0.25.1 pins it directly,
  upstream-blocked; re-checked on each rumqttc release.
- **rustls CryptoProvider installed at startup** — `neomind-api`'s reqwest
  uses a `-no-provider` rustls build, which doesn't auto-select a crypto
  provider. `ring` is now enabled and `CryptoProvider::install_default()`
  runs in `start_server`, fixing a startup panic on TLS-using builds.
- **CI cargo-audit gate** — CI now fails on new advisories so debt can't
  silently accumulate; evaluated-and-deferred ones are `--ignore`d with a
  reason and a re-check trigger (webpki upstream-blocked, protobuf
  output-only / not exploitable).
- **Logout actually revokes the JWT** — `logout` now removes the server
  session and `validate_token` checks the sessions map, so a logged-out
  token is invalid immediately instead of being accepted until expiry.

### Reliability / silent-failure
- **No more force-seeded "Default Ollama"** — fresh installs no longer
  create a `Default Ollama ministral-3:3b` backend that looks configured
  but always fails (the box has no such model). Users add their own
  backend; the active runtime returns "No active LLM backend configured"
  instead of a phantom. Existing installs keep the stale row — delete it
  in the UI.
- **EventBus no longer drops events silently** — a slow subscriber used to
  lag with only a debug log (FilteredReceiver logged nothing at all).
  Receivers now count dropped events, warn on lag, and expose
  `dropped_count()`.
- **Auto-onboard is bounded** — the auto-registered device_id is
  sanitized and the uplink sample is capped (2 MiB), so a malformed or
  huge first payload can't pollute the registry or exhaust memory.

### Edge / aarch64 (RK3576)
- **Concurrency env overrides + target-cpu** — `NEOMIND_MAX_CONCURRENT`,
  `NEOMIND_PER_BACKEND`, and `NEOMIND_TOOL_CONCURRENCY` (all validated
  ≥1) let ops tune the scheduler to a board's cores; `.cargo/config.toml`
  sets `target-cpu=cortex-a72` for aarch64-unknown-linux-gnu builds.
- **install.sh rate-limit fix** — resolving "latest version" via the
  GitHub API hit 403 on shared NAT IPs (60 req/h). Switched to the
  `/releases/latest` 302-redirect endpoint, which is not rate-limited.
- **Docker native arm64 runner** — arm64 images now build on a native
  runner (no QEMU) and are merged into a multi-arch manifest, so they're
  fast and binary-correct.

### Added
- **`neomind upgrade` + `neomind uninstall`** — the CLI can now
  self-manage on Linux/systemd: `upgrade` pulls the latest release binary
  and restarts the unit; `uninstall` removes the binary, unit, and data
  dir.

### Changed
- **Auth-flow UI unified** — login + both setup steps now share a single
  brand-orange honeycomb background (extracted to `HoneycombBackground`),
  a floating top-right language switcher (frees vertical space and stops
  the setup page scrolling when the form is short), and a common card
  style (`backdrop-blur-xl` + `color-mix`, lighter shadow). The honeycomb
  renders invisible on first paint — base opacity lives on the cell class,
  not the keyframes, fixing the FOUC where every cell flashed solid orange
  before the breathe animation started.
- **macOS app icon** — squircle reduced to ~80% of the canvas; macOS does
  not auto-mask Tauri's icns, so the icon must carry its own rounded
  corners (a square fill renders as a flat square, which is worse).
- **Instance switch fail-fast** — a dead backend is detected in <100 ms
  before any localStorage write or reload, lands on an error overlay with
  a single Cancel, and reverts instantly; the login instance picker shows
  live online/offline dots per backend.

## [0.9.10] - 2026-07-21

Agent quality + reliability. After three plumbing-hardening releases
(0.9.7–0.9.9), this one returns to the differentiator — the local AI
agent — fixing silent-degradation paths across the HTTP chat path, the
event-agent runtime, telemetry persistence, and the camera image-analysis
pipeline.

### Fixed
- **HTTP chat is now multi-round** — `POST /api/sessions/:id/chat` called
  the single-round `process_message` (one LLM call, tool results never fed
  back), so any HTTP client silently degraded to a single-round agent. It
  now consumes the same ReAct event stream as WebSocket (tool results fed
  back each round) and aggregates `AgentEvent`s into `ChatResponse` — the
  gap that cost eval 43.5 points purely on transport (HTTP F → WS B).
- **Telemetry no longer lost on flush failure** — `flush_buffer` drained the
  write buffer before writing, so a failed redb write permanently lost those
  points (disk full, IO). Failed batches are now re-queued for the next
  flush, bounded by a hard cap so a persistent failure can't grow memory.
- **Agent execution history no longer grows unbounded** — `cleanup_executions`
  existed but was never scheduled; executions now prune every 6h (>30 days,
  matching messages).
- **Greeting/confirmation fast-path no longer misfires** — `starts_with`
  matched substantive messages ("ok here's my question…" → "OK!";
  "ok, create a device" short-circuited without acting). Now exact match.
- **Stream errors no longer poison the next turn** — a partial buffer
  (possibly mid-tool-call JSON) was saved as the assistant message on
  stream error. Now persisted only when it looks complete.
- **Event-agent vision misconfiguration is surfaced** — a camera event-agent
  whose active LLM lacks vision silently analyzed text-only. Now logged at
  error level and the LLM is told to state the limitation in its findings.
- **Vision tool no longer wastes a round on a fake-multimodal active backend**
  — dedicated VLMs are now preferred over the active chat backend (a text
  model wrongly marked multimodal burned a round before health-tracking
  demoted it).
- **Extension image tools now get the full image** — a camera metric stored
  as `{image_url: "/api/images/…", image_base64: "<109-byte preview>"}` gave
  extensions either a relative URL they can't fetch (they run in a separate
  process) or a truncated header-only base64 they can't decode — every
  extension image call returned null. `/api/images/` Object URLs are now
  resolved to full base64 in the data collector; sub-threshold fragments
  are omitted.
- **Update prompt no longer re-appears after updating** — the post-update
  version check read `app.config().version`, which can return empty in some
  Tauri 2.x builds, making the comparison always find an "update" so the
  dialog re-popped on every launch once the localStorage marker was
  consumed. Now uses the compile-time `CARGO_PKG_VERSION` and logs
  current vs remote for diagnosis.
- **Docker image builds again** — the multi-stage build had three latent
  breakages (docker.yml only runs on tag push, and no tag had been pushed, so
  CI never caught them): the `rust:1.85-alpine` pin was stale (Cargo.lock deps
  need rustc ≥1.89 — rmqtt-net, wide, time), `rust:*-alpine` ships gcc but not
  `make` so tikv-jemalloc-sys's C build died late, and `.dockerignore` used
  `target/` (root-only) so `web/src-tauri/target` (~22GB) leaked into the build
  context. Fixed: `rust:1.92-alpine` (matches rust-toolchain.toml), `apk add
  make`, `**/target/`. The glibc bare-metal release had masked the first two.
- **Data export writes CSV instead of xlsx** — the security hardening that
  removed the high-CVE `xlsx` dep missed a dynamic `await import('xlsx')` in
  the export dialog (static-import grep blind spot), breaking the frontend
  `tsc` build. Export now emits CSV (opens in Excel, zero dependency),
  completing the dep removal that change intended.
- **Frontend dependency vulnerabilities cleared** — `npm audit fix` removed
  the 4 production-path advisories (picomatch HIGH ReDoS/glob-injection,
  postcss CSS-stringify XSS, react-router open-redirect via `//path`).
  Production-path npm audit is now 0; remaining hits are dev-only
  (vitest/vite-node) and don't ship. Rust-side advisories (wasmtime, boa,
  rustls-webpki, protobuf) are major-version ports, tracked for 0.9.11.
- **HTTP chat now persists conversation history** — the multi-round rewrite
  consumed the event stream but never saved the turn (WS saves on disconnect),
  so HTTP/CLI/3rd-party chat forgot every turn on server restart. Now calls
  `persist_history` after the stream completes.
- **HTTP chat now honors images + page context** — the rewrite dropped
  `req.images`/`page_context`, so a REST vision client silently degraded to
  text-only. Now branches on images (multimodal stream) and prepends page
  context, matching the WS path.
- **Telemetry flush isolates poison points** — on a failed batch write, points
  are retried per-transaction so a single undecodable/oversized payload no
  longer blocks fresh writes for that metric forever. `write_count` also no
  longer double-counts re-queued points on retry.
- **Image junk-filter applied consistently** — the <1 KB base64 omission now
  also covers `/api/images/` URL resolution (both branches), so a header-only
  frame stored under `/api/images/` no longer feeds extensions undecodable bytes.
- **Agent-execution cleanup no longer scans at startup** — the periodic
  cleanup's first tick (immediate) is skipped, avoiding a full-table deserialize
  during boot against the backlog this cleanup exists to clear; cleanup
  failures are now logged instead of silently dropped.
- **About page shows the real version** — `get_app_version` uses compile-time
  `CARGO_PKG_VERSION` (was `app.config().version`, which returns None/"unknown"
  in some Tauri 2.x builds).

### Added
- **Pre-built Docker image on GHCR** (`ghcr.io/camthink-ai/neomind:<version>`,
  amd64 + arm64) published on each release — customers can `docker compose pull`
  instead of building from source. The ARM image sets `JEMALLOC_SYS_WITH_LG_PAGE=16`
  so it doesn't crash on 64KB-page hosts (Raspberry Pi 5 / Jetson), matching the
  bare-metal ARM release fix.
- **`neomind device history --limit <N>`** — caps data points per metric
  (the API already supported `limit`; the flag was missing, so `--limit 20`
  errored).
- **`rule create` / `agent create` errors ship worked examples** — bare
  "Invalid JSON" / "Focused mode requires --resources" gave the agent
  nothing to self-correct from; they now include copy-pasteable examples.
- **HTTP chat honors `backend_id` + `selected_skills`** (previously dropped)
  and exposes `HTTP_CHAT_TIMEOUT_SECS` (default 300s, matching the global
  agent execution budget — the old 120s cap was too tight for multi-round
  ReAct with a thinking model).

### Changed
- HTTP chat timeout: 120s → 300s (`HTTP_CHAT_TIMEOUT_SECS`).
- Greeting/confirmation matching: prefix → exact.

## [0.9.9] - 2026-07-17

A consolidation release hardening 0.9.8's image-URL storage and data-push
reliability, plus fixes surfaced by a 0.9.4→0.9.8 review.

### Fixed
- **store_raw now reaches upgraded installs** — the per-device-type `_raw` skip
  (0.9.8) never applied to existing installs because the builtin template
  version wasn't bumped; cameras kept writing `_raw` into telemetry. Bump so
  the seeder rewrites them.
- **Image URLs are no longer enumerable** — `/api/images/<dev>/<metric>/<ts>.ext`
  had a linearly-guessable timestamp on the public route. Now
  `<ts>_<content-id>.ext` (v5 of the bytes: same image → same file/idempotent,
  not guessable from outside).
- **Image retention no longer leaks `{ts}_{n}.ext` files** — collision-named
  files weren't parsed by cleanup and leaked forever.
- **Webhook 429/503 backs off instead of cascading** — rate-limited responses
  now honor `Retry-After` (or a long default) instead of the aggressive
  exponential backoff that hammered a throttled endpoint.
- **Webhook self-loop guard** — reject push targets whose URL points at this
  server's own ingestion endpoint (would loop forward→ingest→forward).
- **Virtual metrics no longer double-delivered to wide filters** — transform's
  double-publish made `*`/`device:*` deliver each virtual metric twice; deduped
  per target within a short window.
- **`.nep` downloads pick the right hardware variant** — jetson/cuda installs
  got the CPU build (variant selection was skipped on the .nep branch); also
  verify package SHA256 before install (was only checking the ZIP magic).
- **MQTT `$SYS` survives a `#` device filter** — root wildcards no longer dedup
  away broker presence subscriptions (broke external-broker transport state).
- **Temp files cleaned on download write/flush failure** (was leaking up to
  max_size on disk-full/quota).
- **Data Explorer export bundles images stored as `/api/images/` URLs** (since
  0.9.6 these exported as just the URL string, not image bytes).

### Changed
- Image-URL tests serialized (`serial_test`) — they set `NEOMIND_DATA_DIR` via
  a process-global env var and raced under the multi-threaded test runner.

## [0.9.8] - 2026-07-16

Device image storage reliability (the headline), per-device-type raw-metric
storage, telemetry memory tuning, delivery-history UX, plus data-push
reliability, a nested batch format, and a real-data test send.

### Fixed

- **Device image loss / "image not found" on download** — the real root cause
  of the reported "image corruption under dense reporting". The image-retention
  cleanup task interpreted the image filename timestamp as **milliseconds**, but
  `save_image_binary` writes **seconds** (ingest adapters pass `now.timestamp()`).
  A brand-new image (ts ≈ 1.75e9 s) parsed as 1970-01-21 — always older than the
  cutoff — so cleanup deleted **every image, including just-uploaded ones**, while
  the telemetry DB still held the `/api/images/` URL; downloads then returned
  `404 image not found`. Cleanup now compares in seconds, matching the filename
  unit, so existing second-granularity files are no longer mass-deleted.
- **Concurrent image-write corruption** (secondary, latent hazard in the same
  path). `save_image_binary` derived both the temp file (`.tmp.<ts>`) and the
  target (`<ts>.<ext>`) from the timestamp alone; two same-second saves shared a
  single temp file and the non-atomic `fs::write` interleaved/truncated bytes,
  producing corrupt images. Each write is now staged in a unique
  `tempfile::NamedTempFile` and atomically `persist_noclobber`-ed into place,
  with an idempotency check so the same frame saved twice (storage + event bus)
  resolves to one URL.
- **Duplicate pushed metrics** — the internal MQTT broker client subscribed to
  `#` AND per-device telemetry topics, so rumqttc delivered each uplink once per
  matching subscription (twice) and every metric was pushed twice (16 events
  instead of 8). Overlap is now deduped on both the initial subscription list
  and the dynamic per-device subscribe paths.
- **Batch splitting** — the batch flush timer was set once at task start, so
  after an idle period its deadline was already in the past and `sleep_until`
  fired immediately, splitting a single uplink into spurious small batches
  (e.g. `count:7` + `count:1`). The timer now restarts on the first event of
  each new batch.
- **Virtual metrics not forwarded** — transforms published their output events
  only under `transform:{id}:`, but the source picker / telemetry dual-write
  exposes them under `device:{id}:virtual.*`. A data-push target filtering on
  the device namespace never matched, so virtual metrics (OCR/vision outputs,
  etc.) were silently dropped. Transforms now also publish a
  `device:{id}:virtual.*` DeviceMetric (`is_virtual`, feedback-safe), so
  device-namespace filters forward them.
- **`_raw` whole-payload dump** is dropped from push output (huge for cameras,
  redundant with structured metrics).
- Removed the always-null `metadata` field from push payloads (the EventBus
  `EventMetadata` was discarded and never populated).
- **Delivery history** now sorts newest-first by `created_at` (the table is
  keyed by UUID, so iteration order was unrelated to recency).
- Test-send auto-sampling skips `_raw`/`ts` but keeps `virtual.*` (extension/
  transform outputs are valid business data).

### Added

- **Per-device-type `store_raw`** (`DeviceTypeTemplate.store_raw: Option<bool>`)
  controls whether the `UnifiedExtractor` emits the `_raw` metric (full payload
  snapshot). Precedence: template > extractor config (default `true`). NE301 /
  NE101 cameras ship `store_raw: false`, so their telemetry no longer redundantly
  stores the full base64 image as `_raw` — the image is already kept as
  `/api/images/...` via the dedicated image metric.
- **Delivery-history payload copy & preview** — the payload column in
  `DeliveryHistoryPanel` gains per-row Copy + Preview buttons; Preview opens a
  nested dialog showing pretty-printed JSON, byte count, and copy.
- **Nested batch payload format** for push targets (`BatchConfig.format`:
  `flat` | `nested`, default `flat`). Nested groups events by source into
  `items[].{source_type, id, data}`, splitting the source_id field on `.` to
  rebuild the object nesting that ingestion flattens (`device:9999:values.devName`
  → `data.values.devName`). Backward compatible — existing targets stay flat.
- **Real-data test send** — `POST /api/data-push/:id/test` now sends the latest
  metric for a bound source (falling back to the fixed sample when nothing is
  bound/found). Telemetry is wired into `PushManager` via `new_with_telemetry`.

### Changed

- **Telemetry redb cache capped** to shrink production RSS. redb 2.6.3 defaults
  to a 1 GiB per-DB page cache; `telemetry.redb` is the only store large enough
  to fill it (~916 MB anonymous heap, the dominant contributor to RSS ~2.4 GB).
  Capped via `NEOMIND_TELEMETRY_CACHE_MB` (default 256 MiB); the OS page cache
  backs reads regardless, so read perf is largely preserved while moving the
  cache from non-reclaimable heap to reclaimable page cache. Target: RSS
  ~2.4 GB → ~1.7 GB.
- Batch Aggregation UI gains a Payload Format dropdown, visible field labels,
  and description/hint text (zh/en).

## [0.9.7] - 2026-07-15

Hotfix for the 0.9.6 ARM64 server startup crash.

### Fixed

- **ARM64 server crash on 16 KB / 64 KB page-size kernels** (e.g. Raspberry Pi 5).
  The 0.9.6 jemalloc global allocator was compiled with a fixed 4 KB page size, so
  on any ARM64 system whose kernel page size is larger (Pi 5 = 16 KB; some ARM64
  servers such as Kunpeng/Graviton/Ampere = 64 KB) jemalloc aborted at startup with
  `<jemalloc>: Unsupported system page size` and the server could not start. Builds
  jemalloc with a 64 KB page size (`JEMALLOC_SYS_WITH_LG_PAGE=16`), which covers
  4/16/64 KB hosts — jemalloc only requires compiled page ≥ system page, so the same
  binary runs everywhere. Linux server only; desktop, macOS, and x86_64 were
  unaffected. (#11)

## [0.9.6] - 2026-07-15

Image metric URL storage migration plus cross-boundary hardening and on-disk
file-lifecycle fixes.

### Added

- **Image metric URL storage** — image data (base64, ~50 KB-MB per data
  point) is now stored as files on disk (`data/images/<device>/<metric>/<ts>.<ext>`)
  with only a short URL (`/api/images/...`, ~50 bytes) kept in the telemetry
  database. This reduces `telemetry.redb` size by ~1000× for image-heavy
  deployments and eliminates multi-second telemetry queries that returned large
  base64 payloads.
  - **Ingestion fork conversion**: Binary → save file → URL string, passed to
    both storage and EventBus (single conversion point, guaranteed consistency).
  - **Authenticated image serving**: `GET /api/images/*path` (requires login,
    cookie-based auth for dashboard `<img src>`).
  - **Agent vision compatibility**: `image_utils::resolve_image` and
    `data_collector::extract_image_data` resolve `/api/images/` URLs → read file
    → base64 for LLM vision input. Old base64 data still works.
  - **Transform compatibility**: `find_image_data` resolves URLs → file → base64
    before injecting into JS sandbox.
  - **Image file retention**: `cleanup_expired_images()` scans `data/images/` by
    filename timestamp, deletes expired files + empty directories, synchronized
    with telemetry `image_retention` (default 72h).
  - **Retention sync fix**: `value_looks_like_image()` now recognizes
    `/api/images/` URLs so telemetry records are deleted at `image_retention`
    (not `default_retention`), preventing a 404 window where records outlive
    files.
  - **Backward compatible**: old base64 telemetry data continues to display and
    is naturally cleaned by retention. No migration needed.

- **jemalloc global allocator (Linux only)** — replaces glibc malloc to fix
  per-thread arena fragmentation that caused server RSS to climb 4-6 GB over
  days. jemalloc packs allocations tightly and returns freed pages to the OS
  promptly. macOS and Windows use their own allocators (no glibc) so they're
  unaffected. `#[cfg(target_os = "linux")]` gates both the allocator and the
  dependency.

### Fixed

- `json_to_metric_value` now short-circuits `/api/images/` URLs to
  `MetricValue::String` (prevents accidental base64 re-decoding).
- `adapter.rs convert_metric_value` Binary→base64 kept as documented fallback
  (ingestion fork converts Binary→URL before reaching adapter).

- **Image URL storage — completed cross-boundary resolution.** Several
  consumers of image metrics still expected base64 and silently mishandled
  the `/api/images/` URL form. All now resolve through the centralized
  helpers `image_storage::{read_internal_image_url,
  resolve_internal_image_to_data_url}`:
  - **Extension commands**: image args resolve to raw base64 before crossing
    the extension process boundary (extensions are a separate process and
    can't read hostless paths; previously failed with "Invalid base64").
  - **Device command downlink**: command params carrying `/api/images/`
    resolve to base64 data URLs before rendering, so external devices receive
    usable bytes (mirrors the data-push outbound fix).
  - **Chat `$cached:` references**: `LargeDataCache` recognizes `/api/images/`
    URLs, so vision-tool chaining via cached (≥32 KB) tool results still feeds
    vision tools the actual bytes instead of a raw JSON string.
  - Centralized the URL→bytes / URL→data-URL read (with symlink-escape /
    20 MB / magic-byte guards), replacing scattered local readers.
  - data-push resolves `/api/images/` after the source filter, avoiding
    resolution for sources that won't be delivered.
  - Ingestion now converts base64-**string** image payloads (not just
    `Binary`) to `/api/images/` URLs.
  - **Unpadded / whitespace-containing base64 now decodes** (e.g. NE301 cameras
    emit standard-alphabet base64 with no `=` padding, `len % 4 != 0`). The
    strict `STANDARD` decoder rejected these ("Incorrect padding") and the
    `URL_SAFE_NO_PAD` fallback used the wrong alphabet, so such images were
    left stored as raw base64 instead of URLs. `try_decode_base64_image` now
    strips whitespace + padding and decodes via `STANDARD_NO_PAD`.
  - Frontend: all image preview/download components recognize `/api/images/`
    URLs (prepend server origin; fetch-as-blob for download).

- **Image file lifecycle:**
  - Unregistering a device now purges its `data/images/<device>/` directory
    (previously lingered until age-based cleanup, up to `image_retention`).
    Path-component validation + canonicalize guard prevent traversal/symlink
    escape; best-effort, never blocks unregister.
  - `cleanup_expired_images` reclaims stale `.tmp.*` temp files left by a
    crashed `save_image_binary` (previously never collected — slow disk leak).
  - `detect_content_type` no longer flags a result as image merely for
    mentioning `/api/images/` in prose (e.g. an error message); requires a
    bare URL or a JSON string value, avoiding false vision auto-injection.

### Changed

- `getServerOrigin()` is computed per call (dropped the memoized cache) to
  avoid stale-origin risk on instance switch.

## [0.9.5] - 2026-07-13

### Added

- **Extension hardware variant selection (CUDA / Jetson)** — the extension
  marketplace now auto-selects a CUDA/Jetson-specific build when the host
  matches, falling back to the generic OS+arch build, then to wasm.
  - Detection order: `NEOMIND_EXTENSION_VARIANT` env override
    (`cpu|cuda|jetson`) → `/etc/nv_tegra_release` (Jetson, checked first) →
    `nvidia-smi` (CUDA) → CPU. Jetson is checked before CUDA so a Jetson
    with `nvidia-smi` present is not misclassified.
  - New `crates/neomind-core/src/extension/accel.rs` is the single source
    of truth (`Variant`, `fallback_keys`, `detect_variant` with `OnceLock`
    caching + best-effort degradation). `select_build_key` in
    `install_from_marketplace_handler` resolves
    `linux-aarch64-jetson` → `linux-aarch64` → `wasm`.
  - **Zero regression** — variant discrimination lives only in marketplace
    `metadata.json` `builds` keys and release filenames; the `.nep`
    internal `manifest.binaries` key stays the plain OS+arch (e.g.
    `linux_arm64`), identical for CPU and Jetson builds. Pure-wasm and
    pure-native extensions behave exactly as before; manual `.nep` upload
    is unaffected.
  - End-to-end Jetson auto-download additionally requires the marketplace
    to publish a `linux-aarch64-jetson` entry in `metadata.json` `builds`
    (NeoMind-Extensions side). Until then Jetson devices fall back to the
    CPU build, equivalent to today's behavior.

- **Extension README on the marketplace detail page** — the "View Details"
  dialog now renders the extension's `README.md`. New best-effort endpoint
  `GET /api/extensions/market/:id/readme` proxies the marketplace README
  and returns `{ content: null }` when absent (so the section is simply
  hidden, never an error). README is rendered with `react-markdown` + GFM;
  relative links/images are rewritten to absolute GitHub raw URLs so
  screenshots and doc links load. Loads asynchronously, never blocks the
  detail view.

### Fixed

- `find_nep_binary` match arms in `neomind-core::extension::loader::native`
  used hyphen keys (e.g. `"linux-arm64"`) while `detect_platform()` returns
  underscore (`linux_arm64`), so every arm was dead code. Aligned the arms
  to underscore; no behavior change for standard packages (the default
  branch already returned the correct directory).

- **Marketplace download/upload no longer buffer the whole package in memory
  (OOM fix)** — both paths used `read_to_end`/`bytes()`, so a large `.nep`
  (e.g. paddle-ocr-v6 + CUDA ORT, hundreds of MB) peaked at ~3× package size
  in RAM and OOM'd edge devices. The 0.9.5 upload-ceiling bump didn't help —
  it raised the body limit, not the in-memory buffering.
  - Downloads (`marketplace install`) stream the body to a temp file
    (`bytes_stream`), enforce a 1 GB cap (Content-Length + running byte
    counter), and extract via `install_from_file` (File-backed `ZipArchive`).
  - Uploads (`load` + `install`) stream-hash the file and read the manifest
    via a File-backed archive instead of `read_to_end`.
  - All zip entry extraction switched from `read_to_end` to `std::io::copy` /
    chunked copy — the original bug, surfaced by a memory-footprint test.
  - New `MAX_EXTENSION_DOWNLOAD_SIZE = 1 GB`; upload body limit unchanged at 512 MB.
  - Verified by `#[ignore]` memory tests: a 150 MB package spikes RSS by
    **0.8 MB** (download) / **2.2 MB** (upload), vs hundreds of MB before.

### Overview

This release fixes a class of **dark-mode rendering bugs** where many UI
elements were silently invisible, hardens HTTP body-limit handling so
large POST bodies are no longer rejected, raises the extension upload
ceiling for large ML model bundles, and folds timezone selection into
the first-run setup flow.

### Dark-mode transparency (frontend)

- **Root cause** — semantic colors are defined as OKLCH CSS variables
  (e.g. `--muted-foreground`), and Tailwind v3 cannot apply its `/opacity`
  modifier to a bare `var(--x)` color. Every `bg-muted-foreground/30`,
  `bg-background/95`, `ring-foreground/30`, `from-muted/50`, etc.
  **failed to generate any CSS rule**, leaving the element with no
  background → fully transparent. Verified empirically by compiling the
  real config: the broken classes produce no output, while `bg-muted-30`
  / `bg-bg-95` generate correctly.
- **Why dark mode looked worse** — the failures affect both themes, but
  most of these elements (skeleton bars, status dots, the streaming
  cursor, the scrollbar thumb) are meant to be *dim-but-visible*; their
  absence against a dark surface reads as an obvious hole, whereas
  against a light surface it is barely noticeable.
- **Fixes** — every broken `/opacity` usage replaced with a token that
  actually generates:
  - Skeleton loading bars (chat history), the streaming "thinking"
    cursor, off-line / disabled status dots, and the scrollbar thumb →
    solid `bg-muted-foreground` (visible in both themes).
  - Mobile chat input header `bg-background/95` → `bg-bg-95` (predefined
    95% alpha — exact equivalent).
  - Button keyboard-focus ring `ring-foreground/30` → `ring-ring`. This
    also restores the ring that vanished when the earlier
    "ring-ring-flashed-orange" workaround (from when `--ring` aliased
    `--brand`) was switched to the broken `ring-foreground/30`; `--ring`
    has since been redefined to a neutral `foreground@35%`, so `ring-ring`
    is safe again and consistent with the 16 other components using it.
  - Secondary text that used `text-muted-foreground/N` (which silently
    fell back to full-contrast foreground) → `text-muted-foreground`.
  - Gradient fade-outs and the skeleton shimmer mid-stop → predefined
    alpha tokens (`from-muted-50`, `via-muted-30`).
  - Row / element hover washes → solid `hover:bg-muted` /
    `group-hover:bg-muted`.
  - A second pass (the first scan's regex missed predefined alpha tokens
    with digits in the name, e.g. `bg-bg-50`) caught seven more: the
    **login form card** (`bg-bg-50/95` → `bg-bg-50`, the card had been
    transparent over its background glows), the calendar date-range
    highlight (`bg-accent/50` → `bg-accent`), the chat active-session
    timestamp and action-button hovers plus the extension filter count
    badge (`*-primary-foreground/N` → `white/N` — `primary-foreground`
    resolves to white in both themes, and `white` supports the opacity
    modifier), and the dashboard mobile edit-mode overlay
    (`bg-bg-30/20` → `bg-muted-30`; `--bg-30` was never defined). The
    `/opacity` bug class is now at zero across the frontend.

### HTTP body-limit alignment (backend)

- **Root cause** — the global `RequestBodyLimitLayer` (10 MB) was applied
  to the API routes, but axum's `Json` / `Bytes` extractors consult a
  *separate* `DefaultBodyLimit` whose default is 2 MB. Without an explicit
  `DefaultBodyLimit`, large POST bodies (e.g. base64 images sent to
  extension command endpoints) were rejected with **413** even though the
  request layer allowed 10 MB.
- **Fix** — `router.rs` now layers
  `DefaultBodyLimit::max(MAX_REQUEST_BODY_SIZE)` alongside
  `RequestBodyLimitLayer`, so both gates accept the same payload size.

### Extension upload ceiling

- `MAX_EXTENSION_UPLOAD_SIZE` raised from **100 MB → 512 MB** so large ML
  model bundles (e.g. paddle-ocr-v6 with CUDA ORT libraries plus
  multi-tier ONNX models) can be installed via the extension upload
  endpoint without hitting the cap.

### Setup flow

- Timezone is now captured during first-run setup: the browser timezone
  is auto-detected on the account-creation step and saved silently, and
  the completion screen exposes an adjustable timezone selector (saved
  via `PUT /settings/timezone`). Removes the need to visit Settings just
  to set the timezone on first run.
- Setup screens received mobile / layout polish: safe-area insets,
  `viewport-full` sizing, responsive icon and spacing scales, and an
  entrance animation.

---

## [0.9.4] - 2026-07-10

### Overview

This release fixes a long-standing bug where **saved extension
configurations were never reapplied** on reload, crash recovery, or
startup. The three code paths responsible all routed the saved config
through `execute_command(id, "configure", ...)`, but `configure` is a
lifecycle method, not a registered command — so it failed with
"Command not found: configure" on every invocation, and the extension
kept running with its default config.

### Extension config application

- **Root cause** — `configure` is an SDK lifecycle method invoked via
  the dedicated `ConfigUpdate` IPC channel; it is not present in any
  extension's `commands` list. `execute_command` only dispatches
  registered commands, so it silently failed on every reload/recovery.
- **Fix** — all three call sites now use the proper IPC:
  - `reload_extension_handler` (manual reload after config edit)
  - crash-recovery loop in `server/mod.rs` (auto-restart after a
    crash-loop-disabled extension is re-enabled)
  - startup load path in `extension_state.rs` (initial config apply on
    server boot)
- All three paths use `runtime.send_config_update(&id, cfg)`, which
  routes through the runner's ConfigUpdate channel →
  `neomind_extension_configure_json`, matching the hot-reload path
  already used for live config edits.

---

## [0.9.3] - 2026-07-09

### Overview

This release fixes a critical bug where **chat and scheduled agents
could not access base64 image metric data** — the data was silently
truncated to `[image data, 63B]` before reaching the LLM, making it
impossible for the agent to analyze camera snapshots, YOLO output
frames, or any telemetry metric whose value is an image.

The fix introduces a **value-level slim mechanism** that caches large
strings out of the tool-result JSON and replaces each with a
one-sentence natural-language summary containing a `$cached:`
reference. The LLM reads the summary, passes the reference to the
`vision` tool (or any image-aware tool), and the reference is
transparently resolved back to the full binary payload at tool-call
time. No new tools were added — the existing `vision` / `image_edit`
pipeline picks up the cached data automatically.

On the frontend side, the **AI Analyst dashboard component** gets
i18n completeness, real-time progress events, and a streaming-bubble
UX polish.

### Agent image-data slim mechanism

- **Root cause** — CLI's `sanitize_metric_value` truncated any string
  > 80 bytes to 60 chars, then streaming's
  `sanitize_tool_result_for_prompt` stripped `data:image/` URLs
  entirely. Double truncation: the LLM never saw usable image data.
- **`slim_large_strings_in_json`** (new method on `LargeDataCache`)
  — walks the tool-result JSON tree, detects large strings
  (`data:image/` prefix regardless of size, or any string > 64 KB),
  stores each in the cache under a deterministic `path#8hex-hash` key
  (multi-image safe), and replaces the value IN PLACE with a complete
  natural-language sentence:
  `Image data (image/jpeg, 271.4KB) cached as $cached:shell.data.metrics.values.image.value#a1b2c3d4 — pass this reference to the \`vision\` tool's \`image\` argument to analyze the content.`
  Sibling fields in the JSON object are preserved untouched.
- **`SLIM_THRESHOLD_BYTES = 64 KB`** — independent from
  `CACHE_THRESHOLD_BYTES` (32 KB, which gates `store()`). Kept higher
  so that (a) anything slim decides to cache is guaranteed to actually
  be stored, and (b) legitimate large text payloads (compact configs,
  multi-row query results, short logs) still reach the LLM verbatim
  instead of being hidden behind a reference.
- **Chat streaming path** (`stream_core.rs`, `stream_multimodal.rs`)
  — slim runs BEFORE sanitize. After slim, the value is plain text
  (no `data:image/` prefix), so sanitize's own stripping path is
  skipped. The slimmed result is what enters the tool-call-results
  vector and the LLM message history.
- **Scheduled agent path** (`tool_loop.rs`, `tool_result.rs`) —
  per-execution `LargeDataCache` created in `run_tool_loop`.
  `resolve_cached_arguments` runs before `registry.execute_parallel`
  to substitute `$cached:` references in tool-call arguments (same
  function the chat path uses). `process_tool_results` now slims
  before sanitize, mirroring the chat streaming pipeline. Both agent
  execution modes (chat + scheduled) now have fully symmetric
  slim + resolve pipelines.
- **Privacy gate preserved** — the `IMAGE_AWARE_TOOLS` list
  (`["image_edit", "vision"]`) still gates the omitted-field
  auto-inject path. `$cached:` explicit-reference resolution is
  ungated (the LLM intentionally passes the reference), but the
  defense-in-depth "inject even when the LLM omitted image args"
  branch only fires for tools that legitimately consume images.

### CLI image-data passthrough

- **`sanitize_metric_value` exception** — in agent mode
  (`NEOMIND_JSON=1` env var set), strings starting with `data:image/`,
  `http://`, or `https://` now pass through untouched. Previously,
  all strings > 80 bytes were truncated to 60 chars, which (a)
  destroyed base64 image data URLs, and (b) truncated long signed
  HTTP URLs (e.g. pre-signed S3 image links) making them unresolvable.
  Human terminal mode is unchanged — truncation still applies for
  readability.
- **`summarize_image_history`** — `device history` responses are now
  post-processed: for each metric whose sampled values (first / mid /
  last) look like images (`data:image/` prefix or URL ending in a
  known image extension), the full data-point array is replaced with a
  compact summary object containing `count`, `earliest_ts`,
  `latest_ts`, `interval_avg_ms`, `latest_value` (the full data URL,
  preserved so the slim layer can cache it), and a natural-language
  `note` pointing at the `vision` tool. Non-image metrics pass through
  untouched. Prevents 288 × 271 KB ≈ 78 MB responses from flooding
  the agent context.

### AI Analyst component improvements (frontend)

- **Full i18n** — all hardcoded English strings in `AiAnalyst`,
  `AnalystConfigPanel`, `AnalystMessageBubble`, and `AnalystTimeline`
  replaced with `t()` calls. New locale keys added under
  `aiAnalyst.*` in both `en` and `zh` `dashboard-components.json`.
- **AgentProgress / AgentThinking WS events** —
  `useAnalystSession` now handles these real-time event types,
  showing stage-level progress ("Collecting data...", "Analyzing 5
  data points...", "Tool-calling round 2") in the streaming bubble
  while the agent executes. Previously the bubble showed nothing
  until the execution completed.
- **Streaming bubble gap fix** — on `AgentExecutionCompleted`, the
  streaming content and message ID are no longer cleared immediately.
  They persist until the `getExecution` API response arrives, closing
  a blank-bubble gap between the completion event and the result
  fetch.
- **Persistent image dedup** — the timeline's image-enqueue dedup is
  now persistent across rounds (was per-round). Prevents a timing
  race where the `AgentExecutionStarted` WS event arrives before the
  telemetry update, causing the stale previous-round image to
  enqueue first and the fresh image to append right after (two
  images per update).
- **Vision model multimodal badge** — model picker entries in the
  AI Analyst config schema now show an `Eye` icon next to models
  flagged `isMultimodal`, making it visually clear which models can
  process images. The `isMultimodal` field flows through
  `SchemaContext.visionModels` → `useComponentConfigDialog` →
  `business.tsx`.
- **Schema regeneration on async load** — `useComponentConfigDialog`
  now regenerates the config schema when `visionModels` or `agents`
  arrays resolve (previously the schema was built once at dialog-open
  time with empty arrays, leaving dropdowns empty if the fetch
  hadn't completed yet).

## [0.9.2] - 2026-07-07

### Overview

This release ships the **Dashboard Duplicate** feature plus a handful
of smaller fixes that landed alongside it. The headline is a one-click
"Duplicate" action on every dashboard that produces a fully isolated
clone — including a deep copy of any component-owned transforms — so
the original and the copy can be edited or deleted independently
without breaking each other.

The dashboard action UI also gets a small refactor in the same batch:
both sidebar mode and tabs mode now expose per-dashboard actions
through a unified `MoreVertical` ("...") dropdown instead of the
previous row of inline hover buttons (which had grown to five icons
after adding Duplicate).

Rounding out the release are a llama.cpp context-overflow error
message fix, a dialog overflow CSS tweak, and a README refresh for
the extension marketplace.

### Dashboard Duplicate

- **New endpoint `POST /api/dashboards/:id/duplicate`** — server-side
  clone of a source dashboard. The new dashboard gets a fresh UUID,
  the name is suffixed with ` (copy)` (hardcoded English suffix,
  intentionally not i18n'd), `is_default` is reset to `None` (so the
  copy never silently steals default status from the original), and
  `sort_order` is set to `max + 1` to append at the end of the list.
  Emits the existing `DashboardUpdated` event with `action = "create"`
  so all realtime subscribers (WS/SSE) refresh automatically.
- **Component-owned transform deep cloning** — the key isolation
  mechanism. Components can bind transforms two ways: *referenced*
  (user picked an existing transform via the data source picker) or
  *owned* (the component created the transform inline, marked by
  `config._transformId`, and deletes it when the component is
  removed). On duplicate, only **owned** transforms are deep-cloned:
  the clone gets a fresh UUID (`transform_{uuid}`), a fresh
  `output_prefix` (`{sanitized_source}_{8-char-uuid}`, because two
  transforms sharing the same prefix would collide in the
  `extensionMetric: "<prefix>.<field>"` namespace), `execution_count`
  reset to 0, and `last_executed` cleared. All references inside the
  cloned component are rewritten consistently —
  `config._transformId`, `dataSource.transformId`,
  `dataSource.sourceId`, `dataSource.id`, plus
  `dataSource.metricId` / `dataSource.field` get their old-prefix
  portion replaced with the new prefix.
- **Shared references stay shared by design** — device IDs, agent
  IDs, and extension IDs in component data sources are NOT cloned.
  These are global resources (a temperature sensor physically exists
  once), so the duplicated dashboard references the same source.
  User-referenced transforms (no `_transformId` marker) are also
  left shared, matching the user's intent.
- **Frontend integration** — new `duplicateDashboard(id)` store
  action calls the API, runs the response through `fromDashboardDTO`
  (per the snake_case → camelCase dashboard DTO gotcha), appends to
  `dashboards[]`, and calls `recordSelfSync(newId)` so the
  backend's `DashboardUpdated` SSE event doesn't trigger a redundant
  `fetchDashboards()` refetch race. The handler then shows a toast
  and navigates to the new dashboard.
- **Pure logic helpers, fully unit-tested** —
  `new_output_prefix()` (sanitization + UUID suffix, unique across
  calls) and `rewrite_component_transform_refs()` (5-field rewrite
  gated on the `_transformId` ownership marker; no-op when the
  marker is missing or doesn't match) are extracted as pure
  functions and covered by 4 unit tests. `build_duplicate_dashboard`
  (the in-memory clone pipeline with no I/O) adds 2 more tests
  covering the full rewrite path and the `"X (copy)" → "X (copy)
  (copy)"` double-suffix edge case.

### Dashboard action menu unification

- **Sidebar mode (`DashboardListSidebar`)** — replaces the five
  inline hover buttons (Move Up / Move Down / Rename / Duplicate /
  Delete) with a single `MoreVertical` trigger opening a
  `DropdownMenu`. The trigger inherits the same hover-to-reveal
  behavior (`opacity-0 group-hover:opacity-100`) so the row stays
  clean at rest.
- **Tabs mode (`DashboardTabBar`)** — the existing per-tab
  `MoreVertical` dropdown gains a new Duplicate item between Rename
  and Delete. Mobile switcher path also updated.
- **Shared menu structure** — both modes now expose the same 5
  items in the same order: Move Up / Move Down / separator / Rename
  / Duplicate / Delete. Delete keeps the `text-error focus:text-error`
  destructive styling.

### Fixes & polish

- **llama.cpp context-overflow reporting** — `ContextOverflow` errors
  now prefer the server-reported `n_ctx` from the error body over
  the cached `max_context_length()`. The cached value can be stale
  (e.g. server restarted with a different `--ctx-size` but
  capabilities not re-detected) or a theoretical default, which
  previously produced misleading messages like `"11958 < 32000"`
  when the real server-side limit was 8192. Both the non-streaming
  and streaming error paths are updated.
- **`UnifiedFormDialog` overflow** — added `overflow-hidden` to the
  dialog content surface so child widgets no longer bleed past the
  rounded corners on small viewports.
- **README extensions refresh** — the official extensions list in
  both `README.md` and `README.zh.md` is expanded from ~9 entries
  to the current 22 (vision, voice, IoT bridges, utilities),
  reorganized by category.

### Diagnostic log archive download

- **New `GET /api/logs/download?days=N` endpoint** — bundles every
  `neomind.log.*` daily-rotated file under `<data_dir>/logs/` into a
  single in-memory ZIP and streams it back as
  `Content-Disposition: attachment`. Intended for support/diagnostic
  flows: the user picks a time range in Settings → Preferences and
  downloads a zip to email back to the team. Three defense-in-depth
  memory caps on edge devices: 64 MiB per file, 60 files max, 512 MiB
  total.
- **Local-time date filter** — `tracing_appender::rolling::daily`
  names files using LOCAL time, so the filter uses `chrono::Local`
  (not UTC) to match. Off-by-one fix: `days=1` means today only
  (was today + yesterday). The bare `neomind.log` active file
  (no date suffix) always passes the filter.
- **Canonical log path unification** — the Tauri shell now writes
  logs to `<app_data>/data/logs/` (was `<app_data>/logs/`), matching
  `NEOMIND_DATA_DIR` and the API handler's read path. A one-time
  `migrate_legacy_log_dir()` runs at startup to move existing files
  to the new location with a cross-filesystem copy+delete fallback.
  CLI `neomind logs` checks the new path first, keeps the legacy
  path as fallback for ≤0.9.1 upgraders.
- **Frontend** — `DiagnosticDataCard` lives in PreferencesTab (next
  to Data Management, both being operational features), using the
  preferences width convention (`Select w-full sm:w-[180px]` +
  inline `size="sm"` button). `api.downloadLogs` parses JSON errors
  only — raw backend text never leaks to the toast.
- **i18n fix** — pre-existing `updateAvailableWithVersion` had
  single-brace `{version}` which i18next renders literally; fixed to
  `{{version}}`.

---

## [0.9.1] - 2026-07-06

### Overview

This release bundles two release batches that landed under the same
version (the previous `[0.9.1]` section was prepared but never
tagged). The batch below covers extension ↔ agent streaming,
per-session config, plugin UX, and a brand-new built-in
`image_edit` tool. The earlier-prepared dashboard ordering + password
show/hide work is preserved as a sub-section at the end.

Three workstreams landed together because they all touch the
extension ↔ agent streaming boundary:

1. **ChatSession capability family (Phase 2 streaming)** — the
   one-shot `chat_stream` capability is now split into a persistent
   session-stream API (`chat_session_open` / `send` / `close` /
   `cancel_turn`) so extensions can hold a long-lived subscription,
   receive an authoritative stream-termination signal (`AgentStreamEnd`),
   and disambiguate overlapping turns via `turn_id`.
2. **Per-session config overrides** — voice-assistant and similar
   workloads can now bake a `systemPrompt` / `temperature` / `model` /
   `enableTools` patch into a session at creation time (REST
   `POST /api/sessions` and WS chat auto-create path) instead of
   polluting every user message via `pageContext`.
3. **Extension runtime/tooling polish** — dynamic metrics become
   visible without per-poll IPC, plugin config dialog supports
   instance rename + a dedicated thinking toggle, and the asset
   cache-control is loosened so dev iteration on extension bundles
   no longer requires a Tauri WKWebView cache flush.

A new system-prompt rule also lands: a strict 3-condition chitchat
fast path so pure greetings skip tools, while anything that smells
like domain state still routes through the tool layer.

### ChatSession capability family (Phase 2 streaming)

- **5 new `ExtensionCapability` variants**:
  `ChatStreamCancel`, `ChatSessionOpen`, `ChatSessionSend`,
  `ChatSessionClose`, `ChatStreamCancelTurn`. All added to the
  runner's `ALLOWED_CAPABILITIES` allow-list and routed through the
  new `ChatSessionCapabilityProvider` (except `ChatStreamCancel`,
  which extends the existing `ChatStreamCapabilityProvider`).
- **`NeoMindEvent::AgentStreamEnd`** — authoritative transport-layer
  terminator published alongside the existing `AgentStreamChunk`.
  Reason: chunk-internal `type=end` is ambiguous on reasoning models
  and tool loops (intermediate end-like chunks). Subscribers should
  treat `AgentStreamEnd` as the only true "no more chunks will
  arrive" signal. `event_name()` and `timestamp()` plumbing updated.
- **Direct subscriber routing on `SessionManager`**:
  `subscribe_events(session_id, buffer)` / `remove_subscriber` /
  `publish_to_subscribers`. Uses bounded `mpsc` with `try_send` so a
  slow subscriber never wedges the agent stream (events are dropped
  rather than buffered). Today 0-or-1 subscribers per session;
  fan-out is forward-compatible.
- **`turn_id` injection** — `ChatSessionSend` generates a UUIDv4
  `turn_id`, returns it immediately (does NOT wait for LLM
  completion), and tags every chunk wrapper for that turn. Callers
  can disambiguate rapid consecutive turns without guessing.
- **SDK surface** (`crates/neomind-extension-sdk/src/capabilities/chat.rs`):
  `open_session` / `send_message` / `close_session` / `cancel_turn`
  async helpers + capability constants on the host.
- **`ChatStream` hardening** — the spawn task now publishes a
  terminal `AgentStreamEnd{reason="error"}` + chunk on upstream
  `process_message_events` failure (previously a silent hang), and
  `ChatStreamCancel` is exposed as a first-class capability instead
  of relying on extension shutdown to free the LLM generation slot.
- **Manifest / allow-list wiring** — `ChatSessionCapabilityProvider`
  registered in `ServerState`; `extension-runner/main.rs`
  `ALLOWED_CAPABILITIES` extended with the 5 new names.

### Per-session config overrides

- **`neomind_agent::CreateSessionOptions`** — small Option-struct
  (`system_prompt`, `temperature`, `model`, `enable_tools`). Applied
  **only** on newly-created sessions; existing sessions reused via
  `get_or_create_session_with_options` keep their original config
  (override silently ignored). Re-exported from `neomind_agent`.
- **`SessionManager::create_session_with_options(opts)`** — side-by
  side with `create_session()`; default path unchanged.
- **REST: `POST /api/sessions`** — body is now optional
  (`Option<Json<Option<CreateSessionRequest>>>`). Honors both legacy
  `{config: AgentConfig}` (translated to the patch) and the new
  granular patch shape.
- **WS chat** — `ChatRequest.sessionConfig` (camelCase) is honored
  only at the moment of session auto-creation; subsequent frames
  targeting an existing session ignore the field by design.
- **`models::SessionConfigPatch`** + `From<SessionConfigPatch> for
  CreateSessionOptions` — keeps the boundary type in `neomind-api`
  and translates into the agent-side type at the call site.

### Plugin / LLM backend dialog UX

- **Instance rename** — `UniversalPluginConfigDialog` now pre-fills
  the instance name in edit mode and validates non-empty before
  submit; `handleUpdate` propagates `name` through
  `UpdateLlmBackendRequest`. Previously the name rendered as a
  read-only `<h3>`, making rename impossible.
- **Thinking toggle as a first-class switch** — separate from the
  multimodal override (which is a user override on top of runtime
  detection). Thinking is a plain backend config field, so the
  dialog PATCHes `thinking_enabled` directly via `api.updateLlmBackend`
  with optimistic update + rollback, mirroring the multimodal flow.
  Initial value is read from `instance.config.thinking_enabled`,
  defaulting to `true` (matches `default_thinking_enabled()`).
- **`ConfigFormBuilder` footer pattern** — new `formId` and
  `hideSubmitButton` props let a parent place the submit button in
  a dialog footer (bound via the HTML `form` attribute) instead of
  the inline bottom-of-form Button.
- **Backend logging** — `update_backend_handler` now emits a
  dedicated `User thinking_enabled setting updated` log line with
  `prev`/`new` values, distinct from the capabilities-support log
  (which reports `supports_thinking` — a model capability from
  `/api/show`, not the user's enable/disable choice).

### Extension runtime polish

- **Dynamic metric descriptor refresh** —
  `ExtensionMetricsCollector` now refreshes the cached descriptor
  from the extension every TTL window (default 60s) bounded by a
  hard timeout (default 10s). Without this, dynamically-added
  metrics (e.g. `fps.cam1`, `latency_ms.task-42` — see new
  `crates/neomind-extension-sdk/src/dynamic_metrics.rs` helper)
  stayed invisible to `/api/extensions` until the runner restarted.
  The timeout is a safety bound against mixed deployments where the
  runner may not recognize the `GetDescriptor` IPC message (would
  otherwise stall for the full `command_timeout_secs` = 300s).
  Both durations are configurable via
  `with_descriptor_ttl` / `with_descriptor_refresh_timeout`.
- **Asset cache-control loosened** — `serve_extension_asset_handler`
  switched from `public, max-age=3600` to `no-cache`. Tauri WKWebView
  was serving 1-hour-stale bundles in dev after a rebuild; bundles
  are small (tens of KB) so re-fetch on each navigation is
  negligible.
- **`install_sync` step-by-step logging** — `upload_extension_file_handler`
  and `ExtensionPackage::install_sync` now emit numbered step logs
  plus a dedicated `tracing::error!` on task-join / install failure
  with `extension_id` and `kind`, replacing bare
  `format!("Installation failed: {}")` strings.

### System prompt

- **Chitchat fast path** — three conjunctive conditions for skipping
  tools: (a) pure greeting/identity/courtesy phrase, (b) no reference
  to any domain entity (devices/metrics/rules/agents/dashboards/etc.),
  (c) a direct text reply fully satisfies the request. Includes a
  concrete "DO call tools" list for ambiguous-looking messages
  ("anything happening today?", "everything normal?", "any anomalies?")
  so the model defaults to tool-calling when in doubt. Rule applies
  by intent, not by language (English / Chinese).

### Tests / fixtures

- **`crates/neomind-core/tests/fixtures/smoke-extension/build.rs`** —
  sets the macOS dylib install name to `@rpath/extension.dylib` at
  link time so the runner's dylib validation accepts this fixture.
- **`crates/neomind-cli/test-extension/Cargo.lock`** — generated
  lockfile for the in-tree test extension example.
- **`crates/neomind-extension-sdk/src/dynamic_metrics.rs`** —
  reusable helper for multi-instance extensions to register base
  metric templates × runtime labels (e.g. `fps.cam1`).

### Built-in `image_edit` tool

A new agent tool that lets the LLM perform non-destructive image
editing operations inline — drawing detection boxes, annotations,
arrows, text, blurs, and crops — without delegating to an extension.
Designed so a single tool call handles a multi-step pipeline.

- **Pipeline executor** (`crates/neomind-agent/src/toolkit/image_edit.rs`)
  — accepts `image` + `operations[]` + `output_format`. Operations
  supported: `crop`, `draw_rect`, `draw_circle`, `draw_line`,
  `draw_arrow`, `draw_polygon`, `draw_text`, `blur_rect`. Each
  operation is validated before any pixel is touched
  (bounds / zero-area / radius > 0 / polygon ≥ 3 vertices).
- **Encode pipeline with alpha handling** — PNG preserves alpha
  verbatim; JPEG composites onto white when the source has any
  transparency (JPEG has no alpha channel); WebP attempts native
  encode with a PNG fallback (full cursor reset, not just `clear()`).
- **Output writer** — atomic write (temp + rename on same FS) to
  `data/images/<uuid>.<ext>`. Filenames are UUID-based (122 bits
  entropy) → unguessable → enables immutable HTTP cache. Path
  traversal protected via canonicalize + starts_with on a
  `current_dir().join()` base (avoids the macOS `/tmp` →
  `/private/tmp` → `/var/` blocklist trap).
- **`url` field on result** — the tool returns
  `"/api/images/<uuid>.png"` so the LLM can embed it in markdown
  replies (`![annotated](/api/images/foo.png)`), and the browser
  fetches via the new public route.
- **`GET /api/images/:filename`** (`crates/neomind-api/src/handlers/images.rs`)
  — public route (intentional: markdown `<img>` cannot carry auth
  headers). Safety: `is_safe_filename()` rejects `/`, `\`, `..`,
  leading dots, null bytes; alphanumeric + `_-_-.` only; extension
  whitelist (png/jpeg/webp/jpg). Symlink defense via canonicalize +
  starts_with. 30-day immutable cache headers (`Cache-Control:
  public, max-age=2592000, immutable`).
- **`$cached:user_image` integration** — chat-uploaded images are
  stored in `LargeDataCache` under the `user_image` key. The tool
  description teaches the LLM to pass `$cached:user_image` as the
  `image` argument; `resolve_cached_arguments` resolves the
  reference to the full base64 data URL at call time.
- **Privacy gate on auto-inject** — when the LLM omits the `image`
  field entirely, defense-in-depth auto-inject from cache fires
  **only** for tools in `IMAGE_AWARE_TOOLS` (`image_edit`, `vision`).
  Prevents user-uploaded images from silently leaking into
  `file_write` / `shell` / extension tools that log args verbatim.
  Per-arg inject path (when the LLM does pass `image`) is unchanged.
- **Single-call pipeline (no chaining)** — the description
  explicitly discourages multi-call chaining; `operations_applied`
  + `status: "completed"` fields in the result signal to the LLM
  that the work is done in one call.

---

### Earlier-prepared changes (UX polish)

A **UX polish patch**: dashboard manual ordering lands as the first
citizen of the dashboards model (sortable sidebar + tab bar), and
sensitive inputs across the app get a consistent show/hide toggle.

Themes: (1) **dashboard manual ordering** — `sort_order` field +
batch reorder API + icon-based controls; (2) **password show/hide** —
reusable `PasswordInput` component rolled out across all sensitive
inputs.

### Dashboard manual ordering

Dashboards have until now rendered in storage iteration order, which
for UUID-keyed redb tables is effectively random. Users with many
dashboards had no way to pin frequently-used ones at the top. This
release adds an explicit ordering column end-to-end.

- **`Dashboard.sort_order: Option<i32>`** (`neomind-storage`) with
  `#[serde(alias = "sort_order")]` so existing rows lacking the field
  deserialize cleanly. New dashboards are appended at
  `max_sort_order() + 1`.
- **`DashboardStore::set_sort_orders(&[(id, order)])`** — single
  transaction batch update, same pattern as `set_default()`.
- **`PUT /api/dashboards/reorder`** — body `{ dashboard_ids: [...] }`,
  response `{ ok, count }`. Emits `DashboardUpdated` with
  `action: "reorder"` so other clients sync via SSE.
- **List ordering** — `list_dashboards_handler` now sorts by
  `sort_order.unwrap_or(i32::MAX)`; legacy rows fall to the bottom in
  stable order.
- **Frontend slice** — `reorderDashboards(newOrder)` does an optimistic
  update, calls `recordSelfSync` for every affected id (SSE echo
  suppression), and rolls back on API failure.
- **Icon-only controls (no drag)** — per user request, reordering is
  surfaced exclusively via `ChevronUp`/`ChevronDown`:
  - Sidebar (`DashboardListSidebar`) — buttons in the hover action group
  - Tab bar (`DashboardTabBar`) — items in the active tab's `⋮` menu
    (desktop) and in the mobile dropdown switcher
- **DTO round-trip** — `sortOrder` (camel) ↔ `sort_order` (snake)
  flows through `fromDashboardDTO` / `toDashboardDTO` per the dashboard
  conversion invariant.

### Password show/hide toggle

Sensitive text inputs across the app (login, setup, broker, push
targets, LLM API key, message channel secrets, BLE WiFi, plugin
schema-driven fields) used plain `<Input type="password">` with no
way for the user to verify what they typed. This release introduces a
single reusable component and rolls it out everywhere.

- **`<PasswordInput>`** (`web/src/components/ui/password-input.tsx`) —
  wraps the existing IME-safe `Input` primitive with an
  `Eye`/`EyeOff` toggle button. Ref-friendly (forwardRef), so existing
  `editInputRef.focus()` patterns keep working. Labels resolve via the
  globally-loaded `auth` namespace (`showPassword` / `hidePassword`).
- **Applied to 9 locations**: login page, setup admin account, BLE
  WiFi password, data-push webhook + MQTT passwords, LLM backend API
  key, message channels (email password, bearer token, basic auth
  pass, API key value, SMTP pass, Telegram bot token, webhook secrets
  ×2), embedded broker password, plugin schema password fields.
- **Skipped** `InstanceManagerDialog.tsx` — that field has a custom
  `ShieldCheck` validation indicator anchored at the same position the
  eye would occupy; combining the two would require restructuring the
  overlay layout (out of scope for a toggle).

### Backwards compatibility

- Existing `dashboards.redb` files without `sort_order` load cleanly;
  those dashboards sort to the bottom until reordered.
- `Input` primitive behavior unchanged — the password path still
  disables IME composition (Tauri/WebKit garbled-display fix).
- No DB migration required.

---

## [0.9.0]

### Overview

A **chat-agent quality release**: a Python eval harness driving the
real `neomind serve` subprocess (146 cases, zh+en, Claude Opus 4.6 as
judge), the production gaps it surfaced, an agent-prompt evolution
(CLI reference → skills, response-format calibration, tool-toggle
parity), per-command extension tool management, and DashScope
hybrid-thinking reliability. Baseline eval: ~91% → expected ~95%+.

Themes: (1) **eval framework** — Python + production WS path; (2)
**eval-surfaced production fixes** — template seeding, `--id` flag,
rule trigger default, extension build producing `.nep`; (3) **agent
prompt evolution** — CLI reference moved to skills, fragment
consolidation, response calibration, multi-step narration; (4)
**extension tool management** — per-extension + per-command toggles,
disabled-filter across all LLM paths, tool registry rebuild on
install/uninstall; (5) **DashScope thinking reliability** — cloud
backend honors `thinking_enabled`, tool-loop streams for thinking
models; (6) **external broker parity** — `$SYS` presence synthesis.

### Eval framework

Rewritten in Python (`eval/run_eval.py` + `eval/lib/`). Each case
spawns `neomind serve` with a temp data dir, pre-seeds an API key +
LLM backend, and drives the chat agent through the production
WebSocket pipeline (multi-round ReAct, list-only-dead-end detection,
same system prompts as the chat UI). The previous in-process Rust
runner bypassed all of this and silently masked multi-tool failures.

Coverage: 146 cases (73 unique × zh+en) across every CLI domain
(device, dashboard, rule, agent, message, transform, llm, extension,
widget, system, tools, connector, push, settings). Judge scores
`tool_accuracy` / `task_completion` / `response_quality` /
`language_adherence`. Latest run: 91.1% PASS pre-fix.

### Eval-surfaced production fixes

- **First-boot template seeding** — `DeviceRegistry::new()` now seeds
  built-in device-type templates (NE101, NE301…) before loading the
  in-memory cache. Fresh installs no longer fail device registration
  with "template not found" until restart.
- **`neomind device create --id`** — optional flag (alias
  `--device-id`) preserving user-supplied IDs; previously silently
  swapped for auto-UUIDs.
- **`POST /rules` trigger default** — absent `trigger` now defaults to
  `data_change` (aligns API with skill doc; agent was cycling through
  four wrong shapes).
- **Template-metric rule validation** — `build_validation_context()`
  pulls metrics from the registered device-type template instead of
  hardcoding "temperature"/"value".
- **`neomind extension build` produces a `.nep`** — reads
  `manifest.json`, packages cdylib + binaries + optional frontend
  into `<id>-<version>.nep`, emits `NEP_PATH=<path>` for deterministic
  parsing.
- **`settings` domain in CLI help** — `shell.rs` domain table now
  lists timezone/retention/cleanup so the agent uses
  `neomind settings timezone` instead of host OS commands.

### Agent prompt evolution

- **CLI reference moved to skills** — the `shell` tool description
  dropped from 15.7 KB to ~2.5 KB (-84%, ~26 KB/turn saved). Per-domain
  syntax now sourced exclusively from `skills/builtins/*.md` (no more
  drift between the two copies).
- **Prompt fragments consolidated** — seven inline `const` blocks
  merged into a single `system_prompt.md` with conditional
  `BEGIN_VISION`/`BEGIN_THINKING` sentinels; deleted `rules.md`
  (duplicated elsewhere); trimmed cross-file redundancies (~1 KB /
  10% per turn).
- **Response format calibration** — replaced rigid 3-pattern rules
  with adaptive guidance (quick answer / action result / comparison /
  analysis / tutorial) + explicit table discipline; added
  "Calibrate effort to task" (complex → search skills first, simple →
  just do it).
- **Multi-step narration + completion self-check** — 3+ entity tasks
  lead with a one-line intent statement; before declaring done, replay
  the original request against actual work done.
- **Memory instruction corrected** — standard files (user/knowledge/
  procedures) are auto-injected into the system prompt; the old
  instruction told the LLM to waste a tool call re-reading them.
- **Error recovery rule** — fix the root cause then RETRY the
  original command (not stop after the side fix).
- **UTF-8 safe slicing** in base64 heuristics (was panicking on
  Chinese text at byte boundaries).

### Extension tool management

- **Per-extension + per-command toggles** — two new endpoints
  (`PATCH /api/extensions/:id/enabled`,
  `PATCH /api/extensions/:id/commands/:cmd/enabled`) hide tools from
  the LLM at either granularity, live (no restart). Persisted to
  `extensions.redb` (`ExtensionRecord.enabled`,
  `disabled_commands`).
- **Disabled-filter covers all LLM paths** — chat agent now uses
  `definitions_for_llm()` (was iterating all tools, ignoring disabled
  set); defense-in-depth `is_disabled()` guard added to
  `ToolRegistry::execute()`. Mid-session toggles take effect next
  message.
- **Tool registry rebuild on install/uninstall/reload** —
  `refresh_extension_tools()` is now called in all 7 lifecycle
  handlers so new tools are visible to the LLM without a server
  restart.
- **CLI invoke endpoint fix** — `invoke_agent` was calling `/execute`
  (async) instead of `/invoke` (sync, returns results).
- **Tools catalog** — `GET /api/agents/tools` read-only endpoint +
  Tools tab on the Agents page render the runtime tool registry
  (name, description, source, namespace, JSON Schema, params). UI
  shows disabled tools with a muted tint + `Disabled` badge.
- **Extension card** — on-card AI-tools switch replaced with a
  compact `AI off` footer badge (stable height, no alignment drift);
  dialog now derives live state from store instead of open-time
  snapshot.

### DashScope hybrid-thinking reliability

Two related fixes for qwen3.7-plus cloud agents failing mid-execution
with "Network error" or "malformed output":

- **Cloud backend honors `thinking_enabled`** — `ChatCompletionRequest`
  gains `enable_thinking: Option<bool>` (Qwen-only, others skip). Gotcha
  #7 was silently ignored on cloud paths; memory extraction /
  compression calls no longer burn tokens on hidden chain-of-thought.
- **Tool-loop streams for thinking models** — thinking-capable
  backends now route through `generate_to_completion` (streaming) so
  the reasoning phase can't trip the gateway idle timeout. Non-thinking
  backends unchanged.

### External MQTT broker parity

External brokers (EMQX / Mosquitto) now synthesize
`DeviceTransportOnline/Offline` from `$SYS/brokers/+/clients/+/
{connected,disconnected}` broadcasts, closing the gap with the
embedded broker's `DevicePresenceHook`. Devices on external brokers no
longer show as "never connected" in the 4-state UI. User config is
untouched (filters appended at adapter creation); harmless on brokers
that don't publish `$SYS`.

### Agent reliability

- **Transient skill dedup** — reloading the same skill N times in one
  turn (a retry-loop pattern) no longer appends N copies into the
  system prompt (was drowning the agent in ~50 KB of dupes).
- **Degenerate code-fence guard** — DeepSeek-class models occasionally
  emit just ` ``` ` as their entire answer; now detected and recovered
  via the retry-without-thinking path.
- **Scheduled prompt unified** — Free-mode data freshness (`Age`
  column), error-path journal entries (failed executions write
  `success: false` so the agent learns from failures), event-trigger
  callout section.
- **Agent status auto-recovery** — `Error → Active` sweep on restart
  alongside the existing `Executing → Active` (Error agents were
  silently dropped across server restarts).
- **Cooperative cancellation** for scheduled execution.

### Marketplace, mobile, community

- **Marketplace component reinstall + update detection** —
  `GET /api/frontend-components/updates`, refresh button re-downloads
  marketplace bundles, update badge on newer versions.
- **Mobile dashboard masonry** — desktop 12-col grid stacks
  single-column on phone viewports.
- **Onboarding docs strip** — pinned BookOpen + 3 wiki links in the
  setup step.
- **Discord community + release-notify Action** — README badge +
  `release-notify.yml` posts to `#announcements` on release.

### Upgrade notes

- **External broker users**: no action required; `$SYS` filters are
  appended automatically.
- **Agents in Error state**: first startup after upgrade sweeps
  `Error → Active` and reschedules. Check logs for "Reactivating
  agents in Error status at startup".
- **Knowledge file trim**: agents with >20 knowledge files drop oldest
  FIFO (in-memory index only; orphaned markdown files on disk are NOT
  auto-deleted).

---

## [0.8.25] - 2026-06-26

### Overview

A **mobile-only PWA hardening + UI polish** release, all frontend /
desktop-app side. No backend changes. The headline work closes two
long-standing iOS PWA standalone bugs (header offset under the notch
when the keyboard opened, chat input floating mid-screen instead of
sitting on the keyboard) and redesigns the pending-devices mobile card
to be flat, single-action (tap the card to approve), and visually
balanced. Around that: ResponsiveTable gains three new opt-in props so
other list pages can adopt the same flat-card style, and the button
focus ring is dropped (it was firing on every WebKit tap-to-focus and
reading as random orange edges).

Themes: (1) **iOS PWA viewport** — drive layout from `visualViewport`
instead of `innerHeight`/`100dvh` (which PWA standalone ignores when
the keyboard opens), lock `html { overflow: hidden }` to stop
document-level keyboard-avoidance scroll; (2) **pending device card
redesign** — drop the 3-dot menu (single approve action → tap card
directly), flatten the header, move status to the top-right slot,
collapse bottom meta into one line; (3) **ResponsiveTable extensions**
— `renderMobileBody` / `mobileFlatHeader` / `renderMobileHeaderExtra`
props for per-table mobile card customization without forking the
shared chrome; (4) **button focus ring** — removed; form inputs keep
their focus ring.

### iOS PWA viewport / keyboard

- **`html { overflow: hidden }`** (`web/src/index.css`). The layout
  viewport in iOS PWA standalone does NOT honor
  `interactive-widget=resizes-content` like Safari does — it stays
  full-screen when the soft keyboard opens, so iOS silently scrolls
  the document root scroller by ~status-bar height for keyboard
  avoidance. `position: fixed; top: 0` headers rode along with that
  scroll and ended up under the notch. `body` already had
  `overflow: hidden`; locking `html` the same way is a no-op for
  Safari / Android and blocks the PWA-only offset.
- **`--app-height` driven from `visualViewport.height`**
  (`web/src/hooks/useVisualViewport.ts`). `innerHeight` and `100dvh`
  don't shrink on PWA keyboard open; `visualViewport.height` always
  does. The `.viewport-full` utility now resolves to
  `var(--app-height, 100dvh)`, bringing keyboard-aware sizing to
  login / full-screen pages without per-page changes.
- **`--visual-viewport-offset-top`** (same hook). Once document scroll
  was blocked, iOS PWA fell back to scrolling the visual viewport
  itself, so `position: fixed; top: 0` no longer meant "top of the
  visible area." Exposed `visualViewport.offsetTop` as a CSS variable
  and bound the chat root's `top` to it — the input now sticks to the
  top of the keyboard instead of floating mid-screen.
- **Chat root** (`web/src/pages/chat.tsx`) uses
  `top: var(--visual-viewport-offset-top, 0px)` and
  `height: var(--app-height, 100dvh)`. Unmount cleanup blurs any
  focused textarea so the keyboard is gone before the next page
  mounts.
- **MobileNav drawer** (`web/src/components/layout/MobileNav.tsx`)
  blurs the active element on drawer open — gives the keyboard the
  drawer's open animation to dismiss before navigation, otherwise the
  next page would render in the shrunk viewport with content under
  the notch. Also: removed the `startTransition` wrapper around
  `navigate` (the deferred route change made taps feel non-responsive
  and prompted a second tap that interrupted the first), switched the
  nav list from Radix `ScrollArea` to native `overflow-y-auto`
  (Radix's pointer-event handling swallowed taps during momentum-scroll
  settle on iOS).
- **Defensive route-change reset** (`web/src/App.tsx`) keeps
  `window.scrollTo(0, 0)` + body / documentElement transform clears
  on every route change. Redundant with `html { overflow: hidden }`
  but cheap.

### Pending devices card redesign

- **Single-action card** (`web/src/pages/devices/PendingDevicesList.tsx`).
  The 3-dot menu was the only action surface but there was only one
  action ("approve"). Replaced with `onRowClick` — tap the card, the
  approve dialog opens directly. Removes the menu trigger chrome and
  the tap-target tax of "open menu → tap item."
- **Flat header** via the new `mobileFlatHeader` prop. The card used
  to be split into a `bg-muted` header band (title) + bordered body,
  which read as two stacked surfaces and felt heavy on a list of
  similar items. With `mobileFlatHeader`, the header band / border /
  rounded-top go away — title and body share one continuous surface.
- **Status badge in top-right slot** via the new
  `renderMobileHeaderExtra` prop. The empty space where the 3-dot menu
  used to live is now occupied by the status badge, balancing the
  card's visual weight. Body's bottom row drops from "status +
  source · time" to just one secondary line.
- **Single bottom meta line**. `device_type` code (when analysis is
  done) and `source · time` are now on one row: code pinned left,
  source/time pinned right with `ml-auto`. Reads as one context
  strip rather than two stacked muted lines.
- **Toned-down confidence**. Changed from a `bg-success-light` pill
  badge to plain `text-success` text so the status badge remains the
  only strong color signal on the card.

### ResponsiveTable extensions

`web/src/components/shared/ResponsiveTable.tsx` gains three opt-in
props so individual tables can tailor their mobile cards without
forking the shared Card chrome, header, or actions menu:

- **`renderMobileBody`** — replaces the default key-value list with
  a caller-supplied layout. Use this when the default produces
  asymmetric content (multi-line cells, centered badges, mixed cell
  shapes in one row).
- **`mobileFlatHeader`** — drops the `bg-muted` band and the border
  under the header so the header and body read as one continuous
  surface. Use when the body already provides enough visual structure.
- **`renderMobileHeaderExtra`** — extra content in the top-right of
  the card header, in the same slot as the actions menu (hidden when
  actions are present). Useful for surfacing a status badge or
  chevron when the table has no row actions but the right side would
  otherwise be empty.

### UI polish

- **Button focus ring removed** (`web/src/components/ui/button.tsx`).
  The previous `focus-visible:ring-2 ring-ring ring-offset-2` rendered
  a bright brand-orange halo whenever a button held keyboard focus or
  matched WebKit's tap-to-focus heuristics on mobile, which read as
  random orange edges on icon / ghost buttons. Buttons already
  communicate state via `hover:bg-*` and `active:scale-[0.97]`,
  matching native mobile patterns where buttons don't have focus
  rings. Form inputs (input / textarea / select) keep their focus
  ring — that's where keyboard focus indication is genuinely needed.
- **Global `--ring` token neutralized** (`web/src/index.css`).
  Replaced `--ring: var(--brand)` with a 35% foreground tint in both
  light and dark themes. The brand-orange ring made every focused
  input / tab / button flash a bright orange halo — even after the
  button-level ring removal above, the global token still drove ring
  color for inputs, tabs, and any component using `ring-ring`. The
  neutral tint preserves WCAG focus-indicator contrast for keyboard
  a11y without the brand-color noise.

## [0.8.24] - 2026-06-26

### Overview

A **data-management hardening + cross-cutting fix** release. The headline
work is a rework of the telemetry retention cleanup pipeline: the image-data
short-retention rule now detects image content by inspecting the actual
datapoint value (base64 magic bytes) instead of matching metric names, and
the cleanup path itself gains concurrency dedup, batched deletion, and
async HTTP triggering to handle million-point backlogs safely. Around that,
a batch of mobile / desktop UX fixes land: row-click detail dialogs across
Rules / Messages / Devices, the Tauri updater no longer re-prompts after a
successful install, and several long-standing theme / safe-area / i18n
bugs are closed.

Themes: (1) **retention overhaul** — content-based image detection +
cache-bypass + concurrency guard + batched deletion + async trigger;
(2) **list-page interactions** — click a row to open a detail dialog
(Rules, Messages, Devices) with richer metadata; (3) **agent reliability** —
transient LLM errors now retry instead of marking the agent Error, plus
event-trigger dedup covers image-vs-regular and cross-channel overlap;
(4) **theme & frontend polish** — light-mode tokens aligned with shadcn /
Vercel conventions, `--error-foreground` token (was missing → black text
on red), mobile chat bar transparency, Skills mobile card declutter;
(5) **Tauri updater race fix** — the "update successful" dialog no longer
re-appears on the just-installed version; (6) **iOS PWA safe-area** —
top padding / headers now clear the notch.

### Data retention overhaul

- **Content-based image retention** (`crates/neomind-storage/src/timeseries.rs`).
  The previous keyword fallback (`"image"`, `"frame"`, `"snapshot"`, …) was
  too narrow — it missed metrics like `payload` / `data` / `sample` that
  carry base64 image blobs, and false-positived on names like `framerate`.
  Replaced with `value_looks_like_image()`, which decodes the first 32 chars
  of the latest datapoint's value and checks for image magic bytes (JPEG
  `FF D8 FF`, PNG `89 50 4E 47`, GIF `GIF8`, WebP `RIFF`, BMP `BM`) or a
  `data:image/` URL prefix. Priority unchanged: explicit metric_overrides →
  device_type_overrides → image_retention (content-based) → default_hours.
- **Bypass LRU cache during retention walks**
  (`query_latest_uncached()`). `apply_retention()` walks every metric pair
  to peek at the latest value; calling the cached `query_latest()` for each
  would populate `latest_cache` (capacity 1000, TTL 60s) and evict the hot
  entries users are actively querying. The new uncached helper skips both
  cache read and cache write, leaving the hot window untouched.
- **Concurrency dedup** for `apply_retention()`. The hourly background task
  and `PUT /settings/retention` can both fire simultaneously; without a
  guard they'd race, doing duplicate full-table scans + N
  `query_latest_uncached` calls and piling on redb's single-writer lock.
  Added a `retention_in_progress: AtomicBool` gated by an RAII
  `RetentionGuard` that clears the flag on every exit path (success, error,
  panic). A concurrent caller observes the flag and returns immediately.
- **Batched deletion** in `delete_range()`. The previous implementation
  collected every key into a `Vec<(String, String, i64)>` and removed them
  in one giant `write_txn`. For a metric with millions of expired points
  this meant O(N) memory (~100 bytes/key), a single txn held open for
  minutes starving other writers, and WAL bloat. Now deletes in batches of
  1000 keys per committed txn. Partial failure is tolerable — deletion is
  idempotent, the next hourly pass picks up where this one left off.
- **Async retention trigger**
  (`crates/neomind-api/src/handlers/settings.rs`).
  `trigger_retention_cleanup` was awaiting `apply_retention()` inline on
  the HTTP path. With a large backlog this blocked the response for
  minutes, causing frontend timeouts and retry storms. The handler now
  spawns the cleanup in the background and returns `{triggered: true}`
  immediately. The in-progress flag dedupes against the concurrent hourly
  run.

### List-page interactions

- **Row-click detail dialogs** across Rules, Messages, and Devices. Clicking
  a row opens a detail dialog instead of requiring the action menu.
  - `feat(web/automation)`: `RuleDetailDialog` — click a rule to see full
    condition / actions / trigger config + paginated execution history.
  - `feat(web/messages)`: message row → quick-open detail dialog.
  - `feat(web/devices)`: richer `DeviceDetail` metadata + row-click to open.
  - `refactor(web/automation)`: `RuleDetailDialog` migrated to
    `UnifiedFormDialog` + paginated history (was ad-hoc layout).
  - Desktop `ResponsiveTable` in `RulesList` gained `onRowClick` parity
    with mobile.

### Agent reliability

- **Retry transient LLM errors** (`crates/neomind-agent`). Network blips
  and rate-limit responses now trigger an inline retry with backoff instead
  of immediately failing the execution. Transient failures no longer flip
  the agent to `Error` status — the agent stays `Active` so the scheduler
  keeps firing on the next tick. `is_transient_failure` gained unit tests.
- **Event-trigger dedup** — two related fixes:
  - Event-triggered image collection vs regular collection no longer
    double-fire (prefix-match dedup).
  - Cross-channel data collection (metric vs device overlap) no longer
    duplicates work when the same source is bound via multiple channels.

### Theme & frontend polish

- **Light-mode token alignment** (`refactor(web/theme)`). `--background`,
  `--muted`, `--secondary`, `--accent` retuned to shadcn / Vercel
  conventions (`oklch(0.985 0 0)` canvas, `oklch(0.97 0 0)` muted) so
  surfaces separate cleanly. Table headers upgraded to the Strong label
  style (`text-[11px] uppercase tracking-wider text-foreground`). Mobile
  page header switched to the `--chrome` token with `text-base` title.
- **`--error-foreground` token** — was missing entirely, causing black
  text on red error surfaces. Defined the token, added
  `error.foreground` to the Tailwind config, and swept residual
  `hsl(var())` references in `DashboardGrid` + `CustomLayer`.
- **Mobile chat input bar** — transparent `backdrop-blur` instead of the
  solid glass background that clashing with the page chrome.
- **Skills mobile card declutter** (`fix(web/skills)`). The SkillsPanel
  card packed icon + name + raw category text + up to 3 keyword tags all
  into the `bg-muted` card header, producing a tall top-heavy card with
  near-invisible muted-on-muted keyword tags. Split into focused columns:
  name (icon 36→32px + name only), category (colored Badge from the
  previously-unused `categoryConfig`), keywords (own column, renders on
  the white card body where contrast is correct).

### Tauri updater race fix

- **Update dialog no longer re-appears after a successful install**
  (`fix(update)`). `localStorage.setItem('neomind_installed_version')` was
  running AFTER `await invoke('download_and_install')`. On macOS / Windows
  Tauri's updater can trigger a process restart or webview reload the
  moment `download_and_install` resolves — so the marker write never
  executed, the next launch found no marker, fell through to
  `check_update`, and re-showed the dialog on the just-installed version.
  Two-layer fix: (1) frontend pre-writes the marker BEFORE the invoke and
  clears it on install failure; (2) backend `normalize()` now splits on
  `+` / `-` so `0.8.24+build.1` / `0.8.24-beta` match `0.8.24` — a
  last-resort safety net when the marker is lost entirely.

### iOS PWA safe-area

- **CSS variable scoping bug** (`fix(web)`). `--topnav-height` and
  `--chat-content-padding-top` were declared bare (no selector) inside an
  `@supports` block. Bare custom-property declarations have no selector to
  attach to, so they silently never applied — `var()` downstream fell back
  to the hardcoded `4rem`, causing PWA content to overflow the top safe
  area on iPhone X+ notches. Moved both into an explicit `:root {}` rule.
- **Header safe-area adoption** — `login.tsx` and `SetupHeader.tsx` headers
  gained `safe-top` so the back-button row clears the notch.
- **App.tsx** main padding fallback now mirrors the real token
  (`calc(4rem + env(safe-area-inset-top))` instead of plain `4rem`).

### i18n

- **Stop leaking hardcoded Chinese via `plugin_name`**
  (`fix(devices)`). `get_plugin_info()` in `crud.rs` was emitting
  `"内置MQTT"` / `"外部MQTT: …"` directly into the API response. English-
  locale users saw Chinese broker names regardless of their UI language.
  Backend now returns stable English identifiers; `DeviceDetail` maps
  `adapter_id` to localized labels via `t('brokerInternalMqtt' |
  'brokerExternalMqtt')`.

### Other

- **Device last_seen fallback** — after a server restart, in-memory
  `last_seen` is 0; the API now falls back to the registry value so
  devices don't momentarily appear as "never seen".
- **Tauri `Cargo.lock` sync** — `base64 0.22.1` added to the Tauri
  lockfile (workspace already had it for content-based image detection).

## [0.8.23] - 2026-06-25

### Overview

A focused **visual polish & frontend hardening** release. No new backend
features; the bulk of the work is a multi-pass audit of the web layer that
enforces the design-system rules in `web/DESIGN_SPEC.md`, iterates the chat
composer's look-and-feel, and tightens agent cloud-LLM timeouts so thinking
models stop timing out mid-tool-loop.

Themes: (1) **chat composer redesign** — a single unified input container
with iterated model-selector, capability badges, and send/cancel button
states; (2) **light-mode chrome unification** — buttons, inputs, and overlay
surfaces now sit on solid `bg-card` rather than the translucent page
background, killing the "everything-fuses-into-the-page" effect; (3) **design
hard-rule enforcement** — `/opacity` on CSS-variable colors, raw Tailwind
palette, emoji, and inline SVGs all swept out (20+ sites); (4) **agent
runtime** — `reasoning_content` field support and 60s → 300s cloud LLM
timeout for thinking models; (5) **share-proxy** whitelist expansion with
regression tests; (6) **animations** — page-enter transition, overlay popup
depth, and ambient `animate-pulse` removal from steady states.

### Chat composer redesign

- **Single unified input box** (`pages/chat.tsx`, `components/chat/`).
  Replaced the old split layout with one container that holds both the
  textarea and the toolbar row (model selector + image upload + send /
  cancel). Removed focus-within `border-primary` ring in favor of a calmer
  solid-`bg-card` surface.
- **Send / cancel buttons — circular, clearer states.** Swapped the old
  two-row rectangle buttons for a single circular primary action that flips
  between send (paper-plane) and cancel (square) states. Eliminated the
  ambiguous "two-button row" UX.
- **Model selector — single-line inline layout** with capability text
  labels (`Vision` / `Tools` / `Thinking`) instead of icons. Iterated
  through five variations (two-row, badge-style, filled icons, muted-bg
  icons) before landing on the compact text-label form. Removed the `Zap`
  indicator and other visual noise.
- **Image delete button** — shrank to a 12px circle (`h-3 w-3`, icon
  `h-1.5`), placed inline top-right, hover-only on the button itself
  rather than the whole thumbnail. Deepened background for contrast.
- **Image upload icon** `h-4.5 → h-4` to better match the toolbar's visual
  weight.
- **Dead code**: deleted `components/chat/ChatInput.tsx` — unused orphan
  file after the unified-container refactor.

### Light-mode chrome unification

- **Buttons / inputs**: `bg-background → bg-card` across the design-system
  primitives so form controls visually separate from the page background.
- **Light-mode chrome → solid white.** Killed the translucent layered
  backgrounds that made cards, popovers, and dropdowns melt into the page
  on light mode. Dashboard empty state rewritten to match.
- **Overlay surfaces — removed border.** All popovers, dropdowns, and
  hover-cards now rely on shadow + tone contrast instead of a hairline
  border, eliminating the "stacked rectangles" look.
- **Code editor token-ized** (`components/ui/code-editor.tsx`). Refactored
  raw hex values to design tokens; removed unintended gray fills that
  appeared on light theme.
- **Dashboard empty state** — replaced the ad-hoc gray card with the
  proper `EmptyState` component used elsewhere.

### Design-spec hard-rule enforcement

- **`/opacity` on CSS-variable colors** (silent failure). Tailwind's `/N`
  modifier silently produces no style when applied to a `var()` color
  reference. Swept **20+ sites** across `BuildCard`, `ToolCallVisualization`,
  `PushTargetDialog`, `AddDeviceGlobalDialog`, `TaskProgress`,
  `InstallComponentDialog`, `BleProvisionTab`, `AgentDetailPanel`,
  `PanelChatView`, `GlobalChatFab`, `DeviceTransformsDialog`, `DeviceDetail`.
  Each fix either drops the modifier or reworks the style with
  `hover:opacity-N` over a solid color.
- **Emoji → `lucide-react`**. Replaced inline custom SVGs with `lucide`
  imports in `ConnectionStatus.tsx` (4 SVGs), `ChatContainer.tsx`
  (checkmark), `ExtensionUploadDialog.tsx` (alert), `ComponentRenderer.tsx`
  (alert-triangle), `CustomLayer.tsx` (2 X icons). All icons now route
  through `@/design-system/icons` mapping.
- **`animate-pulse` removed from steady states** (`AgentCard.tsx`,
  `ExtensionGrid.tsx`). `animate-pulse` is reserved for transient
  placeholders; on Active/Error status icons and "running" extension dots
  it produced a christmas-tree effect in grids. Kept `animate-spin` for
  the genuine Executing / loading state.
- **i18n gaps** — `ConnectionStatus.tsx` had two hardcoded Chinese strings
  (`尝试 {retryCount}/10 · {nextRetryIn}s` and `重新连接`). Added
  `retryProgress`, `retrySeconds`, `reconnect` keys to both `zh/chat.json`
  and `en/chat.json`.

### Agent runtime

- **Cloud LLM timeout 60s → 300s** (`crates/neomind-agent/src/llm_backends/`).
  Thinking models (qwen3.7-plus, deepseek-r1, etc.) emit a long
  `reasoning_content` phase before the final reply; the previous 60s
  ceiling aborted mid-thought on the scheduled-execution tool-loop path,
  surfacing as `error sending request for url`. 300s aligns with the
  existing 5-minute wall-clock execution cap.
- **`reasoning_content` field support** (`openai.rs::ApiMessageResponse`).
  Alibaba / DashScope "视觉推理" hybrid thinking models return both
  `delta.reasoning_content` (chain-of-thought) and `delta.content` (final
  reply) in OpenAI-compatible mode. The response struct only had `content`
  + `tool_calls`, so tool-loop decisions emitted during the reasoning phase
  were silently dropped, triggering `malformed_output` false positives.
  Added `reasoning_content: Option<String>` and surface it ahead of
  `content`.
- **Orphan-tag malformed-output false positive** — relaxed the malformed
  detector so a trailing `<tool_call>` fragment left over from
  reasoning-mode streaming doesn't trip the validation.

### Notifications & login polish

- **Notification dropdown redesign** (`components/topnav/`). Removed the
  severity left-bar from each item (the colored dot already conveys
  severity), tightened density, fixed badge color contrast.
- **Login background simplification** (`pages/login.tsx`, `pages/setup/`).
  Eight stacked gradient layers → four, restoring legibility on low-end
  displays and fixing the muddy look in dark mode. Language switcher
  selected state moved from `bg-muted` → `bg-primary-light` for proper
  accent contrast.

### Animations & micro-interactions

- **Page-enter transition** for route changes. New `animate-fade-in` on
  the routed page wrapper — opacity-only, **no `translateY`**, so drawer
  and side-sheet layouts don't visually jump on mount.
- **Overlay popup depth** — refined the open animation on popovers /
  dropdowns so the shadow grows instead of fading, conveying elevation.
- **Dropdown item spacing** — added `my-0.5` between sibling dropdown
  items so the hover background doesn't fuse adjacent rows into one
  colored block. Item corners `rounded-sm → rounded-md` for clearer
  separation.

### Devices

- **List column rename** (`pages/devices.tsx`). The "Last Activity"
  column was misleading for customers whose devices use MQTT LWT rather
  than data publishes. Renamed to **最近上报 / Last Report** (zh / en) to
  match what the column actually shows (last telemetry publish time).

### API — share-proxy hardening

- **Whitelist expansion + regression tests** (`handlers/share_proxy.rs`).
  Expanded the share-dashboard proxy whitelist to cover the additional
  endpoints surfaced by recent frontend additions, and added table-driven
  regression tests so a future endpoint-add doesn't silently regress the
  security boundary.

## [0.8.22] - 2026-06-23

### Overview

Four themes: (1) **iOS PWA keyboard + chat UX** — closing the keyboard-overflow-
under-notch regression that affected every iOS PWA user on notched devices, plus
a follow-up that extends the same fix to mobile full-screen Radix Dialogs; (2)
**PWA icon & splash overhaul** — transparent-background icons sourced from the
original `logo-square.png`, real iOS launch screens matching the Tauri startup
visual, and removing the `maskable` declaration so desktop Chrome stops applying
its squircle mask; (3) **agent runtime capability refresh** — fixing the
"malformed tool-call output" incident where stale `supports_multimodal=true`
rows in `llm_backends.redb` caused text-only models to be sent `image_url`
parts on the scheduled-execution path; (4) **device command payload
pipeline overhaul** — a new JSON-aware template renderer, system-vs-user
parameter separation (`request_id` auto-injection, `fixed_values`
merging), verbatim adapter publishing, NE301 template corrections, and
auto-onboarding hygiene that stops the embedded broker from treating our
own outbound publishes or device LWT broadcasts as phantom discovered
devices.

### PWA — iOS keyboard handling

#### `--keyboard-offset` CSS variable (`useVisualViewport.ts`)
- **Problem**: iOS PWA standalone mode does **not** shrink `window.innerHeight`
  when the soft keyboard opens — only `visualViewport.height` does. The previous
  `body.keyboard-open` rule locked body to `var(--initial-viewport-height)`,
  which kept the layout full-screen-tall while iOS shifted it upward to reveal
  the focused input, pushing the safe-area-padded header under the notch.
- **Fix**: introduce `--keyboard-offset` CSS variable. On iOS PWA standalone
  it tracks the actual keyboard height; on every other platform (Android,
  iOS Safari browser, desktop, Tauri) it stays `0px`. This avoids the
  double-subtract regression where `100dvh - var(--keyboard-height)` would
  collapse body on Android — there `100dvh` already shrinks on its own.
- **`--app-height` also shrinks**: same conditional logic applied so the
  root container tracks the visible area on iOS PWA instead of full screen.
- **`ios-pwa-standalone` class** added to `<html>` for CSS targeting.
- **`detectIOSPwaStandalone()`** helper checks `display-mode: standalone`
  (and legacy `navigator.standalone`) plus iOS UA, including iPad's
  `MacIntel + maxTouchPoints > 1` quirk.

#### Fixed-bottom elements offset (`bottom-[var(--keyboard-offset,0px)]`)
- Four previously `bottom-0` elements now lift with the keyboard on iOS PWA:
  - `pages/chat.tsx` — chat input container
  - `components/chat/ChatInput.tsx` — standalone ChatInput
  - `components/layout/PageLayout.tsx` — page footer
  - `components/shared/PageTabs.tsx` — bottom tab navigation
- `components/chat/GlobalChatFab.tsx` — FAB + expanded panel both offset
  via `bottom-[calc(...+var(--keyboard-offset,0px))]`.

#### Dynamic viewport units (`index.css`)
- **`@layer utilities` override**: `.h-screen` / `.min-h-screen` / `.max-h-screen`
  now resolve to `100dvh` with `100vh` fallback. Fixes the iOS Safari browser
  mode where `100vh` includes the address bar.
- **iOS PWA-specific body rule** (`html.ios-pwa-standalone body.keyboard-open`):
  `height: calc(100dvh - var(--keyboard-offset, 0px))` shrinks body to the
  visible area when the keyboard is open — eliminates the upward shift that
  hid the header under the notch.
- **Mobile full-screen Dialog rule**: same calc-height override applied to
  `[role="dialog"][data-state="open"][style*="safe-area-inset-top"]`. The
  attribute selector matches only the mobile branch of `dialog.tsx` (the
  only path that injects safe-area padding as inline style), so the desktop
  centered dialog is untouched. Specificity `(0,3,0)` beats Tailwind
  `.h-full` `(0,1,0)` even with `!important`, so the calc wins and the
  `sticky bottom-0` form footer rises above the keyboard instead of being
  hidden behind it. Affects every form dialog on mobile — `UnifiedFormDialog`,
  `EditDeviceDialog`, `LLMBackendConfigDialog`, `ChannelEditorDialog`,
  `PushTargetDialog`, setup `AccountStep`, etc.
- **Touch device hover visibility** (`@media (hover: none) and (pointer: coarse)`):
  `group-hover:opacity-100` and `group-hover:opacity-50` are forced to 1/0.55
  on pure touch devices, restoring visibility of the 20+ hover-only buttons
  that were invisible on phones/tablets.

#### Chat UX polish
- **Auto-scroll pinned-to-bottom** (`pages/chat.tsx`):
  - `isPinnedToBottomRef` tracks whether the user is near the bottom.
  - Auto-scroll only fires when pinned. Scrolling up to read history no
    longer yanks the user back.
  - Re-pin on `handleSend` (so user sees their new message + AI reply) and
    on session switch (so opening a session shows the latest content).
- **Mobile textarea max-height** (`pages/chat.tsx`, `ChatContainer.tsx`):
  `max-h-[100px]` on mobile (was `max-h-40` = 160px), with JS clamp
  matching. Prevents the textarea from eating the conversation view when
  the user pastes a long block.
- **Dialogs**: `max-h-[85dvh]` / `max-h-[calc(100dvh-2rem)]` on
  `components/ui/dialog.tsx`, `alert-dialog.tsx`, `dialog/UnifiedFormDialog.tsx`
  so dialogs fit within viewport on small screens with browser chrome.

### PWA — Icons & splash screens

#### Transparent-background icons
- All 5 icons (`icon-192.png`, `icon-512.png`, `apple-touch-icon.png`,
  `favicon-16x16.png`, `favicon-32x32.png`) regenerated from the original
  `logo-square.png` with its natural alpha channel preserved — no canvas
  color fill, no `#1A1A1F` tinting.
- **Why transparent**: the previous `#1A1A1F` canvas plus interior tinting
  produced a muddy dark-gray icon that didn't match the brand. With
  transparency, the OS surfaces the wallpaper/window behind the icon
  corners naturally.
- Removed orphan `public/logo.png` (512×512 file, zero references in code).

#### iOS PWA splash screens (`apple-touch-startup-image`)
- Five static PNG splash screens generated from the Tauri `StartupLoading`
  visual (solid black background + horizontal logo, no React/JS execution
  possible on iOS launch screen):
  - `splash-1290x2796.png` — iPhone 14/13/12/11 Pro Max, XS Max
  - `splash-1179x2556.png` — iPhone 14/13/12/11 Pro, XS, X
  - `splash-1284x2778.png` — iPhone 14 Plus / 14 / 13 / 12 / 11 / XR
  - `splash-750x1334.png`  — iPhone 8 / 7 / 6s / 6 / SE
  - `splash-2048x2732.png` — iPad Pro 12.9"
- 9 `<link rel="apple-touch-startup-image">` tags added to `index.html`
  with device-specific media queries (`device-width` + `device-height` +
  `-webkit-device-pixel-ratio`).
- Logo sized to 45% of canvas width (cap 540px), centered. Bg `#000000`.

#### Manifest & theme color
- **`site.webmanifest`**: `background_color` and `theme_color` changed
  from `#1a1a1f` to `#000000` (matches the black icon/splash canvas;
  previous gray showed as a visible ring on dark wallpapers).
- **`index.html`**: dark-mode `<meta name="theme-color">` also `#000000`.
  Light-mode stays `#f7f7f7`.
- **`maskable` purpose removed** from webmanifest icons. Previously the
  same PNG was declared both `any` and `maskable`, which told desktop
  Chrome/Edge "feel free to apply your squircle mask" — producing the
  "桌面icon 圆角严重" user complaint. With only `any` purpose declared,
  browsers now display the icon as-is (square).
- **macOS caveat**: macOS itself applies a squircle mask to all icons in
  Dock/Launchpad at the OS level; that one we can't bypass from the web
  layer. Other platforms (Windows, Linux, Chrome OS) now show the
  intended square icon.

### Backend — Agent runtime capability refresh

#### Symptom
`LLM tool-calling produced malformed output` on a scheduled agent using
DeepSeek-V4. The tool-call stream returned unparseable fragments instead
of the expected `tool_call` blocks.

#### Root cause
`crates/neomind-agent/src/ai_agent/executor/llm_runtime.rs::get_llm_runtime_for_agent`
loaded backend rows straight from storage and trusted the persisted
`supports_multimodal` field verbatim. A stale row from before layered
capability detection shipped (0.8.20) had `supports_multimodal=true` on
a text-only DeepSeek backend. The chat path refreshed capabilities on
every load via `instance_manager`, so chat reported it as text-only
correctly — but the scheduled-agent path didn't, so the executor:

1. Detected the backend as multimodal → kept the `vision` tool available.
2. The LLM emitted `image_url` content parts (which the tool layer happily
   forwarded) in a text-only API request.
3. DeepSeek's text endpoint rejected the unknown `image_url` variant,
   causing the streaming tool-call parse to fail with malformed fragments.

#### Fix
- **`ensure_instance_capabilities` promoted to `pub(crate)`** in
  `crates/neomind-agent/src/llm_backends/instance_manager.rs`. Chat and
  agent-runtime paths now both go through this single refresh entry point.
- **`llm_runtime.rs::get_llm_runtime_for_agent`** calls
  `ensure_instance_capabilities(backend)` before building the cache key,
  so a stale DB row is corrected to current layered-detection output
  (registry → heuristic) before the multimodal decision is made.
- **User override preserved**: `multimodal_user_override` remains sacred
  in both paths. Refresh never clobbers a user override.

#### Regression tests
- `test_ensure_instance_capabilities_refreshes_stale_text_model` —
  verifies a DeepSeek-V4 row with stale `supports_multimodal=true` is
  downgraded to `false`.
- `test_ensure_instance_capabilities_respects_user_override` —
  verifies user override wins over auto-detection.

### Backend — Shared dashboard proxy

- **`is_share_proxy_path_allowed`** (`handlers/dashboards.rs`) now allows
  `frontend-components/` GETs through the share proxy. Community widget
  manifests and JS bundles are needed for rendering shared dashboards
  that use community widgets. Install/uninstall endpoints remain blocked
  by the existing method check.

### Upgrade notes

- **iOS PWA users**: delete the existing home-screen icon and re-add it.
  iOS caches web clip icons aggressively; the new transparent-background
  icon won't appear until the cache is invalidated.
- **Desktop PWA users** (Chrome/Edge): uninstall via `chrome://apps`,
  clear browser cache for the site, then re-install. Chrome caches PWA
  icons inside `~/Applications/Chrome Apps.localized/<App>.app/Contents/
  Resources/app.icns` and does **not** refresh that file when the source
  manifest changes — only on first install.
- No data migrations.
- No breaking API changes.

### Device command payload pipeline

A focused overhaul prompted by real-world NE301 field reports where
`capture` failed to render (`placeholder ${request_id} was not given a
value`) and the MQTT downlink topic could not be configured from the UI.

#### New structured renderer (`crates/neomind-devices/src/payload_template.rs`)
- Replaces five classes of `str.replace` bug — placeholder syntax drift,
  quote collision, type erasure, JSON injection, reactive validation —
  with a JSON-aware tree walker.
- **4-phase pipeline**: (1) state-machine scan rewrites `${name}` into
  `__PH:name__` sentinels while preserving JSON validity; (2) `serde_json`
  parse; (3) recursive tree walk replacing sentinel leaves; (4) reserialize
  as compact JSON.
- **Typed substitution** via `MetricValue` variants — Integer/Float/
  String/Boolean/Null/Array all preserve their JSON types. Binary values
  are rejected (`RenderError::BinaryUnsupported`).
- **Quote-insensitive**: `"${var}"` and `${var}` produce identical typed
  output — template authors can keep or omit quotes for readability.
- **Non-JSON fallback** for legacy bare-string payloads (HASS-style
  `ON`/`OFF`), bypassing the JSON path entirely.
- **13 unit tests** including NE301 protocol contract tests.

#### `service.rs::build_command_payload`
- Now merges `command_def.fixed_values` (template-declared constants the
  user never sees) under user-supplied params before rendering. User params
  win on key collision. Previously the production path ignored
  `fixed_values` entirely.
- **`request_id` auto-injection**: when a template references
  `${request_id}` but neither user nor `fixed_values` supplied one, the
  service mints `req-<uuid>`. Templates therefore no longer need to
  declare `request_id` in `parameters` — it is pure system plumbing and
  should never surface in a UI form. Three regression tests cover the
  merge, injection, and NE301 contract scenarios.

#### `adapters/mqtt.rs::send_command`
- Publishes the already-rendered payload **verbatim**. The previous
  implementation re-parsed the rendered string as `HashMap<String, Value>`
  and re-serialized — destroying bare-string payloads via
  `unwrap_or_default()` collapse to `{}` and randomising key order via
  HashMap iteration.
- Deleted the dead `send_command_mqtt` method (~80 lines).

#### Deletions and delegations
- `protocol/mqtt_mapping.rs::render_payload_template` now delegates to
  `payload_template::render`; updated test to expect compact JSON
  (`{"action":"set","interval":60}`).
- Deleted dead `MdlRegistry::build_command_payload` (~70 lines, zero
  callers, same `${{var}}` double-brace bug as the legacy service path).

#### NE301 template aligned with real device protocol
- `crates/neomind-storage/src/builtin_types/ne301_camera.json`:
  - **Capture** (`{"cmd": "capture", "request_id": "${request_id}"}`):
    zero parameters. Removed fabricated `enable_ai` / `chunk_size` /
    `store_to_sd` fields the device silently ignored. Removed `request_id`
    from `parameters` (auto-injected by the service).
  - **Sleep** (`{"cmd": "sleep", "request_id": "${request_id}", "params":
    {"duration_sec": ${duration_sec}}}`): only `duration_sec` user-facing
    parameter. Removed `request_id` from `parameters`.
  - Verified against the real NE301 wire format provided by the device
    vendor.

#### Auto-onboarding hygiene
- **Self-echo suppression**: new `outbound_command_topics:
  Arc<RwLock<HashSet<String>>>` field on `MqttAdapter`. `send_command`
  inserts the resolved topic before each publish; the inbound handler
  checks membership and skips auto-onboarding on hit. Fixes the log-spam +
  phantom-discovery pattern where every `capture`/`sleep` publish was
  reflected by the embedded broker back through the wildcard subscription,
  generating `Triggering auto-onboarding for non-standard topic:
  ne302/2819FD/down/control` plus a bogus discovered-device row.
- **LWT/status broadcast filtering**: new helper
  `looks_like_non_telemetry_topic(topic)` returns true for topics
  containing a `status` segment or ending in
  `online|offline|connected|disconnected|lwt|will` (near-universal LWT
  signatures). Fixes the field observation where `aicam/status/offline`
  (NE301's MQTT LWT) was being parsed as `device_id=status, is_binary=true`
  and registered as a phantom device.
- **Filter ordering fix**: the self-echo and LWT/status filters now run
  AFTER the `topic_to_device` mapping lookup, not before. Previously, a
  registered device whose telemetry topic contained a `status` segment
  or ended with `online`/`offline` (common in real IoT firmware) had its
  telemetry silently dropped by the filter — the device list showed stale
  `last_seen` and no status updates even though the device was actively
  publishing. Registered-device telemetry now always reaches the extraction
  pipeline regardless of topic naming; the filters only apply to unknown
  topics entering the auto-onboarding path.
- Regression tests `test_lwt_and_status_topics_skip_auto_onboarding` and
  `test_status_topic_filter_is_aggressive_by_design` document the contract.

#### Device detail page showed "从未上线" after server restart
- `get_device_handler` and `get_device_current_handler` read
  `device_status.last_seen` directly from the in-memory status map.
  After a server restart this map is empty, so every device got
  `last_seen=0` → `last_seen=null` in the JSON response → frontend
  rendered `disconnected` ("从未上线") even for devices that were
  previously online with persisted `config.last_seen` in redb.
- Both handlers now use the same `effective_last_seen` logic as the
  list handler: prefer `config.last_seen` (persisted), fall back to
  `device_status.last_seen` (in-memory). After restart, devices with
  a real persisted timestamp correctly show `offline` instead of
  `disconnected`.

#### Heartbeat TOCTOU race — stale mark overwrites fresh reconnection
- The heartbeat monitor ran in two phases: (1) scan all devices and
  collect stale ones into a vector, (2) mark each stale device offline.
  Between these phases, a `DeviceMetric` event could arrive and set the
  device back to `Connected` with a fresh `last_seen`. Phase 2
  unconditionally overwrote the status to `Disconnected` and fired
  `DeviceOffline` — so the frontend list received `DeviceMetric`→online,
  `DeviceOnline`→online, then `DeviceOffline`→offline (last event wins).
  The device showed offline in the list despite just having sent data.
- Phase 2 now re-checks each device's current `last_seen` under a read
  lock before marking it offline. If the device received fresh data
  after the scan phase (`entry.last_seen > stale_last_seen`), the
  offline mark is skipped entirely.

#### Dead config field removed
- `EmbeddedBrokerConfig.connection_timeout_ms` was defined (default
  60000) but never passed to the rmqtt builder — it was dead code from
  an earlier design iteration. Removed from the config struct, its
  default function, the `Default` impl, the config.toml loader, and the
  broker config DTO. rmqtt uses its own internal keep-alive enforcement
  (1.5× client-declared keep-alive via `keepalive_backoff=0.75`).
- The background heartbeat loop in `service.rs` previously collapsed any
  `Connected` device whose `last_seen` exceeded the effective offline
  timeout to `Disconnected`, even when the MQTT session itself was still
  alive (as tracked by `DevicePresenceHook` → `transport_connected`).
  This silently threw away the transport signal: the in-memory status
  diverged from reality, and the device had to fully re-establish its
  `Connected` state on the next telemetry tick instead of seamlessly
  recovering.
- The stale-check now also requires `!status.transport_connected`, so a
  device with an alive MQTT session but no recent data stays in
  `Connected`. The DTO layer still reports `online=false` (because
  `is_connected_within` checks `last_seen`), and `transport_connected`
  continues to flow through to the frontend, which correctly renders the
  `connectedIdle` state. Only when the broker actually fires
  `ClientDisconnected` (keep-alive timeout, TCP RST, etc.) does
  `transport_connected` flip to `false` and the heartbeat then collapses
  the status to `Disconnected`.

#### Frontend — command topic always configurable
- `EditDeviceDialog`, `AddDeviceDialog`, `AddDeviceGlobalDialog`: removed
  the `{hasCommands && ...}` gate around the `command_topic` input.
  Previously the downlink-topic field disappeared whenever the frontend's
  cached device-types list didn't include the target type — even when the
  device and protocol supported commands — leaving the user unable to
  configure a downlink channel from the UI.
- The `hasCommands` flag is retained in the Edit/Add dialogs purely to
  drive the **auto-fill convenience** (defaulting `command_topic` to
  `device/{type}/{id}/downlink` only when commands exist); the field
  itself is now always visible.
- Added `commandTopicHint` help text explaining the field semantics.

#### Frontend — command-parameter UX refactor
- New `ParameterForm` component iterates a command's parameters with
  consistent grouping, conditional visibility, and validation hints.
- New `ParameterInput` renders a single parameter with type-appropriate
  control (text, number, select, textarea, checkbox).
- New `seedCommandDefaults` initialises parameter values from declared
  defaults instead of the previous per-type fallback ladder.
- New `parameterExpr` minimal evaluator for `ParameterDefinition.
  visible_when` conditional rendering.
- `CommandButton` (dashboard widget) refactored onto the new
  `ParameterForm`/`seedCommandDefaults` pipeline; deleted inline default
  seeding and ad-hoc param synthesis.
- `DeviceDetail` command-sending surface refactored to match.
- Added `ParameterGroup` type to `web/src/types/device.ts`.
- i18n: added `selectValue`, `binaryPlaceholder`, `allParametersFixed`,
  `generalGroup`, and `range.{min,max}` keys (en + zh).

#### Command payload pipeline — upgrade notes
- **Device-type templates referencing `${request_id}`** in their
  `payload_template` no longer need to declare it in `parameters`. The
  service auto-injects `req-<uuid>`. Existing templates that still
  declare `request_id` in `parameters` will continue to work — the user
  value (if supplied) wins; otherwise auto-injection fills it in.
- **Device-type templates with `fixed_values`** now actually see those
  values merged into the rendered payload on the production path.
  Previously `fixed_values` was honoured only by a dead code path.
- **NE301 `ne301_camera` builtin**: the corrected template is seeded into
  `devices.redb` only on fresh databases. Existing deployments must
  re-import the type via **Import from Cloud** to pick up the zero-param
  `capture` command.

### Post-release — device transport & status consistency

- **Broker learns `client_id → device_id` mapping from publish topics.** When a
  device uses an MQTT `client_id` that differs from its NeoMind `device_id`
  (e.g. a camera with a hardcoded client `NE302-000000` registered as
  `2819FD`), transport connect/disconnect events previously fired for the raw
  client_id and were silently dropped by the frontend's status updater. The
  `DevicePresenceHook` now also hooks `MessagePublish`, resolves the publish
  topic to a registered device via `DeviceRegistry::find_device_by_telemetry_topic`,
  and caches the mapping. All subsequent `ClientConnected` / `ClientDisconnected`
  events for that client_id carry the correct NeoMind `device_id`, so
  `transport_connected` actually toggles for these devices and the 4-state UI
  (`online` / `connectedIdle` / `offline` / `disconnected`) works as designed.
  Falls back to the legacy passthrough when the registry is empty or the topic
  is unknown.
- **Detail-page fetch now propagates fresh status to the list cache.**
  `fetchDeviceDetails` and `fetchDeviceCurrentState` previously only wrote to
  `deviceDetails` / `deviceCurrentState`, leaving `state.devices` (the list
  cache) untouched. With a 10s `fetchCache` TTL, returning from the detail
  page to the list within that window showed stale `online` / `last_seen`.
  Both fetchers now merge the fresh `online`, `status`, `last_seen`,
  `transport_connected`, and `transport_changed_at` into the matching
  `devices` entry, so the list shows consistent state immediately.
- **`connectedIdle` label renamed to "连接中·待机" / "Connected·Standby".**
  The previous "已连接·空闲" ("Connected·Idle") read as "the device is doing
  nothing", confusing users into thinking it was unhealthy. "Standby"
  correctly conveys that the MQTT session is alive and the device is ready
  to accept commands.
- **External broker config dialog now warns about transport status
  limitation.** When NeoMind connects to an external MQTT broker (not the
  embedded one), it cannot detect device MQTT session state, so the 4-state
  model degrades to 3-state. A schema-driven notice banner in the adapter
  config dialog explains this at creation time, rather than building a costly
  `$SYS` / HTTP-API presence sync that external-broker users don't need.

## [0.8.21] - 2026-06-22

### Overview

Two themes: (1) **webhook URL resolution correctness** — closing the loop on 0.8.20's
server-URL work with proper reverse-proxy discrimination, a canonical frontend hook,
and memory safety for multipart payloads; (2) **device offline alert rule** — exposing
`__last_seen_age_secs` as a virtual metric so users can build "alert if no telemetry
for N hours" rules without touching device configs.

### Security — Webhook hardening (0.8.20 follow-ups)

#### Reverse-proxy header discrimination (`handlers/common.rs`)
- **`Host` header alone no longer trusted** (`resolve_server_url`): every HTTP request
  carries `Host`, and its value just echoes whatever the client typed in the URL. The
  previous logic treated `Host: localhost:9375` from a browser/curl as a reverse-proxy
  signal and returned `http://localhost:9375` as the canonical webhook URL — which
  broke display for every device-facing surface (Tauri desktop, browser-via-SSH-tunnel).
  New logic requires an explicit reverse-proxy indicator (`X-Forwarded-Proto` **or**
  `X-Forwarded-Host`) before `Host` is trusted. Falls through to LAN-IP auto-detection
  otherwise, bringing webhook URL resolution in line with MQTT broker IP display.
  Closes the "Host spoofing leaks canonical URL" concern raised in the 0.8.20 audit
  comment block.
- **`X-Forwarded-Host` now honored** alongside `X-Forwarded-Proto`. Either is sufficient
  to mark the request as reverse-proxied. `X-Forwarded-Host` takes precedence over raw
  `Host` when both are present (nginx `proxy_set_header X-Forwarded-Host $host` pattern).
- **Tests**: added `test_resolve_server_url_host_alone_not_trusted` and
  `test_resolve_server_url_forwarded_host_alone_trusted` to lock in the discriminator.

#### Memory amplification caps (`handlers/devices/webhook.rs`)
- **`DefaultBodyLimit::max(8 MB)`** on webhook routes: was axum default (2 MB, broke
  typical 1080p JPEG uploads) then 16 MB (no upper bound on memory amplification).
  8 MB accommodates a 1080p JPEG with headroom while blocking 4K raw uploads; paired
  with the per-value guard below, caps total memory amplification at ~40 MB per
  concurrent request (base64 inflation + pipeline clones).
- **Per-value string size guard** (`MAX_VALUE_STRING_SIZE = 2 MB`,
  `enforce_max_string_size`): pathological JSON with a single 10 MB base64 string
  would have been accepted by the body limit but still cloned ~5× through the
  telemetry pipeline. The guard rejects oversized scalar strings before they enter
  the EventBus. Content-Type-aware: `image/*` uploads and multipart parts bypass
  the guard since they encode binary intentionally and are already bounded by the
  body limit.
- **RFC 2046 boundary validation** (`is_valid_boundary`): rejects malicious
  boundaries that could hijack the multipart parser (tspecials, whitespace, control
  chars, length > 70).
- **Multipart part count cap** (`MAX_MULTIPART_PARTS = 64`): prevents memory
  exhaustion from pathological multipart payloads with thousands of parts.
- **Multipart parser** (hand-rolled, not `axum::extract::Multipart`): tolerates
  CRLF/LF mix, missing part headers, missing `name=` field. Supports camera devices
  that POST `multipart/form-data` with `metadata` (JSON) + `image` (JPEG) parts.
- **Error response sanitized**: catch-all no longer leaks `e.to_string()` — returns
  generic `ErrorResponse::internal("Webhook processing failed")`.

#### Authentication hardening (`adapters/webhook.rs`)
- **Constant-time comparison for `api_key` and `webhook_token`** (new helper
  `constant_time_eq`): replaces direct `==` to close the timing-attack surface.
  Length-mismatch early exit is preserved (industry standard; libsodium does the
  same). Helper duplicated locally rather than imported cross-crate from
  `neomind-api::auth::constant_time_eq_str` to avoid breaking layering.
- **`update_device_handler.offline_timeout_secs`**: confirmed direct assignment
  (NOT `.or(existing)`) — this is intentional so JSON `null` clears the override.
  Audited as correct; documented in CLAUDE.md gotcha #5.

### Frontend — Canonical server URL (`lib/server-url.ts`, new)

- **`useServerUrl()` hook** (React 18 `useSyncExternalStore`): replaces
  `getServerOrigin()` in 7 webhook DISPLAY call sites. Browser mode returns
  `window.location.origin` directly when non-localhost (the URL the user typed is
  exactly what devices should use); falls through to backend consultation only
  when the user is accessing via `localhost`/`127.0.0.1` (SSH-tunnel case) or in
  Tauri desktop mode. `getServerOrigin()` is preserved for fetch/WS calls where
  `localhost:9375` is correct (frontend→backend on the same machine).
- **`prefetchServerUrl()` warm-up** in `App.tsx`: module-level cache populated on
  app mount, so by the time any webhook dialog opens the LAN IP is already
  resolved — no localhost flash on first render. Cross-component subscription via
  `useSyncExternalStore` ensures all displays update atomically when the prefetch
  resolves.
- **`/api/system/network-info` extended** (`handlers/basic.rs`): response now
  includes `server_url` and `server_url_source` from `resolve_server_url(headers)`,
  alongside the existing `ssid` and `ip` fields.

### Added — Device offline alert rule
- **New virtual metric `device:<id>:__last_seen_age_secs`**: enables rules that
  fire when a device has had no telemetry for a configured duration. A 60s
  background task (`DeviceStatusEmitter`) refreshes the metric for every device
  currently referenced by a rule subscription. The emitter pushes `0` while
  the device is online (age < `effective_offline_timeout`) and the actual age
  once offline — so a rule like `age > 300` only starts firing when the device
  is genuinely considered offline by the platform. Validator enforces ≥60s
  cooldown (matches the emitter tick) for virtual-metric rules; production
  guidance is 5 min – 1 h to avoid alert fatigue. The rule UI adds a
  "设备离线告警 / Device offline alert" template (default 12h, Critical severity)
  for one-click setup, plus a "System metrics / 系统指标" group in the rule-builder
  metric dropdown exposing `__last_seen_age_secs`.
  See `docs/superpowers/specs/2026-06-22-device-offline-rule-design.md`.
- **`test_rule_handler` computes `__last_seen_age_secs` on-demand**: the 60s
  emitter may not have ticked yet when a user tests a freshly-created rule.
  The handler now computes the current age inline (same semantics: 0 while
  online, actual age once offline) so users can test rules immediately.

### Added — `__webhook_image` system metric (fault-tolerant image fallback)
- **Problem**: NE301/NE302 cameras upload images via webhook multipart, but the
  first image part was only aliased to `{image_data, frame, snapshot}`. If the
  device-type template's image metric used a different name (or had no image
  metric at all), the uploaded image silently disappeared into `_raw` and was
  unrecoverable in the frontend.
- **Fix**: multipart parser now aliases the first image part to
  `__webhook_image` in addition to the existing names. The unified extractor
  learns `SYSTEM_PASS_THROUGH_KEYS` — keys with the `__` prefix that bypass
  template matching and are always extracted if present. Result: any
  webhook-uploaded image is always recoverable via
  `device:<id>:__webhook_image`, regardless of device-type template naming.
  Mirrors the existing `__last_seen_age_secs` convention.
- **Null-guard regression fix**: `extract_by_path` returns
  `Ok(Some(Value::Null))` for missing keys (legacy semantics), so the
  pass-through explicitly skips null values — otherwise every webhook payload
  would synthesize a phantom `__webhook_image: null` metric.

### Tests
- 9 webhook multipart / memory-guard unit tests (all passing).
- 2 `resolve_server_url` tests covering the Host-only rejection and
  X-Forwarded-Host-only acceptance paths (23 total in `handlers::common::tests`).
- 1 `constant_time_eq` test covering equal / differing / empty / length-mismatch paths
  (11 total in `adapters::webhook::tests`).
- 2 new unified_extractor regression tests for the `__webhook_image`
  pass-through (present-case + null-guard phantom-rejection), 10 total in
  `unified_extractor::tests`.
- All 83 `neomind-devices` lib tests pass (webhook, registry, service, telemetry,
  unified_extractor).
- All 25 `neomind-rules` lib tests + 2 offline-rule integration tests pass.

## [0.8.20] - 2026-06-22

### Overview

Three themes: (1) **webhook security hardening** — wiring adapter-level IP/API-key controls that were silently no-ops, rate-limiting inbound POSTs, throttling discovery events, and correctly resolving the server URL behind HTTPS proxies; (2) **mobile layout redesign** for settings & drill-down views; (3) **PWA polish** plus a long tail of mobile UX fixes (pagination, header overflow, dialogs). No breaking API changes; no new runtime dependencies.

### Security — Webhook

#### Dead-code controls wired to real values
- **`validate_request` always no-op** (`crates/neomind-devices/src/adapters/webhook.rs` + `crates/neomind-api/src/handlers/devices/webhook.rs`): the handler forwarded `(None, None)` for both `X-API-Key` and remote IP, making the adapter-level API key check and IP allow/block lists dead code. Now forwards the real `X-API-Key` header and remote IP from `ConnectInfo<SocketAddr>`. *(4aab3bbc)*
- **`ConnectInfo<SocketAddr>` silently None app-wide** (`server/mod.rs`): server bound without `into_make_service_with_connect_info`, so every `Optional<ConnectInfo>` extractor degraded to None and every IP-based control was a no-op. Now enabled globally. *(4aab3bbc)*
- **`get_webhook_url_handler` was public** (`server/router.rs`): leaked device existence (404 vs 200) and the configured `NEOMIND_SERVER_URL` to unauthenticated callers. Moved to protected_routes. *(4aab3bbc)*

#### Rate limiting & discovery throttle
- **Webhook POST rate limit** (`server/middleware.rs` + `router.rs`): webhook routes now live in a dedicated `webhook_routes` block behind `webhook_rate_limit_middleware`. The composite `client_id` includes `device_id` from the URL path, so devices sharing an adapter API key still get independent buckets. *(4aab3bbc)*
- **Per-IP discovery throttle** (`adapters/webhook.rs::process_webhook`): default 30/min (configurable via `discovery_rate_per_minute`). Caps `DeviceDiscovered` emissions to stop auto-onboard / LLM amplification when attackers rotate `device_id`s. Telemetry metrics still process when the cap is hit — only the event is suppressed. *(4aab3bbc)*

#### Server URL resolution behind proxies
- **Hardcoded `http://localhost:9375` behind HTTPS proxy** (`handlers/common.rs::resolve_server_url`): webhook URLs returned by `/api/devices/:id/webhook-url` and `neomind system info` were always `http://` when `NEOMIND_SERVER_URL` was unset. Behind an HTTPS reverse proxy (typical prod), devices hit a 301 from nginx and either silently dropped the POST body on redirect or failed outright. New 3-tier priority chain: `NEOMIND_SERVER_URL` env > `X-Forwarded-Proto` + `Host` headers > localhost fallback. Response now includes a `url_source` tag (`env | proxy_header | fallback`) plus a `hint` field for fallback cases. *(663e94df)*
- **`neomind system info` CLI** (`cli-ops/src/system.rs`): surfaces `url_source` alongside `network.api_url` and `device_connection.webhook.url`, plus a top-level `url_hint` with operator guidance pointing at both `NEOMIND_API_BASE` (CLI side) and `NEOMIND_SERVER_URL` (server side). *(663e94df)*
- **`.env.example`**: documents the priority chain and the HTTPS deployment gotcha. *(663e94df)*

#### Tests
- **3 webhook unit tests** (`tests/webhook_*.rs`): `validate_request` IP/API-key enforcement, per-IP discovery throttle (caps `DeviceDiscovered` while metrics still process), and `resolve_server_url` priority chain (env > proxy_header > fallback). *(704eb8b5)*

### Mobile UI — Pagination & drill-down follow-ups

### Mobile UI — Pagination & drill-down follow-ups

#### Pagination
- **Skills panel mobile infinite scroll** (`web/src/pages/agents-components/SkillsPanel.tsx`): changing page on mobile now APPENDS new items (deduped by id) instead of replacing the list and scrolling back to page 1. Desktop keeps the replace + scroll-to-top behavior. Mirrors the canonical pattern already used in `messages.tsx` and `data-explorer.tsx`.
- **PushTargetsTab cumulative slice** (`web/src/components/datapush/PushTargetsTab.tsx`): applied the automation.tsx client-side cumulative slice `(0, page * pageSize)` on mobile so previous items stay visible. Previously page 2 replaced page 1, losing context.
- **Pagination count text hidden on mobile** (`web/src/components/shared/Pagination.tsx`): the `"共 N 条 / 第 x / y 页"` strip now uses `hidden md:block` — manual pagination inside dialogs has too little horizontal space.
- **Manual pagination inside FullScreenDialog**: `DeviceDetail` Metric History dialog and `DeliveryHistoryPanel` now pass `hideOnMobile={false}` so explicit page buttons always render. The mobile infinite sentinel relies on the outer page scroll container, which doesn't exist inside a FullScreenDialog — without the override the dialog got stuck on page 1.

#### Device detail
- **Header overflow with long names** (`web/src/pages/devices/DeviceDetail.tsx`): added the `min-w-0 flex-1` + `shrink-0` icon chain so long device names truncate instead of forcing horizontal scroll on mobile.
- **MobilePageHeader title override** (`web/src/pages/devices.tsx`): when a device detail view is open, the mobile header now shows the device name (falling back to "Device detail") via `mobileHeader.titleOverride`, matching the desktop breadcrumb. The duplicate inline back button is hidden on mobile (`hidden md:inline-flex`) since `leftExtra` already provides one.

#### Other mobile follow-ups
- **Grid overflow & truncate min-w-0** across 17 files (`e38c7432`): swept through all list/card layouts where flex children had implicit `min-width: auto` and pushed content past the viewport.
- **Mobile tabs**: agent/channel/extension dialog tabs now wrap instead of horizontal-scroll; extension dialog tabs get larger tap targets; mobile category tabs in `UnifiedDataSourceConfig` switch to a grid.
- **Unified design tokens, button scale, icon buttons** (`faaab85d`): design-token sweep to kill stray raw Tailwind palette usage that slipped through earlier audits.

### PWA

- **Install metadata** (`web/index.html`, `web/public/site.webmanifest`): added `theme-color` (with `prefers-color-scheme` light/dark variants), `application-name`, `apple-mobile-web-app-capable`, `mobile-web-app-capable`, `apple-mobile-web-app-title`, `format-detection`. Manifest gained `id`, `scope`, `display_override: ["window-controls-overlay", "standalone"]`, `lang`, `dir`, `categories`, and split the icons into separate `purpose: "any"` and `purpose: "maskable"` entries (some browsers reject combined-purpose icons). `background_color` switched to `#1a1a1f` to match dark mode.
- **Status bar style** (`web/index.html`): `apple-mobile-web-app-status-bar-style` set to `default` (not `black-translucent`). `black-translucent` overlays the webview behind the status bar, which dropped the top safe-area inset and made the sticky header appear transparent on iOS. `default` keeps the status bar opaque and the webview starts below it — more reliable given NeoMind's many sticky headers.
- **No new dependencies**: this release does NOT add `vite-plugin-pwa` or any PWA runtime package. All improvements are pure HTML/manifest meta + the existing backend-driven theme switching.

### Data Explorer

- **History table** (`web/src/pages/data-explorer.tsx`): replaced the raw `<table>` wrapped in a nested `<ScrollArea h-[400px]>` with `ResponsiveTable`. Quality column auto-hides when every row has null quality. Truncated values get a `title` tooltip. Added a count badge next to the "History" heading.
- **Time-range select** (`web/src/pages/data-explorer.tsx`): normalized the dropdown from `w-[110px] h-8 text-xs` to the standard `w-[140px]` (default `h-10 text-sm`) so it stops looking visually out-of-place next to sibling controls.

### Mobile UI — Sticky headers & card overflow

#### Sticky header background gaps
- **PageLayout scroll container** (`web/src/components/layout/PageLayout.tsx`): added `bg-background overscroll-none` so the iOS rubber-band bounce never exposes a transparent strip above the first child.
- **Sticky drill-down headers** (LLM / MQTT / Webhook): replaced the broken `-mt-2 pt-2` hack (which fails when the element is "stuck" — negative margin-top shifts the border-box DOWN, re-exposing the gap) with a `before:` pseudo-element that paints an 8px `bg-background` strip above the header. Works in both natural-flow and stuck states.
- **Desktop PageHeader strip**: added `bg-background` to the title wrapper and `headerContent` (tabs/buttons) wrapper so the title → tabs → scroll-container transition is visually seamless.

#### Card overflow on narrow screens
- **Multi-instance grids** (LLM backends, MQTT brokers, webhook adapters): changed `grid gap-4 md:grid-cols-2` to `grid-cols-[minmax(0,1fr)] md:grid-cols-2`. Grid items have implicit `min-width: auto`, so long broker URLs / instance names pushed cards wider than the viewport. `minmax(0,1fr)` allows the column to shrink, letting `truncate` + `min-w-0` work.
- **CardTitle truncate chain**: added `min-w-0` to the outer flex-1 wrapper, the title row, and the CardTitle itself in both UnifiedLLMBackendsTab and UnifiedDeviceConnectionsTab.

#### Redundant spacing
- **Settings page** (`web/src/pages/settings.tsx`): removed the mobile `<div className="pt-2">` wrapper around tab content. PageLayout's scroll container already adds `pt-2` on mobile; the double padding created a 16px gap that the sticky header's 8px `::before` couldn't cover.

#### Mobile drawer consolidation
- **MobileNav** (`web/src/components/layout/MobileNav.tsx`): removed Instance and About rows. Instance manager moved to Settings → About tab; About was already accessible from Settings. Theme/Language quick toggles retained. Drawer now focuses on navigation only.

#### Top-bar button consistency
- **chat.tsx** and **PageTabs.tsx**: unified all top-bar action button icons to `h-5 w-5` (20×20px). Previously chat.tsx used inline `style={{ width: 18, height: 18 }}` and MobileTabActionsCompact used raw icon sizes, creating visual inconsistency with the hamburger's `h-5 w-5`.

## [0.8.19] - 2026-06-18

### Overview

Multi-round security & reliability audit (rounds 3–19). 24 commits across 6 audit domains: agent executor, rules engine, LLM backends, storage, CLI ops, API auth, devices, messages, data-push, extensions. Several critical security fixes (zip-slip paths, public admin-register, broken channel-disable, WebSocket auth bypass), plus numerous crash-avoidance and concurrency hardening fixes. No breaking API changes; all fixes are drop-in.

### Security

#### Zip-slip / path traversal
- **Extension `install_sync`** (`crates/neomind-core/src/extension/package.rs`): manifest-controlled `binary_rel_path` and bundled-library paths were joined raw to `ext_dir`, allowing a malicious `.nep` to write binaries outside the install directory via `../` traversal. Now routed through `safe_join_within`. The async install path was already defended via `file_name()`; `install_sync` (used by `POST /api/extensions/upload/file`) was missed. *(Round 16, `7051afb2`)*
- **Extension `extract_directory` / `extract_directory_sync`** (same file): zip entry names were joined directly to `dst_dir`. A malicious community-marketplace `.nep` could ship `frontend/../../etc/cron.d/backdoor`. *(Round 3, `185d6c33`)* — central defense via `safe_join_within` with tests for plain traversal, mid-path `..`, absolute paths, and cur-dir no-op.

#### Public endpoints that shouldn't be
- **`POST /api/auth/register`** (`crates/neomind-api/src/handlers/auth_users.rs`): read `role` from the request body, so anyone on the network could self-register an admin JWT and bypass the admin-only `create_user_handler`. Now always creates `UserRole::User`; the `role` field is still accepted for backwards-compat with older clients but silently ignored. *(Round 16, `7051afb2`)*
- **`POST /api/setup/llm-config`** (`crates/neomind-api/src/handlers/setup.rs`): public endpoint that wrote the active LLM backend config (including API key) without checking `users.is_empty()`. After server boot, anonymous callers could redirect agent traffic to attacker-controlled endpoints or exfiltrate keys. Now gated by the same first-time-setup invariant used by `initialize_admin_handler`. *(Round 16, `7051afb2`)*
- **`x-internal-proxy: share` auth bypass** (`hybrid_auth_middleware`): the header alone granted User role, exploitable from the network because the server binds 0.0.0.0 by default. Now requires a second `x-internal-proxy-secret` header matching a fresh 32-byte per-process random secret. Constant-time compare. *(Round 3, `e179b0df`)*

#### Credential handling
- **Plaintext password fallback** (`auth_users.rs`): when bcrypt failed (password >72 bytes, RNG unavailable), `hash_password` silently degraded to `format!("fallback_hash_{}", password)` — cleartext storage, with `verify_password` doing direct string comparison. `hash_password` now returns `Result` and propagates errors; `verify_password` refuses legacy `fallback_hash_` entries and logs a critical warning (admin must reset affected accounts). *(Round 3, `185d6c33`)*
- **MQTT credential creation TOCTOU** (`add_credential_handler`): uniqueness check and insert ran as two separate redb transactions; concurrent requests for the same username both passed the check, second write silently overwrote the first credential's bcrypt hash while both callers got HTTP 200. New `try_add_mqtt_credential` does check-then-insert inside a single write transaction. *(Round 11, `defccf96`)*

#### Share proxy & dashboard auth
- **Share proxy allowlist** (`crates/neomind-api/src/handlers/dashboards.rs`): the previous blocklist silently allowed share-link holders to read every device, telemetry series, agent execution, and extension output. Switched to allowlist (telemetry/devices/extensions/agents/data-sources/messages read paths only); writes still blocked by method check. *(Round 15, `1f27e6e2`)*

#### Marketplace DoS
- **`market_install_handler` OOM** (`crates/neomind-api/src/handlers/extensions.rs`): called `.bytes().await` / `.text().await` on manifest/bundle responses with no size limit (only a 15s timeout). A compromised marketplace repo or tampered `NEOMIND_MARKET_URL` could serve a multi-GB payload buffered fully into memory. New `collect_capped` short-circuits on advertised `Content-Length > 10 MB` AND streams chunk-by-chunk to catch servers that omit/under-report length. *(Round 11, `ba9e1162`)*

### Critical Bug Fixes

#### Message channels
- **`set_enabled` didn't stop delivery** (`crates/neomind-messages/src/manager.rs:333`): `create_message` called `channel.is_enabled()` on the channel struct, whose internal `enabled` field is set once at factory create and never mutated by `set_enabled`. Disabling a channel via `PUT /channels/:name/enabled` kept delivery running while the UI reported it as disabled. New `ChannelRegistry::is_enabled_effective()` consults the registry override first; `create_message` uses it. *(Round 16, `7051afb2`)*
- **`set_enabled` wiped persisted filter** (`channels/mod.rs:493-501`): constructed a fresh `StoredChannelConfig` with `filter: ChannelFilter::default()`. Toggling enable silently turned any restricted channel into accept-all (since `get_filter` reads from disk on every send). Now preserves the existing filter. *(Round 16, `7051afb2`)*
- **Telegram CJK panic** (`channels/telegram.rs:111-115`): `&text[..4090]` sliced on byte index, panicking whenever a multi-byte character (Chinese, emoji) straddled the cut — taking down delivery for all subsequent channels in the loop. Now truncates on UTF-8 char boundary (`chars().take(4094)` + `…`). *(Round 16, `7051afb2`)*

#### Agent executor
- **`running_executions` slot leak** (`crates/neomind-agent/src/ai_agent/scheduler/...`): scheduler task inserted `agent_id` at the top but only removed it at a single trailing statement. Any intermediate exit (semaphore close, panic, cancellation) leaked the slot; after max_concurrent (10) leaks the scheduler silently skipped every future execution. RAII `RunningSlotGuard` removes via `Drop`. *(Round 12, `bc337d50`)*
- **Stale `Executing` agents on startup**: if the prior process died mid-execution (kill -9, OOM, crash, power loss), the agent row stayed in `Executing` because `StatusGuard` only fires on in-process drop. `reload_active_agents` filters by `Active` only, so such agents were silently dropped from the scheduler forever. New `reset_stale_executing_agents` runs once at startup and resets them to `Active` (not `Error` — environmental failure). *(Round 12, `af2e0d0a`)*
- **`update_memory` stale-snapshot overwrote failure journal** (gotcha #10): based write on `agent.memory.clone()` taken when agent was loaded. In the event-trigger retry path this snapshot overwrote the failure journal written by the prior attempt's outer `Err` branch. Now reloads latest memory from store before writing. *(Round 13, `50a61b70`)*
- **Empty event data skipped journal entirely**: `execute_internal`'s early return for empty event data skipped `update_memory`, leaving no trace while outer `Ok` counted the run as success in stats. Now writes `success:false` journal entry. *(Round 13, `50a61b70`)*
- **Prefixed metrics never triggered rules**: rule-engine subscription index only saw raw keys (`values.temperature`), rules authored against the stripped name (`temperature`) silently never fired. Mirror the prefix-stripping loop at the rule-engine trigger boundary. *(Round 13, `50a61b70`)*
- **`thinking_enabled` leaked into analytical LLM calls** (gotcha #7): `parse_intent_with_llm` (JSON extraction) and Phase 2 fallback summary inherited the backend's thinking mode, burning tokens on hidden chain-of-thought before a short response. Both now set `thinking_enabled: Some(false)`. *(Round 4, `d74e3898`)*

#### Extensions
- **Stuck extension process on command timeout** (`crates/neomind-extension-runner/...`): `execute_command` only cancelled the in-flight request tracker on Timeout; the extension process kept running, turning into a zombie where every subsequent command hit the same timeout. Now acquires the process lock and calls `kill_internal`, which restarts the extension cleanly via the death-monitor path. *(Round 9, `8b202505`)*
- **`restart_count` reset to 0 on crash-recovery reload**: crash-loop detection never accumulated — persistently crashing extensions (init panic, missing dep) were restarted forever instead of being disabled. `load()` now preserves `restart_count` and `last_restart_at` from any prior `info_cache` entry. *(Round 9, `6a184e24`)*
- **`cleanup_orphaned_runners` killed ALL instances' runners**: `pkill -f neomind-extension-runner` murdered every matching process system-wide — on multi-instance hosts, starting instance B killed all of instance A's live runners. Now scoped to processes whose PPID is 1 (kernel-reparented orphans). Skipped entirely when NeoMind itself runs as PID 1 (container init). *(Round 9, `6a184e24`)*

#### Devices
- **`unregister_device` left zombie MQTT subscriptions** (`crates/neomind-devices/src/service.rs`): only removed the registry entry; the adapter's topic subscriptions stayed on the broker. Messages kept arriving and getting discarded until connection drop or restart. `unregister_device` is now async and iterates adapters calling `unsubscribe_device` BEFORE registry removal. *(Round 9, `bff575ae`)*
- **MQTT adapter ignored custom `command_topic`** (`crates/neomind-devices/src/adapters/mqtt.rs:1333`): trait method received `_topic: Option<String>` but discarded it; `send_command_mqtt` always built `device/{type}/{id}/downlink`. Devices with non-standard command topics never received downlink commands. Now honors the device-configured topic. *(Round 16, `7051afb2`)*
- **Default-topic devices misrouted to discovery path** (regression from `e78df472`): default topic `device/{type}/{id}/uplink` was never inserted into `topic_to_device`, so `topic_to_device.contains_key(topic)` returned false for every default-topic device — registered devices were misrouted to discovery, re-triggering `DeviceDiscovered` indefinitely. *(Round 0, `8c158111`)*
- **`DevicePresenceHook` fired for internal clients**: `ClientConnected/Disconnected` fired for the embedded broker's own connections and external-broker bridge clients (both use `neomind-<broker_id>-<uuid>` client_id). Now skips any `neomind-` namespace client_id. *(Round 3, `e179b0df`)*

#### LLM backends
- **Capability refresh race reverted concurrent edits** (`instance_manager.rs::refresh_all_capabilities`): snapshotted instances, awaited Ollama `/api/show`, then wrote back the stale snapshot — silently reverting any concurrent user edits (name, endpoint, model, API key). Now re-fetches the current instance from the in-memory map after the await and merges only capability fields. *(Round 14, `c5d635b7`)*
- **Multimodal-disables-thinking rule was stale**: `adjust_capabilities_for_model` disabled thinking whenever a model was detected as multimodal — correct for 2024-era llava-class models but wrong for gpt-4o, qwen3.5-vl, gemini-2.0-flash-thinking, claude-opus-4 (all support both vision and thinking). Dropped the rule; `PATCH /capabilities` override remains as escape hatch. *(Round 14, `c5d635b7`)*
- **Stream drain after WS drop**: OpenAI/Ollama response handlers kept consuming the upstream HTTP body after the mpsc receiver was dropped (client closed chat, agent timeout, manual stop), burning output tokens and holding connection-pool slots. Added `tx.is_closed()` short-circuit at the top of each chunk loop. *(Round 14, `c5d635b7`)*

#### Sessions / timeseries
- **WS disconnect leaked LLM stream**: previously only persisted history, leaving the in-flight LLM stream running (burning tokens up to global timeout) and leaking the `cancel_senders` entry. Now calls `cancel_session` on disconnect, which both signals the stream and removes the entry. *(Round 13, `89756550`)*
- **`query_aggregated` panic on `bucket_size_secs=0`**: integer divide-by-zero aborted the process. Returns `Error::InvalidInput` instead. *(Round 13, `89756550`)*

#### Storage
- **ExtensionStore `.expect()` panics on concurrent uninstall** (`update_error_status`, `update_health_status`): used `.expect()` on a `table.get()` result that was only checked in a prior read txn. Concurrent uninstall between read and write would panic the process. Replaced with proper `None` handling inside the write txn. *(Round 14, `c5d635b7`)*

#### Data-push
- **Retry backoff wasn't interruptible by stop signal** (`scheduler.rs`): `deliver_with_retry` and `flush_batch` slept inside a plain `tokio::time::sleep`, so `PushScheduler::stop` blocked for the full backoff sum when a downstream destination was unreachable. New `sleep_or_cancel` races sleep against a cloned watch receiver. *(Round 12, `47d71fea`)*
- **`cleanup_logs` never invoked**: data-push.redb grew without bound in high-frequency push scenarios. New background task (15s startup delay, 24h cycle) calls `cleanup_logs(30)`. *(Round 3, `e179b0df`)*

#### Rules engine
- **`cleanup_history(30)` ran only once at startup**: long-running servers accumulated unbounded trigger history in `rule_history.redb` between restarts. New 24h-cycle background task with 20s startup delay. *(Round 12, `38293aba`)*

#### Memory
- **USER.md / KNOWLEDGE.md concurrent-write corruption** (`crates/neomind-agent/src/memory/...`): multiple call sites (background system-context task, agent-summary task, agent memory tool, user-initiated edits, section replacement) concurrently read-modify-wrote shared files with no serialization — one writer could clobber another. Added a `tokio::sync::Mutex` per shared file, held across each op (microseconds for typical memory sizes). *(Round 12, `12d2f69b`)*

#### Tauri desktop
- **Hide-to-tray with no tray**: when `create_tray_menu` failed (Linux WMs without StatusNotifierApplet, e.g. bare i3/sway), the close handler still called `prevent_close() + window.hide()` — no tray icon and no Dock to click left the user with an invisible but running app. Now gates hide-to-tray on tray creation success; falls through to normal close (macOS Dock reopen, Linux exit) otherwise. *(Round 12, `a4a86042`)*

### CLI / API Quality

- **CLI `create` handlers lost entity_id in response envelope** (`crates/neomind-cli-ops/src/{agent_cmd,rule,dashboard,llm,extension,transform}.rs`): read top-level `id` field, but API wraps entities in `{"data": {"id": ...}}` — chained CLI workflows (`neomind agent create ... && neomind agent status <id>`) always saw "unknown". Now extracts from `data.data`. *(Round 15, `1f27e6e2`)*
- **Windows `kill_process_by_pid`** (`crates/neomind-agent/src/toolkit/shell.rs`): called `TerminateProcess(pid, ...)` directly — `TerminateProcess` requires a real process handle, not a PID. Now opens a handle with `PROCESS_TERMINATE` first, terminates, and `CloseHandle`s. *(Round 15, `1f27e6e2`)*
- **`message_channels` invalid `min_severity` silently disabled filter**: `PUT /channels/:name/filter` accepted any string and coerced unrecognized values to `None`, silently turning a restricted channel into accept-all. Now returns 400 with the valid value list. *(Round 15, `1f27e6e2`)*
- **Ollama error response polluted Tauri terminal**: used `println!` which bypasses tracing. Switched to `tracing::warn!`. *(Round 14, `c5d635b7`)*

### JWT / Auth UX
- **JWT expiry boundary** (`validate_token`): `exp < now` strict less-than rejected tokens right at the boundary on clock-skewed clients. Now allows ±30s tolerance (industry-standard for JWT libraries). *(Round 3, `e179b0df`)*

### Internal Hygiene
- `clippy(mdl_format)`: replace 3.14 test value with 2.71 (deny-by-default `approx_constant` lint)
- `clippy(validator)`: escape zero-width space literal as `\u{200B}` (`invisible_characters` lint)
- `clippy(conversation_integration)`: drop always-true `u64 >= 0` assertion
- Deprecate `HeartbeatConfig::is_stale` (dead; tempts callers to bypass per-device `effective_offline_timeout`)
- `allow(deprecated)` on system_memory tests that intentionally exercise the legacy MarkdownMemoryStore API for backwards-compat coverage
- *(Round 0, `8c158111`)*

### Rounds 17–19 (follow-up audit passes)

- **EventBus receiver lag** (`crates/neomind-core/src/eventbus.rs`): `recv()` returned `None` on `Lagged` when the queue had already drained, silently dropping subscribers. Now loops to the next event. *(Round 17, `b1db83bd`)*
- **REST chat path missed memory snapshot** (`session.rs::process_message`): only the WS path injected `MemorySnapshot`, so REST `/api/sessions/:id/chat` ran without persisted user/knowledge context. *(Round 17)*
- **Thinking-model token waste on analytical calls** (`summarization.rs`): summarization LLM call ran with the agent's thinking flag still set. Now saves/restores `thinking_enabled` around the call. *(Round 17)*
- **Tool-result detection inverted** (`streaming/context.rs`): condition `tool_call_id.is_some() && role == "assistant"` was always false (tool results have `role == "tool"`); context compaction mis-classified tool messages. *(Round 17)*
- **Shell tool dedup false-positive** (`tool_loop.rs`): all shell calls shared signature `"shell|"` (used `action`, not `command`), so the loop-dedup guard treated every shell invocation as a duplicate. Signature now includes the command. *(Round 17)*
- **Memory tool session-id race** (`memory_tool.rs` / `sessions.rs`): handler-level writes to a global `memory_session_handle` before processing caused cross-session memory contamination under concurrency. Session id is now set on the agent's tool registry at the start of each `process` call. *(Round 17)*
- **`MemorySnapshot::load` panicked on current_thread runtime** (`snapshot.rs`): used `block_in_place`, which panics on single-threaded runtimes. Replaced with sync file reads via new `MarkdownMemoryStore::read_file_sync`. *(Round 17)*
- **Frontend double `/api/api/` prefix** (`ChatContainer.tsx`, `LLMBackendConfigDialog.tsx`): `fetchAPI("/api/skills")` doubled the prefix since `getApiBase()` already includes `/api`. *(Round 17)*
- **Path traversal in extension handlers** (`extensions.rs`): `serve_extension_asset_handler` and `uninstall_extension_handler` accepted raw `:id` path params; `%2F`-encoded `..%2F..%2F` bypassed axum routing. New `validate_extension_id` (alnum + `-`/`_` only) mirrors the existing `is_safe_skill_id` / `validate_component_id` pattern. *(Round 18, `b9eb8c6b`)*
- **Windows orphan cleanup killed all runners** (`isolated/manager.rs`): `taskkill /F /IM <exe>` matched every runner process system-wide. Replaced with PowerShell CIM enumeration + per-process parent-PID liveness check, killing only true orphans (PPID dead). *(Round 18)*
- **WebSocket event-stream auth bypass** (`handlers/events.rs`): the auth `while let Some(msg)` loop had no guard on natural exit — a client that half-closed or sent only Binary/Ping frames fell through into the event-sending loop unauthenticated. Now tracks an explicit success flag and closes the socket if the loop exits without auth. *(Round 19, `f54a8c47`)*
- **`PushScheduler::stop` held write lock across await** (`data-push/scheduler.rs`): serialised all target operations; a slow stop (retry backoff) blocked concurrent start/stop/update. Now removes under the lock, drops the guard, then awaits (mirrors `stop_all`). *(Round 19)*
- **Exponential backoff overflow** (`data-push/scheduler.rs`): `backoff *= 2` could overflow `u64` on pathological retry configs. Switched to `saturating_mul`. *(Round 19)*
- **JWT signature non-constant-time compare** (`auth_users.rs`): used `String::ne`; now reuses `crate::auth::constant_time_eq_str` (made `pub(crate)`) to avoid timing side-channel on signature bytes. *(Round 19)*

### Deferred (acknowledged, not fixed in this release)

Items identified in audit rounds 14–16 but deferred to avoid scope creep or because they require schema/lock-structure changes. Safe to ship without; tracked for follow-up.

- **JWT revocation**: `sessions` HashMap is write-only; logout and user-delete don't invalidate existing tokens until natural 7-day expiry. *(Round 16, A4)*
- **API key `permissions` field** is defined and tested but never enforced by any middleware. Read-only keys currently grant full access. *(Round 16, A5)*
- **Setup `initialize` TOCTOU**: `list_users()` and `register()` span an await with the lock released; concurrent racing setup is possible on first boot. *(Round 16, A6)*
- **Extension install archive-bomb**: compressed 100 MB upload can expand to ~100 GB; no cumulative uncompressed-size check. *(Round 16, A7)*
- **Telemetry compress mode**: 90-day window with 50-metric concurrent queries can pull ~388M points into RAM. *(Round 16, A8)*
- **Messages dedup TOCTOU** (read-check-write across two lock scopes) under concurrent rule firing. *(Round 16, M3)*
- **Channel filter disk read per send**: `get_filter` opens a redb read txn for every channel on every message — no in-memory cache. *(Round 16, M7)*
- **No retry / dead-letter on channel send failure**: webhook blip = permanent alert loss. *(Round 16, M8)*
- **MQTT data-push eventloop**: only polled inside `send()` with a 5s timeout; connection death during idle >60s isn't detected until next send. *(Round 16, P2)*
- **`extract_by_path` returns `Some(Null)` for missing keys**: template-driven extraction pollutes telemetry with null data points. *(Round 16, D2)*
- **Webhook device timestamp not validated**: clients can send `timestamp: 0` or far-future values. *(Round 16, D4)*
- **MQTT `#` wildcard mishandled**: treated as single-level match; `sensors/#` never matches `sensors/temp/room1`. *(Round 16, D5)*
- **`process_message` swallows parse errors as `0`**: malformed payloads become silent zero telemetry. *(Round 16, D7)*
- **Rule `{value}` placeholder only handles numeric**: string-triggered rules show literal `{value}` in alert text. *(Round 16, R1)*
- **Storage TOCTOU pattern**: 5 `AgentStore::update_*` methods, plus DeviceRegistry/InstanceStore equivalents, follow read-modify-write across two transactions. Needs a coordinated refactor with a write-txn-internal merge helper. *(Rounds 14)*

## [0.8.18] - 2026-06-17

### MQTT — Internal Broker Subscription Regression Fix

Fixes a regression introduced in `0.8.16` (`7903c7e3`) that silently broke device auto-discovery on the **internal embedded broker**.

- **Root cause:** when fixing external broker duplicate-subscription bugs, `self.config.subscribe_topics` was removed from `add_broker()`'s initial subscriptions. However, the internal embedded broker starts via `MqttAdapter::start()` → `add_broker()` (not `add_broker_with_tls`), and its config sets `subscribe_topics = ["#"]` to subscribe to ALL topics for auto-discovery. As a result, the internal broker only subscribed to `device/+/+/uplink` and `device/+/+/downlink`, and devices publishing to any custom topic (e.g. `ne101/abc`, `sensor/foo`) were silently dropped at the adapter boundary.
- **Fix:** restore `self.config.subscribe_topics` inclusion in `add_broker()`, with deduplication to avoid the original duplicate-subscription issue. `add_broker_with_tls` (external brokers) is unaffected because it takes `subscribe_topics` as an explicit parameter.
- **Symptom resolved:** custom-topic devices publishing to the embedded broker (port 8883) now correctly appear in Pending Devices after a few samples.

## [0.8.17] - 2026-06-17

### Pending Devices — Standard-Uplink Auto-Onboarding Fix

Fixes a silent-drop bug where devices publishing to standard uplink topics (`device/{type}/{id}/uplink`) were **never added to the Pending Devices draft list**, even when the device was unregistered.

- **Root cause:** in `mqtt.rs`, the `is_standard_uplink` branch extracted `device_id`/`device_type` from the topic, ran `UnifiedExtractor` (which returns 0 metrics for unknown device types), published `DeviceOnline`, and `return`-ed early — so `DeviceDiscovered` was never published and auto-onboarding never triggered. Only non-standard topics (e.g. `sensor/foo`) reached the auto-onboarding branch.
- **Fix:** at the top of the `is_standard_uplink` branch, check `topic_to_device` for registration; if the topic has no registered device, treat it as a discovery candidate and fall through to the auto-onboarding branch, which publishes `DeviceDiscovered` and creates a draft.
- **Side effect:** the standard branch no longer pollutes the in-memory `device_types` cache with entries for unregistered devices.
- **UI cleanup:** removed a redundant "💡 Changes take effect for newly discovered devices…" info box from the auto-onboarding config dialog (i18n keys pruned).

## [0.8.16] - 2026-06-16

### Device Connectivity — 4-State Connection Model

Resolves a customer-reported UX bug where MQTT-connected devices that hadn't published data within the default 5-minute window displayed "Never Connected" (disconnected), misleading users into thinking the device was misconfigured. The fix introduces a 4-state connection model that decouples transport-level (MQTT session) connectivity from data-driven (telemetry) activity.

#### Phase 0 — Hardcoded Timeout Fix
- `DeviceStatus::is_connected()` used a hardcoded 300s timeout that bypassed the configurable `HeartbeatConfig::offline_timeout`. Replaced with `is_connected_within(timeout_secs)` and updated all 6 call sites in the API layer (`crud.rs`, `agents.rs`, `stats.rs`) to use the configurable value.

#### Phase 1 — Transport-Layer Tracking (Embedded Broker)
- New `DevicePresenceHook` in `embedded_broker.rs` hooks into rmqtt's `ClientConnected`/`ClientDisconnected` lifecycle events, publishing `DeviceTransportOnline`/`DeviceTransportOffline` events independently of data activity.
- `DeviceStatus` gained `transport_connected: bool` and `transport_changed_at: i64` (with `#[serde(default)]` for forward compatibility with existing storage).
- EventBus wired to all 3 `EmbeddedBroker::new` call sites in `server/types.rs` (initial + 2 rollback paths).

#### Phase 2 — Per-Device Offline Timeout Override
- `DeviceConfig.offline_timeout_secs: Option<u64>` and `DeviceTypeTemplate.default_offline_timeout_secs: Option<u64>` added with forward-compatible serde defaults.
- Resolution priority: **device override → template default → global `HeartbeatConfig::offline_timeout`**.
- `DeviceService::effective_offline_timeout(device_id)` helper resolves the fully-qualified timeout for any device.
- All 6 `is_connected_within()` call sites in `crud.rs` now resolve per-device timeouts.
- Exposed via `PUT /api/devices/:id` (`UpdateDeviceRequest.offline_timeout_secs`) and `DeviceDto` responses.
- **Backend validation:** 30–86400 seconds (30s min to avoid status flicker, 24h max).
- `DeviceDto.effective_offline_timeout_secs` lets the frontend display the resolved default without a separate API call.

#### Phase 3 — Frontend 4-State UI
- New `web/src/lib/utils/deviceStatus.ts` with `getDeviceState()` returning `online | connectedIdle | offline | disconnected`. Gracefully degrades to legacy 3-state when `transport_connected` is undefined (older backend or external broker).
- New `DeviceStatusBadge` component (`web/src/components/shared/DeviceStatusBadge.tsx`) renders all 4 states with proper color variants (success / info / warning / muted).
- Wired into `DeviceList.tsx` (desktop table + mobile card) and `DeviceDetail.tsx` header.
- `EditDeviceDialog` gained an offline-timeout input field with inline validation, default-value display, and placement at the bottom of the form.
- **i18n:** Added `statusLabels.connectedIdle` (en: "Connected·Idle", zh: "已连接·空闲"); clarified zh `disconnected` from ambiguous "未连接" to "从未上线".

#### External Broker Behavior
- External MQTT brokers (Mosquitto, EMQX, etc.) without rmqtt hooks gracefully degrade to 3-state: **Online / Offline / Never Connected**. The "Connected·Idle" state only appears with the embedded broker. This is correct behavior — NeoMind cannot detect MQTT session state without broker-level hooks.

## [0.8.15] - 2026-06-16

### LLM Backend — Multimodal Capability Override

- **Manual override switch added:** the LLM backend edit dialog now exposes a Switch + "Reset to auto" control that PATCHes `/api/llm-backends/:id/capabilities` immediately, decoupled from the dialog's Save button. Previously the override endpoint existed but was only reachable via raw `curl`, leaving users no in-product way to correct auto-detection false positives (text-only Qwen tiers misclassified as vision, registry gaps for bare aliases like `claude-3-sonnet`, future unregistered vision models).
- **Three-state semantics:** `multimodal_user_override == null` → Auto (Switch reflects the auto-detected value, caption shows `Vision (Auto)`); `true`/`false` → pinned, caption shows `Vision (Override)` and a Reset button appears.
- **Create vs edit mode:** the Switch only renders when editing an existing backend (PATCH needs an id). Create mode keeps the original read-only Vision badge.
- **Error handling:** uses `useErrorHandler` + `extractErrorMessage`; the API client passes `skipErrorToast: true` to avoid double-toasting. 404 → "Backend not found", other → generic failure toast with the API message.
- **No `onRefresh()` after success:** the parent's `loadData` would `setLoading(true)` and unmount the dialog mid-interaction; the PATCH response is authoritative for local state, and the parent card list reconciles on the next natural refresh.


### Device Connectivity — External MQTT Broker Fixes

Fixes a long-standing bug where devices stayed stuck at "未连接" (disconnected) after connecting to an external `mqtts://` broker (e.g. on Windows or any platform). Seven issues in the external broker subscription path are resolved:

- **Duplicate SUBSCRIBE eliminated:** removed a double-merge of `subscribe_topics` in `add_broker_with_tls` that caused each topic to be subscribed twice.
- **Empty `subscribe_topics` no longer clobbers defaults:** `Some([])` in create/update broker handlers is now ignored, so the default three telemetry topics survive.
- **Re-subscribe on broker add:** every registered device's `telemetry_topic` is now re-subscribed when a broker is added (covers the server-restart path) via the new `subscribe_device_telemetry_topics` helper.
- **Event loop deadlock fixed:** the event loop is now spawned *before* the first `client.subscribe()` call, and the request channel capacity is raised 10 → 100 — previously subscribing more than 10 topics deadlocked silently.
- **All-failed subscriptions now surface an error:** instead of silently marking the broker "connected" when every subscription failed, the broker now returns an error and tears down its spawned task + client (no more half-connected brokers leaking).
- **Auto re-subscribe on reconnect:** broker reconnects (Err → Ok transition) now trigger `resubscribe_after_reconnect`, since `clean_session=true` brokers forget subscriptions on every disconnect.
- **`clean_session` honored:** the `MqttConfig.clean_session` flag is now actually applied via `set_clean_session`, instead of being a dead field.
- **Adapter broadcast:** `register_device` now broadcasts to *all* matching MQTT adapters instead of stopping at the first, so a device with `adapter_id=None` is subscribed on every connected broker.

### Agent — Default Ollama Model & Schema Localization

- **Default model switched:** the default Ollama model across `default_model`, the placeholder, and the schema default is now `qwen3.5:4b` (was `ministral-3:3b`), matching the eval model and a generally available Ollama tag.
- **LLM backend schema localized to English:** all form schema strings (titles, descriptions, display names) in `instance_manager.rs` were converted from Chinese to English for consistency with the rest of the schema.

## [0.8.13] - 2026-06-14

### Frontend Polish & TopNav Redesign

A product-quality pass on the web UI: navigation reorganization, micro-interactions, and a batch of bug fixes exposed by the new toast stacking.

#### TopNav right cluster redesign

Reordered the right-side toolbar from an ungrouped row into a logical flow: **identity → attention → preferences → user**. New `SystemHealthButton` provides a glanceable status dot (green/yellow/red) backed by a dropdown mini-panel showing backend connection, device online count, and unread alerts. `InstanceSelector` icon changed from `Wifi` to `Server` to avoid visual redundancy with the health indicator.

#### User menu

Avatar dropdown now shows a role badge (`admin`/`user`/`viewer`) alongside the username, with **Preferences** and **About** shortcuts that deep-link to the corresponding settings tabs. (Help item deferred until the standalone wiki launches.)

#### Micro-interactions & polish

- **Button press feedback:** all buttons now scale to 97% on `active` (`active:scale-[0.97]`).
- **Toast stacking:** limit raised from 1 → 3 with uniform `gap-2` spacing.
- **404 page:** dedicated `NotFound` page with `FileQuestion` icon and quick-return buttons, replacing the silent redirect to `/`.
- **Route transitions:** page content fades in on every route change (`animate-fade-in` keyed by pathname).
- **Top progress bar:** lightweight 2px `NavigationProgress` bar animates 0% → 80% → 100% on each navigation.

#### Bug fixes

- **401 toast duplication:** when a JWT expired, multiple concurrent API calls (`fetchAlerts`, `fetchDevices`, `checkAuthStatus`) each fired their own "Unauthorized" toast. Previously masked by `TOAST_LIMIT=1`. Added a 3-second throttle (`shouldShowUnauthorizedToast`) so only the first 401 in a burst shows a toast.
- **Settings tab deep-link:** clicking "Preferences" in the user menu while already on `/settings` didn't switch tabs — `useState` initializer only runs on mount. Added a `useEffect` syncing `activeSection` to the `?tab=` URL param on subsequent navigations.

### Agent LLM Error Surfacing

Agents used to swallow LLM failures mid-execution and fall back silently, leaving the user with no indication that the AI brain had stopped working. This round makes errors visible and classifies them so transient failures can retry while permanent ones fail fast.

#### `LlmError::Api` variant + `is_permanent()`

New structured error type distinguishes API-level failures (HTTP 4xx/5xx, rate limits, auth errors) from transient network hiccups. `is_permanent()` returns `true` for 4xx (except 429), `false` for 5xx/429/timeouts — driving retry vs. fail-fast decisions.

#### Removed silent fallbacks

The analyzer path previously caught all LLM errors and produced a generic fallback analysis, hiding the real failure. Now:

- Ollama and OpenAI backends return `LlmError::Api` with the actual status/message.
- The tool loop surfaces the error instead of silently continuing.
- Mid-execution LLM failures mark the agent run as **Failed** (not silently "succeeded with fallback").

#### Tests

Integration tests cover `LlmError` classification across all status codes (4xx permanent, 5xx retryable, 429 retryable, timeout retryable).

### Onboarding Wizard Simplification

Streamlined the getting-started wizard from **3 steps → 2 steps** (Setup → Ready). The intermediate "Capability Panorama" step was removed — users found it redundant after the core setup already explains what each module does.

### Dashboard & Data

- **Sparkline pipeline unification:** extracted a shared `useChartPipeline` hook, eliminating duplicated data-transform logic across dashboard chart components.
- **Chart aggregation fix:** corrected aggregation option keys and restricted line/area charts to raw data only (aggregation on these chart types produced misleading visual artifacts).
- **Transform real-time updates:** WebSocket push now delivers Transform data source updates to dashboards in real time (previously only refreshed on poll).
- **MetricValue serialization:** JSON-typed metric values are now serialized as strings in WebSocket events, preventing `{"String":"42"}` artifacts on the frontend.

### Other Fixes

- **IME input garbling:** password field no longer accepts intermediate composition state, preventing CJK input methods from corrupting typed passwords.

## [0.8.12] - 2026-06-12

### Agent Reliability: Tool Execution & Memory

A focused round of fixes targeting two recurring failure modes in scheduled AI agents — tool-call result misattribution and runaway memory file growth. All backend-only; full test suite passes (387 tests, 6 new).

#### Tool-call result ordering (deterministic bug)

`ToolRegistry::execute_parallel` returned results in **JoinSet completion order**, but `build_round_tool_calls` paired them to calls **by index**. When parallel tools finished out of order, each result was labeled with the wrong tool's name — making execution logs show phantom failures and cross-attributed errors (e.g. a `memory` error shown under `shell`, or "1/6 succeeded" when most actually worked). Fixed with index-tagged slots that reassemble results in input order. This was the single largest source of apparent "agent chaos."

#### Memory file quadratic-growth fix

Custom memory files (`custom:{name}`, e.g. `task-understanding`) grew quadratically: the agent re-appended its full "Pattern Tracking" section every analysis, and the `add` path applied **no deduplication** (unlike `user`/`knowledge` targets). A real file reached ~70% redundant content by round 6, blowing past the char cap.

Replaced the unconditional `append_content` with `merge_custom_content` — an in-place, section-level merge:

| Agent sends | Result |
|---|---|
| Exact-duplicate section | Dropped (no-op → "Skipped") |
| Same section + one new line | Only the **new line** appended in place |
| New section header | Appended as a new section |
| Near-identical whole block (≥0.9 similarity) | Dropped |
| Header-less text | Novel lines appended |

Net effect: even if the agent ignores guidance and re-sends an entire growing section, only genuinely new data lands — growth is linear, not quadratic.

#### Tool-call hallucination self-correction

When the agent called a non-existent tool, it got a bare "not found" with no recovery path. Now `NotFound` returns **targeted guidance**:

| Hallucinated name | Hint returned |
|---|---|
| `message` / `notify` / `alert` / `send_message` / … | Exact `neomind message send` shell syntax |
| `device` / `dashboard` / `rule` / `agent` / … (11 CLI domains) | "Use shell: `neomind <domain> <action>`" |
| **Anything else** (universal fallback) | Dynamic list of the *actually-registered* tools (incl. extension tools) + "Use shell for any neomind CLI command" |

The streaming/chat path already had a silent `message`→`shell` mapper; the scheduled-executor path (where agents run) was the gap — now closed.

#### Memory capacity & guidance

- **Char limit raised:** agent memory files 5 000 → **20 000** chars (long-task context survives to the next execution).
- **Prefetch injection cap raised:** 6 000 → **12 000** chars/file, so the raised write limit is visible in-context without burning a tool-call round.
- **Auto-init template slimmed:** removed verbose "Memory Commands" examples + "Notes" block (~700 → ~300 chars per new agent).
- **Prompt guidance:** system prompt now explicitly states messages go through `shell` (no separate `message` tool) and that `add` should append only new data points, never re-list previous entries.
- **Memory tool schema:** per-action field requirements and the ~20 000 char limit are stated in the tool description so the LLM knows the constraints upfront.

### Deployment & Packaging

- **Install script:** frontend directory now swapped atomically on upgrade (staging dir → rename old → rename new → cleanup), eliminating stale Vite asset accumulation across versions.
- **Tauri sidecar:** extension-runner lookup now handles the Windows `.exe` suffix and uses a 3-tier search (staged sidecar → workspace build → error with both paths).

### Frontend

- **Rule Builder redesign:** full rewrite from multi-step wizard to split-workspace layout (`BuilderShell`). Form and DSL preview tabs share a single workspace; conditions and actions are visible simultaneously instead of paginated. All 7 action types (Execute, Set, Notify, CreateAlert, HttpRequest, Log, Delay) surfaced as one-click buttons. Required-field validation now covers name, cron expression (schedule trigger), and every action type's mandatory fields — incomplete actions show inline errors. Condition (indigo) and Action (emerald) sections are visually differentiated with accent-colored headers. Removed 3 dead step components and the redundant footer Cancel button.
- **Transform Builder:** migrated to the same `BuilderShell` split-workspace layout. Templates toolbar converted from flat buttons (height-growth bug) to a dropdown. Dead i18n fallbacks cleaned up; mobile cards now show execution count alongside last-executed time.
- **Automation list views:** mobile cards and desktop tables share `ResponsiveTable` patterns; consistency pass on icons, badges, and pagination.

### Backend

- **Rule list API:** `GET /rules` now returns `created_at` and structured `actions` (previously only in the detail endpoint), fixing empty "Created" and "Execute Actions" columns in the rule list.
- **Transform execution tracking:** `mark_executed()` now records `last_executed` + `execution_count` without bumping `updated_at`. Execution stats are persisted with a 60-second throttle (shared `Arc<Mutex<HashMap>>`) to prevent write amplification under high-frequency event evaluation.
- **Agent tool-hint fix:** `ToolError::NotFound` hint now matches the enum variant instead of stringifying, closing a gap where hallucinated-tool guidance was silently skipped.

## [0.8.11] - 2026-06-11

### Onboarding Wizard Redesign

Rewrote the getting-started dialog from a single page into a **3-step paginated wizard** (Platform Intro → Core Setup → Capability Panorama). Users can freely browse steps via clickable progress dots; finishing or skipping marks the guide as seen.

**Step 1 — Platform Intro:** positioning statement, AI-first differentiator callout, data-flow ribbon (Devices → Data → AI → Dashboards/Alerts), and 3 value pillars (chat / unified / edge).

**Step 2 — Core Setup:** two status-aware cards (LLM + Device) that auto-detect completion from backend state. Each card includes a collapsible CLI quick-start helper:
- **LLM helper:** 7-provider selector (Ollama, OpenAI, Anthropic, DeepSeek, GLM, Qwen, xAI) generates a ready-to-copy `neomind llm create` command with correct endpoints and models, plus followup `llm test` / `llm activate` commands.
- **Device helper:** single `curl` command that POSTs telemetry to the webhook endpoint — triggers auto-discovery for unregistered devices (no MQTT tools needed). Followup shows `device drafts list` → `drafts approve` to complete the closed loop.

**Step 3 — Capability Panorama:** 4 cards covering all platform modules:
1. Real-time Monitoring & Visualization (20+ built-in dashboard widgets, shareable links)
2. Automation & AI Agents (rules, scheduled/event-driven agents, 7 notification channels)
3. Extension Ecosystem (marketplace: YOLO vision, OCR, weather, integrations; tools auto-discovered by AI)
4. Custom Component Development (React IIFE widgets, `neomind widget create` scaffold, ZIP install / marketplace publish)

Full i18n support (zh/en). All design-token compliant (no hardcoded colors, valid tint tokens throughout).

### Dead Code Cleanup (51 rounds, compiler-verified)

Systematic removal of ~10,000+ lines of dead/superseded code across the entire Rust workspace. All removals verified by compiler (`cargo build --tests`) — zero functional impact, all tests pass.

**Benefits:**
- Cleaner public API surface — crate roots now export only what consumers actually use
- Faster compilation — fewer modules to parse and type-check
- Reduced cognitive load — maintainers no longer wade through unused abstractions
- Lower risk of drift — dead code silently rots and misleads future readers
- Accurate dependency picture — removed phantom couplings between modules

**Removed dead modules (~3,800 lines):**

| Module | Crate | Lines | Why dead |
|--------|-------|-------|----------|
| `planner/` (5 files) | agent | ~900 | Upfront planning superseded by streaming tool-calling + Skills |
| `context/` dead files (5) | agent | ~2000 | Referenced old tool names, zero production callers |
| `tools/event_integration.rs` | agent | ~1030 | `EventIntegratedToolRegistry` never referenced |
| `scheduler.rs` (P2.1) | agent | ~320 | Dependency-aware scheduling never wired into execution |
| `llm_backends/config.rs` | agent | ~306 | `LlmBackendConfig`/`LlmRuntimeManager` unused |
| `llm_backends/factories/` | agent | ~400 | `BackendFactory` trait + impls never instantiated |
| `session.rs` cleanup subsystem | agent | ~127 | Cleanup task never started (`cleanup_running` always false) |
| `storage/mod.rs` | core | 94 | `StorageBackend`/`StorageFactory` traits never adopted |
| `monitoring.rs` | storage | 614 | `StorageMonitor` never integrated |
| `backup.rs` | storage | 517 | `BackupManager` never wired |
| `llm_data.rs` | storage | 746 | Superseded by `system_memory::MarkdownMemoryStore` |
| `device_state.rs` | storage | 905 | Superseded by device_registry + neomind-devices |
| `agent_summary.rs` | storage | 82 | Zero callers |
| `history.rs` | rules | 606 | `RuleHistoryStorage` never used (production uses storage::business) |

**Removed dead re-exports (~250+ across all crates):**

Compiler-based verification (strip all `pub use`, rebuild, add back only what errors demand). Eliminates grep false positives from multi-line brace imports. Cleaned across: neomind-core (17), neomind-storage (~60), neomind-agent (7), neomind-devices (33), neomind-rules (43), neomind-messages (12), neomind-cli-ops (3), neomind-data-push (1), neomind-api (~38).

**Removed dead functions/types/Default impls (~150+ items):**

- Dead LLM backend dynamic registration system (`BackendFactory`, `BackendRegistry`, global singleton, `DynamicLlmRuntime`)
- Dead event bus persistence + backpressure (`EventPersistence`, `publish_with_backpressure*`)
- Dead extension health monitoring (`ExtensionHealthInfo`, `get_health_info()`)
- Dead `ExtensionToolGenerator`/`ExtensionFilter` (superseded by `ExtensionToolExecutor`)
- Dead `AgentExecutionResult`, `EntityResolver`, `MemoryManager` wrappers
- 30+ dead `Default` impls where `::default()`/`unwrap_or_default()`/`or_default()` never called
- Dead semantic wrapper methods, factory methods, and event variants never emitted

### Agent Module Architecture Refactor

Major decomposition of two oversized source files into focused, maintainable sub-modules. Pure structural refactoring — zero logic changes, all public APIs preserved via re-exports. 4 rounds of code review, 540/540 tests pass.

**`streaming.rs` (4,231 lines → 12 sub-modules):**

- `intent.rs` — "List-only dead end" detection (action verb matching, read-only tool detection, action hint extraction)
- `cache.rs` — `ToolResultCache` with TTL, size limits, and key normalization
- `thinking.rs` — Thinking content cleanup and repetition removal
- `tool_detect.rs` — JSON tool call detection in LLM response buffer
- `sanitize.rs` — Base64 stripping, data image URL replacement, UTF-8 safe truncation
- `dedup.rs` — Cross-round tool result deduplication with entity ID extraction
- `result_format.rs` — Tool result formatting for shell, device, agent, rule, extension outputs
- `context.rs` — Context window building with tiered compaction, token estimation, message priority
- `resolve.rs` — Cached argument resolution, tool name mapping, image auto-injection
- `tool_exec.rs` — Tool execution with retry and caching
- `stream_core.rs` — Main text-only streaming loop (ReAct pattern)
- `stream_multimodal.rs` — Multimodal (text + image) streaming loop

**`executor/mod.rs` (3,169 → 1,450 lines + 4 sub-modules):**

- `tool_loop.rs` — Multi-round tool execution loop with deduplication, duplicate round detection, and Phase 2 summary generation
- `tool_prompt.rs` — System prompt construction (resource sections, tool messages, knowledge injection)
- `tool_result.rs` — Tool result processing, Phase 2 summary via LLM, and final decision building
- `compact.rs` — Message compaction for context window management

### Testing

- **17 new boundary tests** covering cross-module interfaces:
  - `intent`: 4 tests (Chinese/English action verbs, read-only detection, action hints)
  - `cache`: 5 tests (key consistency, TTL expiration, insert/get, cacheability)
  - `dedup`: 4 tests (latest-keep, entity separation, JSON/non-JSON key generation)
  - `resolve`: 4 tests (passthrough, missing references, HTTP URL handling, tool name resolution)

### CLI Domain Tool Consolidation

Unified all CLI domain tools (device, agent, rule, message, transform, alert) to route through the `shell` tool, eliminating duplicate tool definitions in the registry and simplifying the LLM's tool surface.

- **Mapper routing** — `ToolNameMapper` now maps CLI domains (`device`, `agent`, `rule`, etc.) to `shell` instead of standalone tool names. `build_cli_command()` converts structured arguments into `neomind <domain> <action> --flag value` CLI commands
- **Registry fallback** — `ToolRegistry::execute()` and `execute_parallel()` detect CLI domain tool names and fall back to shell execution when the tool isn't directly registered
- **tool_exec integration** — `execute_with_retry_impl()` converts CLI domain calls to shell commands before execution, handling timeout inheritance correctly
- **Removed `format_for_llm`** — No longer needed; tool descriptions now come from the shell tool's embedded CLI reference

### In-Process CLI Dispatch (eliminate stale-binary class of bugs)

The agent's shell tool no longer depends on whatever `neomind` binary happens to be in PATH. Data commands now run in-process via a shared dispatcher, returning structured `CliResponse` directly — no subprocess, no PATH binary dependency, no version drift.

**Root cause eliminated:** the agent shell tool executed `neomind` commands by spawning `$SHELL -l -c "neomind ..."`, which resolved `neomind` from PATH. The PATH binary had drifted to v0.7.8/v0.8.2 while the server ran v0.8.11, causing truncated/incorrect output (e.g. `dashboard list` emitted full JSON, exceeded the 10000-char shell truncation, got cut mid-array, and the LLM saw an incomplete list).

**Architecture:**
- `neomind-cli-ops` now owns the clap command types (`dispatch/commands.rs`), data-command handlers (`dispatch/handlers.rs`), and the top-level dispatcher (`dispatch::dispatch(argv) -> Result<CliResponse, DispatchError>`)
- `neomind-cli` binary thinned from ~4700 to ~1500 lines — delegates data commands to cli-ops handlers, keeps interactive functions (serve/chat/logs)
- Agent `shell.rs` intercepts `neomind ` commands via `try_in_process_dispatch()` — calls `dispatch(argv)` directly in-process; falls back to subprocess on `DispatchError::NotInProcess` (side-effecting/interactive/local-only commands)
- `try_parse_from` (not `parse`) prevents `exit()`-ing the agent process on malformed arguments
- Per-command timeout via `tokio::time::timeout` matches subprocess lifecycle behavior

**Verification:** all 7 `--help` outputs byte-identical before/after; in-process dispatch returns correct data (e.g. `dashboard list` → total=16) against running server; fallback to subprocess works for side-effecting commands; parse errors return gracefully instead of killing the process.

### Tauri Sidecar Removal (-99 MB)

Removed the `neomind-cli` binary from the Tauri app bundle (`externalBin`). The 99 MB sidecar was bundled but never actually used — the agent shell tool resolved `neomind` from PATH, not from the app bundle. With in-process dispatch, data commands now use `neomind-cli-ops` compiled directly into the Tauri binary (always version-synced with the running server).

- Removed `binaries/neomind-cli` from `tauri.conf.json` externalBin
- Removed CLI binary copy logic from `build.rs`
- Deleted `scripts/build-cli.sh`
- CI Tauri build job no longer builds/copies CLI (standalone CLI for Docker/server distribution unchanged)

### Fixed

- **Re-export completeness** — Added missing `cleanup_thinking_content` and `format_tool_results` re-exports in `agent/mod.rs`
- **Focused+ tool guidance** — Updated to use `shell` commands (`neomind device history`, `neomind device control`) instead of removed `device(action=...)` pattern

## [0.8.10] - 2026-06-11

### Agent Native Tool Calling

Complete overhaul of the tool-call parsing pipeline — agent executor now uses native structured tool calls from the LLM API response directly, instead of parsing them from freeform text.

- **Native `tool_calls` field** — Added `LlmOutput.tool_calls: Option<Vec<Value>>` in `neomind-core::llm::backend`. All three backends (OpenAI, Ollama, llama.cpp) now populate this field with structured JSON from the API response, preserving tool call IDs
- **Priority-based parsing** — Tool loop uses native `tool_calls` first → text parsing fallback → thinking field fallback. Eliminates fragility of regex-based extraction for models that support native tool calling
- **`FinishReason::ToolCalls`** — New finish reason variant for tool-call stop conditions. OpenAI (`tool_calls`), Anthropic (`tool_use`), Ollama, and llama.cpp all map to this instead of `Stop`
- **Continuation mechanism** — When the LLM is still making tool calls at `max_rounds`, up to 10 additional rounds are allowed so the agent can finish its work instead of being cut off mid-task
- **Vision tool exclusion** — Vision tool is excluded from the tool list when the multimodal LLM already receives images inline, avoiding redundant image analysis

### Agent Data Collection

- **Device info block** — `build_resource_table()` now renders a separate `**Devices:**` section above the metrics table, showing device ID, name, and type for each bound device
- **Resource display names** — Resource table shows both `resource_id` and `name` when they differ (e.g. `device-001 (Temperature Sensor)`)
- **Image metric child-path skip** — Data collector skips child paths of already-collected image metrics (e.g. `values.image.image_base64` under `values.image`) to prevent duplicate image data
- **Event-triggered device metadata** — Event-triggered executions now include device metadata (ID, type, name, adapter) in the data context, so the LLM knows which device triggered the event
- **Image metric extraction guard** — If an event metric is recognized as an image but extraction fails (no URL, no base64), execution is skipped instead of producing an empty analysis

### AI Analyst

- **WS/API dedup** — Invoke response now uses execution ID for message dedup with WebSocket events, preventing duplicate AI messages when both WS and HTTP API return results
- **Streaming placeholder cleanup** — Properly cleans up streaming placeholders and polling intervals when invoke resolves or errors, including error/timeout paths
- **Agent name dedup** — Agent name now includes component ID prefix (`AI Analyst [a1b2c3d4]`) to prevent name collisions across multiple analyst instances
- **Device info filter** — History message loader skips `device_info` entries (device metadata, not sensor data) when building AI analyst context

### Device Data

- **JSON key trimming** — `UnifiedExtractor` now trims whitespace from JSON object keys before processing. Handles devices that send keys with leading/trailing spaces (e.g. `" values.image"`) which would break downstream metric lookups
- **Empty key skip** — JSON keys that are empty after trimming are skipped entirely

### Fixed

- **CI release uploads** — Added `contents: write` permission to GitHub Actions workflow for release asset uploads

## [0.8.9] - 2026-06-10

### Image History Performance Overhaul

Complete end-to-end optimization of the image telemetry data pipeline — from API response to rendered `<img>`. Cuts first meaningful paint from ~12s to ~1-2s for dashboards with camera image history widgets.

- **Two-phase loading** — ImageHistory now loads 3 latest images (1h range) within ~1-2s, then fetches full 200-image history in the background. User sees images immediately instead of waiting for the entire 6MB+ payload
- **Pre-normalized base64 pipeline** — Raw base64 from the database is converted to `data:image/...;base64,...` data URLs once at fetch time (fetch layer, WS events, store merge path), eliminating expensive per-render normalization (`isPureBase64` regex + `atob` + string copies on 50KB strings × 200 images)
- **Fast-path rendering** — `toImageHistoryItems()` detects pre-normalized data URLs via `startsWith()` (no regex/atob) and skips `normalizeImageUrl()` entirely — zero string copies per image
- **Fingerprint-based tracking** — Replaced full base64 URL storage in source tracking Sets/arrays with lightweight fingerprints (length + charCode + last 32 chars), reducing tracking memory from ~10MB to ~8KB
- **O(n) source comparison** — Replaced O(n²) `filter+includes` on 50KB strings with Set-based O(n) intersection using fingerprints
- **Removed cache busting** — Eliminated pointless `#timestamp` fragment appended to data/blob URLs (no effect on inline content, only created 50KB string copies)
- **mergeLiveData O(k) optimization** — Fetched data is already sorted by `sortTelemetryResults`; only live WS points need individual insertion — eliminates O(n²) array copies (was 20,100 intermediate arrays per merge)
- **Raw cache limiting** — Telemetry cache for image sources stores only the last 5 raw items instead of all 200, reducing in-memory cache from ~30-50MB to ~1.5MB
- **Phase reset on source change** — Fixed bug where switching image data source kept `phase='full'`, causing stale data to display while the new source loaded

### DataSource Pipeline Optimization

- **Single-pass source categorization** — Replaced 5 separate `useMemo` + `.filter()` calls in `useDataSource` with a single loop that extracts telemetry/polling/extension sources + device ID sets + WS flag in one pass
- **Stable setDataAdapter** — Eliminated 3 identical per-render closures (one per sub-hook) with a single `useCallback` adapter, reducing re-render cascade
- **Shared `getTs` utility** — Extracted timestamp accessor from `useExtensionSource` into `eventProcessors` shared module, deduplicating identical local functions
- **Backward scan for extension events** — Changed `findIndex` (forward scan) to backward loop in event dedup, which is cache-friendly and stops at first match
- **Extension cache key** — Reused `effectiveTimeWindow` computed during fetch instead of recomputing per-source in cache step
- **findDevice O(1) cache** — Module-level `Map` cache in `deviceUtils.ts` shared across all callers, replacing O(n) `.find()` scan; used by `deviceSlice` telemetry flush path

### AI Analyst Enhancement

- **Config panel** — Added settings dialog (gear button) with model selector, system prompt editor, and context window size control
- **Model selector** — Uses design-system `Select` component with Auto (default) option, vision capability indicator (Eye icon), and per-backend model grouping
- **Model name persistence** — Config now saves both `modelId` and `modelName` to survive page refresh
- **Streaming indicator** — Input bar shows streaming state during LLM response generation
- **Icon picker** — Replaced raw `lucide-react` barrel import with `dynamicIconMap` for tree-shaking in icon picker, component library, community registry, and dynamic registry
- **Barrel import cleanup** — Removed `import * as lucideReact` from 6 files (ComponentLibrarySidebar, InstallComponentDialog, VisualDashboard, componentLibraryUtils, CommunityRegistry, DynamicRegistry), replaced with individual imports or `dynamicIconMap`

### Backend

- **Image data extraction** — Added `image_base64` and `image_mime_type` field support in `data_collector.rs::extract_image_data`, covering more extension output formats
- **Qwen 3.7 multimodal** — Added `qwen3.7` to heuristic vision match for native multimodal detection
- **Agent error message** — LLM failure path now produces actionable conclusion ("check model availability and capabilities") instead of generic fallback
- **Agent API handlers** — Fixed agent CRUD and execution endpoints in `neomind-api`
- **Agent storage query** — Fixed agent list query in `neomind-storage`

### Agent Memory & Context

- **Agent focused-path simplification** — Removed ~1300 lines of dead code from `analyzer.rs` and `response_parser.rs` (dead `insight` field, 5 unused JSON parsing functions, `build_focused_system_prompt`, `build_available_commands_description`, etc.)
- **Tool result hard limit** — Consolidated duplicate `TOOL_RESULT_MAX_LEN` constants into single 128KB module-level limit
- **Knowledge inline injection** — `build_tool_system_prompt()` now receives pre-fetched knowledge file contents, eliminating per-execution tool-call overhead
- **Context compaction refinement** — Adjusted priority-based token compaction thresholds for 128K context models
- **Context-aware history** — `build_history_context()` updated with knowledge content parameter and improved data freshness display
- **Memory journal** — Relaxed action_taken truncation to 150 chars/action, improved learning guidance language
- **Streaming dedup cleanup** — Reduced `MAX_TOOL_ITERATIONS` from 100 to 30 (matches scheduled executor max_rounds)

### Fixed

- **Component config save** — Added loading spinner and disabled state to save buttons in `ComponentConfigDialog` (both desktop and mobile layouts), prevents double-submit
- **Duplicate toast on agent save** — Removed redundant toast from `AgentsPage`, now handled by `AgentEditorFullScreen`

### Frontend

- **Font loading** — Switched Google Fonts to async load (`media="print" onload`) to eliminate render-blocking, added italic 400/800 weights
- **Rules list** — Added `Created` and `Last Triggered` columns with execution count display
- **Transforms list** — Added `Created` and `Last Executed` columns, replaced Transform Code with description subtitle, mobile cards show last executed time
- **Agent editor** — Added Max Chain Depth slider control
- **ResponsiveTable** — Fixed row hover to use `bg-muted-30` for consistency with design tokens
- **MapDisplay** — Removed unused center point indicator
- **Device detail** — Minor UI fixes

## [0.8.8] - 2026-06-09

### Visual Quality & Brand Identity

- **Brand color system** — Added `--brand` CSS variable (NeoMind orange #E05727) with light/dark variants, registered in Tailwind config
- **Enhanced Aurora background** — Doubled aurora gradient opacity for more visible ambient lighting in both light and dark modes
- **Card hover lift effect** — ResponsiveTable mobile cards and DeviceList cards now lift with shadow on hover (`hover:shadow-md hover:-translate-y-0.5`)
- **Table row brand-tinted hover** — Desktop table rows highlight with subtle brand color on hover instead of plain gray
- **Unified loading states** — Replaced 11 raw `Loader2` spinners across page-level and dialog contexts with consistent `LoadingState` component
- **Extension marquee brand color** — Empty state marquee cards use brand color for icon backgrounds and hover borders
- **EmptyState consistency** — Unified icon container styling across `EmptyState` and `EmptyStateCompact`

### Fixed

- **AiAnalyst JSX structure** — Fixed unclosed div tag in initializing state render
- **AgentDetailPanel stale closure** — Used ref to avoid stale closure over agent ID in event handlers

---

## [0.8.7] - 2026-06-08

### Agent Memory & Context Engineering Overhaul

Complete rewrite of the agent memory system — replacing a complex hierarchical model (ShortTermMemory, LongTermMemory, TaskProfile, fingerprint-based dedup, LLM reflection) with a simple and effective ExecutionJournal + KnowledgeFileRef design.

### Added

- **ExecutionJournal** — FIFO ring buffer of `ExecutionRecord` (max 10 entries). Each execution logs outcome, actions taken, success status, and timestamp
- **KnowledgeFileRef** — Index entries for agent-scoped knowledge files created by the LLM via the `memory` tool. Replaces TaskProfile + Baselines
- **Agent-scoped knowledge files** — `custom:{name}` files now isolated per agent at `agents/{agent_id}/custom/{name}.md`
- **Rule creation metric discovery enforcement** — Three-layer defense to prevent LLM from creating rules with guessed device IDs or metric names
- **Smart tool result compaction** — `compact_messages()` now uses `smart_summarize_tool_result()` to preserve key data instead of blind truncation
- **Agent knowledge file initialization at creation** — `task-understanding.md` is created immediately when an agent is created
- **Knowledge file content API field** — `KnowledgeFileRefDto` now includes optional `content` field
- **Complex MetricValue in Extension transforms** — `TransformedMetric.value` upgraded from `f64` to `MetricValue` (Float/Integer/Boolean/String/Json)
- **Extension input/output mapping resolution** — Automatic dot-path extraction, URL fetch, base64 encoding for transform parameters
- **Dynamic output type detection** — Transform output registry detects MetricValue variant instead of hardcoding Float
- **Image metric click-to-view** — Map and CustomLayer metric popups detect image values and display thumbnails
- **`window.neomind` API** — `callExtension()`, `fetchDeviceValues()`, `createTransform()`, `updateTransform()`, `deleteTransform()`, `listTransforms()` for community components
- **Dashboard Advanced tab** — Component config dialog supports custom `AdvancedPanel` from community/extension bundles
- **Community component `config` prop** — `ComponentRenderer` passes full config object to community components
- **Dashboard SSE self-sync echo suppression** — Prevents stale server data from overwriting in-progress edits
- **Transform `input_raw` and `__imageData` variables** — JS transform context for vision workflows

### Frontend Visual Polish

- **Stagger fade-in-up animations** — List rows, card grids, and skeletons animate in with staggered delays
- **Chart entrance animations** — LineChart, BarChart, PieChart animate on first render with gradient fills
- **Shimmer skeleton effect** — Skeleton loading upgraded from pulse to shimmer sweep animation
- **Page-level fade-in transition** — Pages wrapped in `PageLayout` fade in smoothly on mount
- **Chat message entrance animation** — New chat messages animate in as they appear
- **Theme switch transition** — Theme toggle has color transition and icon rotation animation
- **Card hover effects** — Cards lift with shadow on hover
- **Component library sidebar** — Flat grid layout with post-install highlight animation

### Changed

- **Time context** — Reduced to single concise line
- **HistoryConfig mode-aware** — Focused mode uses `HistoryConfig::focused()`
- **Frontend Memory tab** — Knowledge Files cards + Execution Journal timeline
- **Extension default memory limit** — Raised from 2048MB to 4096MB for ML model workloads
- **Cross-platform library search path** — `LD_LIBRARY_PATH` / `DYLD_LIBRARY_PATH` / `PATH` for shared libraries
- **Extension IPC channel initialization** — Event channel created before stdin reader, preventing race conditions

### Removed

- **ShortTermMemory, LongTermMemory, MemorySummary, ImportantMemory, TaskProfile** — Deleted from `AgentMemory`
- **Complex memory write logic** — ~260 lines removed
- **Context fingerprint functions** — ~60 lines removed
- **System prompt editor** — Removed custom system prompt textarea from agent editor

### Fixed

- **Vision tool mis-invocation** — System prompt no longer tells LLM to "Use the vision tool" when images are already embedded. Changed to "(included in message)" label
- **Vision tool incomplete data URL handling** — `resolve_image()` correctly parses `image/jpeg;base64,...` without `data:` prefix
- **Agent base64 image cleaning** — URL-safe char conversion, whitespace stripping, padding fix, decode+re-encode validation
- **Gradient ID collisions** — LineChart and BarChart gradient fills use unique IDs per chart instance
- **O(n²) stagger index** — Reduced to O(1)
- **Extension memory limit** — RLIMIT_AS raised to 4GB to accommodate ONNX Runtime + rayon thread pools
- **Cargo.lock tracked** — Removed from .gitignore for reproducible CI builds
- **CI build fallback** — Platform-specific bundle type fallback (deb+rpm / app / nsis) when full build fails
- **Transform `extensions.invoke()` JS API** — Properly creates `extensions` object with `invoke` method
- **Extension health state display** — Distinct colors for Error/Warning/Stopped states
- **Extension crash recovery error reporting** — All failure paths write error status to storage
- **Extension list filter** — Added Stopped/Failed filter option
- **Device telemetry image normalization** — Normalized on initial fetch
- **Dashboard drag jump** — Freeze container width during drag/resize
- **Component `_raw` telemetry parsing** — Parses JSON string telemetry for flat key access
- **Component render error isolation** — Per-cell ErrorBoundary prevents cascade failures
- **Extension `hasDeviceBinding` metadata** — Correctly propagates through registries
- **Agent knowledge file auto-init on update** — Legacy agents get `task-understanding.md` on first update
- **Timeseries default timeRange** — Changed from 1h to 24h
- **Agent card status glow** — Removed excessive ring effects
- **Error messages for 400/422** — Shows actual server error message
- **Metric tag extraction** — Expanded exclusion list for timeline
- **Dynamic config multi-data-source** — Respects `max_data_sources` from widget manifest
- **IPC event channel error logging** — Prevents silent message drops
- **NE101 ROI canvas** — Fixed React error #310 (conditional hook), image from device store, canvas layout fix

### Backward Compatibility

- All new `AgentMemory` fields use `#[serde(default)]` — old redb data deserializes gracefully
- No data migration required

---

## [v0.8.5] - 2026-06-03

### Added

- **MQTT broker TLS certificate generation** — Self-signed certificate generation with proper X.509 extensions (Key Usage, Extended Key Usage, Subject Alternative Names including system hostname). 1-hour clock skew tolerance for date validation. Certificate paths respect `NEOMIND_DATA_DIR` environment variable
- **MQTT broker restart API** — `PUT /api/mqtt/broker-config` now triggers automatic broker restart when port, listen address, or TLS settings change. Includes rollback logic: if the new broker fails to start, automatically restarts with the previous configuration and rebuilds the internal MQTT adapter
- **MQTT TLS status in API** — `GET /api/mqtt/status` now returns `tls_enabled` field indicating whether TLS is active on the embedded broker
- **Credential cache for MQTT authentication** — In-memory `CredentialCache` with `Arc<RwLock>` avoids redb lookups on every MQTT CONNECT packet. Cache auto-refreshes when credentials are added or deleted via the API. Custom `Debug` impl redacts sensitive fields (system password)
- **Restart lock for embedded broker** — `tokio::sync::Mutex` prevents concurrent restart operations from racing against each other
- **Environment variables documentation** — New `docs/guides/en/16-environment-variables.md` and `docs/guides/zh/16-environment-variables.md` covering server, auth, LLM, extension, CLI, and Docker configuration
- **Brotli compression** — HTTP response compression now supports both Gzip and Brotli encoding

### Changed

- **Extension command timeout increased** — Default FFI command timeout raised from 30s to 300s (configurable via `NEOMIND_FFI_TIMEOUT_SECS`). In-flight request timeout aligned to match. Prevents timeout errors for long-running extensions (YOLO, video processing)
- **Extension memory limit** — Default memory limit for isolated extensions raised from 512MB to 2048MB, accommodating ML model workloads
- **Dashboard desktop layout** — Desktop sidebar is now always expanded (removed collapsible toggle). Simplified navigation with fixed sidebar layout. Tab bar mode remains available as an alternative
- **Telemetry data fetching** — Optimized caching strategy with 10s fetch timeout (up from 5s) for better reliability over slow connections. 60s bucket alignment and 30s TTL maintained for cache freshness
- **MQTT broker config validation** — Listen address must be a valid IP. TLS cannot be enabled without pre-configured certificates. Credential uniqueness check before adding duplicates
- **Deploy configuration** — Updated nginx example with improved WebSocket proxying and Docker-specific port mappings

### Fixed

- **MQTT broker restart Send safety** — Fixed `Box<dyn StdError>` held across `.await` boundary in restart rollback path, which caused handler trait resolution failure. Store data is now extracted before any async operations
- **Telemetry test data integrity** — Fixed `test_image_retrieval_performance` and `test_telemetry_concurrent_write_performance` flaky failures by adding explicit `flush()` calls before querying. Tests were reading from redb while data was still in the write buffer
- **Extension test timeout assertion** — Updated `test_command_descriptor_dto` assertion to match the new 120s default timeout value
- **Dashboard component rendering** — Fixed extension component loading in `ComponentRenderer` by removing interfering `ErrorBoundary` wrapper
- **Dashboard mobile edit mode** — Fixed state reset when toggling mobile edit mode
- **Extension IPC routing** — Fixed stale reference in extension stream routing after process restart
- **Native confirm dialogs** — Replace `window.confirm()` with styled custom confirm dialog for dashboard widget removal and LLM instance deletion
- **Dashboard widget drag jumping** — Freeze container width measurement during drag/resize operations to prevent layout reset from stale store positions

### Changed

- **Component library and marketplace grids** — Replaced fixed responsive breakpoints with auto-fill columns (max 6) for better use of screen width on large displays

---

## [v0.8.4] - 2026-06-02

### Changed

- **System prompt slim-down (73% token reduction)** — Reduced AI agent system prompt from ~7,500 to ~1,800 tokens, freeing ~5,700 tokens per request for conversation history (+32% available context). Three-layer architecture: (1) system prompt for core decision rules, (2) CLI `--help` for command details loaded on demand, (3) skill tool for complex workflows loaded on demand. Removed redundant CLI reference table (already in shell tool JSON description), few-shot examples (modern tool-calling models don't need them), and consolidated duplicate rules across PRINCIPLES/RESPONSE_FORMAT/THINKING_GUIDELINES. Added Typical Workflows table, response format patterns, error handling hint, and vision hint. Integrated vision capability detection so multimodal models automatically receive image analysis instructions.

### Added

- **Vision tool** — AI agent can now analyze images from HTTP URLs, local files, data URLs, or raw base64 using a vision-language model (VLM). Auto-detects VLM backends via `supports_multimodal` capability and registers the tool automatically. Security hardened: SSRF protection with per-redirect validation, symlink-safe file reads via canonicalize-then-validate, MIME allowlist for data URLs, file extension whitelist with magic bytes validation, 10MB size limit. VLM backend selection follows priority: explicit config → active backend → first multimodal instance
- **4 new bridge extensions** — Home Assistant Bridge, LoRaWAN Bridge, Modbus Bridge, and Uink-RMS Bridge added to the extension marketplace for broader IoT protocol coverage
- **Layered multimodal capability detection** — Replace hardcoded heuristic with 3-tier resolution: LiteLLM registry (2,748 embedded model entries) → conservative heuristic → false. Add user override endpoint (`PATCH /api/llm-backends/:id/capabilities`), background refresh loop for Ollama instances (hourly `/api/show` polling), and source tracking (`user_override` > `runtime_api` > `registry` > `heuristic`). HTTP images pre-encoded to base64 for Ollama compatibility
- **i18n comprehensive standards** — Added section 12 to DESIGN_SPEC.md covering namespace rules, key naming convention (`{page}.{section}.{field}`), cross-namespace references, and common mistakes checklist
- **Dashboard tab bar layout mode** — Alternative to the left sidebar: a horizontal scrollable tab bar rendered inline in the toolbar header, freeing the full content width for the dashboard grid. Toggle via `PanelTop` button in the sidebar header or `PanelLeft` button on the tab bar; preference persisted in `localStorage` (`neomind_dashboard_layout_mode`). Active tab has a distinct `bg-muted` style with an elastically-expanding `⋮` action menu (cubic-bezier overshoot easing, 200ms) that reveals Rename/Delete on hover — no floating overlay. Left side has `[≡ sidebar][+]` controls; tab names truncate at 200px with full-name tooltip on hover. Layout mode is independent from the existing sidebar collapse state and fullscreen mode
- **Tooltips on dashboard toolbar action buttons** — Edit/Done, Add Component, Share, and Fullscreen buttons now use Radix `Tooltip` (300ms delay) instead of native `title=` attribute, matching the hover-label pattern used elsewhere in the dashboard chrome
- **i18n keys for tab bar** — Added `sidebar.switchToTabs` and a new `tabBar.*` namespace (`newDashboard`, `namePlaceholder`, `deleteTitle`, `deleteDescription`, `delete`, `rename`, `switchToSidebar`) in both `en` and `zh`

### Changed

- **Extensions page empty state redesign** — Replaced generic "No extensions found" with a rich ecosystem showcase: horizontal marquee scrolling 12 real extension preview cards (YOLO Video, Face Recognition, BACnet, Modbus, LoRaWAN, ONVIF, Home Assistant, Stream Player, Weather, OCR, OPC-UA, Image Analyzer), 8 category tags matching actual extension types, and CSS-only animation with edge fade and hover-pause

- **Messages page filter redesign** — Replaced heavy Sheet side-drawer with a lightweight Popover dropdown filter panel. Compact pill-style buttons replace bulky collapsible sections for Severity, Status, and Category filters. Removed CollapsibleSection component and unused Sheet/Separator/ChevronDown imports

- **Multimodal image upload avoids redundant vision tool call** — When a user uploads an image to a multimodal-capable model (e.g., GPT-4o, qwen-vl), the image is sent directly as native `Content::Parts` and the `vision` tool is filtered from the tool list. This prevents the model from calling the vision tool on images it can already see, eliminating a redundant LLM round-trip (following industry best practice: OpenAI, Anthropic, CrewAI all recommend native multimodal over tool-mediated vision)

- **Dashboard telemetry data split** — Separated real-time device telemetry (`deviceTelemetry` Record) from the `devices` array to eliminate cascading re-renders. Previously, every WebSocket metric update mapped over the entire `devices` array, causing all dashboard components to re-render. Now high-frequency metric writes only update a per-device telemetry map, while the `devices` array reference stays stable. Dashboard components use targeted selectors with `shallow` equality to re-render only when their bound device's telemetry changes. This reduces re-renders from O(n) per metric update to O(1).

- **Clippy cleanup** — Fixed 45 clippy warnings across 4 crates (`neomind-cli-ops`, `neomind-storage`, `neomind-agent`, `neomind-api`). Introduced `CredentialValidator` type alias for complex closure types, replaced `iter().cloned().collect()` with `to_vec()`, used `strip_prefix` instead of manual slicing, and resolved `await_holding_lock` in shutdown by cloning `Arc` before dropping the read guard
- **Dashboard list sorted by creation time** — Both sidebar and tab bar now display dashboards ordered by `createdAt` ascending (oldest first, newest at end), independent of backend fetch order or sync remapping. Newly created dashboards always appear at the end of the list
- **Sidebar collapsed-mode cleanup** — Removed the `+` (new dashboard) button and its divider from the collapsed sidebar view. The collapsed column now shows only the dashboard icon list; creation requires expanding the sidebar first or using the tab bar's `+` button
- **Sidebar item always shows component count** — Removed the `count > 0` guard so dashboards with 0 components display "0 components" instead of hiding the count row entirely

### Fixed

- **i18n ZH translations** — Batch translated 422 missing Chinese keys across 15 namespace files. Achieved EN/ZH parity (5,370 keys each, 17 active namespaces)
- **i18n reference consistency** — Fixed `ConfigFieldComponents.tsx` using default namespace instead of explicit `dashboardComponents`. Fixed 6 files using `t('common.xxx')` anti-pattern in default namespace context (`DeviceBindingConfig`, `MessageChannelsTab`, `MessagesTab`, `messages.tsx`). Fixed `settings.tsx` listing unregistered namespaces (`llm`, `connections`)
- **Create-dashboard navigation race** — `handleDashboardCreate` now `await flushSync()` and reads the final `currentDashboardId` from the store before navigating, so the URL receives the stable post-remap dashboard id. Previously the URL would hold the local temporary id while the store later updated to the backend-assigned id, causing the URL ↔ Store sync to bounce the user off the newly created dashboard

### Removed

- **~8,900 lines of dead frontend code** — Removed 30+ unused components, hooks, and utility modules that were superseded by page-level implementations:
  - `components/automation/` — AlertsTab, AutomationCreatorDialog, AutomationsTab, TransformsTabContent, TransformExecutionHistory (replaced by `pages/automation-components/`)
  - `components/devices/` — DeviceControl, DeviceRealtime, TemplatePreview (replaced by `pages/devices/`)
  - `components/extensions/` — ExtensionDataSourceSelector, ExtensionMetricSelector, ExtensionToolSelector, ExtensionTransformConfig (inlined into pages)
  - `components/shared/` — BulkActionBar, FullScreenEditor, KeepAlive, MonitorStatsGrid, SearchBar, SearchResultsDialog (unused)
  - `components/layout/` — SubPageHeader (unused)
  - `hooks/` — useApiData, useComponentPerf, useDialog, useInterval, useLoadingButton, useMessages (replaced by store-level fetchCache pattern)
  - `lib/` — extension-stream-hooks, fetch-with-timeout, react-query-hooks, status/utils, validation/utils, related test
- **Dead i18n namespaces** — Removed `commands.json` (58 keys, 0 references), `navigation.json` (12 keys, duplicated by `common.json` `nav`/`navShort`), `tools.json` (11 keys, unused), and orphaned camelCase `dashboardComponents.json` (merged into hyphenated version)
- **245 duplicate i18n keys from common.json** — Removed sections that existed identically in `dashboard-components.json`: visualDashboard, sizes, imageDisplay, imageHistory, layerDisplay, mapDisplay, markdownDisplay, placeholders, range, searchBar, videoDisplay, webDisplay, common

---

## [v0.8.3] - 2026-06-01

### Added

- **Docker deployment** — Production-ready multi-stage Dockerfile (Node 20 frontend + Rust 1.85 backend + Alpine runtime), docker-compose.yml with named volume persistence, health check, and `.env.example` configuration template. Single container includes API server, Web UI, embedded MQTT broker, and extension runner


- **Agent experience learning** — New per-execution insight extraction and LLM-driven task profile reflection. Agent memory now accumulates actionable knowledge over time instead of just recording what happened:
  - `MemorySummary.insight` — Inline insight from main LLM output (focused mode) or deterministic extraction (free mode: failure reasons, alert/command triggers, >20% baseline deviation, anomaly keywords). Zero extra LLM calls
  - `TaskProfile` — Evolving task-level knowledge summary (max 500 chars) generated by LLM reflection when ≥5 insights accumulated (first time) or 6-hour staleness (updates). Includes version, execution count, and freshness tracking
  - Task Knowledge injected as highest-priority section in `build_history_context()` for LLM decision-making
  - Short-term summary cards now display insights with lightbulb icon in agent detail panel
  - API DTOs (`MemorySummaryDto`, `AgentMemoryDto`) expose `insight` and `task_profile` fields
  - i18n support for Task Knowledge and Recent Key Findings (en/zh)
- **`web_fetch` tool** — AI agent can now fetch URL content directly. Returns cleaned text (HTML stripped) or raw content with configurable max length (default 5000, max 50000 chars). Security: SSRF protection blocks private/local IPs (localhost, 10.x, 192.168.x, 172.16-31.x, IPv6 unique local, link-local, IPv4-mapped IPv6), validates redirect targets, enforces 15s timeout and 1MB response limit. Content-Type media type parsing prevents binary bypass via parameter injection
- **`file_write` tool** — AI agent can create or overwrite files within allowed directories (data dir + `NEOMIND_ALLOWED_WRITE_DIRS` env var). Atomic writes via temp-file-then-rename. Supports all text file types (.rs, .toml, .py, .js, .json, .md, .conf, etc.). Blocks binary extensions (.so/.dll/.exe/.sys) and .env files. Content limit: 1MB. Auto-creates parent directories by default. Preserves file permissions on overwrite
- **`file_edit` tool** — AI agent can perform precise string replacement in existing files. Parameters: `old_string`/`new_string` with optional `replace_all`. CRLF/LF line ending normalization for cross-platform matching. File size limit: 10MB. Error messages include file preview for context when old_string not found. Atomic write preserves file permissions
- **`path_validator` module** — Shared security layer for file tools. Symlink escape prevention via `find_existing_ancestor()` + canonicalization. Path traversal (`..`) detection at component level. `NEOMIND_ALLOWED_WRITE_DIRS` env var for extension development directories
- **Memory tool 2-file API** — New file-based memory endpoints: `GET/PUT /memory/file/{category}` for direct file read/write. Memory tool now supports custom category files (`custom/{name}.md`) and per-request session binding via shared handle
- **Device list grouped by type** — `neomind device list` now groups devices by `device_type`, shows metric schema with example values from online devices (parallel enrichment), and truncates large lists (>50 devices) for token budget protection
- **LLM backend create via CLI** — `neomind llm create` registers new LLM backend instances from the command line
- **Thinking model loop detection** — Ollama backend detects and cuts off runaway thinking (loops, excessive length) for qwen3/deepseek-r1 models
- **Chat page context injection** — When the global chat FAB is opened from a page (dashboard, devices, automation, etc.), a short neutral context string (`[context] page:dashboard "name", N components`) is automatically prepended to the first user message so the AI knows which page the user is on. Context is reactive to route changes, injected only on the first message per session, and resets on new conversation
- **Dashboard community components split** — Component library now separates "My Components" (locally created / AI-generated) from "Marketplace" (installed from registry). Added `source` field to distinguish origins, with reinstall support for local components to refresh updated bundles
- **System context resource inventory** — Periodic background task gathers device/agent/extension/dashboard names and writes to KNOWLEDGE.md `<!-- system-context -->` marker section (800 char limit, 10min interval). AI now knows what resources exist without tool calls
- **LLM chat/agent summarization** — Periodic background task uses LLM to summarize recent chat sessions → `<!-- chat-summary -->` in USER.md (200 chars) and active agent execution patterns → `<!-- agent-summary -->` in KNOWLEDGE.md (300 chars). Configurable backend selection and 2h interval

### Changed

- **Agent context builder optimized** — Merged duplicate Execution History + Short-term Memory sections into single "Recent Execution History". Filtered low-value learned patterns. Baselines now show human-readable device names from resources instead of raw metric IDs
- **Agent reflection prompt language** — All LLM reflection prompts use English for consistency
- **Focused mode LLM fallback** — Deterministic fill from `situation_analysis` when small models omit `reasoning_steps`/`conclusion`/`decisions` fields. Uses `serde_json::Value` for `insight` to tolerate non-string LLM output (true, 0, null). No extra LLM calls, no circular risk
- **Memory system refactor** — Replaced old LLM-based chat extraction (`POST /api/memory/extract`) with marker-based periodic summarization. Removed dead extraction pipeline (compat stubs, category files). Memory writes are now: (1) user via memory tool, (2) background periodic summaries. Old `user_profile.md`/`task_patterns.md`/`domain_knowledge.md` files (417KB of noise) replaced by clean USER.md/KNOWLEDGE.md
- **Memory config defaults** — `agent_char_limit`: 500→1000, `summary_interval_secs`: 3600→7200, `system_context_interval_secs`: 300→600. Added `summary_backend_id` field for selecting LLM backend for summarization (defaults to active backend)
- **Agent short-term memory** — Capacity increased from 10→20 entries. `summarize_agent_context()` now includes both situation and conclusion for richer context. Learned patterns get time-based confidence decay (10%/week, removed after 28 days). Baselines pruned when data sources no longer present
- **Memory config dialog** — Replaced manual toggle switch with Radix UI Switch component. Added LLM backend selector for summarization. Removed Extract button from toolbar
- **Tool prompt architecture** — `builder.rs` now includes structured tool descriptions (Type 1: shell, Type 2: skill, Type 3: file/web) with parameter docs, security notes, and usage examples in the system prompt. `TOOL_STRATEGY` section guides LLM on when to use each tool type
- **Memory tool actions expanded** — Added `read_file`, `write_file`, `list_files` actions for direct file manipulation alongside existing category-based actions
- **Memory panel unified** — Custom memory files merged into the same table as user/knowledge files. Single unified dialog for view/edit. "Add File" button in tab actions bar. Eliminated ~200 lines of duplicate state and dialogs
- **Memory stats API unified** — `GET /api/memory/stats` now returns `{ files, custom_files }` using the new `store.stats()` API instead of deprecated `all_stats()`. Fixed stats display (was always showing 0 chars due to key mismatch)
- **Code formatting cleanup** — `cargo fmt` applied across agent, storage, API crates for consistent formatting
- **Table vertical alignment** — ResponsiveTable cells now use flex centering for consistent vertical alignment across rows with varying content heights
- **Global chat floating window** — Replaced full-screen backdrop overlay with a fixed-size floating window (380×560 desktop, 70vh mobile) anchored to bottom-right. Users can now chat while viewing Dashboard/device pages behind the window
- **Memory scheduler cleanup** — Removed system resource summary job that wrote stale "System Resources" sections to KNOWLEDGE.md every schedule interval, wasting the char budget on transient data queryable live via CLI tools

### Removed

- **`ai_metric` tool** — Removed the AI Metric tool and all related infrastructure. This tool allowed LLM agents to write custom time-series metrics (`ai:{group}:{field}`), but had no reliable use case — the Memory system already covers cross-session knowledge persistence. Full cleanup across backend, frontend, i18n, and docs:
  - **Rust**: Deleted `crates/neomind-agent/src/toolkit/ai_metric.rs` (614 lines). Removed `AiMetricsRegistry` from `AgentState`, `init_tools()`, `refresh_extension_tools()`. Removed `DataSourceType::Ai` enum variant and `DataSourceId::ai()` from `neomind-core`. Removed `collect_ai_sources()` from data handler. Removed `"ai:"` from `KNOWN_PREFIXES` in telemetry migration
  - **Frontend**: Removed `'ai-metric'` from `DataSourceType` union, `AIMetricDataSource` interface, `aiGroup` field. Cleaned all 6 config schema files, `UnifiedDataSourceConfig`, `DataSourceIndicator`, `DualModeSourceField`, `ComponentConfigBuilder`, `componentDataApi`
  - **i18n**: Removed `aiMetric`, `aiMetricDesc`, `noAiMetrics`, `aiGroupPlaceholder` from en/zh locales
  - **Docs**: Removed ai_metric references from agent (en/zh), tools (en/zh), storage (en/zh), and web dashboard (en/zh) documentation
- **`session_search` tool** — Removed conversation history search tool. LLM already has full conversation context in its prompt window, making self-search redundant. Memory system handles cross-session knowledge persistence. Deleted `crates/neomind-agent/src/toolkit/session_search.rs` (127 lines)
- **`think` tool** — Removed the explicit thinking tool (338 lines). Thinking models now handle reasoning internally via streaming. The `think` namespace removed from LLM tool routing and staged agent filter
- **`ToolFilter` dead code** — Removed unused `ToolFilter` struct, `filter_by_intent()`, `intent_prompt()` from `staged.rs` (~130 lines). Removed dead `classify_intent()`, `get_intent_prompt()`, `filter_tools_by_intent()` methods and `tool_filter` field from `LlmInterface` in `llm.rs` (~140 lines including tests). Removed unused `IntentCategory::namespace()` and `IntentClassifier::classify_category()`
- **5 unused agent components** — Deleted `AgentMemoryDialog`, `AgentExecutionsList`, `AgentListPanel`, `AgentLogicPreview`, `AgentsList` (0 references, ~1626 lines of dead code)
- **Chat memory toggle** — Memory is now always enabled (configurable via settings). The per-session toggle was redundant since the memory tool provides on-demand access regardless of snapshot preload
- **Chat skill selector** — LLM already auto-selects skills via the `skill` tool based on user intent. Manual preloading was redundant and added UI clutter
- **Memory extract endpoint** — Removed `POST /api/memory/extract` and frontend Extract button. Old LLM-based chat extraction produced 417KB of noisy data (3551 entries, mostly duplicates). Replaced by background periodic summarization
- **Dead memory modules** — Removed `compat.rs` (empty stubs), `lifecycle.rs` (unused hooks), `short_term.rs`, `mid_term.rs`, `long_term.rs`, `tiered.rs`, `bm25.rs`, `embeddings.rs` (all unused after refactor)
- **Unused `write_last_resource_summary_time`** — Removed dead method from `MarkdownMemoryStore`

### Fixed

- **Custom Layer background image UI redesign** — Merged awkward two-field layout (URL + separate file upload) into a single inline field with URL input + Upload button, matching ImageSourceField pattern
- **LayerEditorDialog save button i18n** — Added missing `common.save` translation key so save button shows localized text instead of raw key
- **Missing zh translations for spatial config** — Added `backgroundType`, `backgroundImageUrl`, `layerItemBinding`, `manageLayerItems` and related keys to Chinese locale
- **Memory tool write lock** — Write operations (add/replace/remove/create) now use `store.write().await` instead of `store.read().await` to prevent read-modify-write race conditions
- **Memory tool first-match-only** — `replace`/`remove` actions now use `.replacen(..., 1)` instead of `.replace()` to prevent multi-replace data corruption
- **Memory tool chars vs bytes** — All "X chars" messages now use `.chars().count()` instead of `.len()` for correct UTF-8/Chinese text reporting
- **Memory tool list action** — `target` parameter is now optional for `list` action (was incorrectly required)
- **Memory snapshot budget** — Added hard truncation fallback when user content alone exceeds 5000 char budget
- **Refresh extension tools** — Memory tool is now re-registered during `refresh_extension_tools()` to prevent it from disappearing after extension refresh
- **All compiler warnings resolved** — Zero warnings across neomind-storage, neomind-agent, neomind-api crates
- **Session file path traversal** — Added `validate_session_id()` to block `../` and `/` in session IDs, preventing arbitrary file access
- **Char counting consistency** — Fixed `write_file()`, `stats()`, and agent stats to use `.chars().count()` instead of `.len()` for correct UTF-8/Chinese text handling
- **Extraction lock resilience** — Extraction guard now uses `Drop` pattern to ensure lock is released even on panic, preventing permanent lock-out
- **Missing i18n keys** — Added `systemMemory.extract` and `systemMemory.custom.description` to en/zh locales
- **Session sidebar card overflow** — Fixed Radix ScrollArea Viewport injecting `display:table` + `min-width:100%` causing cards to overflow. Added CSS override to Viewport component and proper `min-w-0` flex constraints for text truncation
- **Session action buttons** — Edit/delete buttons now compact (`h-4 w-4`) and absolutely positioned floating on card right side with hover reveal, instead of inline layout
- **Dashboard stuck skeleton screens** — Fixed three root causes: loading counter leak on telemetry-only sources, retry storm (reduced to 1 retry at 500ms), and added 3s hard deadline force-clear
- **Dashboard cross-tab sync** — Emit `DashboardUpdated` event on CRUD operations. VisualDashboard subscribes for real-time sync across browser tabs
- **Dashboard chart tooltip crash** — Fixed crash when rendering telemetry point objects `{timestamp, time, value}` as React children. LineChart now correctly extracts numeric values
- **Community widget data flow** — Fixed `fetchData` prop not reaching community widgets due to missing `installedComponents.length` dependency in rendering useMemo. Removed 2.5s fetch delay for immediate registry sync
- **Data source editor binding** — Fixed `dataSourceToSelectedItems` not recognizing `type:"telemetry"` and `type:"device"` with metric fields, causing editor to not show bound state for AI-created data sources

---

## [v0.8.2] - 2026-05-29

### Changed

- **DataSource unified Source+Mode architecture** — Replaced 12 legacy `type`-based routing with 4 unified fields (`source`/`id`/`field`/`mode`). New `DataSourceSource` (device/extension/system/transform/ai) and `DataSourceMode` (latest/timeseries/command/info/list) types provide clean orthogonal dimensions. `migrateToUnified()` bidirectionally populates both old and new fields for zero-migration backward compatibility. Removed 14 type guard functions, legacy switch statements across 6 sub-hooks. All routing now uses mode-based logic with fallback to legacy fields
- **usePollingSource replaces useSystemSource** — New generic HTTP polling hook supporting latest, list, and timeseries accumulation modes. System metrics now support client-side historical accumulation (pruned by `timeRange`/`limit`). Deleted `useSystemSource.ts` entirely. `pollDataSource()` dispatch in fetch.ts provides extensible source routing for future data sources (rule lists, message lists, external APIs)
- **Config UI outputs unified fields** — `selectedItemsToDataSource` now outputs `source`/`id`/`field`/`mode` alongside legacy `type`. `suggestedMode` prop enables per-component mode hints (LED→latest, Chart→timeseries, Toggle→command, Map→info). Eliminates sourceTransform round-trips for new configurations
- **isImageDataSource refactored** — Changed from 3-arg `(params, transform, metricId)` to single-arg `(ds)` pattern. Updated 8 call sites across 4 files
- **Community/extension component fetchData API** — New `resolveDataSourceData()` utility and `fetchData` prop injection in ComponentRenderer for community/extension components. Provides mode-aware data fetching without React hook dependency

### Fixed

- **Instant telemetry initial rendering** — Telemetry-bound components (LED, ValueCard, ProgressBar, etc.) now read initial values from `store.current_values` instead of waiting for HTTP API. New `readTelemetryInitialValues` in `useStoreSource` creates synthetic data points from store, eliminating loading flash on dashboard open
- **Enhanced telemetry retry** — `useTelemetrySource` now retries with exponential backoff on transient failures instead of showing permanent error state
- **Dashboard component count mismatch** — Removed destructive `isDataSourceValid` filter in `fetchDashboards` that silently deleted components with incomplete data sources
- **Camera hardware lock leak** — `VideoDisplay` CameraAccess now properly stops MediaStream tracks on unmount via `streamRef` + cleanup
- **Dual/triple fullscreen rendering** — VideoDisplay, MapDisplay, CustomLayer no longer render content inline AND via portal simultaneously (`{!isFullscreen && content}` pattern)
- **useTelemetrySource timer leaks** — Retry setTimeout and fetch timeout promise now tracked via refs and cleaned up on unmount
- **LayerEditorDialog cancel data loss** — Cancel button now calls `onOpenChange(false)` instead of `onSave(undefined)` which wiped all layer bindings
- **Config save dataSource priority** — Simplified `handleSaveConfig` to 2 authoritative locations instead of 5, preventing restoration of intentionally-cleared data sources
- **Duplicate dashboard creation** — `HybridDashboardStorage.syncToApi` now only syncs dashboards with existing server ID mapping
- **Stack overflow on large telemetry arrays** — Replaced `Math.min(...array)` / `Math.max(...array)` with `.reduce()` pattern across 10 files to handle arrays >100K elements
- **createStableKey stack overflow** — Added depth limit (MAX_DEPTH=10) to prevent infinite recursion on deep/circular references
- **Sparkline crash on sparse data** — Added guard for `< 2` data points before rendering
- **getLinearGradient OKLCH handling** — Now uses proper `colorWithAlpha()` helper instead of raw string concatenation
- **normalizeDataSource empty array** — `[]` input no longer wrapped as `[[]]`
- **imageUtils cache memory bloat** — Inputs >10KB (base64 camera frames) skip caching to avoid multi-MB string retention
- **SharedDashboard i18n** — Replaced 6 hardcoded English error messages with `t()` calls
- **Video display config i18n** — Replaced hardcoded Chinese strings with `t()` calls
- **Chart useMemo stale data** — LineChart, BarChart, PieChart now include `sources`, `getSeriesName`, `getDeviceName` in dependency arrays
- **Renderers missing builtIn types** — Added `counter` and `metric-card` to builtInTypes Set and builtInComponentMap
- **DashboardGrid redundant data-grid** — Removed `data-grid` attribute from child elements (layouts prop is authoritative)
- **ImageDisplay fullscreen portal** — Fullscreen overlay now uses `getPortalRoot()` instead of inline rendering
- **Dashboard switch state cleanup** — `mobileSelectedId` and `mobileEditBarOpen` reset on dashboard switch
- **Deep clone on template apply** — `applyTemplate` now uses `JSON.parse(JSON.stringify())` for proper deep clone
- **configComponentId reset on delete** — `deleteDashboard` now clears `configComponentId` and `configPanelOpen`

### Fixed (Round 10)

- **Error Boundary for dashboard components** — Extension/community component runtime errors no longer crash the entire dashboard page; graceful error card with localized message
- **localStorage quota recovery** — `LocalStorageDashboardStorage.save()` now catches `QuotaExceededError`, clears stale data, and retries write
- **Hybrid storage sync race condition** — Rapid edits to a local dashboard before first server sync now preserve latest changes instead of overwriting with stale server state
- **Position validation** — `moveComponent` now clamps negative x/y to 0 and dimensions to minimum 1; `positionFromDTO` applies same validation to API responses
- **Registry validation** — Dynamic and community component registries reject types that shadow built-in widget types (e.g. registering `"line-chart"` as extension)
- **Missing type guards** — Added `isExtensionMetricSource()` and `isExtensionCommandSource()` type guards for discriminated union coverage

### Fixed (Round 11)

- **Mobile edit mode state leak** — Exiting edit mode on mobile now resets `mobileSelectedId` and `mobileEditBarOpen` instead of leaving stale mobile UI
- **Mobile drag/resize disabled** — Grid drag and resize disabled on touch devices to prevent conflicts with scrolling and touch interactions
- **Extension uninstall cleans all dashboards** — Unregistering an extension now removes its components from ALL dashboards, not just the current one
- **ComponentRenderer unmounted state updates** — Added mountedRef guard to prevent React warnings from async state updates after component unmount
- **Mobile touch targets** — Action buttons in mobile edit mode increased to 44px height (was 32px) for proper touch accessibility
- **Mobile selection overlay** — Split overlay into separate selected/unselected states; component content is now interactive when selected

### Changed

- **Dashboard configSchemas registry pattern** — Replaced 2982-line monolithic `configSchemas.tsx` switch statement with a modular registry pattern. Schema generators are now organized into `builtIn/` sub-modules (indicators, charts, controls, display, spatial, business) plus a `dynamic.tsx` handler for extension/community/custom components. No user-visible behavior changes
- **Dashboard store: eliminated slice circular dependencies** — Removed module-level `_scheduleSync`/`_flushSync` variable exports from `dashboardCrudSlice`. `scheduleSync()` and `flushSync()` are now proper slice methods accessed via `get()`, eliminating fragile module-level getter pattern
- **DataSource discriminated union types** — Added 12 type-specific interfaces (`DeviceDataSource`, `CommandDataSource`, `SystemDataSource`, etc.) with type guards (`isDeviceSource()`, `isRealtimeSource()`, `isPolledSource()`, etc.). Legacy flat `DataSource` interface preserved for backward compatibility. Updated `useDataSource` pipeline and `dashboardHelpers` to use type guards
- **useDataSource simplified state management** — Replaced 12-action `useReducer` state machine with flat `useState` + loading ref counter. Removed `activeFetchSource` tracking, `FETCH_EMPTY_RETRY`, and `FORCE_CLEAR_LOADING` actions. Loading state is now a simple counter (loading = counter > 0) managed by `startLoading`/`finishLoading` callbacks

---

## [v0.8.1] - 2026-05-27

### Added

- **Embedded MQTT broker auth & TLS management** — Redesigned `EmbeddedBroker` with `external_auth` callback for redb-backed credential validation, stop/restart lifecycle, and TLS support (cert/key paths). Broker now loads config from redb at startup and validates connections against stored credentials
- **MQTT credential storage** — New redb tables (`mqtt_credentials`, `mqtt_credentials_by_username`) for MQTT username/password management. Full CRUD methods with automatic index maintenance in `neomind-storage`
- **Embedded broker config API** — New endpoints `GET/PUT /api/settings/broker` for reading and updating embedded broker configuration (auth mode, TLS, credentials). Changes take effect on broker restart
- **Embedded broker config UI** — New `EmbeddedBrokerConfigDialog` component with auth mode toggle (anonymous/credential), credential management (add/delete), and TLS configuration (cert/key paths). Full en/zh i18n support
- **CLI: device drafts commands** — New `neomind device drafts` subcommand group (`list`, `get`, `approve`, `reject`, `config`) for managing auto-discovered device drafts. Full workflow: list pending → inspect samples → approve with name/type → or reject
- **CLI: device webhook-url** — New `neomind device webhook-url <ID>` command to retrieve the HTTP push URL for webhook adapter devices
- **CLI: extension config** — New `neomind extension config <ID>` to view config, `--set '<JSON>'` to update. Replaces manual API calls for extension configuration
- **CLI: API client auth retry** — All API client methods (GET/POST/PUT/DELETE/multipart) now automatically retry on 401 with refreshed API key from redb. API key stored in `RwLock` for thread-safe refresh
- **CLI: health check via API** — `neomind health` now queries actual LLM backend status via API instead of checking environment variables. Shows backend count, active backend ID, and setup hints
- **CLI: system info with TLS/auth/credentials** — `neomind system info` now exposes MQTT broker TLS status, auth mode, and credentials for AI agent onboarding guidance
- **Broker connection guide in Add Device dialog** — New step showing embedded broker connection details (host, port, credentials) to simplify device onboarding

### Changed

- **CLI: shell tool reference updates** — `transform test` renamed to `test-code`, `extension get` aliased to `info`, agents created as `active` by default (no longer need `control <ID> active`), push target type auto-detected from config
- **CLI: shell operator fallthrough** — Commands containing pipes (`|`), redirects (`>`), or stderr redirects (`2>`) now fall through to real shell execution instead of internal routing
- **CLI: DSL parser validation** — Rule engine now rejects function-call syntax (e.g., `device.metric(temperature)`) and empty source/metric with clear error messages
- **Session preview auto-extraction** — Session list now includes preview text auto-extracted from the first user message (50-char limit), improving session sidebar display
- **User guide improvements** — Updated documentation with Skills tab references, Data page guidance, and content fixes
- **Embedded broker migrated to rmqtt** — Replaced rumqttd with rmqtt for improved stability, plugin support, and standards compliance. Broker restart uses system credentials from redb

### Fixed

- **Storage lifetime issue** — Fixed lifetime annotation in `delete_mqtt_credential` preventing compilation
- **macOS resource limits** — Fixed macOS file descriptor limits for stable operation under high connection counts
- **MQTT InvalidAuth loop** — Resolved broker authentication loop caused by credential mismatch; parallelized broker startup for faster initialization
- **MQTT broker restart credentials** — Broker restart adapter now correctly uses system credentials from redb instead of stale values
- **Backend base64 image stripping reverted** — Reverted commit 49c1086 which stripped `data:image/...;base64,` prefix from metric/telemetry API responses, breaking all image consumers (dashboard widgets and external extensions). Backend now returns string values as-is
- **Base64 image detection** — Fixed `/9j/` (JPEG) rejection in `isPureBase64`/`isBase64Image` across ImageDisplay, ImageHistory, AgentMonitorWidget, and helpers. All components now correctly detect JPEG base64 data
- **Image URL normalization** — Fixed double-prefixed data URL handling and non-standard `data:` prefix cases using magic bytes detection in normalizeImageUrl
- **Image dynamic refresh** — Device→telemetry conversion in ImageDisplay and ImageHistory now includes `refresh` interval for live image updates
- **External placeholder SSL error** — Replaced external `via.placeholder.com` with local empty state, eliminating SSL errors for missing images
- **React setState-during-render warning** — Fixed `UnifiedDataSourceConfig` calling `onChange()` inside `setSelectedItems` updater; moved to useEffect
- **Floating chat session isolation** — PanelChatView and GlobalChatFab now share session key constant; added new conversation button; fixed session history loading on mount
- **Floating chat panel redesign** — Complete overhaul of the global floating chat panel: independent session with local state (no longer shares global store with chat page), proper LLM backend loading with "not configured" empty state, skeleton loading when reopening panel, session not found auto-recovery (silently creates new session)
- **AI response tool call rendering fixed** — `ToolCallVisualization` was deprecated (returned `null`), causing tool calls and execution process to be invisible in `MergedMessageList` and `MessageItem`. Replaced with `ToolProcessBlock` to match the main chat page's rendering
- **Floating panel card-style AI responses** — Added `assistantCard` prop to `MessageItem`/`MergedMessageList` for wrapping AI responses (thinking + tool calls + content) in a subtle card background, improving readability over the glass morphism panel background
- **Streaming cursor positioning** — Fixed floating cursor in streaming content caused by `relative inline` CSS on the wrapper; now uses proper `align-text-bottom` alignment
- **Streaming-to-saved message flash fix** — Panel's `"end"` handler now uses `currentStreamMessageId` as the saved message ID, enabling smooth transition from streaming block to persisted message without visual flash
- **Session cleanup on delete** — `deleteSession` in sessionSlice now clears the panel's persisted session ID from localStorage when the deleted session matches, preventing "Session not found" errors on next panel open
- **Missing i18n translations** — Added translations for "Edit Dashboard", "Internal Broker", "Built-in" labels in en/zh locales

---

## [v0.8.0] - 2026-05-26

### Added

- **Messaging system delivery retry** — Failed message deliveries are now automatically retried up to 3 times with a 2-minute interval scheduler. The existing `DeliveryLog` infrastructure (`can_retry`/`increment_retry`/`max_retries`) is now fully wired to a background retry loop in `AppState`
- **Webhook timeout configuration** — Webhook channels now support configurable request timeout (`timeout_secs`, default 30s) with a 10s connect timeout. Field exposed in the channel creation dialog in the UI, with en/zh i18n labels
- **Message deduplication** — Messages with the same title+source+severity within a 60-second window are automatically deduplicated. The message is still stored but channel delivery is skipped, preventing message bombing from high-frequency rule triggers
- **Automatic delivery log cleanup** — A background task now runs every 6 hours to clean up delivery logs older than 1 day and messages older than 30 days. Runs on startup and periodically via `tokio::select!` alongside the retry scheduler
- **Automatic updater fixes** — Fixed app restart and version placeholder replacement after in-app updates. Fixed service config, sudo handling, and upgrade support for the install/update flow
- **Global AI chat entry (FAB)** — Floating action button on all non-chat pages opens a full-screen glass-morphism chat overlay with smooth scale-up animation. Panel uses an independent session persisted via localStorage, shares WebSocket with the main `/chat` page. Brand orange styling, Bot icon for AI messages, i18n empty state
- **5 new notification channels** — Telegram (Bot API), WeCom (robot webhook), DingTalk (custom robot with HMAC-SHA256 sign), Slack (Incoming Webhook), Feishu (custom bot with HMAC-SHA256 sign). Each channel is feature-gated in `Cargo.toml` and registered via `ChannelFactory`. All use platform-native message formats (markdown, Block Kit, HTML)
- **Channel editor FullScreenDialog** — Replaced inline `UnifiedFormDialog` with dedicated `ChannelEditorDialog` component using `FullScreenDialog` + Sidebar layout. Left sidebar shows all 7 channel types with icons and descriptions; main area shows dynamic config form. Mobile-friendly with horizontal tab bar
- **Data push module** — New `neomind-data-push` crate for pushing device telemetry and extension output to external systems. Supports Webhook and MQTT targets with event-driven and interval-based scheduling, configurable retry with exponential backoff, data filtering, and Jinja-like template rendering. Full REST API and frontend management UI with `PushTargetDialog` and `DeliveryHistoryPanel`
- **Channel type registry** — Backend now exposes channel type schemas via `GET /api/messages/channels/types/:type/schema` with per-type JSON Schema for config validation. Frontend auto-discovers available types

### Changed

- **Email SMTP connection reuse** — `EmailChannel` now builds and caches the `SmtpTransport` at creation time via `Arc<Mutex>`, eliminating per-send SMTP connection setup overhead
- **Email recipients atomicity** — `add_recipient`/`remove_recipient` now recreate the email channel before persisting to storage, with automatic rollback on failure. Previously a failed recreation could leave `state.recipients` and `EmailChannel.to_addresses` out of sync
- **Chat message styling** — AI messages use Bot icon instead of logo image. User message bubbles use neutral black/white. User avatar uses brand orange accent. Streaming text internationalized
- **Messages page refactored** — Extracted ~500 lines of channel create/edit logic from `messages.tsx` into standalone `ChannelEditorDialog` component. Main page reduced by 40%
- **Delivery log removed** — Removed monolithic `delivery_log.rs` (591 lines). Delivery tracking now handled by channel-level retry in `ChannelFilter` with simpler dedup logic

### Fixed

- **Email TLS configuration dead code** — The `use_tls` field in `EmailChannel` was stored but never read in `send()`, which always used `Tls::Required`. Now correctly uses `builder_dangerous` when `use_tls` is false, enabling support for local mail servers (MailHog, etc.)
- **CLI robustness** — Fixed widget install multipart mismatch, added border styling to widget scaffolds, aligned CLI docs/skills/prompts with actual system behavior
- **CI build** — Fixed Tauri externalBin by building `neomind-cli` alongside `neomind-extension-runner`
- **Device auto-discovery** — Fixed `adapter_type` when registering auto-discovered devices
- **Channel config field alignment** — Email config now sends `smtp_server`/`username`/`password` (was `smtp_host`/`smtp_username`/`smtp_password`). Webhook timeout field now sends `timeout_secs` (was `timeout`). All fields match backend factory expectations
- **Channel edit form initialization** — Edit mode now correctly populates form via `useEffect` watching `open`/`editingChannel` instead of relying on `onOpenChange` callback which only fires on user actions
- **DingTalk dead code** — Removed unused `webhook_url` method that caused Rust compiler warning

---

## [v0.7.9] - 2026-05-25

### Added

- **Widget development skill** — New builtin skill `widget-development.md` with complete IIFE templates (ValueCard, Clock, Gauge, DevicePanel), jsxRuntime pattern documentation, props interface guide, manifest.json reference, and Tailwind styling rules. Based on patterns from real NeoMind-Dashboard-Components repository
- **Extension development skill** — Rewritten `extension-development.md` with complete working DataProcessor template, state management patterns (AtomicU64, RwLock, Mutex), Builder API reference, Cargo.toml requirements, and `ureq` sync HTTP guidance. Based on patterns from real NeoMind-Extensions repository
- **Transform metric discovery guidance** — Enhanced `transform-management.md` with "Discover Metrics Before Writing Code" section, auto-unwrap semantics documentation, `extensions.invoke()` usage, and three discovery paths (device metrics, extension metrics, existing transforms)
- **Extension reload command** — New `neomind extension reload <ID>` command in CLI, cli-ops, and shell.rs routing. Calls `POST /api/extensions/:id/reload` for hot-restarting extension processes
- **Agent create advanced flags** — Help text now documents all flags: `--resources`, `--metrics`, `--commands`, `--event-filter`, `--timezone`, `--enable-tool-chaining`, `--max-chain-depth`, `--priority`, `--context-window-size`
- **Shell help for extension/widget/transform** — Added detailed help entries for `extension create/build`, `widget create`, and `transform create` with workflow steps, parameter tables, and examples

### Changed

- **Dashboard add-components** — Shell help and tool description now prominently recommend `add-components` over `update --components` to prevent accidental full replacement of dashboard components
- **Rule DSL quotes** — Fixed tool description to use `RULE "<name>"` (quoted) matching the actual DSL parser requirement
- **Rule engine improvements** — Enhanced DSL parsing, validation, and generator for more robust rule creation
- **CLI error recovery** — Transform test command now flattens API error responses for clearer error messages

### Fixed

- **Webhook adapter auto-discovery** — Webhook adapter now emits `DeviceDiscovered` on every POST for unregistered devices (previously only on first POST), enabling proper sample collection for auto-onboarding
- **Webhook auto-onboarding single-trigger** — `create_draft_with_topic()` now triggers analysis immediately when `MIN_SAMPLES_FOR_ANALYSIS` samples are collected (was 1 but analysis only triggered in `add_sample_to_draft`). One webhook POST now creates draft + triggers analysis
- **Webhook URL format** — Fixed all frontend webhook URL generation from `/api/devices/webhook/{id}` to correct route `/api/devices/{id}/webhook` across 6 components
- **Webhook handler refactor** — Rewrote webhook handler from 650+ lines to ~200 lines, delegating to `WebhookAdapter.process_webhook()` instead of duplicating token verification, metric extraction, and event publishing
- **Webhook shared device registry** — Webhook adapter now receives the shared `DeviceRegistry` via `set_shared_device_registry()`, fixing token verification and device type lookup
- **Webhook token display** — Fixed `config_to_device_instance()` in compat.rs to include `connection_config.extra` fields (webhook_token, json_path, etc.) so tokens display correctly in Device Connections
- **Pending Devices WebSocket auto-update** — Fixed event handler to use correct field names (`custom_type`, `data.event_type`, snake_case values). Added `Custom` event arm in `extract_event_data()` to avoid double-wrapped serialization
- **Webhook routes** — Added 3 webhook routes to router.rs: `POST /api/devices/:id/webhook`, `POST /api/devices/webhook`, `GET /api/devices/:id/webhook-url`
- **Webhook token input** — Added webhook token generation and input to both AddDeviceDialog and ManualAddForm (AddDeviceGlobalDialog)
- **Webhook URL with real IP** — Device Connections webhook URLs now show server's real IP instead of localhost
- **Device Information webhook display** — DeviceDetail page now shows webhook URL and token for webhook adapter devices
- **Extension status/logs 500→404** — Fixed API returning 500 "IPC error" for non-existent extensions. Added existence check before IPC calls, returning proper 404
- **Boolean flag parsing** — Fixed `--tls` flag silently failing when it's the last argument. Changed from `get_flag_value()` to `args.iter().any()` for boolean flags
- **Severity level mismatch** — Fixed message send recovery hint from "error" to "emergency" to match actual API accepted values (info|warning|critical|emergency)
- **Transform auto-unwrap** — Single-key JSON input like `{"value": 42}` is now auto-unwrapped to scalar `42` for simpler transform code. Multi-key objects remain as-is
- **Extension reload routing** — `neomind extension reload` no longer falls through to `__FALLTHROUGH__` but properly calls the API endpoint
- **Marketplace dialog flickering (Windows)** — `ExtensionListContent` and `DetailContent` were defined as inline components inside `MarketplaceDialog`, causing React to unmount/remount the entire DOM subtree on every render. Replaced with stable inline JSX. Also removed duplicate `fetchExtensions()` call after install
- **EntityIconPicker flickering** — `IconPreview` was defined inside the component body, moved to module level to prevent React remounting
- **UnifiedDataSourceConfig flickering** — `ItemBadge` (2 instances) and `DataIndicator` defined inside component bodies caused unnecessary remounts. Extracted to module-level components with `t` passed via props

---

## [v0.7.9] - 2026-05-23

### Added

- **CLI command system (neomind-cli-ops)** — New shared library crate with typed API client, unified output formatting, and full CLI commands for all 8 domains: device, dashboard, rule, extension, widget, transform, agent, message. Each domain supports list/get/create/update/delete plus domain-specific actions (device control, rule testing, agent invocation, extension marketplace, etc.)
- **AI Build Mode foundation** — `neomind-cli` packaged as Tauri external binary, enabling the agent to execute CLI commands via shell tool. Full CLI command reference injected into agent system prompt for discoverability
- **System CLI** — New `system info` command aggregating MQTT broker status, network info, and webhook URL. Broker management and help modules added
- **Telemetry stats API** — New endpoint for telemetry statistics with improved telemetry handling in backend
- **Dashboard rewrite (Phase 1–4)** — Complete frontend dashboard architecture overhaul:
  - Phase 1: New type system, API client, and Zustand store slices (CRUD + data source)
  - Phase 2: Query hooks, data source abstractions, real-time event bridge
  - Phase 3: Grid layout, widget shell, config panel, component registries
  - Phase 4: Widget adapters for all chart types, feature module barrel export

### Changed

- **useDataSource pipeline rewrite** — Refactored from 16 files to 4 focused sub-hooks (useTelemetrySource, useExtensionSource, useStoreSource, useSystemSource). Fixed extension event dynamic updates and data flow bugs
- **Agent CLI integration** — Unified flag names between shell.rs and CLI for consistency. Improved CLI completeness and token efficiency in agent prompts

### Fixed

- **Dashboard scroll white screen** — Multiple fixes: debounced Recharts ResponsiveContainer, staggered chart rendering with memoization, skipped unchanged device updates, removed overflow-anchor suppression
- **Dashboard multi-widget performance** — Fixed lag, blank widgets, and unresponsive mouse in dashboards with many components
- **Dashboard config preview** — Fixed live preview not reflecting config changes, removed forced grid aspect ratio causing component distortion, preserved component aspect ratio
- **Dashboard data source config** — Improved data source selector and configuration UI
- **Extension crash diagnostics** — Improved error reporting and fixed Windows DLL search path
- **CLI compatibility** — Fixed short option conflicts in device commands, added `--json` flag, fixed output printing, added API key auth support
- **Extension runner** — Bumped to 0.7.5 with improved crash protection

## [v0.7.8] - 2026-05-16

### Changed

- **Extension marketplace dialogs** — Converted extension detail and install dialogs to `FullScreenDialog` for better layout on all screen sizes
- **Transform Builder toolbar** — Redesigned Code step toolbar, removed step titles for cleaner UI
- **Data Explorer detail view** — Optimized list layouts and detail panel styling
- **Telemetry storage identifiers** — Unified all storage source IDs with `device:` prefix for consistency

### Fixed

- **Dashboard telemetry data sorting** — Fixed time-series data returning oldest points instead of newest when storage limit push-down was used. Added `query_range_rev()` for efficient descending-order queries. Applied stable sort across all telemetry transform paths to prevent JavaScript's unstable `Array.sort` from shuffling equal-timestamp points
- **Image history cross-metric interference** — Tightened `eventMetricMatches()` to prevent `foo.image` matching `bar.image` via last-segment comparison. Image data sources in the store change path now use content-only deduplication (same image content at any timestamp is treated as duplicate) instead of timestamp+value pair matching
- **Image history stale data injection** — Added time range validation to WebSocket and SSE event merge paths — events with timestamps outside the component's configured time range are now rejected. Fixed `findMetricValue` step 4 to require structurally similar key names instead of matching any image-like value
- **Store merge data misalignment** — `fetchTelemetryData` now only merges store values when API returns empty, preventing stale `current_values` from being stamped with `now` and displacing real latest data
- **Timestamp consistency** — All telemetry paths now use `Math.floor(Date.now() / 1000)` (integer seconds) instead of `Date.now() / 1000` (float). Fixed `extractTimestamp` in `ImageHistory` to correctly normalize seconds↔milliseconds
- **Extension marketplace install timeout** — Increased HTTP request timeout from 30s to 120s and extension startup timeout from 30s to 120s to allow heavy extensions (e.g. stream-player with 70+ FFmpeg dylibs) to complete installation
- **Update dialog reappearing after restart** — Prevented version update dialog from showing again after the app has been restarted following an update
- **AI chat message flicker** — Eliminated brief content flash when AI streaming completes and the final message replaces the streaming state
- **CI build warnings** — Resolved event capability test timeout and remaining build warnings

## [v0.7.7] - 2026-05-15

### Added

- **Data retention configuration** — New `GET/PUT /api/settings/retention` and `POST /api/settings/retention/cleanup` endpoints for automatic telemetry cleanup. Configurable retention period (never–90 days), image data retention, cleanup interval, and manual trigger
- **Preferences UI — Data Management** — New data management section in Settings > Preferences with auto-cleanup toggle, retention period selector, image data retention selector, and manual cleanup button
- **Extension FFI timeout protection** — Added `safe_ffi_call_with_timeout` with 30-second limit for all extension FFI calls, preventing hung extensions from blocking the runner
- **Extension event queue backpressure** — Event queue now capped at 1000 entries; oldest events dropped with warning log when queue is full

### Changed

- **Server startup parallelization** — Split initialization into Phase A (parallel store opening via `spawn_blocking`) and Phase B (background services). All redb stores (rule, agent, dashboard, instance, extension) open concurrently, reducing cold-start time
- **Concurrent extension loading** — Extension loading now uses bounded parallelism (`Semaphore(4)`) instead of sequential loading
- **Lazy GPU detection** — GPU info collected on first `/api/stats` request instead of at startup, eliminating startup delay on systems without GPU
- **Frontend cache eviction** — `useDataSource` now enforces max cache sizes with FIFO eviction for system stats, telemetry, and extension data caches
- **Extension stream lifecycle** — Added `destroy()` method for complete client cleanup; proper subscription handler cleanup on reconnect
- **Robust dashboard conversion** — `positionFromDTO` returns safe defaults for missing/malformed position data; better validation of component DTOs

### Fixed

- **Integration test redb lock conflict** — `ExtensionStore::open` now supports `:memory:` mode (isolated temp DB per call); `new_for_testing()` uses `:memory:` to eliminate parallel test file lock failures (87/87 tests passing)
- **Backend switching race condition** — `set_active` now holds a DashMap guard to prevent concurrent instance removal during active backend switch
- **Channel handler error handling** — Replaced `expect("Just created")` / `expect("Just updated")` with proper `ok_or_else` error responses in channel CRUD handlers
- **Dashboard scroll white screen** — `ChartContainer` replaced ResizeObserver + useState with pure CSS (`minHeight: 120`), eliminating the first-frame blank render. Grid items use `content-visibility: auto` with `contain-intrinsic-size: 300px` to prevent GPU texture exhaustion during fast scrolling
- **Chart component deduplication** — Extracted shared `toTelemetrySource`, `getDeviceName`, `getPropertyDisplayName`, `getSeriesName`, and `ChartTooltip` from LineChart/BarChart/PieChart into shared modules (~300 lines removed)
- **Cache implementation unified** — `useDataSource` telemetry cache migrated from raw Map + manual TTL/eviction to `TypedCache` with metadata support, unified with system stats and extension caches (~70 lines removed)

### Removed (Dead Code Cleanup)

- **Legacy `LlmBackend` trait** — Removed unused trait from `neomind-core` along with `LlmConfig`, `GenerationResult`, `StopReason`, `GenerationStream` types (0 implementations, fully replaced by `LlmRuntime`)
- **`TokenizerWrapper`** — Removed empty placeholder module (`llm_backends/tokenizer.rs`), never had a real implementation
- **`ContextRelevance::Low`** — Removed unused enum variant that was never constructed or matched
- **`StorageResult.source`** — Removed unused `'local' | 'api' | 'cache'` field from frontend persistence types (set 28 times, never read)
- **Dead functions/constants** — Removed 10 `#[allow(dead_code)]` items: `filter_simplified_tools`, `AsyncThinkStorage`, `AggressiveMockLlm`, `COMPOUND_SEPARATORS`, `MAX_TOOL_CALLS_PER_REQUEST_DEFAULT`, `DEFAULT_CONTEXT_TOKENS`, `extract_conversation_entities_topics`, `build_memory_injection_hint`, `detect_complex_intent_with_llm`, `is_complex_multi_step_intent_fallback`
- **Dead struct fields** — Removed `MessageManager.data_dir`, `MqttMapping.capabilities`, `HttpPollingTask.error_count`, `ExtensionStreamEvent::Heartbeat` variant
- **Unused example files** — Removed 5 dead examples from `crates/neomind-devices/examples/`
- **Incorrect `#[allow(dead_code)]` annotations** — Cleaned from `IsolatedExtensionLoader.native_loader` (actively used), `StreamEvent`, `CloudDeviceTypesIndex`

### Fixed

- **Integration test redb lock conflict** — `ExtensionStore::open` now supports `:memory:` mode (isolated temp DB per call); `new_for_testing()` uses `:memory:` to eliminate parallel test file lock failures (87/87 tests passing)
- **Clippy warnings** — Auto-fixed ~57 clippy issues: unnecessary `to_string`, redundant closures, `and_then→map`, `filter_map→map`, `map_or` simplification, `strip_prefix`, `is_multiple_of`, empty lines after doc comments

## [v0.7.6] - 2026-05-14

### Performance

- **WKWebView dashboard rendering** — Replaced `translate3d(0,0,0)` with `content-visibility: auto` + `isolation: isolate` + `contain: layout paint` to prevent GPU compositing layer exhaustion during loading/scrolling, eliminating white screen flash on Tauri macOS
- **Sparkline render optimization** — Extracted `SparklineContent` to top-level `memo`-wrapped component to prevent remount on each parent render; wrapped `Sparkline` export in `React.memo` to skip reconciliation when props unchanged
- **DashboardGrid render optimization** — Removed `devicesLength` from `gridComponents` useMemo dependency to prevent 3-second full rebuild on unrelated device changes
- **Limit push-down to storage** — Added `limit: Option<usize>` parameter through `query_telemetry` → `query_limited` → `query_range` chain, capping data allocation at the storage layer instead of filtering after full read
- **N+1 query elimination** — Replaced per-metric `latest()` loops with single-transaction `latest_batch` in `get_current_metrics`, reducing storage transactions linearly with metric count
- **Cold-start metrics warmup** — `list_metrics` now caches results in `metrics_info` DashMap after the first cold-start range scan, skipping full-table scans on subsequent calls
- **Debounced dashboard persistence** — `storage.sync` debounced to 500ms trailing window to coalesce rapid drag/resize events into a single API call
- **HTTP timeout layers** — Added `RequestBodyTimeoutLayer(20s)` nested inside `TimeoutLayer(30s)` to prevent slow-client DoS while preserving proper LIFO semantics
- **Code deduplication** — Extracted `createStableKey` utility from 3 duplicate implementations into shared `@/lib/stable-key.ts`

### Fixed

- **Timeout layer ordering** — Swapped `TimeoutLayer(30s)` and `RequestBodyTimeoutLayer(60s)` so the body timeout (20s) fires before the overall request timeout (30s), per Tower LIFO middleware semantics
- **Cold-start `list_metrics` returning empty** — Removed early-return guard that prevented the fallback range scan from running after server restart; added `metrics_initialized = true` after both `list_metrics` and `list_all_metrics_grouped` fallback scans
- **`moveComponent` stale closure** — Replaced separate `moveDebounceTimer` with shared `scheduleSync()` mutable-ref pattern to capture latest dashboard state during rapid drag operations
- **`handleIdChange` dashboard overwrite** — Added `activeDashboardId` guard to only update `currentDashboard`/`currentDashboardId` when the user hasn't switched away during sync
- **Sparkline const between import blocks** — Moved `SVG_OVERFLOW_VISIBLE` style constant to after all imports to satisfy linter
- **LoadingState animation** — Restored missing `animate-pulse` on loading skeleton placeholder
- **Removed unused `AlertCircle` import** from `DefaultStates.tsx`
- **Flaky test** — Added `flush()` method to `TimeSeriesStorage`/`ExtensionMetricsStorage` and call it in `test_extension_storage_write_query` to drain write buffer before asserting query results

### Chore

- **Gitignore** — Added `.worktrees/` for git worktree isolation

## [v0.7.5] - 2026-05-13

### Added

- **Unified execution engine: Focused / Focused+ / Free** — Focused mode agents can now opt into tool calling via the `enable_tool_chaining` toggle, creating a "Focused+" mode that combines pre-collected data with multi-round tool queries. The `run_tool_loop` engine is shared across Free (30 rounds, full autonomy) and Focused+ (configurable rounds, recommended tool guidance). Original Focused JSON path preserved as fallback when tool chaining is disabled
- **ToolLoopConfig** — New configuration struct driving the tool loop with mode-specific parameters: `max_rounds` (30 for Free, `max_chain_depth` for Focused+) and `recommended_tools` (prompt guidance extracted from bound resources for Focused+, unrestricted for Free)
- **Focused mode tool chaining toggle** — Agent editor shows an "Enable Tool Chaining" switch under Focused mode, persisted via `enable_tool_chaining` field. Hidden when Free mode is selected
- **Focused+ grouped resource prompt** — Focused+ system prompt groups bound resources by type (metrics with current values, commands) and provides a lightweight snapshot table instead of dumping raw pre-collected JSON. LLM is guided to use `device(action="history")` for historical queries, eliminating the need for manual `time_range` / `include_history` configuration
- **Data Collection config hidden for Focused+** — When tool chaining is enabled, the per-resource Data Collection config panel (time range, include history) is hidden since the LLM queries what it needs via tools
- **Adaptive time-series compression for device history** — `device(action="history")` now returns one of two formats, automatically picking the smallest: compact values array (`{"values": [...]}`) or adaptive series (`{"series": [{"range": "...", "kept": 12.0}, {"range": "...", "fluctuated": [12.5, ...]}]}`). Stable periods compress to single `"kept"` entries, significantly reducing token usage for the LLM
- **Mid-task context compaction** — When agent memory exceeds 70% of the context budget during long ReAct loops, old tool execution rounds are automatically summarized into a structured progress summary. Keeps recent rounds intact, preventing context overflow mid-task
- **Actual prompt overhead measurement** — Context window budget now measures real system prompt + tool definition tokens instead of using fixed percentage heuristics. Allocates `model_capacity - overhead - 1024` for history with a 20% safety floor
- **Agent summary API** — New `GET /api/agents?view=summary` endpoint returning lightweight `{id, name, status}` for dashboard dropdowns, replacing full agent payload
- **LargeDataCache eviction** — Cache now enforces max 20 entries and 50MB total. Oldest entries evicted automatically when limits are exceeded
- **Release build profile** — Added LTO thin, codegen-units=1, strip, opt-level=3 for smaller optimized binaries

### Changed

- **Time-series write buffering** — Single-point writes are now batched in an in-memory buffer (200 points, 500ms flush interval) and flushed to redb as batched transactions, significantly improving high-frequency device telemetry throughput. Flush is offloaded to `spawn_blocking` to avoid blocking the async runtime
- **Async storage I/O** — `MessageStore` operations (`insert`, `update`, `delete`, `list`) now have `*_async` wrappers that offload blocking redb I/O to `spawn_blocking`, preventing tokio runtime stalls
- **Batch delivery log writes** — Message delivery logs are collected per send cycle and written in a single lock acquisition, reducing lock contention
- **Tool response ID naming** — All aggregated tool responses now use explicit field names (`device_id`, `agent_id`, `rule_id`, `message_id`, `extension_id`) instead of generic `"id"`, improving LLM clarity
- **Token estimation consolidation** — Unified `estimate_tokens` and `estimate_message_tokens` into `tokenizer` module. Thinking content is correctly excluded from token counts (not sent to LLM)
- **Tool result compaction thresholds** — Increased keep threshold from 4KB→8KB, data-action preview from 300→2048 chars, and `CompactionConfig.max_message_length` from 8K/6K→32K/16K to preserve compact time-series format intact
- **Ollama thinking timeout guard** — Added `!skip_remaining_thinking` check to prevent repeated timeout warnings. Added 180s hard limit after timeout — terminates stream if model is stuck in thinking loop
- **ExtensionStore singleton** — `ExtensionState` now holds a shared `Arc<ExtensionStore>` instead of opening the database per call in `load_from_storage` and error handling paths
- **Error handling improvements** — `IsolatedExtension::new` uses `ok_or_else()` instead of `expect()` for child process stdin/stdout/stderr. API handlers use `From` conversion with `?` instead of `.map_err()`
- **InFlightRequests lock optimization** — Send response outside the mutex critical section, reducing lock hold time
- **Shared `ExtensionStore` in state** — `ExtensionState` constructors now accept `Arc<ExtensionStore>`, eliminating redundant `open()` calls in `load_from_storage` and auto-discovery
- **Image insight extraction** — Rewritten to use char-level operations for UTF-8 safety. Image analyses deduplicated by content fingerprint to prevent memory bloat
- **Agent panic protection** — `execute_agent` now catches panics via `catch_unwind` and converts them to Failed execution records instead of crashing the scheduler

### Fixed

- **Dashboard widget loading flash** — All 8 generic dashboard components (ValueCard, LineChart, BarChart, PieChart, Sparkline, ProgressBar, LEDIndicator, AgentMonitorWidget) now use `showLoading = loading && !hasData` pattern, preventing skeleton flash during periodic telemetry refreshes
- **DashboardGrid blank first frame** — Initial container width measurement now uses `useLayoutEffect` instead of `useEffect`, eliminating the blank frame caused by width 0 → measure → re-render
- **Dashboard DTO type safety** — Refactored `fromDashboardDTO` / `toDashboardDTO` to eliminate all `any` casts. Proper `ComponentDTO` interface, discriminated `GenericComponent`/`BusinessComponent` handling via `isGenericComponent()`
- **i18n fallback** — Removed hardcoded `lng: 'en'` default, allowing proper browser language detection. Settings tab labels now correctly use `settings:` namespace prefix
- **Agent config state injection** — Removed fragile `_agentsList`/`_visionModelsList` injection pattern in `componentConfig`. Dashboard now reads agent/model lists directly from component state
- **Extension sync consolidation** — Merged three separate extension sync effects in `App.tsx` into two cleaner effects (immediate on auth + periodic 60s timer)
- **Pending devices broker check** — Now checks both built-in MQTT broker (`connected`) and external brokers, instead of only external
- **Export dialog tree-shaking** — `xlsx` and `jszip` now loaded via dynamic `import()`, reducing initial bundle size
- **useDataSource cache leak** — Added `beforeunload` cleanup for the telemetry cache interval, preventing HMR interval accumulation in development
- **UTF-8 safe truncation** — Text truncation in agent prompts now correctly handles multi-byte characters at sentence boundaries, preventing panics on non-ASCII content
- **Agent editor state reset** — Creating a new agent now correctly resets `enableToolChaining` to prevent stale state from previous edits

## [v0.7.4] - 2026-05-11

### Added

- **Extension device management API** — Extensions can now register device type templates and device instances via new capabilities `DeviceTemplateRegister`, `DeviceRegister`, `DeviceUnregister`. Enables extensions to act as virtual device adapters
- **Extension command routing** — `DeviceService` now routes commands for extension-registered devices (adapter_type="extension") back to the owning extension via an `ExtensionCommandRouter` callback
- **Extension log viewer** — New `GET/DELETE /api/extensions/:id/logs` endpoints. Extensions capture stderr into a ring buffer (500 lines) with structured log entries (timestamp, level, message), viewable from the frontend details dialog
- **Extension crash recovery with config restore** — After crash recovery restart, the system automatically re-applies the extension's saved configuration from the extension store
- **Extension config_parameters support** — Extension runner now parses `config_parameters` from metadata JSON, enabling extensions to declare their configuration schema
- **Device metric update sets last_seen** — Reporting metrics from an extension now updates the device's `last_seen` timestamp, preventing "Never Connected" false status
- **Extension details full-screen dialog** — `ExtensionDetailsDialog` redesigned as `FullScreenDialog` with sidebar navigation: Overview, Configuration, Logs, Metrics, Commands — replacing the old tabbed modal
- **Extension SDK v0.6.3** — New `register_template()`, `register_device()`, `unregister_device()` functions for device management from extensions
- **Dashboard sharing system** — Full-featured share link management for dashboards: create links with read-only or interactive permissions, set expiration (1h–30d), copy/revoke links. Backend proxy forwards API requests via `x-internal-proxy` header for auth bypass. Shared dashboards render using the same component pipeline as the main dashboard
- **ShareManagerDialog** — New full-screen dialog for managing share links with "Add Share" dashed card pattern. Creation form in nested `UnifiedFormDialog` (z-[110])
- **Dashboard DualModeSourceField** — New dual-mode data source selector supporting both extension metrics and device metrics. Video-display component supports device-metric binding
- **Component library FullScreenDialog** — Replaced Sheet-based component library picker with `FullScreenDialog` for better space and consistency
- **Community component marketplace** — Backend API for browsing, installing, and managing community dashboard components. Manual install via file upload supported. New `FrontendComponentStore` for filesystem-based component storage
- **Marketplace browser & import UI** — `ComponentMarketplace` full-screen dialog for browsing and installing marketplace components with one-click install/uninstall. `InstallComponentDialog` for manual component import via file upload (manifest.json + bundle.js)
- **Frontend component runtime** — `CommunityRegistry`, `ComponentRenderer`, Zustand store slice for frontend components. WebSocket event system and lifecycle hooks for community components
- **Device binding for components** — Dashboard components can bind to devices via `deviceBinding` config. Bound components receive `deviceContext` (device info, current values) and `sendDeviceCommand` function. `DeviceBindingConfig` panel for selecting bound device and command parameters
- **Extension `has_device_binding` flag** — Extension components declare device binding support via `has_device_binding` in component definition

### Changed

- **Migrate to parking_lot locks** — Replaced `std::sync::RwLock`/`Mutex` with `parking_lot` equivalents across all backend crates (~80 lock `.unwrap()` calls eliminated). parking_lot locks never poison, removing a class of potential panics
- **Replace ExtensionStats API with ExtensionLogs API** — Removed `GET /api/extensions/:id/stats` and `ExtensionStatsDto`. Replaced with the new log viewer endpoints. Frontend store updated accordingly
- **ExtensionCard redesign** — Simplified from 570-line component to 148 lines by extracting details into `ExtensionDetailsDialog`
- **Fix unsafe error handling** — `shell.rs` now checks return values of `killpg` (Unix) and `TerminateProcess` (Windows) with logging on failure
- **Fix business logic unwrap()** — Replaced ~25 `unwrap()` calls in production code with `expect()`, `unwrap_or()`, or proper error propagation
- **Fix agent semaphore panic** — Tool concurrency semaphore closure now returns an error instead of panicking
- **Fix clippy -D warnings** — Resolved `is_multiple_of`, `Default` impl, `or_insert_with`, `map_or`, wildcard pattern, and `from_str` → `parse_category` naming issues
- **Fix broken test** — `test_cursor_decode_invalid_utf8` assertion corrected
- **Fix extension uninstall dialog** — Uninstall confirmation now correctly shows the extension name instead of literal `{{name}}`
- **Fix extension grid props** — Corrected `onConfigure` → `onDetails` prop name to match `ExtensionGrid` API
- **Bump version to 0.7.4** — Updated workspace, extension-runner, web, Tauri versions. Bumped extension-sdk to 0.7.0
- **Dashboard header buttons reordered** — Edit → Add Component → Share (Share moved to rightmost position). All buttons use `rounded-md` for consistent smaller border radius
- **"Add" button label** — Changed from "Add" to "Add Component" for clarity
- **Device re-registration** — `DeviceRegistry::register()` now updates existing devices in-place instead of returning `AlreadyExists` error, enabling idempotent extension re-registration
- **Fix last_seen timestamp unit** — Extension metric updates now use seconds instead of milliseconds for `last_seen`, matching device registry expectations
- **Device command dialog spacing** — Increased spacing between form fields in command control dialog for better readability
- **Dashboard sidebar alignment** — Fixed header alignment and markdown content padding in dashboard sidebar
- **Security: protected routes** — Moved sensitive APIs (LLM backends list, etc.) from public to protected routes. Removed `skipAuth` from frontend API calls that should require authentication

## [v0.7.3] - 2026-05-08

### Added

- **Relative Time Range for Tool Queries** — New `time_range` parameter for device, rule, message, and ai_metric tools. Supports human-readable strings like `"30min"`, `"1h"`, `"1d"`, `"1w"`, `"2w"` instead of Unix timestamps, solving small model timestamp calculation errors
- **Guided Error Messages** — All tool errors now include natural language guidance (e.g., entity not found → suggest list action, unknown action → show valid actions, operation failures → suggest next steps)
- **Time-Range Query Prompt** — Prompt builder now includes explicit time-range guidance to help small models correctly choose `history` action with `time_range` for time-based queries

### Changed

- **Tighter ReAct Loop Duplicate Detection** — Stop after 1 consecutive duplicate round (was 2), lower already-executed threshold to 50% (was 60%), add message_id/extension_id to signature checks
- **Stronger Inter-Round Context** — Multi-round context prompt now uses "STOP AND THINK" pattern to prevent small models from re-calling same tools with identical arguments
- **Device Tool Description** — Enhanced with stronger time-range keywords and examples to improve small model action selection accuracy

### Fixed

- **Repeated Tool Calls** — Fixed small models repeatedly calling same tool (e.g., `message(list)` 3 times in a row) by tightening loop detection and improving inter-round prompts
- **Wrong Action for Time Queries** — Fixed models using `device(list)` instead of `device(history)` when user asks about trends or time ranges

### Removed

- **Dead Code** — Removed unused `ToolOutput::error_with_data()` method
- **Chinese Hardcoding** — Replaced all hardcoded Chinese text in code with English (aliases, error messages, examples, test assertions)

---

## [v0.7.2] - 2026-05-06

### Added

- **Multi-Instance Management** — Connect to and switch between multiple NeoMind backends (local + remote) with full-screen instance manager dialog, instance selector pill in navigation bar, and animated switch overlay
- **Instance CRUD API** — REST endpoints (`/api/instances`) for creating, listing, updating, deleting, and testing remote backend instances with API key authentication
- **Instance Storage** — Persistent storage for remote instance metadata in `instances.redb` (redb-backed)
- **Unified Auth Verification** — New `GET /api/auth/verify` endpoint that accepts both JWT and API key authentication, used for pre-switch key validation
- **API Key Pre-Validation** — Instance switching validates API keys against the remote backend before switching, preventing broken states with clear error messages
- **API Key Form Validation** — Instance add/edit form validates API keys in real-time against the remote instance before saving, with visual feedback (check/error icons)
- **Remote Instance UX** — Instance manager hides management actions (add/edit/delete) when connected to a remote instance, shows contextual hint banner
- **CLI API Key Management** — `neomind api-key create/list/delete` commands for managing API keys from the command line with custom data directory support
- **Auth Data Dir Support** — `AuthState::new_with_data_dir()` for CLI tools to use custom data directories for API key storage
- **Persistent Encryption Key** — Encryption key for API key storage auto-generated and persisted to `data/encryption_key` file, survives server restarts without needing `NEOMIND_ENCRYPTION_KEY` env var
- **Encryption Key Fallback Chain** — `CryptoService` now follows priority: env var → persistent file → generate + save, ensuring API keys remain valid across restarts

### Fixed

- **Infinite API Loop on Devices Page** — TransformsBadge and DeviceTransformsDialog fetched devices, device types, and transforms on every mount, causing N×3 redundant API calls per page load. Fixed with conditional dialog rendering (`{open && <Dialog />}`) and shared `fetchCache` for transform list queries
- **Mobile Content Top Padding** — Extensions and Settings pages had inconsistent top spacing compared to other pages. Unified mobile content padding to `pt-2` in PageLayout
- **Mobile Action Button Inconsistency** — Page action buttons used different sizes (`h-8 text-xs` vs `h-9 text-sm`) on mobile. Unified all page action buttons to use standard `size="sm"` for consistent appearance
- **Extensions Page Header Layout** — Moved Extensions page action buttons into `headerContent` slot for consistent fixed positioning with other tabbed pages
- **WebSocket Infinite Reconnect Loop** — Switching to a remote instance with an invalid API key caused WebSocket to repeatedly fail auth → reload page → fail again. Fixed by separating API key errors (disconnect without reload) from JWT errors (reload to re-login)
- **WebSocket Close Code for Auth** — Server now sends close code `4001` for WebSocket auth rejections, allowing the client to distinguish auth failures from normal disconnects
- **API Key Not Clearing on Edit** — Clearing the API key field in instance edit form didn't remove the key (empty string was sent as `undefined`). Fixed: frontend sends empty string, backend treats it as `api_key = None`
- **Stale Zustand Persist Cache** — Old `currentInstanceId` from Zustand persist could override localStorage-based instance selection after page refresh. Fixed with persist version bump (v2) and migration that removes the stale field
- **Validation Icon Layout Shift** — API key validation icon (checkmark/error/spinner) caused input field width to shift. Fixed by reserving space with `pr-8` padding on the input
- **Remote Instance Shows Offline** — Instance selector always showed offline for remote instances because `isAuthenticated` only checked JWT token, not API key. Fixed `checkAuthStatus` to recognize API key as valid authentication, enabling WebSocket connections for remote instances
- **Login Page Stuck on Remote Instance** — Switching to a remote instance with API key from login page stayed on login instead of redirecting to dashboard. Login page now detects API key auth and redirects immediately
- **Stale Instance Cache After Edit** — Editing an instance (e.g. clearing API key) updated the Zustand store but not the localStorage cache (`neomind_instance_cache`), causing login page to use stale data. Fixed: all instance CRUD operations now sync to localStorage cache immediately
- **API Key Stored in Plaintext in Browser** — Backend now returns masked API keys (e.g. `nmk_abc1****`) in list/get/update responses. Full keys are held only in JavaScript memory during the add/edit session and never persisted to localStorage. Edit form shows masked key with option to clear or replace
- **Failed Switch Doesn't Revert** — Dismissing the error overlay after a failed instance switch left `currentInstanceId` pointing to the unreachable target, causing reconnection attempts on next refresh. Fixed: `clearSwitchingError` now reverts to the previous instance
- **revertSwitch Could Get Stuck** — If the instance list was empty after switching to a remote instance, reverting failed silently. Fixed: `revertSwitch` now falls back to `getCachedInstances()` when the in-memory list is empty
- **Duplicated localStorage Key Constants** — Instance-related localStorage keys were defined independently in `instanceSlice.ts` and `login.tsx`. Extracted to shared `instance-constants.ts` module

### Changed

- **Dynamic API Base URL** — Refactored `getApiBase()` to support runtime URL switching via `setApiBase()` for multi-instance support, extracted URL/key utilities to `urls.ts`
- **WebSocket/SSE/Extension Stream Auth** — All real-time connections support both JWT token and API key authentication. API key sent as query parameter for WebSocket/SSE, enabling passwordless access to remote instances
- **ProtectedRoute Accepts API Key** — Frontend route guard allows access when either JWT token or API key is present, enabling passwordless remote instance access
- **Connection Status → Instance Selector** — TopNav connection status indicator replaced with instance selector pill showing current instance name and connectivity status
- **Instance Manager Full-Screen Dialog** — Instance list opens as full-screen dialog (replacing dropdown) for better usability on mobile and desktop
- **Login Page Instance Selector** — Login page includes instance selector dropdown using cached instance list, allowing connection to remote backends before authentication
- **Setup Wizard Split** — Setup wizard pages extracted into separate files under `web/src/pages/setup/` for maintainability

---

## [v0.7.1] - 2026-05-04

### Added

- **BLE Provisioning** — Zero-touch device setup via Bluetooth Low Energy with dual transport support (Tauri native BLE via btleplug + Web Bluetooth API)
- **BLE Device Config Read** — Read device info (MAC, SN, model, netmod type) from BLE characteristic on connect for pre-filling configuration
- **BLE Netmod Support** — Adapt provisioning UI based on device network module type (WiFi / HaLow / Cat.1 cellular), hide WiFi config for Cat.1 devices
- **BLE Re-provisioning** — Update existing device info (name, broker, MQTT config) when re-provisioning via BLE; show "Configuration Updated" success message
- **BLE Device Name Sync** — Write user-specified device name to firmware storage during BLE provisioning
- **BLE Preparation Guide** — Step-by-step instructions on scan page to guide users through the provisioning flow
- **Auto Discovery Broker Guidance** — Contextual empty state in Pending Devices that guides users to add MQTT broker in Settings
- **Network Info API** — `GET /api/system/network-info` returns WiFi SSID and LAN IP for BLE provisioning

### Fixed

- **Device Type Dropdown Loading** — Add Device dialog now fetches device types on open instead of relying on stale cache
- **WebSocket Not Auto-Recovering** — Added missing `online` event listener for network recovery and reset `isManualDisconnect` flag in `connect()`
- **WebSocket Disconnected After Page Refresh** — Auth state initially false caused disconnect flag to stick, blocking reconnect
- **About Page Memory Progress Bar** — Used `bg-*` classes instead of `text-*` for progress bar fill color
- **Layout Flicker on Page Switch** — Responsive hooks (`useIsDesktop`, `useIsMobile`, `useIsTouchDevice`, `useDeviceType`) now read `window.innerWidth` synchronously on first render
- **Focus Ring on Click** — Suppressed `:focus-visible` ring on mouse clicks in Tauri/Chromium
- **BLE WiFi SSID 404** — Fixed frontend calling non-existent `/system/wifi-ssid` endpoint → use registered `/system/network-info`
- **BLE Success Screen** — Deferred `onComplete` callback to done phase close button instead of closing dialog immediately on apply
- **BLE MQTT Characteristic Optional** — Handle older firmware without MQTT characteristic gracefully
- **BLE Empty WiFi Password** — Allow empty password for open WiFi networks

### Changed

- **BLE Two-Phase Provisioning** — Split into resolve-only (get MQTT config) → BLE write → register device, preventing phantom devices on BLE failure
- **BLE Scanned Device Cards** — Display MAC address instead of model name for easier device identification
- **Pending Devices Table** — Removed column header icons for cleaner appearance
- **Add Device Dialog Icons** — Updated tab and header icons for better semantic meaning

---

## [v0.7.0] - 2026-04-28

### Added

- **API Input Validation** — All POST/PUT endpoints validate parameters before processing
- **Settings Persistence** — Settings saved to redb database, survive server restarts
- **MQTT Topic Unsubscription** — Custom MQTT topics can be unsubscribed via API
- **Empty State Guidance** — All list pages show helpful guidance when empty
- **Confirmation Dialogs** — Destructive operations require explicit confirmation
- **Form Validation** — Agent, device, and rule editors validate input with inline error messages
- **Error Boundaries** — React Error Boundaries for graceful page failure handling
- **User-Friendly Error Messages** — Toast notifications show clear messages instead of raw errors
- **AI Analyst Display Title** — Agent name in dashboard widget linked to Display Title from agent config
- **JWT-Based Rate Limiting** — Per-user rate limiting with JWT client identification
- **Backend-Ready Event** — Tauri desktop startup uses event-based ready detection instead of polling
- **Aurora Background & Glass Morphism** — App-wide aurora gradient background layer with glass-style TopNav and PageLayout footer
- **OKLCH Color System** — CSS color tokens migrated from HSL to OKLCH for perceptually uniform color scales
- **Harmonized Accent Tokens** — OKLCH-based category accent colors (purple, orange, teal, rose) with consistent light/dark variants
- **Design System Tokens** — Centralized Tailwind config tokens for borders, radius, shadows, and layout spacing
- **Frontend Design Specification** — Comprehensive `DESIGN_SPEC.md` documenting all UI patterns, tokens, and conventions
- **Plus Jakarta Sans & Noto Sans SC Fonts** — New typography with Latin and CJK support
- **UnifiedFormDialog** — Centralized dialog component handling mobile/desktop, portal, escape key, backdrop click, and z-index extraction for backdrop sync
- **Chart Color Palette Redesign** — Visually distinct, accessible chart colors with better contrast

### Changed

- **Error Handling** — Replaced 1000+ hot-path `unwrap()` calls with safe error propagation across 8 crates
- **Pagination** — Standardized default page size to 10 across all pages
- **Loading States** — All page-level loading uses skeleton screens instead of spinners
- **Notifications** — Replaced `alert()` with toast notifications throughout the UI
- **Event Trigger Cooldown** — Default changed from 5s to 60s (configurable)
- **Frontend Visual Unification** — Unified visual style and component consistency across 109 frontend files
- **Centralized API Layer** — Standardized all frontend API calls through centralized `api.ts`, eliminating scattered `fetch()` calls
- **DashMap for Device Registry** — Replaced `RwLock<HashMap>` with `DashMap` for lock-free concurrent device operations
- **Lazy Telemetry Loading** — Telemetry data fetched on demand (detail view) instead of eagerly on page load
- **Rate Limit** — Raised to 5000/min for edge device workloads; frontend retries on 429
- **Design Token Migration** — All hardcoded Tailwind palette colors (blue-500, green-600, etc.) replaced with semantic design tokens (text-success, bg-error-light, text-accent-orange, etc.) across entire frontend
- **Dialog Consolidation** — 29 form dialogs migrated from raw Radix Dialog to UnifiedFormDialog with consistent behavior
- **Chat Welcome Page** — Redesigned welcome screen with improved layout
- **Checkbox Unification** — All checkbox components consolidated to use shared `Checkbox` from `ui/checkbox`
- **Vertical Stepper Redesign** — Improved step indicator with better visual hierarchy
- **Map Component** — Device icon click no longer navigates away; shows toast notification instead
- **Shared Layout Tokens** — Extracted reusable tokens for dashboard cards, dialog headers, and section layouts

### Performance

- **API Polling Storms** — Eliminated continuous polling from data explorer (debounced events), telemetry hooks (retry limit + throttle), and extension components (conditional polling)
- **N+1 Telemetry Queries** — Replaced N+1 pattern with single table scan in data sources API
- **Message Manager Lock Contention** — Write locks released before disk I/O, reducing p99 latency from 700ms
- **Session RwLock Contention** — Session resolution clones data and drops lock before async operations
- **Agent Execution Query** — Direct lookup by ID instead of fetching 100 records + linear search
- **Device Registry Concurrency** — `DashMap` eliminates lock contention for concurrent device reads/writes
- **Agent Editor Responsiveness** — Dialog opens immediately; resources loaded in background; validation on submit only
- **Blocking Call Chain Elimination** — Removed 25 blocking patterns across 28 files (frontend and backend)
- **Batch API Requests** — Frontend batches telemetry and data source requests to reduce HTTP overhead
- **Extension Polling** — YOLO device inference extension only polls when device binding is active
- **Fetch Deduplication** — TTL-based cache (10s) in Zustand store prevents redundant API calls on page remount; WebSocket device status events use optimistic updates instead of full refetch

### Fixed

- **Rule Engine** — Catch-all error recovery prevents scheduler crashes
- **Console Cleanup** — Removed 130+ non-essential console statements from frontend
- **Extension Runner** — Improved crash loop detection and panic handling
- **Session Flicker & Tab Jumping** — Fixed race conditions in chat session switching and tab state sync
- **Focus Management** — Proper auto-focus on dialog open, search input sync, CLS (Layout Shift) prevention
- **Delete Confirmation** — Consistent border-radius and confirmation dialogs for destructive actions
- **JWT Expiration** — Client-side token expiration check prevents 401 error storms from expired tokens
- **Base64 Image Handling** — Robust cleaning with re-encoding for Ollama compatibility
- **Thinking Model Compatibility** — Disabled thinking mode in agent analyzer; made `importance` field optional in memory compression response
- **Agent Editor Input Lag** — Validation runs on submit instead of every keystroke
- **Automation Page Duplicate Loading** — Prevented duplicate resource loading on automation page navigation
- **Recharts Console Warnings** — Suppressed width/height -1 warnings from responsive charts
- **Startup Health Check** — Uses HEAD method instead of GET; increased timeout for reliability
- **Telemetry Time Range** — Frontend time range aligned with backend 30-day limit
- **User Prompt Length** — Lowered minimum from 10 to 1 character for short messages
- **Dashboard First-Load Race Condition** — Components no longer show "Failed to Load Data" on initial load; deferred data fetching waits for device list to be available before showing error state
- **Nested Dialog Z-Index** — All dashboard child dialogs (Map Editor, Layer Editor, Center Picker, AI Analyst, Agent Monitor, Command Button) now render above FullScreenDialog (z:100) using z-[110]
- **Dialog Backdrop Z-Index** — UnifiedFormDialog extracts z-index from className and applies to backdrop, fixing misaligned layering
- **Dark Mode Dialog Border** — Added visible border to UnifiedFormDialog for clear edge distinction in dark mode
- **Tailwind v3 Opacity Modifiers** — Fixed all broken CSS variable opacity modifiers (bg-primary/10 silently fails); replaced with pre-defined tokens (bg-muted-30, bg-success-light) and inline styles
- **Select Text Alignment** — Fixed text alignment in Select/Combobox components
- **Dropdown Z-Index** — Fixed dropdown menus appearing behind other UI elements
- **Nav Z-Index Conflict** — Fixed TopNav layering conflict with content below
- **Aurora Background Rendering** — Fixed CSS selector issues and glass surface rendering

### Removed

- **Swagger/OpenAPI (utoipa)** — Removed unused utoipa dependencies and auto-generated spec code

### Testing

- Added comprehensive unit tests to neomind-storage (42+ new tests)
- Added comprehensive unit tests to neomind-agent (125+ tests in tools module)
- Added comprehensive unit tests to neomind-rules (93+ new tests for DSL parser and engine)
- Added comprehensive unit tests to neomind-messages (118+ total tests)
- Added comprehensive unit tests to neomind-extension-runner (79+ new tests)
- Added comprehensive unit tests to neomind-api (24 validation tests)

---

## [v0.6.12] - 2026-04-26

### Added

- **VLM Vision Dashboard Component** — New `vlm-vision` dashboard component for real-time visual analysis using VLM (Vision Language Model) models. Streams camera/video frames to LLM backends for scene understanding, object detection, and visual Q&A directly on the dashboard.
  - `useVlmSession` hook with WebSocket streaming for low-latency frame-by-frame analysis
  - `useVlmQueue` hook with drop-intermediate-frame strategy to keep only the latest frame
  - `useVlmModels` hook for listing available LLM backends as vision models
  - `VlmMessageBubble`, `VlmTimeline`, `VlmInputBar`, `VlmConfigPanel` UI components
  - Full Zustand slice for VLM session state management
  - Registry-based component library with automatic category grouping
  - Config dialog with data source binding (device metrics, extensions, AI metrics), model selector, system prompt, and context window settings
  - i18n support (English/Chinese)

- **Event-Driven Agent Triggers for Extensions** — Agents can now be triggered by extension output events, not just device metrics. This enables agents to react to AI analysis results, external API data, and custom extension outputs.
  - Unified `DataSourceRef` model (`source_type`, `source_id`, `field`) replaces device-only `EventTriggerData`
  - `check_and_trigger_data_event()` as unified entry point for all data source types
  - `matches_data_source_filter()` supporting `Device`, `Metric`, `ExtensionMetric`, `ExtensionTool` resource types
  - ExtensionOutput feedback loop prevention with source exclusion dispatch

- **Agent Status Sync** — Agent pause/activate actions now properly sync with the scheduler (pause → unschedule, activate → reschedule), ensuring UI state matches backend execution state.

- **Extension Push-Metrics API** — New `POST /api/extensions/:id/push-metrics` endpoint for device-initiated data push that immediately stores telemetry and publishes `ExtensionOutput` events to trigger downstream agents.

### Changed

- **Dashboard Component Registry** — Replaced hardcoded `getComponentLibrary()` with registry-driven approach using `groupComponentsByCategory()`, making it easier to add new component types.
- **Tauri Updater Version Comparison** — Version check now normalizes `v` prefix and whitespace before comparison, preventing duplicate update prompts when remote JSON uses `v0.6.12` format.
- **Data Source Loading Optimization** — Added `skip_telemetry` param to `/api/data/sources` to skip expensive telemetry population for bulk listing; frontend uses server-side `source_type` filtering and parallel requests; eliminated N+1 query pattern.
- **Event-Triggered Agent Cooldown** — Changed from 5s to 60s to prevent excessive LLM calls while keeping data fresh (collection stays at 60s).
- **API Retry Policy** — Frontend now retries only gateway errors (502/503/504), not 500 application errors.
- **Unified Data Source Config** — Migrated `UnifiedDataSourceConfig` from local state to Zustand store for consistency.
- **AI Analyst Session** — Enhanced `useAnalystSession` with improved data processing, multi-source value extraction, and unmount protection for API calls. Removed `useAnalystQueue` (merged into session hook).
- **Default Image Format** — Changed default camera frame format from PNG to JPEG for better bandwidth efficiency.

### Fixed

- **Recharts Chart Rendering** — Fixed "width(-1) and height(-1)" console warnings by introducing `ChartContainer` with `ResizeObserver` and explicit pixel-sized inner container, ensuring `ResponsiveContainer` always receives valid dimensions.
- **Race Condition in Agent Execution** — Fixed `get_latest_execution` querying by ID instead of potentially stale cache. Added atomic check-and-insert for scheduler concurrency. Handled `RwLock` poison gracefully instead of panicking.
- **MQTT Lock Contention** — Fixed `last_seen` read-write lock race with `try_write`; scoped dual write lock releases to prevent contention.
- **Event Bus CPU Busy-Loop** — Added `yield_now()` in `EventBusReceiver` to prevent CPU spinning.
- **Rule Engine Deadlock** — Reduced lock scope in rule engine to prevent potential deadlock.
- **Storage Consistency** — Cache updates now happen after successful DB commit, not before. LRU cache eviction optimized from O(n) to O(1).
- **Input Size Limits** — Added limits for push-metrics (100), telemetry metrics (50), extension queries (10K), agent input (100KB), and telemetry time range (30 days max).
- **Memory Leak Prevention** — Auto-cleanup for delivery logs exceeding 1000 entries. Clean empty skill index entries on removal. Extension stream clients properly cleaned on unregister.
- **Error Handling** — Return proper HTTP 500/504 for agent execution failures. Log data collection, AI metric event, and WebSocket handler errors instead of silently dropping. Handle closed semaphore gracefully.
- **AI Analyst Data Display** — Strip "produce:" prefix from extension metric field names for correct backend key matching. Extract per-metric values instead of showing raw arrays for multi-source data.
- **Data Explorer Crash** — Guard telemetry API response to prevent crash on 502/401 when `res.data` is undefined.
- **Metric Value Parsing** — Fix fallback from 0.0 to string for non-numeric metric values.
- **Console Log Cleanup** — Removed 63+ unnecessary `console.log/info/debug` calls across frontend.
- **Dead Code Removal** — Removed `DataSourceSelector`, `DataSourceSelectorContent` components, and unused system memory extraction code from agent executor.

---

## [v0.6.11] - 2026-04-21

### Added

- **Generic Telemetry API** — New `GET /api/telemetry` endpoint for querying time-series data from any source type (devices, AI metrics, transforms, extensions) using a unified interface. Accepts `source`, `metric`, `start`, `end`, `limit`, and `aggregate` (avg/min/max/sum/count) parameters. Returns data in a consistent format with `"source_id"` key. Independent of the device-specific `/api/devices/:id/telemetry` routes.
- **Server-side Pagination for Data Sources** — `GET /api/data/sources` now supports `offset`, `limit`, `source_type`, `source`, and `search` query parameters. `populate_latest_values` runs only on the paginated subset, significantly reducing DB queries for large deployments.
- **Data Explorer Redesign** — Frontend Data Explorer rewritten with server-side pagination, filtering by source type and source name, and search. Replaced client-side filtering with API-driven filtering for better performance.
- **Extension Push Mode** — Extensions can now push data to the host via a native FFI callback (`PushOutputWriterFn`), bypassing the JSON FFI round-trip. New `send_push_output()` SDK function and `neomind_extension_register_push_writer` FFI export.
- **Extension Instance Reset** — New `neomind_extension_reset_instance()` FFI export allows the runner to re-initialize extensions without restarting the process. Extension instance storage changed from `OnceLock` to `RwLock<Option<...>>` with double-checked locking.
- **CString Memory Safety** — `json_ptr()` now tracks the last 4 allocations per thread, automatically freeing the oldest when the buffer is full. Prevents memory leaks when the host doesn't call `free_string`.
- **IPC Event Subscription** — Extension runner now supports event subscription via IPC. New `event_handler.rs` and `ipc_routing.rs` modules provide channel-based stdin message routing and event state management.
- **IPC ConfigUpdate Message** — New `ConfigUpdate` IpcMessage and `ConfigUpdated` IpcResponse support hot-reloading extension configuration.
- **Extension Health & Config Metadata** — Extensions now expose `health_status`, `last_error`, `last_error_at`, and `config_parameters` fields. Frontend types updated accordingly.

### Changed

- **`device_id` → `source_id` Telemetry Renaming** — Renamed the first-level key in the telemetry time-series storage from `device_id` to `source_id` across the entire stack. This reflects the actual usage where telemetry stores data from multiple source types (devices, AI agents, transforms, extensions), not just devices. The rename covers 5 Rust crates and 20+ frontend files.
  - **Storage Layer** (`neomind-storage`): All `TimeSeriesStore` method parameters (`write`, `query_range`, `query_latest`, `delete_range`, `list_metrics`, etc.), struct fields (`BatchWriteRequest`, `TimeSeriesResult`), and internal DashMap keys renamed.
  - **Devices Wrapper** (`neomind-devices/telemetry`): `TimeSeriesStorage` and `MetricCache` methods updated. Method renames: `list_devices()` → `list_sources()`, `get_device()` → `get_source()`, `clear_device()` → `clear_source()`, `device_count()` → `source_count()`.
  - **Core Bridge** (`neomind-core/datasource`): `DataSourceId::device_part()` → `source_part()`, `from_storage_parts(device_id, ...)` → `from_storage_parts(source_id, ...)`. All internal tests updated.
  - **API Layer** (`neomind-api`): Extension metrics handlers, data source handlers, capability providers updated. Internal variable names aligned with new terminology.
  - **Agent Layer** (`neomind-agent`): AI metrics tool uses `source_id = format!("ai:{}", group)`. Tool output JSON key changed to `"source_id"`. Data collector uses `source_part()`.
  - **Extension State** (`extension_state`): `ExtensionMetricsStorage` method parameters and `ExtensionMetricsStorageAdapter` local variables renamed.
  - **Frontend Gradual Migration**: Added `sourceId` field to `DataSource` and `MapMarker` types (with `deviceId` deprecated). Introduced `getSourceId()` helper that prefers `sourceId` with `deviceId` fallback. All 20+ dashboard and config components updated to read via `getSourceId()` and write both fields.
- **Extension SDK Unified Trait** — Removed `wasm_extension` module. The `Extension` trait is now identical across native and WASM targets, simplifying cross-platform extension development.
- **IPC InFlightRequests: Sync Mutex** — Replaced `tokio::sync::Mutex` with `std::sync::Mutex` in `InFlightRequests` so `complete()`, `cancel()`, etc. can be called from synchronous contexts (receiver thread) without `block_on`.
- **Extension State Enum Simplified** — `ExtensionStateEnum` reduced to 4 states: `Running`, `RunningIsolated`, `Stopped`, `Error`. Removed unused `Discovered`, `Loaded`, `Initialized` states and `ExtensionTypeEnum`.
- **Extension Execute Response Simplified** — `ExtensionExecuteResponse` changed from a structured interface to `Record<string, unknown>` — the raw JSON result from the extension is returned directly.
- **SDK Version Bumped** — `neomind-extension-sdk` updated to v0.6.1.

### Removed

- **HTTP_REQUEST & KV_STORAGE Capabilities** — Removed `HttpRequest` and `KvStorage` from `ExtensionCapability` enum, SDK bindings, API providers (`HttpCapabilityProvider`, `KvCapabilityProvider`), and storage layer (`ExtensionKvStore`). Extensions can make HTTP calls and manage key-value data natively.
- **PermissionDenied Error** — Removed `CapabilityError::PermissionDenied` and `required_capabilities` from `ExtensionContextConfig`. Capability access is now determined solely by provider registration.
- **Dead IPC Forwarder** — Removed `start_ipc_forwarder` thread (~150 lines) and `SyncIpcRequest`/`SyncIpcResponse` types. The stdin reader thread handles all IPC routing.

### Fixed

- **SDK Macro Compilation Error** — Fixed `expected *mut i8, found Option<_>` in `neomind_export!` macro. `Vec::remove()` returns `T`, not `Option<T>` — changed `if let Some(old) = buf.remove(0)` to `let old = buf.remove(0)`.
- **Debug Logging Cleanup** — Converted 47 `eprintln!` calls to structured `tracing` macros across extension runner (`main.rs`, `ipc_routing.rs`) and core (`process.rs`). Only the panic handler retains `eprintln!` for safety.
- **Extension Upload Dialog Animation** — Fixed Loader2 spinner jittering during upload by converting inline component function to a JSX variable, preventing React unmount/remount cycles on every progress update.
- **Extension Bundle Cache Stale Issue** — Fixed browser loading old UMD bundles after extension reinstall/update. Three fixes applied:
  - Store's `unregisterExtension` now clears `DynamicRegistry` caches and global variables.
  - Upload dialog clears extension caches before re-syncing component registry.
  - `syncComponents` detects `bundle_url`/`global_name`/`export_name` changes and clears stale module caches.
- **Loading State Improvements** — Skeleton screen patterns improved across `LoadingState` and `ResponsiveTable` components.
- **Tauri Version Mismatch** — Fixed `tauri.conf.json` showing stale version while Cargo.toml was already updated.

### Preserved (Not Changed)

- **Extension SDK Wire Protocol**: JSON parameter key `"device_id"` unchanged — avoids breaking external extensions.
- **Device Management Code**: Device register/unregister/status/config/command handlers use `device_id` semantically and correctly.
- **API URL Routes**: All existing HTTP routes (`/api/devices/:id/telemetry`, etc.) unchanged.
- **redb File Format**: Binary storage format unaffected — only variable names changed.
- **`device_type` Fields**: Retention policy fields in storage layer correctly preserved as a separate concept.

---

## [v0.6.10] - 2026-04-20

### Added

- **AI Metrics Tool** — New `ai_metric` tool enables LLM agents to create and query custom time-series metrics (anomaly scores, predictions, derived indicators). Actions: `write` (persist data point + metadata), `read` (list all metrics with latest values or query time-series for a specific metric). Metrics appear in the Data Explorer via `ai:{group}:{field}` data source IDs. Metadata persists across restarts via JSON file.
- **AI Metrics Registry** — `AiMetricsRegistry` provides shared metadata storage between `AiMetricTool` (writes) and the data sources handler (reads), with disk persistence in `data/ai_metrics_metadata.json`.
- **Dynamic Data Explorer Tabs** — Frontend Data Explorer now dynamically creates tabs for all registered data source types, including AI Metrics. Tab content auto-refreshes when new sources are discovered.
- **Unified Data Sources Collector** — `collect_ai_sources` handler collects AI metric data sources alongside device, extension, and transform sources for the unified data API.

### Changed

- **Agent Execution Mode Redesign** — Renamed Chat Mode → **Focused Mode** and React Mode → **Free Mode** with clear differentiation across all layers (backend, API, frontend, LLM tools).
  - **Focused Mode**: User binds resources (required), LLM works within defined scope using structured data tables and decision templates. Single-pass, token-efficient. Best for monitoring, alerts, data analysis.
  - **Free Mode**: LLM freely explores with all 8 tools (device, agent, rule, message, extension, transform, skill, shell), no resource binding needed. Multi-round reasoning. Best for complex automation and device control.
- **Structured Prompt for Focused Mode** — Focused Mode prompt now uses structured Markdown tables (data table + command table + decision template) instead of loose text, improving LLM reliability for command execution.
- **Scope Validation** — Focused Mode command execution validates that commands are within bound resources, rejecting out-of-scope commands with warning logs.
- **Data Collection Config UI** — Focused Mode metric resources now show configurable data collection settings (time range, include history, trend analysis, baseline comparison) in the agent editor.
- **Notification/Alert in Focused Mode** — Focused Mode can send notifications and alerts without binding, as inherent agent capabilities.
- **Focused Mode API Validation** — Create/update agent API returns 400 error if Focused Mode has no resource binding.
- **ExecutionMode Enum** — `Chat`/`React` renamed to `Focused`/`Free` with serde aliases for backward compatibility. Old values (`"chat"`, `"react"`) still accepted via deserialization.
- **Frontend Mode Cards** — Agent editor mode selection updated with new names, icons, descriptions, and "Required" badge for Focused Mode.
- **Free Mode Resource Binding Removed** — Free Mode no longer shows resource binding section. Resources cleared when switching to Free Mode.
- **LLM Tool Descriptions** — Agent tool parameter descriptions (`execution_mode`, `resources`, `enable_tool_chaining`) in both `aggregated.rs` and `simplified.rs` updated to reflect Focused/Free semantics and resource binding rules.
- **Internal Naming Unified** — `AnalysisResult` enum variants, all doc comments, tracing messages, and log strings updated from Chat/React to Focused/Free across `neomind-agent`, `neomind-storage`, and `neomind-api`.
- **Shell Tool** — New `shell` tool enables AI agents to execute system commands on the host. Features: login shell (`$SHELL -l -c`) for full user environment (PATH, aliases), cross-platform support (Unix/macOS/Windows), configurable timeout (max 600s), output truncation (10K chars), UTF-8 safe truncation, process group isolation for clean timeout kill. Parameters: `command` (required), `timeout`, `working_dir`, `description` (audit log).
- **Agent Skill System** — User-defined skill management via the `skill` tool. Actions: `search`, `list`, `get`, `create`, `update`, `delete`. Skills are YAML frontmatter + Markdown files that provide scenario-driven operation guides for the AI agent. Includes keyword matching, token budget injection, and persistence.
- **Skills Panel UI** — Frontend panel in agent settings for creating, editing, and deleting user skills with a code editor. Supports YAML frontmatter syntax highlighting.
- **Action Enum Constraints** — LLM tool definitions now include `enum` constraints on the `action` parameter for all aggregated tools, so the LLM knows exactly which actions are available (e.g., `device` supports `list|latest|history|control|write_metric`).
- **Removed Builtin Skills** — Removed 8 hardcoded builtin skills (753 lines) that duplicated tool descriptions. The skill system now focuses on user-defined multi-tool workflow skills only.
- **Enhanced Tool Descriptions** — All 6 aggregated tool descriptions (device, agent, rule, message, extension, transform) enhanced with critical workflow hints (confirm flow, list-first pattern, required fields) to compensate for removed builtin skills.
- **Login Shell for Shell Tool** — Uses `$SHELL` environment variable with `-l` flag for full user environment; falls back to `/bin/sh -c` without `-l` in minimal environments (Docker, IoT edge).
- **Adaptive Tool Timeout** — Outer tool execution timeout in `execute_with_retry_impl` now adapts to shell tool's internal timeout (`shell_timeout + 5s` buffer) instead of hardcoded 30s.
- **Tool Name Mapper** — Added `skill` and `shell` with Chinese/English aliases (命令行, 终端, bash, cli, 技能, 指南, etc.) for fuzzy tool name resolution.
- **Non-Simplified Tool Registration** — `update_tool_definitions` now registers ALL tools from the registry (not just extension tools) that aren't already in simplified definitions, fixing shell tool not being visible to the LLM.
- **Automation Simplified** — Removed complex automation modes, simplified to transform-only workflow. Unified loading states across frontend components.

### Fixed

- **Tool Result Compaction Echoing** — The old `[Called: tool(args) → result]` compaction format was being echoed verbatim by smaller LLMs instead of generating new tool calls. Replaced with natural language sentences that clearly indicate past results and instruct the model not to repeat them.
- **AI Metric Discoverability** — `ai_metric` `read_list` returned empty when metrics were written without optional `unit`/`description` fields because metadata was only registered conditionally. Now always registers metadata on write so all metrics are discoverable.
- **AI Metric Tool Description** — Improved `ai_metric` tool description with clear examples for write and read actions, making it easier for LLMs to use correctly.
- **AI Metric Metadata Persistence** — AI metrics metadata now persists to `data/ai_metrics_metadata.json` across server restarts via `AiMetricsRegistry` disk persistence.
- **Shell Timeout Parameter** — `timeout` parameter now accepts both number (`30`) and string (`"30"`) forms, fixing LLM passing string values through simplified schema.
- **Simplified Tool Description Accuracy** — Fixed `device` tool description: `get` → `latest`, added missing `write_metric` action. Fixed `message` tool: added missing `get` action.
- **Cross-Platform Shell Dependencies** — `libc` moved to Unix-only target dependency, `windows-sys` added as Windows-only dependency for proper cross-compilation.

### Added

- **Agent Execution Mode Redesign** — Renamed Chat Mode → **Focused Mode** and React Mode → **Free Mode** with clear differentiation across all layers (backend, API, frontend, LLM tools).
  - **Focused Mode**: User binds resources (required), LLM works within defined scope using structured data tables and decision templates. Single-pass, token-efficient. Best for monitoring, alerts, data analysis.
  - **Free Mode**: LLM freely explores with all 8 tools (device, agent, rule, message, extension, transform, skill, shell), no resource binding needed. Multi-round reasoning. Best for complex automation and device control.
- **Structured Prompt for Focused Mode** — Focused Mode prompt now uses structured Markdown tables (data table + command table + decision template) instead of loose text, improving LLM reliability for command execution.
- **Scope Validation** — Focused Mode command execution validates that commands are within bound resources, rejecting out-of-scope commands with warning logs.
- **Data Collection Config UI** — Focused Mode metric resources now show configurable data collection settings (time range, include history, trend analysis, baseline comparison) in the agent editor.
- **Notification/Alert in Focused Mode** — Focused Mode can send notifications and alerts without binding, as inherent agent capabilities.
- **Focused Mode API Validation** — Create/update agent API returns 400 error if Focused Mode has no resource binding.

### Changed

- **ExecutionMode Enum** — `Chat`/`React` renamed to `Focused`/`Free` with serde aliases for backward compatibility. Old values (`"chat"`, `"react"`) still accepted via deserialization.
- **Frontend Mode Cards** — Agent editor mode selection updated with new names, icons, descriptions, and "Required" badge for Focused Mode.
- **Free Mode Resource Binding Removed** — Free Mode no longer shows resource binding section. Resources cleared when switching to Free Mode.
- **LLM Tool Descriptions** — Agent tool parameter descriptions (`execution_mode`, `resources`, `enable_tool_chaining`) in both `aggregated.rs` and `simplified.rs` updated to reflect Focused/Free semantics and resource binding rules.
- **Internal Naming Unified** — `AnalysisResult` enum variants, all doc comments, tracing messages, and log strings updated from Chat/React to Focused/Free across `neomind-agent`, `neomind-storage`, and `neomind-api`.

- **Shell Tool** — New `shell` tool enables AI agents to execute system commands on the host. Features: login shell (`$SHELL -l -c`) for full user environment (PATH, aliases), cross-platform support (Unix/macOS/Windows), configurable timeout (max 600s), output truncation (10K chars), UTF-8 safe truncation, process group isolation for clean timeout kill. Parameters: `command` (required), `timeout`, `working_dir`, `description` (audit log).
- **Agent Skill System** — User-defined skill management via the `skill` tool. Actions: `search`, `list`, `get`, `create`, `update`, `delete`. Skills are YAML frontmatter + Markdown files that provide scenario-driven operation guides for the AI agent. Includes keyword matching, token budget injection, and persistence.
- **Skills Panel UI** — Frontend panel in agent settings for creating, editing, and deleting user skills with a code editor. Supports YAML frontmatter syntax highlighting.
- **Action Enum Constraints** — LLM tool definitions now include `enum` constraints on the `action` parameter for all aggregated tools, so the LLM knows exactly which actions are available (e.g., `device` supports `list|latest|history|control|write_metric`).

### Changed

- **Removed Builtin Skills** — Removed 8 hardcoded builtin skills (753 lines) that duplicated tool descriptions. The skill system now focuses on user-defined multi-tool workflow skills only.
- **Enhanced Tool Descriptions** — All 6 aggregated tool descriptions (device, agent, rule, message, extension, transform) enhanced with critical workflow hints (confirm flow, list-first pattern, required fields) to compensate for removed builtin skills.
- **Login Shell for Shell Tool** — Uses `$SHELL` environment variable with `-l` flag for full user environment; falls back to `/bin/sh -c` without `-l` in minimal environments (Docker, IoT edge).
- **Adaptive Tool Timeout** — Outer tool execution timeout in `execute_with_retry_impl` now adapts to shell tool's internal timeout (`shell_timeout + 5s` buffer) instead of hardcoded 30s.
- **Tool Name Mapper** — Added `skill` and `shell` with Chinese/English aliases (命令行, 终端, bash, cli, 技能, 指南, etc.) for fuzzy tool name resolution.
- **Non-Simplified Tool Registration** — `update_tool_definitions` now registers ALL tools from the registry (not just extension tools) that aren't already in simplified definitions, fixing shell tool not being visible to the LLM.

### Fixed

- **Shell Timeout Parameter** — `timeout` parameter now accepts both number (`30`) and string (`"30"`) forms, fixing LLM passing string values through simplified schema.
- **Simplified Tool Description Accuracy** — Fixed `device` tool description: `get` → `latest`, added missing `write_metric` action. Fixed `message` tool: added missing `get` action.
- **Cross-Platform Shell Dependencies** — `libc` moved to Unix-only target dependency, `windows-sys` added as Windows-only dependency for proper cross-compilation.

---

## [v0.6.9] - 2025-04-16

### Added

- **Transform Aggregated Tool** — New `transform` tool enables LLM agents to manage JavaScript-based data transforms through natural conversation. Actions: `list`, `get`, `create`, `update`, `delete`, `test`. Supports scope-based targeting (global, device type, specific device), extension invocation via `extensions.invoke()`, and custom output prefixes. Full multilingual support (English/Chinese).
- **TransformStore Trait Abstraction** — `TransformStore` trait in `neomind-agent` with async CRUD methods using `serde_json::Value` for cross-crate data transfer, implemented for `SharedAutomationStore` in `neomind-api`. Avoids circular dependency between crates.
- **Virtual Metrics in Device Tool** — `device(action="list")` (detailed mode) now includes `virtual_metrics` field showing metrics from Transform/extension writes not in the device template. `device(action="latest")` appends virtual metrics with latest values into the metrics array, so the LLM can see and query all available metrics.
- **Device Write Metric Action** — New `device(action="write_metric")` action allows the AI agent to write values to device metrics. Accepts `device_id`, `metric`, `value` (string/number/boolean/null), and optional `timestamp`. Enables calibration values, status flags, computed results, and any AI-generated data to be persisted on devices.
- **Dynamic Context Compaction** — Context compaction parameters (`keep_recent`, `history_share`, `message_length`) now adapt to model capacity (>16k/8k-16k/<8k). Large models get 95% effective context allocation.
- **LLM Default Context Length** — Default max context token increased from 4096/8192 to 128000 across all backends (Ollama, llama.cpp, mock), matching modern model capabilities.
- **GLM & MiniMax Model Detection** — Added context length detection for GLM (128k) and MiniMax/abab (512k) models.

### Changed

- **Keyword Planner** — Rule intent planner now distinguishes transform-related queries from rule queries, routing to the correct tool (transform vs rule) based on message keywords (convert, transform, data processing, 数据转换, 数据解析, etc.).
- **Unified Alert/Message Tools** — Alert tool merged into message tool with consistent descriptions and examples.
- **Anti-Hallucination Tool Formatting** — Tool result summaries now use structured markers (`**[ToolResult:agent]** preview...`) instead of predictable "✓ tool executed successfully" patterns, making it harder for the LLM to memorize and hallucinate responses in long conversations.

### Fixed

- **Tool Result Cache Invalidation** — Cache not invalidated on write actions (create/update/delete/control) across all tools, causing stale data on subsequent reads. Now properly invalidated after all mutations.
- **`_raw` Metric Filtering** — `_raw` and `*_raw` metrics (containing large base64 images, full MQTT payloads) now replaced with `[raw payload, {size}]` in tool output, preventing token waste in LLM context. Virtual metrics discovery also skips these noise fields.
- **Duplicate Round Content** — Last tool-call round's content was displayed twice: once in the tool round block and once as the final message. Fixed in both backend (no longer storing `final_response_content` in `round_contents_map`) and frontend (no longer saving last round content on stream end).
- **Message List Detection** — `message(list)` output was misidentified as "Conversation Log". Added message-object detection (title/level/read fields) for correct formatting.
- **User Message Preservation** — User messages now always preserved in context window (User priority >= System), preventing critical context loss during compaction.

---

## [v0.6.8] - 2025-04-15

### Added

- **Per-Round Thinking Persistence** — Backend now tracks and stores thinking content per tool-call round (`round_thinking` field on `AgentMessage`), enabling grouped rendering in the frontend with visual round labels and color-coded badges.
- **Thinking Deduplication** — Frontend detects and hides thinking content that duplicates the final response (Phase 2 LLM echo), avoiding redundant display.
- **Streaming Loading Indicator** — Consistent loading dots shown during streaming when content hasn't arrived yet, replacing the previous empty-gap behavior after tool calls or thinking blocks.

### Changed

- **LLM Pipeline Optimization** — Removed deprecated `is_likely_thinking` filter in Ollama paths (Ollama already separates content/thinking correctly); removed keyword-based thinking control overrides — thinking now respects user/instance `thinking_enabled` setting directly (`Instance setting → LlmInterface → Ollama backend`).
- **Unified LLM Defaults** — Standardized parameters across configs: temperature 0.3, top_p 0.7, top_k 40, repeat_penalty 1.05 for better tool-calling determinism.
- **Prompt Cleanup** — Removed Quick Reference table and tool description double-injection from system prompts (~284 lines of deprecated constants removed from `builder.rs`); tool definitions now handled entirely by `PromptBuilder`.
- **Unified Chat Text Sizing** — All chat message block font sizes unified to 13px (thinking content, tool call content, markdown body, round content), with labels at 11px. Previously ranged from 10px–14px across different blocks.
- **Softer Block Styling** — Thinking and tool-call blocks now use borderless rounded backgrounds (`bg-muted/30`) instead of hard borders, for a cleaner visual appearance.
- **Tool Call Block Spacing** — Tool call block uses `mb-4` bottom margin to create clear separation from the final response content below.

### Fixed

- **Multi-Round Thinking Display** — Thinking content now accumulates across all tool-call rounds instead of resetting on each round transition, so all rounds' thinking is visible during streaming.
- **Duplicate Loading Indicators** — Removed legacy standalone loading dots that conflicted with the new inline loading, preventing double indicators on empty streaming messages.
- **Rule Builder Extension Support** — Fixed validation in rule creation that blocked "Next" when selecting an extension as data source (only checked `device_id`, ignored `extension_id`). Fixed trigger building for extension conditions (was always empty `device_id`). Fixed `RuleAction::Set` on backend not routing to extension executor — Set actions targeting extensions now correctly execute via `ExtensionActionExecutor`.
- **Model Selector Overflow** — Added `max-h-[50vh] overflow-y-auto` to LLM model dropdown to prevent long model lists from overflowing the viewport.
- **Embedded Tool Call JSON in Display** — Small models (e.g. 4B) often output tool call JSON (`[{"name":"device",...}]`) as plain text mixed with markdown code blocks. Three-layer fix:
  - **Backend hold-back**: Streaming buffer now also detects `{"`, `{"name"`, and ```json``` patterns — not just `[` — to prevent partial JSON fragments from being yielded to the frontend.
  - **Backend storage cleaning**: `remove_tool_calls_from_response` applied at all 4 message storage points (main tool path, multimodal path, no-tool paths) and enhanced with ```json code block regex cleaning. `content_before_tools` is also cleaned before storing as round content.
  - **Frontend display cleaning**: `cleanToolCallJson()` applied to both `round_contents` and message content during rendering, covering streaming and persisted messages.

### Changed

- **Dead Chinese Prompt Code Removed** — Removed 481 lines of unused Chinese prompt constants (`*_ZH`) and associated methods from `builder.rs`. The `LANGUAGE_POLICY` header already instructs models to respond in the user's language, making separate Chinese prompts unnecessary. Only `CONVERSATION_CONTEXT_ZH` retained (still used by agent executor memory system).

---

## [v0.6.7] - 2025-04-14

### Added

- **Ollama Capabilities-Based Vision Detection** — Vision detection now prioritizes the Ollama API `capabilities` array (authoritative source) over `model_info` heuristic, with fallback for older Ollama versions.
- **qwen3.5 Multimodal Support** — Full qwen3.5 series (including `qwen3.5:4b` local models) now correctly detected as multimodal across all detection paths.
- **Agent Thinking Panel Collapsible** — Agent thinking panel now supports collapse/expand with a preview line, reducing visual clutter during execution monitoring.
- **Tauri Keyboard Fix** — Prevent Backspace/Delete from triggering browser back navigation in Tauri WebView.

### Changed

- **Agent Card Layout** — Simplified footer layout; executing status shown inline with spinner instead of separate thinking block.
- **Agent Detail Panel** — Executions are preloaded on agent selection instead of waiting for history tab; auto-reload on execution completion.
- **Unified Vision Detection** — All backend vision detection now uses `neomind-core`'s `detect_vision_capability()` for consistency.
- **Capability Upgrade Logic** — Backend capability detection only upgrades (false→true), never downgrades API-detected values that are already persisted.

### Fixed

- **Dashboard LineChart Stale Data** — Removed React.memo from LineChart component that prevented data updates.
- **DevicesPage Performance** — Grouped selectors with `shallow` equality to reduce unnecessary re-renders.
- **Telemetry Query Concurrency** — Added semaphore to limit concurrent telemetry queries to 16, preventing resource exhaustion.
- **Storage Performance** — Single DB query for device state instead of double lookup; paginated scan avoids loading all results; range query replaces full table scan.
- **UTF-8 Key Safety** — Safe `increment_prefix` for UTF-8 keys in storage, with semaphore error logging.

---

## [v0.6.6] - 2025-04-14

### Added

- **Token Usage Reporting & Context Summarization** — Agent streaming now reports token usage per turn. Sessions auto-summarize when context exceeds model limits, preserving conversation continuity across long sessions.
- **Context Summarization API** — New `POST /api/sessions/:id/summarize` endpoint for manual context compression.

### Changed

- **Agent Toolkit Consolidation** — Merged and simplified tool definitions, removed unused system tools (DSL, MDL, rule-gen) for cleaner agent context and faster tool resolution (~3400 lines removed).
- **Streaming Refactor** — Agent streaming handler restructured for better error recovery and token tracking.

### Fixed

- **Memory Compression Safety** — Compression now preserves high-importance entries instead of sending all entries to LLM. Only entries exceeding category limits are compressed, and the top half is always kept intact.
- **Over-Aggressive Merge Protection** — New safety threshold blocks compression when LLM returns fewer than 20% of the entries it was given, preventing catastrophic memory loss from small models over-merging.
- **Extract/Compress Decoupling** — `POST /api/memory/extract` no longer auto-triggers compression on all categories. Compression runs only via the scheduler or manual `POST /api/memory/compress` trigger.
- **Default Context Length** — Use 8192 as default `max_context` instead of 0, preventing context overflow on backends that don't report model limits.
- **Ollama Model Context Detection** — Correct context size detection for ministral and other models that report context length differently in the Ollama API.
- **Tauri Updater CI** — Fixed artifact paths and auto-generation of `latest-update.json` in GitHub Actions workflow.

---

## [v0.6.5] - 2025-04-13

### Added

- **Token-Based Context Management** — Conversation history managed using token counting instead of message count, with automatic context overflow retry for resilience across LLM backends.
- **Dashboard Grid Rewrite** — Ref-based `react-grid-layout` integration eliminates feedback loops between layout state and re-renders, fixing jitter and positioning bugs.
- **Config Data Refresh** — Component data updates immediately when editing data binding in config dialog, with `configVersion` tracking for live re-renders.
- **Chart Responsive Resize** — Chart components (LineChart, BarChart, PieChart, AreaChart) properly fill their container via flex-based layout.
- **New Component Default Size** — Dashboard components appear at correct default sizes instead of 1×1 minimum.
- **Aggregated Tool Enhancements** — Added `latest_execution` and `send_message` tool actions for agent execution monitoring and control.
- **Agent Execution Timeline** — Refactored timeline with tool thinking event support and improved event rendering.
- **React/Chat Dual-Path Execution** — Agents support both React reasoning loop and direct chat execution paths with background API.
- **Concise React Prompts** — Optimized agent React prompts and UTF-8 truncation safety.
- **Execution Detail Layout** — Improved execution detail dialog layout.

### Fixed

- **Streaming Tool Calls** — Fixed tool call streaming event handling in chat interface.
- **Sidebar Scroll** — Fixed sidebar scroll behavior and chat layout issues.
- **Scheduler Panic** — Fixed agent scheduler panic on concurrent access.
- **Thinking Model Compatibility** — Memory extraction and compression LLM calls now disable thinking (`thinking_enabled: Some(false)`), preventing token waste on reasoning models (qwen3.x, deepseek-r1).
- **Memory Config Alignment** — Backend `ExtractionConfig` now matches frontend Config UI fields.
- **Memory Extraction Returns Zero** — Fixed extraction returning 0 entries when using thinking-capable models.
- **llama.cpp Multimodal Detection** — Auto-detect vision, tool calling, and context size from `/props` endpoint.

