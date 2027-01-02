// PERF2-BR / PERF2-BR2: lazy-loaded dialogs and drawers must move focus in when the content
// actually mounts (not when the trigger is clicked), keep Tab inside, close on Escape, return
// focus to the opener, guard the loading shell (Tab/Shift+Tab, Escape cancel, backdrop click,
// double-click, no role="dialog" + screen-reader status), and handle load failure cleanly.
// Uses miniPage.ts and deterministic signals (React mount useEffect / DOM mutations / rAF) with
// zero sleeps, zero polling, and zero retries.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { after, afterEach, beforeEach, test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import React from 'react';
import { PageElement, PageEvent, User, openMiniPage } from './fixtures/miniPage.ts';

const root = fileURLToPath(new URL('../', import.meta.url));
const kept = new Map<string, string>();
Object.defineProperty(globalThis, 'localStorage', {
  configurable: true,
  writable: true,
  value: {
    getItem: (key: string) => kept.get(key) ?? null,
    setItem: (key: string, value: string) => { kept.set(key, value); },
    removeItem: (key: string) => { kept.delete(key); },
    clear: () => kept.clear(),
  },
});

const { createServer } = await import(pathToFileURL(join(root, 'node_modules/vite/dist/node/index.js')).href);
const vite = await createServer({
  root,
  configFile: false,
  logLevel: 'error',
  esbuild: { jsx: 'automatic' },
  server: { middlewareMode: true, hmr: false, watch: null },
  optimizeDeps: { noDiscovery: true, include: [] },
});
const load = (path: string) => vite.ssrLoadModule(path);

const { window, document } = openMiniPage();

// Deterministic DOM mutation signal: hooks PageNode insertBefore/removeChild and notifies
// waiters on a microtask (after React finishes commitMutationEffects + commitLayoutEffects).
const domWaiters = new Set<() => void>();
let domNotifyQueued = false;
function notifyDomWaiters() {
  if (domNotifyQueued) return;
  domNotifyQueued = true;
  queueMicrotask(() => {
    domNotifyQueued = false;
    for (const check of [...domWaiters]) check();
  });
}
const PageNodeProto = Object.getPrototypeOf(PageElement.prototype) as {
  insertBefore: (child: unknown, before: unknown) => unknown;
  removeChild: (child: unknown) => unknown;
};
const origInsertBefore = PageNodeProto.insertBefore;
const origRemoveChild = PageNodeProto.removeChild;
PageNodeProto.insertBefore = function (child: unknown, before: unknown) {
  const res = origInsertBefore.call(this, child, before);
  notifyDomWaiters();
  return res;
};
PageNodeProto.removeChild = function (child: unknown) {
  const res = origRemoveChild.call(this, child);
  notifyDomWaiters();
  return res;
};
const origSetAttribute = PageElement.prototype.setAttribute;
PageElement.prototype.setAttribute = function (name: string, value: unknown) {
  origSetAttribute.call(this, name, value);
  notifyDomWaiters();
};

function waitForDom<T>(read: () => T | null | undefined | false): Promise<T> {
  const immediate = read();
  if (immediate) return Promise.resolve(immediate);
  return new Promise<T>((resolve) => {
    const check = () => {
      const value = read();
      if (value) {
        domWaiters.delete(check);
        resolve(value);
      }
    };
    domWaiters.add(check);
  });
}

const qAll = (sel: string) => document.documentElement.querySelectorAll(sel);
const qOne = (sel: string) => qAll(sel)[0] ?? null;
const activeId = () => document.activeElement?.getAttribute('id');

const waitForSelector = (sel: string) => waitForDom(() => qOne(sel));
const waitForGone = (sel: string) => waitForDom(() => qOne(sel) === null);

// Deterministic rAF queue: waits until Dialog's cleanup schedules return-focus rAF, then flushes it.
const rafs = new Map<number, () => void>();
const rafWaiters: (() => void)[] = [];
let nextRafId = 1;
Object.assign(globalThis, {
  requestAnimationFrame: (cb: () => void) => {
    const id = nextRafId++;
    rafs.set(id, cb);
    for (const notify of rafWaiters.splice(0)) notify();
    return id;
  },
  cancelAnimationFrame: (id: number) => {
    rafs.delete(id);
  },
});

async function waitAndFlushRaf() {
  if (rafs.size === 0) {
    await new Promise<void>((resolve) => { rafWaiters.push(resolve); });
  }
  for (const [id, cb] of [...rafs.entries()]) {
    rafs.delete(id);
    cb();
  }
}

Object.assign(window, {
  setInterval,
  clearInterval,
  setTimeout,
  clearTimeout,
  navigator: { platform: 'Win32', userAgent: 'Windows' },
  matchMedia: (q: string) => ({
    matches: q.includes('prefers-reduced-motion'),
    media: q,
    addEventListener() {},
    removeEventListener() {},
    addListener() {},
    removeListener() {},
  }),
});
Object.assign(PageElement.prototype, { scrollIntoView() {} });
Object.assign(document.documentElement, {
  dataset: {},
  classList: { toggle() {}, add() {}, remove() {}, contains: () => false },
});
class Observer {
  observe() {}
  unobserve() {}
  disconnect() {}
}
Object.assign(globalThis, { ResizeObserver: Observer, MutationObserver: Observer, IntersectionObserver: Observer });
Object.assign(globalThis, {
  fetch: async (url: string) => {
    if (url.includes('/org')) {
      return new Response(JSON.stringify({ error: 'not found', code: 'NOT_FOUND' }), { status: 404, headers: { 'Content-Type': 'application/json' } });
    }
    const body = url.includes('/ledger')
      ? { entries: [], nextBefore: null }
      : url.includes('/catalog')
        ? { items: [], currency: '金币' }
        : { ok: true, skills: [] };
    return new Response(JSON.stringify(body), { status: 200, headers: { 'Content-Type': 'application/json' } });
  },
});

const { createRoot } = await import('react-dom/client');
const { setKernelSession } = await load('/src/api/session.ts');
setKernelSession('A'.repeat(43));
const { useOfficeStore } = await load('/src/store/useOfficeStore.ts');
const { useWorldStore } = await load('/src/world/store.ts');
const { useOrgStore } = await load('/src/org/store.ts');
const { useLocalFolders } = await load('/src/localFolder/index.ts');
const { useProfilePanel, openMemberProfile, closeMemberProfile } = await load('/src/components/world/memberProfileEntry.ts');
const { deferredDialog } = await load('/src/components/DeferredPanel.tsx');
const { CommandPaletteModal } = await load('/src/components/CommandPaletteModal.tsx');
const { HistoryDrawer } = await load('/src/components/HistoryDrawer.tsx');
const { MemberProfileHost } = await load('/src/components/world/MemberProfilePanel.tsx');
const { LedgerDrawer } = await load('/src/components/world/LedgerDrawer.tsx');
const { AttachmentPreviewModal } = await load('/src/components/AttachmentPreviewModal.tsx');
const { LocalFolderDialog } = await load('/src/components/LocalFolderDialog.tsx');

/**
 * Controllable lazy-load gate:
 * `release(Component)` wraps `Component` and returns a Promise that resolves deterministically
 * inside `useEffect` after React has committed the lazy component and run all `useLayoutEffect`s.
 */
function createGate<P extends object = Record<string, never>>() {
  let resolveLoad!: (value: React.ComponentType<P>) => void;
  let rejectLoad!: (err: Error) => void;
  const promise = new Promise<React.ComponentType<P>>((resolve, reject) => {
    resolveLoad = resolve;
    rejectLoad = reject;
  });
  function release(Component: React.ComponentType<P>): Promise<void> {
    return new Promise<void>((resolveMounted) => {
      const Wrapped: React.FC<P> = (props) => {
        React.useEffect(() => {
          resolveMounted();
        }, []);
        return React.createElement(Component, props);
      };
      resolveLoad(Wrapped);
    });
  }
  function fail(err: Error) {
    rejectLoad(err);
  }
  return { promise, release, fail };
}

let mountNode: PageElement;
let reactRoot: ReturnType<typeof createRoot>;
const user = new User(async () => {});

async function renderAndWait(element: React.ReactElement): Promise<void> {
  let resolveCommitted!: () => void;
  const committed = new Promise<void>((resolve) => { resolveCommitted = resolve; });
  const RootWrapper: React.FC = () => {
    React.useEffect(() => {
      resolveCommitted();
    }, []);
    return element;
  };
  reactRoot.render(React.createElement(RootWrapper));
  await committed;
}

/**
 * Dispatches Tab / Shift+Tab like a real browser: if no listener calls preventDefault(),
 * moves focus to the next/previous focusable element in document order.
 */
function pressTabLikeBrowser(shiftKey = false): PageEvent {
  const at = document.activeElement;
  const ev = new PageEvent('keydown', { key: 'Tab', shiftKey });
  const allowed = at.dispatchEvent(ev);
  if (allowed) {
    const focusables = document.documentElement
      .querySelectorAll('button, input, textarea, select, [tabindex]')
      .filter((el) => el.tabIndex >= 0 && !el.hasAttribute('disabled') && !el.closest('[inert], [aria-hidden="true"]'));
    if (focusables.length > 0) {
      const idx = focusables.indexOf(at);
      const next = idx < 0
        ? focusables[0]
        : focusables[(idx + (shiftKey ? focusables.length - 1 : 1)) % focusables.length];
      next.focus();
    }
  }
  at.dispatchEvent(new PageEvent('keyup', { key: 'Tab', shiftKey }));
  return ev;
}

function assertTabStaysInside(panel: PageElement) {
  for (let i = 0; i < 4; i++) {
    pressTabLikeBrowser(false);
    assert.ok(panel.contains(document.activeElement), `Tab #${i + 1} escaped dialog ${panel.getAttribute('data-testid')}`);
  }
  pressTabLikeBrowser(true);
  assert.ok(panel.contains(document.activeElement), `Shift+Tab escaped dialog ${panel.getAttribute('data-testid')}`);
}

beforeEach(() => {
  rafs.clear();
  rafWaiters.length = 0;
  domWaiters.clear();
  mountNode = document.createElement('div');
  document.body.appendChild(mountNode);
  reactRoot = createRoot(mountNode as unknown as HTMLElement);
  useOfficeStore.setState({
    commandPaletteOpen: false,
    historyDrawerOpen: false,
    previewAttachment: null,
    wsStatus: 'disconnected',
    sessions: [
      {
        id: 'sess-1',
        title: '测试对话',
        workspacePath: '/w',
        supervisorAgentId: 'claude',
        requirePlanApproval: true,
        planStatus: 'IDLE',
        progress: 0,
        createdAt: 1,
        updatedAt: 1,
      },
    ],
    activeSession: {
      id: 'sess-1',
      title: '测试对话',
      workspacePath: '/w',
      supervisorAgentId: 'claude',
      requirePlanApproval: true,
      planStatus: 'IDLE',
      progress: 0,
      createdAt: 1,
      updatedAt: 1,
    },
    agents: [
      {
        id: 'claude',
        name: 'claude',
        displayName: 'Claude Code',
        kind: 'cli',
        installed: true,
        status: 'IDLE',
        isSupervisor: true,
        progress: 0,
      },
    ],
    memories: [],
    threads: [],
    skills: [],
  });
  useWorldStore.setState({
    status: 'ready',
    error: null,
    worldName: '测试公司',
    members: {
      claude: {
        agentId: 'claude',
        displayName: '小克',
        tonePreset: 'calm',
        toneText: '',
        catchphrase: '好',
        characterKey: null,
        equipment: {},
        updatedAt: 1,
      },
    },
    balances: { treasury: 100, members: { claude: 20 } },
    stats: {},
    milestones: [],
    catalog: null,
    catalogStatus: 'ready',
    ledger: {},
  });
  useLocalFolders.setState({ flow: null, projects: {}, away: [] });
  useOrgStore.setState({ org: null });
  useProfilePanel.setState({ agentId: null, tab: 'form', opener: null, fallback: null });
});

afterEach(async () => {
  reactRoot.unmount();
  await waitForDom(() => mountNode.childNodes.length === 0);
  mountNode.remove();
  for (const extra of [...document.body.childNodes]) {
    if (extra !== mountNode) extra.remove();
  }
  rafs.clear();
  rafWaiters.length = 0;
  domWaiters.clear();
});

after(async () => {
  await vite.close();
});

test('Loading shell: Tab and Shift+Tab keep focus on trigger while chunk is pending', async () => {
  const gate = createGate<React.ComponentType>();
  const LazyPalette = deferredDialog('指令面板', () => gate.promise);

  function Harness() {
    const open = useOfficeStore((s: { commandPaletteOpen: boolean }) => s.commandPaletteOpen);
    const setOpen = useOfficeStore((s: { setCommandPaletteOpen: (v: boolean) => void }) => s.setCommandPaletteOpen);
    const [requested, setRequested] = React.useState(false);
    if (open && !requested) setRequested(true);
    return React.createElement(
      'div',
      null,
      React.createElement('button', { type: 'button', id: 'bg-before' }, '前一个'),
      React.createElement('button', { type: 'button', id: 'tab-trigger', onClick: () => setOpen(true) }, '打开指令'),
      React.createElement('button', { type: 'button', id: 'bg-after' }, '后一个'),
      open || requested ? React.createElement(LazyPalette, { open, onCancel: () => setOpen(false) }) : null,
    );
  }

  await renderAndWait(React.createElement(Harness));
  const trigger = document.getElementById('tab-trigger')!;
  trigger.focus();
  await user.mouse(trigger);
  await waitForSelector('[data-testid="deferred-dialog-scrim"]');

  const tabEv = pressTabLikeBrowser(false);
  assert.equal(tabEv.defaultPrevented, true, 'Tab must be prevented while loading scrim is active');
  assert.equal(activeId(), 'tab-trigger', 'Tab must not leave trigger button while loading');

  const shiftTabEv = pressTabLikeBrowser(true);
  assert.equal(shiftTabEv.defaultPrevented, true, 'Shift+Tab must be prevented while loading scrim is active');
  assert.equal(activeId(), 'tab-trigger', 'Shift+Tab must not leave trigger button while loading');
});

test('Loading shell: Escape cancels open and releasing gate later does not show dialog', async () => {
  const gate = createGate<React.ComponentType>();
  const LazyPalette = deferredDialog('指令面板', () => gate.promise);

  function Harness() {
    const open = useOfficeStore((s: { commandPaletteOpen: boolean }) => s.commandPaletteOpen);
    const setOpen = useOfficeStore((s: { setCommandPaletteOpen: (v: boolean) => void }) => s.setCommandPaletteOpen);
    const [requested, setRequested] = React.useState(false);
    if (open && !requested) setRequested(true);
    return React.createElement(
      'div',
      null,
      React.createElement('button', { type: 'button', id: 'cancel-trigger', onClick: () => setOpen(true) }, '打开'),
      open || requested ? React.createElement(LazyPalette, { open, onCancel: () => setOpen(false) }) : null,
    );
  }

  await renderAndWait(React.createElement(Harness));
  const trigger = document.getElementById('cancel-trigger')!;
  trigger.focus();
  await user.mouse(trigger);
  await waitForSelector('[data-testid="deferred-dialog-scrim"]');

  await user.tap('Escape');
  assert.equal(useOfficeStore.getState().commandPaletteOpen, false, 'Escape while loading must cancel pending open');
  await waitForGone('[data-testid="deferred-dialog-scrim"]');

  await gate.release(CommandPaletteModal);
  assert.equal(qOne('[data-testid="global-command-palette"]'), null, 'cancelled lazy dialog must stay closed when chunk resolves');
  assert.equal(activeId(), 'cancel-trigger');
});

test('Loading shell: clicking backdrop blocks background button and keeps opener focus', async () => {
  const gate = createGate<React.ComponentType>();
  const LazyPalette = deferredDialog('指令面板', () => gate.promise);
  let bgClicks = 0;

  function Harness() {
    const open = useOfficeStore((s: { commandPaletteOpen: boolean }) => s.commandPaletteOpen);
    const setOpen = useOfficeStore((s: { setCommandPaletteOpen: (v: boolean) => void }) => s.setCommandPaletteOpen);
    const [requested, setRequested] = React.useState(false);
    if (open && !requested) setRequested(true);
    return React.createElement(
      'div',
      { onClick: () => { bgClicks += 1; } },
      React.createElement('button', {
        type: 'button',
        id: 'bg-action',
        onClick: () => { bgClicks += 1; },
      }, '底层按钮'),
      React.createElement('button', {
        type: 'button',
        id: 'scrim-trigger',
        onClick: (e: React.MouseEvent) => { e.stopPropagation(); setOpen(true); },
      }, '打开指令'),
      open || requested ? React.createElement(LazyPalette, { open, onCancel: () => setOpen(false) }) : null,
    );
  }

  await renderAndWait(React.createElement(Harness));
  const trigger = document.getElementById('scrim-trigger')!;
  trigger.focus();
  await user.mouse(trigger);
  const scrim = await waitForSelector('[data-testid="deferred-dialog-scrim"]');

  const backdrop = scrim.firstChild as PageElement;
  await user.mouse(backdrop);
  assert.equal(bgClicks, 0, 'clicking loading backdrop must not trigger background handler');
  assert.equal(activeId(), 'scrim-trigger', 'clicking loading backdrop must not blur opener');
});

test('Loading shell: clicking trigger twice while loading does not open two shells or two dialogs', async () => {
  const gate = createGate<React.ComponentType>();
  let loadCalls = 0;
  const LazyPalette = deferredDialog('指令面板', () => {
    loadCalls += 1;
    return gate.promise;
  });

  function Harness() {
    const open = useOfficeStore((s: { commandPaletteOpen: boolean }) => s.commandPaletteOpen);
    const setOpen = useOfficeStore((s: { setCommandPaletteOpen: (v: boolean) => void }) => s.setCommandPaletteOpen);
    const [requested, setRequested] = React.useState(false);
    const [clicks, setClicks] = React.useState(0);
    if (open && !requested) setRequested(true);
    return React.createElement(
      'div',
      null,
      React.createElement('button', {
        type: 'button',
        id: 'double-trigger',
        'data-clicks': String(clicks),
        onClick: () => { setClicks((n) => n + 1); setOpen(true); },
      }, '打开指令'),
      open || requested ? React.createElement(LazyPalette, { open, onCancel: () => setOpen(false) }) : null,
    );
  }

  await renderAndWait(React.createElement(Harness));
  const trigger = document.getElementById('double-trigger')!;
  trigger.focus();
  await user.mouse(trigger);
  await waitForSelector('[data-testid="deferred-dialog-scrim"]');

  // Second click / open call while still pending re-renders the parent and must not spawn a second shell or second load.
  await user.mouse(trigger);
  await waitForDom(() => trigger.getAttribute('data-clicks') === '2');
  useOfficeStore.getState().setCommandPaletteOpen(true);
  assert.equal(qAll('[data-testid="deferred-dialog-scrim"]').length, 1, 'must mount only one loading scrim');
  assert.equal(loadCalls, 1, 'must not trigger a second lazy load while pending');

  await gate.release(CommandPaletteModal);
  assert.equal(qAll('[data-testid="global-command-palette"]').length, 1, 'must mount only one dialog after release');
});

test('Loading shell: has no role="dialog" and exposes screen-reader loading status text', async () => {
  const gate = createGate<React.ComponentType>();
  const LazyPalette = deferredDialog('指令面板', () => gate.promise);

  function Harness() {
    const open = useOfficeStore((s: { commandPaletteOpen: boolean }) => s.commandPaletteOpen);
    const setOpen = useOfficeStore((s: { setCommandPaletteOpen: (v: boolean) => void }) => s.setCommandPaletteOpen);
    const [requested, setRequested] = React.useState(false);
    if (open && !requested) setRequested(true);
    return React.createElement(
      'div',
      null,
      React.createElement('button', { type: 'button', id: 'sr-trigger', onClick: () => setOpen(true) }, '打开指令'),
      open || requested ? React.createElement(LazyPalette, { open, onCancel: () => setOpen(false) }) : null,
    );
  }

  await renderAndWait(React.createElement(Harness));
  const trigger = document.getElementById('sr-trigger')!;
  trigger.focus();
  await user.mouse(trigger);
  const scrim = await waitForSelector('[data-testid="deferred-dialog-scrim"]');

  assert.equal(qAll('[role="dialog"]').length, 0, 'loading shell must not render role="dialog"');
  const status = scrim.querySelector('[role="status"]');
  assert.ok(status, 'loading shell must expose role="status" for screen readers');
  assert.equal(status.closest('[aria-hidden="true"]'), null, 'loading status must not be hidden from screen readers');
  assert.match(status.textContent, /正在加载.*指令面板…/, 'loading status must announce 正在加载…');
});

test('Error branch (getDerivedStateFromError): shows alert, traps focus, blocks background clicks, closes/reopens, and retries cleanly', async () => {
  let attempt = 0;
  const gate1 = createGate<React.ComponentType>();
  const gate2 = createGate<React.ComponentType>();
  const gate3 = createGate<React.ComponentType>();
  const LazyPalette = deferredDialog('指令面板', () => {
    attempt += 1;
    if (attempt === 1) return gate1.promise;
    if (attempt === 2) return gate2.promise;
    return gate3.promise;
  });
  let bgClicks = 0;

  function Harness() {
    const open = useOfficeStore((s: { commandPaletteOpen: boolean }) => s.commandPaletteOpen);
    const setOpen = useOfficeStore((s: { setCommandPaletteOpen: (v: boolean) => void }) => s.setCommandPaletteOpen);
    const [requested, setRequested] = React.useState(false);
    if (open && !requested) setRequested(true);
    return React.createElement(
      'div',
      { onClick: () => { bgClicks += 1; } },
      React.createElement('button', { type: 'button', id: 'err-bg' }, '背景'),
      React.createElement('button', {
        type: 'button',
        id: 'err-trigger',
        onClick: (e: React.MouseEvent) => { e.stopPropagation(); setOpen(true); },
      }, '打开指令'),
      open || requested ? React.createElement(LazyPalette, { open, onCancel: () => setOpen(false) }) : null,
    );
  }

  await renderAndWait(React.createElement(Harness));
  const trigger = document.getElementById('err-trigger')!;
  trigger.focus();
  await user.mouse(trigger);
  await waitForSelector('[data-testid="deferred-dialog-scrim"]');

  const origError = console.error;
  console.error = () => {};
  try {
    // First failure -> user closes via Escape -> focus returns to trigger -> clicking trigger again retries (attempt 2).
    gate1.fail(new Error('chunk load failed #1'));
    await waitForSelector('[data-testid="deferred-dialog-error"]');
    await user.tap('Escape');
    await waitForGone('[data-testid="deferred-dialog-error"]');
    assert.equal(useOfficeStore.getState().commandPaletteOpen, false);
    assert.equal(activeId(), 'err-trigger', 'Escape on error overlay must return focus to trigger');

    await user.mouse(trigger);
    await waitForDom(() => qOne('[data-testid="deferred-dialog-scrim"]') || qOne('[data-testid="deferred-dialog-error"]'));
    assert.ok(qOne('[data-testid="deferred-dialog-scrim"]'), 'reopening after closing error overlay must show loading scrim');
    assert.equal(attempt, 2, 'reopening after closing error overlay must retry loading');

    // Second failure -> inspect alert text, focus, Tab trap, backdrop blocking, and explicit Retry button.
    gate2.fail(new Error('chunk load failed #2'));
    const errorLayer = await waitForSelector('[data-testid="deferred-dialog-error"]');
    const alertBox = errorLayer.querySelector('[role="alert"]');
    assert.ok(alertBox, 'error overlay must render role="alert"');
    assert.match(alertBox.textContent, /指令面板暂不可用/);
    assert.equal(document.activeElement.getAttribute('data-testid'), 'deferred-dialog-retry', 'focus must move to retry button on error');

    // Tab stays inside error overlay (retry <-> close) and never escapes to err-bg.
    pressTabLikeBrowser(false);
    assert.equal(document.activeElement.getAttribute('data-testid'), 'deferred-dialog-close');
    pressTabLikeBrowser(false);
    assert.equal(document.activeElement.getAttribute('data-testid'), 'deferred-dialog-retry');

    // Clicking backdrop must not pass through to background or blur retry button.
    const errBackdrop = qOne('[data-testid="deferred-dialog-error-backdrop"]')!;
    await user.mouse(errBackdrop);
    assert.equal(bgClicks, 0, 'error backdrop must block background clicks');
    assert.equal(document.activeElement.getAttribute('data-testid'), 'deferred-dialog-retry');

    // Clicking retry reloads the chunk (attempt 3), shows loading scrim, then mounts dialog and returns focus to original trigger on Esc.
    const retryBtn = qOne('[data-testid="deferred-dialog-retry"]')!;
    await user.mouse(retryBtn);
    await waitForSelector('[data-testid="deferred-dialog-scrim"]');
    assert.equal(attempt, 3, 'retry must invoke loader again');
    assert.equal(activeId(), 'err-trigger', 'opener focus must be restored before retry so Dialog captures it');

    await gate3.release(CommandPaletteModal);
    const panel = qOne('[data-testid="global-command-palette"]')!;
    assert.ok(panel, 'dialog must mount after retry succeeds');
    assert.ok(panel.contains(document.activeElement), 'focus must enter dialog after retry succeeds');

    await user.tap('Escape');
    await waitAndFlushRaf();
    assert.equal(useOfficeStore.getState().commandPaletteOpen, false);
    assert.equal(activeId(), 'err-trigger', 'Esc after retry must return focus to original trigger');
  } finally {
    console.error = origError;
  }
});

test('CommandPaletteModal (lazy): focus enters on mount, Tab stays, Esc returns focus', async () => {
  const gate = createGate<React.ComponentType>();
  const LazyPalette = deferredDialog('指令面板', () => gate.promise);

  function Harness() {
    const open = useOfficeStore((s: { commandPaletteOpen: boolean }) => s.commandPaletteOpen);
    const setOpen = useOfficeStore((s: { setCommandPaletteOpen: (v: boolean) => void }) => s.setCommandPaletteOpen);
    const [requested, setRequested] = React.useState(false);
    if (open && !requested) setRequested(true);
    return React.createElement(
      'div',
      null,
      React.createElement('button', { type: 'button', id: 'palette-trigger', onClick: () => setOpen(true) }, '打开指令'),
      open || requested ? React.createElement(LazyPalette, { open, onCancel: () => setOpen(false) }) : null,
    );
  }

  await renderAndWait(React.createElement(Harness));
  const trigger = document.getElementById('palette-trigger')!;
  trigger.focus();
  await user.mouse(trigger);
  await waitForSelector('[data-testid="deferred-dialog-scrim"]');

  await gate.release(CommandPaletteModal);

  assert.equal(qAll('[data-testid="global-command-palette"]').length, 1);
  const panel = qOne('[data-testid="global-command-palette"]')!;
  assert.ok(panel.contains(document.activeElement), 'focus must move inside command palette when content mounts');
  assert.equal(document.activeElement.getAttribute('data-testid'), 'command-palette-input');

  assertTabStaysInside(panel);
  await user.tap('Escape');
  await waitAndFlushRaf();

  assert.equal(useOfficeStore.getState().commandPaletteOpen, false);
  assert.equal(activeId(), 'palette-trigger', 'focus must return to opener on Escape');
});

test('HistoryDrawer (lazy): focus enters when content mounts, Tab stays, Esc returns focus', async () => {
  const gate = createGate<React.ComponentType>();
  const LazyHistory = deferredDialog('历史记录', () => gate.promise, { backdropClassName: 'bg-ao-scrim' });

  function Harness() {
    const open = useOfficeStore((s: { historyDrawerOpen: boolean }) => s.historyDrawerOpen);
    const setOpen = useOfficeStore((s: { setHistoryDrawerOpen: (v: boolean) => void }) => s.setHistoryDrawerOpen);
    const [requested, setRequested] = React.useState(false);
    if (open && !requested) setRequested(true);
    return React.createElement(
      'div',
      null,
      React.createElement('button', { type: 'button', id: 'history-trigger', onClick: () => setOpen(true) }, '历史'),
      open || requested ? React.createElement(LazyHistory, { open, onCancel: () => setOpen(false) }) : null,
    );
  }

  await renderAndWait(React.createElement(Harness));
  const trigger = document.getElementById('history-trigger')!;
  trigger.focus();
  await user.mouse(trigger);
  await waitForSelector('[data-testid="deferred-dialog-scrim"]');
  assert.equal(qAll('[role="dialog"]').length, 0);

  await gate.release(HistoryDrawer);

  const panel = qOne('[data-testid="history-drawer"]')!;
  assert.ok(panel, 'history drawer must mount');
  assert.ok(panel.contains(document.activeElement), 'focus must move inside history drawer on content mount');

  assertTabStaysInside(panel);
  await user.tap('Escape');
  await waitAndFlushRaf();

  assert.equal(useOfficeStore.getState().historyDrawerOpen, false);
  assert.equal(activeId(), 'history-trigger', 'focus must return to history trigger');
});

test('MemberProfileHost (lazy): focus enters when content mounts, Tab stays, Esc returns focus', async () => {
  const gate = createGate<React.ComponentType>();
  const LazyProfile = deferredDialog('成员资料', () => gate.promise, { layerClassName: 'top-10 z-50', backdropClassName: 'bg-ao-scrim' });

  function Harness() {
    const open = useProfilePanel((s: { agentId: string | null }) => Boolean(s.agentId));
    const [requested, setRequested] = React.useState(false);
    if (open && !requested) setRequested(true);
    return React.createElement(
      'div',
      null,
      React.createElement('button', {
        type: 'button',
        id: 'profile-trigger',
        onClick: (e: React.MouseEvent<HTMLButtonElement>) => openMemberProfile('claude', e.currentTarget),
      }, '改资料'),
      open || requested ? React.createElement(LazyProfile, { open, onCancel: closeMemberProfile }) : null,
    );
  }

  await renderAndWait(React.createElement(Harness));
  const trigger = document.getElementById('profile-trigger')!;
  trigger.focus();
  await user.mouse(trigger);
  await waitForSelector('[data-testid="deferred-dialog-scrim"]');
  assert.equal(qAll('[role="dialog"]').length, 0);

  await gate.release(MemberProfileHost);

  const panel = qOne('[data-testid="member-profile-panel"]')!;
  assert.ok(panel, 'member profile panel must mount');
  assert.ok(panel.contains(document.activeElement), 'focus must move inside member profile panel on content mount');

  assertTabStaysInside(panel);
  await user.tap('Escape');
  await waitAndFlushRaf();

  assert.equal(useProfilePanel.getState().agentId, null);
  assert.equal(activeId(), 'profile-trigger', 'focus must return to profile trigger');
});

test('LedgerDrawer (lazy, portalled): scrim on body blocks clicks, focus enters on mount, Tab stays, Esc returns focus', async () => {
  type LedgerProps = { initialFilter: { kind: 'all' }; returnTo: React.RefObject<HTMLElement | null>; onClose: () => void };
  const gate = createGate<LedgerProps>();
  const LazyLedger = deferredDialog('账本', () => gate.promise, {
    portal: true,
    layerClassName: 'top-10 z-50',
    backdropClassName: 'bg-ao-scrim',
  });

  function Harness() {
    const [open, setOpen] = React.useState(false);
    const triggerRef = React.useRef<HTMLButtonElement | null>(null);
    return React.createElement(
      'div',
      null,
      React.createElement('button', {
        ref: triggerRef,
        type: 'button',
        id: 'ledger-trigger',
        onClick: () => setOpen(true),
      }, '金库'),
      open
        ? React.createElement(LazyLedger, {
            open: true,
            onCancel: () => setOpen(false),
            dialogProps: { initialFilter: { kind: 'all' }, returnTo: triggerRef, onClose: () => setOpen(false) },
          })
        : null,
    );
  }

  await renderAndWait(React.createElement(Harness));
  const trigger = document.getElementById('ledger-trigger')!;
  trigger.focus();
  await user.mouse(trigger);
  const scrim = await waitForSelector('[data-testid="deferred-dialog-scrim"]');
  assert.equal(scrim.parentNode, document.body, 'portalled scrim must attach to document.body');
  assert.equal(qAll('[role="dialog"]').length, 0);

  await gate.release(LedgerDrawer);

  const panel = qOne('[data-testid="ledger-drawer"]')!;
  assert.ok(panel, 'ledger drawer must mount');
  assert.ok(panel.contains(document.activeElement), 'focus must move inside ledger drawer on content mount');
  assert.equal(document.activeElement.getAttribute('data-testid'), 'ledger-filter');

  assertTabStaysInside(panel);
  await user.tap('Escape');
  await waitAndFlushRaf();

  assert.equal(qOne('[data-testid="ledger-drawer"]'), null);
  assert.equal(activeId(), 'ledger-trigger', 'focus must return to wallet chip trigger');
});

test('AttachmentPreviewModal (synchronous): opens immediately on Enter, focus enters, Tab stays, Esc returns focus', async () => {
  const sample = {
    id: 'att-1',
    kind: 'text' as const,
    originalName: 'note.txt',
    size: 16,
    previewText: '第一行\n第二行',
  };

  function Harness() {
    const setPreview = useOfficeStore((s: { setPreviewAttachment: (a: unknown) => void }) => s.setPreviewAttachment);
    return React.createElement(
      'div',
      null,
      React.createElement('button', {
        type: 'button',
        id: 'att-chip',
        onClick: () => setPreview(sample),
      }, 'note.txt'),
      React.createElement(AttachmentPreviewModal),
    );
  }

  await renderAndWait(React.createElement(Harness));
  const chip = document.getElementById('att-chip')!;
  chip.focus();
  await user.tap('Enter');

  const panel = await waitForSelector('[data-testid="attachment-preview"]');
  assert.ok(panel.contains(document.activeElement), 'focus must move inside attachment preview immediately');

  assertTabStaysInside(panel);
  await user.tap('Escape');
  await waitAndFlushRaf();

  assert.equal(useOfficeStore.getState().previewAttachment, null);
  assert.equal(activeId(), 'att-chip', 'focus must return to attachment chip');
});

test('LocalFolderDialog (synchronous): opens immediately, focus enters, Tab stays, Esc returns focus', async () => {
  function Harness() {
    return React.createElement(
      'div',
      null,
      React.createElement('button', {
        type: 'button',
        id: 'folder-trigger',
        onClick: () => {
          useLocalFolders.setState({
            flow: {
              path: 'D:\\demo',
              projectId: null,
              inspecting: false,
              inspection: {
                kind: 'unsupported',
                reason: 'demo',
                gitAvailable: true,
                gitState: 'ready',
                gitVersion: '2.47.0',
                gitReason: null,
                project: null,
                dataDir: 'C:\\data',
                volume: { fileSystem: null, writeBack: 'unknown', freeBytes: null, neededBytes: null, enough: null },
              },
              error: null,
            },
          });
        },
      }, '打开文件夹'),
      React.createElement(LocalFolderDialog),
    );
  }

  await renderAndWait(React.createElement(Harness));
  const trigger = document.getElementById('folder-trigger')!;
  trigger.focus();
  await user.mouse(trigger);

  const panel = await waitForSelector('[data-testid="local-folder-dialog"]');
  assert.ok(panel.contains(document.activeElement), 'focus must move inside local folder dialog');

  assertTabStaysInside(panel);
  await user.tap('Escape');
  await waitAndFlushRaf();

  assert.equal(useLocalFolders.getState().flow, null);
  assert.equal(activeId(), 'folder-trigger', 'focus must return to folder trigger');
});

test('App.tsx and WalletChip.tsx wire every modal dialog with deferredDialog or synchronous import without leftover wrappers', () => {
  const app = readFileSync(new URL('../src/App.tsx', import.meta.url), 'utf8');
  const wallet = readFileSync(new URL('../src/components/world/WalletChip.tsx', import.meta.url), 'utf8');

  for (const name of ['SettingsModal', 'CommandPaletteModal', 'HistoryDrawer', 'MemberProfileHost']) {
    assert.match(app, new RegExp(`const ${name} = deferredDialog\\(`), `${name} must use deferredDialog`);
  }
  assert.match(app, /import \{ AttachmentPreviewModal \} from '\.\/components\/AttachmentPreviewModal';/);
  assert.match(app, /import \{ LocalFolderDialog \} from '\.\/components\/LocalFolderDialog';/);
  assert.doesNotMatch(app, /deferred(?:Panel|Dialog)\([^)]*AttachmentPreviewModal/);
  assert.doesNotMatch(app, /deferred(?:Panel|Dialog)\([^)]*LocalFolderDialog/);
  assert.doesNotMatch(app, /OnDemandAttachmentPreview|OnDemandLocalFolder/);
  assert.match(wallet, /const LedgerDrawer = deferredDialog</);
  assert.doesNotMatch(wallet, /<Suspense fallback=\{null\}>/);
});
