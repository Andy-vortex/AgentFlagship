import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { repoRoot } from './contract.js';
import type { Kernel, ServerEvent } from './kernel.js';

// A kernel is ready before all that its start writes is on the disk. What follows then, in the background, in the
// data folder (apart from `logs/`):
//   - the list of folders no conversation uses, `worktree-leftovers.json`, with its `.lock`, and a `.tmp` that is
//     there only until it is renamed (crates/kernel/src/worktree_unused.rs, `list_on_start`);
//   - the team milestones, a write into the database (crates/kernel/src/world/events.rs, `watch_team`).
// A test that compares the data folder before and after something, or writes one of these files itself, has to wait
// until the kernel says that it is done with them. Both waits are for an event and a question to the kernel.

/** How long an event of the start may take; the limit of the test is the one that matters. */
const EVENT_LIMIT_MS = 60_000;

/**
 * Asks until `done` says so, and again only after an event of this type. The events from before a question are
 * forgotten first, and the kernel sends the event after what it tells of is done: none is missed.
 */
async function once<T>(kernel: Kernel, event: string, ask: () => Promise<T>, done: (answer: T) => boolean): Promise<T> {
  const events = await kernel.ws<ServerEvent>();
  try {
    for (;;) {
      events.clear();
      const answer = await ask();
      if (done(answer)) return answer;
      await events.waitFor(event, () => true, EVENT_LIMIT_MS);
    }
  } finally {
    await events.close();
  }
}

/** The start has looked for left-over folders, and the list of them is written and under its own name. */
export async function leftoversListed(kernel: Kernel): Promise<void> {
  const list = await once(kernel, 'WORKTREE_LEFTOVERS_UPDATED',
    async () => (await kernel.api<{ checked: string; why: string | null }>('GET /api/worktree-leftovers')).body,
    answer => answer.checked !== 'not-yet');
  assert.equal(list.checked, 'done', `the start could not list the left-over folders: ${list.why}`);
}

/**
 * From here on a kernel nobody asks for anything leaves its data folder (apart from `logs/`) as it is. Call it after
 * the last request that writes: it ends with one that reads the database, since the first read after a write still
 * notes in `history.db-shm` how far it reads.
 */
export async function startWritesDone(kernel: Kernel): Promise<void> {
  await leftoversListed(kernel);
  const { agents } = (await kernel.api<{ agents: Array<{ installed: boolean }> }>('GET /api/agents')).body;
  const available = agents.filter(agent => agent.installed).length;
  const all = JSON.parse(readFileSync(path.join(repoRoot, 'crates', 'kernel', 'assets', 'world-milestones.json'), 'utf8')) as Array<{ id: string; metric: string; target: number }>;
  const reached = all.filter(one => one.metric === 'team' && one.target <= available).map(one => one.id);
  await once(kernel, 'WORLD_MILESTONE',
    async () => (await kernel.api<{ milestones: Array<{ id: string }> }>('GET /api/world')).body.milestones.map(one => one.id),
    stored => reached.every(id => stored.includes(id)));
}
