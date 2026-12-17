# agentflagship-kernel (Rust)

Stage 3 of the Rust kernel: a process that starts, publishes the ready file, enforces the local
access rules, opens and migrates the same SQLite database as the TypeScript kernel, serves the
session, message, consent and CLI store part of the HTTP + WebSocket API, and runs child
processes, terminals and git work trees through one process layer. The TypeScript kernel (`packages/kernel`)
is still the one the desktop app starts. The interface both must follow is in
[`docs/kernel-contract`](../../docs/kernel-contract/README.md); the conformance suite in
`packages/kernel-conformance` checks it from the outside.

## Build, run, test

```sh
cargo build --release -p agentflagship-kernel
target/release/agentflagship-kernel --ready-file <path> [--exit-when-stdin-closes]
cargo fmt --all --check
cargo clippy --all-targets -- -D warnings
cargo test -p agentflagship-kernel
pnpm test:kernel-rs        # conformance files listed in docs/kernel-contract/rust-kernel-progress.json
```

The toolchain is pinned in `rust-toolchain.toml`. Environment variables and arguments are the
ones in [`process.md`](../../docs/kernel-contract/process.md). The crate forbids `unsafe` code.

## Module map

| module | what it does |
|---|---|
| `main.rs` | arguments, environment checks, start-up order, ready file, signals, stdin watch, panic policy, shutdown deadlines |
| `server.rs` | shared state (`AppState`), WebSocket hub and subscription/resume, the request pipeline (Host/Origin guard, CORS, bearer token, common headers), body limits, JSON helpers, the list of contract operations, 404/501 fallbacks, router |
| `routes.rs` | the `/api` handlers this stage serves; typed request structs |
| `access.rs` | allowed hosts and origins, session token, constant-time token check |
| `error.rs` | `ApiError` and the `{"error","code"}` body; 500 is generic, the detail goes to the log |
| `logging.rs` | JSON-lines log in `<data>/logs`, rotation, redaction of secrets |
| `db.rs` | opening `history.db`, pragmas, migrations 1–6 (`sql/*.sql`, same DDL as the TypeScript kernel), newer-version refusal, backup before upgrade, the database thread (`Db::call`) |
| `repo.rs` | reads and writes of sessions, messages, timeline, memories, providers, consent, drafts, attachments, context packs, managed runs; JSON built in the TypeScript field order |
| `history.rs` | history search (tokens, date hints, FTS then LIKE, scoring, excerpts) and message detail |
| `uploads.rs` | streamed multipart uploads with size/count limits, stored names, previews, download lookup |
| `secret.rs` | `secret.key` and the `afsec:v1:` AES-256-GCM sealing of provider keys; masking |
| `cli.rs` | scan for AI CLIs on `PATH` and known folders, `--version` probe, the agent list |
| `process/` | the one place that starts children: program resolution (`resolve.rs`, Windows PATHEXT and npm shims), `cmd.exe` quoting (`windows_cmd.rs`), the worker environment (`env.rs`), process-group signals (`group.rs`), bounded UTF-8 output (`output.rs`), `Spec`/`run`/`spawn`, stop with grace and group kill, the registry stopped on shutdown |
| `pty.rs` | worker terminals (`portable-pty`): create, write, resize, pause, stop, exit, scrollback; output becomes `PTY_DATA` |
| `install.rs` | `POST /api/cli-store/{id}/install`: install policy, progress events, rescan |
| `consent.rs` | workspace command approvals (hash, records, routes, running approved package scripts) and the consent-gated local relay routes |
| `worktree.rs` | git work trees per thread (see below) |
| `sources.rs` | the fixed catalog of other tools' config sources for `/api/external-sources` |
| `ui.rs` | static UI files with the Content-Security-Policy and cache rules |
| `fsutil.rs` | owner-only folders and files, private atomic writes |
| `util.rs` | ids, time, small text helpers |

All SQLite work runs on one dedicated thread (`Db::call` sends a closure and awaits its answer), so
no query blocks the async runtime.

## Child processes

Never use `std::process` or `tokio::process` outside `process/`. Build a `process::Spec`
(program and argv, working folder, `Env::Worker` patch or `Env::Exact`, time limit, output
capture or stream) and call `process::run` or `process::spawn`; terminals use `pty::PtyManager`.
The rules (no shell, Windows shims, groups, stop, limits) are platforms.md items 19–25.

## Git work trees

`worktree::Worktrees` keeps one work tree per thread at `<data>/worktrees/<session>/<thread>` on
branch `agentoffice/<thread>`, mirroring `packages/kernel/src/pty/worktree-manager.ts`:

- `prepare` validates both ids (`[A-Za-z0-9_-]+`), replaces a leftover work tree and branch, adds
  the work tree from `HEAD` (or from an explicit base commit, checked with
  `rev-parse --verify --end-of-options <ref>^{commit}`, without shared folders or setup), links
  shared dependency folders (`node_modules`, `.venv`, … and `worktree.sharedDirs`, never outside
  the workspace or into `.git`) and hides them in `info/exclude`. Setup commands from
  `.agentoffice.json` need an approval of their exact text (`consent.rs`); without it the work
  tree is removed again. Approved ones run without a shell.
- A folder that is not a git repository with a commit is used as it is.
- `cleanup`, `cleanup_session` and `prune_stale` remove work trees, branches and stale session
  folders, and never touch a path outside `<data>/worktrees`. The kernel prunes on start and when
  a session is deleted.
- All git calls go through `worktree::git` (fixed argv, 15 s, `core.fsmonitor=false`); `worktree`
  and `branch` commands are serialized per common git folder.

## Adding a route

1. Find the operation in `docs/kernel-contract/openapi.yaml`. Every route the Rust kernel serves
   must be an operation there; the kernel must not invent routes. If the contract has to change,
   that is a contract change, not a kernel change: stop and discuss it first. A unit test in
   `server.rs` checks that `CONTRACT_OPERATIONS` matches `openapi.yaml`.
2. Read the TypeScript handler (`packages/kernel/src/server.ts` and what it calls) for status
   codes, error messages and codes, field order and events.
3. Add a typed request struct (`#[derive(Deserialize)]`, `#[serde(rename_all = "camelCase")]`,
   `Option` fields) and parse with `server::parse_json(bytes, message, code)`, so a malformed body
   is a 400 with the route's code. Read bodies with `server::read_body` and a limit.
4. Put SQL in `repo.rs` (or a module of its own) as a function that takes `&Connection`; call it
   from the handler with `state.db.call(move |conn| ...)`.
5. Register the handler in `routes::api`. The access checks run before it in `server::pipeline`;
   do not repeat them.
6. Broadcast the same WebSocket events as the TypeScript kernel through `state.hub`.
7. Run the conformance file that covers the route against the release build and update
   `docs/kernel-contract/rust-kernel-progress.json` (a `not-yet` file that now passes must be
   moved to `pass`, or `pnpm test:kernel-rs` fails). Where you knowingly differ from the
   TypeScript kernel, add a line under "Rust kernel differences" in `open-questions.md`.

A contract operation without a handler answers `501 NOT_IMPLEMENTED` after the access checks.
Never answer a route with a made-up result to make a test pass: serve it honestly, or leave it
at 501.

## Crates

`tokio`, `axum` (HTTP/1 and WebSocket), `hyper` (the bare "Rejected" upgrade answer),
`futures-util` (splitting a WebSocket into reader and writer), `portable-pty` (terminals, from
the wezterm project), `nix` (POSIX only: process-group signals; the version `portable-pty` already
uses), `shell-words` (splitting approved setup commands into argv without a shell), `rusqlite` (bundled SQLite with
FTS5), `serde`/`serde_json`, `aes-gcm`, `sha2`, `subtle`, `base64`, `getrandom` (secrets and the
token), `chrono` (local time for history time text and date hints). License: MIT.
