// Block R9-R3: the page says that the limits were switched only when the kernel said yes and they read so afterwards; after
// anything else it says what they are now, or that nobody knows, and why. And who holds a position that is gone is never
// shown as somebody without one. The real pages on the small page of fixtures/miniPage.ts; in a browser: scripts/verify-org-browser.py.
import assert from 'node:assert/strict';
import { join } from 'node:path';
import { after, afterEach, test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import React from 'react';
import type { OrgMember, OrgSnapshot } from '@agent-office/shared';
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
class Observer { observe() {} unobserve() {} disconnect() {} }
Object.assign(globalThis, { ResizeObserver: Observer, MutationObserver: Observer });
const { createRoot } = await import('react-dom/client');
await vite.ssrLoadModule('/src/components/heldKeys.ts');
const { useOfficeStore } = await vite.ssrLoadModule('/src/store/useOfficeStore.ts');
const { useOrgStore } = await vite.ssrLoadModule('/src/org/store.ts');
const { createHttpOrgAdapter, setOrgAdapter } = await vite.ssrLoadModule('/src/org/api.ts');
const { createFakeOrg } = await vite.ssrLoadModule('/src/org/fakeServer.ts');
const { OrgSettingsTab } = await vite.ssrLoadModule('/src/components/org/OrgSettingsTab.tsx');
const { switchText } = await vite.ssrLoadModule('/src/components/org/enforceText.ts');
const { ORG_TEXT } = await vite.ssrLoadModule('/src/components/org/orgText.ts');
const { OrgChart } = await vite.ssrLoadModule('/src/components/org/OrgChart.tsx');
const { draftOf, draftShapes } = await vite.ssrLoadModule('/src/components/org/orgDraft.ts');
const { MemberProfileHead } = await vite.ssrLoadModule('/src/components/world/MemberProfileHead.tsx');
const { MemberPositionTab } = await vite.ssrLoadModule('/src/components/world/MemberPositionTab.tsx');

const container = document.createElement('div');
document.body.appendChild(container);
const app = createRoot(container as unknown as Element);
const user = new User();
const TEAM = ['claude', 'codex', 'gemini'];
useOfficeStore.setState({ agents: TEAM.map((id) => ({ id, name: id, displayName: id, installed: true, status: 'IDLE' })) });
const find = (id: string): PageElement | undefined => document.querySelector(`[data-testid="${id}"]`) ?? undefined;
const at = (id: string): PageElement => { const el = find(id); assert.equal(!!el, true, id); return el!; };
const shown = (id: string) => !!find(id);
const all = () => document.body.textContent;

const DONE = /职位限制已经(关掉|生效)。/;
const refuse = (status: number, body: object) => new Response(JSON.stringify(body), { status });
const broken = (name: string) => () => { throw Object.assign(new Error('x'), { name }); };
const NOT_READ = () => refuse(409, { error: '没有读到', code: 'ORG_NOT_READ' });

const demo: OrgSnapshot = createFakeOrg({ mode: 'demo' }).snapshot();
const withLost = (org: OrgSnapshot): OrgSnapshot =>
  ({ ...org, members: org.members.map((m: OrgMember) => (m.agentId === 'codex' ? { ...m, positionId: 'pos.gone', positionName: null, rank: null, badge: null, badgeShape: null } : m)) });
/** The service as the page meets it: `stored` is what it holds, the rest what it answers with. */
let stored: OrgSnapshot;
let sent: string[];
let write: (path: string, enforced: boolean) => Response | Promise<Response>;
let readBack: (() => Response | Promise<Response>) | null;
const ok = (path: string, enforced: boolean) => {
  stored = { ...stored, enforced, revision: stored.revision + 1 };
  return path.includes('switch-off') ? new Response(null, { status: 204 }) : refuse(200, stored);
};

async function open({ on = true, lost = true } = {}) {
  app.render(null);
  await settle();
  stored = { ...(lost ? withLost(demo) : demo), enforced: on, diagnostics: [] };
  sent = [];
  write = ok;
  readBack = null;
  let wrote = false;
  useOrgStore.getState().reset();
  setOrgAdapter(createHttpOrgAdapter(async (path: string, init?: RequestInit) => {
    if (init?.method && init.method !== 'GET') {
      sent.push(`${init.method} ${path}`);
      wrote = true;
      return write(path, path.includes('switch-off') ? false : JSON.parse(String(init.body)).enforced);
    }
    if (path !== '/api/org') return refuse(200, { presets: [] });
    return wrote && readBack ? readBack() : refuse(200, stored);
  }, true));
  app.render(React.createElement(OrgSettingsTab));
  await settle();
}
const press = async (id: string) => { await user.mouse(at(id)); for (let i = 0; i < 4; i++) await settle(); };
after(async () => { app.unmount(); await settle(); await vite.close(); });
afterEach(async () => { app.render(null); await settle(); });

const failures: [string, () => Response, RegExp][] = [
  ['ORG_NOT_READ', NOT_READ, /这一刻没有读到.*数据库可能正忙，过一会儿再试/],
  ['ORG_NOT_READY', () => refuse(409, { error: '还没有准备好', code: 'ORG_NOT_READY' }), /原因：[^。]+。/],
  ['another 409', () => refuse(409, { error: '组织架构现在读得出来，这次没有改动。', code: 'REVISION_CONFLICT' }), /原因：[^。]+。/],
  ['no connection', broken('TypeError'), /连不上本地服务/],
  ['no answer in time', broken('TimeoutError'), /太久没有响应/],
  ['500', () => refuse(500, { error: '坏了' }), /原因：坏了。/],
  ['yes, but it still reads on', () => new Response(null, { status: 204 }), /答了“已完成”，但重新读到的不是这样/],
];

for (const [what, answer, why] of failures) {
  test(`a position is gone, switching off, ${what}: still on is what the page says, with the reason, and the same question stays to be pressed again`, async () => {
    await open();
    write = answer;
    await press('org-enforce-toggle');
    await press('org-enforce-confirm');
    assert.deepEqual(sent, ['POST /api/org/switch-off'], 'tried once, never again by itself');
    assert.doesNotMatch(all(), DONE);
    assert.equal(at('org-enforcement').getAttribute('data-enforced'), 'true');
    assert.match(at('org-enforcement').textContent, /职位限制：已生效/);
    assert.match(at('org-enforce-problem').textContent, /^没有关掉：刚刚重新读过，职位限制现在仍然开着。原因：/);
    assert.match(at('org-enforce-problem').textContent, why);
    assert.equal(at('org-switch-problem').textContent.startsWith(at('org-enforce-problem').textContent), true, 'and it is still there when the question is closed');
    assert.equal(at('org-switch-problem').querySelectorAll('svg').length, 1, 'a sign beside the words');
    // Pressed again by the user, and this time it works.
    write = ok;
    await press('org-enforce-confirm');
    assert.equal(sent.length, 2);
    assert.deepEqual([shown('org-enforce-dialog'), shown('org-switch-problem'), at('org-enforcement').getAttribute('data-enforced')], [false, false, 'false']);
    assert.match(at('org-save-bar').textContent, /职位限制已经关掉。/);
  });
}

const STUCK = () => refuse(409, { error: '限制没有关掉，仍在生效：存总开关的那张表坏了', code: 'ORG_SWITCH_DAMAGED' });

test('the switch takes no writing: it says so and why, and mending it is offered, asked for apart and never done by itself', async () => {
  for (const kind of ['a position is gone', 'readable', 'unreadable'] as const) {
    await open({ lost: kind === 'a position is gone' });
    let limits = 'on';
    if (kind === 'unreadable') {
      readBack = () => refuse(409, { error: '组织架构的数据读不出来：坏了。', code: 'ORG_UNREADABLE', limits });
      // As it was found before any click.
      write = () => refuse(500, {});
      await useOrgStore.getState().switchOff();
      useOrgStore.getState().dismissSwitch();
      await settle();
      sent = [];
    }
    write = (path, enforced) => {
      if (!path.endsWith('?repair=true')) return STUCK();
      limits = 'off';
      return ok(path, enforced);
    };
    const toggle = kind === 'unreadable' ? 'org-unreadable-off' : 'org-enforce-toggle';
    await press(toggle);
    await press('org-enforce-confirm');
    assert.equal(shown('org-enforce-dialog'), false, 'the same question again would never help');
    assert.doesNotMatch(all(), DONE);
    assert.match(at('org-switch-problem').textContent, /^没有关掉：刚刚重新读过，职位限制现在仍然开着。原因：存总开关的那张表坏了，写不进去。再点一次也没有用；/, kind);
    assert.equal(sent.length, 1);
    // Asked apart: what is done and what is not touched. Not doing it is what the focus is on.
    await press('org-switch-repair');
    const asked = at('org-enforce-dialog').textContent;
    for (const word of ['修好开关并关掉限制？', '先再写一次，写得进就只把开关记成关着。还是写不进，才把那张表改个名字留着', '读不出来就先关着', '职位、部门、成员和设好的权限都不动', '立刻不受限制']) assert.ok(asked.includes(word), word);
    assert.ok(at('org-enforce-cancel').hasAttribute('data-autofocus'));
    await press('org-enforce-cancel');
    assert.equal(sent.length, 1, 'no yes, nothing sent');
    await press('org-switch-repair');
    await press('org-enforce-confirm');
    assert.deepEqual(sent.slice(1), ['POST /api/org/switch-off?repair=true']);
    assert.equal(shown('org-switch-problem'), false);
    if (kind === 'unreadable') assert.match(at('org-unreadable-limits').textContent, /限制没有生效/);
    else {
      assert.equal(at('org-enforcement').getAttribute('data-enforced'), 'false');
      assert.match(at('org-save-bar').textContent, /职位限制已经关掉。/);
    }
  }
});

test('mending did not work either: still on, with the reason, and it is not offered as if it would', async () => {
  await open();
  write = (path) => (path.endsWith('?repair=true') ? refuse(409, { error: 'x', code: 'ORG_NOT_SWITCHED_OFF' }) : STUCK());
  await press('org-enforce-toggle');
  await press('org-enforce-confirm');
  await press('org-switch-repair');
  await press('org-enforce-confirm');
  assert.match(at('org-switch-problem').textContent, /^没有关掉：.*仍然开着。原因：数据库文件现在写不进去。看看磁盘是不是满了/);
  assert.equal(shown('org-switch-repair'), false);
  assert.doesNotMatch(all(), DONE);
  assert.equal(at('org-enforcement').getAttribute('data-enforced'), 'true');

  // What the kernel found in the way is what the page says, and nothing of a disk.
  const why = '限制没有关掉，仍在生效：开关没有修好，什么都没有改。数据库里的视图“v”本身有错，数据库因此不让换掉存总开关的那张表。要先改好或删掉它，再点一次。';
  write = (path) => (path.endsWith('?repair=true') ? refuse(409, { error: why, code: 'ORG_SWITCH_NOT_MENDED' }) : STUCK());
  await press('org-enforce-toggle');
  await press('org-enforce-confirm');
  await press('org-switch-repair');
  await press('org-enforce-confirm');
  assert.equal(at('org-switch-problem').textContent.replace(/知道了$/, ''), `没有关掉：刚刚重新读过，职位限制现在仍然开着。原因：${why}开关修好以前，限制一直生效。`);
  assert.doesNotMatch(all(), DONE);
});

test('the kernel said yes, but nothing can be read afterwards: nobody knows, and reading again is offered', async () => {
  for (const [lost, back] of [[true, NOT_READ], [true, broken('TypeError')], [false, NOT_READ]] as const) {
    await open({ lost });
    readBack = back;
    await press('org-enforce-toggle');
    await press('org-enforce-confirm');
    assert.doesNotMatch(all(), DONE);
    assert.match(at('org-enforce-problem').textContent, /^没有确认关掉：现在不知道职位限制是开着还是关着。.*没能读回现在的状态。先点“重新读一次”/);
    assert.equal(at('org-enforcement').getAttribute('data-enforced'), 'unknown');
    assert.match(at('org-enforcement').textContent, /^职位限制：现在不知道是开是关/);
    await press('org-enforce-cancel');
    await press('org-switch-read');
    assert.match(at('org-switch-problem').textContent, /又读了一次，还是没有读到/);
    readBack = null;
    await press('org-switch-read');
    assert.equal(at('org-enforcement').getAttribute('data-enforced'), 'false');
    assert.match(at('org-switch-problem').textContent, /没有当场确认；刚刚重新读过，职位限制现在是关着的/);
    await press('org-switch-seen');
    assert.equal(shown('org-switch-problem'), false);
    assert.equal(sent.length, 1);
  }
});

test('no yes came, but they read off: the page tells how it is, and does not claim to have done it', async () => {
  await open();
  write = (path, enforced) => { ok(path, enforced); return broken('TimeoutError')(); };
  await press('org-enforce-toggle');
  await press('org-enforce-confirm');
  assert.doesNotMatch(all(), DONE);
  assert.equal(shown('org-enforce-dialog'), false, 'nothing is left to switch off');
  assert.equal(at('org-switch-problem').getAttribute('data-now'), 'off');
  assert.match(at('org-switch-problem').textContent, /没有当场确认；刚刚重新读过，职位限制现在是关着的/);
});

test('with every position there, and when switching on: the same rule', async () => {
  for (const [on, answer, says] of [
    [true, () => refuse(500, { error: '坏了' }), /^没有关掉：.*仍然开着。原因：坏了/],
    [true, broken('TypeError'), /^没有关掉：.*仍然开着/],
    [true, NOT_READ, /^没有关掉：.*仍然开着。原因：.*这一刻没有读到/],
    [true, () => refuse(409, { error: 'x', code: 'REVISION_CONFLICT' }), /^没有关掉：.*仍然开着。原因：没有保存：组织架构刚在别处被改过/],
    [true, () => refuse(200, stored), /^没有关掉：.*仍然开着。原因：.*重新读到的不是这样/],
    [false, () => refuse(500, { error: '坏了' }), /^没有生效：.*仍然关着。原因：坏了/],
    [false, () => refuse(200, stored), /^没有生效：.*仍然关着。原因：.*重新读到的不是这样/],
  ] as [boolean, () => Response, RegExp][]) {
    await open({ on, lost: false });
    write = answer;
    await press('org-enforce-toggle');
    await press('org-enforce-confirm');
    assert.deepEqual(sent, ['PUT /api/org']);
    assert.doesNotMatch(all(), DONE);
    assert.match(at('org-enforce-problem').textContent, says);
    assert.equal(at('org-enforcement').getAttribute('data-enforced'), String(on));
    app.render(null);
    await settle();
  }
});

test('a read that left before the switch is not taken for the one after it', async () => {
  await open();
  let go = () => {};
  const wait = new Promise<void>((done) => { go = done; });
  const before = refuse(200, { ...stored });
  let reads = 0;
  // Its answer is from before the switch and comes after it.
  setOrgAdapter(createHttpOrgAdapter(async (path: string, init?: RequestInit) => {
    if (init?.method === 'POST') return ok(path, false);
    reads += 1;
    if (reads > 1) return refuse(200, stored);
    await wait;
    return before;
  }, true));
  void useOrgStore.getState().load();
  const done = useOrgStore.getState().switchOff();
  await settle();
  go();
  assert.equal(await done, null);
  assert.deepEqual([reads, useOrgStore.getState().org.enforced], [2, false]);
});

test('damaged data: a refusal is told there too, also when the page is back because the data can be read again', async () => {
  const damaged = () => refuse(409, { error: '读不出来', code: 'ORG_UNREADABLE', limits: 'on' });
  for (const back of [damaged, null]) {
    await open();
    write = () => refuse(409, { error: '这次没有改动', code: 'X' });
    readBack = damaged;
    setOrgAdapter(createHttpOrgAdapter(async (_path: string, init?: RequestInit) => {
      if (init?.method !== 'POST') return readBack ? readBack() : refuse(200, stored);
      readBack = back;
      return refuse(409, { error: '这次没有改动', code: 'X' });
    }, true));
    await useOrgStore.getState().load();
    await settle();
    await press('org-unreadable-off');
    await press('org-enforce-confirm');
    assert.match(at('org-switch-problem').textContent, /^没有关掉：.*仍然开着。原因：这次没有改动/);
    assert.equal(shown('org-page'), back === null);
    app.render(null);
    await settle();
  }
});

test('what is said follows what is read: switched off elsewhere, it no longer says they are on', async () => {
  await open();
  write = NOT_READ;
  await press('org-enforce-toggle');
  await press('org-enforce-confirm');
  await press('org-enforce-cancel');
  useOrgStore.getState().receive({ ...stored, enforced: false, revision: stored.revision + 1 });
  await settle();
  assert.doesNotMatch(at('org-switch-problem').textContent, /仍然开着/);
  const said = (['on', 'off'] as const).flatMap((wanted) => (['on', 'off', 'unknown'] as const).map((now) => switchText({ wanted, now, error: useOrgStore.getState().switchProblem.error })));
  assert.equal(new Set(said).size, 6);
  for (const text of said) assert.doesNotMatch(text, DONE);
});

test('a position that is gone and no position are told apart: on the chart, and in the profile of the member', async () => {
  const org = { ...withLost(demo), members: withLost(demo).members.map((m) => (m.agentId === 'gemini' ? { ...m, positionId: null, positionName: null } : m)) };
  const draft = draftOf(org);
  app.render(React.createElement(OrgChart, { enforced: true, draft, shapes: draftShapes(draft, org), people: TEAM, agents: useOfficeStore.getState().agents, nameOf: (id: string) => id, onChange: () => {} }));
  await settle();
  const [lost, none] = [at('org-chart-codex'), at('org-chart-gemini')];
  assert.match(lost.textContent, /职位已找不到/);
  assert.doesNotMatch(lost.textContent, /没有职位/);
  assert.match(lost.getAttribute('aria-label')!, /原来的职位（已找不到）/);
  assert.match(none.textContent, /没有职位/);
  assert.match(none.getAttribute('aria-label')!, /没有职位/);
  const signs = (card: PageElement) => card.querySelectorAll('svg').filter((s) => /triangle-alert/.test(s.getAttribute('class') ?? '')).length;
  assert.equal(signs(lost), 1, 'a sign, not only a colour');
  assert.equal(signs(none), 0);
  useOrgStore.setState({ org, status: 'ready' });
  for (const Page of [MemberProfileHead, MemberPositionTab]) {
    const read = async (agentId: string) => { app.render(React.createElement(Page, { agentId, onOpenOrg: () => {} })); await settle(); return container.textContent; };
    const [gone, never] = [await read('codex'), await read('gemini')];
    assert.ok(gone.includes(ORG_TEXT.positionLost), gone);
    assert.doesNotMatch(gone, /还没有职位|不受职位/);
    assert.match(never, /还没有/);
    assert.doesNotMatch(never, /找不到/);
  }
});
