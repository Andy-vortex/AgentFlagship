# agentflagship-kernel (Rust)

The Rust kernel implementation: a single native binary that publishes the ready file, enforces the
local access rules (including `--dev-ui` and `--version`), opens and migrates the shared SQLite
database (versions 1–6 inherited from the TypeScript kernel (removed in D1), plus version 7 for the small world, version 8 for the local folder registry, version 9 for the world layout and ledger rebuild, version 10 for the organization, version 11 for work on local folder projects, and version 12 for scheduled tasks),
serves all HTTP + WebSocket routes (including the small-world routes, settings, providers, local
relays, skills, workbench, workspace views and code index), runs child processes, terminals and git
work trees with cross-platform process-tree containment (`crates/contain`), exit confirmation and
work-tree quarantine, serves `--mcp-stdio`, and runs full orchestration (planning, API and CLI
workers, read-back and `oxc_parser` delivery verification, live terminal parsing and answer
cleaning, usage/cost accounting and project insights, lock-file preflight and diff integrity
blocks, atomic finish ordering, and recovery). It is the sole kernel the desktop app and
conformance suite start (the legacy TypeScript kernel `packages/kernel` was removed in D1). The
interface it follows is in [`docs/kernel-contract`](../../docs/kernel-contract/README.md); the
conformance suite in `packages/kernel-conformance` checks it from the outside.

## Build, run, test

```sh
cargo build --release -p agentflagship-kernel
target/release/agentflagship-kernel --ready-file <path> [--exit-when-stdin-closes]
cargo fmt --all --check
cargo clippy --all-targets -- -D warnings
cargo test -p agentflagship-kernel
pnpm test:kernel-rs        # runs every conformance file in packages/kernel-conformance/test/
```

The toolchain is pinned in `rust-toolchain.toml`. Environment variables and arguments are the
ones in [`process.md`](../../docs/kernel-contract/process.md). The crate forbids `unsafe` code.

## Module map

| module | what it does |
|---|---|
| `main.rs` | arguments (`--ready-file`, `--dev-ui`, `--mcp-stdio`, `--exit-when-stdin-closes`, `--version`, `--contain-shim`), environment checks, start-up order, ready file, signals, stdin watch, panic policy, shutdown deadlines |
| `server.rs` | shared state (`AppState`), WebSocket hub and subscription/resume, the request pipeline (Host/Origin guard, CORS, bearer token, common headers), body limits, JSON helpers, the list of contract operations, 404/501 fallbacks, router |
| `routes.rs`, `routes/` | the `/api` handlers of sessions, messages and the other core routes; typed request structs; the router chain of the route modules below; project memories and external-source consent (`routes/memories.rs`) |
| `access.rs` | allowed hosts and origins (including `--dev-ui` Vite origins), session token, constant-time token check |
| `accounting.rs` | `AF_UNIT_PRICES` parsing and validation, cost rate snapshots, usage classification |
| `containment.rs` | kernel side of process-tree containment (`crates/contain`): shim diversion, process hardening, Linux subreaper & control socket, macOS pipe-mode shim, Windows job objects, adopted-process sweep |
| `error.rs` | `ApiError` and the `{"error","code"}` body; 500 is generic, the detail goes to the log |
| `logging.rs` | JSON-lines log in `<data>/logs`, rotation, redaction of secrets |
| `db.rs` | opening `history.db`, pragmas, migrations 1–12 (`sql/*.sql`, v1–v6 inherited from the TypeScript kernel (removed in D1), v7 small world, v8 local folder registry, v9 world layout and ledger rebuild, v10 organization, v11 work on local folder projects, v12 scheduled tasks), newer-version refusal, backup before upgrade, the database thread (`Db::call`) |
| `local/` | folders that are not Git repositories as projects: the `local_projects` registry, the read-only scanner, the internal copy (`mirror.rs`), the `/api/local-projects` routes with their jobs and rules, and `git_workspace` (reached by the orchestrator through `work.rs`; dispatch in such a project is still switched off) |
| `org/` | the organization: positions with permissions and duties, departments, assignments; the model's checks (`model.rs`), storage with one revision (`store.rs`), the findings (`diagnose.rs`), the export file and what an import would change (`transfer.rs`), the salary multipliers in it (`pay.rs`) and the `/api/org` routes (`routes.rs`); dispatch and review do not read it yet, so it cannot be enforced |
| `schedule/` | scheduled tasks: schedule shapes (`spec.rs`), slots and daylight saving (`occurrence.rs`), storage (`store.rs`), what is due and the wait after a wake (`due.rs`), what a run may never do (`gate.rs`), how its words are stored (`words.rs`), the loop that posts through `routes::begin_turn` (`tick.rs`) and the routes (`routes.rs`) |
| `repo/` | reads and writes of sessions, messages, timeline and managed runs (`mod.rs`), memories and consent (`memories.rs`), providers and API agents (`providers.rs`), transcripts, token telemetry and office settings (`telemetry.rs`), app settings, layout, drafts, attachments and context packs (`workbench.rs`); JSON built in the TypeScript field order |
| `history.rs` | history search (tokens, date hints, FTS then LIKE, scoring, excerpts) and message detail |
| `uploads.rs` | streamed multipart uploads with size/count limits, stored names, previews, download lookup |
| `secret.rs` | `secret.key` and the `afsec:v1:` AES-256-GCM sealing of provider keys; masking |
| `cli.rs` | scan for AI CLIs on `PATH` and known folders, `--version` probe, the agent list |
| `net.rs` | outbound HTTP, the one place the kernel uses the network: `https://`, or `http://` to a loopback host only, no credentials in the address, time limits, bounded answers, no redirects, proxy variables ignored |
| `provider_retry.rs`, `providers/` | failure policy of provider calls (audit P1-14), one model call (`call.rs`), connectivity test, OpenRouter balance query with its switch (`balance.rs`) |
| `provider_routes.rs` | providers, connectivity test, custom API agents, quota refresh |
| `quota.rs` | the model and usage view of each agent |
| `external_read.rs`, `cli_configs.rs` | reading other tools' config files after consent: documented paths only, no symlink out, size bound |
| `relays/` | local relays (Magpie, CC Switch and others), import as a provider, per-CLI model override |
| `skills.rs`, `skills/` | the skill library: files, front matter, seeded defaults |
| `settings_routes.rs` | skill library, token telemetry, 3D office settings and recent log routes |
| `workbench.rs` | the project workbench overview and tabs |
| `workspace_files.rs` | read-only workspace tree, file and asset views with their path rules |
| `code_index/` | the code index and its routes (table below) |
| `mcp/` | `--mcp-stdio`: newline-delimited JSON-RPC on stdin/stdout with a 10 MiB line bound, the tool list from the contract (`schema.rs`, with the SDK's argument checks), the tools and their grant checks (`tools.rs`) |
| `process/` | the one place that starts children: program resolution (`resolve.rs`, Windows PATHEXT and npm shims), `cmd.exe` quoting (`windows_cmd.rs`), the worker environment (`env.rs`), process-group signals (`group.rs`), bounded UTF-8 output (`output.rs`), `Spec`/`run`/`spawn`, stop with grace and group kill, the registry stopped on shutdown |
| `pty.rs` | worker terminals (`portable-pty`): create, write, resize, pause, stop, exit, scrollback; output becomes `PTY_DATA` |
| `install.rs` | `POST /api/cli-store/{id}/install`: install policy, progress events, rescan |
| `consent.rs` | workspace command approvals (hash, records, routes, running approved package scripts) and the consent-gated local relay routes |
| `worktree.rs`, `worktree_quarantine.rs` | git work trees per thread and the `worktree_quarantine:v1` quarantine list |
| `worktree_deleting.rs` | what goes with a conversation that the user deletes, and what the user is told of it before |
| `worktree_unused.rs`, `worktree_list.rs`, `worktree_leftovers.rs`, `worktree_disk.rs`, `worktree_removing.rs` | work trees no conversation uses: found at start, the list of them, what is in one, deleting one when the user says so |
| `world/` | small world (Rust-only): world and member profiles, append-only coin ledger, salaries, catalog, purchases, equipment, office layout (furniture placements and decor), milestones (`milestones.rs`: what was reached, its bonus coins and items), persona tone injection, background ledger recheck |
| `sources.rs` | the fixed catalog of other tools' config sources for `/api/external-sources` |
| `ui.rs` | static UI files with the Content-Security-Policy and cache rules |
| `fsutil.rs` | owner-only folders and files, private atomic writes |
| `util.rs` | ids, time, small text helpers |
| `plan_routes.rs` | routing policy, plugin catalog, plan revise/cancel routes |
| `run_routes.rs` | plan approve, plan card, teams, dispatch preview, thread intervention, recoveries, delivery check, project insights, pending deliveries |
| `orchestrator/` | planning, approval, worker runs, review and recovery (table below); `route_sim.rs` is the routing cascade rehearsal of the settings |

### Orchestrator

| module | ported from | what it does |
|---|---|---|
| `mod.rs` | `orchestrator.ts` | agent overlays (status, progress, task title laid over the agent list); the running planner of each session and its cancellation (stop-all, a newer planner, shutdown) |
| `text.rs` | `cli-output-cleaner.ts`, shared text helpers | JavaScript string semantics (UTF-16 lengths and slices, `trim`), ANSI and control stripping, thinking-tag filter, token estimate |
| `intent.rs` | `ops-directives.ts` `parseUserDirective`, `planning-intent.ts` | @mentions, `/skill:`, thinking mode, plan-only and approval phrases, file paths in text |
| `complexity.rs` | `shared/complexity.ts` | low/medium/high assessment with score and reasons |
| `routing.rs` | `shared/model-routing.ts`, policy queries | the stored routing policy and its patch rules, model tiers, supervisor and worker route choice, the routing pool summary |
| `graph.rs` | `task-graph.ts` | task graph validation (ids, roles, dependencies, cycles, write-scope overlap) |
| `plan_json.rs` | `planning-json.ts` | reading the planner's JSON answer into a draft and stages |
| `claude_stream.rs` | `claude-planning.ts` | Claude CLI stream-json parser, planning result and partial plan preview |
| `budget.rs` | `planning-budget.ts` | per-level and total planning time limits, one repair request, diagnostics and `planningInfo` |
| `planner.rs` | `ops-planning.ts` `buildPlanDraft` | planning prompt (with the project blueprint and repo map blocks from `code_index/`, the skill blocks and the session memory block), local template plan, the tool-free Claude CLI run through `process::spawn` |
| `chat.rs` | `ops-directives.ts` `orchestrateUserDirective` | what a chat message becomes: plan approval phrase, `/compact`, `@` dispatch, a direct answer, or planning with skills, assessment and session memory |
| `direct.rs` | `ops-directives.ts` direct reply path | the supervisor's direct answer to light chat and status questions (API or CLI), its streaming message and delivery check |
| `delivery_check.rs` | `delivery-verifier.ts` | expected deliverables of a goal or task, the delivery hint of a worker prompt, the check of a direct answer |
| `mention.rs` | `ops-directives.ts` | `@member` dispatch without a plan; attachment text for a CLI |
| `compact.rs` | `ops-directives.ts`, `session-memory.ts` | `/compact` and background compaction: deterministic checkpoint, then the supervisor's refinement |
| `memory/` | `session-memory.ts`, `ops-context.ts` | the session memory block (long-term memories, checkpoint, recall, task ledger, recent turns), the status report, checkpoint compaction rules |
| `skill_use.rs` | `ops-directives.ts`, `skill-manager.ts` | granted project skills, matching and named skills, prerequisite skills and their prompt sections, usage records |
| `scheduled_turn.rs` | – | turns posted by scheduled tasks: the mark on the message, the rule that nobody works before the user approved the plan of the turn (also for MCP `dispatch_worker`), notes on turns that broke off, how such a message is named in prompts and memory |
| `api_model.rs` | `ops-planning.ts`, `ops-scheduling.ts` `getBatchReviewModel`, `resolveAdaptiveApiModel` | the API planner and API reviewer: provider, key and model of the agent, the call through `providers/call.rs` with its retry policy, failure texts |
| `api_worker.rs` | `ops-workers.ts` `executeApiWorker` | API model worker execution (whole answer, worker timeout, error truncation/redaction) |
| `store.rs` | `queries-timeline.ts` and others | message patches, session status, plan card lookups, routing policy row |
| `plugins.rs` | `mcp/plugin-registry.ts` | project-scoped grants of the built-in MCP tools and the skills (`plugins:v1:<hash>` in `app_settings`), the MCP call checks and usage records |
| `plans.rs` | `ops-directives.ts`, `ops-approval.ts`, `ops-receipts.ts` | planning a chat message and proposing the plan; a session without plan approval dispatches at once |
| `stages.rs` | `ops-receipts.ts` `offerNextPlanStage` | the next stage of a staged plan, offered once after a merged stage |
| `plan_revise.rs` | `ops-approval.ts` | revising and cancelling a pending plan |
| `approve.rs` | `ops-approval.ts` `approvePlan`, `persistPlanMessage` | the card turns `APPROVED` and the run record is written in one transaction, then the run is dispatched |
| `shown.rs` | (Rust only) | the digest of what a plan card, or a result waiting to be written back, showed the user; an approval or write-back that does not bring back the current one is refused in its own transaction |
| `teams.rs` | `team.ts`, `dispatch-advice.ts` | team templates (catalog, preview, confirm) and the dispatch preview of a pending plan |
| `managed.rs` | `run-batch.ts`, `execution-slots.ts` | the in-memory run (`Run`, `RunCtl`), the registry of runs, threads, runtimes and slots, snapshots |
| `runs.rs` | `queries-runs.ts` | threads and managed run rows, the snapshot merge, start-up recovery marking, recovery claims |
| `dispatch.rs` | `ops-scheduling.ts` `dispatchProposedTasks`, `pumpManagedRun` | threads of a run, the candidate work tree, scheduling by dependencies and free slots |
| `position_limits.rs` | (Rust only) | what a member's position says of the work itself: the files a delivery may change, the time of an attempt and the number of attempts; asked before and after an attempt, when a delivery is collected, before a rework and in recovery |
| `worker.rs`, `worker_tap.rs` | `ops-lifecycle.ts` `runThreadLifecycle`, `executeCliWorker` | one attempt in a thread work tree through `pty.rs`: prompt, time limit, progress, live output tap, exit confirmation, receipt, staging into the candidate |
| `exit_confirm.rs` | (process containment) | exit confirmation state machine (2 s retry, 60 s abandon/quarantine), `exitConfirmation` & usage thread overlay, shutdown `abandon_all` |
| `readback.rs`, `js_syntax.rs` | `readback.ts` | mandatory work-tree read-back, git blob verification at staging, `oxc_parser` JS/TS syntax check |
| `live.rs`, `parse/` | `cli-output-cleaner.ts`, `ops-workers.ts` | live terminal parsing and offline extractors for OpenCode, Aider, Codex and generic stream-json CLIs |
| `usage.rs` | `ops-context.ts`, `model-quota-tracker.ts` | per-worker metering, PTY chunk parsing, dispatch transcripts, token telemetry, shutdown flush |
| `preflight.rs`, `coverage.rs` | `preflight.ts`, `coverage.ts` | lock-file `prepare` eligibility & offline `preparedChecks`, split diff integrity blocks (`AF_SHADOW_DIFF`) |
| `insights.rs` | `insights.ts`, `shared/accounting.ts` | `tally` call cost aggregation and project insights (single/team counts, member profiles, matched/recent) |
| `receipt.rs` | `ops-prompts.ts`, `ops-receipts.ts`, `repair.ts` | worker CLI arguments, worker prompt, execution receipt, failure classes, rework reasons |
| `worker_prompt.rs` | `ops-workers.ts`, `ops-prompts.ts` | the worker prompt's context blocks: compact blueprint, sibling boundaries, context pack or repo map, prerequisite skills, session memory, delivery hint, attachment text |
| `repair.rs` | `repair.ts` `repairReasons` | a failed check that names one delivered file goes back to that file's task |
| `cleaner.rs` | `cli-output-cleaner.ts` | the answer a receipt keeps: Claude stream-json, Codex final section, the noise filter |
| `control.rs` | `ops-lifecycle.ts` | `interveneThread`, `stopAll`, shutdown of runs and workers |
| `nested.rs` | (Rust only) | refuses what lies in another work tree or repository inside of a member's own |
| `git_run.rs` | `pty/run-integration.ts` | the candidate branch and work tree, staging an attempt, publishing (fast-forward only), target checks, recovery reconnection |
| `orphans.rs` | (none; open-questions.md item 26) | at start, tells of `agentoffice-run-*` candidate folders whose repository is out of reach and that no run names |
| `late.rs` | (none) | paid results (run ends, deliveries, reviews, plans, answers, usage): each is put down in a file under `<data>/late-verdicts` before the database is waited for, stored by a task no caller can cancel (retried with growing pauses while the write lock is taken, and at the next start), and the file goes once it is stored; stored once and never over something newer, however often a file is read and by whichever kernel: what is stored is noted in the same transaction (`app_settings`, `late_marks:<run>`); the user's stop, which goes the same way and before any plan of its session; why a run at rest cannot go on (`held_up`); the order of a start's clean-up |
| `finish.rs` | `ops-scheduling.ts` `finishManagedRun`, `requeueReviewedTasks` | the end of a run: feedback message, merge result, session completion; the verdict is stored through `late::keep`, so a busy database does not lose it |
| `batch_review.rs` | `ops-scheduling.ts` | preflight, coverage, the consent gate, trusted checks and the supervisor review of a candidate |
| `still_allowed.rs` | – | whether a verified result may still go into the project, asked again after the last wait: grants, position, or neither, by who writes |
| `review.rs` | `run-review.ts`, `coverage.ts` | the review prompt and its validation, trusted checks with bounded output, the review diff |
| `delivery.rs` | `delivery.ts`, `quality.ts` | delivery receipts (`projectDelivery`, `liveDelivery`), quality report, project insights |
| `recovery.rs`, `adjustment.rs`, `recovery_ops.rs` | `run-recovery.ts`, `run-adjustment.ts`, `ops-recovery.ts` | recovery inspection (read-only Git checks), suggestions, recovery actions, landed-result reconciliation, delivery check |

Plan card states (`planPayload.status`, stored in `messages.plan_payload_json`):

```
            propose                     revise                 cancel
 (message) ────────▶ PENDING ──────────────▶ REVISION_REQUESTED   PENDING ──────▶ CANCELLED
                       │  └─ a new card (PENDING, revisionCount + 1) is planned
                       └─ approve ─▶ APPROVED  (the run record is written in the same transaction)
```

Session `planStatus` while planning: `IDLE`/… ─message─▶ `PLANNING` (progress 10) ─plan─▶
`AWAITING_PLAN_APPROVAL`; revise: `AWAITING_PLAN_APPROVAL` ─▶ `PLANNING` ─▶
`AWAITING_PLAN_APPROVAL`; cancel of the last pending plan with no active thread ─▶ `IDLE`
(progress 0); stop-all ─▶ `IDLE`. The supervisor's overlay follows: `PLANNING` 15 (20 when
revising) ─▶ `AWAITING_PLAN_APPROVAL` 25 ─▶ none. While only due sentences wait to be started
(`planPayload.heldTurn`, no plan) both are `AWAITING_TURN_START` instead (`store::waits_for`).

Each transition's database steps (card, messages, session status) run in one transaction on the
database thread; events go out after the commit. A planner run is cancelled by a newer message in
the same session, stop-all or shutdown; its child process is stopped when the run is dropped.

Managed run phases (`managed_runs.state_json.phase`) and how each is written:

| transition | written | |
|---|---|---|
| approve ─▶ `PREPARING` | card `APPROVED` + run record | one transaction |
| `PREPARING` ─▶ `RUNNING` | snapshot after the candidate work tree exists (`creatingCandidate` true before, false after) | snapshot merge; repeatable |
| thread created | thread row + run snapshot with its id | one transaction |
| attempt passed ─▶ task `DONE` | thread `DONE` + attempt `after` + run snapshot | one transaction |
| `RUNNING` ─▶ `REVIEWING` ─▶ `REVIEWED`/`BLOCKED`/`NEEDS_REWORK` | snapshot with review facts | snapshot merge; repeatable |
| `NEEDS_REWORK` ─▶ `RUNNING` | attempts invalidated, tasks pending again | snapshot merge; repeatable |
| `REVIEWED` ─▶ `PUBLISHING` ─▶ `PUBLISHED`/`NO_CHANGES` | snapshot, then `git merge --ff-only`, then snapshot | the merge is checked against the recorded intent, so a repeat finds it landed; an intent that cannot be recorded means no merge |
| finish | feedback message + `feedbackId` + settled | in a file first (`late.rs`), then one transaction; stored once, however late |
| start-up: `PREPARING`/`RUNNING`/`REVIEWING`/`PUBLISHING` ─▶ `INTERRUPTED` | runs, their open threads `FAILED`, one system message per run | one transaction |
| recovery claim (`resume`/`end`/`dismiss`/`reassign`/`publish`) | idempotency key + changed snapshot | one transaction |
| settle a landed result | feedback message + phase + `settled` | one transaction, guarded by the run's revision |

`cancelled` is never taken back by the snapshot merge.

Thread states: `PENDING` ─slot─▶ `RUNNING` ─exit─▶ `REVIEWING` ─receipt─▶ `DONE`, or
`REWORKING` ─▶ `RUNNING` again (bounded by the attempt limit), or `FAILED` (exit code, time
limit, abort, environment failure). A thread that never started ends as `FAILED` with "未启动…"
or "已由用户取消（未开始）". Pause and resume stop and continue the worker's terminal and log a
line; the thread status stays as it is, as in the former TypeScript kernel.

All SQLite work runs on one dedicated thread (`Db::call` sends a closure and awaits its answer), so
no query blocks the async runtime.

### Code index

| module | ported from | what it does |
|---|---|---|
| `mod.rs` | `indexer/repo-indexer.ts` | walk (TypeScript order, ignored folders, `.gitignore` and `.git/info/exclude` through the `ignore` crate's matcher, no symlinks, sensitive names and large files skipped, 1500-file limit), change detection by mtime and SHA-256, parse on a few threads, one build per workspace over all processes (`local::lock::index`), cancellation on shutdown |
| `lex.rs`, `js.rs`, `js_decl.rs` | `parseTypeScriptOrJsFile` | a small scanner for TypeScript and JavaScript declarations and import edges, instead of the TypeScript compiler |
| `generic.rs` | `parseGenericFile` | Python, Go, Rust and Java declarations by line rules |
| `store.rs` | `queries-repo.ts` | the shared tables (`repo_files`, `repo_symbols`, `repo_symbols_fts`, `repo_edges`): which key of them is read (`code_index_head:<workspace>`), search, in-degrees, blueprint and context pack rows |
| `write.rs` | (none) | stores a build in short transactions: a small one in place, a large one under a key of its own that is then switched to; unread rows are removed first, so a folder has at most one partial index beside the one that is read; leaves the write lock free from time to time |
| `query.rs` | `repo-map.ts`, `symbol-body.ts`, `references.ts` | repo map, symbol lookup, symbol body (real-path check, sensitive files refused), references |
| `blueprint.rs` | `project-blueprint.ts` | the project blueprint and its fingerprint |
| `pack.rs` | `context-pack.ts` | the task context pack and its budgets |
| `routes.rs` | server.ts | `/api/repo/…`, limited to the open project folders |

A build runs on a blocking thread, never on the async runtime; a second request for the same
workspace waits for the first and gets its result within the 15 s cooldown. A walk that stops at
the file limit is not reported in the answer, because the contract has no field for it; the
kernel writes a `code-index` warning to its log instead (open-questions.md). The scanner was
checked against the TypeScript indexer's output on this repository and a third-party corpus:
the same symbols, signatures, line ranges and edges.

## Child processes

Never use `std::process` or `tokio::process` outside `process/`. Build a `process::Spec`
(program and argv, working folder, `Env::Worker` patch or `Env::Exact`, time limit, output
capture or stream) and call `process::run` or `process::spawn`; terminals use `pty::PtyManager`.
The rules (no shell, Windows shims, groups, stop, limits) are platforms.md items 19–25.

## Git work trees

`worktree::Worktrees` keeps one work tree per thread at `<data>/worktrees/<session>/<thread>` on
branch `agentoffice/<thread>`, ported from the former TypeScript `worktree-manager.ts`:

- `prepare` validates both ids (`[A-Za-z0-9_-]+`), adds
  the work tree from `HEAD` (or from an explicit base commit, checked with
  `rev-parse --verify --end-of-options <ref>^{commit}`, without shared folders or setup) in the first slot that has neither a folder nor a branch, links
  shared dependency folders (`node_modules`, `.venv`, … and `worktree.sharedDirs`, never outside
  the workspace or into `.git`) and hides them in `info/exclude`. Setup commands from
  `.agentoffice.json` need an approval of their exact text (`consent.rs`); without it the work
  tree is removed again. Approved ones run without a shell.
- A folder that is not a git repository with a commit is used as it is.
- `cleanup` removes a work tree its own run is done with. Everything else that deletes one takes a
  `routes::confirmed::Confirmed`, which only a route can make: the user said so. `removing` puts it down on the list
  of leftovers first, takes one folder at a time, and says when the registration stays. The branches stay. Nothing
  here touches a path outside `<data>/worktrees`.
- When the user deletes a session, `deleting::left_by` tells what its work trees have that nothing else has (`leftovers::look`)
  and which branches stay. The route makes a `Confirmed` of what was seen in each folder; `give_up` removes those that are
  still as they were seen. The rest, and what was not seen as a whole, stays and goes on the list.
  When one that should have gone stays, the session is not deleted either. When only its registration stays, it is, and
  the answer says so.
- At a start, `unused::list_on_start` puts the folders no conversation uses on that list (`list`,
  `<data>/worktree-leftovers.json`) and touches none; a test reads its source for calls that could, and
  `flow-leftovers.test.ts` starts the whole kernel with one leftover of every kind.
- `leftovers::look` tells what a folder has that nothing else has. The folder is walked (`worktree_disk.rs`) and its own
  git asked. It changes nothing, and stops when nobody waits for it.
- All git calls go through `worktree::git` (fixed argv, 15 s, `core.fsmonitor=false`); `worktree`
  and `branch` commands are serialized per common git folder.

## Adding a route

1. Find the operation in `docs/kernel-contract/openapi.yaml`. Every route the Rust kernel serves
   must be an operation there; the kernel must not invent routes. If the contract has to change,
   that is a contract change, not a kernel change: stop and discuss it first. A unit test in
   `server.rs` checks that `CONTRACT_OPERATIONS` matches `openapi.yaml`.
2. Read the operation in `docs/kernel-contract/openapi.yaml` and the corresponding row in
   `docs/kernel-contract/parity.md` for status codes, error messages and codes, field order and
   events (when you need the legacy TypeScript handler for reference, run
   `git show 5cd67ea:packages/kernel/src/server.ts`).
3. Add a typed request struct (`#[derive(Deserialize)]`, `#[serde(rename_all = "camelCase")]`,
   `Option` fields) and parse with `server::parse_json(bytes, message, code)`, so a malformed body
   is a 400 with the route's code. Read bodies with `server::read_body` and a limit.
4. Put SQL in `repo/` (or a module of its own) as a function that takes `&Connection`; call it
   from the handler with `state.db.call(move |conn| ...)`.
5. Register the handler in `routes::api`. The access checks run before it in `server::pipeline`;
   do not repeat them.
6. Broadcast the events `ws.md` and the operation's `x-events` list specify through `state.hub`.
7. Run the conformance file that covers the route against the release build
   (`node scripts/kernel-rs.mjs --only <file>`), and register any new conformance file in
   `FILE_SECONDS` in `scripts/kernel-rs.mjs`. Where you knowingly differ from the frozen TypeScript
   baseline, add a line under "Rust kernel behaviour (differences from the frozen TypeScript
   baseline 5cd67ea)" in `open-questions.md`.

A contract operation without a handler answers `501 NOT_IMPLEMENTED` after the access checks.
Never answer a route with a made-up result to make a test pass: serve it honestly, or leave it
at 501.

## Crates

`tokio`, `axum` (HTTP/1 and WebSocket), `hyper` (the bare "Rejected" upgrade answer),
`futures-util` (splitting a WebSocket into reader and writer), `portable-pty` (terminals, from
the wezterm project), `nix` (POSIX only: process-group signals and `O_NOFOLLOW` opens; the version
`portable-pty` already uses), `shell-words` (splitting approved setup commands into argv without a
shell), `rusqlite` (bundled SQLite with FTS5), `serde`/`serde_json`, `aes-gcm`, `sha2`, `subtle`,
`base64`, `getrandom` (secrets and the token), `chrono` (local time for history time text and date
hints), `regex` (the orchestrator's text rules, ported from JavaScript regular expressions;
lookaheads are written out by hand), `reqwest` with `rustls` only (outbound HTTP in `net.rs`; no
native TLS, no cookies, no redirects), `sha1` (skill ids derived with SHA-1, as the former
TypeScript kernel did), `ignore` (the `.gitignore` matcher of the code index; only its matcher is used, the walk is
the kernel's own), `oxc_parser` / `oxc_allocator` / `oxc_diagnostics` / `oxc_span` (JS/TS syntax
verification in `readback.rs` / `js_syntax.rs`), and the workspace crate `contain` (`crates/contain`,
isolating all OS containment FFI and `unsafe` code so `agentflagship-kernel` keeps
`#![forbid(unsafe_code)]`). License: MIT.
