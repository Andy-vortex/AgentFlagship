// Every way to move the camera takes its number where it is pressed (logic/cameraTurns.ts). The ways are read from the source, not
// from a list (fixtures/cameraEntries.ts): a new one that takes none is red here, with its file and line. What to do then: call
// `lookAt` (hooks/useCameraOrders.ts) in that handler with who is looked at next, or '' for nobody.
import assert from 'node:assert/strict';
import { readFileSync, readdirSync } from 'node:fs';
import { test } from 'node:test';
import { cameraEntries } from '../fixtures/cameraEntries.ts';

/** What the camera goes by that nobody presses; not followed any further. `at`: where it is declared; another one of that name is another one. */
const NOBODY_PRESSES = {
  members: { why: 'who is in the office: the kernel says so', at: ['office3d/Office3DView.tsx Office3DView.members', 'components/world/ShopPanel.tsx ShopPanel.members'] },
  shown: { why: 'the same, as far as they are drawn', at: ['office3d/Office3DView.tsx Office3DView.shown'] },
  world: { why: 'what the kernel keeps', at: ['components/world/ShopPanel.tsx ShopPanel.world', 'world/model.ts WorldData.status', 'world/model.ts WorldData.catalog', 'world/model.ts WorldData.inventory'] },
  last: { why: 'a purchase that ended while the shop was closed', at: ['components/world/ShopPanel.tsx ShopPanel.last'] },
  purchases: { why: 'a purchase under way only puts off a request for the shop', at: ['world/store.ts WorldStoreState.purchases'] },
  flow: { why: 'the same, while the shop tells of it', at: ['components/world/ShopPanel.tsx ShopPanel.flow'] },
  clearWorldLooks: { why: 'the world went away', at: ['office3d/hooks/useMemberProfile.ts clearWorldLooks'] },
  place: { why: 'a piece of furniture looked at is nobody; it has a number of its own (hooks/usePlacePreview.ts, cameraOrder.test.ts)', at: ['components/world/ShopPanel.tsx ShopPanel.place'] },
};
const STILL = Object.values(NOBODY_PRESSES).flatMap(e => e.at);
type Edit = (file: string, text: string) => string;
const put = (into: string, at: string, what: string): Edit => (file, text) => {
  if (file !== into) return text;
  assert.equal(text.split(at).length, 2, at);
  return text.replace(at, () => what);
};
const VIEW = 'office3d/Office3DView.tsx', SHOP = 'components/world/ShopPanel.tsx';

test('whatever changes who the camera looks at takes its number where it is pressed', () => {
  const { all, without, met } = cameraEntries(STILL);
  assert.deepEqual(without, []);
  assert.deepEqual(met, [...STILL].sort(), 'one of the exceptions is not needed any more');
  // It has looked through the view, the shop and the wardrobe, and from outside of them.
  for (const [file, what] of [
    ['office3d/Office3DView.tsx', 'setSelectedId(id)'], ['office3d/Office3DView.tsx', 'setWardrobeId(id)'], ['office3d/Office3DView.tsx', 'closeShop()'], ['office3d/Office3DView.tsx', 'openShop('],
    ['components/world/ShopPanel.tsx', 'setTab(next)'], ['components/world/ShopPanel.tsx', 'setBySet(next)'], ['components/world/ShopPanel.tsx', 'setMemberId(next)'], ['components/world/ShopPanel.tsx', 'setTrying(id)'],
    ['office3d/ui/WardrobePanel.tsx', 'setTab(next)'], ['office3d/ui/WardrobePanel.tsx', 'setTrying(next)'], ['components/world/shopEntry.ts', 'openShop('],
  ]) assert.ok(all.some(e => e.startsWith(file + ':') && e.includes(what)), `${what} of ${file} was not found: ${all.join('; ')}`);
});

test('and a new one that takes none is found, however it is passed on', () => {
  const planted: string[] = [];
  const plants = [
    put(VIEW, '{card}\n', '{card}\n<button onClick={() => { const nobody = () => setSelectedId(null); nobody(); }} />\n'),
    put(SHOP, 'onOpen={pickSet}', 'onOpen={pickSet} onDoubleClick={() => setMemberId(null)}'),
    put('office3d/ui/WardrobePanel.tsx', 'onClick={() => show(null)}', 'onClick={() => setTrying(null)}'),
    put('components/world/WalletChip.tsx', "import { goToShop } from './shopEntry.ts';", "import { goToShop, closeShop } from './shopEntry.ts';\nexport const Away = () => <button onClick={closeShop} />;"),
  ];
  const { without } = cameraEntries(STILL, (file, text) => plants.reduce((now, plant) => { const next = plant(file, now); if (next !== now) planted.push(file); return next; }, text));
  assert.deepEqual(without.map(e => e.split(':')[0]), planted.sort(), without.join('; '));
});

test('and one that hands a store its change in a variable, or from a function', () => {
  const HOW = [
    'const next = { shopOpen: false }; useShopEntry.setState(next);',
    'const next: { tryMember?: string | null } = {}; next.tryMember = null; useShopEntry.setState(next);',
    'const next = { wide: true, ...{ shopOpen: false } }; useShopEntry.setState((s) => ({ ...s, ...next }));',
    'const away = () => { const next = { shopOpen: false }; return next; }; useShopEntry.setState(away());',
    'const next = JSON.parse(\'{"shopOpen":false}\') as { shopOpen: boolean }; useShopEntry.setState(next);',
  ];
  const { without } = cameraEntries(STILL, (file, text) => (file === 'components/world/shopEntry.ts' ? `${text}\nexport const planted = { ${HOW.map((how, n) => `press${n}: () => { ${how} }`).join(',\n')} };\n` : text));
  assert.deepEqual(HOW.filter((_, n) => !without.some(e => e.endsWith(HOW[n].slice(HOW[n].indexOf('useShopEntry.')).slice(0, -1)))), [], without.join('; '));
  assert.equal(without.length, HOW.length, without.join('; '));
  // What the camera does not go by may be set like that.
  const other = cameraEntries(STILL, (file, text) => (file === 'components/world/shopEntry.ts' ? `${text}\nexport const wider = () => { const next = { wide: true }; useShopEntry.setState((s) => ({ ...s, ...next })); };\n` : text));
  assert.deepEqual(other.without, []);
});

test('and one that only has the name of something nobody presses', () => {
  const OPEN = '  const openId = selected ? selected.id : null;';
  for (const name of ['place', 'last', 'flow']) {
    const plants = [put(VIEW, OPEN, `  const [${name}, setAnother] = useState<string | null>(null);\n  const openId = selected ? selected.id : ${name};`), put(VIEW, '{card}\n', '{card}\n<button onClick={() => setAnother("x")} />\n')];
    const { without } = cameraEntries(STILL, (file, text) => plants.reduce((now, plant) => plant(file, now), text));
    assert.deepEqual(without.map(e => e.replace(/:\d+/, '')), [`${VIEW} setAnother("x")`], name);
  }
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
