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

11. **The workspace-command consent routes are not in the contract.** `packages/kernel/src/consent-routes.ts:41`, `:46` and `:58` register `GET /api/workspace-commands`, `POST /api/workspace-commands/{id}/decision` and `DELETE /api/workspace-commands/{id}`; `:29` and `:31` register `GET /api/external-sources` and `PUT /api/external-sources/{id}`. None is in `openapi.yaml`, so the drift guard's "every registered route is in openapi.yaml" fails. A run whose checks are not yet approved cannot be reviewed without them, so the flow tests (`flow-run.test.ts`) call the consent routes with a plain request and no schema check.

12. **`workerTimeoutSeconds` below 30 is raised to 30 without a word.** `packages/kernel/src/db/queries-settings.ts:260` and `:340` clamp the value to 30–7200 and answer 200 with the clamped policy. A client that sends 5 sees 30 only if it reads the answer. The time-limit case in `flow-workers.test.ts` therefore takes about 30 seconds.

13. **Windows: approved checks run `npm` with no shell.** `packages/kernel/src/supervisor/run-review.ts:298` spawns `npm` with `shell: false`. On Windows npm is `npm.cmd`, which Node does not start that way, so a check would probably fail to start there. The supervisor CLI is spawned the same way (`packages/kernel/src/supervisor/ops-planning.ts:585`), so an npm-installed supervisor CLI (a `.cmd` shim) may not start either. From code reading, not run on Windows.

14. **Enabling a plugin without `confirmed: true` is 409.** `packages/kernel/src/mcp/plugin-registry.ts:94` throws "启用或扩大权限必须明确确认" and the handler answers 409 (item 2). It is a client error, not a state conflict; the suite does not assert the status.
