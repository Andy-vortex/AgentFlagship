# Parity ledger: TypeScript kernel → Rust kernel

> **Migration baseline:** The TypeScript side is frozen at commit `5cd67ea` (the TypeScript kernel `packages/kernel` was removed in D1, so the TypeScript column no longer changes). This ledger still appends intentional or fixed Rust behavioural differences relative to that baseline.

Every behaviour of the former TypeScript kernel (`packages/kernel`) that a user of the desktop app depended on, and whether the Rust kernel (`crates/kernel`) has it. Built before the D1 switch by walking the TypeScript sources—not from memory—to decide what switching the desktop app to the Rust kernel could lose; the switch was completed in D1. Covers every route of `server.ts` and `consent-routes.ts` (the 85 operations of `openapi.yaml`), every WebSocket event and client message (`ws/*.schema.json`), every argument and environment variable (`index.ts`, `process.md`), every chat directive (`ops-directives.ts`, `planning-intent.ts`), every MCP tool (`mcp-server.ts`, `mcp-tools.json`), every background job, every file the kernel writes, and the orchestrator behaviours behind them.

Status: `same` (a test or a named line-by-line comparison shows it), `differs: …` (a deliberate difference, also listed in open-questions.md "Rust kernel behaviour (differences from the frozen TypeScript baseline 5cd67ea)", or a recorded TypeScript defect that the Rust kernel does not copy), `missing` (the Rust kernel does not do it).
Test: a conformance file (`packages/kernel-conformance/test/…`, run against the Rust kernel; before D1 also against the TypeScript kernel), a Rust test (`crates/kernel/…`), or `none`.

## Counts

| | same | differs | missing | total |
|---|---|---|---|---|
| start of round R5b (daa44a4) | 131 | 42 | 28 | 201 |
| end of round R5b | 146 | 45 | 10 | 201 |
| process containment batch, contract first (D45–D49 added, not implemented yet) | 146 | 45 | 15 | 206 |
| small world W9 review (R51 same → differs) | 145 | 46 | 15 | 206 |
| stage 6 GZ parity close-out (gaps, containment, RF1, SP1, S4; D50 added) | 158 | 49 | 0 | 207 |
| PF1 (D33 checked; R8 amended; P20, P21, D51 added) | 158 | 52 | 0 | 210 |
| D2 doc close-out (P15 same → differs; D52 added) | 157 | 54 | 0 | 211 |
| later changes, counted 2026-12-26 (same → differs: R31, R35, R38, R39, D1, D20, D28, D39, B5) | 148 | 63 | 0 | 211 |

Rows of a batch that is under way are counted `missing` until the Rust kernel does them; their
Rust column names the target status the batch aims for.


## 1. HTTP routes (85 operations)

Test names: `access`, `lifecycle`, `sessions`, `settings`, `uploads`, `workbench`, `workspace`, `consent`, `consent-runs`, `dev-ui`, `flow-answers`, `flow-api-worker`, `flow-approval`, `flow-checkpoint`, `flow-containment`, `flow-containment-posix`, `flow-containment-windows`, `flow-delivery`, `flow-insights`, `flow-leftovers`, `flow-plan`, `flow-review-integrity`, `flow-rework`, `flow-run`, `flow-team`, `flow-usage`, `flow-workers`, `flow-recovery`, `flow-drills`, `flow-long-prompt`, `flow-unfinished`, `flow-outcomes`, `flow-quality`, `flow-scheduling`, `parity`, `legacy-db`, `mcp-stdio`, `stdin-exit`, `shutdown-idle-connection` are the
conformance files of that name. Later files (`flow-abort`, `flow-pause`, `route-edges`, and for what only the
Rust kernel has `approval-shown`, `local-*`, `org*`, `schedule*` and `world-*`) are named in a row only where it
needs them. Every operation is called by at least one of them; its answer is
checked against `openapi.yaml`. General rules (access guard, bearer token, CORS, JSON errors) are
section 7.

| # | operation | TypeScript | Rust | test |
|---|---|---|---|---|
| R1 | `GET /api/health` | server.ts:347 | same | access, stdin-exit |
| R2 | `GET /api/logs/recent` | server.ts:351 | differs: the lines are the Rust log's JSON lines (log format differs, section 6) | settings |
| R3 | `GET /api/bootstrap` | server.ts:357 | same | sessions, flow-*, parity |
| R4 | `GET /api/agents` | server.ts:404 | same | settings, flow-usage |
| R5 | `POST /api/agents/scan` | server.ts:410 | same | settings |
| R6 | `POST /api/agents/quota/refresh` | server.ts:425 | same | settings, flow-usage |
| R7 | `GET /api/cli-store` | server.ts:433 | same | settings |
| R8 | `POST /api/cli-store/{id}/install` | server.ts:437 | differs: output read from pipes, not a terminal; `winget install …` is classified as manual-install-only (`manual_install_reason`, `crates/kernel/src/cli.rs:339`) because winget may raise a UAC prompt or ask to accept source and package agreements and cannot guarantee unattended completion (TS treats it as in-app install) | settings, `install.rs` tests, `cli.rs` tests |
| R9 | `GET /api/workbench` | server.ts:468 | same | workspace |
| R10 | `PATCH /api/workbench` | server.ts:472 | same | workspace |
| R11 | `GET /api/sessions/{id}/draft` | server.ts:478 | same | sessions |
| R12 | `PUT /api/sessions/{id}/draft` | server.ts:484 | differs: malformed draft is 400 `INVALID_DRAFT` (TS: 409, item 2) | sessions |
| R13 | `GET /api/sessions` | server.ts:490 | same | sessions |
| R14 | `POST /api/sessions` | server.ts:494 | differs: default session title is truncated to 100 code points with control characters stripped (TS does not truncate) | sessions, lifecycle, `repo/session_title.rs` tests |
| R15 | `GET /api/sessions/{id}/timeline` | server.ts:507 | same | sessions, flow-run |
| R16 | `GET /api/sessions/{id}/original-instruction` | server.ts:519 | same | sessions |
| R17 | `GET /api/sessions/{id}` | server.ts:526 | same | sessions |
| R18 | `PATCH /api/sessions/{id}` | server.ts:535 | same | sessions |
| R19 | `DELETE /api/sessions/{id}` | server.ts:560 | same | sessions |
| R20 | `POST /api/sessions/{id}/messages` | server.ts:583 | same | sessions, flow-plan, parity |
| R21 | `POST /api/sessions/{id}/compact` | server.ts:600 | same | sessions, parity |
| R22 | `GET /api/sessions/{id}/history/search` | server.ts:609 | same | sessions, `history.rs` tests |
| R23 | `GET /api/messages/{id}/detail` | server.ts:629 | same | sessions |
| R24 | `GET /api/sessions/{id}/context-packs` | server.ts:640 | differs: fractional `limit` rounded down (TS: SQLite error) | sessions |
| R25 | `POST /api/sessions/{id}/uploads` | server.ts:651 | same (limits, names, types, storage) | sessions, `uploads.rs` tests |
| R26 | `GET /api/uploads/{sessionId}/{filename}` | server.ts:688 | same | sessions |
| R27 | `GET /api/sessions/{id}/recoveries` | server.ts:711 | same | flow-recovery, flow-run, flow-review-integrity |
| R28 | `GET /api/sessions/{id}/project-insights` | server.ts:723 | differs: `tally` treats a stored `null` `input`/`output` as missing and skips pricing (TS prices it as 0) | sessions, flow-insights, `insights.rs` tests |
| R29 | `GET /api/deliveries/pending` | server.ts:730 | same | sessions, flow-run |
| R30 | `POST /api/sessions/{id}/deliveries/{runId}/check` | server.ts:737 | same | flow-run, workspace |
| R31 | `POST /api/sessions/{id}/recoveries/{runId}` | server.ts:745 | differs: `resume` and `reassign` must carry `shown`, the digest of what the user saw; without it 409 `SHOWN_MISSING`, and 409 `SHOWN_CHANGED` when that has changed (README.md "What the user agreed to"). TS has no such field | flow-recovery, flow-review-integrity |
| R32 | `GET /api/sessions/{id}/plan/{planId}/teams` | server.ts:755 | same | flow-run, workspace |
| R33 | `POST /api/sessions/{id}/plan/{planId}/teams` | server.ts:760 | same | flow-run, workspace |
| R34 | `GET /api/sessions/{id}/plan/{planId}/dispatch-preview` | server.ts:769 | same | flow-run, workspace |
| R35 | `POST /api/sessions/{id}/plan/approve` | server.ts:778 | differs: must carry `shown`, as in R31 | approval-shown, flow-run, flow-workers, flow-recovery |
| R36 | `POST /api/sessions/{id}/plan/revise` | server.ts:793 | same (prompt blocks as in section 4) | flow-plan |
| R37 | `POST /api/sessions/{id}/plan/cancel` | server.ts:808 | differs: with active threads the session status is left as is (TS recomputes completion) | flow-plan |
| R38 | `POST /api/sessions/{id}/stop-all` | server.ts:823 | differs: 409 `ALREADY_MERGED` when a result had landed already; `stopping: true` when active work was stopped while the database is busy; a click that stops nothing and is late for nothing writes no conversation message, while resetting a stale `PLANNING`/`EXECUTING` `planStatus` (checked under the SQLite write lock against both DB and live in-memory state, emitting `SESSION_UPDATED` only when changed) back to `IDLE`; a background start overtaken before run registration writes one persisted `SYSTEM_EVENT` (open question 33) | sessions, flow-workers, flow-abort |
| R39 | `POST /api/threads/{id}/intervene` | server.ts:829 | differs: `abort` ends that task only and answers 409 `ALREADY_MERGED` / `TASK_NOT_STOPPABLE` when it can no longer take effect (open question 33) | flow-workers, flow-abort |
| R40 | `GET /api/sessions/{id}/enabled-skills` | server.ts:848 | same | sessions |
| R41 | `GET /api/sessions/{id}/plugins` | server.ts:854 | same | flow-plan, workspace |
| R42 | `PATCH /api/sessions/{id}/plugins` | server.ts:860 | same | flow-plan |
| R43 | `GET /api/skills` | server.ts:866 | differs: name sort approximates `localeCompare` for non-ASCII | settings, `skills/tests.rs` |
| R44 | `POST /api/skills` | server.ts:870 | differs: a non-string `name` is 400 (TS: 500) | settings |
| R45 | `POST /api/skills/import` | server.ts:881 | same | settings |
| R46 | `DELETE /api/skills/{id}` | server.ts:892 | same | settings |
| R47 | `GET /api/providers` | server.ts:907 | same | settings |
| R48 | `POST /api/providers` | server.ts:914 | differs: unknown `type` is 400 (TS item 5) | settings |
| R49 | `DELETE /api/providers/{id}` | server.ts:941 | same | settings |
| R50 | `POST /api/providers/test` | server.ts:960 | differs: address rule on every request, no redirects (`net.rs`); a stored key that cannot be opened answers `API_KEY_REQUIRED` (TS treats it as no key) | settings, `net.rs` tests, `providers/mod.rs` tests |
| R51 | `POST /api/custom-agents` | server.ts:972 | differs: a new member with a caller-chosen `id` outside `[A-Za-z0-9._:@-]{1,128}` is 400 `INVALID_CUSTOM_AGENT` (the small world addresses members by that rule), and so is one that differs from another member's in case alone (the interface never sends an id, and members stored earlier can still be updated). TS takes any id | settings, `repo/providers.rs` tests |
| R52 | `DELETE /api/custom-agents/{id}` | server.ts:995 | same | settings |
| R53 | `GET /api/routing-policy` | server.ts:1017 | same | settings |
| R54 | `PUT /api/routing-policy` | server.ts:1024 | differs: wrongly typed fields read leniently (TS item 18: 500) | settings |
| R55 | `POST /api/routing-policy/simulate` | server.ts:1046 | same | settings, flow-usage |
| R56 | `GET /api/routing-policy/dispatch-logs` | server.ts:1078 | same | settings, flow-usage |
| R57 | `DELETE /api/routing-policy/dispatch-logs` | server.ts:1087 | same | settings |
| R58 | `GET /api/telemetry/token-efficiency` | server.ts:1093 | same | settings, flow-usage, legacy-db |
| R59 | `GET /api/office3d/diy-config` | server.ts:1098 | same | settings |
| R60 | `PUT /api/office3d/diy-config` | server.ts:1102 | same | settings |
| R61 | `GET /api/local-relays` | server.ts:1115 | same | settings |
| R62 | `POST /api/local-relays/scan` | server.ts:1124 | differs: model lists asked only from this machine | settings, consent |
| R63 | `POST /api/local-relays/import` | server.ts:1143 | same | settings |
| R64 | `PUT /api/local-relays/cli-override` | server.ts:1211 | same | settings |
| R65 | `GET /api/workspace/tree` | server.ts:1278 | same | workspace |
| R66 | `GET /api/repo/status` | server.ts:1317 | same | workspace |
| R67 | `POST /api/repo/index` | server.ts:1325 | differs: `.gitignore` honoured, build off the request threads, truncation logged | workspace, `code_index` tests |
| R68 | `GET /api/repo/map` | server.ts:1342 | same | workspace |
| R69 | `GET /api/repo/symbols/search` | server.ts:1360 | same | workspace |
| R70 | `GET /api/repo/symbol/body` | server.ts:1383 | differs: read through the real path, swapped link refused | workspace |
| R71 | `GET /api/repo/references` | server.ts:1414 | same | workspace |
| R72 | `GET /api/repo/blueprint` | server.ts:1433 | same | workspace |
| R73 | `POST /api/repo/context-pack` | server.ts:1446 | differs: non-numeric `maxChars` uses the default (TS item 24) | workspace |
| R74 | `GET /api/workspace/file` | server.ts:1476 | differs: final link not followed, preview reads 40 KiB | workspace, `workspace_files_tests.rs` |
| R75 | `GET /api/workspace/asset` | server.ts:1534 | differs: as R74 | workspace |
| R76 | `GET /api/memories` | server.ts:1592 | same | settings, lifecycle |
| R77 | `POST /api/memories` | server.ts:1600 | same | settings, lifecycle |
| R78 | `PATCH /api/memories/{id}` | server.ts:1617 | same | settings |
| R79 | `DELETE /api/memories/{id}` | server.ts:1642 | same | settings |
| R80 | `GET /api/external-sources` | consent-routes.ts | same | consent, lifecycle |
| R81 | `PUT /api/external-sources/{id}` | consent-routes.ts | same | consent, lifecycle |
| R82 | `GET /api/workspace-commands` | consent-routes.ts | same | consent, flow-run |
| R83 | `POST /api/workspace-commands/{id}/decision` | consent-routes.ts | same | consent, flow-run |
| R84 | `DELETE /api/workspace-commands/{id}` | consent-routes.ts | same | consent, flow-run |
| R85 | `GET *` (static UI) | server.ts:1660 | same (CSP, cache rules) | lifecycle |

## 2. WebSocket

| # | item | TypeScript | Rust | test |
|---|---|---|---|---|
| W1 | upgrade, sub-protocol, token, origin | server.ts | same | access, lifecycle |
| W2 | `SUBSCRIBE_SESSION` and `SESSION_RESUMED` | server.ts | same | lifecycle |
| W3 | `PTY_INPUT` | server.ts | same | flow-workers |
| W4 | `PTY_RESIZE` | server.ts | same | flow-workers |
| W5 | `PTY_DATA` / `MESSAGE_STREAM_DELTA` only to the subscribed session | server.ts broadcast | same | lifecycle |
| W6 | `AGENTS_UPDATED` | scanner, orchestrator | same | settings, flow-plan |
| W7 | `BATCH_REVIEW_UPDATED` | ops-scheduling.ts | same | flow-run |
| W8 | `CLI_INSTALL_PROGRESS` | cli-installer.ts | same | settings |
| W9 | `ERROR` | orchestrator | same | flow-plan |
| W10 | `MEMORY_ADDED` | server.ts | same (the orchestrator's `distillProjectMemory` that also sends it has no caller in TS) | settings |
| W11 | `MESSAGE_ADDED` | orchestrator, server.ts | same | sessions, flow-run |
| W12 | `MESSAGE_STREAM_DELTA` | ops-directives.ts (plan preview and direct answer) | differs: an API supervisor's direct answer is one delta (D3) | flow-run, parity |
| W13 | `MESSAGE_UPDATED` | orchestrator | same | flow-plan, flow-run |
| W14 | `PROVIDERS_UPDATED` | server.ts | same | settings |
| W15 | `ROUTING_POLICY_UPDATED` | server.ts | same | settings |
| W16 | `SESSION_UPDATED` | orchestrator, server.ts | same | sessions, flow-run |
| W17 | `SKILLS_UPDATED` | server.ts | same | settings |
| W18 | `THREAD_HANDOFF` | ops-workers.ts | same | flow-run |
| W19 | `THREAD_UPDATED` | ops-workers.ts, ops-lifecycle.ts | same (also carries `exitConfirmation` while unconfirmed/abandoned, D45) | flow-run, flow-workers, flow-recovery, flow-usage, flow-containment |

## 3. Arguments, environment, start-up and shutdown

| # | item | TypeScript | Rust | test |
|---|---|---|---|---|
| P1 | `--ready-file` | ready-file.ts | same | every kernel test |
| P2 | Node IPC ready message and `disconnect` | index.ts | differs: none; `--exit-when-stdin-closes` instead | stdin-exit |
| P3 | `--dev-ui` | index.ts | same | dev-ui |
| P4 | `--mcp-stdio` | index.ts | same (tools: section 5) | mcp-stdio, `tests/mcp_stdio.rs` |
| P5 | `--mcp-stdio` ends on end of stdin | SDK | differs: waits up to 30 s for calls in flight | `tests/mcp_stdio.rs` |
| P6 | `--mcp-stdio` ends when its parent dies | SDK (stdin closes) | same (end of stdin) | none |
| P7 | `PORT` | index.ts | same | every kernel test |
| P8 | `HOST`, `AGENT_OFFICE_HOST` | index.ts, server.ts | same | lifecycle |
| P9 | `AGENT_OFFICE_WORKSPACE`, `INIT_CWD` | index.ts | same | every kernel test |
| P10 | `AGENT_OFFICE_UI_DIST` | index.ts | same | lifecycle |
| P11 | `HOME`/`USERPROFILE`, `PATH`, `APPDATA`, `SYSTEMROOT` | scanner | differs: on Windows, CLI discovery searches `PATH` folders (empty entries ignored, never the current directory) and `%APPDATA%\npm` instead of running `where` (hardening), and child env patches replace Windows variable names case-insensitively (TS can leave both `Path` and `PATH`) | settings, `cli.rs` tests, `process/` tests |
| P12 | `ANTHROPIC_MODEL`, `OPENAI_MODEL`, `ANTIGRAVITY_MODEL`, `GROK_MODEL`, `KIMI_MODEL` | model-quota-tracker.ts | same | `cli_configs.rs` tests |
| P13 | `AF_UNIT_PRICES` (cost snapshot of a call record; stripped from the worker environment, as in the baseline) | accounting.ts | same | flow-usage, `accounting.rs` tests |
| P14 | `AF_SHADOW_DIFF` (split diff blocks of the review) | coverage.ts | same | flow-review-integrity, `coverage.rs` tests |
| P15 | `SIGINT`/`SIGTERM` shutdown, runs aborted, 2 s grace | index.ts, ops-lifecycle.ts | differs: HTTP shutdown grace is 3 s (TS baseline: 2 s; `HTTP_SHUTDOWN_DEADLINE`, `crates/kernel/src/shutdown.rs:45`), bounded by the 8 s total shutdown budget (`TOTAL_SHUTDOWN_BUDGET`, `crates/kernel/src/shutdown.rs:23`) | lifecycle, shutdown-idle-connection |
| P16 | start: CLI scan, quota refresh, default session, run recovery, stale work tree prune, run reconcile | server.ts:242–292 | same, but for the prune (B3) | lifecycle, flow-recovery |
| P17 | start: database snapshot before the workbench upgrade (`history.db.pre-1.7.0.bak`) | workbench-backup.ts | differs: a checked copy before every schema upgrade (`schema-v<N>.bak`); legacy plaintext provider keys in these backups are sealed at start once the database's own keys are (`repo/providers.rs` `seal_backups`); `history.db.pre-1.7.0.bak` is never touched and may hold plaintext keys | `db.rs` tests |
| P18 | start: supervisor MCP config `mcp/supervisor-mcp.json` | mcp-server.ts:635 | differs: `command` is the Rust kernel binary; written at every start | none |
| P19 | fatal exit on an uncaught fault | fatal-exit.ts | same (panic policy) | `tests/fatal_exit.rs` |
| P20 | shutdown: wait for in-flight delivery read-back | ops-lifecycle.ts | differs: waits on tracked worker lifecycles (including read-back) for at most `SHUTDOWN_LIFECYCLE_WAIT` = 2 s per step, further bounded by `ShutdownBudget` (`crates/kernel/src/shutdown.rs:39`, `orchestrator/control.rs` `shut_down_with_budget`, followed by `settle_with_budget` up to `SETTLE_WAIT` = 2 s); TS waits up to 10 s for in-flight finishers (`ops-lifecycle.ts` `settleWithin(inFlight, 10_000)`) after a 2 s worker-exit wait | `control.rs` tests |
| P21 | shutdown: abandon terminal exit confirmations | pty-manager.ts | differs: `PtyManager::abandon_all` (`crates/kernel/src/pty.rs:1047`) abandons exit confirmation for every terminal (one last forced kill each) and returns the count still not released; TS's process pool abandons only processes still in confirmation and returns the abandoned count | `pty_tests.rs` |

## 4. Chat directives and orchestration

| # | item | TypeScript | Rust | test |
|---|---|---|---|---|
| D1 | plan approval phrase ("确认方案" etc.) approves the one pending card | ops-directives.ts:172 | differs: the message must carry `shown`, as in R31; without it nothing is approved and an `ERROR` event points to the card. For a local folder project (Rust only) the phrase is answered with a system message that points to the card | local-approval |
| D2 | `/plan` and plan-only phrases wait for approval | planning-intent.ts | same | flow-plan |
| D3 | light chat answered directly by the supervisor (CLI or API), streamed into an `EXECUTION_FEEDBACK` message, session `COMPLETED` | ops-directives.ts:326 | differs: an API supervisor's answer arrives whole as one delta (TS streams it) | parity, flow-answers |
| D4 | status question answered directly, with the deterministic task report as fallback | ops-directives.ts:401, session-memory.ts | same | parity, `memory::tests` (report against the TS fixture) |
| D5 | direct answer checked by the delivery verifier; falls back to planning when it should have produced a file | ops-directives.ts:418 | differs: answer-only check ported line by line; files named in the answer are resolved by their real path, so a link out of the workspace does not count (hardening) | `delivery_check_tests.rs` (TS fixture) |
| D6 | `@member` direct dispatch (skips planning, task `direct`, no auto publish) | ops-directives.ts:239 | same; a CLI that crashes is not run again and its work tree stays, without a checkpoint to resume | parity, flow-usage, flow-quality |
| D7 | `/compact` and `/压缩记忆` | ops-directives.ts:188 | same | parity |
| D8 | `/skill:<name>` and `skillName` | ops-directives.ts:113, server.ts:592 | same | parity, sessions |
| D9 | `thinkingMode` | ops-directives.ts | same | `complexity.rs` tests |
| D10 | `disablePrerequisites` (no prerequisite skills) | ops-directives.ts | same (line-by-line: chat.rs against ops-directives.ts:489) | flow-plan |
| D11 | attachments named in a message | ops-directives.ts | differs: order of `attachmentIds` (TS: database order) | sessions |
| D12 | planning prompt: skill section and prerequisite skills | ops-planning.ts | same (line-by-line: planner.rs `planning_prompt`/`template_draft` against ops-planning.ts `buildPlanDraft`) | parity (skill name on the card) |
| D13 | planning prompt: session memory block (long-term memories, checkpoint, recall, cross-session recall, task ledger, recent turns) | ops-context.ts:266, session-memory.ts | same | `memory::tests` (TS fixture), parity |
| D14 | planning prompt: project blueprint and repo map | ops-planning.ts | same | `planner_tests.rs`, workspace |
| D15 | background rolling summary refresh after each message | ops-directives.ts:80, ops-memory.ts | same (line-by-line: routes.rs `send_message` against ops-directives.ts:78) | `memory::tests::compaction_matches` |
| D16 | local template plan for a light message | ops-planning.ts | same | flow-plan |
| D17 | supervisor CLI planner (Claude, tool-free) with its budget, repair and preview | ops-planning.ts | same | flow-plan, `budget.rs`, `claude_stream.rs` tests |
| D18 | API planner (provider call) | ops-planning.ts | differs: whole answer, retries, length check | `api_model_tests.rs` |
| D19 | plan revise / cancel | ops-approval.ts | same (R37) | flow-plan |
| D20 | approve, run record, dispatch | ops-approval.ts | differs: the approval fixes for each task who may do it with which model (`orchestrator/lineup.rs`); a later start takes only members and models of that list | approval-shown, flow-run |
| D21 | scheduling, slots, dependencies, same-provider exclusion | ops-scheduling.ts | same | flow-run, flow-usage, `dispatch.rs`, `managed.rs` |
| D22 | worker run in its work tree, time limit, receipt, rework | ops-workers.ts, ops-lifecycle.ts | same | flow-run, flow-workers |
| D23 | worker prompt: blueprint, repo map, context pack, skills, session memory, attachment text | ops-prompts.ts, ops-workers.ts | differs: same blocks in the same order and the same delivery hint and compact blueprint (unit tests against the TS strings); the context pack and repo map come from the Rust index, whose ranking is not compared line by line | parity (delivery hint), worker_prompt unit tests |
| D24 | read-back blobs of a worker's files | readback.ts | same | flow-delivery, `readback.rs` tests, `git_run_tests.rs` |
| D25 | answer cleaning: Claude stream-json, Codex, noise filter | cli-output-cleaner.ts | same | `cleaner.rs` tests |
| D26 | answer cleaning: OpenCode, Aider, generic stream-json; live terminal parsing | cli-output-cleaner.ts | differs: structured CLIs render parsed terminal text to `PTY_DATA` while the thread log keeps raw output; OpenCode growing text replaces instead of duplicating paragraphs (TS defect not copied); Aider workers use the Aider extractor instead of the generic line filter (TS defect not copied); `MESSAGE_STREAM_DELTA` is not pushed for managed worker runs, as in the baseline | flow-answers, `parse/` tests, `live.rs` tests |
| D27 | delivery verifier: deeper per-file checks | readback.ts, delivery-verifier.ts | differs: JS/TS syntax checked with `oxc_parser` (no TypeScript error codes; skips syntax check past 192 KiB; rejects some constructs TypeScript defers to its checker) | flow-delivery, `js_syntax.rs` tests, `delivery_check_tests.rs` |
| D28 | interventions: pause, resume, stop, retry, message | ops-lifecycle.ts | differs: stop as in R39 | flow-workers, flow-abort, flow-pause |
| D29 | batch review: preflight, coverage, consent gate, trusted checks, supervisor review | ops-scheduling.ts, run-review.ts | same | flow-run, flow-review-integrity |
| D30 | batch review: lock-file analysis (`prepare` eligibility) | preflight.ts | same | flow-review-integrity, `preflight.rs` tests |
| D31 | batch review: integrity blocks for an unreadable diff | coverage.ts | same | flow-review-integrity, `coverage.rs` tests |
| D32 | batch review: check output interleaved | run-review.ts | differs: stdout then stderr | none |
| D33 | review stopped for workspace commands: `repairReasons` | ops-scheduling.ts, repair.ts | same: checkout folder matched as given and by realpath, with either separator and drive-letter case on Windows (`repair.rs` `checkout_prefix`) | `repair.rs` tests |
| D34 | merge (fast-forward), feedback message, session completion | run-integration.ts, ops-scheduling.ts | differs: a result with a delivery that may be half of it (its member stopped at the usage limit of its account and exited 0) is neither merged nor written back by itself: the run stays `REVIEWED`, the message and the recovery entry say why (`unfinished`), and the user's click lets it in; such a delivery is not started again by itself either, also when the review asks for rework: `resume` with `continues` goes on from it by a click, one click starts each of these tasks at most once and has the result reviewed at most once, works on a candidate branch of its own, and leaves the run as it was, less the tries used, unless a new delivery passes its review (a review that sends it back, another limit, an exit code, a start that failed, a restart: all the same); what it made is kept and named, with the reason when the candidate could not take it; the user's stop of it, or of one of its tasks, ends the run, keeps the branches of both and names them; a member that ends well without a change is not asked again (`unfinished` says so); without tries left it is not offered (`carry_on.rs`, `flow-unfinished`); commits `EXECUTION_FEEDBACK` and the terminal run phase in one transaction before closing the candidate work tree (the baseline had a window between the terminal phase and the feedback; `flow-delivery` has a black-box case for it) | flow-run, flow-delivery |
| D35 | next plan stage offered after a merge (`offerNextPlanStage`) | ops-scheduling.ts, ops-receipts.ts | same (after a merged or unchanged run and after a recovered run; plan card message also carries `skillUsed` as `persistPlanMessage` does) | parity (staged plans), `stages.rs` tests |
| D36 | recovery after restart: interrupted runs, claims, landed results | run-recovery.ts, ops-recovery.ts | same | flow-recovery, `recovery_matrix_tests.rs` |
| D37 | recovery suggestion's model explanation (`explainAdjustment`) | run-adjustment.ts | same (only a unit test called `explainAdjustment` in the baseline, so no model was asked for recovery explanations; the Rust kernel asks none either) | none (code reading) |
| D38 | Git command output over its bound | run-integration.ts | differs: counts as failed | `git_run.rs` tests |
| D39 | stop-all | ops-lifecycle.ts | differs: a stop and the merge (or write-back) exclude each other, and work asked for before the stop starts no run after it (open question 33) | sessions, flow-workers, flow-abort, `stopping.rs`, `worker_abort_tests.rs`, `abort_tests.rs` |
| D40 | teams and dispatch preview | team.ts, dispatch-advice.ts | same | flow-run |
| D41 | routing policy, supervisor and worker route choice | model-routing.ts | same | settings, `routing.rs` tests |
| D42 | routes marked exhausted after a runtime failure (`markRouteExhausted`, 10 min circuit breaker) | ops-context.ts:83 | same (nothing called `markRouteExhausted` in the baseline, so it had no runtime-failure trigger; the Rust kernel has none either; usage-limit exhaustion is `isCandidateExhaustedByUsage` / `exhausted_by_usage`, D41) | line-by-line: `grep markRouteExhausted` finds only its definition and wrapper |
| D43 | candidate folders of a deleted repository | run-integration.ts | differs: put on the list of leftovers at start, and kept (item 26) | `orphans.rs` tests |
| D44 | project memory distilled after a run (`distillProjectMemory`) | ops-memory.ts:241 | same: it had no caller in the baseline, and the Rust kernel does not do it | none (code reading) |
| D45 | exit confirmation: a worker's process tree confirmed gone before receipt, clean-up and slot release; unconfirmed retried every 2 s, abandoned after 60 s; `exitConfirmation` on the thread (platforms.md item 26) | pty-manager.ts on `review/p0-exit-confirm` (not on this branch) | differs: implemented in the Rust kernel (`exit_confirm.rs`); the baseline had no exit confirmation | flow-containment, `exit_confirm.rs` tests |
| D46 | work tree quarantine (`worktree_quarantine:v1`), `receipt.quarantine`, rework in the next free slot `<thread>-rN` | worktree-manager.ts on `review/p0-exit-confirm` (not on this branch) | differs: implemented in the Rust kernel (`worktree_quarantine.rs`); the baseline had no quarantine; exit-unconfirmed summary text is Rust's “退出未确认，工作区已隔离（存活 PID n）” (`finish_exit_confirmation`, `orchestrator/worker.rs:441`; `receipt_with`, `orchestrator/receipt.rs:365`) rather than TS `review/p0-exit-confirm`'s “仍有进程存活（PID n），工作树已隔离” (intentionally kept as Rust wording) | flow-containment, `worktree_quarantine.rs` tests |
| D47 | quarantined folders at the next start (the TypeScript kernel removed them once no process used them) | worktree-manager.ts on `review/p0-exit-confirm` (not on this branch) | differs: put on the list of leftovers and kept until the user deletes them (`worktree_unused.rs`, `worktree_list.rs`); the baseline had no quarantine | flow-containment, `worktree_unused.rs` tests |
| D48 | Windows: a worker's whole process tree ended (job object, kill-on-close) | none: `taskkill /T` only, children may survive (platforms.md item 15) | differs: the Rust kernel contains every worker and one-shot child in a kill-on-close job object (no breakaway) and hardens its own process DACL/privileges; the baseline did not | flow-containment-windows, `crates/contain/tests/` |
| D49 | descendants that left the process group (`setsid`, double fork, detached) ended | none: process group only (platforms.md item 15) | differs: the Rust kernel contains them via the subreaper shim on Linux (terminals and process-layer AI CLIs), via the pipe-mode shim (process-layer AI CLIs) and process-group/session/token scanning (terminals) on macOS, and via job objects on Windows; the baseline did not | flow-containment-posix, `crates/contain/tests/` |
| D50 | API worker execution (`executeApiWorker`) | ops-workers.ts:45 | differs: reads the whole answer in one piece without streaming, omits attachments and extended-thinking options, fails on output-limit truncation, enforces `workerTimeoutSeconds`, and truncates/redacts provider error text to 300 chars | flow-api-worker, `api_worker.rs` tests |
| D51 | compare Git-printed directory against known checkout path | git-run.ts (`sameGitPath`) | differs: compares filesystem identity by resolving the Git-printed path with realpath against the known realpath (`crates/kernel/src/orchestrator/git_run.rs:103` `same_path`), so Windows 8.3 short names and long names match; TS uses string normalization (drive case and separators), where short and long names do not match | `git_run_tests.rs` |
| D52 | `delivery_events` rows of a non-successful run that ends normally | run-integration.ts / ops-scheduling.ts | differs: one row, not two (the "settled" flip row, identical to the previous one, is not written; `report`, `crates/kernel/src/orchestrator/finish.rs`; `save_run`, `crates/kernel/src/orchestrator/runs.rs`); only `world/payroll.rs` reads the table and only for `PUBLISHED` | none |

## 5. MCP tools (`--mcp-stdio`)

| # | tool | TypeScript | Rust | test |
|---|---|---|---|---|
| M1 | tool list, `initialize`, argument checks | mcp-server.ts | same | mcp-stdio, `tests/mcp_stdio.rs` |
| M2 | `match_and_load_skill` | mcp-server.ts:250 | same | `mcp/tools.rs` tests |
| M3 | `propose_execution_plan` | mcp-server.ts:312 | differs: permanently refused with an error result after the grant check; planning from the MCP process is not ported (submit plans through the main chat interface instead; open-questions.md, MCP stdio mode) | line-by-line: `mcp/tools.rs` `run` has no arm for it and answers the refusal |
| M4 | `dispatch_worker` | mcp-server.ts:343, ops-receipts.ts `dispatchWorker` | same: one task locked to the member, a run of its own that does not publish, started in the MCP process; held by the same workspace-command gate as any run (fork PR #9), with containment and shared-DB quarantine. Differs only in how the process ends and skips process-level subreaper/start-up prune (open-questions.md, MCP stdio mode) | mcp-stdio (`--mcp-stdio dispatch_worker`; the gate case Rust only) |
| M5 | `inspect_and_verify` | mcp-server.ts:377 | same | `mcp/tools.rs` tests |
| M6 | `search_conversation_history` | mcp-server.ts:409 | same | `mcp/tools.rs` tests |
| M7 | `read_history_message` | mcp-server.ts:446 | same | `mcp/tools.rs` tests |
| M8 | `get_repo_map` | mcp-server.ts:475 | same | `mcp/tools.rs` tests |
| M9 | `find_symbol` | mcp-server.ts:507 | same | `mcp/tools.rs` tests |
| M10 | `read_symbol_body` | mcp-server.ts:541 | same | `mcp/tools.rs` tests |
| M11 | `find_references` | mcp-server.ts:573 | same | `mcp/tools.rs` tests |
| M12 | `get_project_blueprint` | mcp-server.ts:601 | same | `mcp/tools.rs` tests |
| M13 | grant checks and usage records | plugin-registry.ts | same | flow-plan, `plugins.rs` tests |

## 6. Background jobs and files the kernel writes

| # | item | TypeScript | Rust | test |
|---|---|---|---|---|
| B1 | quota usage file `quota-usage.json`, debounced write | model-quota-tracker.ts:249 | same (format) | `quota.rs` tests |
| B2 | rolling summary (checkpoint) refresh | ops-memory.ts | same | parity, `memory::tests` |
| B3 | stale work tree prune at start | worktree-manager.ts | differs: nothing is pruned; they are put on the list of leftovers (platforms.md item 26) | `worktree_unused.rs` tests, lifecycle |
| B4 | run reconcile at start | orchestrator.ts | same | flow-recovery |
| B5 | `history.db` (schema v6) | database.ts | differs: the version 6 objects are the same; the Rust kernel upgrades the file in place to version 12 (process.md "SQLite database") | legacy-db |
| B6 | `secret.key` | secret-box.ts | same | `secret.rs` tests, legacy-db |
| B7 | log file and rotation | logger.ts | differs: JSON lines, `kernel.1.log`…`kernel.4.log` | `logging.rs` tests |
| B8 | uploads under `uploads/<session>/` | upload-manager.ts | same | sessions |
| B9 | review integrity blocks and lock-file preflight | coverage.ts, preflight.ts | same | flow-review-integrity, `preflight.rs` tests, `coverage.rs` tests |
| B10 | skills folder and seeded defaults | skill-manager.ts | same | settings, `skills/tests.rs` |
| B11 | work trees under `worktrees/` | worktree-manager.ts | same | flow-run |
| B12 | usage tallies and call records: prompt/stream tokens of planner, reviewer, direct answers and workers (`recordPromptTokens`, `reconcileApiTelemetry`, `ingestPtyChunk`, `recordTelemetryMetric`), usage-limit exhaustion | model-quota-tracker.ts, ops-context.ts | same (MCP process keeps its tracker read-only so it never overwrites the main kernel's file; flushes at shutdown) | flow-usage, legacy-db, `quota.rs` tests, `usage.rs` tests |
| B13 | `mcp/supervisor-mcp.json` | mcp-server.ts | differs: as P18 | none |
| B14 | ready file | ready-file.ts | same | every kernel test |
| B15 | candidate work trees `agentoffice-run-*` in the temp folder | run-integration.ts | same | flow-run |

## 7. Shared HTTP rules

| # | item | TypeScript | Rust | test |
|---|---|---|---|---|
| H1 | Host/Origin guard, bearer token, CORS | local-access.ts | same | access |
| H2 | malformed JSON bodies | each route | differs: 400 with the route's code (TS: some 409 or `{}`) | sessions, settings |
| H3 | body limits | each route | differs: 413 past 2 MiB (uploads 50 MiB + 1 MiB) | sessions |
| H4 | 500 body | server.ts onError | differs: generic message, detail in the log | none |
| H5 | unknown `/api` path | Hono | differs: JSON 404 | access |
| H6 | static UI headers and CSP | ui-csp.ts | same | lifecycle |
