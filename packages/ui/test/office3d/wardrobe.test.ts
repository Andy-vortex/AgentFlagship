import assert from 'node:assert/strict';
import test from 'node:test';
import { readFileSync } from 'node:fs';
import type { OwnedItem, WorldCatalog, WorldMemberProfile } from '@agent-office/shared';
import { DEFAULT_DIR } from '../../src/office3d/logic/cameraControl.ts';
import { deskSeat } from '../../src/office3d/logic/layout.ts';
import { planOfficeRoom } from '../../src/office3d/logic/officePlan.ts';
import { restingAt, startWalk } from '../../src/office3d/scene/personMotion.ts';
import { cellLabel, choiceLabel, DRESSING_WALK_SECONDS, dressingSpot, dressingWork, gridStep, outfitLook, outfitResult, outfitSteps, toggleStep, wardrobeResults, wardrobeSets, wardrobeSlots, workCameText, type DressingWork } from '../../src/office3d/logic/wardrobe.ts';

const builtIn = JSON.parse(readFileSync(new URL('../../../../crates/kernel/assets/world-catalog.json', import.meta.url), 'utf8')) as WorldCatalog;

const catalog: Pick<WorldCatalog, 'items'> = { items: [
  { id: 'character.male-a', category: 'character', name: '男生 A', price: 0, payer: 'free', stackable: false, assetKey: 'character.male-a.default' },
  { id: 'character.old', category: 'character', name: '旧人物', price: 0, payer: 'free', stackable: false, assetKey: 'character.old.default', retired: true },
  { id: 'apparel.head.cap-blue', category: 'apparel', name: '蓝色棒球帽', price: 120, payer: 'member', slot: 'head', stackable: false, assetKey: 'head.cap.blue' },
  { id: 'apparel.head.crown', category: 'apparel', name: '皇冠', price: 900, payer: 'member', slot: 'head', stackable: false, assetKey: 'head.crown.gold' },
  { id: 'apparel.head.beanie', category: 'apparel', name: '毛线帽', price: 80, payer: 'member', slot: 'head', stackable: false, assetKey: 'head.beanie.red', retired: true },
  { id: 'apparel.top.shirt-red', category: 'apparel', name: '红色上衣', price: 120, payer: 'member', slot: 'top', stackable: false, assetKey: 'top.shirt.red' },
] };

const own = (id: string, itemId: string, agentId = 'a'): OwnedItem => ({ id, itemId, owner: `member:${agentId}`, acquiredAt: 1, ledgerId: 1 });

function member(over: Partial<WorldMemberProfile> = {}): WorldMemberProfile {
  return { agentId: 'a', displayName: null, characterKey: null, tonePreset: 'default', toneText: '', catchphrase: '', equipment: {}, revision: 0, updatedAt: null, known: true, ...over };
}

test('wardrobe: each slot lists what this member owns (not others), what is worn, and unowned items to try on', () => {
  const inventory = [own('own_1', 'apparel.head.cap-blue'), own('own_2', 'apparel.head.crown'), own('own_3', 'apparel.top.shirt-red', 'b'), own('own_4', 'apparel.head.beanie')];
  const members = { a: member({ equipment: { head: { ownedId: 'own_2', itemId: 'apparel.head.crown', assetKey: 'head.crown.gold' } } }) };
  const slots = wardrobeSlots({ members, inventory, catalog }, 'a');
  assert.deepEqual(slots.map(s => s.slot), ['top', 'bottom', 'head', 'face', 'desk']);
  const head = slots.find(s => s.slot === 'head')!;
  assert.deepEqual(head.owned.map(c => [c.itemId, c.equipped, c.drawable, c.retired]), [
    ['apparel.head.cap-blue', false, true, false],
    ['apparel.head.crown', true, false, false],
    ['apparel.head.beanie', false, true, true],
  ]);
  assert.equal(head.equipped?.ownedId, 'own_2');
  assert.deepEqual(head.tryOn, [], 'owned and retired items are not offered for trying on');
  const top = slots.find(s => s.slot === 'top')!;
  assert.deepEqual(top.owned, [], 'b owns the shirt, not a');
  assert.deepEqual(top.tryOn.map(c => c.itemId), ['apparel.top.shirt-red']);
  assert.equal(top.tryOn[0].ownedId, undefined);
  // No catalog yet: nothing to list, no crash.
  assert.deepEqual(wardrobeSlots({ members, inventory, catalog: null }, 'a').flatMap(s => s.owned), []);
});

test('clicking an owned item equips it; clicking the one worn takes it off', () => {
  const worn = { ownedId: 'own_1', itemId: 'x', assetKey: 'head.cap.blue' };
  assert.deepEqual(toggleStep('head', null, 'own_1'), { kind: 'equip', slot: 'head', ownedId: 'own_1' });
  assert.deepEqual(toggleStep('head', worn, 'own_2'), { kind: 'equip', slot: 'head', ownedId: 'own_2' });
  assert.deepEqual(toggleStep('head', worn, 'own_1'), { kind: 'unequip', slot: 'head' });
});

test('labels say the state in words, and warn when an item has no look yet', () => {
  const [cap, crown] = wardrobeSlots({ members: { a: member() }, inventory: [own('own_1', 'apparel.head.cap-blue'), own('own_2', 'apparel.head.crown')], catalog }, 'a')
    .find(s => s.slot === 'head')!.owned;
  assert.equal(choiceLabel(cap, 'head'), '头饰：蓝色棒球帽，点一下穿上');
  assert.match(choiceLabel(crown, 'head'), /还没有外观，穿上后先显示默认样子/);
  assert.match(choiceLabel({ ...cap, equipped: true }, 'head'), /正在穿，点一下换回默认/);
});

test('wardrobe: 手持, 椅子, 显示器 and 桌面 show only while there is something for them; gear is used, not worn', () => {
  const chair = { id: 'gear.chair.ergo', category: 'gear' as const, name: '人体工学椅', price: 300, payer: 'member' as const, slot: 'chair' as const, stackable: false, assetKey: 'chair.ergo.default' };
  const mug = { ...chair, id: 'apparel.hand.mug', category: 'apparel' as const, name: '马克杯', slot: 'hand' as const, assetKey: 'hand.mug.white' };
  const slotsOf = (items: WorldCatalog['items'], inventory: OwnedItem[] = [], over: Partial<WorldMemberProfile> = {}) =>
    wardrobeSlots({ members: { a: member(over) }, inventory, catalog: { items: [...catalog.items, ...items] } }, 'a');
  assert.deepEqual(slotsOf([chair, mug]).map(s => s.slot), ['top', 'bottom', 'head', 'face', 'desk', 'hand', 'chair']);
  assert.deepEqual(slotsOf([chair]).at(-1)!.tryOn.map(c => [c.itemId, c.drawable]), [[chair.id, false]]);
  // Retired: only for who has one, and it can still be taken off.
  const retired = { ...chair, retired: true };
  assert.deepEqual(slotsOf([retired]).map(s => s.slot), ['top', 'bottom', 'head', 'face', 'desk']);
  const using = slotsOf([retired], [own('own_1', chair.id)], { equipment: { chair: { ownedId: 'own_1', itemId: chair.id, assetKey: chair.assetKey } } }).at(-1)!;
  assert.deepEqual([using.slot, using.label, using.owned[0].equipped], ['chair', '椅子', true]);
  assert.equal(choiceLabel(using.owned[0], 'chair'), '椅子：人体工学椅，正在用，点一下换回默认（这件还没有外观，用上后先显示默认样子）');
});

test('the grid lists one place, what the member has first; typing searches every place by name, description and place', () => {
  const inventory = [own('own_1', 'apparel.top.stripe-navy')];
  const slots = wardrobeSlots({ members: { a: member() }, inventory, catalog: builtIn }, 'a');
  const top = slots.find(s => s.slot === 'top')!;
  const all = wardrobeResults(slots, 'top', '', 'all');
  assert.equal(all[0].choice.ownedId, 'own_1');
  assert.equal(all.length, top.owned.length + top.tryOn.length);
  assert.ok(all.every(r => r.slot === 'top'));
  assert.deepEqual(wardrobeResults(slots, 'top', '', 'owned').map(r => r.choice.itemId), ['apparel.top.stripe-navy']);
  assert.equal(wardrobeResults(slots, 'top', '  ', 'missing').length, all.length - 1);
  const stripes = wardrobeResults(slots, 'head', '条纹', 'all');
  assert.ok(stripes.length > 1 && stripes.some(r => r.slot === 'top'), 'another place than the one shown');
  assert.deepEqual(wardrobeResults(slots, 'head', ' 上衣  海军 ', 'all').map(r => r.choice.itemId), ['apparel.top.stripe-navy'], 'every word has to fit');
  assert.ok(wardrobeResults(slots, null, '头饰', 'all').every(r => r.slot === 'head'));
  assert.deepEqual(wardrobeResults(slots, 'top', '没有这种东西', 'all'), []);
});

test('a tile says name, price, whether it is theirs and what a click does', () => {
  const slots = wardrobeSlots({ members: { a: member() }, inventory: [own('own_1', 'apparel.top.stripe-navy')], catalog: builtIn }, 'a');
  const [mine, other] = wardrobeResults(slots, 'top', '', 'all').map(r => r.choice);
  assert.equal(cellLabel(mine, 'top', '180 金币', false), '上衣：海军条纹上衣，已有，点一下穿上');
  assert.equal(cellLabel(other, 'top', '120 金币', false), `上衣：${other.name}，120 金币，还没有，点一下试试看，不会保存`);
  assert.match(cellLabel(other, 'top', '120 金币', true), /正在试，点一下不试了$/);
  assert.match(cellLabel({ ...other, reward: true }, 'top', '0 金币', false), /里程碑奖励，不出售/);
  assert.match(cellLabel({ ...other, drawable: false }, 'top', '1 金币', false), /试不了$/);
});

test('an outfit: tried on whole, put on from what is owned, never bought', () => {
  const pieces = builtIn.items.filter(i => i.sets?.includes('seaside'));
  assert.ok(pieces.length >= 3);
  const [first, second, ...rest] = pieces;
  const inventory = [own('own_1', first.id), own('own_2', second.id), own('own_3', first.id)];
  const members = { a: member({ equipment: { [first.slot!]: { ownedId: 'own_3', itemId: first.id, assetKey: first.assetKey } } }) };
  const sets = wardrobeSets(builtIn, wardrobeSlots({ members, inventory, catalog: builtIn }, 'a'));
  // The room's own outfits have nothing to put on and are not shown here.
  const worn = builtIn.sets!.filter(s => builtIn.items.some(i => i.sets?.includes(s.id) && i.category === 'apparel'));
  assert.deepEqual(sets.map(s => s.id), worn.map(s => s.id));
  assert.ok(sets.length >= 19 && sets.length < builtIn.sets!.length);
  const set = sets.find(s => s.id === 'seaside')!;
  assert.deepEqual([set.pieces.length, set.owned, set.worn], [pieces.length, 2, false], 'two copies of one thing are one piece');
  assert.equal(set.pieces.find(p => p.slot === first.slot)!.choice.ownedId, 'own_3', 'the copy that is worn');
  const steps = outfitSteps(set);
  assert.deepEqual(steps.equip, [{ slot: second.slot, ownedId: 'own_2', name: second.name }], 'what is worn already is left alone');
  assert.deepEqual([...steps.missing].sort(), rest.map(i => i.name).sort());
  // All of it bought, nothing of it worn: every piece goes on.
  const all = wardrobeSets(builtIn, wardrobeSlots({ members: { a: member({}) }, inventory: pieces.map((p, i) => own('own_' + i, p.id)), catalog: builtIn }, 'a')).find(s => s.id === 'seaside')!;
  assert.deepEqual(outfitSteps(all).equip.map(e => e.slot).sort(), pieces.map(p => p.slot).sort());
  assert.deepEqual(outfitLook(set).map(p => p.assetKey).sort(), pieces.map(i => i.assetKey).sort());
  for (const s of sets) assert.equal(outfitLook(s).length, s.pieces.length, `${s.name}: every piece can be drawn`);
  assert.deepEqual(wardrobeSets({ items: builtIn.items }, []), []);
});

test('the result of an outfit is one sentence about the whole: on, or as before and why, or what is stuck', () => {
  const say = (end: Parameters<typeof outfitResult>[2], missing: string[] = []) => outfitResult('小林', { name: '海边' }, end, ['甲', '乙'], missing);
  assert.deepEqual(say({ kind: 'worn' }), { text: '小林穿好了整套「海边」：「甲」「乙」。', failed: false });
  assert.deepEqual(say({ kind: 'worn' }, ['丙']), { text: '小林穿上了「甲」「乙」。还差「丙」，买了才能穿。', failed: false });
  assert.deepEqual(say({ kind: 'restored', piece: '乙', reason: '没连上' }, ['丙']), { text: '「乙」没换上：没连上。小林没换成整套「海边」，已换回原来的样子。', failed: true });
  assert.deepEqual(say({ kind: 'restored', piece: null, reason: null }), { text: '小林没换成整套「海边」，已换回原来的样子。', failed: false });
  assert.deepEqual(say({ kind: 'stuck', piece: '乙', reason: '没连上', left: ['甲'] }),
    { text: '「乙」没换上：没连上。小林没换成整套「海边」，「甲」也没能换回去，可能还穿着；连上后再换一次就好。', failed: true });
});

test('the panel calls an outfit off when it closes or goes on to somebody else, and says how it ended wherever it can', () => {
  const read = (file: string) => readFileSync(new URL('../../src/office3d/' + file, import.meta.url), 'utf8');
  const panel = read('ui/WardrobePanel.tsx');
  assert.match(panel, /useEffect\(\(\) => \(\) => cancelOutfit\(memberId\), \[memberId\]\);/);
  assert.match(panel, /else onLateResult\?\.\(result\.text\);/);
  const view = read('Office3DView.tsx');
  assert.match(view, /onLateResult=\{setOutfitNote\}/);
  assert.match(view, /<OutfitNotice text=\{outfitNote\}/);
  assert.match(read('ui/OutfitNotice.tsx'), /role="status"/);
});

test('the words above the aids are plain; every small picture of the panel comes through one place, to be swapped in one line', () => {
  const read = (file: string) => readFileSync(new URL('../../src/office3d/ui/' + file, import.meta.url), 'utf8');
  const panel = read('WardrobePanel.tsx');
  assert.ok(panel.includes('轮椅、手杖、助听器都在这里。免费，只改样子，不影响分工。'));
  assert.ok(!panel.includes('想用就用'));
  assert.ok(!/\bShopArt\b/.test(panel) && (panel.match(/<WardrobeArt item=/g) ?? []).length === 2, 'the tiles and the pieces of an outfit');
  assert.match(read('WardrobeArt.tsx'), /return <ItemThumb item=\{item\} [^>]*fallback=\{<ShopArt item=\{item\} \/>\} \/>;/);
});

test('work that comes in while somebody is dressed is said, once it has come, and no longer when it is over', () => {
  const nobody: DressingWork = { memberId: null, working: false, came: false };
  const opened = dressingWork(nobody, 'a', false);
  assert.deepEqual(opened, { memberId: 'a', working: false, came: false });
  assert.equal(dressingWork(opened, 'a', false), opened, 'the same while nothing changes');
  const came = dressingWork(opened, 'a', true);
  assert.equal(came.came, true);
  assert.equal(dressingWork(came, 'a', true), came);
  assert.equal(dressingWork(came, 'a', false).came, false);
  assert.equal(dressingWork(came, 'b', true).came, false, 'somebody else, who was working already');
  assert.equal(dressingWork(dressingWork(nobody, 'a', true), 'a', true).came, false, 'no news: they were working when it opened');
  assert.equal(dressingWork(came, null, false).came, false);
  assert.equal(workCameText('小林'), '小林有新任务了，换好就回去。');
  const panel = readFileSync(new URL('../../src/office3d/ui/WardrobePanel.tsx', import.meta.url), 'utf8');
  assert.match(panel, /<p className="o3d-wardrobe__work" role="status" data-testid="wardrobe-work-came">\{workCame \? workCameText\(name\) : ''\}<\/p>/);
});

test('what is worn has a tick, in the grid and in an outfit: not only another colour', () => {
  const read = (file: string) => readFileSync(new URL('../../src/office3d/ui/' + file, import.meta.url), 'utf8');
  assert.match(read('WardrobeGrid.tsx'), /t\.state === 'worn' \? <i className="o3d-wardrobe__mark"><Check /);
  assert.match(read('WardrobePanel.tsx'), /\{c\.equipped && <i className="o3d-wardrobe__mark"><Check /);
});

test('arrow keys in the grid: along rows and columns, never out of it', () => {
  const go = (key: string, at: number) => gridStep(key, at, 8, 3); // rows of 3, 3 and 2
  assert.deepEqual([go('ArrowRight', 0), go('ArrowLeft', 0), go('ArrowRight', 7), go('ArrowDown', 1), go('ArrowUp', 4), go('ArrowUp', 1)], [1, 0, 7, 4, 1, 1]);
  assert.equal(go('ArrowDown', 5), 7, 'down into the short last row');
  assert.equal(go('ArrowDown', 6), 6);
  assert.deepEqual([go('Home', 5), go('End', 2), go('Enter', 2), gridStep('End', 0, 0, 3)], [0, 7, null, null]);
});

const ROOMS = ([0, 1, 2, 3, 4, 5, 6] as const).map(level => planOfficeRoom({ level }, 20));

test('who is dressed at a desk comes to the free floor by the corridor and faces the viewer, at every level; who is seen from the front stays', () => {
  for (const plan of ROOMS) {
    const desk = deskSeat(plan.desks[0], plan);
    const shown = dressingSpot(desk, plan);
    assert.deepEqual([shown.pose, shown.kind], ['stand', 'waiting']);
    assert.ok(Math.cos(shown.rotationY) > 0.8, 'towards the viewer');
    // Room for a person with their arms out, and for the wheelchair.
    for (const o of [...plan.obstacles, ...plan.fixtures]) {
      const [dx, dz] = [Math.max(o.minX - shown.x, shown.x - o.maxX, 0), Math.max(o.minZ - shown.z, shown.z - o.maxZ, 0)];
      assert.ok(Math.hypot(dx, dz) > 0.35, `L${plan.level}: ${o.what}`);
    }
    for (const other of [...plan.waiting, ...plan.lounge]) assert.ok(Math.hypot(other.x - shown.x, other.z - shown.z) > 0.5, `L${plan.level}: somebody at ${other.x}, ${other.z}`);
    // Nothing as high as a desk with its monitor (0.75) is between the camera and their knees.
    const flat = Math.hypot(DEFAULT_DIR.x, DEFAULT_DIR.z);
    for (let far = 0.1; far < 1.5; far += 0.05) {
      const [x, z, y] = [shown.x + (DEFAULT_DIR.x / flat) * far, shown.z + (DEFAULT_DIR.z / flat) * far, 0.15 + (DEFAULT_DIR.y / flat) * far];
      if (y < 0.75) for (const o of plan.obstacles) assert.ok(!(x > o.minX && x < o.maxX && z > o.minZ && z < o.maxZ), `L${plan.level}: ${o.what} hides them`);
    }
    assert.deepEqual(dressingSpot({ ...desk, rotationY: 0 }, plan), shown, 'also from behind a desk that faces the viewer');
    for (const seen of plan.waiting) assert.equal(dressingSpot(seen, plan), seen);
  }
});

test('they do not take longer than two seconds to come, from the farthest desk too', () => {
  const plan = ROOMS[0];
  const desk = deskSeat(plan.desks.at(-1)!, plan);
  const [usual, hurried] = [startWalk(restingAt(desk), desk, dressingSpot(desk, plan)), startWalk(restingAt(desk), desk, dressingSpot(desk, plan), DRESSING_WALK_SECONDS)];
  assert.ok(usual.duration > 2, `${usual.duration}`);
  assert.equal(hurried.duration, 2);
  assert.deepEqual(hurried.path, usual.path);
});
