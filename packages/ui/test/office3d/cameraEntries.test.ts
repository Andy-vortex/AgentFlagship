// Every way to move the camera takes its number where it is pressed (logic/cameraTurns.ts). The ways are read from the source, not
// from a list (fixtures/cameraEntries.ts): a new one that takes none is red here, with its file and line. What to do then: call
// `lookAt` (hooks/useCameraOrders.ts) in that handler with who is looked at next, or '' for nobody.
import assert from 'node:assert/strict';
import { readFileSync, readdirSync } from 'node:fs';
import { test } from 'node:test';
import { cameraEntries } from '../fixtures/cameraEntries.ts';

/** What the camera goes by that nobody presses; not followed any further. */
const NOBODY_PRESSES = {
  members: 'who is in the office: the kernel says so',
  shown: 'the same, as far as they are drawn',
  world: 'what the kernel keeps',
  last: 'a purchase that ended while the shop was closed',
  purchases: 'a purchase under way only puts off a request for the shop',
  flow: 'the same, while the shop tells of it',
  clearWorldLooks: 'the world went away',
  place: 'a piece of furniture looked at is nobody; it has a number of its own (hooks/usePlacePreview.ts, cameraOrder.test.ts)',
};

test('whatever changes who the camera looks at takes its number where it is pressed', () => {
  const { all, without, met } = cameraEntries(Object.keys(NOBODY_PRESSES));
  assert.deepEqual(without, []);
  assert.deepEqual(met, Object.keys(NOBODY_PRESSES).sort(), 'one of the exceptions is not needed any more');
  // It has looked through the view, the shop and the wardrobe, and from outside of them.
  for (const [file, what] of [
    ['office3d/Office3DView.tsx', 'setSelectedId(id)'], ['office3d/Office3DView.tsx', 'setWardrobeId(id)'], ['office3d/Office3DView.tsx', 'closeShop()'], ['office3d/Office3DView.tsx', 'openShop('],
    ['components/world/ShopPanel.tsx', 'setTab(next)'], ['components/world/ShopPanel.tsx', 'setBySet(next)'], ['components/world/ShopPanel.tsx', 'setMemberId(next)'], ['components/world/ShopPanel.tsx', 'setTrying(id)'],
    ['office3d/ui/WardrobePanel.tsx', 'setTab(next)'], ['office3d/ui/WardrobePanel.tsx', 'setTrying(next)'], ['components/world/shopEntry.ts', 'openShop('],
  ]) assert.ok(all.some(e => e.startsWith(file + ':') && e.includes(what)), `${what} of ${file} was not found: ${all.join('; ')}`);
});

test('and a new one that takes none is found, however it is passed on', () => {
  const planted: string[] = [];
  const { without } = cameraEntries(Object.keys(NOBODY_PRESSES), (file, text) => {
    const put = (at: string, what: string) => { assert.equal(text.split(at).length, 2, at); planted.push(file); return text.replace(at, () => what); };
    if (file === 'office3d/Office3DView.tsx') return put('{card}\n', '{card}\n<button onClick={() => { const nobody = () => setSelectedId(null); nobody(); }} />\n');
    if (file === 'components/world/ShopPanel.tsx') return put('onOpen={pickSet}', 'onOpen={pickSet} onDoubleClick={() => setMemberId(null)}');
    if (file === 'office3d/ui/WardrobePanel.tsx') return put('onClick={() => show(null)}', 'onClick={() => setTrying(null)}');
    if (file === 'components/world/WalletChip.tsx') return put("import { goToShop } from './shopEntry.ts';", "import { goToShop, closeShop } from './shopEntry.ts';\nexport const Away = () => <button onClick={closeShop} />;");
    return text;
  });
  assert.deepEqual(without.map(e => e.split(':')[0]), planted.sort(), without.join('; '));
});

test('nothing else moves the camera: one rig, told by one hook', () => {
  const src = new URL('../../src/', import.meta.url);
  const files = readdirSync(src, { recursive: true, encoding: 'utf8' }).filter(f => /\.tsx?$/.test(f)).map(f => [f.replaceAll('\\', '/'), readFileSync(new URL(f.replaceAll('\\', '/'), src), 'utf8')]);
  const having = (what: RegExp) => files.filter(([, text]) => what.test(text)).map(([f]) => f);
  assert.deepEqual(having(/new OrbitControls\(|\bcamera\.position\.(?!clone|distanceTo|toArray)\w+\(|\bcontrols\.target\.(?!clone|distanceTo|toArray)\w+\(/), ['office3d/scene/CameraRig.tsx']);
  assert.deepEqual(having(/<CameraRig\b/), ['office3d/scene/OfficeCanvas.tsx']);
  assert.deepEqual(having(/\bcameraCommand=\{/), ['office3d/Office3DView.tsx']);
  const view = files.find(([f]) => f === 'office3d/Office3DView.tsx')![1];
  assert.match(view, /const \{[^}]*\bcommand: cameraCommand, resetToken,[^}]*\} = cameraOrders;/);
  for (const prop of ['cameraCommand', 'resetToken', 'cameraOrder']) assert.match(view, new RegExp(`\\b${prop}=\\{${prop}\\}`));
});
