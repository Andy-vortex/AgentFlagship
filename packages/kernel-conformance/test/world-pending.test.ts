import assert from 'node:assert/strict';
import { readdirSync } from 'node:fs';
import path from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { describe, it } from 'node:test';
import { startKernel } from '../src/kernel.js';
import { dbPath } from '../src/world-db.js';

// Cases for planner rulings the Rust kernel does not follow yet (rulings on the W6 report). They are
// kept apart so world-profile.test.ts and world-migration.test.ts can be marked pass meanwhile; this
// file is not-yet in docs/kernel-contract/rust-kernel-progress.json. When a kernel passes a case,
// move it to its own file (named below) and delete it here; when the file is empty, delete it.
//
// - ruling 11 (world-migration.test.ts): a database above version 7 is refused without opening it
//   for writing, so no -wal or -shm file appears.
//
// The world routes exist in the Rust kernel only; a kernel that has them is announced by listing
// `world` in AO_KERNEL_FEATURES, otherwise the file is skipped.
const features = (process.env.AO_KERNEL_FEATURES ?? '').split(',').map(f => f.trim());
const skip = features.includes('world') ? false : 'AO_KERNEL_FEATURES does not list world';

describe('world rulings not followed yet', { skip }, () => {
  it('a database above version 7 is refused without opening it for writing: no file appears in the data folder (ruling 11)', async t => {
    const first = await startKernel(t);
    await first.stop();
    const db = new DatabaseSync(dbPath(first.home));
    try { db.exec('PRAGMA user_version = 8'); } finally { db.close(); }
    const folder = path.dirname(dbPath(first.home));
    const before = readdirSync(folder).sort();
    await assert.rejects(startKernel(t, { reuse: { root: first.root, home: first.home, workspace: first.workspace } }), /kernel exited before it was ready/);
    const after = readdirSync(folder).sort();
    // The log folder exists from the first start; its files may grow, but no new entry may appear.
    assert.deepEqual(after.filter(f => !before.includes(f)), [], 'no new file next to history.db');
  });
});
