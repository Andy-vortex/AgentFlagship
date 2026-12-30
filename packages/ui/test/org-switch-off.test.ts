// Block R9-R3: the page says that the limits were switched only when the kernel said yes and they read so afterwards; after
// anything else it says what they are now, or that nobody knows, and why. And who holds a position that is gone is never
// shown as somebody without one. The real pages on the small page of fixtures/miniPage.ts; in a browser: scripts/verify-org-browser.py.
import assert from 'node:assert/strict';
import { join } from 'node:path';
import { after, afterEach, test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import React from 'react';
import type { OrgMember, OrgSnapshot } from '@agent-office/shared';
import { PageElement, PageEvent, User, openMiniPage, settle } from './fixtures/miniPage.ts';

const root = fileURLToPath(new URL('../', import.meta.url));
const { createServer } = await import(pathToFileURL(join(root, 'node_modules/vite/dist/node/index.js')).href);
const vite = await createServer({
  root, configFile: false, logLevel: 'error', esbuild: { jsx: 'automatic' },
  server: { middlewareMode: true, hmr: false, watch: null }, optimizeDeps: { noDiscovery: true, include: [] },
});
const { window, document } = openMiniPage();
const proto = PageElement.prototype;
let clock = 1000;
const frames: (() => void)[] = [];
performance.now = () => clock;
Object.assign(window, { setInterval, clearInterval, setTimeout, clearTimeout });
Object.assign(globalThis, {
  requestAnimationFrame: (run: () => void) => frames.push(run),
  cancelAnimationFrame() {},
});
Object.assign(document.documentElement, { dataset: {}, classList: { toggle() {} } });
class Observer { observe() {} unobserve() {} disconnect() {} }
Object.assign(globalThis, { ResizeObserver: Observer, MutationObserver: Observer });
const box = (left: number, top: number, width: number, height: number) =>
  ({ x: left, y: top, left, top, width, height, right: left + width, bottom: top + height });
function boxOf(el: PageElement) {
  if (el.getAttribute('data-testid') === 'org-enforce-confirm') return box(300, 300, 100, 30);
  if (el.hasAttribute('data-focus-place')) return box(0, 0, 500, 400);
  return box(10, 10, 80, 30);
}
proto.getBoundingClientRect = function (this: PageElement) { return boxOf(this); };
for (const [name, size] of [['offsetWidth', 'width'], ['offsetHeight', 'height']] as const) {
  Object.defineProperty(proto, name, { configurable: true, get(this: PageElement) { return boxOf(this)[size]; } });
}
Object.defineProperty(proto, 'parentElement', {
  configurable: true,
  get(this: PageElement) { return this.parentNode instanceof PageElement ? this.parentNode : null; },
});
Object.assign(document, {
  elementFromPoint(x: number, y: number) {
    const btn = document.querySelector('[data-testid="org-enforce-confirm"]');
    if (btn && x >= 300 && x <= 400 && y >= 300 && y <= 330) return btn.hasAttribute('disabled') ? (btn.closest('[data-focus-place]') ?? document.body) : btn;
    return document.querySelector('[data-focus-place]') ?? document.body;
  },
});
const frame = (ms = 16) => { clock += ms; for (const run of frames.splice(0)) run(); };
const step = async () => { frame(16); await settle(); frame(16); };

const { createRoot } = await import('react-dom/client');
const { SEEN } = await vite.ssrLoadModule('/src/components/pressOrigin.ts');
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
const user = new User(step);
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
const press = async (id: string) => {
  if (id === 'org-enforce-confirm') {
    const btn = at(id);
    frame(16);
    frame(16);
    frame(SEEN + 20);
    document.body.dispatchEvent(new PageEvent('pointermove', { pointerType: 'mouse', clientX: 10, clientY: 10, screenX: 10, screenY: 10, buttons: 0 }));
    btn.dispatchEvent(new PageEvent('pointermove', { pointerType: 'mouse', clientX: 350, clientY: 315, screenX: 350, screenY: 315, buttons: 0 }));
    btn.dispatchEvent(new PageEvent('pointerdown', { button: 0, pointerType: 'mouse', clientX: 350, clientY: 315, screenX: 350, screenY: 315, buttons: 1 }));
    btn.dispatchEvent(new PageEvent('pointerup', { button: 0, pointerType: 'mouse', clientX: 350, clientY: 315, screenX: 350, screenY: 315, buttons: 0 }));
    if (!btn.hasAttribute('disabled')) btn.dispatchEvent(new PageEvent('click', { detail: 1, button: 0, clientX: 350, clientY: 315 }));
  } else {
    await user.mouse(at(id));
  }
  for (let i = 0; i < 4; i++) await step();
};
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

const RULES_BOTH = ['subtreeDispatch', 'reviewerOutranks'];

test('the limits went off with rules that could not be read: that stays told, over a reload too, until the user has seen it', async () => {
  await open();
  assert.equal(shown('org-switched-off'), false);
  write = (path, enforced) => {
    if (!path.endsWith('?repair=true')) return STUCK();
    stored = { ...stored, switchedOff: { at: 1000, repaired: true, rulesLost: ['subtreeDispatch', 'reviewerOutranks'] } };
    return ok(path, enforced);
  };
  await press('org-enforce-toggle');
  await press('org-enforce-confirm');
  await press('org-switch-repair');
  await press('org-enforce-confirm');
  for (const time of ['at once', 'after a reload']) {
    if (time !== 'at once') {
      app.render(null);
      await settle();
      useOrgStore.getState().reset();
      app.render(React.createElement(OrgSettingsTab));
      await settle();
    }
    const note = at('org-switched-off').textContent;
    assert.match(note, /^职位限制现在是关着的：\d{4}-\d\d-\d\d [\d:]{8} 你确认修好（或单独去关）总开关时关掉的。要再打开，用这一页的“让限制生效…”。/, time);
    assert.match(note, /全公司规则“主控只能把活派给自己的下属”和“复核人的职级要高过所有干活的人”当时读不出来，已经记成关着；原来是开是关，不知道。.*重新核对/, time);
    const signs = at('org-switched-off').querySelectorAll('svg').map((s) => s.getAttribute('class') ?? '');
    assert.deepEqual([signs.length, /lock-open/.test(signs[0]), /triangle-alert/.test(signs[1])], [2, true, true], 'signs beside the words');
    assert.equal(at('org-switched-off-seen').hasAttribute('data-autofocus'), false);
  }
  // Something else that is stored does not end it: the answer still has it.
  useOrgStore.getState().receive({ ...stored, revision: stored.revision + 1 });
  await settle();
  assert.equal(shown('org-switched-off'), true);
  // What was read is said to be as it was, and one lost rule is the only one named.
  for (const [rulesLost, says, not] of [
    [[], /全公司的两条规则没有因此改变/, /读不出来，已经记成关着/],
    [['reviewerOutranks'], /全公司规则“复核人的职级要高过所有干活的人”当时读不出来/, /主控只能/],
  ] as const) {
    useOrgStore.setState({ switchedOff: { at: 1000, repaired: true, rulesLost: [...rulesLost] } });
    await settle();
    assert.match(at('org-switched-off').textContent, says);
    assert.doesNotMatch(at('org-switched-off').textContent, not);
  }
  // Seen, it is folded up and never gone: one line with signs and words, which opens it again.
  await press('org-switched-off-seen');
  assert.equal(shown('org-switched-off'), false);
  assert.match(at('org-switched-off-again').textContent, /职位限制关着，关掉时有 1 条全公司规则没读出来，要重新核对：看是哪几条/);
  assert.match(at('org-switched-off-again').querySelectorAll('svg')[0].getAttribute('class')!, /triangle-alert/);
  assert.equal(document.activeElement === at('org-switched-off-again'), true, 'the focus is not lost with the button');
  await press('org-switched-off-again');
  assert.match(at('org-switched-off').textContent, /“复核人的职级要高过所有干活的人”当时读不出来/);
  await press('org-switched-off-seen');
  useOrgStore.getState().receive({ ...stored, revision: stored.revision + 2 });
  await settle();
  assert.deepEqual([shown('org-switched-off'), shown('org-switched-off-again')], [false, true], 'seen once');
  useOrgStore.setState({ switchedOff: { at: 2000, repaired: false, rulesLost: ['subtreeDispatch'] } });
  await settle();
  assert.match(at('org-switched-off').textContent, /你在数据读不出来时关掉的/, 'another time is told anew');
  await press('org-switched-off-seen');
  // The clock of the machine was set back in between.
  useOrgStore.setState({ switchedOff: { at: 1500, repaired: true, rulesLost: [] } });
  await settle();
  assert.equal(shown('org-switched-off'), true, 'an earlier time is another one too');
  // While nobody knows how the limits are, nothing says that they are off, folded or not.
  for (const seen of [false, true]) {
    if (seen) await press('org-switched-off-seen');
    useOrgStore.setState({ switchProblem: { wanted: 'off', now: 'unknown', error: Object.assign(new Error('x'), { code: 'INTERNAL_ERROR' }) } });
    await settle();
    assert.deepEqual([shown('org-switched-off'), shown('org-switched-off-again')], [false, false]);
    useOrgStore.setState({ switchProblem: null });
    await settle();
  }
  assert.match(at('org-switched-off-again').textContent, /职位限制关着：看是什么时候、怎么关掉的/);
});

test('data that is still damaged once the limits are off: the page for it tells the same', async () => {
  await open();
  readBack = () => refuse(409, { error: '组织架构的数据读不出来：坏了。', code: 'ORG_UNREADABLE', limits: 'off', switchedOff: { at: 3000, repaired: true, rulesLost: RULES_BOTH } });
  await useOrgStore.getState().switchOff(true);
  await settle();
  assert.match(at('org-switched-off').textContent, /要再打开，得先把坏掉的数据修好/);
  assert.match(at('org-unreadable-limits').textContent, /限制没有生效/);
});

test('before the limits of damaged data go off, the question says what can be read, what cannot, and what nobody knows', async () => {
  const all5 = { switch: true, rules: true, positions: true, departments: true, members: true };
  for (const [readable, says, not] of [
    [{ ...all5, positions: false }, [/读得出的：总开关、全公司规则、部门、谁担任什么和个人上限。读不出的：职位和它们的权限。/, /两条规则照原样留着/, /设好的权限还在不在、全不全，现在不知道/], /会留着。/],
    [{ ...all5, switch: false, rules: false }, [/读不出的：总开关、全公司规则。/, /原来是开是关不知道；.*两条都记成关着，以后要你重新核对/, /设好的权限读得出来，会留着/], /照原样/],
    [{ ...all5, members: false }, [/读得出的：总开关、全公司规则、职位和它们的权限、部门。读不出的：谁担任什么和个人上限。/, /现在不知道/], /会留着。/],
    [{ ...all5, departments: false }, [/读不出的：部门。/], /读不出的：[^。]*谁担任什么/],
    [all5, [/没有查出读不出的是哪一部分/], /读不出的：/],
    [undefined, [/哪些还读得出也不知道/, /两条规则读不出来/, /现在不知道/], /会留着。|照原样/],
  ] as const) {
    await open();
    readBack = () => refuse(409, { error: '组织架构的数据读不出来：坏了。', code: 'ORG_UNREADABLE', limits: 'on', readable });
    write = () => refuse(500, {});
    await useOrgStore.getState().switchOff();
    useOrgStore.getState().dismissSwitch();
    await settle();
    assert.match(at('org-unreadable-limits').textContent, readable?.switch === false ? /^总开关也读不出来，不知道限制原来是开是关，一律按开着算/ : /^限制正开着/);
    await press('org-unreadable-off');
    const asked = at('org-enforce-dialog').textContent;
    for (const one of says) assert.match(asked, one);
    assert.doesNotMatch(asked, not);
    assert.match(asked, /正在做的任务也立刻不受限制/);
    assert.deepEqual(['cancel', 'confirm'].map((id) => at(`org-enforce-${id}`).hasAttribute('data-autofocus')), [true, false]);
    app.render(null);
    await settle();
  }
  // Where everything can be read, the words are the ones there were.
  await open({ lost: false });
  await press('org-enforce-toggle');
  assert.match(at('org-enforce-dialog').textContent, /设好的权限会留着。/);
});

test('something else than the switch is in the way: it is said what, and the switch alone is offered, also while nothing can be read', async () => {
  const why = '限制没有关掉，仍在生效：自建成员的名单读不出来。可以在组织架构页上方点“单独关掉限制…”。';
  for (const known of [true, false]) {
    await open({ lost: false });
    readBack = known ? null : () => refuse(500, { error: '内核内部错误', code: 'INTERNAL_ERROR' });
    write = (path, enforced) => (path.endsWith('?repair=true') ? ok(path, enforced) : refuse(409, { error: why, code: 'ORG_SWITCH_NOT_REACHED' }));
    await press('org-enforce-toggle');
    await press('org-enforce-confirm');
    assert.equal(shown('org-enforce-dialog'), false);
    assert.doesNotMatch(all(), DONE);
    assert.match(at('org-switch-problem').textContent, known ? /^没有关掉：.*仍然开着。原因：.*自建成员的名单读不出来/ : /^没有确认关掉：.*原因：.*自建成员的名单读不出来/);
    assert.equal(shown('org-switch-read'), !known);
    assert.equal(at('org-switch-repair').textContent, '单独关掉限制…');
    await press('org-switch-repair');
    assert.match(at('org-enforce-dialog').textContent, /^单独关掉职位限制？挡住的不是总开关。.*不会因此修好/);
    assert.doesNotMatch(at('org-enforce-dialog').textContent, /刚才没能写进存总开关的那张表/);
    assert.ok(at('org-enforce-cancel').hasAttribute('data-autofocus'));
    readBack = null;
    await press('org-enforce-confirm');
    assert.deepEqual(sent, ['PUT /api/org', 'POST /api/org/switch-off?repair=true']);
    assert.equal(at('org-enforcement').getAttribute('data-enforced'), 'false');
  }
});

const NEEDS = (limits: 'on' | 'off', more = {}) => refuse(409, {
  error: '组织架构本身读得出来，但这一页还要用到别的数据：自建成员的名单读不出来（数据库文件里存它的地方坏了，错误码 SQLITE_CORRUPT）。', code: 'ORG_NEEDS_UNREADABLE', limits, ...more,
});

test('the list of members stays unreadable all along: switched off alone, the page says that it is off, and tells the note', async () => {
  for (const reloaded of [false, true]) {
    await open({ lost: false });
    let on = true;
    readBack = () => NEEDS(on ? 'on' : 'off', on ? {} : { switchedOff: { at: reloaded ? 5000 : 4000, repaired: true, rulesLost: [] } });
    write = (path) => {
      if (!path.endsWith('?repair=true')) return refuse(409, { error: '限制没有关掉，仍在生效：自建成员的名单读不出来。', code: 'ORG_SWITCH_NOT_REACHED' });
      on = false;
      return new Response(null, { status: 204 });
    };
    let button = 'org-switch-repair';
    if (reloaded) {
      // The page is opened while it cannot be made: what, why and the way out are all there.
      button = 'org-unreadable-off';
      const first = readBack;
      setOrgAdapter(createHttpOrgAdapter(async (path: string, init?: RequestInit) => {
        if (init?.method && init.method !== 'GET') { sent.push(`${init.method} ${path}`); return write(path, false); }
        return path === '/api/org' ? first() : refuse(200, { presets: [] });
      }, true));
      app.render(null);
      await settle();
      useOrgStore.getState().reset();
      app.render(React.createElement(OrgSettingsTab));
      await settle();
    } else {
      await press('org-enforce-toggle');
      await press('org-enforce-confirm');
      assert.match(at('org-switch-problem').textContent, /^没有关掉：刚刚重新读过，职位限制现在仍然开着。原因：/);
      assert.doesNotMatch(all(), /不知道/);
      assert.equal(shown('org-unreadable-off'), false, 'the same way out is offered once');
    }
    assert.match(at('org-unreadable').textContent, /^有别的数据读不出来，组织架构这一页打不开.*自建成员的名单读不出来（.*错误码 SQLITE_CORRUPT）/);
    assert.match(at('org-unreadable-limits').textContent, /^限制正开着，仍在生效。/);
    const before = sent.length;
    await press(button);
    assert.equal(at(button).textContent, '单独关掉限制…');
    assert.match(at('org-enforce-dialog').textContent, /^单独关掉职位限制？/);
    assert.deepEqual(['cancel', 'confirm'].map((id) => at(`org-enforce-${id}`).hasAttribute('data-autofocus')), [true, false]);
    assert.equal(sent.length, before, 'nothing is sent before the yes');
    await press('org-enforce-confirm');
    assert.deepEqual(sent.slice(before), ['POST /api/org/switch-off?repair=true']);
    assert.deepEqual([shown('org-enforce-dialog'), shown('org-switch-problem'), shown('org-unreadable-off')], [false, false, false]);
    assert.match(at('org-switched-off').textContent, /^职位限制现在是关着的：/);
    assert.match(at('org-unreadable-limits').textContent, /^限制没有生效，/);
    assert.doesNotMatch(all(), /不知道|没有确认/);
  }
});

test('a long name of what is in the way is on the page to its last letter', async () => {
  await open();
  const name = `${'长'.repeat(399)}尾`;
  const why = `限制没有关掉，仍在生效：开关没有修好，什么都没有改。数据库里的视图“${name}”本身有错。`;
  write = (path) => (path.endsWith('?repair=true') ? refuse(409, { error: why, code: 'ORG_SWITCH_NOT_MENDED' }) : STUCK());
  await press('org-enforce-toggle');
  await press('org-enforce-confirm');
  await press('org-switch-repair');
  await press('org-enforce-confirm');
  assert.ok(at('org-switch-problem').textContent.includes(`“${name}”本身有错。`), at('org-switch-problem').textContent);
  assert.match(at('org-switch-problem').querySelectorAll('span')[0].getAttribute('class')!, /min-w-0 break-words/, 'it breaks instead of running out of the box');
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
