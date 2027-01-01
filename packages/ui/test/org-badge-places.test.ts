// Block SW-D-R3: wherever a member's position is shown, the badge next to it is the one of that position, drawn whole.
// The real components, mounted by React on the small page of fixtures/miniPage.ts; what they drew is compared as a
// picture (fixtures/badgePicture.ts). In a real browser: scripts/ui-screenshots.py (org scenes).
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { after, test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import React from 'react';
import type { OrgSnapshot } from '@agent-office/shared';
import { ORG_BADGES } from '@agent-office/shared/org';
import { ORG_BADGE_NAME } from '../src/org/badges.ts';
import { PICTURES, paintedOf, pictureOf } from './fixtures/badgePicture.ts';
import { User, openMiniPage, settle, type PageElement } from './fixtures/miniPage.ts';

const root = fileURLToPath(new URL('../', import.meta.url));
const { createServer } = await import(pathToFileURL(join(root, 'node_modules/vite/dist/node/index.js')).href);
const vite = await createServer({
  root, configFile: false, logLevel: 'error', esbuild: { jsx: 'automatic' },
  server: { middlewareMode: true, hmr: false, watch: null }, optimizeDeps: { noDiscovery: true, include: [] },
});
const { window, document } = openMiniPage();
Object.assign(window, { setInterval, clearInterval, setTimeout, clearTimeout });
Object.assign(document.documentElement, { dataset: {}, classList: { toggle() {} } });
Object.assign(globalThis, { ResizeObserver: class { observe() {} unobserve() {} disconnect() {} } });
const { createRoot } = await import('react-dom/client');
const load = (path: string) => vite.ssrLoadModule(path);
const { useOrgStore } = await load('/src/org/store.ts');
const { useOfficeStore } = await load('/src/store/useOfficeStore.ts');
const { FIXTURE_ORG_DEMO } = await load('/src/org/fixture.ts');
const { buildProfile, CHARACTER_MODELS } = await load('/src/office3d/logic/profile.ts');
const { officePositionsOf } = await load('/src/office3d/logic/positions.ts');
const { badgeLook } = await load('/src/org/badgeShapes.ts');
const { MemberTitle } = await load('/src/components/org/MemberTitle.tsx');
const { PlanMember } = await load('/src/components/PlanMember.tsx');
const { MemberProfileHead } = await load('/src/components/world/MemberProfileHead.tsx');
const { MemberPositionTab } = await load('/src/components/world/MemberPositionTab.tsx');
const { MemberCard } = await load('/src/office3d/ui/MemberCard.tsx');
const { TagLayer } = await load('/src/office3d/ui/TagLayer.tsx');
const { OrgSettingsTab } = await load('/src/components/org/OrgSettingsTab.tsx');
const { ORG_TEXT, orgText } = await load('/src/components/org/orgText.ts');

/** Two built-in positions and two of the user's own; the last one's number is past the first round of shapes. */
const HELD = { claude: 'pos.gm', codex: 'pos.staff', gemini: 'pos_0000000000000001', opencode: 'pos_0000000000000002' } as const;
type Id = keyof typeof HELD;
const IDS = Object.keys(HELD) as Id[];
const NUMBER: Record<string, number> = { 'pos_0000000000000001': 16, 'pos_0000000000000002': 7 + 16 };
const demo = FIXTURE_ORG_DEMO as OrgSnapshot;
const positions = [
  ...demo.positions,
  ...['首席摸鱼官', '一个长得不能再长的职位名'].map((name, i) => ({ ...demo.positions[4], id: `pos_000000000000000${i + 1}`, name, sortOrder: 5 + i, isPreset: false, badgeShape: NUMBER[`pos_000000000000000${i + 1}`] })),
];
const org: OrgSnapshot = {
  ...demo, positions,
  members: IDS.map((agentId) => {
    const p = positions.find((x) => x.id === HELD[agentId])!;
    return { ...demo.members[0], agentId, positionId: p.id, positionName: p.name, rank: p.rank, badge: p.badge, badgeShape: p.badgeShape, reportsTo: null, known: true };
  }),
};
const numberOf = (id: Id) => org.members.find((m) => m.agentId === id)!.badgeShape!;

const h = React.createElement;
const container = document.createElement('div');
document.body.appendChild(container);
const app = createRoot(container as unknown as Element);
after(async () => { app.unmount(); await settle(); await vite.close(); });
useOrgStore.setState({ status: 'ready', org, enforceable: false });
useOfficeStore.setState({ agents: IDS.map((id) => ({ id, name: id, kind: 'cli', installed: true, roleTag: '' })) });

async function show(node: React.ReactElement) {
  app.render(h('div', { key: String(shown++) }, node));
  await settle();
  return container;
}
let shown = 0;
/** The one badge in there: which shape it says it is and the picture it draws. */
function badgeIn(place: PageElement, where: string) {
  const marks = place.querySelectorAll('[data-shape]');
  assert.equal(marks.length, 1, `${where}: one badge`);
  // Nothing the place adds repaints it, fades it or moves it away.
  const added = (marks[0].getAttribute('class') ?? '').split(' ').filter((name) => name && !['shrink-0', 'mr-1', 'o3d-tag__badge'].includes(name));
  assert.deepEqual(added, [], `${where}: classes of the badge`);
  const rects = marks[0].querySelectorAll('rect');
  const picture = pictureOf(paintedOf(rects.map((r) => (name: string) => r.getAttribute(name))));
  return { shape: marks[0].getAttribute('data-shape'), inverse: marks[0].hasAttribute('data-inverse'), picture };
}
function expected(number: number) {
  const { shape, inverse } = badgeLook(number) as { shape: keyof typeof PICTURES; inverse: boolean };
  return { shape, inverse, picture: inverse ? PICTURES[shape].replace(/[#.]/g, (c) => (c === '#' ? '.' : '#')) : PICTURES[shape] };
}

test('roster, supervisor picker, plan and profile show the badge of the member\'s own position', async () => {
  const noop = () => {};
  const places: [string, (id: Id) => React.ReactElement][] = [
    ['title in the roster and the supervisor picker', (agentId) => h(MemberTitle, { agentId })],
    ['plan card', (refName) => h(PlanMember, { refName })],
    ['profile, top', (agentId) => h(MemberProfileHead, { agentId, onOpenOrg: noop })],
    ['profile, position', (agentId) => h(MemberPositionTab, { agentId, onOpenOrg: noop })],
  ];
  for (const [where, page] of places) for (const id of IDS) {
    assert.deepEqual(badgeIn(await show(page(id)), `${where}, ${id}`), expected(numberOf(id)), `${where}, ${id}`);
  }
});

test('the settings page, the chart and the editor show the saved numbers', async () => {
  const page = await show(h(OrgSettingsTab));
  for (const p of positions) {
    const button = page.querySelector(`[data-testid="org-position-${p.id}"]`)!;
    assert.deepEqual(badgeIn(button, p.name), expected(p.badgeShape), p.name);
  }
  for (const id of IDS) assert.deepEqual(badgeIn(page.querySelector(`[data-testid="org-chart-${id}"]`)!, id), expected(numberOf(id)), id);
  assert.equal(page.querySelector('[data-testid="org-badge-words"]')!.textContent, '金色尖顶');
});

const user = new User();
const at = (testId: string) => {
  const el = container.querySelector(`[data-testid="${testId}"]`);
  assert.equal(!!el, true, testId);
  return el!;
};
/** What the editor shows of the position that is open. */
const edited = () => ({ badge: badgeIn(container.querySelector('[aria-label="职位颜色"]')!, 'editor'), words: at('org-badge-words').textContent, note: at('org-badge-note').textContent });
const NOTE = '图形由程序分配，每个职位都不一样，改名、换颜色都不会变。';

test('the editor shows the badge of the position that is open, in words too, and it stays when one before it is removed', async () => {
  await show(h(OrgSettingsTab));
  for (const p of positions) {
    await user.mouse(at(`org-position-${p.id}`));
    assert.deepEqual(edited().badge, expected(p.badgeShape), p.name);
  }
  const before = new Map<string, ReturnType<typeof edited>>();
  for (const p of positions.slice(5)) {
    await user.mouse(at(`org-position-${p.id}`));
    before.set(p.id, edited());
  }
  assert.deepEqual([...before.values()].map(({ words, note }) => [words, note]), [
    ['灰色L 形', NOTE],
    ['白底灰色叉', `${NOTE}自己建的职位超过 16 个后图形会再用一遍，这时改成白底彩色图形来区分。`],
  ]);
  await user.mouse(at('org-position-pos.chairman'));
  await user.mouse(at('org-position-remove'));
  assert.equal(container.querySelector('[data-testid="org-position-pos.chairman"]') === null, true, 'removed');
  for (const p of positions.slice(5)) {
    await user.mouse(at(`org-position-${p.id}`));
    assert.deepEqual(edited(), before.get(p.id), p.name);
  }
});

test('every colour of the editor says its name on the page, and the chosen one has a tick', async () => {
  await show(h(OrgSettingsTab));
  await user.mouse(at('org-position-pos.staff'));
  const choices = () => container.querySelector('[aria-label="职位颜色"]')!.querySelectorAll('button');
  assert.deepEqual(choices().map((b) => b.textContent), ORG_BADGES.map((badge) => ORG_BADGE_NAME[badge]));
  for (const b of choices()) {
    assert.equal(b.getAttribute('aria-label') ?? b.textContent, b.textContent, 'read out as it is written');
    for (const el of [b, ...b.querySelectorAll('span')]) {
      assert.doesNotMatch(el.getAttribute('class') ?? '', /sr-only|opacity-0|invisible|(^|\s)hidden|group-hover|text-transparent/, `${b.textContent}: seen without pointing at it`);
    }
  }
  const ticked = () => choices().filter((b) => b.querySelectorAll('[data-chosen]').length === 1).map((b) => b.textContent);
  const pressed = () => choices().filter((b) => b.getAttribute('aria-pressed') === 'true').map((b) => b.textContent);
  assert.equal(pressed().length, 1);
  assert.deepEqual(ticked(), pressed());
  // By key: each is a button of its own.
  for (const [key, name] of [['Enter', '琥珀'], [' ', '靛']] as const) {
    choices().find((b) => b.textContent === name)!.focus();
    await user.tap(key);
    assert.deepEqual([pressed(), ticked()], [[name], [name]], `chosen with ${key}`);
    assert.match(at('org-badge-words').textContent, new RegExp(`^${name}色`));
  }
});

const members = IDS.map((id) => ({ id, mentionName: id, isSupervisor: false, activity: 'resting', line: '', doing: '歇着', detail: null }));
const profiles = new Map(IDS.map((id) => [id, buildProfile({ id, toolName: id, kind: 'cli' }, CHARACTER_MODELS[0], { tileBg: '#fff', tileBorder: '#ddd' })]));

test('the name tag and the card in the 3D office show it too', async () => {
  const { positions: placed } = officePositionsOf(org.members);
  const tags = await show(h(TagLayer, { members, marks: placed, profiles, connected: true, selectedId: null, focusedId: null, impacted: new Set(), onOpen: () => {} }));
  for (const id of IDS) assert.deepEqual(badgeIn(tags.querySelector(`[data-member="${id}"]`)!, `tag of ${id}`), expected(numberOf(id)), id);
  for (const m of members) {
    const card = await show(h(MemberCard, { member: m, profile: profiles.get(m.id), position: placed.get(m.id), connected: true, onClose: () => {} }));
    assert.deepEqual(badgeIn(card.querySelector('[data-testid="office3d-card-position"]')!, `card of ${m.id}`), expected(numberOf(m.id)), m.id);
  }
});

test('no size of the name tag hides the badge', () => {
  const css = readFileSync(new URL('../src/office3d/office3d.css', import.meta.url), 'utf8').replace(/\/\*[\s\S]*?\*\//g, '');
  const all = [...css.matchAll(/([^{}]+)\{([^{}]*)\}/g)];
  // The badge is an <svg>: nothing in a tag is styled by that, by what it is marked with or by its place.
  const sideways = all.map(([, selector]) => selector.trim()).filter((s) => s.includes('.o3d-tag') && /\bsvg\b|\*|\[data-(shape|inverse)|:(nth|first|last|only)|\brect\b/.test(s));
  assert.deepEqual(sideways, []);
  const rules = all.filter(([, selector]) => selector.includes('.o3d-tag__badge'));
  assert.equal(rules.length, 2, 'the plain rule and the one for the minimal tag');
  // Where it stands and what is around it; nothing about its size, its colours or how much of it is seen.
  const free = ['flex', 'display', 'position', 'left', 'bottom', 'margin', 'margin-right', 'border-radius', 'box-shadow'];
  for (const [, selector, body] of rules) {
    const names = body.split(';').map((d) => d.split(':')[0].trim()).filter(Boolean);
    assert.deepEqual(names.filter((name) => !free.includes(name)), [], selector.trim());
    // And it stands on its tag: the smallest tag is 32px across, the badge 14px, and at least half of it is on the tag.
    for (const [, name, value] of body.matchAll(/(?:^|;)\s*(left|bottom|margin(?:-right)?|position):\s*([^;]+)/g)) {
      if (name === 'position') { assert.equal(value.trim(), 'absolute', selector.trim()); continue; }
      const px = /^(-?\d+(?:\.\d+)?)(?:px)?$/.exec(value.trim());
      assert.equal(px !== null && Number(px[1]) >= -7 && Number(px[1]) <= 32 - 7, true, `${selector.trim()} { ${name}: ${value.trim()} }`);
    }
  }
  for (const [, selector, body] of rules) {
    assert.doesNotMatch(body, /display:\s*none|visibility:\s*(hidden|collapse)|opacity:\s*0?(\.\d+)?\s*[;}]?$|(?:^|[;\s])(?:width|height):\s*0/m, selector.trim());
  }
  assert.match(rules[0][2], /display:\s*block/);
});

test('a long title is cut and gives way to the task\'s own title; the whole of it is the tooltip', async () => {
  const page = await show(h(PlanMember, { refName: 'opencode' }));
  const classes = (el: PageElement) => (el.getAttribute('class') ?? '').split(' ');
  const outer = classes(page.querySelector('[data-testid="plan-member"]')!);
  assert.ok(outer.includes('min-w-0') && outer.includes('max-w-[40%]') && !outer.includes('shrink-0'), outer.join(' '));
  const title = page.querySelector('[data-testid="member-title-opencode"]')!;
  assert.match(title.getAttribute('title')!, /一个长得不能再长的职位名/);
  assert.ok(classes(title).includes('min-w-0'));
  const text = title.querySelectorAll('span').find((s) => !s.querySelector('[data-shape]') && s.textContent.includes('一个长得'))!;
  assert.ok(classes(text).includes('truncate'), classes(text).join(' '));
});

test('a member without a position is told on the pages that no position limits them, and that nothing is limited yet', async () => {
  const none: OrgSnapshot = { ...org, members: org.members.map((m) => (m.agentId === 'codex' ? { ...m, positionId: null, positionName: null, rank: null, badge: null, badgeShape: null } : m)) };
  for (const enforced of [false, true]) {
    useOrgStore.setState({ org: { ...none, enforced } });
    const words = orgText(enforced);
    const tab = (await show(h(MemberPositionTab, { agentId: 'codex', onOpenOrg: () => {} }))).textContent;
    assert.ok(tab.includes(words.noPosition), tab);
    const note = (await show(h(OrgSettingsTab))).querySelector('[data-testid="org-no-position-note"]')?.textContent ?? '';
    assert.equal(note, words.withoutPosition);
    for (const text of [tab, note]) assert.match(text, enforced ? /不受职位权限限制.*(单独给|全公司规则)/ : /不受职位限制.*干活都一样.*小世界里的工资.*按 100% 算/);
  }
  useOrgStore.setState({ org });
  assert.equal(ORG_TEXT.inactive, '职位限制：未生效');
});
