# Kernel interface contract

The Rust kernel (`crates/kernel`, binary `agentflagship-kernel`) is the default local server behind the desktop app; the TypeScript kernel (`packages/kernel`) remains available as a transition fallback (`AF_DESKTOP_KERNEL=ts` / `AO_KERNEL_MODE=ts`) until removal. This folder pins the kernel interface down, and `packages/kernel-conformance` checks any kernel process against it from the outside, over HTTP, WebSocket and stdio only.

## Files

| file | what | made how |
|---|---|---|
| [`openapi.yaml`](./openapi.yaml) | Every HTTP route (93: 92 under `/api`, plus the static UI; 8 of them `x-kernel: rust-only`, see "Small world"): method, path, token, path/query/header parameters, request body schema, success schemas per status, error statuses with their `code` values (`x-codes`) | **Generated** from `packages/kernel/src/server.ts`, the `register…Routes(app, …)` modules it calls, and the TypeScript types they return; the rust-only operations from `world-operations.json` |
| [`world-operations.json`](./world-operations.json) | The 8 small-world operations only the Rust kernel serves: method, path, parameters, request and response type names (exports of `packages/shared/src/world.ts`), error codes, events | written, read by the generator |
| [`ws/server-events.schema.json`](./ws/server-events.schema.json), [`ws/client-messages.schema.json`](./ws/client-messages.schema.json) | JSON Schema (2020-12) of the 19 server events (3 of them small-world events only the Rust kernel sends) and 3 client messages | **Generated** from `WsServerEvent` / `WsClientEvent` in `packages/shared/src/protocol.ts` |
| [`ws.md`](./ws.md) | Connecting, authentication, subscribe and resume semantics, ordering, which request causes which event | written |
| [`process.md`](./process.md) | argv, environment variables, ready signal, shutdown, data directory and file modes, SQLite schema and versions, secrets at rest, static UI and CSP, `--mcp-stdio`, CLI scanning | written |
| [`mcp-tools.json`](./mcp-tools.json) | `tools/list` of `--mcp-stdio`: names and input schemas | recorded from a run (see below) |
| [`platforms.md`](./platforms.md) | macOS / Windows / Linux requirements | written |
| [`open-questions.md`](./open-questions.md) | Behaviour that looks accidental; neither fixed nor frozen | written |
| [`parity.md`](./parity.md) | Parity ledger: every user-visible behaviour of the TypeScript kernel and its status in the Rust kernel | written |
| [`uncovered.json`](./uncovered.json) | Routes, events and process behaviour without a full conformance case, each with its reason | written, checked by `packages/kernel-conformance/test/contract-coverage.test.ts` |

The generated files must not be edited by hand. After changing a route, a returned type or the protocol:

```sh
pnpm --filter @agent-office/kernel exec tsx ../../scripts/contract/generate.mts --write
```

The generator lives in `scripts/contract/` (`generate.mts`, `type-schema.mts`, `yaml.mts`). `packages/kernel/test/kernel-contract-drift.test.ts` (part of `pnpm test`) fails while the generated files are stale or when the running app registers a route the contract lacks (or the reverse; operations marked `x-kernel: rust-only` are the only ones the TypeScript app need not register). `packages/kernel-conformance/test/contract-coverage.test.ts` (part of `pnpm test:kernel-rs` and `pnpm test:conformance`) fails when a route or event has neither a conformance case nor a reason in `uncovered.json`. Rust-only operations need a case or a reason like every other route.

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
pnpm --filter @agent-office/kernel-conformance test        # against this repo's default Rust kernel
AO_KERNEL_MODE=ts pnpm --filter @agent-office/kernel-conformance test  # against the TypeScript fallback kernel
```

Against another kernel binary:

```sh
AO_KERNEL_CMD='["/path/to/kernel"]' pnpm --filter @agent-office/kernel-conformance test
AO_KERNEL_CMD='["/path/to/kernel","--some-flag"]' AO_KERNEL_CWD=/path/to/workdir pnpm --filter @agent-office/kernel-conformance test
```

`AO_KERNEL_CMD` is a JSON array of argv, run without a shell. The suite appends `--ready-file <path>` (and `--mcp-stdio` for the MCP test) and sets, per test file, a fresh temp folder as `HOME`/`USERPROFILE` and `AGENT_OFFICE_WORKSPACE`, `PORT=0`, and a `PATH` that starts with stub programs for every AI CLI name, so no real CLI is found or run. Provider tests use a loopback fake endpoint; nothing leaves the machine. The kernel must therefore implement the ready file (see `process.md`).

### Optional cases

- `AO_KERNEL_FEATURES`: comma-separated list of optional behaviours the kernel under test has: `exit-when-stdin-closes` (see `process.md`), `world` (the small-world routes and events; without it `test/world-*.test.ts` are skipped; the TypeScript kernel does not have them), and `process-containment` (process-tree containment, exit confirmation and work-tree quarantine; without it `test/flow-containment*.test.ts` are skipped). When running against the default Rust kernel (neither `AO_KERNEL_CMD` nor `AO_KERNEL_MODE=ts` is set), all three are enabled by default. With `exit-when-stdin-closes`, `test/stdin-exit.test.ts` starts the kernel with a stdin pipe and `--exit-when-stdin-closes`, closes the pipe and expects exit code 0. Without it that case is skipped. The TypeScript kernel does not have the flag.
- `AO_KERNEL_CMD_B`: a second kernel, written like `AO_KERNEL_CMD`. With it, `test/cross-kernel-db.test.ts` lets each kernel write a session, a message, a memory, a consent and a sealed provider key, stops it, starts the other on the same home folder and checks it reads them all; it also compares `sqlite_master` (whitespace folded, planner statistics tables left out) from a fresh start of each. It needs Node's `node:sqlite`. Without it the file is skipped.

```sh
# TypeScript kernel as A, Rust kernel as B
AO_KERNEL_MODE=ts AO_KERNEL_CMD_B='["/abs/path/target/release/agentflagship-kernel"]' pnpm --filter @agent-office/kernel-conformance exec tsx --test test/cross-kernel-db.test.ts
```

## Rust kernel

`crates/kernel` (package and binary `agentflagship-kernel`) is the default Rust kernel implementation: full HTTP + WebSocket API (including the small-world routes), orchestration, usage/cost accounting, read-back and `oxc_parser` delivery checks, lock-file preflight and diff integrity blocks, process-tree containment with exit confirmation and work-tree quarantine (`crates/contain`), `--mcp-stdio`, and `--dev-ui`. The TypeScript kernel (`packages/kernel`) remains selectable via `AF_DESKTOP_KERNEL=ts` during the transition. Module map and how to add a route: [`crates/kernel/README.md`](../../crates/kernel/README.md).

```sh
cargo build --release -p agentflagship-kernel          # toolchain pinned in rust-toolchain.toml
target/release/agentflagship-kernel --ready-file /tmp/ready.json   # any folder only you can read
pnpm test:kernel-rs                                    # builds (release) and runs the suite against it
```

`pnpm test:kernel-rs` (`scripts/kernel-rs.mjs`) is not part of `pnpm test`. It runs each conformance file against the Rust binary as [`rust-kernel-progress.json`](./rust-kernel-progress.json) lists it: a file marked `pass` must pass with no failure and no skip, a file marked `not-yet` must not pass in full (when it starts passing, the script fails until the list is updated), and every file of the suite must be listed. Options: `--skip-build`, `--bin <path>`, `--only <file>`, `--repeat <n>`. It sets `AO_KERNEL_FEATURES` from the list's `features`; for `cross-kernel-db.test.ts` it runs the TypeScript kernel as A and the Rust binary as B.

A route the contract lists but the Rust kernel does not serve yet answers `501 {"error":"Rust 内核暂未实现此接口","code":"NOT_IMPLEMENTED"}` after the same Host, Origin and token checks as every other route. `openapi.yaml` declares no 501, so the suite reports such a route as a failure, which is what keeps those files `not-yet`. Where the Rust kernel knowingly answers differently from the TypeScript kernel, `open-questions.md` lists it under "Rust kernel differences".

The suite never imports kernel or shared source (`test/independence.test.ts` fails if it does); it reads only the files in this folder.

Run time on the Linux sandbox (4 cores, shared with other jobs): about 50 seconds for the whole package. `flow-workers.test.ts` alone takes about 35 seconds, 30 of them in the worker time-limit case (the kernel accepts no limit below 30 seconds, open question 12).

## Coverage

Counted from the suite on this branch; the drift guard keeps it honest.

| | covered | total | notes |
|---|---|---|---|
| HTTP routes with at least one conformance case | 93 | 93 | 85 shared routes plus the 8 rust-only world routes (`world-*.test.ts`) |
| HTTP routes with a success case | 93 | 93 | plan, team, thread, delivery, recovery, plugin and workspace-command routes are reached through scripted supervisor and worker stubs (`flow-*.test.ts`); world routes through `world-*.test.ts` |
| `/api` routes refused without token / with a wrong token | 92 | 92 | one generic test walks every operation in `openapi.yaml` |
| Server events observed (and schema-checked) | 19 | 19 | 16 core events plus the 3 rust-only world events (`world-*.test.ts`) |
| Client messages sent | 3 | 3 | |
| MCP tools listed and compared | 11 | 11 | tools are listed, not called |

Also checked: Host/Origin guard and CORS, WebSocket upgrade rules, a client resetting the connection during a handshake (the kernel stays up), resume snapshot semantics, ready file contents and mode, data directory and file modes (POSIX), `afsec:v1:` secrets at rest, restart on an existing database at schema version 6 (with a granted source kept), other tools' config read only after consent for that source and never returned, static UI fallback, cache headers and both CSP headers, clean exit on `SIGTERM` (POSIX), a clean stop that exits within 5 s while a client holds an unused TCP connection, a kept-alive connection and a WebSocket. Not checked from outside: the exit with code 1 after an internal fault (see `uncovered.json`, `behaviour`).

### Members the contract cannot describe

The generator reports properties whose TypeScript type is `any`/`unknown`. There is one: `changedFiles[]` of `GET /api/workspace/tree` (open question 10).

## Small world (Rust kernel only)

Stages 2 and 3 add world and member profiles, a ledger with salaries and purchases, a catalog and equipment. Only the Rust kernel serves them; the TypeScript kernel never will.

- Types: `packages/shared/src/world.ts`, also used by the UI. `WORLD_ROUTES` and `WORLD_ERROR_CODES` there must match `world-operations.json` (the generator checks).
- Operations: [`world-operations.json`](./world-operations.json), merged into `openapi.yaml` by the generator with `x-kernel: rust-only`, `x-source` and `x-events` (the events a success sends).
- Events: `WORLD_PROFILE_UPDATED`, `MEMBER_PROFILE_UPDATED`, `LEDGER_APPENDED` (see `ws.md`).
- Text fields (world name, member display name, tone text, catchphrase) are stored trimmed of leading and trailing whitespace; length limits apply to the trimmed value. Zero-width joiner (`U+200D`) is allowed only between emoji; when sanitising (`crates/kernel/src/world/validate.rs`), disallowed characters are stripped first (evaluating `U+200D` in context), then trimmed and truncated to the code-point limit, then stripped and trimmed once more so a trailing `U+200D` orphaned by truncation is removed. A member `revision` rises on every real change, equipment included. `WorldSnapshot.ledgerHead` is the highest ledger id in the snapshot (0 when empty). A purchase answered with `duplicate: true` repeats the stored first response, whose `balances` a client must not use.
- All of it is additive, so `PROTOCOL_VERSION` stays 1. That relies on clients ignoring event types they do not know.
- Status: the Rust kernel serves all eight world routes and sends all three events. The `test/world-*.test.ts` files run when `AO_KERNEL_FEATURES` lists `world` (the Rust kernel's progress file does); their status is in `rust-kernel-progress.json`. Money moves only after the kernel's start-up check of the ledger has run and found it sound: before that, or when the check finds the ledger corrupt, purchases answer `503 WORLD_LEDGER_CORRUPT` (the message says which of the two) and salaries wait for the next sound check; the routes that move no money keep working. A check that cannot run to the end (for example a locked database) is tried again in the background after about 5 s, 15 s and 60 s, then every 5 minutes, until one runs to the end; a check that finds the ledger corrupt is not retried.
- Session titles, the same in both kernels and in the UI: `PATCH /api/sessions/{id}` and `POST /api/sessions` trim a `title` at both ends (the set `String.prototype.trim` uses: U+FEFF is trimmed, U+0085 is not), then refuse it with `400 INVALID_SESSION` when it is empty, contains a control character (category Cc: U+0000–U+001F, U+007F–U+009F, so line breaks and tabs too) or is longer than 100 Unicode code points; the trimmed title is stored. On `POST`, an absent title or one that trims to nothing still gets the default title. `crates/kernel/src/repo/session_title_cases.json` pins the rule for both kernels.
- The generator in `scripts/contract/` reads `world-operations.json` together with the TypeScript kernel routes.

## Benchmark

`pnpm --filter @agent-office/kernel-conformance bench --out <path-without-extension>` measures a kernel from the outside, through the same launcher as the suite (so `AO_KERNEL_CMD` picks the kernel), and writes `<out>.json` (raw samples) and `<out>.md` (table). It is not part of `pnpm test`. Per run (default 3 runs):

- cold start: 10 starts, time from just before spawn until the ready file exists (polled every 2 ms), each on a fresh home;
- resident memory of the started process right after ready, and after the first code index build (Linux: `/proc/<pid>/status`; macOS: `ps`; Windows: `tasklist`; only the Linux branch has been run). With an `AO_KERNEL_CMD` that is a wrapper starting the real kernel as a child, this measures the wrapper;
- code index: a synthetic TypeScript project generated from a fixed seed (1200 files, 5.86 MiB, 170 389 lines, sha256 starting `a4aacf94b6df6e96`), indexed with `POST /api/repo/index {"force": true}` three times on the same kernel: the first build, then two forced rebuilds of the already indexed project;
- latency: 20 warm-up and 200 measured requests, one at a time, for `GET /api/health` (no database), `GET /api/sessions` (database) and `GET /api/repo/symbols/search` (full-text search over the code index).

`--render <file.json>` rewrites the Markdown from a stored JSON result. Options: `--runs`, `--starts`, `--requests`, `--warmup`, `--index-repeats`, `--note`, and `--no-index` for a kernel without `POST /api/repo/index` (no index builds, no code-index latency; the rows are left out).

Rust kernel, stage 2: [`baseline/rust-kernel-stage2-linux-sandbox.md`](./baseline/rust-kernel-stage2-linux-sandbox.md); stage 3: [`baseline/rust-kernel-stage3-linux-sandbox.md`](./baseline/rust-kernel-stage3-linux-sandbox.md); stage 4: [`baseline/rust-kernel-stage4-linux-sandbox.md`](./baseline/rust-kernel-stage4-linux-sandbox.md). Almost all of the Rust kernel's cold start is the start-up CLI scan: the suite puts about 30 stub CLIs (node scripts) first on `PATH`, and each one found is probed with `--version` before the ready file is written (about 40 ms per start without them on the same machine). The scan stays before the ready signal because the default session's supervisor is the first installed CLI and `bootstrap` right after ready lists the scanned CLI store.

Baseline of the TypeScript kernel: [`baseline/typescript-kernel-linux-sandbox.md`](./baseline/typescript-kernel-linux-sandbox.md). A second file, [`baseline/typescript-kernel-built-linux-sandbox.md`](./baseline/typescript-kernel-built-linux-sandbox.md), measures the compiled kernel (`node --import tsx dist/index.js`, the way the desktop app starts it from a checkout) with one index build per run; compare a new kernel against that one for start-up. It was taken on a shared 4-core cloud Linux sandbox, not on a user machine; the load averages are in the file. The TypeScript kernel is started through `tsx`, so its start-up includes transpiling the kernel source. A forced rebuild of an already indexed project took about 20 times as long as the first build (about 90 s against 4.3 s); the likely cause is that deleting a file's old symbols removes their full-text rows one symbol at a time by an unindexed column. This is a measurement of current behaviour, not a target for the next kernel.

## Next stage candidates

- Exercise the recovery actions other than `resume` (`publish`, `end`, `reassign`, `prepare`, `dismiss`) and a manual delivery check that is not a duplicate.
- Settle the open questions, then add their cases.
