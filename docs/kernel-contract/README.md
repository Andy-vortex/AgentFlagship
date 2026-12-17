# Kernel interface contract

The kernel (`packages/kernel`) is the local server behind the desktop app. It is going to be reimplemented in another language behind the same interface. This folder pins that interface down, and `packages/kernel-conformance` checks any kernel process against it from the outside, over HTTP, WebSocket and stdio only.

## Files

| file | what | made how |
|---|---|---|
| [`openapi.yaml`](./openapi.yaml) | Every HTTP route (85: 84 under `/api`, plus the static UI): method, path, token, path/query/header parameters, request body schema, success schemas per status, error statuses with their `code` values (`x-codes`) | **Generated** from `packages/kernel/src/server.ts`, the `register…Routes(app, …)` modules it calls, and the TypeScript types they return |
| [`ws/server-events.schema.json`](./ws/server-events.schema.json), [`ws/client-messages.schema.json`](./ws/client-messages.schema.json) | JSON Schema (2020-12) of the 16 server events and 3 client messages | **Generated** from `WsServerEvent` / `WsClientEvent` in `packages/shared/src/protocol.ts` |
| [`ws.md`](./ws.md) | Connecting, authentication, subscribe and resume semantics, ordering, which request causes which event | written |
| [`process.md`](./process.md) | argv, environment variables, ready signal, shutdown, data directory and file modes, SQLite schema and versions, secrets at rest, static UI and CSP, `--mcp-stdio`, CLI scanning | written |
| [`mcp-tools.json`](./mcp-tools.json) | `tools/list` of `--mcp-stdio`: names and input schemas | recorded from a run (see below) |
| [`platforms.md`](./platforms.md) | macOS / Windows / Linux requirements | written |
| [`open-questions.md`](./open-questions.md) | Behaviour that looks accidental; neither fixed nor frozen | written |
| [`uncovered.json`](./uncovered.json) | Routes, events and process behaviour without a full conformance case, each with its reason | written, checked by the drift guard |

The generated files must not be edited by hand. After changing a route, a returned type or the protocol:

```sh
pnpm --filter @agent-office/kernel exec tsx test/support/contract/generate.ts --write
```

`packages/kernel/test/kernel-contract-drift.test.ts` (part of `pnpm test`) fails while they are stale, when the running app registers a route the contract lacks (or the reverse), and when a route or event has neither a conformance case nor a reason in `uncovered.json`.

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
pnpm --filter @agent-office/kernel-conformance test        # against this repo's TypeScript kernel
```

Against another kernel binary:

```sh
AO_KERNEL_CMD='["/path/to/kernel"]' pnpm --filter @agent-office/kernel-conformance test
AO_KERNEL_CMD='["/path/to/kernel","--some-flag"]' AO_KERNEL_CWD=/path/to/workdir pnpm --filter @agent-office/kernel-conformance test
```

`AO_KERNEL_CMD` is a JSON array of argv, run without a shell. The suite appends `--ready-file <path>` (and `--mcp-stdio` for the MCP test) and sets, per test file, a fresh temp folder as `HOME`/`USERPROFILE` and `AGENT_OFFICE_WORKSPACE`, `PORT=0`, and a `PATH` that starts with stub programs for every AI CLI name, so no real CLI is found or run. Provider tests use a loopback fake endpoint; nothing leaves the machine. The kernel must therefore implement the ready file (see `process.md`).

The suite never imports kernel or shared source (`test/independence.test.ts` fails if it does); it reads only the files in this folder.

Run time on the Linux sandbox (4 cores, shared with other jobs): about 25 seconds for the whole package, most of it kernel start-ups (eleven kernel processes and one MCP process).

## Coverage

Counted from the suite on this branch; the drift guard keeps it honest.

| | covered | total | notes |
|---|---|---|---|
| HTTP routes with at least one conformance case | 84 | 85 | missing: `PATCH /api/sessions/{id}/plugins` (open question 2, no plugin fixture yet) |
| HTTP routes with a success case | 72 | 85 | the 12 others with a case are listed under `successNotReached` in `uncovered.json`: plan, team, thread, delivery and recovery routes that need a real supervisor plan or managed run, and deciding or revoking a workspace command record, which only a managed run creates |
| `/api` routes refused without token / with a wrong token | 84 | 84 | one generic test walks every operation in `openapi.yaml` |
| Server events observed (and schema-checked) | 9 | 16 | not observed: `THREAD_HANDOFF`, `BATCH_REVIEW_UPDATED`, `MESSAGE_UPDATED`, `MESSAGE_STREAM_DELTA`, `THREAD_UPDATED`, `PTY_DATA`, `ERROR` (need a scripted supervisor/worker CLI) |
| Client messages sent | 3 | 3 | |
| MCP tools listed and compared | 11 | 11 | tools are listed, not called |

Also checked: Host/Origin guard and CORS, WebSocket upgrade rules, a client resetting the connection during a handshake (the kernel stays up), resume snapshot semantics, ready file contents and mode, data directory and file modes (POSIX), `afsec:v1:` secrets at rest, restart on an existing database at schema version 6 (with a granted source kept), other tools' config read only after consent for that source and never returned, static UI fallback, cache headers and both CSP headers, clean exit on `SIGTERM` (POSIX). Not checked from outside: the exit with code 1 after an internal fault (see `uncovered.json`, `behaviour`).

### Members the contract cannot describe

The generator reports properties whose TypeScript type is `any`/`unknown`. There is one: `changedFiles[]` of `GET /api/workspace/tree` (open question 10).

## Benchmark

`pnpm --filter @agent-office/kernel-conformance bench --out <path-without-extension>` measures a kernel from the outside, through the same launcher as the suite (so `AO_KERNEL_CMD` picks the kernel), and writes `<out>.json` (raw samples) and `<out>.md` (table). It is not part of `pnpm test`. Per run (default 3 runs):

- cold start: 10 starts, time from just before spawn until the ready file exists (polled every 2 ms), each on a fresh home;
- resident memory of the started process right after ready, and after the first code index build (Linux: `/proc/<pid>/status`; macOS: `ps`; Windows: `tasklist`; only the Linux branch has been run). With an `AO_KERNEL_CMD` that is a wrapper starting the real kernel as a child, this measures the wrapper;
- code index: a synthetic TypeScript project generated from a fixed seed (1200 files, 5.86 MiB, 170 389 lines, sha256 starting `a4aacf94b6df6e96`), indexed with `POST /api/repo/index {"force": true}` three times on the same kernel: the first build, then two forced rebuilds of the already indexed project;
- latency: 20 warm-up and 200 measured requests, one at a time, for `GET /api/health` (no database), `GET /api/sessions` (database) and `GET /api/repo/symbols/search` (full-text search over the code index).

`--render <file.json>` rewrites the Markdown from a stored JSON result. Options: `--runs`, `--starts`, `--requests`, `--warmup`, `--index-repeats`, `--note`.

Baseline of the TypeScript kernel: [`baseline/typescript-kernel-linux-sandbox.md`](./baseline/typescript-kernel-linux-sandbox.md). It was taken on a shared 4-core cloud Linux sandbox, not on a user machine; the load averages are in the file. The TypeScript kernel is started through `tsx`, so its start-up includes transpiling the kernel source. A forced rebuild of an already indexed project took about 20 times as long as the first build (about 90 s against 4.3 s); the likely cause is that deleting a file's old symbols removes their full-text rows one symbol at a time by an unindexed column. This is a measurement of current behaviour, not a target for the next kernel.

## Next stage candidates

- A scripted supervisor stub that prints a plan in the real CLI output format would reach the 10 routes and 7 events still listed in `uncovered.json`.
- Settle the open questions, then add their cases.
