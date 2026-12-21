# Kernel process contract

How a kernel is started, tells its launcher that it is ready, stores data, and stops. Everything here is read from the TypeScript kernel (`packages/kernel/src`) and the desktop launcher (`packages/desktop/src/kernel-manager.ts`); file and line references point there. A second implementation must behave the same way unless a line says "may".

## Launch

The desktop app starts the Rust kernel binary directly (`crates/kernel`, built with `cargo build --release -p agentflagship-kernel`, packaged under `resources/kernel/agentflagship-kernel[.exe]` or run in development from `target/release/agentflagship-kernel[.exe]` / `AF_KERNEL_BIN`) as `<kernel> --ready-file <path> [--exit-when-stdin-closes]`, with any `cwd`. It has no Node IPC channel, so the desktop launcher uses `--ready-file` (the former TypeScript kernel in `packages/kernel`, launched via `node` with an IPC channel, was removed in Stage 1).

### Arguments

| argument | meaning |
|---|---|
| (none) | HTTP + WebSocket server mode. |
| `--ready-file <path>` or `--ready-file=<path>` | After the server listens, write the ready message (below) to `<path>`. Added in protocol version 1; see "Ready signal". |
| `--dev-ui` | Web development mode: also allow the Vite origin `http://{127.0.0.1,localhost}:5173`, do not send the IPC ready message, and write the token instead to a new owner-only file `af-dev-*/session` under the OS temp folder, removed on exit. Not used by the desktop app. |
| `--mcp-stdio` | MCP server on stdin/stdout instead of HTTP (see "MCP stdio mode"). All other arguments are ignored. |
| `--exit-when-stdin-closes` | Optional; the Rust kernel has it, the TypeScript kernel does not. When stdin reaches end of file (the launcher closed the pipe or died), shut down as on `SIGTERM` and exit 0. It is the portable stand-in for the Node IPC `disconnect` rule below: a launcher that starts the kernel with a stdin pipe and this flag needs no IPC channel to stop an orphaned kernel. Without the flag stdin is not read. The suite tests it only when `AO_KERNEL_FEATURES` lists `exit-when-stdin-closes` (see README.md). |
| `--version` | Rust kernel only: print the version and exit 0. |

Both kernels support `--dev-ui` (`dev-ui.test.ts`). The Rust kernel serves `--mcp-stdio` (differences in open-questions.md). Unknown arguments are ignored by both kernels.

### Environment variables the kernel reads

| variable | used for |
|---|---|
| `PORT` | Port to listen on. Unset or empty: 3001 (`DEFAULT_KERNEL_PORT`). `0` picks a free port; the chosen port is in the ready message. |
| `HOST`, `AGENT_OFFICE_HOST` | Accepted only as `127.0.0.1` or `localhost`; anything else makes start-up fail ("内核只允许本机回环监听"). The listener is always `127.0.0.1`. |
| `AGENT_OFFICE_WORKSPACE` | Default workspace (project folder) for the default session. Falls back to `INIT_CWD`, then the process cwd. |
| `INIT_CWD` | See above (set by npm/pnpm). |
| `AGENT_OFFICE_UI_DIST` | Folder with the built UI. When it holds `index.html`, the kernel serves it (see "Static UI"). |
| `HOME` (POSIX) / `USERPROFILE` (Windows) | Through `os.homedir()`: the data directory is `<home>/.agenthub`; the CLI scanner also looks in folders under home. |
| `PATH` | Where the CLI scanner looks for AI CLIs (see "CLIs"). |
| `APPDATA` (Windows) | The scanner also looks in `%APPDATA%\npm`. |
| `SYSTEMROOT` | Passed on to review and preflight child processes on Windows. |
| `ANTHROPIC_MODEL`, `OPENAI_MODEL`, `ANTIGRAVITY_MODEL`, `GROK_MODEL`, `KIMI_MODEL` | Default model names shown for those CLIs when their own config files name none. |
| `AF_UNIT_PRICES` | Optional JSON price table for cost accounting (`packages/kernel/src/supervisor/accounting.ts`). |
| `AF_SHADOW_DIFF` | `0` turns off split diff review blocks (`packages/kernel/src/supervisor/coverage.ts`). |

Variables the kernel itself uses (`HOST`, `PORT`, `AGENT_OFFICE_*`, `AF_*`, `ELECTRON_RUN_AS_NODE`, Node IPC variables) are removed from the environment of worker CLIs (`packages/kernel/src/pty/worker-env.ts`); everything else, including the user's API keys and proxies, is passed on.

## Ready signal

Once the HTTP server listens, the kernel publishes one message:

```json
{"type":"kernel-ready","port":<integer>,"token":"<43 characters of base64url>"}
```

- `token` is 32 random bytes as base64url (no padding), new on every start (`packages/kernel/src/local-access.ts`). The desktop app checks it against `^[A-Za-z0-9_-]{43}$` and checks that `port` is the port it asked for.
- Over Node IPC (`process.send`) when the kernel has an IPC channel and `--dev-ui` is not given. This is what the desktop app uses and it is unchanged.
- To the `--ready-file` path when given, in any mode except `--mcp-stdio`. The file is written next to its final path with mode `0600` and then renamed into place, so a reader sees no file or the whole JSON (`packages/kernel/src/ready-file.ts`). The path's folder must exist; the kernel neither creates nor deletes it. On Windows the mode bits do not apply: choose a folder only the user can read.
- Why a flag and not an environment variable: the kernel passes most of its environment on to CLIs and the MCP child; a flag stays with the kernel, and `index.ts` already reads its modes from argv.
- The launcher should then call `GET /api/health` with the token until it answers 200 (the desktop app polls for up to 15 s).

## Shutdown

- `SIGINT` or `SIGTERM`: stop orchestration, close every WebSocket, close the HTTP server and the database, exit with code 0.
- Shutdown completes in bounded time and does not wait for clients to close their connections. Requests already being answered get a short grace (TypeScript kernel 2 s, `packages/kernel/src/http-shutdown.ts`; the Rust kernel gives the HTTP server 3 s); then every connection still open, including one that never sent a request (browsers keep one after a page load) and an idle keep-alive one, and every WebSocket are closed from the kernel's side. `test/shutdown-idle-connection.test.ts` expects exit 0 within 5 s with such connections open.
- When started with an IPC channel (and not `--dev-ui`), losing the parent (`disconnect`) has the same effect. With `--exit-when-stdin-closes`, end of file on stdin has the same effect.
- On Windows the Rust kernel treats Ctrl-C and Ctrl-Break (console control events) like `SIGINT`/`SIGTERM` and exits 0. The close steps (sockets, HTTP server, database) have 5 s; if they take longer the Rust kernel exits 1.
- The desktop app sends `SIGTERM` and `SIGKILL`s after 3 s. On Windows `child.kill()` ends the process at once, so none of the clean-up above runs; the database relies on SQLite's WAL recovery.
- An uncaught exception or an unhandled promise rejection is fatal (`packages/kernel/src/fatal-exit.ts`): the kernel logs it (with the session token and any `Bearer …` value masked), runs the same close steps as a signal (orchestration, sockets, HTTP server, database) for at most 5 s, and exits with code **1**. A second fatal error while closing exits at once with code 1. The desktop app treats an unexpected exit as a crash and starts the kernel again with a bounded restart policy (`packages/desktop/src/kernel-restart.ts`); a new start has a new port, token and ready message, and clients must reconnect.
- Ordinary failures (a provider that cannot be reached, a CLI that is missing or exits non-zero, a file that disappears, a WebSocket client that goes away) must be handled where they happen and must not reach the process-level handlers; only programming errors should end the process. A second implementation must keep this split: exit non-zero on a real internal fault, stay up on ordinary failures.
- A failure during start-up is logged and ends the process with code 1.
- The Rust kernel also stops every child process group and terminal it started (polite signal, 1.5 s grace, forced kill of the whole group) within 3 s of a signal, end of stdin or a fatal error, before it closes the database (platforms.md items 22 and 25).
- After those stops, and before the database is closed, the Rust kernel waits once more, for at most 2 s, for the workers it asked to stop to record their exits (the attempt's `exitedAt`, which recovery needs before it offers a resume). The first 2 s wait right after the stop request can end before a stopped worker has exited (on Windows the grace alone is 1.5 s); without this second wait that exit could be written after the database closed and be lost. A worker whose exit is still not recorded after it stays unknown, as before.
- Then, before the database is closed, the Rust kernel gives up every worker whose exit is still being confirmed (platforms.md item 26): one last forced kill of its tree and one more member listing; a tree that still has live members is added to the quarantine list (`worktree_quarantine:v1`, `kind: "shutdown"`); every such worker is marked finished, so a late leader exit, a running check or a timer writes no thread and cleans no folder after this point. Usage persistence is flushed (`usage::flush_on_exit`) before closing the database. After the database closes, `containment::finish` kills any re-parented process carrying a containment token this kernel start issued (leaving others alone) and removes the control socket file. When the process has ended, Windows closes each worker's job object (kill-on-close) and Linux/macOS shims see their control connection close and end their subtrees. All shutdown waiting steps together share an overall **8 s** budget (reserving a mandatory tail for the final kill, quarantine write, `db.close()`, and non-blocking containment cleanup), and workers/terminals already in `unconfirmed` at shutdown start do not re-wait the full per-step caps, so the kernel still exits cleanly within 10 s even when a descendant cannot be killed or a shim stops answering. *Implemented in the Rust kernel; the TypeScript kernel on this branch has no exit confirmation or quarantine (its fix lives on `review/p0-exit-confirm`, which cancels pending confirmations at shutdown without writing the list).*
- In the Rust kernel a panic is the fatal error: it is logged (masked like every log line), the close steps run for at most 5 s, and the process exits 1; a second panic while closing exits 1 at once. `#![forbid(unsafe_code)]` holds for the whole crate.
- Not covered by the black-box suite: nothing in the HTTP, WebSocket or stdio interface can trigger an internal fault on purpose, and a product hook for it would be a fault injection point in a shipped program. The behaviour is proven inside the repository by `packages/kernel/test/fatal-exit.test.ts` (TypeScript kernel, with a test-only preload) and `crates/kernel/tests/fatal_exit.rs` (Rust kernel, behind the off-by-default `fault-injection` Cargo feature, never enabled in release or packaged builds).

## Data directory

`<home>/.agenthub` (`getAgentHubRootDir`). Layout after a run that saved a provider key and an upload:

| path | mode (POSIX) | content |
|---|---|---|
| `.agenthub/` | 0700 | data root |
| `history.db`, `history.db-wal`, `history.db-shm` | 0600 | SQLite database (WAL mode) |
| `history.db.pre-1.7.0.bak` | 0600 | one-time snapshot taken before the first start of 1.7.0+ on an existing database; never changed or removed |
| `secret.key` | 0600 | 32-byte master key for stored API keys, created on first use |
| `logs/kernel.log`, `logs/kernel.prev.log` | 0700 dir / 0600 files | kernel log, rotated by size (Rust kernel: `kernel.1.log` … `kernel.4.log`, see "Log") |
| `history.db.schema-v<N>.bak` | 0600 | Rust kernel only: checked copy taken before it upgrades a database from version `N` (legacy plaintext provider keys in it are sealed at start; see "SQLite database") |
| `uploads/<sessionId>/<attachmentId>_<name>` | 0700 dirs / 0600 files | chat attachments |
| `mcp/supervisor-mcp.json` | see open-questions.md | MCP client config that points supervisor CLIs at `--mcp-stdio` |
| `skills/*.md`, `skills/.seeded-defaults.json` | not tightened | skill library and seeded defaults |
| `worktrees/…` | not tightened | git worktrees of worker threads |

On every start the kernel creates the data directory owner-only and tightens existing files in it and in `logs`, `uploads` and `mcp` (`packages/kernel/src/utils/private-files.ts`, `packages/kernel/src/db/kernel-database.ts`). Failing to change a mode is logged, never fatal. On Windows none of this applies; the user profile's ACL protects the folder.

## SQLite database

- File `history.db`, opened with foreign keys on, `journal_mode=WAL`, `wal_autocheckpoint=200`, `journal_size_limit=2097152`, `temp_store=MEMORY`, busy timeout 5 s (`packages/kernel/src/db/database.ts`).
- Schema version is `PRAGMA user_version`, currently **7** in the Rust kernel and **6** in the TypeScript kernel (`LATEST_SCHEMA_VERSION`). Table `schema_migrations(version INTEGER PRIMARY KEY, name TEXT, applied_at INTEGER)` records each applied step: 1 `baseline_v1_core_and_fts`, 2 `v2_repo_code_index`, 3 `v3_blueprints_and_context_packs`, 4 `v4_token_efficiency_telemetry`, 5 `delivery_ledger_and_stage_claims`, 6 `consent_gates`, 7 `world_profiles_and_ledger` (Rust kernel only). Each step runs in its own transaction and sets `user_version` to its number. `applied_at` is the time the step was applied, in milliseconds since the Unix epoch.
- Tables at version 6: `sessions`, `messages` (+ FTS5 `messages_fts` with triggers), `thread_nodes`, `attachments`, `project_memories`, `providers`, `custom_agents`, `app_settings`, `dispatch_transcripts`, `repo_files`, `repo_symbols` (+ FTS5 `repo_symbols_fts`), `repo_edges`, `project_blueprints`, `context_packs`, `task_token_telemetry`, `delivery_events`, `stage_offers`, `external_source_consents`, `workspace_command_approvals`, `schema_migrations`. The DDL in `SCHEMA_MIGRATIONS` in `database.ts` is the normative definition; some columns are added later with `ALTER TABLE` by `ensureColumn`.
- Version 6 adds the two consent tables (see "User consent"): `external_source_consents(source_id TEXT PRIMARY KEY, granted_at INTEGER NOT NULL)`, one row per granted source, and `workspace_command_approvals(id TEXT PRIMARY KEY, workspace_key, content_hash, source, origin, commands_json, status IN ('pending','approved','refused'), created_at, decided_at, UNIQUE(workspace_key, content_hash))`. Both start empty, so an upgraded installation starts with nothing granted and nothing approved.
- Version 7 (Rust kernel only, `crates/kernel/sql/007_world.sql`) adds the small world and changes no older table: `world_profile` (one row: display name, `economy_started_at` = the moment of the upgrade; runs merged before it are never paid), `member_profiles`, the append-only coin ledger `world_ledger` (UPDATE and DELETE are refused by triggers, an insert that collides with an existing entry is skipped), `world_balances` (kept only by the ledger trigger, never below zero, rebuilt from the ledger at start-up when it differs), `world_owned_items` and `member_equipment` (slots `top`, `bottom`, `head`, `face`, `desk`). Going back to an older kernel: quit the app and rename `history.db.schema-v6.bak` to `history.db`; everything written after the upgrade is lost.
- A second implementation must open an existing user's database at any version from 0 to 6 (the Rust kernel: 0 to 7), apply the missing steps with the same DDL, and leave the data readable by the TypeScript kernel. The conformance suite checks `user_version` (6 for the TypeScript kernel, 7 for a kernel run through `AO_KERNEL_CMD`), one `schema_migrations` row per version, that both consent tables exist (and the six world tables exactly when the version is 7), and that sessions, memories and a granted source survive a restart.
- A database whose `user_version` is above the kernel's `LATEST_SCHEMA_VERSION` must not be changed. The Rust kernel refuses to start on it (message: 数据库版本 N 高于本内核支持的版本 7…, exit 1) without opening it for writing, so an older kernel never damages a newer user's data. It reads the version from the file header (bytes 60–63), so no new file appears in the data folder (no `-wal`, `-shm` or backup); only when a `-wal` or `-journal` file is already there does it ask SQLite, read-only. The TypeScript kernel does not check this yet (see open-questions.md).
- Backup before an upgrade (Rust kernel): before it applies any step to an existing database below its latest version, it writes `history.db.schema-v<N>.bak` (`N` = the version found) with `VACUUM INTO` (which includes pages still in the WAL) under a temporary name, checks the copy with `PRAGMA quick_check` and its `user_version`, makes it owner-only, flushes it to disk and publishes it with a hard link, so a backup that exists is never replaced, except that legacy plaintext provider keys in it are sealed at start (a checked copy replaces it in one rename; everything else stays as it was). Any leftover upgrade-backup temporary files (`history.db.schema-v<N>.bak.<8-hex>.tmp`) older than 10 minutes are cleaned up at start before sealing backups. Where the volume has no hard links (FAT32, exFAT, some network shares) it publishes the finished copy with a rename instead; a partial copy is never under the final name. A backup that is already there (another kernel process starting at the same moment took it) counts as done when it is a SQLite file of version `N`; any other file under that name, and any other failure (permissions, a full disk), stops the start with the reason, and the kernel does not migrate and exits 1. A fresh database (no file yet) gets no backup. The TypeScript kernel's own `history.db.pre-1.7.0.bak` is a different file and is never touched.
- Up to version 6 both kernels can work on the same data directory one after the other (never at the same time): each reads what the other wrote and neither changes the schema the other made. Version 7 exists only in the Rust kernel: it upgrades a database the TypeScript kernel wrote (backup `history.db.schema-v6.bak`; every version 6 object stays as it was). The TypeScript kernel does not check the version, so it opens a version 7 database without migrating it. This is deliberate for the transition: it keeps the TypeScript kernel usable as a fallback until it is removed, and it leaves the world tables exactly as they are (`test/cross-kernel-db.test.ts` checks this). No salary is paid while the TypeScript kernel runs; the Rust kernel pays runs merged in the meantime on its next start. `test/cross-kernel-db.test.ts` checks this in both directions when `AO_KERNEL_CMD_B` is set. The Rust kernel's bundled SQLite is built with `SQLITE_ENABLE_STAT4`, so its `PRAGMA optimize` may add the planner table `sqlite_stat4`; builds without STAT4 ignore it.
- Every start also trims `thread_nodes.log_snapshot` to its last 16 000 characters and runs `PRAGMA optimize`.
- `app_settings` holds JSON values under string keys, for example `workbench:draft:v1:<sessionId>` for composer drafts.

## Log

The TypeScript kernel writes plain text lines to `logs/kernel.log` and keeps one older file, `kernel.prev.log`. The Rust kernel writes one JSON object per line to `logs/kernel.log`:

```json
{"time":"2026-12-17T10:00:00.000Z","level":"info","pid":1234,"component":"HTTP","message":"…","fields":{…}}
```

`level` is `info`, `warn` or `error`; `fields` is left out when empty. At 5 MiB the file is rotated: `kernel.log` → `kernel.1.log` → … → `kernel.4.log`, the oldest dropped. Every line is redacted before it is written: the session token, any `Bearer …` value, `afsec:` sealed values, `auth.<token>` WebSocket sub-protocol entries and API-key-like strings (`sk-…`, `AIza…`, `xai-…`, `ghp_…`, `github_pat_…`) are replaced by `[已隐藏]` (unit tests in `crates/kernel/src/logging.rs`). A `500 INTERNAL_ERROR` answer carries only a generic message (`内核内部错误`); the detail goes to the log. Logging never fails a request; without a writable log folder the kernel keeps running.

## Secrets at rest

`providers.api_key` holds `afsec:v1:` + base64url(nonce ‖ tag ‖ ciphertext), AES-256-GCM, 96-bit random nonce per value, additional data `agentflagship/providers.api_key`, key from `secret.key` (`packages/kernel/src/db/secret-box.ts`, `docs/SECRETS.md`). Plaintext keys left by older builds are sealed on every start. A key that cannot be opened is treated as empty (the UI asks for it again). HTTP responses and WebSocket events carry only masked keys. The suite checks the `afsec:v1:` format and that the plaintext is not in the column.

## User consent

Two kinds of consent, both stored only in the tables above; no row means no consent (`packages/kernel/src/db/consent-store.ts`, `packages/shared/src/consent.ts`, routes in `packages/kernel/src/consent-routes.ts`).

**Other tools' config files.** `GET /api/external-sources` lists a fixed set of sources (Claude Code, Codex CLI, OpenCode, Aider, Antigravity CLI, Grok CLI, Cursor CLI, CodeBuddy, Gemini CLI, Qwen Code, Copilot CLI, Kimi CLI, CC Switch), each with the absolute paths under the user's home it would open, what it would take from them, and whether it can hold a key. `PUT /api/external-sources/{id}` with `{"granted": true|false}` grants or withdraws one source; granting twice keeps the first `grantedAt`.

- Before consent for a source, a kernel must not open, read or parse any of that source's files, for the local relay scan (`/api/local-relays*`), the CLI model probe, or anything else. It may still find CLI binaries on `PATH` and run `<binary> --version` (see "CLIs"), and it may check whether an application bundle or a database file exists without opening it (CC Switch is then shown as present with no channels). Model names fall back to the defaults and environment variables listed above.
- After consent it reads only what the source's `reads` text says. A key found there is never returned over HTTP or WebSocket; the CC Switch key is taken only for an explicit import, and the OpenCode Magpie key is used only to talk to the local Magpie app.
- Withdrawing consent drops any cached scan result and cached key at once; the next scan follows the new state. Consent is per source: granting one opens no other.

**Workspace commands.** Verification checks run commands written in the project (today the `scripts` of `package.json` at the trusted base commit). Such a set is identified by a SHA-256 over the workspace, the source file and each command's name and text (`workspaceCommandHash`).

- A kernel never runs a workspace command that is not approved for exactly that content. The first time a set is met, or after any change to it, a `pending` record is created and the run stops with the candidate kept and delivery reason `CHECK_PERMISSION`; the message lists the commands verbatim and where they came from.
- `GET /api/workspace-commands[?workspacePath=]` lists records, newest first. `POST /api/workspace-commands/{id}/decision` with `{"decision": "approve"|"refuse", "contentHash"}` decides one; the hash must be the one the user was shown, otherwise `409 WORKSPACE_COMMANDS_CHANGED` and nothing changes. `DELETE /api/workspace-commands/{id}` revokes; the next run asks again.
- Approval is checked again right before review continues; if it was revoked meanwhile, the run stops with `CHECK_PERMISSION`.
- The same rule covers `worktree.setupCommands` of `.agentoffice.json` (the first three, source `.agentoffice.json`): until approved, the new work tree is removed again and nothing runs.
- If any command's name or text in a set contains a code point listed in `INVISIBLE_COMMAND_RANGES` (`packages/shared/src/consent.ts`), the kernel never records it, never offers it for user approval, and never runs it; any previously stored approval record no longer counts. Managed runs stop with `CHECK_PERMISSION` and `worktree.setupCommands` removes the half-built work tree; in both cases the kernel reports the reason verbatim (`crates/kernel/src/consent.rs`): `{source} 里的命令“{name}”含有看不见的字符（{\uXXXX、…}），显示出来的和实际会执行的可能不一样，所以不会请你确认，也不会执行。请先删掉这些字符。`.
- When stopping for pending approval (not when the set was already refused), the message appends the approval meaning (`COMMAND_APPROVAL_MEANING` in `crates/kernel/src/orchestrator/batch_review.rs`): `确认的只是这一行命令文字没变：允许后，每次验收都会用它运行执行成员这一轮改过的候选代码（命令调用的文件可能已被改写），运行时不断网。`.

## HTTP surface rules shared by all routes

- Listener: `127.0.0.1` only. Every request must carry exactly one `Host` header equal to `127.0.0.1:<port>` or `localhost:<port>`; an `Origin` header, when present, must be `http://127.0.0.1:<port>` or `http://localhost:<port>`. Otherwise `403 {"error": …}`.
- Every response passing that guard carries `X-Frame-Options: DENY`. CORS answers only those origins; allowed request headers are `Authorization`, `Content-Type`, `X-Delivery-View`.
- Every `/api/*` route needs `Authorization: Bearer <token>`; otherwise `401` with `WWW-Authenticate: Bearer` and `{"error": …}`. Authenticated `/api/*` responses carry `Cache-Control: no-store` and `X-Content-Type-Options: nosniff`.
- Errors use `{"error": string, "code"?: string}` (`ApiErrorResponse`). Unhandled errors are `500` with code `INTERNAL_ERROR`.
- Per-route details: `openapi.yaml`.

## Static UI and Content-Security-Policy

When `AGENT_OFFICE_UI_DIST` (or the `uiDistDir` option) names a folder with `index.html`, `GET` on any path other than `/api…` and `/ws…` serves it without the session token (`packages/kernel/src/server.ts`, `packages/kernel/src/ui-csp.ts`):

- Path is percent-decoded (bad encoding: `400` text), resolved inside the folder (outside: `403` text). An existing file is served; a missing path without an extension gets `index.html`; a missing path with an extension is `404`.
- `Cache-Control`: `no-cache, no-store, must-revalidate` for `.html`, `public, max-age=31536000, immutable` otherwise. `Content-Type` from a fixed extension table, else `application/octet-stream`.
- `Content-Security-Policy` on every file:
  - `preview-frame.html`: `default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data: blob:; media-src data: blob:; font-src data:; connect-src 'none'; frame-src 'none'; worker-src 'none'; form-action 'none'; base-uri 'none'; frame-ancestors 'self'`.
  - everything else: `default-src 'self'; script-src 'self' <'sha256-…' of each inline <script> in index.html, computed at start>; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; font-src 'self' data:; media-src 'self' data: blob:; connect-src 'self' blob: data: https:; frame-src 'self' blob:; object-src 'none'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'`.

## MCP stdio mode

`<kernel> --mcp-stdio` opens the same database under `<home>/.agenthub`, scans CLIs, and serves MCP over stdin/stdout with newline-delimited JSON-RPC 2.0 (the `@modelcontextprotocol/sdk` stdio transport). Server info `{"name":"agent-office-supervisor","version":"0.4.0"}`; capability `tools`. Nothing but MCP frames is written to stdout. Supervisor CLIs start it through `mcp/supervisor-mcp.json`.

Tools (names and input schemas in [`mcp-tools.json`](./mcp-tools.json), checked by the suite): `match_and_load_skill`, `propose_execution_plan`, `dispatch_worker`, `inspect_and_verify`, `search_conversation_history`, `read_history_message`, `get_repo_map`, `find_symbol`, `read_symbol_body`, `find_references`, `get_project_blueprint`. Results are MCP `content` arrays with one JSON text item. `dispatch_worker` answers `{"ok":true,"threadId":…,"status":…,"worktreePath"?:…}` and runs the task beside the running kernel on the shared database; a session that requires plan approval refuses it with "当前会话要求先提出方案并由用户确认".

In the Rust kernel, `--mcp-stdio` differs from HTTP mode in containment and housekeeping: it skips Linux process-level `PR_SET_CHILD_SUBREAPER` in `init_process`, does not run start-up quarantine reclaim or stale work-tree pruning (owned by the HTTP kernel), and keeps its quota tracker read-only (`quota::Tracker::read_only`) so it never overwrites `quota-usage.json`. It still calls `containment::start` (logging hardening/cgroup probes and cleaning stale sockets), binds the quarantine list to the same database (`worktree_quarantine::bind_database`, with `BEGIN IMMEDIATE` writes), and binds the control socket lazily on first use (`OnceLock`), so workers and process-layer AI CLIs started via `dispatch_worker` still run under containment shims. On exit, if any run was started, it runs the same stop, settle, `abandon_all` and `flush_on_exit` steps before closing the database and calling `containment::finish`.

## CLIs the kernel scans and runs

- The scanner looks for a fixed list of binaries (`BUILTIN_CLI_LIST` in `packages/kernel/src/scanner/cli-scanner.ts`: `claude`, `codex`, `opencode`, `aider`, `agy`, `grok`, `cursor-agent`/`agent`, `codebuddy`/`cbc`, `gemini`, `qwen`, `kimi`, `copilot`, `goose`, `amp`, `droid`, `kiro-cli`/`kiro`/`q`, `cline`, `kilo`/`kilocode`, `vibe`, `auggie`, `cn`/`continue`, `crush`, `openhands`, `acli`, `rovodev`).
- POSIX: every `PATH` folder, then `/opt/homebrew/bin`, `/usr/local/bin` and several folders under home (`.local/bin`, `.npm-global/bin`, pnpm, nvm, `.cargo/bin`, vendor folders); a candidate must be an executable regular file; `which` as a last resort.
- Windows: the TypeScript kernel runs `where <name>.exe|.cmd|.ps1|<name>`, then checks `%APPDATA%\npm`. The Rust kernel (`crates/kernel/src/cli.rs`) scans `PATH` directories directly (ignoring empty entries and never searching the current directory) and then `%APPDATA%\npm`, without spawning `where`.
- A found CLI is probed with `<binary> --version` (3 s timeout); the first `x.y.z` in the first output line is its version.
- When dispatching, the kernel runs CLIs without a shell (POSIX; on Windows through `cmd`/`shell: true` for `.cmd` shims), in a pty when `node-pty` is available, with the worker environment above, in a git worktree under the data directory. The exact argv per CLI is in `packages/kernel/src/supervisor` and `packages/kernel/src/pty`; it is not part of this stage's contract and the conformance suite replaces every CLI by a stub that records its arguments.
- The Rust kernel starts all of these through one child process module with the rules in platforms.md items 19–25 (no shell, argv only, npm shims run as `node <script>` on Windows, process groups, bounded output). `POST /api/cli-store/{id}/install` runs only a plain package-manager install from the built-in table (`install-policy.ts`), without a shell, with a 10 minute limit.
- The suite's stubs show what a kernel must tolerate: a CLI whose `--version` prints `stub-cli 1.0.0` and which prints one line and exits 0 for anything else.
