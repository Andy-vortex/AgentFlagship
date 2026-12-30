// 「现在换上」 of the shop that fails once nobody can see the step any more where it was pressed: the office says so, with a sign and
// a sentence, so nobody believes it was put on (components/world/ShopPanel.tsx equipNow, ui/OutfitNotice.tsx).
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import { openRoom } from '../fixtures/cameraRoom.ts';
import { PageEvent, type PageElement } from '../fixtures/miniPage.ts';

const { tellEquipFailure } = await import('../../src/components/world/shopEntry.ts');
const { useWorldStore } = await import('../../src/world/store.ts');

type Room = Awaited<ReturnType<typeof openRoom>>;
const click = (what: PageElement | null | undefined) => { assert.ok(what, 'nothing to press'); what.dispatchEvent(new PageEvent('click', { button: 0, detail: 1 })); };
const id = (name: string) => `[data-testid="${name}"]`;
const notice = (v: Room) => v.must(id('office3d-equip-notice'));
const SHIRT = { tab: 'apparel', item: 'apparel.top.shirt-red', name: '红色上衣' }, WINDOW = { tab: 'decor', item: 'decor.window.fireworks', name: '' };
const NO = { ok: false, error: { kind: 'world', status: 409, code: 'REVISION_CONFLICT', message: '成员资料已被修改' } };
const REFUSED = { ...NO, reason: 'refused', conflict: true };
const LEAVE: Record<string, (v: Room) => void> = {
  'the shop is closed': v => click(v.must('[aria-label="关闭商店"]')),
  'another tab': v => click(v.must(id('shop-tab-pet'))),
  'somebody else': v => { const select = v.must(id('shop-member-select')); select.value = 'codex'; select.dispatchEvent(new PageEvent('change')); },
};

for (const [what, thing, answer, leave, says] of [
  ['clothes', SHIRT, NO, 'the shop is closed', true], ['clothes', SHIRT, NO, 'another tab', true], ['clothes', SHIRT, NO, 'somebody else', true],
  ['clothes, no answer', SHIRT, { ok: false, error: { kind: 'network', message: 'gone', timedOut: true } }, 'the shop is closed', 'unsure'],
  ['clothes', SHIRT, NO, null, false], ['clothes that were put on', SHIRT, { ok: true }, 'the shop is closed', false],
  ['a decor', WINDOW, REFUSED, 'the shop is closed', true], ['a decor, another one chosen meanwhile', WINDOW, { ok: false, reason: 'replaced' }, 'the shop is closed', false],
] as Array<[string, typeof SHIRT, object, string | null, boolean | 'unsure']>) {
  test(`${what}, ${leave ?? 'nothing else pressed'}: ${says ? 'the office says it did not work' : 'the office says nothing'}`, async t => {
    const v = await openRoom(t, 'only what is asked for');
    t.after(() => tellEquipFailure(''));
    const one = async (step: () => void) => { await v.quickly([step], () => {}, 'all of it'); await v.rest(); };
    await one(() => click(v.must(id('shop-tab-' + thing.tab))));
    const row = () => v.must(`[data-item-id="${thing.item}"]`);
    await one(() => click(row().querySelector(id('shop-buy'))));
    await one(() => click(v.must(id('shop-confirm-buy'))));
    const { equip, chooseDecor } = useWorldStore.getState();
    t.after(() => useWorldStore.setState({ equip, chooseDecor }));
    let end = () => {};
    const slow = () => new Promise<never>(done => { end = () => done(answer as never); });
    useWorldStore.setState({ equip: slow, chooseDecor: slow });
    await one(() => click(v.must(id('shop-equip-now'))));
    if (leave) await one(() => LEAVE[leave](v));
    assert.equal(notice(v).textContent, '', 'it has not ended yet');
    await one(end);
    if (!says) {
      assert.equal(notice(v).textContent, '');
      if (!leave) assert.match(v.must(id('shop-result')).textContent, /换装失败/, 'it is said where it was pressed');
      return;
    }
    assert.match(notice(v).textContent, says === 'unsure' ? /不确定有没有换上「/ : /没换上「.+」：.+。/);
    assert.ok(notice(v).textContent.includes(thing.name));
    assert.ok(notice(v).querySelector('svg'), 'not by its colour alone');
    assert.equal(notice(v).getAttribute('role'), 'status');
    await one(() => click(notice(v).querySelector('button')));
    assert.equal(notice(v).textContent, '');
  });
}

test('no panel lies over it, the shop in a narrow view least of all', async t => {
  const v = await openRoom(t, 'only what is asked for');
  assert.match(notice(v).getAttribute('class')!, /\bo3d-notice--failed\b/);
  const css = readFileSync(new URL('../../src/office3d/office3d.css', import.meta.url), 'utf8');
  const above = (rule: string) => Number(new RegExp(`^\\${rule} \\{[^}]*z-index: (\\d+)`, 'm').exec(css)![1]);
  assert.ok(above('.o3d-notice--failed') > above('.o3d-panel'));
});
