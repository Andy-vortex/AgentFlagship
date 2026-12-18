import assert from 'node:assert/strict';
import { readdirSync } from 'node:fs';
import path from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { describe, it } from 'node:test';
import { startKernel, type Kernel } from '../src/kernel.js';
import { dbPath } from '../src/world-db.js';

// Cases for planner rulings the Rust kernel does not follow yet (rulings on the W6 report). They are
// kept apart so world-profile.test.ts and world-migration.test.ts can be marked pass meanwhile; this
// file is not-yet in docs/kernel-contract/rust-kernel-progress.json. When a kernel passes a case,
// move it to its own file (named below) and delete it here; when the file is empty, delete it.
//
// - ruling 4 (world-profile.test.ts): text is trimmed with JavaScript's trim() set, so U+FEFF at
//   either end is trimmed away before the characters are checked, and U+0085 (not in that set) is
//   not: at either end it is a control character and refused.
// - ruling 7 (world-profile.test.ts): U+200D is allowed between emoji only.
// - ruling 11 (world-migration.test.ts): a database above version 7 is refused without opening it
//   for writing, so no -wal or -shm file appears.
//
// The world routes exist in the Rust kernel only; a kernel that has them is announced by listing
// `world` in AO_KERNEL_FEATURES, otherwise the file is skipped.
const features = (process.env.AO_KERNEL_FEATURES ?? '').split(',').map(f => f.trim());
const skip = features.includes('world') ? false : 'AO_KERNEL_FEATURES does not list world';

async function expect(kernel: Kernel, key: 'PATCH /api/world/profile' | 'PATCH /api/world/members/{agentId}', body: Record<string, unknown>, status: number, code: string | null, label: string): Promise<any> {
  const answer = key === 'PATCH /api/world/profile'
    ? await kernel.api<any>(key, { body })
    : await kernel.api<any>(key, { params: { agentId: 'codex' }, body });
  assert.equal(answer.status, status, `${label}: ${JSON.stringify(answer.body)}`);
  if (code) assert.equal(answer.body.code, code, label);
  return answer.body;
}

describe('world rulings not followed yet', { skip }, () => {
  it('U+FEFF at either end is trimmed away before the check, as trim() in JavaScript does (ruling 4)', async t => {
    const kernel = await startKernel(t);
    const world = await expect(kernel, 'PATCH /api/world/profile', { displayName: '\ufeff名字\ufeff' }, 200, null, 'world name');
    assert.equal(world.world.displayName, '名字');
    const mixed = await expect(kernel, 'PATCH /api/world/profile', { displayName: ' \t\u3000\ufeff新名字\r\n\u3000' }, 200, null, 'world name, mixed');
    assert.equal(mixed.world.displayName, '新名字');
    const member = await expect(kernel, 'PATCH /api/world/members/{agentId}', { displayName: '\ufeff小林', toneText: '\ufeff语气\r\n', catchphrase: '\n稳了\ufeff' }, 200, null, 'member texts');
    assert.deepEqual([member.member.displayName, member.member.toneText, member.member.catchphrase], ['小林', '语气', '稳了']);
    const blank = await expect(kernel, 'PATCH /api/world/members/{agentId}', { toneText: '\n\t\ufeff' }, 200, null, 'blank tone text');
    assert.equal(blank.member.toneText, '');
    await expect(kernel, 'PATCH /api/world/members/{agentId}', { displayName: '小\ufeff林' }, 400, 'INVALID_MEMBER_PROFILE', 'inside a name');
  });

  it('U+0085 is not trimmed (it is not in the trim() set of JavaScript): at either end it is refused as a control character (ruling 4)', async t => {
    const kernel = await startKernel(t);
    await expect(kernel, 'PATCH /api/world/profile', { displayName: '\u0085名字' }, 400, 'INVALID_WORLD_PROFILE', 'world name');
    await expect(kernel, 'PATCH /api/world/profile', { displayName: '名字\u0085' }, 400, 'INVALID_WORLD_PROFILE', 'world name, end');
    for (const field of ['displayName', 'toneText', 'catchphrase']) {
      await expect(kernel, 'PATCH /api/world/members/{agentId}', { [field]: '\u0085小林' }, 400, 'INVALID_MEMBER_PROFILE', field);
    }
  });

  it('U+200D joins emoji only: combined emoji are accepted, a joiner elsewhere is refused (ruling 7)', async t => {
    const kernel = await startKernel(t);
    // Allowed when the character before is in U+2190–U+2BFF or U+1F000–U+1FAFF or is U+FE0F, and the
    // one after is in U+2190–U+2BFF or U+1F000–U+1FAFF.
    for (const [label, text] of [['technologist', '👨\u200d💻'], ['heart on fire', '\u2764\ufe0f\u200d🔥'], ['family', '👨\u200d👩\u200d👧'], ['between words', '小林👩\u200d🔬在']] as const) {
      const member = await expect(kernel, 'PATCH /api/world/members/{agentId}', { displayName: text }, 200, null, 'member ' + label);
      assert.equal(member.member.displayName, text, label);
      const world = await expect(kernel, 'PATCH /api/world/profile', { displayName: text }, 200, null, 'world ' + label);
      assert.equal(world.world.displayName, text, label);
    }
    const tone = await expect(kernel, 'PATCH /api/world/members/{agentId}', { toneText: '爱用👨\u200d💻', catchphrase: '\u2764\ufe0f\u200d🔥' }, 200, null, 'tone text and catchphrase');
    assert.deepEqual([tone.member.toneText, tone.member.catchphrase], ['爱用👨\u200d💻', '\u2764\ufe0f\u200d🔥']);
    for (const [label, text] of [['between letters', '小\u200d林'], ['at the start', '\u200d小林'], ['at the end', '小林\u200d'], ['after an emoji at the end', '👨\u200d'],
      ['before an emoji at the start', '\u200d👨'], ['letter then emoji', '林\u200d👨'], ['emoji then letter', '👨\u200d林'], ['two joiners', '👨\u200d\u200d💻']] as const) {
      await expect(kernel, 'PATCH /api/world/members/{agentId}', { displayName: text }, 400, 'INVALID_MEMBER_PROFILE', 'member ' + label);
      await expect(kernel, 'PATCH /api/world/profile', { displayName: text }, 400, 'INVALID_WORLD_PROFILE', 'world ' + label);
    }
  });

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
