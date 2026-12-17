# Kernel process contract

How a kernel is started, tells its launcher that it is ready, stores data, and stops. Everything here is read from the TypeScript kernel (`packages/kernel/src`) and the desktop launcher (`packages/desktop/src/kernel-manager.ts`); file and line references point there. A second implementation must behave the same way unless a line says "may".

## Launch

The desktop app runs `node [--import tsx] packages/kernel/dist/index.js` (dev: `src/index.ts`) with `cwd` set to the kernel package folder and `stdio: ['ignore', 'pipe', 'pipe', 'ipc']`. A kernel in another language is started directly.

### Arguments

| argument | meaning |
|---|---|
| (none) | HTTP + WebSocket server mode. |
| `--ready-file <path>` or `--ready-file=<path>` | After the server listens, write the ready message (below) to `<path>`. Added in protocol version 1; see "Ready signal". |
| `--dev-ui` | Web development mode: also allow the Vite origin `http://{127.0.0.1,localhost}:5173`, do not send the IPC ready message, and write the token instead to a new owner-only file `af-dev-*/session` under the OS temp folder, removed on exit. Not used by the desktop app. |
| `--mcp-stdio` | MCP server on stdin/stdout instead of HTTP (see "MCP stdio mode"). All other arguments are ignored. |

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
- When started with an IPC channel (and not `--dev-ui`), losing the parent (`disconnect`) has the same effect.
- The desktop app sends `SIGTERM` and `SIGKILL`s after 3 s. On Windows `child.kill()` ends the process at once, so none of the clean-up above runs; the database relies on SQLite's WAL recovery.
- Uncaught exceptions and unhandled rejections are logged and do not stop the kernel.
- A failure during start-up is logged and ends the process with code 1.

## Data directory

`<home>/.agenthub` (`getAgentHubRootDir`). Layout after a run that saved a provider key and an upload:

| path | mode (POSIX) | content |
|---|---|---|
| `.agenthub/` | 0700 | data root |
| `history.db`, `history.db-wal`, `history.db-shm` | 0600 | SQLite database (WAL mode) |
| `history.db.pre-1.7.0.bak` | 0600 | one-time snapshot taken before the first start of 1.7.0+ on an existing database; never changed or removed |
| `secret.key` | 0600 | 32-byte master key for stored API keys, created on first use |
| `logs/kernel.log`, `logs/kernel.prev.log` | 0700 dir / 0600 files | kernel log, rotated by size |
| `uploads/<sessionId>/<attachmentId>_<name>` | 0700 dirs / 0600 files | chat attachments |
| `mcp/supervisor-mcp.json` | see open-questions.md | MCP client config that points supervisor CLIs at `--mcp-stdio` |
| `skills/*.md`, `skills/.seeded-defaults.json` | not tightened | skill library and seeded defaults |
| `worktrees/…` | not tightened | git worktrees of worker threads |

On every start the kernel creates the data directory owner-only and tightens existing files in it and in `logs`, `uploads` and `mcp` (`packages/kernel/src/utils/private-files.ts`, `packages/kernel/src/db/kernel-database.ts`). Failing to change a mode is logged, never fatal. On Windows none of this applies; the user profile's ACL protects the folder.

## SQLite database

- File `history.db`, opened with foreign keys on, `journal_mode=WAL`, `wal_autocheckpoint=200`, `journal_size_limit=2097152`, `temp_store=MEMORY`, busy timeout 5 s (`packages/kernel/src/db/database.ts`).
- Schema version is `PRAGMA user_version`, currently **5** (`LATEST_SCHEMA_VERSION`). Table `schema_migrations(version INTEGER PRIMARY KEY, name TEXT, applied_at INTEGER)` records each applied step: 1 `baseline_v1_core_and_fts`, 2 `v2_repo_code_index`, 3 `v3_blueprints_and_context_packs`, 4 `v4_token_efficiency_telemetry`, 5 `delivery_ledger_and_stage_claims`. Each step runs in its own transaction and sets `user_version` to its number.
- Tables at version 5: `sessions`, `messages` (+ FTS5 `messages_fts` with triggers), `thread_nodes`, `attachments`, `project_memories`, `providers`, `custom_agents`, `app_settings`, `dispatch_transcripts`, `repo_files`, `repo_symbols` (+ FTS5 `repo_symbols_fts`), `repo_edges`, `project_blueprints`, `context_packs`, `task_token_telemetry`, `delivery_events`, `stage_offers`, `schema_migrations`. The DDL in `SCHEMA_MIGRATIONS` in `database.ts` is the normative definition; some columns are added later with `ALTER TABLE` by `ensureColumn`.
- A second implementation must open an existing user's database at any version from 0 to 5, apply the missing steps with the same DDL, and leave the data readable by the TypeScript kernel. The conformance suite checks `user_version = 5`, the five `schema_migrations` rows, and that sessions and memories survive a restart.
- Every start also trims `thread_nodes.log_snapshot` to its last 16 000 characters and runs `PRAGMA optimize`.
- `app_settings` holds JSON values under string keys, for example `workbench:draft:v1:<sessionId>` for composer drafts.

## Secrets at rest

`providers.api_key` holds `afsec:v1:` + base64url(nonce ‖ tag ‖ ciphertext), AES-256-GCM, 96-bit random nonce per value, additional data `agentflagship/providers.api_key`, key from `secret.key` (`packages/kernel/src/db/secret-box.ts`, `docs/SECRETS.md`). Plaintext keys left by older builds are sealed on every start. A key that cannot be opened is treated as empty (the UI asks for it again). HTTP responses and WebSocket events carry only masked keys. The suite checks the `afsec:v1:` format and that the plaintext is not in the column.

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

Tools (names and input schemas in [`mcp-tools.json`](./mcp-tools.json), checked by the suite): `match_and_load_skill`, `propose_execution_plan`, `dispatch_worker`, `inspect_and_verify`, `search_conversation_history`, `read_history_message`, `get_repo_map`, `find_symbol`, `read_symbol_body`, `find_references`, `get_project_blueprint`. Results are MCP `content` arrays with one JSON text item.

## CLIs the kernel scans and runs

- The scanner looks for a fixed list of binaries (`BUILTIN_CLI_LIST` in `packages/kernel/src/scanner/cli-scanner.ts`: `claude`, `codex`, `opencode`, `aider`, `agy`, `grok`, `cursor-agent`/`agent`, `codebuddy`/`cbc`, `gemini`, `qwen`, `kimi`, `copilot`, `goose`, `amp`, `droid`, `kiro-cli`/`kiro`/`q`, `cline`, `kilo`/`kilocode`, `vibe`, `auggie`, `cn`/`continue`, `crush`, `openhands`, `acli`, `rovodev`).
- POSIX: every `PATH` folder, then `/opt/homebrew/bin`, `/usr/local/bin` and several folders under home (`.local/bin`, `.npm-global/bin`, pnpm, nvm, `.cargo/bin`, vendor folders); a candidate must be an executable regular file; `which` as a last resort.
- Windows: `where <name>.exe|.cmd|.ps1|<name>`, then `%APPDATA%\npm`.
- A found CLI is probed with `<binary> --version` (3 s timeout); the first `x.y.z` in the first output line is its version.
- When dispatching, the kernel runs CLIs without a shell (POSIX; on Windows through `cmd`/`shell: true` for `.cmd` shims), in a pty when `node-pty` is available, with the worker environment above, in a git worktree under the data directory. The exact argv per CLI is in `packages/kernel/src/supervisor` and `packages/kernel/src/pty`; it is not part of this stage's contract and the conformance suite replaces every CLI by a stub that records its arguments.
- The suite's stubs show what a kernel must tolerate: a CLI whose `--version` prints `stub-cli 1.0.0` and which prints one line and exits 0 for anything else.
