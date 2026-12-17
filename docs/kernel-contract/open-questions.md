# Open questions

Behaviour of the TypeScript kernel that looks like a bug or an accident. None of it is fixed here, and none of it is frozen: the conformance suite does not test these cases, so a second implementation may differ until each question is decided. `openapi.yaml` still lists the statuses because it is generated from what the code returns. Line numbers refer to the branch `rust/stage1-kernel-contract`.

1. **Any failure of plan approve / revise / cancel and thread intervene becomes 404 without a code.** `packages/kernel/src/server.ts:774`, `:789`, `:804`, `:825` map every exception from the orchestrator to `404 {error: message}`, including state conflicts (plan already approved, thread not in a state that allows the action) and internal errors. Other routes use 409 for conflicts and attach a `code`. The suite only checks 404 for an unknown plan or thread.

2. **Malformed request bodies answered with 409 instead of 400.** `PATCH /api/sessions/{id}/plugins` (`server.ts:845`, validation in `packages/kernel/src/mcp/plugin-registry.ts:87`), `PUT /api/sessions/{id}/draft` (`server.ts:473`, `packages/kernel/src/db/workbench.ts:134`) and `POST /api/sessions/{id}/recoveries/{runId}` (`server.ts:730`, `packages/kernel/src/supervisor/run-recovery.ts:218`) throw on a malformed body, and the handler answers every exception with 409. Elsewhere a malformed body is 400. Not tested.

3. **Recovery: a malformed body and an unknown run share one answer.** For a well-formed request on an unknown run the kernel answers `409 RECOVERY_CONFLICT` "运行不存在或与会话不匹配" (checked by the suite). A malformed body gives the same status and code with another message (item 2), so a client cannot tell "fix your request" from "refresh your view". Only the unknown-run case is in the suite.

4. **Unknown sessions are not always 404.** `POST /api/sessions/{id}/stop-all` (`server.ts:808`) answers `{ok:true}` for any id; `GET /api/sessions/{id}/original-instruction` (`server.ts:506`) answers `{text: …}` without checking the session; `PUT /api/sessions/{id}/draft` (`server.ts:473`) answers 409 rather than 404; `PATCH /api/sessions/{id}/plugins` answers 409 "请提供有效会话" for an unknown session. Most other session routes answer `404 SESSION_NOT_FOUND`. The suite calls these routes only with an existing session.

5. **Provider `type` is not validated.** `POST /api/providers` (`server.ts:899`) stores any `type` string; the stored value then violates `ProviderType` (`'openai-compatible' | 'anthropic'`) in every later response and `PROVIDERS_UPDATED` event. Found by the suite's schema check when a test sent `type: 'openai'`. The suite now sends valid types only.

6. **`mcp/` folder and `supervisor-mcp.json` are world-readable until the next start.** `packages/kernel/src/db/kernel-database.ts:21` tightens `mcp` only if it already exists; `packages/kernel/src/mcp/mcp-server.ts:638` and `:715` create the folder and file later with default modes (observed 0755 / 0644 on the first start on Linux). The file holds a path, not a secret, but the data directory rule says owner-only.

7. **A database newer than the kernel is opened without a check.** `packages/kernel/src/db/database.ts:415` skips migrations at or below `user_version` and does nothing when `user_version` is higher than `LATEST_SCHEMA_VERSION` (5). An older kernel then runs against a schema it does not know. A second implementation should decide whether to refuse, open read-only, or continue; today's behaviour is "continue".

8. **Windows: `--version` probe of `.cmd` CLIs.** `packages/kernel/src/scanner/cli-scanner.ts` (`probeBinaryVersion`) runs the found file with `execFile` and no shell. Current Node versions refuse to start `.cmd`/`.bat` that way, so npm-installed CLIs on Windows probably show no version. From code reading, not run.

9. **`ok: true` is typed as the literal `true`.** Success bodies such as `{ok: true}` are generated as `const: true`. That matches the code today; if a route is ever meant to answer `ok: false` with 200 (as `POST /api/providers/test` does through `TestProviderResult`), its type must say `boolean`. Recorded so nobody reads the literal as a deliberate rule.

10. **`changedFiles` of `GET /api/workspace/tree` is typed `unknown[]`.** `server.ts:1255` (`resolveWorkspaceRootForQuery`) returns `thr.receipt?.files ?? []` as `unknown[]`, so the contract cannot describe the items. It is the only member without a type (checked by the drift guard); probably `FileDiffEntry[]`.

11. **Settled: the consent routes are in the contract.** The generator now follows route helper modules, so `GET /api/workspace-commands`, `POST /api/workspace-commands/{id}/decision`, `DELETE /api/workspace-commands/{id}`, `GET /api/external-sources` and `PUT /api/external-sources/{id}` are in `openapi.yaml`, and `flow-run.test.ts` and `consent.test.ts` check their answers against it.

12. **`workerTimeoutSeconds` below 30 is raised to 30 without a word.** `packages/kernel/src/db/queries-settings.ts:260` and `:340` clamp the value to 30–7200 and answer 200 with the clamped policy. A client that sends 5 sees 30 only if it reads the answer. The time-limit case in `flow-workers.test.ts` therefore takes about 30 seconds.

13. **Windows: approved checks run `npm` with no shell.** `packages/kernel/src/supervisor/run-review.ts:298` spawns `npm` with `shell: false`. On Windows npm is `npm.cmd`, which Node does not start that way, so a check would probably fail to start there. The supervisor CLI is spawned the same way (`packages/kernel/src/supervisor/ops-planning.ts:585`), so an npm-installed supervisor CLI (a `.cmd` shim) may not start either. From code reading, not run on Windows.

14. **Enabling a plugin without `confirmed: true` is 409.** `packages/kernel/src/mcp/plugin-registry.ts:94` throws "启用或扩大权限必须明确确认" and the handler answers 409 (item 2). It is a client error, not a state conflict; the suite does not assert the status.

15. **A database from a newer kernel is opened and used.** `packages/kernel/src/db/database.ts:497` runs only the missing migration steps; a `user_version` above `LATEST_SCHEMA_VERSION` (6) is not checked, so an older kernel writes to a schema it does not know. The Rust kernel refuses to start on such a file without changing it (`process.md`, "SQLite database"). Not tested.

## Rust kernel differences

Where the Rust kernel (`crates/kernel`, stage 2) knowingly answers differently from the TypeScript kernel. None of these is pinned by the suite; each was chosen as the cleaner behaviour or follows from what this stage does not have yet.

- **Malformed JSON bodies are 400 with the route's code**, for example `INVALID_SESSION` "会话参数无效", `INVALID_MESSAGE`, `INVALID_DRAFT`, `INVALID_PROVIDER`. A body over the limit (2 MiB for JSON; uploads: 50 MiB of files + 1 MiB) is `413 PAYLOAD_TOO_LARGE`. The TypeScript kernel lets some malformed bodies through as `{}` or answers 409 (item 2).
- **`PUT /api/sessions/{id}/draft`** answers 400 `INVALID_DRAFT` for a malformed draft; an unknown session stays 409 "会话不存在" like the TypeScript kernel (item 4).
- **`POST /api/providers` checks `type`**: anything but the documented provider types is `400 INVALID_PROVIDER`.
- **`500 INTERNAL_ERROR` carries only "内核内部错误"**; the TypeScript kernel puts the exception message in the body. The detail goes to the log.
- **An unknown `/api/…` path is a JSON `404 {"error":"接口不存在","code":"NOT_FOUND"}`**; the TypeScript kernel answers Hono's plain-text 404. A path the contract lists but the Rust kernel does not serve is `501 NOT_IMPLEMENTED`.
- **No orchestration.** `POST /api/sessions/{id}/messages` stores and announces the message but no supervisor answers. There is no skill library: `bootstrap` returns `skills: []`, `enabled-skills` returns `{skills: []}`, and a message that names a skill explicitly is `409` "本项目未启用该技能…". `bootstrap` has no `routingPolicy`/`routingPool`, and agents carry no quota figures.
- **Routes that need the orchestrator answer only their empty case.** `recoveries`, `project-insights` and `deliveries/pending` answer the TypeScript kernel's empty result when there is no managed run for the project folder, and 501 otherwise. `compact` answers the "nothing to compact" result when there is nothing to fold in, and 501 when a checkpoint would have to be written (that needs the summarizer).
- **`stop-all` on an existing session** records the system message, resets the plan status to `IDLE` and announces `MESSAGE_ADDED`, `SESSION_UPDATED` and `AGENTS_UPDATED`, as the TypeScript kernel does once its workers have stopped; there are no workers to stop.
- **`context-packs` `limit`** is rounded down to a whole number; the TypeScript kernel binds a fractional limit as is, which SQLite refuses.
- **No Node IPC ready message, `--dev-ui` or `--mcp-stdio`.** The ready file is the only ready signal; the two modes exit 1 with a message. New: `--exit-when-stdin-closes`.
- **Log format and rotation**: JSON lines, `kernel.1.log` … `kernel.4.log` (TypeScript: text lines, `kernel.prev.log`). `GET /api/logs/recent` is 501.
- **Backup before upgrade** is `history.db.schema-v<N>.bak`, taken before every upgrade of an existing database; a failed backup or a failed full-text step stops the start (the TypeScript kernel logs an FTS failure and goes on).
- **Attachments named in a message** are returned in the order of the request's `attachmentIds` (the TypeScript kernel's order follows the database).
- **CLI scan on Windows** runs a `.cmd` shim's `--version` directly (Rust's standard library starts `.cmd`/`.bat` files through `cmd.exe` with its own argument quoting); never run on Windows yet.
- **Old thread log snapshots** are cut to their last 4 000 characters counted as Unicode scalar values; JavaScript counts UTF-16 units, so the two differ only for characters outside the Basic Multilingual Plane.
