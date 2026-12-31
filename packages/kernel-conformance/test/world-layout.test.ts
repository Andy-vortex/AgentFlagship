import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { after, before, describe, it } from 'node:test';
import { repoRoot } from '../src/contract.js';
import { kernelFeatures, startKernel, type EventSocket, type Kernel } from '../src/kernel.js';
import { dbPath } from '../src/world-db.js';

// The office layout: the four /api/world/layout routes, their refusals, the revision, the
// WORLD_LAYOUT_UPDATED event, and that everything is still there after a restart. Also: the
// equipment routes know all nine slots.
//
// Sources: docs/kernel-contract/world-operations.json; packages/shared/src/world.ts (WorldLayout,
// PlaceFurnitureRequest); crates/kernel/assets/office-grid.json (which cells are free per level).
//
// The things to place are written into the database while no kernel runs on it: one salary fills
// the treasury, then one purchase entry and one owned item each, exactly as the kernel writes them,
// so its start-up check of the ledger finds them sound. Nothing in the layout costs money.

const features = kernelFeatures();
const skip = features.includes('world') ? false : 'AO_KERNEL_FEATURES does not list world';

const PLACE = 'PUT /api/world/layout/placements/{ownedId}';
const PUT_AWAY = 'DELETE /api/world/layout/placements/{ownedId}';
const CHOOSE = 'PUT /api/world/layout/decor/{slot}';
const CLEAR = 'DELETE /api/world/layout/decor/{slot}';
const EQUIP = 'PUT /api/world/members/{agentId}/equipment/{slot}';
const MEMBER = 'codex';
const LIMIT = 120;

interface Grid { level: number; cols: number; rows: number; cells: string[] }
const grids = (JSON.parse(readFileSync(path.join(repoRoot, 'crates', 'kernel', 'assets', 'office-grid.json'), 'utf8')) as { levels: Grid[] }).levels;
/** Free cells of a level, row by row. */
const free = (level: number) => grids[level].cells.flatMap((cells, row) => [...cells].flatMap((c, col) => (c === '.' ? [{ col, row }] : [])));

interface CatalogItem { id: string; category: string; slot?: string; decorSlot?: string; footprint?: { w: number; d: number }; assetKey: string; price: number }
const catalog = (JSON.parse(readFileSync(path.join(repoRoot, 'crates', 'kernel', 'assets', 'world-catalog.json'), 'utf8')) as { items: CatalogItem[] }).items;
const pick = (what: string, filter: (i: CatalogItem) => boolean): CatalogItem => {
  const item = catalog.find(filter);
  assert.ok(item, 'the catalog has ' + what);
  return item;
};
const small = pick('a 1 × 1 piece of furniture', i => i.category === 'furniture' && i.footprint?.w === 1 && i.footprint.d === 1);
const wide = pick('a 2 × 1 piece of furniture', i => i.category === 'furniture' && i.footprint?.w === 2 && i.footprint.d === 1);
const floors = catalog.filter(i => i.decorSlot === 'floor');
const wall = pick('a wall', i => i.decorSlot === 'wall');
const room = pick('the first room expansion', i => i.id === 'room.open-plan');
const shirt = pick('a top', i => i.category === 'apparel' && i.slot === 'top');

const own = (n: number) => 'own_' + n.toString(16).padStart(16, '0');
/** What the office owns: 1 and 2 small pieces, 3 a wide one, 4 and 5 floors, 6 a wall, 7 a member's shirt. */
const ITEMS: Array<[CatalogItem, string | null]> = [[small, null], [small, null], [wide, null], [floors[0], null], [floors[1], null], [wall, null], [shirt, MEMBER]];

function add(file: string, change: (db: DatabaseSync, buy: (n: number, item: CatalogItem, member: string | null) => void) => void): void {
  const db = new DatabaseSync(file);
  try {
    db.exec('PRAGMA foreign_keys = ON; BEGIN;');
    const entry = db.prepare(`INSERT INTO world_ledger (id, entry_key, kind, agent_id, gross, member_delta, treasury_delta, item_id, request_json, created_at)
      VALUES (?, ?, 'purchase', ?, ?, ?, ?, ?, ?, ?)`);
    const owned = db.prepare('INSERT INTO world_owned_items (id, item_id, owner, ledger_id, acquired_at) VALUES (?, ?, ?, ?, ?)');
    const nextId = db.prepare('SELECT max(id) + 1 AS id FROM world_ledger');
    change(db, (n, item, member) => {
      const payer = member ? { kind: 'member', agentId: member } : { kind: 'treasury' };
      // The kernel writes entries of its own (milestone bonuses) between two calls.
      const ledgerId = nextId.get()!.id as number;
      const { changes } = entry.run(ledgerId, `purchase:req-layout-${n}`, member, item.price, member ? -item.price : 0, member ? 0 : -item.price, item.id, JSON.stringify({ itemId: item.id, payer }), ledgerId);
      assert.equal(changes, 1, `purchase ${n} is written`);
      owned.run(own(n), item.id, member ? 'member:' + member : 'treasury', ledgerId, ledgerId);
    });
    db.exec('COMMIT;');
  } finally { db.close(); }
}

describe('office layout', { skip }, () => {
  const cleanups: Array<() => unknown> = [];
  const suite = { after: (fn: () => unknown) => { cleanups.push(fn); } };
  let kernel: Kernel;
  let events: EventSocket<any>;
  let sessionId: string;
  let fences = 0;

  async function start(reuse?: Kernel): Promise<void> {
    kernel = await startKernel(suite, reuse ? { reuse: { root: reuse.root, home: reuse.home, workspace: reuse.workspace } } : {});
    events = await kernel.ws<any>();
    sessionId = (await kernel.api<any>('GET /api/bootstrap')).body.activeSession.session.id;
  }
  /** Stops the kernel, changes its database, starts it again. */
  async function between(change: Parameters<typeof add>[1]): Promise<void> {
    await events.close();
    await kernel.stop();
    add(dbPath(kernel.home), change);
    await start(kernel);
  }
  before(async () => {
    await start();
    await between((db, buy) => {
      db.prepare(`INSERT INTO world_ledger (id, entry_key, kind, agent_id, gross, member_delta, treasury_delta, run_id, task_id, base_tier, rework_count, final_tier, created_at, treasury_pct)
        VALUES (1, 'salary:run_layout:t1', 'salary', ?, 1000000, 500000, 500000, 'run_layout', 't1', 3, 0, 3, 1, 50)`).run(MEMBER);
      ITEMS.forEach(([item, member], i) => buy(i + 1, item, member));
    });
  }, { timeout: 120_000 });
  after(async () => { for (const fn of cleanups.reverse()) await fn(); });

  async function snapshot(): Promise<any> {
    const answer = await kernel.api<any>('GET /api/world');
    assert.equal(answer.status, 200, JSON.stringify(answer.body));
    return answer.body;
  }
  const layout = async () => (await snapshot()).layout;
  /** Layout events since `mark`, once everything sent before now has arrived. */
  async function layoutEvents(mark: number): Promise<any[]> {
    const title = 'fence ' + ++fences;
    assert.equal((await kernel.api('PATCH /api/sessions/{id}', { params: { id: sessionId }, body: { title } })).status, 200);
    await events.waitFor('SESSION_UPDATED', e => e.session.title === title);
    return events.events.slice(mark).filter(e => e.type === 'WORLD_LAYOUT_UPDATED');
  }
  type Request = () => Promise<{ status: number; body: any }>;
  const place = (n: number, body: unknown): Request => () => kernel.api<any>(PLACE, { params: { ownedId: own(n) }, body });
  const putAway = (n: number, revision?: number | string): Request => () =>
    kernel.api<any>(PUT_AWAY, { params: { ownedId: own(n) }, ...(revision !== undefined ? { query: { revision: String(revision) } } : {}) });
  const choose = (slot: string, n: number, revision?: unknown): Request => () =>
    kernel.api<any>(CHOOSE, { params: { slot }, body: revision === undefined ? { ownedId: own(n) } : { ownedId: own(n), revision } });
  const clear = (slot: string, revision?: number | string): Request => () =>
    kernel.api<any>(CLEAR, { params: { slot }, ...(revision !== undefined ? { query: { revision: String(revision) } } : {}) });

  /** 200, the revision one higher, exactly one event carrying the answer, the snapshot agrees. */
  async function changed(request: Request, label: string): Promise<any> {
    const [was, mark] = [await layout(), events.events.length];
    const answer = await request();
    assert.equal(answer.status, 200, `${label}: ${JSON.stringify(answer.body)}`);
    assert.equal(answer.body.layout.revision, was.revision + 1, label);
    await events.waitFor('WORLD_LAYOUT_UPDATED', e => e.layout.revision === answer.body.layout.revision);
    assert.deepEqual((await layoutEvents(mark)).map(e => e.layout), [answer.body.layout], `${label}: one event with the answer's layout`);
    assert.deepEqual(await layout(), answer.body.layout, `${label}: the snapshot agrees`);
    return answer.body.layout;
  }
  /** 200 with the layout as it was, no event. */
  async function unchanged(request: Request, label: string): Promise<void> {
    const [was, mark] = [await layout(), events.events.length];
    const answer = await request();
    assert.deepEqual({ status: answer.status, body: answer.body }, { status: 200, body: { layout: was } }, label);
    assert.deepEqual(await layoutEvents(mark), [], label);
  }
  /** Refused with this status and code; layout as it was, no event. */
  async function refused(request: Request, status: number, code: string, label: string): Promise<void> {
    const [was, mark] = [await layout(), events.events.length];
    const answer = await request();
    assert.deepEqual({ status: answer.status, code: answer.body.code }, { status, code }, `${label}: ${JSON.stringify(answer.body)}`);
    assert.deepEqual(await layout(), was, `${label}: nothing changed`);
    assert.deepEqual(await layoutEvents(mark), [], `${label}: no event`);
  }
  const [a, b] = free(0).slice(-2);
  const [c, d] = free(0);
  const taken = { col: grids[0].cells[0].indexOf('#'), row: 0 };

  it('an office nobody arranged: level 0, nothing placed, revision 0; nothing was set aside', async () => {
    const world = await snapshot();
    assert.deepEqual(world.layout, { level: 0, placements: [], decor: {}, revision: 0 });
    assert.equal(world.quarantined, 0);
  });

  it('furniture is placed, moved, turned and put away; repeating a request changes nothing', { timeout: 60_000 }, async () => {
    const first = await changed(place(1, { ...a, rotation: 0, revision: 0 }), 'place');
    assert.deepEqual(first.placements, [{ ownedId: own(1), itemId: small.id, ...a, rotation: 0 }]);
    await unchanged(place(1, { ...a, rotation: 0, revision: 0 }), 'the same request again, with its old revision');
    await changed(place(1, { ...a, rotation: 270, revision: 1 }), 'turn');
    const moved = await changed(place(1, { ...b, rotation: 270, revision: 2 }), 'move');
    assert.deepEqual(moved.placements, [{ ownedId: own(1), itemId: small.id, ...b, rotation: 270 }]);
    const second = await changed(place(2, { ...b, rotation: 0, revision: 3 }), 'a second piece on the same cell: not checked here');
    assert.equal(second.placements.length, 2);
    assert.deepEqual((await changed(putAway(1, 4), 'put away')).placements.map((p: any) => p.ownedId), [own(2)]);
    await unchanged(putAway(1, 4), 'put away twice with stale revision');
    await unchanged(putAway(999, 0), 'an id nobody owns with stale revision');
    await changed(putAway(2, 5), 'put away the second');
  });

  it('placing refuses a malformed request, what is not the company\'s furniture, an old revision and cells that are not free', { timeout: 60_000 }, async () => {
    const { revision } = await layout();
    const good = { ...a, rotation: 0, revision };
    await refused(() => kernel.api<any>(PLACE, { params: { ownedId: 'own_XYZ' }, body: good }), 400, 'INVALID_LAYOUT', 'id');
    for (const field of ['col', 'row', 'rotation', 'revision']) {
      await refused(place(1, { ...good, [field]: undefined }), 400, 'INVALID_LAYOUT', 'without ' + field);
      await refused(place(1, { ...good, [field]: 1.5 }), 400, 'INVALID_LAYOUT', field + ' 1.5');
    }
    await refused(place(1, { ...good, rotation: 45 }), 400, 'INVALID_LAYOUT', 'rotation 45');
    await refused(place(999, good), 404, 'OWNED_ITEM_NOT_FOUND', 'unknown item');
    await refused(place(4, good), 400, 'NOT_PLACEABLE', 'a floor');
    await refused(place(7, good), 400, 'NOT_PLACEABLE', 'a member\'s shirt');
    await refused(place(1, { ...good, revision: revision - 1 }), 409, 'LAYOUT_CONFLICT', 'an older revision');
    await refused(place(1, { ...good, revision: revision + 1 }), 409, 'LAYOUT_CONFLICT', 'a revision that does not exist');
    for (const [label, cell] of Object.entries({
      'left of the room': { col: -1, row: a.row }, 'behind the room': { col: a.col, row: -1 },
      'right of the room': { col: grids[0].cols, row: a.row }, 'in front of the room': { col: a.col, row: grids[0].rows },
      'on built-in furniture': taken,
    })) await refused(place(1, { ...good, ...cell }), 409, 'PLACEMENT_OUT_OF_ROOM', label);
    // The wide piece reaches out of the room from its last column, and fits there once turned.
    const corner = { col: grids[0].cols - 1, row: grids[0].rows - 2 };
    await refused(place(3, { ...corner, rotation: 0, revision }), 409, 'PLACEMENT_OUT_OF_ROOM', 'half of it outside');
    await changed(place(3, { ...corner, rotation: 90, revision }), 'turned');
    await changed(putAway(3, revision + 1), 'put away');
  });

  it('two requests with the same revision: one wins, the other is told about the conflict', { timeout: 60_000 }, async () => {
    const { revision } = await layout();
    const answers = await Promise.all([place(1, { ...c, rotation: 0, revision })(), place(2, { ...d, rotation: 0, revision })()]);
    assert.deepEqual(answers.map(r => r.status).sort(), [200, 409]);
    assert.equal(answers.find(r => r.status === 409)!.body.code, 'LAYOUT_CONFLICT');
    const now = await layout();
    assert.deepEqual([now.revision, now.placements.length], [revision + 1, 1]);
    await changed(putAway(answers[0].status === 200 ? 1 : 2, now.revision), 'put away');
  });

  it('decor is chosen, replaced and cleared per place; the wrong place is refused', { timeout: 60_000 }, async () => {
    const shown = (item: CatalogItem, n: number) => ({ ownedId: own(n), itemId: item.id, assetKey: item.assetKey });
    const rev0 = (await layout()).revision;
    assert.deepEqual((await changed(choose('floor', 4, rev0), 'floor')).decor, { floor: shown(floors[0], 4) });
    await unchanged(choose('floor', 4, rev0), 'the same floor again, with stale revision');
    await changed(choose('wall', 6, rev0 + 1), 'wall');
    assert.deepEqual((await changed(choose('floor', 5, rev0 + 2), 'another floor')).decor, { floor: shown(floors[1], 5), wall: shown(wall, 6) });
    const rev = rev0 + 3;
    await refused(choose('floor', 6, rev), 400, 'DECOR_SLOT_MISMATCH', 'a wall on the floor');
    await refused(choose('window', 1, rev), 400, 'DECOR_SLOT_MISMATCH', 'furniture');
    await refused(choose('floor', 999, rev), 404, 'OWNED_ITEM_NOT_FOUND', 'unknown item');
    await refused(choose('ceiling', 4, rev), 400, 'INVALID_LAYOUT', 'unknown place');
    await refused(() => kernel.api<any>(CHOOSE, { params: { slot: 'floor' }, body: {} }), 400, 'INVALID_LAYOUT', 'no item');
    await refused(choose('floor', 4), 400, 'INVALID_LAYOUT', 'choose without revision');
    await refused(choose('floor', 4, -1), 400, 'INVALID_LAYOUT', 'choose negative revision');
    await refused(choose('floor', 4, 1.5), 400, 'INVALID_LAYOUT', 'choose fractional revision');
    await refused(clear('ceiling', rev), 400, 'INVALID_LAYOUT', 'clear an unknown place');
    await refused(clear('floor'), 400, 'INVALID_LAYOUT', 'clear without revision');
    await refused(clear('floor', -1), 400, 'INVALID_LAYOUT', 'clear negative revision');
    await refused(clear('floor', '1.5'), 400, 'INVALID_LAYOUT', 'clear fractional revision');
    await refused(putAway(1), 400, 'INVALID_LAYOUT', 'put away without revision');
    await refused(putAway(1, -1), 400, 'INVALID_LAYOUT', 'put away negative revision');
    await refused(putAway(1, 'abc'), 400, 'INVALID_LAYOUT', 'put away non-integer revision');
    assert.deepEqual((await changed(clear('floor', rev), 'clear')).decor, { wall: shown(wall, 6) });
    await unchanged(clear('floor', rev), 'clear twice with stale revision');
    await unchanged(clear('light', 0), 'clear a place never used with stale revision');
  });

  it('late putAway, chooseDecor and clearDecor against an older revision are refused with 409 LAYOUT_CONFLICT', { timeout: 60_000 }, async () => {
    const revStart = (await layout()).revision;
    const placed = await changed(place(1, { ...a, rotation: 0, revision: revStart }), 'place piece 1');
    const seenByA = placed.revision;
    // B moves piece 1 -> revision advances to seenByA + 1.
    const afterBMove = await changed(place(1, { ...b, rotation: 90, revision: seenByA }), 'B moves piece 1');
    // A's late putAway with seenByA must be refused, keeping B's placement and revision.
    await refused(putAway(1, seenByA), 409, 'LAYOUT_CONFLICT', 'late putAway');
    assert.deepEqual(await layout(), afterBMove);

    // B chooses floor 4 -> revision advances; A's late chooseDecor(floor 5) with afterBMove.revision is refused.
    const afterBFloor = await changed(choose('floor', 4, afterBMove.revision), 'B chooses floor 4');
    await refused(choose('floor', 5, afterBMove.revision), 409, 'LAYOUT_CONFLICT', 'late chooseDecor');
    assert.deepEqual(await layout(), afterBFloor);

    // B replaces floor with floor 5 -> revision advances; A's late clearDecor(floor) with afterBFloor.revision is refused.
    const afterBFloor5 = await changed(choose('floor', 5, afterBFloor.revision), 'B switches to floor 5');
    await refused(clear('floor', afterBFloor.revision), 409, 'LAYOUT_CONFLICT', 'late clearDecor');
    assert.deepEqual(await layout(), afterBFloor5);

    // Clean up piece 1 and floor 5 using current revisions.
    await changed(putAway(1, afterBFloor5.revision), 'clean up piece 1');
    await changed(clear('floor', afterBFloor5.revision + 1), 'clean up floor 5');
  });

  it('the equipment routes know the hand and the three gear slots: a top does not fit there', { timeout: 60_000 }, async () => {
    for (const slot of ['hand', 'chair', 'monitor', 'deskset']) {
      const params = { agentId: MEMBER, slot };
      const answer = await kernel.api<any>(EQUIP, { params, body: { ownedId: own(7) } });
      assert.deepEqual([answer.status, answer.body.code], [409, 'SLOT_MISMATCH'], slot);
      assert.equal((await kernel.api('DELETE /api/world/members/{agentId}/equipment/{slot}', { params })).status, 200, slot);
    }
  });

  // Last: it fills the office and makes it bigger.
  it('at most 120 pieces stand; the layout survives a restart; a bigger office keeps a piece it has no place for', { timeout: 120_000 }, async () => {
    const spot = free(0).find(p => grids[1].cells[p.row]?.[p.col] === '#');
    assert.ok(spot, 'level 1 takes a cell of level 0');
    const { revision } = await layout();
    await changed(place(1, { ...spot, rotation: 0, revision }), 'the first piece');
    const kept = await layout();
    await between((db, buy) => {
      const stand = db.prepare('INSERT INTO world_placements (owned_id, cell_col, cell_row, rotation, placed_at) VALUES (?, ?, ?, 0, ?)');
      for (let n = 10; n < 10 + LIMIT - 1; n++) {
        buy(n, small, null);
        stand.run(own(n), a.col, a.row, Number.MAX_SAFE_INTEGER);
      }
    });
    const full = await layout();
    assert.deepEqual([full.revision, full.decor, full.placements.length], [kept.revision, kept.decor, LIMIT], 'still there after the restart');
    assert.deepEqual(full.placements[0], kept.placements[0]);
    await refused(place(2, { ...b, rotation: 0, revision: full.revision }), 409, 'PLACEMENT_LIMIT', 'the 121st piece');
    await changed(place(10, { ...b, rotation: 0, revision: full.revision }), 'moving a piece in a full office');
    await changed(putAway(10, full.revision + 1), 'one away');
    await changed(place(2, { ...b, rotation: 0, revision: full.revision + 2 }), 'one in its place');

    await between((_, buy) => buy(9, room, null));
    const grown = await layout();
    assert.deepEqual([grown.level, grown.revision], [1, full.revision + 3], 'the room raises the level, not the revision');
    assert.deepEqual(grown.placements[0], kept.placements[0], 'the piece is not moved or dropped');
    await refused(place(1, { ...spot, rotation: 90, revision: grown.revision }), 409, 'PLACEMENT_OUT_OF_ROOM', 'its cell belongs to the bigger room\'s own furniture');
    await changed(putAway(1, grown.revision), 'it can be put away');
    assert.deepEqual(events.invalid.map(e => e.message), []);
  });
});
