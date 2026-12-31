# Kernel WebSocket interface

Machine-readable schemas: [`ws/server-events.schema.json`](./ws/server-events.schema.json) (kernel → client, 28 event types, 5 of them small-world events) and [`ws/client-messages.schema.json`](./ws/client-messages.schema.json) (client → kernel, 3 message types). Both are generated from `WsServerEvent` and `WsClientEvent` in `packages/shared/src/protocol.ts`; each event type is `#/$defs/message.<TYPE>`. Do not edit them by hand.

Source of the behaviour described here: `crates/kernel/src/server.rs` (WebSocket hub, subscribe/resume, and broadcast) and `crates/kernel/src/access.rs:94` (`check_upgrade`).

## Connecting

- One endpoint: `ws://127.0.0.1:<port>/ws` (or `localhost:<port>`). Any other path is refused with `404`.
- The upgrade request must have exactly one `Host` header, equal to `127.0.0.1:<port>` or `localhost:<port>`, and an `Origin` header equal to `http://127.0.0.1:<port>` or `http://localhost:<port>`. A missing or foreign `Origin` is refused with `403`. (With `--dev-ui` the Vite origin `http://127.0.0.1:5173` / `http://localhost:5173` is also allowed.)
- Authentication: browsers cannot send an `Authorization` header on a WebSocket, so the token travels in `Sec-WebSocket-Protocol` as exactly two comma-separated values: `agentflagship.v1, auth.<token>`. Anything else is refused with `401`.
- On success the kernel answers `101` and echoes only `agentflagship.v1` as the selected sub-protocol, never the `auth.` value.
- A refused upgrade gets a bare `HTTP/1.1 <status> Rejected` response with `Content-Length: 0`, and the socket is closed.
- A client may reset the connection at any point of the handshake, refused or accepted. The kernel must treat that as a closed connection and keep running (checked by the suite).
- Messages are UTF-8 JSON text frames, one JSON object per frame.

## Client messages

| type | fields | effect |
|---|---|---|
| `SUBSCRIBE_SESSION` | `sessionId` (non-empty string), optional `resume: true`, optional `timeline: { end?, known }` | Sets the socket's session filter (see below). With `resume: true`, the first such message on this socket is answered with one `SESSION_RESUMED`. Later `resume` requests on the same socket get no snapshot; the UI sends `SUBSCRIBE_SESSION` again as a cheap heartbeat. |
| `PTY_INPUT` | `threadId`, `data` | Writes `data` to the terminal of that worker thread. Unknown threads are ignored. |
| `PTY_RESIZE` | `threadId`, `cols`, `rows` | Resizes that thread's terminal. Unknown threads are ignored. |

Frames that are not JSON, have an unknown `type`, or a `SUBSCRIBE_SESSION` without a usable `sessionId`, are ignored without an answer and without closing the socket. The kernel never sends an error frame for a bad client message.

## Resume snapshot

`SESSION_RESUMED { sessionId, detail, order? }` is sent only to the socket that asked:

- `detail` is the same `SessionDetail` as `GET /api/sessions/{id}`, or `null` when the session does not exist.
- With `timeline` present, `detail` uses the windowed history (`detail.history`, as with `?timeline=1`), ending at `timeline.end` when that is a string of at most 256 characters. Messages whose `history.versions[id]` equals `timeline.known[id]` are left out of `detail.messages`, because the client already has them. `order` lists the message ids of the window in display order; the client rebuilds this exact order, and an id it holds that is missing from `order` was deleted.
- Ordering guarantee the UI relies on: the snapshot is written to the socket before any live event that the kernel broadcasts after it handled the `SUBSCRIBE_SESSION`. A client applies live events on top of the snapshot.

## Server events and who receives them

All events are broadcast to every open, authenticated socket, with one filter: `PTY_DATA` and `MESSAGE_STREAM_DELTA` are not sent to a socket that has subscribed to a different session. A socket that never subscribed receives them for all sessions.

Events are sent in the order the kernel produces them; there is no sequence number and no replay. A client that reconnects uses `SUBSCRIBE_SESSION` with `resume: true` to catch up, and the REST routes for everything else.

| event | sent when (from `server.rs` and the orchestrator) |
|---|---|
| `SESSION_RESUMED` | answer to a resume request (above) |
| `SESSION_UPDATED` | a session was created or changed (`POST`/`PATCH /api/sessions`), and as runs progress |
| `MESSAGE_ADDED` | a message was stored (the user's message on `POST /api/sessions/{id}/messages`; supervisor and system messages later) |
| `MESSAGE_UPDATED` | a stored message changed (plan cards, feedback cards) |
| `MESSAGE_STREAM_DELTA` | streamed text of a supervisor answer in progress |
| `THREAD_UPDATED` | a worker thread changed state, or its live usage overlay (`tokenSource`, `usedTokens`, `promptTokens`, `completionTokens`) or exit confirmation changed, or it was paused (`paused: true`, `pausedAt`: it begins nothing new; what it had handed to the system before may still end, platforms.md item 16) or resumed (without the fields), or either was done in part (`partlyPaused`: `pids` that still stand, and `reason`), or a new run of its member began (`memberRun`, never stored; without it no process of the member is at work). While a worker's exit is unconfirmed (platforms.md item 26), sent once per change of its `exitConfirmation` (entering `unconfirmed`, each change of `pids`/`outsiders`/`reason`, and transitioning to `abandoned` with `quarantinedPath`), and once more without `exitConfirmation` when the exit is confirmed (or when a new attempt starts after `abandoned`). `exitConfirmation` and the live usage fields are never stored in the database; `exit_confirm::overlay_thread` lays them over `THREAD_UPDATED`, `GET /api/sessions/{id}` and `SESSION_RESUMED` while active *(historical: the former TypeScript kernel on this branch, removed in D1 at baseline `5cd67ea`, did not send `exitConfirmation`)* |
| `THREAD_HANDOFF` | a managed run moved work from one thread to another |
| `BATCH_REVIEW_UPDATED` | review status of a dispatched batch |
| `PTY_DATA` | terminal output of a worker thread; `reset: true` means replace the screen buffer |
| `CLI_INSTALL_PROGRESS` | progress of `POST /api/cli-store/{id}/install` (also `FAILED` at once for an unknown id or a CLI that must be installed by hand) |
| `THREAD_INPUT_SETTLED` | Rust kernel only: what became of a numbered line for a member (`inputId` of `POST /api/threads/{id}/intervene`) whose sender did not get to know it: the answer was `409 THREAD_INPUT_WRITING`, or the sender had gone before one. Sent once, when the write is over: `outcome` is `handed-over`, `not-typed` or `unconfirmed` (the member ended meanwhile; whether it read the line is not known), the latter two with the `error`, and `code` if there is one, that the answer would have carried. None for a line that was answered with what became of it, for one without a number, and when the kernel itself failed: then sending it again under its number is how to find out. Goes to every socket; not in the resume snapshot and not replayed |
| `AGENTS_UPDATED` | agent list or CLI store changed (scan, quota refresh, provider/custom agent changes, supervisor change, local relay changes, install finished, a worker started, ended, was paused or resumed) |
| `MEMORY_ADDED` | a project memory was created or changed (`POST`/`PATCH /api/memories`) |
| `SKILLS_UPDATED` | skill library changed |
| `PROVIDERS_UPDATED` | providers or custom agents changed |
| `ROUTING_POLICY_UPDATED` | routing policy or the candidate pool changed |
| `ERROR` | background orchestration failed after an HTTP request had already been answered |
| `WORLD_PROFILE_UPDATED` | Rust kernel only: the world was renamed (`PATCH /api/world/profile`); carries the new `world` |
| `MEMBER_PROFILE_UPDATED` | Rust kernel only: a member profile changed (`PATCH /api/world/members/{agentId}`, or equipping/emptying a slot when something changed); carries the whole `member` |
| `WORLD_LAYOUT_UPDATED` | Rust kernel only: the office layout changed (furniture placed, moved or put away, decor chosen or cleared: the four `/api/world/layout/...` routes); carries the whole new `layout`. One event per real change, none for a request that changes nothing or is refused, and none for buying a room expansion (which raises `layout.level`; `LEDGER_APPENDED` carries it) |
| `WORLD_MILESTONE` | Rust kernel only: milestones were reached just now (by a payroll, a purchase, a layout change, or a member becoming available); carries `milestones`, never empty. Sent once per milestone, after the change is committed and after the `LEDGER_APPENDED` that brings its coins and items. Milestones the check at kernel start finds (`backfilled: true`) send none: `GET /api/world` lists them |
| `LEDGER_APPENDED` | Rust kernel only: ledger entries were committed: all salaries of one merged run (member pay and treasury share in the same event, with the `bonus` and `reward` entries of milestones it reached), or one purchase; `acquired` lists the items a purchase or a reward added; carries the new `balances`. `entries` are in ascending id order (oldest first), the reverse of the newest-first pages of `GET /api/world/ledger`. Sent after the transaction commits, never for a duplicate purchase request |
| `LOCAL_PROJECT_UPDATED` | Rust kernel only: a local folder project was added, changed or removed (`/api/local-projects`), or its import or refresh moved on: at once for every new phase, otherwise at most once a second. Carries the whole `project` (its report comes from `GET /api/local-projects/{id}`), or `null` once it was removed. Goes to every socket; not in the resume snapshot and not replayed (`GET /api/local-projects` after a reconnect) |
| `LOCAL_COPY_PROGRESS` | Rust kernel only: how far a `DELETE /api/local-projects/{id}` or `/api/local-projects/leftovers/{name}` is. `id` is that of the copy (the first twelve characters of the name). `step: looking`: `files` were looked at so far, and nothing is deleted; `POST /api/local-projects/{id}/cancel` stops it. `step: deleting`: so many are gone, and it cannot be stopped any more. `total` is `null` while nobody counted; the last look before a deletion knows it. The first one is sent at once and one at each new step, otherwise at most two a second and only when the number changed; none says that it is over, which the answer to the request does. Goes to every socket; not in the resume snapshot and not replayed |
| `ORG_UPDATED` | Rust kernel only: the organization changed (`PUT /api/org` or `POST /api/org/import`); carries the whole new `org`, as `GET /api/org` answers it. None for a write that changes nothing or is refused. `org.revision` goes up by one on every change, so a client keeps whichever has the higher one. Goes to every socket; not in the resume snapshot and not replayed (`GET /api/org` after a reconnect) |
| `SCHEDULE_UPDATED` | Rust kernel only: a scheduled task was created, changed, ran, was skipped or was deleted; carries the whole `schedule` as `GET /api/schedules/{id}` answers it, or `null` once it is deleted, with `sessionId` and `scheduleId`. None for a change that changes nothing, and none for tasks deleted together with their session. Goes to every socket; not in the resume snapshot and not replayed (`GET /api/sessions/{id}/schedules` after reconnecting). |
| `SCHEDULE_RUN_ADDED` | Rust kernel only: a run row was added, or a repeated skip was folded into the latest one: the same `run.id` again with higher `occurrences`. A posted run whose planning breaks off is sent once more, with `reasonCode` `turn_failed`, without a `SCHEDULE_UPDATED` after it. A posted run is sent after `MESSAGE_ADDED` of its message. Followed by `SCHEDULE_UPDATED`. Goes to every socket; not replayed. |
| `WORKTREE_LEFTOVERS_UPDATED` | Rust kernel only: payload-free signal (`{ "type": "WORKTREE_LEFTOVERS_UPDATED" }`) sent after the leftover member work-tree list is written to disk or after the startup scan finishes (whether `done` or `not-updated`). Clients re-fetch `GET /api/worktree-leftovers`. Goes to every socket; not in the resume snapshot and not replayed. |

The five small-world events go to every socket, whatever session it subscribed to, and are not part of the resume snapshot and not replayed. How a client catches up after a reconnect is up to it (for example `GET /api/world` again; its `ledgerHead` tells which ledger entries the snapshot already includes); the contract requires no particular way. `MEMBER_PROFILE_UPDATED` carries the member `revision`, which goes up by one on every real change (profile edits and equipment changes; a no-op equip or unequip neither raises it nor sends the event), so a client keeps whichever of snapshot and event has the higher revision. `WORLD_LAYOUT_UPDATED` works the same way with `layout.revision`. A client must ignore event types it does not know, which is what lets these events be added without a protocol version change. Their routes and types: `world-operations.json` and `packages/shared/src/world.ts`. The Rust kernel sends all five *(historical: the former TypeScript kernel, removed in D1 at baseline `5cd67ea`, sent none)*. `LEDGER_APPENDED` lists each committed ledger entry once.

Where one HTTP request causes several events (for example `POST /api/providers` sends `PROVIDERS_UPDATED` then `AGENTS_UPDATED`), they are sent in that order. The kernel queues them before it writes the HTTP response, but they travel on another connection, so a client must not assume it receives them before the response.

Provider objects in events carry masked keys only, never the stored secret.

## What the conformance suite checks

Every event any test sees is validated against the schema; a mismatch fails the test. Observed deterministically: `SESSION_RESUMED`, `SESSION_UPDATED`, `MESSAGE_ADDED`, `AGENTS_UPDATED`, `CLI_INSTALL_PROGRESS`, `SKILLS_UPDATED`, `PROVIDERS_UPDATED`, `ROUTING_POLICY_UPDATED`, `MEMORY_ADDED`. The other seven core events are covered by the scripted supervisor/worker flow suites (`flow-*.test.ts`), and the five small-world events (`WORLD_PROFILE_UPDATED`, `MEMBER_PROFILE_UPDATED`, `LEDGER_APPENDED`, `WORLD_LAYOUT_UPDATED`, `WORLD_MILESTONE`) are covered by `world-*.test.ts` when `AO_KERNEL_FEATURES` includes `world`; `LOCAL_PROJECT_UPDATED` by `local-projects.test.ts`; `LOCAL_COPY_PROGRESS` by `local-removal.test.ts`; `ORG_UPDATED` by `org.test.ts`; `SCHEDULE_UPDATED` and `SCHEDULE_RUN_ADDED` by `schedules.test.ts`; `WORKTREE_LEFTOVERS_UPDATED` by `flow-leftovers.test.ts`. Any remaining gap is listed with its reason in [`uncovered.json`](./uncovered.json). All three client messages are sent by the suite.
