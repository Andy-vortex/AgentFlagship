import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { after, before, describe, it } from 'node:test';
import { repoRoot } from '../src/contract.js';
import { kernelFeatures, startKernel, type EventSocket, type Kernel } from '../src/kernel.js';
import { dbPath } from '../src/world-db.js';

// Milestones: what the kernel finds at start in an office that has a history (marked, paid once, not
// announced), and what a purchase, a room and the layout reach while it runs (announced once each).
// Milestones a real payroll reaches are in world-salary.test.ts; those of an upgraded version 8
// database in world-migration-layout.test.ts. Bonuses, reward items and every counting rule: the unit
// tests of crates/kernel/src/world/milestones.rs.
//
// Sources: docs/kernel-contract/world-operations.json, ws.md; packages/shared/src/world.ts
// (MILESTONES, WorldMilestone, MemberStats); crates/kernel/assets/world-milestones.json.
//
// The history is written into the database while no kernel runs on it, exactly as the kernel writes
// salaries, so its start-up check finds the ledger sound.

const features = kernelFeatures();
const skip = features.includes('world') ? false : 'AO_KERNEL_FEATURES does not list world';

interface Definition { id: string; scope: 'company' | 'member'; metric: string; target: number; bonus?: number }
const definitions = JSON.parse(readFileSync(path.join(repoRoot, 'crates', 'kernel', 'assets', 'world-milestones.json'), 'utf8')) as Definition[];
const DAY = 86_400_000;
const START = Date.now() - 200 * DAY;
/** Deliveries before the first look: codex 30 of the hardest tier without a rework, claude 21 reworked ones. */
const HISTORY = [...Array.from({ length: 30 }, () => ({ agent: 'codex', rework: 0 })), ...Array.from({ length: 21 }, () => ({ agent: 'claude', rework: 1 }))];
const pays = ({ rework }: { rework: number }) => 100 * (3 - rework);

describe('milestones', { skip }, () => {
  const cleanups: Array<() => unknown> = [];
  const suite = { after: (fn: () => unknown) => { cleanups.push(fn); } };
  let kernel: Kernel;
  let events: EventSocket<any>;
  let sessionId: string;
  let fences = 0;
  /** Team milestones depend on how many command-line tools the machine under test offers; left out. */
  const own = (milestones: any[]) => milestones.filter(m => !m.id.startsWith('team-'));

  async function start(reuse?: Kernel): Promise<void> {
    kernel = await startKernel(suite, reuse ? { reuse: { root: reuse.root, home: reuse.home, workspace: reuse.workspace } } : {});
    events = await kernel.ws<any>();
    sessionId = (await kernel.api<any>('GET /api/bootstrap')).body.activeSession.session.id;
  }
  before(async () => {
    await start();
    await events.close();
    await kernel.stop();
    const db = new DatabaseSync(dbPath(kernel.home));
    try {
      db.exec('BEGIN;');
      const salary = db.prepare(`INSERT INTO world_ledger (id, entry_key, kind, agent_id, gross, member_delta, treasury_delta, run_id, task_id, base_tier, rework_count, final_tier, created_at, treasury_pct)
        VALUES (?, ?, 'salary', ?, ?, ?, ?, 'run_old', ?, 3, ?, ?, ?, 20)`);
      HISTORY.forEach((d, i) => {
        const gross = pays(d);
        salary.run(i + 1, `salary:run_old:t${i + 1}`, d.agent, gross, gross * 0.8, gross * 0.2, `t${i + 1}`, d.rework, 3 - d.rework, START + i);
      });
      db.prepare("INSERT INTO member_profiles (agent_id, display_name, revision, created_at, updated_at) VALUES ('codex', '老码', 1, ?, ?)").run(START, START);
      db.exec('COMMIT;');
    } finally { db.close(); }
    await start(kernel);
  }, { timeout: 120_000 });
  after(async () => { for (const fn of cleanups.reverse()) await fn(); });

  async function snapshot(): Promise<any> {
    const answer = await kernel.api<any>('GET /api/world');
    assert.equal(answer.status, 200, JSON.stringify(answer.body));
    return answer.body;
  }
  /** World events after event number `mark`, once everything sent before now has arrived. */
  async function worldEvents(mark: number): Promise<any[]> {
    const title = 'fence ' + ++fences;
    assert.equal((await kernel.api('PATCH /api/sessions/{id}', { params: { id: sessionId }, body: { title } })).status, 200);
    await events.waitFor('SESSION_UPDATED', e => e.session.title === title);
    return events.events.slice(mark).filter(e => ['LEDGER_APPENDED', 'WORLD_LAYOUT_UPDATED'].includes(e.type) || (e.type === 'WORLD_MILESTONE' && own(e.milestones).length > 0));
  }
  const buy = async (itemId: string) => {
    const answer = await kernel.api<any>('POST /api/world/purchases', { body: { itemId, payer: { kind: 'treasury' }, requestId: 'req-' + itemId.replaceAll('.', '-') } });
    assert.equal(answer.status, 200, JSON.stringify(answer.body));
    return answer.body;
  };
  /** One request reaches the company milestone `id`: announced once, in the snapshot, nothing paid. */
  async function reaches(id: string, request: () => Promise<unknown>): Promise<void> {
    const mark = events.events.length;
    const was = await snapshot();
    await request();
    const event = await events.waitFor('WORLD_MILESTONE', e => e.milestones.some((m: any) => m.id === id));
    assert.equal(event.milestones.length, 1);
    const [milestone] = event.milestones;
    assert.deepEqual({ ...milestone, achievedAt: 0 }, { id, agentId: null, achievedAt: 0, backfilled: false, bonus: 0 });
    const seen = await worldEvents(mark);
    assert.equal(seen.filter(e => e.type === 'WORLD_MILESTONE').length, 1, 'announced once');
    const now = await snapshot();
    assert.deepEqual(own(now.milestones).filter(m => m.id === id), [milestone]);
    assert.equal(own(now.milestones).length, own(was.milestones).length + 1);
  }

  it('an office with a history gets what it had reached: marked, at the time it was reached, each bonus once', { timeout: 60_000 }, async () => {
    const world = await snapshot();
    const clean = HISTORY.filter(d => d.rework === 0).length;
    const expected = definitions.filter(d => d.scope === 'company' && ((d.metric === 'deliveries' && d.target <= HISTORY.length) || (d.metric === 'cleanTier3' && d.target <= clean)));
    assert.deepEqual(expected.map(d => d.id), ['delivery-1', 'delivery-10', 'delivery-50', 'tier3-clean-1', 'tier3-clean-25']);
    const company = own(world.milestones).filter(m => m.agentId === null);
    assert.deepEqual(company.map(m => [m.id, m.bonus, m.backfilled, m.achievedAt]).sort(),
      expected.map(d => [d.id, d.bonus, true, START + d.target - 1]).sort());
    const bonus = expected.reduce((sum, d) => sum + d.bonus!, 0);
    const salaries = HISTORY.reduce((sum, d) => sum + pays(d), 0);
    assert.equal(world.balances.treasury, salaries * 0.2 + bonus);
    assert.deepEqual(world.memberStats.codex, {
      deliveries: 30, cleanTier3: 30, reworkedDelivered: 0, firstPaidAt: START, joinedAt: START,
      badges: ['member-delivery-1', 'member-clean-1', 'member-delivery-10', 'member-clean-10', 'member-days-30', 'member-days-100'],
    });
    assert.deepEqual([world.memberStats.claude.reworkedDelivered, world.memberStats.claude.cleanTier3, world.memberStats.claude.joinedAt], [21, 0, null]);
    assert.ok(world.memberStats.claude.badges.includes('member-rework-10'));
  });

  it('a purchase, a room, furniture and decor each reach theirs once; doing it again reaches nothing', { timeout: 60_000 }, async () => {
    let books: any;
    await reaches('first-purchase', async () => { books = await buy('furniture.books'); });
    const { layout } = await snapshot();
    const place = (col: number, revision: number) => kernel.api('PUT /api/world/layout/placements/{ownedId}', { params: { ownedId: books.owned.id }, body: { col, row: 10, rotation: 0, revision } });
    await reaches('first-placement', () => place(0, layout.revision));
    const mark = events.events.length;
    await place(1, layout.revision + 1);
    await kernel.api('DELETE /api/world/layout/placements/{ownedId}', { params: { ownedId: books.owned.id }, query: { revision: String(layout.revision + 2) } });
    const floor = await buy('decor.floor.tile');
    assert.deepEqual((await worldEvents(mark)).filter(e => e.type === 'WORLD_MILESTONE'), []);
    await reaches('first-decor', () => kernel.api('PUT /api/world/layout/decor/{slot}', { params: { slot: 'floor' }, body: { ownedId: floor.owned.id, revision: layout.revision + 3 } }));
    await reaches('level-1', () => buy('room.open-plan'));
  });

  it('a member wears a badge it has reached: in the answer, the event and the snapshot, and another edit keeps it', { timeout: 60_000 }, async () => {
    const patch = (agentId: string, body: unknown) => kernel.api<any>('PATCH /api/world/members/{agentId}', { params: { agentId }, body });
    const worn = async (agentId: string) => (await snapshot()).members.find((m: any) => m.agentId === agentId).pinnedBadge;
    const put = await patch('codex', { pinnedBadge: 'member-days-100' });
    assert.equal(put.status, 200, JSON.stringify(put.body));
    assert.equal(put.body.member.pinnedBadge, 'member-days-100');
    const event = await events.waitFor('MEMBER_PROFILE_UPDATED', e => e.member.pinnedBadge === 'member-days-100');
    assert.deepEqual(event.member, put.body.member);
    assert.equal((await patch('codex', { catchphrase: '稳了' })).body.member.pinnedBadge, 'member-days-100');
    // claude's badges are not codex's, and the company's are nobody's.
    for (const badge of ['member-rework-10', 'delivery-1']) {
      const refused = await patch('codex', { pinnedBadge: badge });
      assert.deepEqual([refused.status, refused.body.code], [400, 'INVALID_MEMBER_PROFILE'], badge);
    }
    assert.equal(await worn('codex'), 'member-days-100');
    assert.equal((await patch('claude', { pinnedBadge: 'member-rework-10' })).status, 200);
    assert.equal((await patch('claude', { pinnedBadge: null })).body.member.pinnedBadge, null);
    assert.deepEqual([await worn('codex'), await worn('claude')], ['member-days-100', null]);
  });

  it('PUT /api/world/milestones/seen adds what the user has seen: only what was reached, never less, no event', { timeout: 60_000 }, async () => {
    const see = (milestones: unknown) => kernel.api<any>('PUT /api/world/milestones/seen', { body: { milestones } });
    const first = { id: 'delivery-1', agentId: null };
    const mine = { id: 'member-delivery-1', agentId: 'codex' };
    const mark = events.events.length;
    assert.equal((await snapshot()).milestonesSeen, null);
    const nothing = await see([]);
    assert.deepEqual([nothing.status, nothing.body], [200, { milestonesSeen: [] }]);
    assert.deepEqual((await snapshot()).milestonesSeen, []);
    assert.deepEqual((await see([mine, first, { id: 'delivery-500', agentId: null }, { id: 'member-delivery-1', agentId: 'nobody' }])).body.milestonesSeen.map((m: any) => m.id).sort(), [first.id, mine.id]);
    const { milestonesSeen } = (await see([first])).body;
    assert.equal(milestonesSeen.length, 2, 'nothing is unseen again');
    for (const bad of [undefined, {}, ['delivery-1'], [{ id: 'delivery-1', agentId: 1 }], [{ agentId: null }], Array.from({ length: 5001 }, () => first)]) {
      const refused = await see(bad);
      assert.deepEqual([refused.status, refused.body.code], [400, 'INVALID_MILESTONES_SEEN']);
    }
    assert.deepEqual((await snapshot()).milestonesSeen, milestonesSeen);
    assert.deepEqual(await worldEvents(mark), []);
  });

  it('a restart finds nothing more and pays nothing again', { timeout: 60_000 }, async () => {
    const was = await snapshot();
    await events.close();
    await kernel.stop();
    await start(kernel);
    const now = await snapshot();
    assert.deepEqual([now.milestones, now.memberStats, now.balances, now.ledgerHead], [was.milestones, was.memberStats, was.balances, was.ledgerHead]);
    assert.equal(now.milestonesSeen.length, 2);
    assert.deepEqual([now.milestonesSeen, now.members], [was.milestonesSeen, was.members], 'worn badges and what was seen are kept');
    assert.deepEqual((await worldEvents(0)).filter(e => e.type === 'WORLD_MILESTONE'), []);
    assert.deepEqual(events.invalid.map(e => e.message), []);
  });
});
