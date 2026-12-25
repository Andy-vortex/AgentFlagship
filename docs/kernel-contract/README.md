# Kernel interface contract

The Rust kernel (`crates/kernel`, binary `agentflagship-kernel`) is the sole local server behind the desktop app. This folder pins the kernel interface down, and `packages/kernel-conformance` checks any kernel process against it from the outside, over HTTP, WebSocket and stdio only.

## Files

| file | what | made how |
|---|---|---|
| [`openapi.yaml`](./openapi.yaml) | Every HTTP route (114: 113 under `/api`, plus the static UI; 29 of them `x-kernel: rust-only`, see "Small world", "Local folder projects" and "Organization"): method, path, token, path/query/header parameters, request body schema, success schemas per status, error statuses with their `code` values (`x-codes`). `x-hono-path` (85 entries) and `x-source` are historical markers frozen from the TypeScript baseline (`5cd67ea`) and do not represent current implementation locations | **Normative spec, maintained by hand** since D1 (frozen from the legacy TypeScript kernel); guarded by Rust `CONTRACT_OPERATIONS` in `crates/kernel/src/server.rs` and `packages/kernel-conformance` |
| [`world-operations.json`](./world-operations.json) | Declaration of the 13 small-world operations (`packages/shared/src/world.ts`), merged into `openapi.yaml` when frozen; still checked against `WORLD_ROUTES` and `WORLD_ERROR_CODES` by `scripts/contract/drift.test.mjs` | written |
| [`ws/server-events.schema.json`](./ws/server-events.schema.json), [`ws/client-messages.schema.json`](./ws/client-messages.schema.json) | JSON Schema (2020-12) of the 23 server events and 3 client messages | **Generated** from `WsServerEvent` / `WsClientEvent` in `packages/shared/src/protocol.ts` |
| [`ws.md`](./ws.md) | Connecting, authentication, subscribe and resume semantics, ordering, which request causes which event | written |
| [`process.md`](./process.md) | argv, environment variables, ready signal, shutdown, data directory and file modes, SQLite schema and versions, secrets at rest, static UI and CSP, `--mcp-stdio`, CLI scanning | written |
| [`mcp-tools.json`](./mcp-tools.json) | `tools/list` of `--mcp-stdio`: names and input schemas | recorded from a run (see below) |
| [`platforms.md`](./platforms.md) | macOS / Windows / Linux requirements | written |
| [`open-questions.md`](./open-questions.md) | Behaviour that looks accidental; neither fixed nor frozen | written |
| [`parity.md`](./parity.md) | Migration parity ledger: the TypeScript side is frozen at `5cd67ea`; intentional Rust differences continue to be appended | written |
| [`uncovered.json`](./uncovered.json) | Routes, events and process behaviour without a full conformance case, each with its reason | written, checked by `packages/kernel-conformance/test/contract-coverage.test.ts` |

The generated WebSocket schema files must not be edited by hand. After changing `WsServerEvent` or `WsClientEvent` in `packages/shared/src/protocol.ts`:

```sh
node --experimental-strip-types scripts/contract/generate.mts --write
```

The WS schema generator lives in `scripts/contract/` (`generate.mts`, `type-schema.mts`). `scripts/contract/drift.test.mjs` (part of `pnpm test`) fails while `ws/*.schema.json` are stale. `openapi.yaml` is maintained by hand since D1: any PR that changes Rust routes or shared HTTP types must update `openapi.yaml` in the same PR (guarded by `contract_operation_list_matches_openapi` in `crates/kernel/src/server.rs`, `packages/kernel-conformance/test/contract-coverage.test.ts`, and runtime schema validation in `packages/kernel-conformance/src/contract.ts`). The field names of a schema, and which of them are required, must equal those of the `packages/shared` type of the same name (`compareSharedShapes` in `scripts/contract/checks.mts`, run by `scripts/contract/drift.test.mjs`).

`mcp-tools.json` comes from the MCP SDK's own JSON Schema output, so it is recorded from a real `--mcp-stdio` run instead: `AO_CONTRACT_WRITE=1 pnpm --filter @agent-office/kernel-conformance exec tsx --test test/mcp-stdio.test.ts`.

## How the schemas read

- Objects allow extra properties. A kernel may add fields; a client must ignore fields it does not know.
- A property is required when its TypeScript type has no `?` and does not include `undefined` (JSON drops `undefined`).
- Every `/api/*` route also answers `401` (no or wrong token), `403` (Host/Origin guard) and `500 INTERNAL_ERROR`; these come from shared `components/responses`.

## Protocol version

`PROTOCOL_VERSION` in `packages/shared/src/protocol.ts` (now **1**) is reported by `GET /api/health` as `protocolVersion` and is `info.version` of `openapi.yaml`.

- Keep it for additive changes: a new route, event, query parameter, optional request field or response field.
- Bump it by one for anything that can break an existing client: removing or renaming a route, event or field; changing a type, a status code or an error `code`; making a request field required; changing auth, the ready message or the data directory layout.
- A kernel and a UI with different versions must not be paired silently; checking the value is the client's job and is not done by the current UI.

## Running the suite

```sh
cargo build --release -p agentflagship-kernel
pnpm --filter @agent-office/kernel-conformance test        # against this repo's Rust kernel
```

Against another kernel binary:

```sh
AO_KERNEL_CMD='["/path/to/kernel"]' pnpm --filter @agent-office/kernel-conformance test
```

`AO_KERNEL_CMD` is a JSON array of argv, run without a shell. The suite appends `--ready-file <path>` (and `--mcp-stdio` for the MCP test) and sets, per test file, a fresh temp folder as `HOME`/`USERPROFILE` and `AGENT_OFFICE_WORKSPACE`, `PORT=0`, and a `PATH` that starts with stub programs for every AI CLI name, so no real CLI is found or run. Provider tests use a loopback fake endpoint; nothing leaves the machine. The kernel must therefore implement the ready file (see `process.md`).

### Optional cases

- `AO_KERNEL_FEATURES`: comma-separated list of optional behaviours the kernel under test has: `exit-when-stdin-closes` (see `process.md`), `world` (the small-world routes and events), and `process-containment` (process-tree containment, exit confirmation and work-tree quarantine). When running against this repo's Rust kernel (`AO_KERNEL_CMD` unset), all three are enabled by default.
- Legacy data compatibility: `test/legacy-db.test.ts` opens copies of frozen schema v6 fixtures (`fixtures/ts-kernel-schema-v6-5cd67ea/`) written by the legacy TypeScript kernel before removal, and compares live v1.2.0 (v4) upgrades against the frozen v6 upgrade baseline.

## Rust kernel

`crates/kernel` (package and binary `agentflagship-kernel`) is the Rust kernel implementation: full HTTP + WebSocket API (including the small-world routes), orchestration, usage/cost accounting, read-back and `oxc_parser` delivery checks, lock-file preflight and diff integrity blocks, process-tree containment with exit confirmation and work-tree quarantine (`crates/contain`), `--mcp-stdio`, and `--dev-ui`. Module map and how to add a route: [`crates/kernel/README.md`](../../crates/kernel/README.md).

```sh
cargo build --release -p agentflagship-kernel          # toolchain pinned in rust-toolchain.toml
target/release/agentflagship-kernel --ready-file /tmp/ready.json   # any folder only you can read
pnpm test:kernel-rs                                    # builds (release) and runs the suite against it
```

`pnpm test:kernel-rs` (`scripts/kernel-rs.mjs`) is not part of `pnpm test`. It discovers and runs every conformance file in `packages/kernel-conformance/test/` against the Rust release binary; every file must pass in full (with per-file timeouts and `--shard` support). Options: `--skip-build`, `--bin <path>`, `--only <file>`, `--repeat <n>`, `--shard <i>/<n>`.

The Rust kernel serves every route the contract lists (a unit test in `crates/kernel/src/server.rs` checks it). A route added to the contract first answers `501 {"error":"Rust 内核暂未实现此接口","code":"NOT_IMPLEMENTED"}`, after the same Host, Origin and token checks as every other route, until it has a handler; `openapi.yaml` declares no 501, so the conformance suite reports it as a failure. Where the Rust kernel knowingly answers differently from the legacy TypeScript kernel, `open-questions.md` lists it under "Rust kernel behaviour (differences from the frozen TypeScript baseline 5cd67ea)".

The suite never imports kernel or shared source (`test/independence.test.ts` fails if it does); it reads only the files in this folder.

Run time: the whole package takes about an hour when run one file after another; `FILE_SECONDS` in `scripts/kernel-rs.mjs` lists what each file takes on the Windows CI runner, and CI splits the files with `--shard`. The worker time-limit case of `flow-workers.test.ts` alone needs 30 seconds, because the kernel accepts no lower limit (open question 12).

## Coverage

Counted from the suite on this branch; the drift guard keeps it honest.

| | covered | total | notes |
|---|---|---|---|
| HTTP routes with at least one conformance case | 114 | 114 | 85 shared routes plus the rust-only ones: 13 world routes (`world-*.test.ts`), 9 local folder routes (`local-projects.test.ts`), the undo of a write-back (`local-write-back.test.ts`) and 6 organization routes (`org.test.ts`) |
| HTTP routes with a success case | 114 | 114 | plan, team, thread, delivery, recovery, plugin and workspace-command routes are reached through scripted supervisor and worker stubs (`flow-*.test.ts`); world routes through `world-*.test.ts`; local folder routes through `local-projects.test.ts`; organization routes through `org.test.ts` |
| `/api` routes refused without token / with a wrong token | 113 | 113 | one generic test walks every operation in `openapi.yaml` |
| Server events observed (and schema-checked) | 23 | 23 | 16 core events plus the rust-only ones: 5 world events (`world-*.test.ts`), `LOCAL_PROJECT_UPDATED` (`local-projects.test.ts`) and `ORG_UPDATED` (`org.test.ts`) |
| Client messages sent | 3 | 3 | |
| MCP tools listed and compared | 11 | 11 | tools are listed, not called |

Also checked: Host/Origin guard and CORS, WebSocket upgrade rules, a client resetting the connection during a handshake (the kernel stays up), resume snapshot semantics, ready file contents and mode, data directory and file modes (POSIX), `afsec:v1:` secrets at rest, restart on an existing database (with a granted source kept), upgrade of the version 4 and 6 databases older releases wrote (`legacy-db.test.ts`), other tools' config read only after consent for that source and never returned, static UI fallback, cache headers and both CSP headers, clean exit on `SIGTERM` (POSIX), a clean stop that exits within 5 s while a client holds an unused TCP connection, a kept-alive connection and a WebSocket. Not checked from outside: the exit with code 1 after an internal fault (see `uncovered.json`, `behaviour`).

### Members the contract cannot describe

`findOpaqueOpenApiMembers` in `scripts/contract/checks.mts` (run by `scripts/contract/drift.test.mjs`) reports properties in the frozen `openapi.yaml` whose schema has no concrete type (`any`/`unknown`). There is one: `changedFiles[]` of `GET /api/workspace/tree` (open question 10).

## Small world (Rust kernel only)

World and member profiles, a ledger with salaries and purchases, a catalog, equipment, the office layout and milestones.

- Types: `packages/shared/src/world.ts`, also used by the UI. `WORLD_ROUTES` and `WORLD_ERROR_CODES` there must match `world-operations.json` (checked by `scripts/contract/drift.test.mjs` via `checkWorldOperations` in `scripts/contract/checks.mts`).
- Operations: [`world-operations.json`](./world-operations.json), merged into `openapi.yaml` when frozen in D1 and maintained by hand since then, with `x-kernel: rust-only`, `x-source` and `x-events` (the events a success sends). Note: `x-kernel`, `x-source`, and `x-events` are not machine-checked after the D1 freeze; changes to them rely on code review.
- Events: `WORLD_PROFILE_UPDATED`, `MEMBER_PROFILE_UPDATED`, `LEDGER_APPENDED`, `WORLD_LAYOUT_UPDATED`, `WORLD_MILESTONE` (see `ws.md`).
- Salaries: one entry per task of a merged run, `gross = finalTier × payMultiplierPct` coins (100 per tier at 100 %), of which the treasury takes 20 % rounded down and the member the rest. `salary.payMultiplierPct` is the multiplier (工资系数, 50–300, whole percent) of the position the member held in the organization at the moment the entry was written, also when a later start pays a missed salary; 100 without a position. It is stored with the entry, so changing or removing the position never changes earlier entries. The multiplier is no permission: it applies whether or not `enforced` is on. The kernel always sends the field; it is optional in the schema because kernels before it do not, and absent means 100.
- Milestones: `MILESTONES` in `packages/shared/src/world.ts` and `crates/kernel/assets/world-milestones.json` are the same list (checked by `scripts/contract/drift.test.mjs`). They give badges, coins for the treasury and items, nothing that changes how work is dispatched, planned or reviewed. The badge a member wears (`pinnedBadge` of its profile) and the milestones the user has seen (`PUT /api/world/milestones/seen`, `WorldSnapshot.milestonesSeen`; stored as one `app_settings` row) are the kernel's, not the browser's, so emptying the browser's storage or a new port of the desktop app loses neither.
- Office layout: which cells furniture may stand on is `crates/kernel/assets/office-grid.json`, generated from the interface's floor plan by `node --experimental-strip-types scripts/contract/office-grid.mts --write` and compared with it by `scripts/contract/drift.test.mjs`; whoever changes `packages/ui/src/office3d/logic/officePlan.ts` or `blockedCells` runs it again.
- Text fields (world name, member display name, tone text, catchphrase, habit) are stored trimmed of leading and trailing whitespace; length limits apply to the trimmed value. Zero-width joiner (`U+200D`) is allowed only between emoji; when sanitising (`crates/kernel/src/world/validate.rs`), disallowed characters are stripped first (evaluating `U+200D` in context), then trimmed and truncated to the code-point limit, then stripped and trimmed once more so a trailing `U+200D` orphaned by truncation is removed. `habit` only steers what a member does while resting in the 3D office; it is never part of a prompt. A member `revision` rises on every real change, equipment included. `WorldSnapshot.ledgerHead` is the highest ledger id in the snapshot (0 when empty). A purchase answered with `duplicate: true` repeats the stored first response, whose `balances` a client must not use.
- All of it is additive, so `PROTOCOL_VERSION` stays 1. That relies on clients ignoring event types they do not know.
- Status: the Rust kernel serves all thirteen world routes and sends all five events. The `test/world-*.test.ts` files run when `AO_KERNEL_FEATURES` lists `world` (enabled by default). Money moves only after the kernel's start-up check of the ledger has run and found it sound: before that, or when the check finds the ledger corrupt, purchases answer `503 WORLD_LEDGER_CORRUPT` (the message says which of the two) and salaries wait for the next sound check; the routes that move no money keep working. A check that cannot run to the end (for example a locked database) is tried again in the background after about 5 s, 15 s and 60 s, then every 5 minutes, until one runs to the end; a check that finds the ledger corrupt is not retried.
- Session titles, the same in the Rust kernel and in the UI: `PATCH /api/sessions/{id}` and `POST /api/sessions` trim a `title` at both ends (the set `String.prototype.trim` uses: U+FEFF is trimmed, U+0085 is not), then refuse it with `400 INVALID_SESSION` when it is empty, contains a control character (category Cc: U+0000–U+001F, U+007F–U+009F, so line breaks and tabs too) or is longer than 100 Unicode code points; the trimmed title is stored. On `POST`, an absent title or one that trims to nothing still gets the default title. `crates/kernel/src/repo/session_title_cases.json` pins the rule.

## Git that does not answer (Rust kernel only)

The kernel believes only what a git command that exited with 0 has printed. One that exits with anything else, hits its time limit, is stopped, or cannot be started says nothing about the project, whatever its exit code usually means: a killed git exits with 1 as well. Every question is therefore put in a form whose "no" is printed too, in one module (`Answers` in `crates/kernel/src/worktree_answers.rs`; `scripts/git-answers.test.mjs` keeps others out). A "no" (there is none, it is not one) needs more than a "yes", because git also exits with 0 when it could not read what it was asked about: it counts only when the output has the sign listed for that "no" in the table at the top of the module, the witness listed there was read by the same question, and git complained of nothing beside it. The witness is what git had to find to be able to say "no": both commits for how they stand to each other, the commit `HEAD` is at for a name the kernel does not know. Of a commit the kernel knows from before no witness is enough: that git does not find it is told as "was in this project, and git does not find it now", with git's own words, never as "is not in this project". A line git prints to every command in the folder, because of the user's own settings, is no complaint, except in a repository that borrows its objects from another one. "No commit yet" is said of the whole project: no ref and no log leads to one. So a damaged branch is not "no commit yet", and a commit that cannot be read is not "no such commit". The one thing taken from the disk instead is that a folder is in no repository: no `.git` and no bare repository in it nor in any folder above it, each of which could be looked at. "Git is not installed" is said only when every folder of `PATH` could be looked at; otherwise the message names the one that could not. Nothing is retried, and a check that needs the answer refuses:

- Approving a plan (`POST /api/sessions/{id}/plan/approve`, and a plan that needs no approval): without the state of the project nothing is recorded as approved and nothing is dispatched. The error is a sentence for the user; the card stays `PENDING`, so the same approval can be given again. A plan that would have started at once is kept as a card, with an `ERROR` event. The same holds for a project no run can start on (the folder cannot be read, no Git project, no commit, not on a branch, the storage of a repository), and for one whose commit cannot be read.
- An approval is used up only by a run that starts. When no candidate could be made after it, the run ends `INTERRUPTED` with `interruptedPhase: PREPARING`: nobody was given any work, and `resume` begins it once the reason is put right.
- A run whose approval holds no baseline (`originalSha`) is never started.
- A folder work cannot start from ends the tasks with a `latestLine` that says which case it is (the folder is gone, it cannot be read, it is in no Git project, the project has no commit, the branch is at none though the project has a history, it is the storage of a repository), what to do next, and that the folder was not touched (`NoStart` in `crates/kernel/src/worktree.rs`). A Git that gave no answer is never told as one of these. No member is given the user's own folder instead.
- The review of a run: the check commands that could not be read block the run (`BLOCKED`, `INSUFFICIENT_EVIDENCE`) before any check or consent question; a check around which git was silent has no result; `preflight.unread` says that the empty lists of the plan mean nothing. Nothing is merged in any of these cases.
- A member's work whose changed files could not be read ends `FAILED`, not `NEEDS_REWORK`, and its work tree stays.

### Whether a result is merged

A result is merged exactly when its commit is in the history of the target branch. More commits after it, edits in the folder and a revert change nothing about that: the run is recorded `PUBLISHED` and paid. When the branch went on, the summary adds what is at its head under the names the result changed: which are as in the result, which are not, and which names are gone, without a reason (a moved file leaves its name too). "Changed back" is only said when every one is byte for byte as before; for a result that made new files that takes a branch whose files are all as before it. When Git does not say, nothing is added. A branch that was reset to before it, or has another history, does not have it, and it can be merged again. A squashed or picked copy is another commit and does not count.

A merge into the project ends in one of these ways (`Merge` in `crates/kernel/src/orchestrator/git_landing.rs`):

| End | Run | What is said |
|---|---|---|
| Merged | `PUBLISHED` | merged, and what failed after the merge, if anything |
| Refused before it began | `REVIEWED` | why |
| Failed, and the folder was looked at: nothing is half done | `REVIEWED` | why, and the lock files that are in the way |
| Cut off half way | `REVIEWED`, `mergeLeft: true` | which files, and how to put them right |
| Git did not say | `REVIEWED`, `mergeLeft: true` once the merge had begun | that it is not known whether it was merged |

`mergeLeft` stays with the run until a merge is carried out or a look after another one finds nothing half done; no later silence removes it. A delivery receipt that is not merged carries it as `mergeLeft: true`. While it is there, no text may ask the user to save or commit what is in the folder.

## Local folder projects (Rust kernel only)

A folder that is not a Git repository can be opened as a project through an internal copy (a private Git repository under `<data>/local/<id>/mirror`). The user's folder is only read, except by a write-back. `WRITE_BACK_READY` in `crates/kernel/src/local/work.rs` switches dispatching to such projects off as a whole.

- Types, routes and codes: `packages/shared/src/local-projects.ts`. `LOCAL_PROJECT_ROUTES` and `LOCAL_PROJECT_ERROR_CODES` must match `openapi.yaml` (`scripts/contract/drift.test.mjs`).
- Course: `POST …/inspect` (is it Git, can it be opened) → `POST /api/local-projects` with the user's consent to the copy → scan → copy → `READY`. Up to 10 000 files and 1 GiB import directly; up to 20 000 files and 2 GiB stop at `NEEDS_APPROVAL` with an `ask`; anything larger is `TOO_LARGE` and no answer lets it in.
- The answer to an `ask` (`POST …/answer`) is the user's: only the UI sends it, no MCP tool does, and members never get the session token. It is for one project at one folder and holds up to the size the `ask` told: a refresh or sync asks again when it finds more files or more bytes, and past the limits it is refused whatever was answered.
- Turns: every import, refresh, deletion and dispatch of a project holds one lock, against the other processes on the data folder too (`crates/kernel/src/local/lock.rs`). Refresh, deletion and an answer are refused with `LOCAL_PROJECT_IN_USE` while the lock is held or a run of the project has not reported its result.
- Planning reads the copy, never the user's folder, so nothing that was left out of the copy reaches a supervisor's working directory or code tools. The copy is brought up to date first; when that is not possible (a run is working on it, or the user has to be asked) a system message in the session says how old the copy is and why.
- One exception reads the user's folder: the project's own skills in `<folder>/.agenthub/skills`. The copy never holds `.agenthub`, and a skill reaches a prompt only after the user granted it to the project (`crates/kernel/src/orchestrator/skill_use.rs`).
- Git that does not answer (`GIT_NOT_RESPONDING`, `gitState: noAnswer`) is not Git that is missing (`GIT_MISSING`): in both cases nothing starts, and the first one says to try again. See "Git that does not answer".
- The next stage of a plan starts only while the previous stage's commit is the copy's `HEAD`, or is followed by nothing but this program's own syncs (known by their ids in `local_sync_commits`, not by their message).
- Write-back (`crates/kernel/src/local/publish.rs`): a result that passed its review goes into the user's folder first, from a journal that is on disk before anything is touched, then the copy moves to the same commit, then the journal is filed for an undo. It starts only from the user: at the end of a run whose plan they approved themself, or by `publish` / `overwrite` in `POST /api/sessions/{id}/recoveries/{runId}`. An approval of such a plan is refused without the `revisionCount` the user was shown, and the approval phrase in the chat ("确认方案") only points to the card: the card is where the user sees that their folder will be changed (`targetKind`, `targetName`, `targetPath` in its `planPayload`; also when the project cannot be looked up, then with `targetKind` alone). A plan that started without approval waits for that click; the result of a member named directly is not written back. All or nothing: a file the user changed too stops the whole write-back (`WRITEBACK_CONFLICT`), the run waits, and the user decides; `overwrite` replaces only the version they were shown and keeps it under `replaced/`. A file another program has open is `busy` (`WRITEBACK_FILE_BUSY`); one the user has no right to read is `failed` (`WRITEBACK_FAILED`) with a message that says so, never read-only or changed. Files the user changed elsewhere stay and are named (`userChangedElsewhere`), because the checks saw the version from before. Links and submodules a member made are refused.
- While a run waits to be written back, continued or ended, the copy does not move: no sync, refresh or new dispatch of that project (`LOCAL_PROJECT_IN_USE`), and `DELETE` answers `LOCAL_PROJECT_UNMERGED` unless it carries `discardUnmerged=true`.
- After a crash the next start reads the journals before anything else: if nobody touched the files, a cut-off write-back is carried through; otherwise what was written is put back and the run waits for the user (`completedAfterRestart`, `restored`). Files the user changed meanwhile keep their content and are named (`writeBack.kept`); what had to make room is copied first and its place told (`writeBack.rescued`), also when the write-back was carried through. `kept` and `rescued` are complete and stay on the record and in its `message` through every later try, restart, cancel or end of the run; only a file a later try did write leaves `kept`. `notRestored` is complete too.
- A file that cannot be read now is not taken for one the user changed: it counts as not put back (`unfinished` with `writeBack.notRestored`), the journal stays open, and it is tried again before the next dispatch, refresh, write-back, undo or `end`, and at the next start. A file that is gone was deleted by the user and stays deleted.
- Before every step in the user's folder the kernel checks that it still is the folder that was imported: not gone, and neither it nor a folder above it replaced by a link. If it is not, nothing is touched, the journal stays, and the user is told (`crates/kernel/src/local/registry.rs` `in_place`, `Writer::only_at`).
- Nothing the user gave up is carried through (`crates/kernel/src/local/settle.rs`). A write-back whose run was cancelled meanwhile, or no longer matches its approval, is taken back; one that was in the folder in full already stays, is told, and can be undone (`undoAvailable` with reason `CANCELLED`). An open journal is also ended, under the project's lock, before a sync or refresh, before the next write-back or undo, before the copy is deleted, and before `end`: `end` first puts back what is half written and is refused (`RECOVERY_CONFLICT`, naming the files if known) while that cannot be done. If the journal cannot be read, or the user's folder is gone, `end` is allowed and says so. While files cannot be put back, a sync, refresh and deletion are refused (`LOCAL_PROJECT_IN_USE`); a deletion that would lose the old contents of a journal nobody can end answers `LOCAL_PROJECT_UNMERGED` with their place first.
- Undo (`POST /api/sessions/{id}/deliveries/{runId}/undo`): the last 20 write-backs of a project, up to 30 days back. Files changed since are left alone (`undo.kept`). The copy gets a commit on top, so a next stage planned on the undone result is refused.
- The report lists what was left out by reason. Sensitive names come in one by one (`include`); larger files by raising `singleFileBytes` up to 200 MiB; links, cloud-only and unreadable files cannot be brought in from here.
- `volume` (file system, write-back, free space) is `unknown` / `null` until the kernel can tell; clients must not read "unknown" as "fine".

## Organization (Rust kernel only)

Positions with permissions and duties, departments, who holds which position, and reporting lines: `GET` and `PUT /api/org`, `GET /api/org/presets`, `GET /api/org/export`, `POST /api/org/check` and `/api/org/import`, `ORG_UPDATED`.

- Types, limits and codes: `packages/shared/src/org.ts`. It also describes a route that is not served yet (effective permissions); `openapi.yaml` lists only what is served, and `scripts/contract/drift.test.mjs` checks that those routes and codes are among the declared ones.
- The organization is read and replaced as a whole under one `revision`. 400 `INVALID_ORG` carries `path`, the refused field, next to `error` and `code`.
- The salary multiplier of a stored position changes only with the user's yes to that row, whatever way the write comes. A `PUT` lists the rows in `payChanges` (`positionId`, `from`, `to`); a missing row, a `from` that is not what is stored or a row that changes nothing is 409 `ORG_PAY_NOT_CONFIRMED` with the real differences in `payDifferences`, and nothing is stored. An import names them in `acceptPay` (below). Both take a position that is gone by its id but new under the same name for the same one. A position that is new has any multiplier in a `PUT`.
- Dispatch does not apply positions yet. So `enforced: true` is always 409 `ORG_NOT_READY`: the switch must not claim limits nobody checks. Once positions are applied, switching on must be the only change of its request and needs every error-level finding of `diagnostics` in `acknowledge`.
- Leading and planning do apply them, so only while the organization is enforced (限制生效时), which no release can be yet: creating a session, handing it to another supervisor, replanning a card and the routing rehearsal answer 409 `SUPERVISOR_NOT_PERMITTED` for a supervisor whose position may not lead; replanning answers 409 `ORG_NO_WORKERS` when nobody may be given a task. The card then waits as it did. A message, or the next stage of a plan, is refused with a `SYSTEM_EVENT` message in the session (and `ERROR` for a message). Naming the same supervisor again is not refused. Folding the conversation (`/compact`) does not ask. While nothing is enforced every answer is what it was.
- While limits are enforced, a run whose supervisor may not review it stops `BLOCKED` with its candidate kept, before the review or after it and before the merge: delivery reason `REVIEW_NOT_PERMITTED` (the position does not let him supervise or review) or `REVIEW_RANK` (he does not rank above everybody who worked on the run). It is one more reason to stop: consents, the granted checks and the ban on reviewing one's own work are asked as before, and a merge the user confirms himself does not ask positions.
- A run's stored record says how each of its tasks came to its member (`taskWays`) and, while positions are enforced, what the organization was when it began (`org`): [`process.md`](./process.md#sqlite-database).
- Only the user edits it, through the interface's session token. Members never get that token, no MCP tool and no scheduled task touches the organization, and no position can approve, merge, spend or write back for the user: there is no field for it, and unknown fields are refused.
- Export and import: a versioned file (`agentflagship-org-v1`) with rules, positions, departments and, unless left out, the assignments by member id; no `enforced`, no revision or times, nothing of a member's profile, connection or folders. An import takes two requests with the same file: the check stores nothing and answers with every change, each marked when it allows more than before; the import, sent only after the user confirmed, names the revision the check compared with and leaves `enforced` off. Salary multipliers are listed apart (`pay`) and change only in the rows the import names in `acceptPay`; the kernel compares these with what it finds itself and keeps every other row's multiplier in the same transaction. The file is untrusted: size, nesting, repeated and unknown fields are checked by the kernel, which is why it gets the text and not a parsed value.
- Position and department names are composed (NFC) before they are compared and stored, by the kernel and by the interface.
- `badgeShape` (positions, and the members who hold them) is the number of the shape on the badge, so positions are told apart without colour. The kernel hands the numbers out and keeps them in the `app_settings` row `org:badge-shapes:v1`, written in the transaction of the `PUT`: presets have 0 to 4, a position the user made the lowest free number from 5 to 36, one for each position there may be, so no two positions ever share one. A position keeps its number until it is deleted; then the number is free again. An organization saved before this existed gets its numbers in the stored order, the same on every read, and the next save writes them down. It is read only (a `PUT` that carries it is refused like any unknown field) and changes nothing about what a member may do.
- The templates (`crates/kernel/assets/org-presets.json`) equal the interface's fixture (`packages/ui/test/org-migration.test.ts`). They carry neither assignments nor `enforced`.

## Benchmark

`pnpm --filter @agent-office/kernel-conformance bench --out <path-without-extension>` measures a kernel from the outside, through the same launcher as the suite (so `AO_KERNEL_CMD` picks the kernel), and writes `<out>.json` (raw samples) and `<out>.md` (table). It is not part of `pnpm test`. Per run (default 3 runs):

- cold start: 10 starts, time from just before spawn until the ready file exists (polled every 2 ms), each on a fresh home;
- resident memory of the started process right after ready, and after the first code index build (Linux: `/proc/<pid>/status`; macOS: `ps`; Windows: `WorkingSet64` from PowerShell `Get-Process`, see `src/bench/process-info.ts`). With an `AO_KERNEL_CMD` that is a wrapper starting the real kernel as a child, this measures the wrapper;
- code index: a synthetic TypeScript project generated from a fixed seed (1200 files, 5.86 MiB, 170 389 lines, sha256 starting `a4aacf94b6df6e96`), indexed with `POST /api/repo/index {"force": true}` three times on the same kernel: the first build, then two forced rebuilds of the already indexed project;
- latency: 20 warm-up and 200 measured requests, one at a time, for `GET /api/health` (no database), `GET /api/sessions` (database) and `GET /api/repo/symbols/search` (full-text search over the code index).

`--render <file.json>` rewrites the Markdown from a stored JSON result. Options: `--runs`, `--starts`, `--requests`, `--warmup`, `--index-repeats`, `--note`, and `--no-index` for a kernel without `POST /api/repo/index` (no index builds, no code-index latency; the rows are left out). A relative `--out` resolves against the current directory, which is `packages/kernel-conformance` when the script runs through `pnpm --filter`; pass an absolute path to write under `docs/`.

The same benchmark on the three CI systems, together with the unpacked desktop app's start time, idle memory and size, comes from `.github/workflows/baseline.yml`. It runs only when a branch below `baseline/` is pushed or when started by hand, and keeps its results as build artifacts named `baseline-<os>`.

Rust kernel, stage 5: [`baseline/rust-kernel-stage5-linux-sandbox.md`](./baseline/rust-kernel-stage5-linux-sandbox.md); stage 5b: [`baseline/rust-kernel-stage5b-linux-sandbox.md`](./baseline/rust-kernel-stage5b-linux-sandbox.md); Windows local (stage 1 switch: debug at `0004093`, release at `fc2fcb3`): [`baseline/rust-kernel-stage1-switch-windows-local.md`](./baseline/rust-kernel-stage1-switch-windows-local.md), [`baseline/rust-kernel-stage1-switch-windows-local-release.md`](./baseline/rust-kernel-stage1-switch-windows-local-release.md); Windows local (D3a re-measurement, release at `fc2fcb3` & `8614842`): [`baseline/rust-kernel-stage1-d3-fc2fcb3-windows-local-release.md`](./baseline/rust-kernel-stage1-d3-fc2fcb3-windows-local-release.md), [`baseline/rust-kernel-stage1-d3-windows-local-release.md`](./baseline/rust-kernel-stage1-d3-windows-local-release.md). Rust kernel, stage 2: [`baseline/rust-kernel-stage2-linux-sandbox.md`](./baseline/rust-kernel-stage2-linux-sandbox.md); stage 3: [`baseline/rust-kernel-stage3-linux-sandbox.md`](./baseline/rust-kernel-stage3-linux-sandbox.md); stage 4: [`baseline/rust-kernel-stage4-linux-sandbox.md`](./baseline/rust-kernel-stage4-linux-sandbox.md). Almost all of the Rust kernel's cold start is the start-up CLI scan: the suite puts about 30 stub CLIs (node scripts) first on `PATH`, and each one found is probed with `--version` before the ready file is written (about 40 ms per start without them on the same machine). The scan stays before the ready signal because the default session's supervisor is the first installed CLI and `bootstrap` right after ready lists the scanned CLI store.

TypeScript kernel (removed in D1, frozen at `5cd67ea`; these files are history and are not re-measured). Baseline of the TypeScript kernel: [`baseline/typescript-kernel-linux-sandbox.md`](./baseline/typescript-kernel-linux-sandbox.md). A second file, [`baseline/typescript-kernel-built-linux-sandbox.md`](./baseline/typescript-kernel-built-linux-sandbox.md), measures the compiled kernel (`node --import tsx dist/index.js`, the way the desktop app starts it from a checkout) with one index build per run; compare a new kernel against that one for start-up. It was taken on a shared 4-core cloud Linux sandbox, not on a user machine; the load averages are in the file. The TypeScript kernel is started through `tsx`, so its start-up includes transpiling the kernel source. A forced rebuild of an already indexed project took about 20 times as long as the first build (about 90 s against 4.3 s); the likely cause is that deleting a file's old symbols removes their full-text rows one symbol at a time by an unindexed column. This is a measurement of current behaviour, not a target for the next kernel. Windows local baselines (source run via tsx at `0004093`, built kernel at `fc2fcb3`): [`baseline/typescript-kernel-stage1-switch-windows-local.md`](./baseline/typescript-kernel-stage1-switch-windows-local.md) and [`baseline/typescript-kernel-stage1-switch-windows-local-built.md`](./baseline/typescript-kernel-stage1-switch-windows-local-built.md).

### Stage 1 re-measurement (D3a, Windows, local)

The TypeScript kernel was removed in D1 and is not rebuilt; to bridge against the stored S0b Windows baselines from the same machine (`fc2fcb3`), we interleaved release-build measurements of `fc2fcb3` (before) and `8614842` (now, after SP1 and D1) in order `pre -> now -> now -> pre` (6 runs / 60 cold starts pooled per commit) and computed a same-day drift factor (`2211.62 / 1746.86 = 1.27`; because `|1.27 - 1| > 0.15`, the bridge to the TypeScript numbers is unreliable on this day). Full environment, stability readings, and breakdown are in [`baseline/stage1-d3-windows-local-comparison.md`](./baseline/stage1-d3-windows-local-comparison.md).

| Measure | TypeScript baseline (source) | Rust before (fc2fcb3, re-run) | Rust now (8614842) | Change | Regression? | Explanation |
|---|---|---|---|---|---|---|
| Cold start, ms | 1150.6 (p95 1307.13; `typescript-kernel-stage1-switch-windows-local-built.md`, `≈ 1461.3` on this day) | 2211.62 (p95 2802.27) | 351.63 (p95 421.82) | -84.1% | no (Rust vs Rust; TS bridge not judged, drift 1.27) | SP1: Windows CLI discovery no longer spawns `where.exe` (`find_binary_windows`, `crates/kernel/src/cli.rs:505`, commit `4b69be4`); TS measured at fc2fcb3 on the same machine |
| Resident memory after ready, MiB | 208 (p95 209.7; `typescript-kernel-stage1-switch-windows-local-built.md`) | 15.2 (p95 16.8) | 15.4 (p95 16.7) | +1.3% | no | TS measured at fc2fcb3 on the same machine |
| First code index build, ms | 5837 (p95 6282; `typescript-kernel-stage1-switch-windows-local-built.md`, `≈ 7413` on this day) | 1024 (p95 1167) | 980 (p95 1036) | -4.3% | no (Rust vs Rust; TS bridge not judged, drift 1.27) | TS measured at fc2fcb3 on the same machine |
| Forced re-index, ms | not measured (TS run used `--index-repeats 1`) | 1379 (p95 1560) | 1341 (p95 1576) | -2.8% | no | not investigated |
| Resident memory after first index, MiB | 260.6 (p95 261.1; `typescript-kernel-stage1-switch-windows-local-built.md`) | 23.2 (p95 23.5) | 22.3 (p95 22.7) | -3.9% | no | TS measured at fc2fcb3 on the same machine |
| Latency `GET /api/health`, ms | 15.364 (p95 16.063; `typescript-kernel-stage1-switch-windows-local-built.md`) | 15.435 (p95 16.227) | 15.436 (p95 16.137) | +0.0% | not judged (15.6 ms timer tick) | Windows 15.6 ms timer tick (S0b report section 4) |
| Latency `GET /api/sessions`, ms | 15.344 (p95 16.130; `typescript-kernel-stage1-switch-windows-local-built.md`) | 15.393 (p95 16.152) | 15.384 (p95 16.120) | -0.1% | not judged (15.6 ms timer tick) | Windows 15.6 ms timer tick (S0b report section 4) |
| Latency `GET /api/repo/symbols/search`, ms | 32.819 (p95 47.406; `typescript-kernel-stage1-switch-windows-local-built.md`) | 30.925 (p95 35.461) | 30.862 (p95 34.120) | -0.2% | not judged (15.6 ms timer tick) | Windows 15.6 ms timer tick (S0b report section 4) |
| Kernel stop through the desktop launcher, ms | none | 32 (max 70) | 20.5 (max 35) | -35.9% | no | not investigated |
| Release binary size, MiB | n/a | 21.29 (22,322,688 B) | 22.11 (23,180,800 B) | +3.8% | not judged | not investigated |
| Recovery matrix / AF09 / coverage / git_run / handoff_bench, passed of total | timing lines removed with the TS tests in D1 | not run | 23/23, 3/3 (AF09 stress: 30 samples, med 4133.5 ms, max 4834 ms), 8/8, 35/35, 2/2 (71/71) | — | no | not investigated (no AF15 scheduler test with the same label in Rust) |
| `full_cycle`, s | Windows CI: 100–155 s before containment, 13.5 s after K3 (other machine) | not run | 10.43 (max 10.63) | — | not judged | not investigated |
| Parity same / differs / missing | 146 / 45 / 10 (end of R5b) | — | 157 / 54 / 0 (total 211) | — | no | not investigated |
| CI wall time | Group A (2231fb5): `(whole run)` 33′47″, `verify (windows-2025)` 33′44″, `rust-kernel (windows-2025)` 7′11″ | Group B (post-S8, pre-D1): `(whole run)` 27′48″, `verify (windows-2025)` 27′28″, `rust-kernel (windows-2025)` 9′18″ | Group C (post-D1): `(whole run)` 17′07″, `verify (windows-2025)` 4′34″, `rust-kernel (windows-2025)` 10′11″ | — | not judged | not investigated |

## Next stage candidates

- Exercise the recovery action `dismiss` from the outside; the others (`resume`, `reassign`, `publish`, `prepare`, `end`) have cases in `flow-checkpoint.test.ts`, `flow-drills.test.ts`, `flow-review-integrity.test.ts` and `consent-runs.test.ts`.
- Settle the open questions, then add their cases.
