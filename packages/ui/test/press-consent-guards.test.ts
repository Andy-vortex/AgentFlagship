// PRESS1: consent / destructive / import / stop-all buttons across the app must reject misdirected presses,
// double clicks within the cooldown (measured by event.timeStamp), early-press-late-release, missing timeStamp,
// and held Enter/Space auto-repeat, while allowing a deliberate single press after the cooldown.
import assert from 'node:assert/strict';
import { join } from 'node:path';
import { after, afterEach, beforeEach, test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import React from 'react';
import { PageElement, PageEvent, openMiniPage, settle } from './fixtures/miniPage.ts';

const root = fileURLToPath(new URL('../', import.meta.url));
Object.defineProperty(globalThis, 'localStorage', {
  configurable: true,
  writable: true,
  value: { getItem: () => null, setItem() {}, removeItem() {}, clear() {} },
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
after(() => vite.close());

const { window, document } = openMiniPage();
const proto = PageElement.prototype;

let clock = 2000;
const frames: (() => void)[] = [];
performance.now = () => clock;
Object.assign(globalThis, {
  requestAnimationFrame: (run: () => void) => { frames.push(run); return frames.length; },
  cancelAnimationFrame() {},
  ResizeObserver: class { observe() {} unobserve() {} disconnect() {} },
  IntersectionObserver: class { observe() {} unobserve() {} disconnect() {} },
  CSS: { escape: (s: string) => s },
});
Object.assign(window, { innerHeight: 1200, setInterval, clearInterval, setTimeout, clearTimeout });
Object.assign(document.documentElement, { dataset: {}, classList: { toggle() {}, add() {}, remove() {}, contains: () => false } });
Object.assign(globalThis, { getComputedStyle: () => ({ overflowY: 'visible', getPropertyValue: () => '' }) });

function frame(ms = 16) {
  clock += ms;
  for (const run of frames.splice(0)) run();
}

const box = (left: number, top: number, width: number, height: number) => ({
  x: left, y: top, left, top, width, height, right: left + width, bottom: top + height,
});

// Every button has a fixed non-zero box; buttons inside the same card share a spot when testing overlap.
let buttonBoxes = new Map<PageElement, ReturnType<typeof box>>();
const defaultBox = box(40, 120, 120, 28);
proto.getBoundingClientRect = function (this: PageElement) {
  return buttonBoxes.get(this) ?? defaultBox;
};
for (const [name, size] of [['offsetWidth', 'width'], ['offsetHeight', 'height']] as const) {
  Object.defineProperty(proto, name, {
    configurable: true,
    get(this: PageElement) { return (buttonBoxes.get(this) ?? defaultBox)[size]; },
  });
}

let hitTarget: PageElement | null = null;
function elementAt(x: number, y: number): PageElement {
  if (hitTarget && hitTarget.isConnected) return hitTarget;
  const buttons = document.documentElement.querySelectorAll('button');
  for (const b of buttons) {
    if (b.hasAttribute('disabled')) continue;
    const r = buttonBoxes.get(b) ?? defaultBox;
    if (x >= r.left && x <= r.right && y >= r.top && y <= r.bottom) return b;
  }
  return document.body;
}
Object.assign(document, { elementFromPoint: elementAt, hasFocus: () => true, visibilityState: 'visible' });

const focusQuietly = proto.focus;
proto.focus = function (this: PageElement) {
  const was = document.activeElement;
  if (this.hasAttribute('disabled') || was === this) return;
  if (was !== document.body) was.dispatchEvent(new PageEvent('focusout'));
  focusQuietly.call(this);
  this.dispatchEvent(new PageEvent('focusin'));
};
const { setAttribute } = proto;
class DisabledObserver {
  constructor(tell: (changes: object[]) => void) {
    proto.setAttribute = function (this: PageElement, name: string, value: unknown) {
      const oldValue = this.getAttribute(name);
      setAttribute.call(this, name, value);
      if (name === 'disabled') queueMicrotask(() => tell([{ target: this, oldValue }]));
    };
  }
  observe() {}
  disconnect() {}
}
Object.assign(globalThis, { MutationObserver: DisabledObserver });
Object.defineProperty(proto, 'parentElement', {
  configurable: true,
  get(this: PageElement) { return this.parentNode instanceof PageElement ? this.parentNode : null; },
});

const { createRoot } = await import('react-dom/client');
const { SEEN, whyNot } = await vite.ssrLoadModule('/src/components/pressOrigin.ts');
await vite.ssrLoadModule('/src/components/heldKeys.ts');
(await vite.ssrLoadModule('/src/components/disabledFocus.ts')).followDisabledButtons();
const { PROTOCOL_VERSION } = await vite.ssrLoadModule('@agent-office/shared');
const { setKernelSession, kernelVersion } = await vite.ssrLoadModule('/src/api/session.ts');
setKernelSession('A'.repeat(43));
const { useOfficeStore } = await vite.ssrLoadModule('/src/store/useOfficeStore.ts');
const { useWorldStore } = await vite.ssrLoadModule('/src/world/store.ts');
const { apiClient } = await vite.ssrLoadModule('/src/api/client.ts');
const { PluginPanel } = await vite.ssrLoadModule('/src/components/PluginPanel.tsx');
const { CliInstallButton } = await vite.ssrLoadModule('/src/components/CliInstallButton.tsx');
const { RunningWorkLine } = await vite.ssrLoadModule('/src/components/RunningWorkLine.tsx');
const { UndoDeleteToast } = await vite.ssrLoadModule('/src/components/UndoDeleteToast.tsx');
const { HistoryDrawer } = await vite.ssrLoadModule('/src/components/HistoryDrawer.tsx');
const { DispatchLogsTab } = await vite.ssrLoadModule('/src/components/DispatchLogsTab.tsx');
const { LocalRelaysTab } = await vite.ssrLoadModule('/src/components/LocalRelaysTab.tsx');
const { MemberProfilePanel } = await vite.ssrLoadModule('/src/components/world/MemberProfilePanel.tsx');
const { ScheduleConfirm } = await vite.ssrLoadModule('/src/components/schedule/ScheduleConfirm.tsx');
const { HeldTurnCard } = await vite.ssrLoadModule('/src/components/schedule/HeldTurnCard.tsx');
const { GuardLabel } = await vite.ssrLoadModule('/src/components/GuardLabel.tsx');
const { PlanApprovalCard } = await vite.ssrLoadModule('/src/components/PlanCards.tsx');
const { WriteBackResult } = await vite.ssrLoadModule('/src/components/DeliveryBoard.tsx');
const { RoutingPolicyTab } = await vite.ssrLoadModule('/src/components/RoutingPolicyTab.tsx');
const { PresetConfirm } = await vite.ssrLoadModule('/src/components/org/PresetConfirm.tsx');
const { OrgTransfer } = await vite.ssrLoadModule('/src/components/org/OrgTransfer.tsx');
const { OrgSettingsTab } = await vite.ssrLoadModule('/src/components/org/OrgSettingsTab.tsx');
const { PositionEditor } = await vite.ssrLoadModule('/src/components/org/PositionEditor.tsx');
const { WorkspaceCommandsView } = await vite.ssrLoadModule('/src/components/WorkspaceCommandsPanel.tsx');
const { ExternalSourcesView } = await vite.ssrLoadModule('/src/components/ExternalSourcesPanel.tsx');
const { SettingsModal } = await vite.ssrLoadModule('/src/components/SettingsModal.tsx');
const { LocalFolderDialog } = await vite.ssrLoadModule('/src/components/LocalFolderDialog.tsx');
const { WorktreeLeftoverStrikeOutBox } = await vite.ssrLoadModule('/src/components/WorktreeLeftoverStrikeOutBox.tsx');
const { WorktreeLeftoverInspectBox } = await vite.ssrLoadModule('/src/components/WorktreeLeftoverInspectBox.tsx');
const { ConflictDecide } = await vite.ssrLoadModule('/src/components/ConflictDecide.tsx');
const { useLocalFolders } = await vite.ssrLoadModule('/src/localFolder/index.ts');
const { useOrgStore } = await vite.ssrLoadModule('/src/org/store.ts');
const { createHttpOrgAdapter, setOrgAdapter } = await vite.ssrLoadModule('/src/org/api.ts');
const { createFakeOrg } = await vite.ssrLoadModule('/src/org/fakeServer.ts');
const { FIXTURE_ORG_DEMO, FIXTURE_ORG_PRESETS } = await vite.ssrLoadModule('/src/org/fixture.ts');
const { draftOf } = await vite.ssrLoadModule('/src/components/org/orgDraft.ts');

const h = React.createElement;
let unmount = async () => {};
async function mount(node: React.ReactNode) {
  const container = document.createElement('div');
  document.body.appendChild(container);
  const app = createRoot(container as unknown as Element);
  app.render(node);
  await settle();
  unmount = async () => {
    app.unmount();
    await settle();
    document.body.removeChild(container);
    unmount = async () => {};
  };
}

function seen(ms = SEEN) {
  frame();
  frame();
  clock += ms;
  frame();
}

function moveTo(el: PageElement | null, x = 80, y = 134) {
  hitTarget = el;
  const target = el ?? document.body;
  target.dispatchEvent(new PageEvent('pointermove', { pointerType: 'mouse', clientX: x, clientY: y, screenX: x, screenY: y, buttons: 0, timeStamp: clock }));
}

async function clickEl(el: PageElement, opts: { x?: number; y?: number; detail?: number; timeStamp?: number; pointerType?: 'mouse' | 'touch' } = {}) {
  const x = opts.x ?? 80;
  const y = opts.y ?? 134;
  const detail = opts.detail ?? 1;
  const timeStamp = 'timeStamp' in opts ? opts.timeStamp : clock;
  const pointerType = opts.pointerType ?? 'mouse';
  hitTarget = el;
  el.dispatchEvent(new PageEvent('pointerdown', { pointerType, clientX: x, clientY: y, screenX: x, screenY: y, buttons: 1, width: 1, height: 1, timeStamp }));
  el.dispatchEvent(new PageEvent('mousedown', { detail, button: 0, clientX: x, clientY: y, timeStamp }));
  if (pointerType === 'mouse' && el.localName === 'button') el.focus();
  el.dispatchEvent(new PageEvent('pointerup', { pointerType, clientX: x, clientY: y, screenX: x, screenY: y, buttons: 0, width: 1, height: 1, timeStamp }));
  el.dispatchEvent(new PageEvent('click', { detail, button: 0, clientX: x, clientY: y, timeStamp }));
  await settle();
}

async function deliberateClick(el: PageElement, x = 80, y = 134) {
  moveTo(null, 500, 500);
  hitTarget = el;
  seen();
  await settle();
  moveTo(el, x, y);
  await clickEl(el, { x, y, detail: 1, timeStamp: clock });
}

const findButton = (text: string) =>
  document.documentElement.querySelectorAll('button').find((b) => b.textContent.includes(text));

beforeEach(() => {
  clock += 2000;
  buttonBoxes = new Map();
  hitTarget = null;
  moveTo(null, 900, 10);
  moveTo(null, 901, 10);
});
afterEach(async () => {
  await unmount();
  if (document.activeElement !== document.body) document.activeElement.blur();
});

// 1. PluginPanel
test('PluginPanel: double press within cooldown, early-press-late-release, missing timeStamp, held Enter all send 0; deliberate click after cooldown sends 1', async () => {
  const item = {
    id: 'mcp:search', kind: 'mcp' as const, label: 'search_history', source: 'builtin' as const,
    permission: '只读搜索历史会话', enabled: false, revision: 'r1', calls: 0, failures: 0, denied: 0, elapsedMs: 0, outputBytes: 0,
  };
  let changeCalls = 0;
  const origPlugins = apiClient.plugins;
  const origChange = apiClient.changePlugin;
  apiClient.plugins = async () => ({ workspace: '/w', items: [item], receipts: [] });
  apiClient.changePlugin = async () => {
    changeCalls++;
    return { workspace: '/w', items: [{ ...item, enabled: true }], receipts: [] };
  };
  useOfficeStore.setState({ activeSession: { id: 's1', title: 't', workspacePath: '/w', createdAt: 1, updatedAt: 1 } as never });
  try {
    await mount(h(PluginPanel, { sessionId: 's1' }));
    seen();

    // (a) Double press on 启用 where 2nd press lands on 确认授权 within cooldown
    const enableBtn = findButton('启用')!;
    assert.ok(enableBtn, '启用 button exists');
    await clickEl(enableBtn, { x: 80, y: 134, detail: 1, timeStamp: clock });
    const confirmBtn = findButton('确认授权')!;
    assert.ok(confirmBtn, '确认授权 button appeared');
    clock += 100; // within SEEN (500ms)
    await clickEl(confirmBtn, { x: 80, y: 134, detail: 2, timeStamp: clock });
    assert.equal(changeCalls, 0, 'double-click on 启用 landing on 确认授权 within cooldown must send 0');

    // (b) Early press before 确认授权 appeared, release after
    await clickEl(findButton('取消')!, { x: 200, y: 134, detail: 1, timeStamp: clock });
    seen();
    const enableBtn2 = findButton('启用')!;
    // Pointer goes down before confirm appears
    hitTarget = enableBtn2;
    enableBtn2.dispatchEvent(new PageEvent('pointerdown', { pointerType: 'mouse', clientX: 80, clientY: 134, screenX: 80, screenY: 134, buttons: 1, timeStamp: clock }));
    enableBtn2.dispatchEvent(new PageEvent('click', { detail: 1, button: 0, clientX: 80, clientY: 134, timeStamp: clock }));
    await settle();
    const confirmBtn2 = findButton('确认授权')!;
    seen();
    hitTarget = confirmBtn2;
    confirmBtn2.dispatchEvent(new PageEvent('pointerup', { pointerType: 'mouse', clientX: 80, clientY: 134, screenX: 80, screenY: 134, buttons: 0, timeStamp: clock }));
    confirmBtn2.dispatchEvent(new PageEvent('click', { detail: 1, button: 0, clientX: 80, clientY: 134, timeStamp: clock }));
    await settle();
    assert.equal(changeCalls, 0, 'early press before confirm appeared + late release must send 0');

    // (c) Missing / invalid timeStamp (0 / NaN)
    seen();
    moveTo(null, 500, 500);
    moveTo(confirmBtn2, 80, 134);
    await clickEl(confirmBtn2, { x: 80, y: 134, detail: 1, timeStamp: 0 });
    await clickEl(confirmBtn2, { x: 80, y: 134, detail: 1, timeStamp: Number.NaN });
    assert.equal(changeCalls, 0, 'missing/invalid timeStamp must send 0');

    // (d) Held Enter auto-repeat
    seen();
    document.activeElement.dispatchEvent(new PageEvent('keydown', { key: 'Tab', timeStamp: clock }));
    confirmBtn2.focus();
    document.activeElement.dispatchEvent(new PageEvent('keyup', { key: 'Tab', timeStamp: clock }));
    for (let i = 0; i < 4; i++) {
      const heard = confirmBtn2.dispatchEvent(new PageEvent('keydown', { key: 'Enter', repeat: true, timeStamp: clock }));
      if (heard) confirmBtn2.dispatchEvent(new PageEvent('click', { detail: 0, button: 0, timeStamp: clock }));
      await settle();
    }
    assert.equal(changeCalls, 0, 'held Enter repeat must send 0');

    // (e) Deliberate single click after cooldown -> 1 request
    await deliberateClick(confirmBtn2);
    assert.equal(changeCalls, 1, 'deliberate single click after cooldown must send 1');
  } finally {
    apiClient.plugins = origPlugins;
    apiClient.changePlugin = origChange;
  }
});

// 2. CliInstallButton
test('CliInstallButton: rapid press within cooldown sends 0; deliberate click after cooldown sends 1', async () => {
  let installed = 0;
  const item = {
    id: 'codex', name: 'codex', displayName: 'Codex', kind: 'cli' as const, installed: false,
    installMode: 'in-app' as const, installCommand: 'npm i -g @openai/codex', description: 'test',
  };
  await mount(h(CliInstallButton, { item, onInstall: () => { installed++; } }));
  seen();
  const openBtn = document.querySelector('[data-testid="cli-install-codex"]')!;
  await clickEl(openBtn, { x: 80, y: 134, detail: 1, timeStamp: clock });
  const confirmBtn = document.querySelector('[data-testid="cli-install-confirm"]')!;
  assert.ok(confirmBtn, 'cli-install-confirm appeared');
  clock += 80;
  await clickEl(confirmBtn, { x: 80, y: 134, detail: 2, timeStamp: clock });
  assert.equal(installed, 0, 'double-click landing on 确认安装 within cooldown must send 0');

  await deliberateClick(confirmBtn);
  assert.equal(installed, 1, 'deliberate click on 确认安装 after cooldown must send 1');
});

// 3. RunningWorkLine (全部停止 — brake: must act immediately, never held back by consent cooldown)
test('RunningWorkLine: brake fires immediately at 0 frames/0 ms, while progress text changes every frame, and within SEEN of another press; double-click sends 2 (2c17392f)', async () => {
  let stops = 0;
  const setRunning = (title: string) => {
    useOfficeStore.setState({
      wsStatus: 'connected',
      activeSession: { id: 's1', title: 't', workspacePath: '/w', planStatus: 'EXECUTING', createdAt: 1, updatedAt: 1 } as never,
      threads: [{ id: 't1', sessionId: 's1', taskId: 't1', title, agentId: 'claude', agentName: 'Claude', status: 'RUNNING', progress: 10, targetFiles: [], attachments: [], logSnapshot: '', latestLine: '', executionSpec: '', attempt: 1, maxAttempts: 3, createdAt: 1, updatedAt: 1 }] as never,
      agents: [{ id: 'claude', name: 'claude', displayName: 'Claude', kind: 'cli', installed: true, status: 'RUNNING', isSupervisor: true, progress: 10 }] as never,
      deliveries: [],
      stopAll: async () => { stops++; },
    });
  };
  setRunning('work-0');
  await mount(h(RunningWorkLine, { onShowPendingPlan: () => {}, onShowDelivery: () => {} }));
  const stopBtn = findButton('全部停止')!;
  assert.ok(stopBtn, '全部停止 appeared');

  // (a) Just appeared (0 frames, 0 ms) -> single click sends 1 immediately.
  await clickEl(stopBtn, { x: 80, y: 134, detail: 1, timeStamp: clock });
  assert.equal(stops, 1, 'brake must fire immediately at 0 frames / 0 ms');

  // (b) Progress text changing every frame -> single click still sends 1 immediately.
  stops = 0;
  for (let i = 1; i <= 4; i++) {
    setRunning(`work-step-${i}`);
    await settle();
    frame(16);
  }
  await clickEl(findButton('全部停止')!, { x: 80, y: 134, detail: 1, timeStamp: clock });
  assert.equal(stops, 1, 'brake must fire immediately even when progress text changes every frame');

  // (c) Just pressed elsewhere (within SEEN) -> single click still sends 1 immediately.
  stops = 0;
  const otherBtn = findButton('流程图')!;
  assert.ok(otherBtn, '流程图 button exists');
  await clickEl(otherBtn, { x: 200, y: 134, detail: 1, timeStamp: clock });
  clock += 50; // within SEEN
  await clickEl(findButton('全部停止')!, { x: 80, y: 134, detail: 1, timeStamp: clock });
  assert.equal(stops, 1, 'brake must fire immediately within SEEN of pressing another button');

  // (d) Double-click sends 2 (matches 2c17392f unguarded onClick behavior).
  stops = 0;
  const btn = findButton('全部停止')!;
  await clickEl(btn, { x: 80, y: 134, detail: 1, timeStamp: clock });
  clock += 50;
  await clickEl(btn, { x: 80, y: 134, detail: 2, timeStamp: clock });
  assert.equal(stops, 2, 'double-click on 全部停止 sends 2 in 2c17392f');
});

// 4. UndoDeleteToast (interrupted-delete)
test('UndoDeleteToast: rapid press on interrupted-delete within cooldown sends 0; deliberate click after cooldown sends 1', async () => {
  let finished = 0;
  useOfficeStore.setState({
    pendingDeletes: [],
    deletedLeft: [],
    interruptedDeletes: [{ id: 's9', title: '旧对话', discard: false } as never],
    finishInterruptedDeletes: async () => { finished++; },
    keepInterruptedDeletes: () => {},
  });
  await mount(h(UndoDeleteToast));
  const delBtn = document.querySelector('[data-testid="interrupted-delete"]')!;
  assert.ok(delBtn, 'interrupted-delete appeared');
  clock += 50;
  await clickEl(delBtn, { x: 80, y: 134, detail: 1, timeStamp: clock });
  assert.equal(finished, 0, 'click on interrupted-delete within cooldown must send 0');

  await deliberateClick(delBtn);
  assert.equal(finished, 1, 'deliberate click on interrupted-delete after cooldown must send 1');
});

// 5. HistoryDrawer (移除该记忆条目)
test('HistoryDrawer: rapid press on delete memory within cooldown sends 0; deliberate click after cooldown sends 1', async () => {
  let deleted = 0;
  useOfficeStore.setState({
    historyDrawerOpen: true,
    sessions: [],
    activeSession: { id: 's1', title: 't', workspacePath: '/w', createdAt: 1, updatedAt: 1 } as never,
    memories: [{ id: 'm1', workspacePath: '/w', ruleSummary: 'keep tests green', category: 'preference', pinned: false, createdAt: 1, updatedAt: 1 }],
    deleteMemory: async () => { deleted++; },
  });
  await mount(h(HistoryDrawer));
  const delBtn = document.documentElement.querySelectorAll('button').find((b) => (b.getAttribute('aria-label') ?? '').includes('移除该记忆条目'))!;
  assert.ok(delBtn, 'delete memory button exists');
  clock += 50;
  await clickEl(delBtn, { x: 80, y: 134, detail: 1, timeStamp: clock });
  assert.equal(deleted, 0, 'click on 移除该记忆条目 within cooldown must send 0');

  await deliberateClick(delBtn);
  assert.equal(deleted, 1, 'deliberate click on 移除该记忆条目 after cooldown must send 1');
});

test('HistoryDrawer: relative timestamp marked data-seen-count changing every frame does not block delete after SEEN', async () => {
  let deleted = 0;
  const origDateNow = Date.now;
  let wallNow = 1_700_000_000_000;
  Date.now = () => wallNow;
  const updatedAt = wallNow - 60_000;
  try {
    useOfficeStore.setState({
      historyDrawerOpen: true,
      sessions: [],
      activeSession: { id: 's1', title: 't', workspacePath: '/w', createdAt: 1, updatedAt: 1 } as never,
      memories: [{ id: 'm-time', workspacePath: '/w', ruleSummary: 'stable memory rule', category: 'preference', pinned: false, createdAt: 1, updatedAt }],
      deleteMemory: async () => { deleted++; },
    });
    await mount(h(HistoryDrawer));
    const delBtn = document.documentElement.querySelectorAll('button').find((b) => (b.getAttribute('aria-label') ?? '').includes('移除该记忆条目'))!;
    assert.ok(delBtn, 'delete memory button exists');
    moveTo(null, 500, 500);
    hitTarget = delBtn;

    // Advance past SEEN while the relative timestamp text inside data-focus-place changes on every single frame.
    const stepMs = 100;
    const steps = Math.ceil(SEEN / stepMs) + 3;
    let prevText = '';
    for (let i = 1; i <= steps; i++) {
      wallNow += 60_000; // 1m 前 -> 2m 前 -> 3m 前 ...
      // Trigger a re-render of HistoryDrawer (e.g. session progress tick) without changing the memory itself.
      useOfficeStore.setState({
        activeSession: { id: 's1', title: 't', workspacePath: '/w', progress: i, createdAt: 1, updatedAt: 1 } as never,
      });
      await settle();
      const timeEl = document.querySelector('[data-seen-count]');
      assert.ok(timeEl, 'relative timestamp has data-seen-count');
      assert.notEqual(timeEl.textContent, prevText, 'relative timestamp text actually changes every frame');
      prevText = timeEl.textContent;
      frame(stepMs);
    }

    moveTo(delBtn, 80, 134);
    await clickEl(delBtn, { x: 80, y: 134, detail: 1, timeStamp: clock });
    assert.equal(deleted, 1, 'deliberate single click after SEEN succeeds even when data-seen-count timestamp changes every frame');
  } finally {
    Date.now = origDateNow;
  }
});

// 6. DispatchLogsTab (清空记录)
test('DispatchLogsTab: rapid press on 清空记录 within cooldown sends 0; deliberate click after cooldown sends 1', async () => {
  let cleared = 0;
  const origList = apiClient.listDispatchTranscripts;
  const origEff = apiClient.getTokenEfficiency;
  const origClear = apiClient.clearDispatchTranscripts;
  apiClient.listDispatchTranscripts = async () => ({
    logs: [{ id: 'l1', sessionId: 's1', taskTitle: 'T', supervisorName: 'S', workerAgentName: 'W', modelId: 'm', dispatchedPrompt: 'p', isDirectMention: false, prerequisiteSkills: [], timestamp: 1 }],
  } as never);
  apiClient.getTokenEfficiency = async () => null as never;
  apiClient.clearDispatchTranscripts = async () => { cleared++; return { ok: true } as never; };
  try {
    await mount(h(DispatchLogsTab));
    const clearBtn = findButton('清空记录')!;
    assert.ok(clearBtn, '清空记录 button exists');
    clock += 50;
    await clickEl(clearBtn, { x: 80, y: 134, detail: 1, timeStamp: clock });
    assert.equal(cleared, 0, 'click on 清空记录 within cooldown must send 0');

    await deliberateClick(clearBtn);
    assert.equal(cleared, 1, 'deliberate click on 清空记录 after cooldown must send 1');
  } finally {
    apiClient.listDispatchTranscripts = origList;
    apiClient.getTokenEfficiency = origEff;
    apiClient.clearDispatchTranscripts = origClear;
  }
});

// 7. LocalRelaysTab (一键导入为服务商 / 导入为服务商)
test('LocalRelaysTab: rapid press on relay import within cooldown sends 0; deliberate click after cooldown sends 1', async () => {
  let imported = 0;
  useOfficeStore.setState({
    scanningLocalRelays: false,
    refreshLocalRelays: async () => {},
    importLocalRelay: async () => { imported++; return {} as never; },
    localRelaySnapshot: {
      relays: [{
        id: 'magpie', kind: 'magpie', name: 'Magpie', online: true, installed: true,
        summary: 'local', baseUrl: 'http://127.0.0.1:3000/v1', boundClis: [], models: [], channels: [],
      }],
      cliBindings: [],
    } as never,
  });
  await mount(h(LocalRelaysTab));
  const importBtn = document.querySelector('[data-testid="relay-import-btn-magpie"]')!;
  assert.ok(importBtn, 'relay import button exists');
  clock += 50;
  await clickEl(importBtn, { x: 80, y: 134, detail: 1, timeStamp: clock });
  assert.equal(imported, 0, 'click on relay import within cooldown must send 0');

  await deliberateClick(importBtn);
  assert.equal(imported, 1, 'deliberate click on relay import after cooldown must send 1');
});

// 8. MemberProfilePanel (不保存，关掉)
test('MemberProfilePanel: double-click on 关闭 landing on 不保存，关掉 within cooldown sends 0; deliberate click after cooldown sends 1', async () => {
  let closed = 0;
  useWorldStore.setState({
    status: 'ready',
    members: {
      claude: { agentId: 'claude', displayName: '小林', characterKey: null, tonePreset: 'neutral', toneText: '', catchphrase: '', equipment: {}, known: true, revision: 1 },
    } as never,
    catalog: { items: [], sets: [], currencyName: '金币' } as never,
  });
  useOfficeStore.setState({
    agents: [{ id: 'claude', name: 'claude', displayName: 'Claude Code', kind: 'cli', installed: true, status: 'IDLE', isSupervisor: true, progress: 0 }] as never,
  });
  await mount(h(MemberProfilePanel, { agentId: 'claude', onClose: () => { closed++; } }));
  seen();
  // Make the form dirty
  const nameInput = document.querySelector('[id="profile-display-name"]')!;
  nameInput.value = '改名';
  nameInput.dispatchEvent(new PageEvent('input', { timeStamp: clock }));
  await settle();
  const closeBtn = document.querySelector('[data-testid="member-profile-close"]')!;
  await clickEl(closeBtn, { x: 80, y: 134, detail: 1, timeStamp: clock });
  const discardBtn = document.querySelector('[data-testid="member-profile-discard"]')!;
  assert.ok(discardBtn, 'member-profile-discard appeared');
  clock += 80;
  await clickEl(discardBtn, { x: 80, y: 134, detail: 2, timeStamp: clock });
  assert.equal(closed, 0, 'double-click on 关闭 landing on 不保存，关掉 within cooldown must send 0');

  await deliberateClick(discardBtn);
  assert.equal(closed, 1, 'deliberate click on 不保存，关掉 after cooldown must send 1');
});

// 9. ScheduleConfirm (删除 / 停用 / 确认费用)
test('ScheduleConfirm: rapid press within cooldown sends 0; deliberate click after cooldown sends 1', async () => {
  let confirmed = 0;
  const task = { id: 'sch_1', sessionId: 's1', name: '早会', content: 'hi', spec: { kind: 'daily', time: '09:00' }, enabled: true, costAckAt: 1, nextRunAt: 2 } as never;
  await mount(h(ScheduleConfirm, {
    question: 'delete',
    task,
    supervisor: { id: 'claude', name: 'Claude', agent: null } as never,
    onClose: () => {},
    onYes: async () => { confirmed++; },
  }));
  const yesBtn = document.querySelector('[data-testid="schedule-confirm-yes"]')!;
  assert.ok(yesBtn, 'schedule-confirm-yes exists');
  clock += 50;
  await clickEl(yesBtn, { x: 80, y: 134, detail: 1, timeStamp: clock });
  assert.equal(confirmed, 0, 'click on schedule-confirm-yes within cooldown must send 0');

  await deliberateClick(yesBtn);
  assert.equal(confirmed, 1, 'deliberate click on schedule-confirm-yes after cooldown must send 1');
});

// 10. HeldTurnCard (现在开始)
test('HeldTurnCard: rapid press on 现在开始 within cooldown sends 0; deliberate click after cooldown sends 1', async () => {
  let approved = 0;
  const origFetch = globalThis.fetch;
  globalThis.fetch = (async (path: string) => {
    if (String(path) === '/api/health') return new Response(JSON.stringify({ ok: true, protocolVersion: PROTOCOL_VERSION }), { status: 200, headers: { 'Content-Type': 'application/json' } });
    return new Response('{}', { status: 200, headers: { 'Content-Type': 'application/json' } });
  }) as typeof fetch;
  try {
    await kernelVersion.matches();
    useOfficeStore.setState({
      activeSession: { id: 's1', title: 't', workspacePath: '/w', supervisorAgentId: 'codex', createdAt: 1, updatedAt: 1 } as never,
      agents: [{ id: 'codex', name: 'codex', displayName: 'Codex', kind: 'cli', installed: true, status: 'IDLE', isSupervisor: true, progress: 0 }] as never,
      approvePlan: async () => { approved++; return undefined; },
      cancelPlan: async () => {},
    });
    const plan = {
      planId: 'p1', planMarkdown: '', revisionCount: 0, status: 'PENDING' as const, originalGoal: '早安',
      proposedTasks: [], heldTurn: { reason: 'supervisor_not_read_only', trigger: 'scheduled' as const, supervisorId: 'codex', supervisorName: 'Codex' },
    };
    const message = { id: 'm1', sessionId: 's1', senderId: 'codex', senderName: 'Codex', type: 'PLAN_APPROVAL_CARD' as const, content: '', timestamp: 2, planPayload: plan };
    await mount(h(HeldTurnCard, { message, plan }));
    const startBtn = document.querySelector('[data-testid="held-turn-start"]')!;
    assert.ok(startBtn, 'held-turn-start exists');
    clock += 50;
    await clickEl(startBtn, { x: 80, y: 134, detail: 1, timeStamp: clock });
    assert.equal(approved, 0, 'click on held-turn-start within cooldown must send 0');

    await deliberateClick(startBtn);
    assert.equal(approved, 1, 'deliberate click on held-turn-start after cooldown must send 1');
  } finally {
    globalThis.fetch = origFetch;
  }
});

// 11. Visual / a11y non-color cues during cooldown (Task 5)
test('Visual & a11y guard cues: aria-disabled without HTML disabled, dashed border + icon + text while cooling, clears after SEEN without losing focus', async () => {
  const task = { id: 'sch_vis', sessionId: 's1', name: '早会', content: 'hi', spec: { kind: 'daily', time: '09:00' }, enabled: true, costAckAt: 1, nextRunAt: 2 } as never;
  await mount(h(ScheduleConfirm, {
    question: 'disable',
    task,
    supervisor: { id: 'claude', name: 'Claude', agent: null } as never,
    onClose: () => {},
    onYes: async () => {},
  }));
  const yesBtn = document.querySelector('[data-testid="schedule-confirm-yes"]')!;
  // Focus on confirm button before cooldown ends to ensure HTML disabled does not drop focus.
  yesBtn.focus();
  assert.equal(document.activeElement === yesBtn, true, 'button can hold focus during cooldown');
  assert.equal(yesBtn.getAttribute('aria-disabled'), 'true', 'aria-disabled="true" while cooling');
  assert.equal(yesBtn.hasAttribute('disabled'), false, 'must not use HTML disabled for cooldown');
  assert.match(yesBtn.getAttribute('class') ?? '', /border-dashed/, 'non-color dashed border cue while cooling');
  assert.ok(yesBtn.querySelector('svg'), 'non-color clock icon while cooling');
  const coolingLayer = yesBtn.querySelector('[data-guard-cooling]')!;
  const readyLayer = yesBtn.querySelector('[data-guard-ready]')!;
  assert.ok(coolingLayer && readyLayer, 'GuardLabel renders both stacked layers');
  assert.match(coolingLayer.textContent, /请稍候/, 'non-color text cue while cooling');
  assert.doesNotMatch(coolingLayer.getAttribute('class') ?? '', /\binvisible\b/, 'cooling layer visible while cooling');
  assert.equal(coolingLayer.getAttribute('aria-hidden'), null, 'cooling layer exposed to screen reader while cooling');
  assert.match(readyLayer.getAttribute('class') ?? '', /\binvisible\b/, 'ready layer hidden visually while cooling');
  assert.equal(readyLayer.getAttribute('aria-hidden'), 'true', 'ready layer hidden from screen reader while cooling');

  // Give the two dialog buttons non-overlapping boxes so elementFromPoint sees yesBtn uncovered.
  const noBtn = document.querySelector('[data-testid="schedule-confirm-no"]')!;
  buttonBoxes.set(noBtn, box(40, 120, 100, 28));
  buttonBoxes.set(yesBtn, box(160, 120, 120, 28));

  // After 2 frames + (SEEN - 1) ms, still cooling; at exact SEEN boundary, cues clear and focus stays intact.
  frame();
  frame();
  frame(SEEN - 1);
  await settle();
  assert.equal(yesBtn.getAttribute('aria-disabled'), 'true', 'still cooling at SEEN - 1 ms');
  frame(1);
  await settle();
  assert.equal(yesBtn.getAttribute('aria-disabled'), null, 'aria-disabled clears after SEEN');
  assert.doesNotMatch(yesBtn.getAttribute('class') ?? '', /border-dashed/, 'dashed border clears after SEEN');
  assert.match(coolingLayer.getAttribute('class') ?? '', /\binvisible\b/, 'cooling layer hidden visually after SEEN');
  assert.equal(coolingLayer.getAttribute('aria-hidden'), 'true', 'cooling layer hidden from screen reader after SEEN');
  assert.doesNotMatch(readyLayer.getAttribute('class') ?? '', /\binvisible\b/, 'ready layer visible after SEEN');
  assert.equal(readyLayer.getAttribute('aria-hidden'), null, 'ready layer exposed to screen reader after SEEN');
  assert.equal(document.activeElement === yesBtn, true, 'focus preserved across cooldown transition');
});

// 12. GuardLabel structural invariance across cooling and ready states (PRESS1e)
test('GuardLabel: cooling and ready states render identical element tree shape and layout classes, toggling only visibility/aria-hidden', async () => {
  type ShapeNode = { text: string } | { tag: string; layoutClass: string; children: ShapeNode[] };
  const layoutClassOf = (el: PageElement) =>
    (el.getAttribute('class') ?? '')
      .split(/\s+/)
      .filter((tok) => tok && tok !== 'invisible')
      .join(' ');
  const shapeOf = (node: { nodeType: number; nodeValue: string | null; childNodes?: unknown[] }): ShapeNode => {
    if (node.nodeType === 3) return { text: node.nodeValue ?? '' };
    const el = node as unknown as PageElement;
    return {
      tag: el.localName,
      layoutClass: layoutClassOf(el),
      children: el.childNodes.map((c) => shapeOf(c as unknown as { nodeType: number; nodeValue: string | null })),
    };
  };
  const accessibleTextOf = (node: { nodeType: number; nodeValue: string | null; childNodes?: unknown[] }): string => {
    if (node.nodeType === 3) return node.nodeValue ?? '';
    const el = node as unknown as PageElement;
    if (el.getAttribute('aria-hidden') === 'true') return '';
    return el.childNodes.map((c) => accessibleTextOf(c as unknown as { nodeType: number; nodeValue: string | null })).join('');
  };

  await mount(h('div', { 'data-testid': 'guard-label-probe' }, h(GuardLabel, { label: '停用', cooling: true })));
  const coolingRoot = document.querySelector('[data-testid="guard-label-probe"]')!.firstChild as unknown as PageElement;
  const coolingShape = shapeOf(coolingRoot as unknown as { nodeType: number; nodeValue: string | null });
  const coolingA11y = accessibleTextOf(coolingRoot as unknown as { nodeType: number; nodeValue: string | null });
  await unmount();

  await mount(h('div', { 'data-testid': 'guard-label-probe' }, h(GuardLabel, { label: '停用', cooling: false })));
  const readyRoot = document.querySelector('[data-testid="guard-label-probe"]')!.firstChild as unknown as PageElement;
  const readyShape = shapeOf(readyRoot as unknown as { nodeType: number; nodeValue: string | null });
  const readyA11y = accessibleTextOf(readyRoot as unknown as { nodeType: number; nodeValue: string | null });

  assert.deepEqual(readyShape, coolingShape, 'GuardLabel must keep identical element tree, text nodes, order, and layout classes across states');
  assert.equal(coolingA11y, '停用（请稍候）', 'screen reader hears cooling text while cooling');
  assert.equal(readyA11y, '停用', 'screen reader hears only label once ready');
});

// 13. PlanCards (ApproveButton: 确认方案，立即派发)
test('PlanCards: rapid press and early-press-late-release on 确认方案，立即派发 send 0; deliberate click after cooldown sends 1', async () => {
  let approved = 0;
  const origFetch = globalThis.fetch;
  globalThis.fetch = (async (path: string) => {
    const url = String(path);
    if (url === '/api/health') return new Response(JSON.stringify({ ok: true, protocolVersion: PROTOCOL_VERSION }), { status: 200, headers: { 'Content-Type': 'application/json' } });
    if (url.includes('/api/local-folder-project')) return new Response(JSON.stringify({ isLocalFolder: false }), { status: 200, headers: { 'Content-Type': 'application/json' } });
    if (url.includes('/dispatch-advice')) return new Response(JSON.stringify({ advice: null }), { status: 200, headers: { 'Content-Type': 'application/json' } });
    if (url.includes('/team-templates')) return new Response(JSON.stringify({ templates: [] }), { status: 200, headers: { 'Content-Type': 'application/json' } });
    return new Response('{}', { status: 200, headers: { 'Content-Type': 'application/json' } });
  }) as typeof fetch;
  try {
    await kernelVersion.matches();
    useOfficeStore.setState({
      wsStatus: 'connected',
      activeSession: { id: 's-plan', title: 't', workspacePath: '/w-plan', supervisorAgentId: 'codex', createdAt: 1, updatedAt: 1 } as never,
      sessions: [{ id: 's-plan', title: 't', workspacePath: '/w-plan', supervisorAgentId: 'codex', createdAt: 1, updatedAt: 1 }] as never,
      agents: [{ id: 'codex', name: 'codex', displayName: 'Codex', kind: 'cli', installed: true, status: 'IDLE', isSupervisor: true, progress: 0 }] as never,
      approvePlan: async () => { approved++; return undefined; },
      cancelPlan: async () => {},
      revisePlan: async () => true,
    });
    const plan = {
      planId: 'plan-guard-1', planMarkdown: '拆解方案', revisionCount: 0, status: 'PENDING' as const,
      proposedTasks: [{ id: 't1', title: '实现功能', agentId: 'codex', agentName: 'Codex', targetFiles: ['a.ts'], dependsOn: [], executionSpec: '' }],
    };
    const message = { id: 'm-plan-1', sessionId: 's-plan', senderId: 'codex', senderName: 'Codex', type: 'PLAN_APPROVAL_CARD' as const, content: '', timestamp: 2, planPayload: plan };
    await mount(h(PlanApprovalCard, { message, plan }));
    const approveBtn = findButton('确认方案，立即派发')!;
    assert.ok(approveBtn, '确认方案，立即派发 button exists');

    clock += 50;
    await clickEl(approveBtn, { x: 80, y: 134, detail: 1, timeStamp: clock });
    assert.equal(approved, 0, 'click on 确认方案，立即派发 within cooldown must send 0');

    await deliberateClick(approveBtn);
    assert.equal(approved, 1, 'deliberate click on 确认方案，立即派发 after cooldown must send 1');
  } finally {
    globalThis.fetch = origFetch;
  }
});

// 14. DeliveryBoard (WriteBackResult: 确认撤销 & 我看过了，就这样继续)
test('DeliveryBoard: double-click landing on 确认撤销 or 我看过了，就这样继续 within cooldown sends 0; deliberate click sends 1', async () => {
  const sent: object[] = [];
  const origUndo = apiClient.undoWriteBack;
  apiClient.undoWriteBack = async (_s: string, _r: string, payload: object) => { sent.push(payload); return { ok: true }; };
  useOfficeStore.setState({ wsStatus: 'connected', activeSession: { id: 'other' } as never });
  const item = {
    sessionId: 's', runId: 'r', revision: 7,
    writeBack: {
      id: 'wb-1', state: 'written' as const, message: '已写回你的文件夹', undoAvailable: true,
      undo: { id: 'un-2', state: 'writing' as const, message: '这些文件现在不在原处：甲.txt。', mayLeave: true },
    },
  };
  try {
    await mount(h(WriteBackResult, { item: item as never }));
    seen();

    // (a) 确认撤销
    const askUndo = findButton('再撤销一次')!;
    await clickEl(askUndo, { x: 80, y: 134, detail: 1, timeStamp: clock });
    const confirmUndo = findButton('确认撤销')!;
    assert.ok(confirmUndo, '确认撤销 appeared');
    clock += 80;
    await clickEl(confirmUndo, { x: 80, y: 134, detail: 2, timeStamp: clock });
    assert.equal(sent.length, 0, 'double-click landing on 确认撤销 within cooldown must send 0');
    await deliberateClick(confirmUndo);
    assert.equal(sent.length, 1, 'deliberate click on 确认撤销 after cooldown must send 1');

    // (b) 我看过了，就这样继续
    seen();
    const askLeave = findButton('就按现在的样子继续')!;
    await clickEl(askLeave, { x: 80, y: 134, detail: 1, timeStamp: clock });
    const confirmLeave = findButton('我看过了，就这样继续')!;
    assert.ok(confirmLeave, '我看过了，就这样继续 appeared');
    clock += 80;
    await clickEl(confirmLeave, { x: 80, y: 134, detail: 2, timeStamp: clock });
    assert.equal(sent.length, 1, 'double-click landing on 我看过了，就这样继续 within cooldown must send 0');
    await deliberateClick(confirmLeave);
    assert.equal(sent.length, 2, 'deliberate click on 我看过了，就这样继续 after cooldown must send 1');
  } finally {
    apiClient.undoWriteBack = origUndo;
  }
});

// 15. RoutingPolicyTab (清空、恢复默认、自动验证批准 checkbox、CLI 复核 checkbox)
test('RoutingPolicyTab: rapid press on 清空, 恢复默认, and workspace auth checkboxes within cooldown does nothing; deliberate click after cooldown succeeds', async () => {
  const savedPayloads: unknown[] = [];
  useOfficeStore.setState({
    activeSession: { id: 's-r', title: 't', workspacePath: '/w-r', supervisorAgentId: 'claude', createdAt: 1, updatedAt: 1 } as never,
    agents: [{ id: 'claude', name: 'claude', displayName: 'Claude', kind: 'cli', installed: true, status: 'IDLE', isSupervisor: true, progress: 0 }] as never,
    providers: [],
    routingPolicy: {
      ...useOfficeStore.getState().routingPolicy,
      manualFallback: { targetKind: 'cli', agentId: 'claude', modelId: 'claude-sonnet-4' },
      supervisorSystemPrompt: '自定义主控提示词',
      workerDispatchPreface: '自定义派单嘱托',
      approvedVerificationChecksByWorkspace: {},
      cliReviewByWorkspace: {},
    },
    refreshRoutingPolicy: async () => null,
    updateRoutingPolicy: async (patch: unknown) => { savedPayloads.push(patch); return useOfficeStore.getState().routingPolicy; },
  });
  await mount(h(RoutingPolicyTab));

  // (a) 清空备用模型
  const clearBtn = findButton('清空')!;
  assert.ok(clearBtn, '清空 button exists');
  clock += 50;
  await clickEl(clearBtn, { x: 80, y: 134, detail: 1, timeStamp: clock });
  assert.equal(savedPayloads.length, 0, 'click on 清空 within cooldown must send 0');
  await deliberateClick(clearBtn);
  assert.equal(savedPayloads.length, 1, 'deliberate click on 清空 after cooldown must send 1');

  // (b) 恢复默认提示词
  const resetBtn = findButton('恢复默认')!;
  assert.ok(resetBtn, '恢复默认 button exists');
  const promptArea = document.documentElement.querySelectorAll('textarea')[0]!;
  assert.equal(promptArea.value, '自定义主控提示词');
  clock += 50;
  await clickEl(resetBtn, { x: 80, y: 134, detail: 1, timeStamp: clock });
  assert.equal(promptArea.value, '自定义主控提示词', 'click on 恢复默认 within cooldown must not overwrite prompt');
  await deliberateClick(resetBtn);
  assert.notEqual(promptArea.value, '自定义主控提示词', 'deliberate click on 恢复默认 after cooldown restores default');

  // (c) 自动验证批准 checkbox (test) & CLI 复核 checkbox
  const testLabel = document.documentElement.querySelectorAll('label').find((l) => l.textContent.includes('test') && l.querySelector('input[type="checkbox"]'))!;
  const testBox = testLabel.querySelector('input[type="checkbox"]') as PageElement & { checked?: boolean };
  assert.equal(testBox.checked, false);
  clock += 50;
  await clickEl(testLabel, { x: 80, y: 134, detail: 1, timeStamp: clock });
  assert.equal(testBox.checked, false, 'click on verification check test within cooldown must not check');
  await deliberateClick(testLabel);
  assert.equal(testBox.checked, true, 'deliberate click on verification check test after cooldown checks it');

  const cliLabel = document.documentElement.querySelectorAll('label').find((l) => l.textContent.includes('允许 Claude CLI 主控只读复核此工作区'))!;
  const cliBox = cliLabel.querySelector('input[type="checkbox"]') as PageElement & { checked?: boolean };
  assert.equal(cliBox.checked, false);
  clock += 50;
  await clickEl(cliLabel, { x: 80, y: 134, detail: 1, timeStamp: clock });
  assert.equal(cliBox.checked, false, 'click on cliReview within cooldown must not check');
  await deliberateClick(cliLabel);
  assert.equal(cliBox.checked, true, 'deliberate click on cliReview after cooldown checks it');
});

// 16. PresetConfirm (org-preset-yes: 换成它)
test('PresetConfirm: rapid press on 换成它 within cooldown sends 0; deliberate click after cooldown sends 1', async () => {
  let taken = 0;
  const draft = draftOf(FIXTURE_ORG_DEMO);
  const preset = FIXTURE_ORG_PRESETS.presets[0];
  await mount(h(PresetConfirm, {
    draft, base: draft, preset, enforced: false, nameOf: (id: string) => id,
    onTake: () => { taken++; }, onClose: () => {},
  }));
  const yesBtn = document.querySelector('[data-testid="org-preset-yes"]')!;
  assert.ok(yesBtn, 'org-preset-yes exists');
  clock += 50;
  await clickEl(yesBtn, { x: 80, y: 134, detail: 1, timeStamp: clock });
  assert.equal(taken, 0, 'click on org-preset-yes within cooldown must send 0');

  await deliberateClick(yesBtn);
  assert.equal(taken, 1, 'deliberate click on org-preset-yes after cooldown must send 1');
});

// 17. OrgTransfer (org-import-confirm: 确认导入)
test('OrgTransfer: rapid press on 确认导入 within cooldown sends 0; deliberate click after cooldown sends 1', async () => {
  let importCalls = 0;
  const fake = createFakeOrg({ mode: 'demo' });
  const checkRes = {
    revision: FIXTURE_ORG_DEMO.revision,
    changes: [{ subject: 'department', change: 'added', id: 'dept_new', name: '新部门', fields: [] }],
    pay: [],
    diagnostics: [],
    renamedMembers: [],
  };
  useOrgStore.setState({
    writing: null,
    doubt: null,
    check: async () => ({ ok: true as const, value: checkRes }),
    importFile: async () => { importCalls++; return { ok: true as const, org: FIXTURE_ORG_DEMO, reread: false }; },
  });
  setOrgAdapter(createHttpOrgAdapter(fake.fetch, true));
  await mount(h(OrgTransfer, { enforced: false, dirty: false, nameOf: (id: string) => id, onImported: () => {} }));
  const fileInput = document.querySelector('[data-testid="org-import-file"]')!;
  const fakeFile = Object.assign(new Blob(['{"positions":[]}'], { type: 'application/json' }), { name: 'org.json' });
  Object.defineProperty(fileInput, 'files', { configurable: true, value: [fakeFile] });
  fileInput.dispatchEvent(new PageEvent('change', { timeStamp: clock }));
  await settle();

  const confirmBtn = document.querySelector('[data-testid="org-import-confirm"]')!;
  assert.ok(confirmBtn, 'org-import-confirm appeared');
  clock += 50;
  await clickEl(confirmBtn, { x: 80, y: 134, detail: 1, timeStamp: clock });
  assert.equal(importCalls, 0, 'click on org-import-confirm within cooldown must send 0');

  await deliberateClick(confirmBtn);
  assert.equal(importCalls, 1, 'deliberate click on org-import-confirm after cooldown must send 1');
});

// 18. OrgSettingsTab Elsewhere (org-keep-mine & org-take-latest)
test('OrgSettingsTab Elsewhere: rapid press on org-keep-mine or org-take-latest within cooldown does nothing; deliberate click resolves conflict', async () => {
  const fake = createFakeOrg({ mode: 'demo' });
  setOrgAdapter(createHttpOrgAdapter(fake.fetch, true));
  useOrgStore.getState().reset();
  useOfficeStore.setState({ agents: [] });
  await useOrgStore.getState().load();
  await mount(h(OrgSettingsTab));
  // Make draft dirty
  const nameInput = document.querySelector('[data-testid="org-position-name"]')!;
  nameInput.value = '本地新职位名';
  nameInput.dispatchEvent(new PageEvent('input', { timeStamp: clock }));
  await settle();
  // Bump org.revision to trigger Elsewhere conflict banner
  const cur = useOrgStore.getState().org!;
  useOrgStore.setState({ org: { ...cur, revision: cur.revision + 1 } });
  await settle();

  const keepMine = document.querySelector('[data-testid="org-keep-mine"]')!;
  const takeLatest = document.querySelector('[data-testid="org-take-latest"]')!;
  assert.ok(keepMine && takeLatest, 'Elsewhere buttons appeared');
  clock += 50;
  await clickEl(keepMine, { x: 80, y: 134, detail: 1, timeStamp: clock });
  assert.ok(document.querySelector('[data-testid="org-elsewhere"]'), 'click on org-keep-mine within cooldown must not overwrite');
  await clickEl(takeLatest, { x: 80, y: 134, detail: 1, timeStamp: clock });
  assert.ok(document.querySelector('[data-testid="org-elsewhere"]'), 'click on org-take-latest within cooldown must not discard');

  await deliberateClick(keepMine);
  assert.equal(document.querySelector('[data-testid="org-elsewhere"]'), null, 'deliberate click on org-keep-mine resolves conflict');

  // Re-trigger conflict to test deliberate org-take-latest
  const cur2 = useOrgStore.getState().org!;
  useOrgStore.setState({ org: { ...cur2, revision: cur2.revision + 1 } });
  await settle();
  const takeLatest2 = document.querySelector('[data-testid="org-take-latest"]')!;
  assert.ok(takeLatest2, 'org-take-latest reappeared');
  await deliberateClick(takeLatest2);
  assert.equal(document.querySelector('[data-testid="org-elsewhere"]'), null, 'deliberate click on org-take-latest discards draft');
});

// 19. PositionEditor (org-position-remove-yes: 仍然删除)
test('PositionEditor: double-click landing on org-position-remove-yes within cooldown sends 0; deliberate click after cooldown sends 1', async () => {
  let changes = 0;
  const draft = draftOf(FIXTURE_ORG_DEMO);
  const heldPos = draft.positions.find((p: { id: string }) => draft.members.some((m: { positionId: string | null }) => m.positionId === p.id))!;
  assert.ok(heldPos, 'fixture has a held position');
  await mount(h(PositionEditor, {
    draft, position: heldPos, badgeShape: 0, savedPct: null, stored: FIXTURE_ORG_DEMO,
    problems: [], enforced: false, nameOf: (id: string) => id, onChange: () => { changes++; },
  }));
  seen();
  const removeBtn = document.querySelector('[data-testid="org-position-remove"]')!;
  await clickEl(removeBtn, { x: 80, y: 134, detail: 1, timeStamp: clock });
  const yesBtn = document.querySelector('[data-testid="org-position-remove-yes"]')!;
  assert.ok(yesBtn, 'org-position-remove-yes appeared');
  clock += 80;
  await clickEl(yesBtn, { x: 80, y: 134, detail: 2, timeStamp: clock });
  assert.equal(changes, 0, 'double-click landing on org-position-remove-yes within cooldown must send 0');

  await deliberateClick(yesBtn);
  assert.equal(changes, 1, 'deliberate click on org-position-remove-yes after cooldown must send 1');
});

// 20. Step 3: GuardLabel cooling cue on WorkspaceCommandsPanel & ExternalSourcesPanel
test('WorkspaceCommandsPanel & ExternalSourcesPanel: show visible GuardLabel cooling cue while cooling and clear after SEEN', async () => {
  const req = {
    id: 'req-1', workspaceKey: '/w', contentHash: 'h1', source: 'package.json', origin: 'package.json',
    status: 'pending' as const, createdAt: 1, commands: [{ name: 'test', command: 'node a.js' }],
  };
  await mount(h(WorkspaceCommandsView, {
    state: { workspacePath: '/w', requests: [req], loading: false, loadError: null, actionError: null, actionOn: null, busy: null },
    onRefresh: () => {}, onAct: () => {}, onNotMeant: () => {}, onChanged: () => {},
  }));
  const allowBtn = findButton('允许执行')!;
  assert.ok(allowBtn, '允许执行 exists');
  assert.equal(allowBtn.getAttribute('aria-disabled'), 'true', 'WorkspaceCommands allow button aria-disabled while cooling');
  assert.match(allowBtn.getAttribute('class') ?? '', /border-dashed/, 'WorkspaceCommands allow button dashed while cooling');
  const wsCooling = document.querySelector('[data-guard-cooling]')!;
  assert.ok(wsCooling, 'WorkspaceCommands renders GuardLabel cooling cue');
  assert.match(wsCooling.textContent, /请稍候/);
  assert.doesNotMatch(wsCooling.getAttribute('class') ?? '', /\binvisible\b/, 'WorkspaceCommands GuardLabel visible while cooling');
  await unmount();

  const src = { id: 'claude' as const, name: 'Claude Code', granted: false, includesSecrets: true, reads: '读取配置', paths: ['~/.claude.json'] };
  await mount(h(ExternalSourcesView, {
    state: { sources: [src], loading: false, error: null, busy: [], notTaken: null },
    onToggle: () => {}, onRetry: () => {}, onNotMeant: () => {},
  }));
  const extLabel = document.querySelector('[data-testid="external-sources-panel"]')!.querySelector('label')!;
  const extInput = document.querySelector('[data-testid="external-source-claude"]')!;
  assert.equal(extInput.getAttribute('aria-disabled'), 'true', 'ExternalSources checkbox aria-disabled while cooling');
  assert.match(extLabel.getAttribute('class') ?? '', /border-dashed/, 'ExternalSources label dashed while cooling');
  const extCooling = extLabel.querySelector('[data-guard-cooling]')!;
  assert.ok(extCooling, 'ExternalSources renders GuardLabel cooling cue');
  assert.match(extCooling.textContent, /请稍候/);
  assert.doesNotMatch(extCooling.getAttribute('class') ?? '', /\binvisible\b/, 'ExternalSources GuardLabel visible while cooling');
});

// 21. PRESS2-B: SettingsModal ProvidersTab (删除服务商 & 删除虚拟成员)
test('SettingsModal ProvidersTab: rapid press on 删除服务商 or 删除成员 within cooldown sends 0; deliberate click sends 1 and rejection wording never says 同意/允许', async () => {
  let deletedProviders = 0;
  let deletedAgents = 0;
  useOfficeStore.setState({
    settingsModalOpen: true,
    settingsTab: 'providers',
    providers: [{
      id: 'p-1', name: 'DeepSeek', type: 'openai-compatible', baseUrl: 'https://api.deepseek.com/v1',
      models: ['deepseek-chat'], selectedModel: 'deepseek-chat', hasApiKey: true, isVerified: true,
    }] as never,
    customAgents: [{
      id: 'ca-1', name: 'arch', displayName: '架构师', providerId: 'p-1', modelId: 'deepseek-chat',
    }] as never,
    deleteProvider: async () => { deletedProviders++; },
    deleteCustomAgent: async () => { deletedAgents++; },
  });
  await mount(h(SettingsModal));

  const delProvBtn = document.querySelector('[aria-label="删除服务商 DeepSeek"]')!;
  assert.ok(delProvBtn, '删除服务商 DeepSeek button exists');
  clock += 50;
  await clickEl(delProvBtn, { x: 80, y: 134, detail: 1, timeStamp: clock });
  assert.equal(deletedProviders, 0, 'click on 删除服务商 within cooldown must send 0');
  const provAlert = document.documentElement.querySelectorAll('[role="alert"]').find((n) => n.textContent.includes('没有删除'));
  assert.ok(provAlert, 'rejection alert on 删除服务商 must say 没有删除');
  assert.doesNotMatch(provAlert.textContent, /同意|允许/, 'rejection alert on 删除服务商 must not say 同意/允许');

  await deliberateClick(delProvBtn);
  assert.equal(deletedProviders, 1, 'deliberate click on 删除服务商 after cooldown must send 1');

  const delAgentBtn = document.querySelector('[aria-label="删除成员 架构师"]')!;
  assert.ok(delAgentBtn, '删除成员 架构师 button exists');
  clock += 50;
  await clickEl(delAgentBtn, { x: 80, y: 134, detail: 1, timeStamp: clock });
  assert.equal(deletedAgents, 0, 'click on 删除成员 within cooldown must send 0');
  const agentAlert = document.documentElement.querySelectorAll('[role="alert"]').find((n) => n.textContent.includes('没有删除') && n.textContent.includes('架构师'));
  assert.ok(agentAlert, 'rejection alert on 删除成员 must say 没有删除');
  assert.doesNotMatch(agentAlert.textContent, /同意|允许/, 'rejection alert on 删除成员 must not say 同意/允许');

  await deliberateClick(delAgentBtn);
  assert.equal(deletedAgents, 1, 'deliberate click on 删除成员 after cooldown must send 1');
});

// 22. PRESS2-B: SettingsModal SkillLibrary (删除技能 & 导入技能)
test('SettingsModal SkillLibrary: rapid press on 删除技能 or 导入 within cooldown does nothing; deliberate click after cooldown succeeds', async () => {
  let deletedSkills = 0;
  let pickerClicks = 0;
  useOfficeStore.setState({
    settingsModalOpen: true,
    settingsTab: 'skills',
    activeSession: { id: 's-sk', title: 't', workspacePath: '/w', createdAt: 1, updatedAt: 1 } as never,
    skills: [{
      id: 'sk-1', filename: 'arch.md', name: '架构规范', description: 'desc', triggers: ['arch'],
      content: '# 规范', enabled: true, updatedAt: 1,
    }] as never,
    deleteSkill: async () => { deletedSkills++; },
  });
  await mount(h(SettingsModal));
  const libBtn = findButton('编辑规范库')!;
  await clickEl(libBtn, { x: 80, y: 134, detail: 1, timeStamp: clock });

  const fileInput = document.querySelector('input[type="file"]')! as PageElement & { click: () => void };
  assert.ok(fileInput, 'skill file input exists');
  fileInput.click = () => { pickerClicks++; };

  const importBtn = findButton('导入')!;
  assert.ok(importBtn, '导入 button exists');
  clock += 50;
  await clickEl(importBtn, { x: 80, y: 134, detail: 1, timeStamp: clock });
  assert.equal(pickerClicks, 0, 'click on 导入技能 within cooldown must not open file picker');
  await deliberateClick(importBtn);
  assert.equal(pickerClicks, 1, 'deliberate click on 导入技能 after cooldown must open file picker');

  const delSkillBtn = findButton('删除技能')!;
  assert.ok(delSkillBtn, '删除技能 button exists');
  clock += 50;
  await clickEl(delSkillBtn, { x: 80, y: 134, detail: 1, timeStamp: clock });
  assert.equal(deletedSkills, 0, 'click on 删除技能 within cooldown must send 0');
  const skillAlert = document.documentElement.querySelectorAll('[role="alert"]').find((n) => n.textContent.includes('没有删除'));
  assert.ok(skillAlert, 'rejection alert on 删除技能 must say 没有删除');
  assert.doesNotMatch(skillAlert.textContent, /同意|允许/, 'rejection alert on 删除技能 must not say 同意/允许');

  await deliberateClick(delSkillBtn);
  assert.equal(deletedSkills, 1, 'deliberate click on 删除技能 after cooldown must send 1');
});

// 23. PRESS2-B: LocalFolderDialog (开始导入、仍然导入、去掉勾选的重新导入、重新导入、重新读取文件夹)
test('LocalFolderDialog: rapid press on 开始导入, 仍然导入, 去掉勾选的重新导入, 重新导入, 重新读取文件夹 within cooldown sends 0; deliberate click sends 1', async () => {
  let agreed = 0;
  let answered = 0;
  let agains = 0;
  const origAgree = useLocalFolders.getState().agree;
  const origAnswer = useLocalFolders.getState().answer;
  const origAgain = useLocalFolders.getState().again;
  useLocalFolders.setState({
    agree: async () => { agreed++; },
    answer: async () => { answered++; },
    again: async () => { agains++; },
  });
  const baseProject = {
    id: 'lp-1', path: 'D:\\docs', status: 'ASKING' as const, hasCopy: false, problem: null, progress: null,
    ask: { files: 100, bytes: 1024 * 1024, limitFiles: 50, limitBytes: 512 * 1024 }, ignore: [], include: [],
    disabledRules: [], singleFileBytes: 1024, lastSyncAt: 1, createdAt: 1,
  };
  const none = { total: 0, items: [], include: 'no' as const };
  const baseReport = {
    scannedAt: 1, tier: 'ask', totalFiles: 100, totalBytes: 1024 * 1024, truncated: false,
    largestDirs: [{ path: 'photos/', files: 80, bytes: 800 * 1024 }], ignored: 0, ignoredFolders: none,
    leftOut: { sensitive: none, tooLarge: none, cloudOnly: none, unreadable: none, links: none, unsupportedNames: none },
    notes: { nestedRepos: none, readOnly: none, hardLinks: none, longPaths: none, kept: none },
  };
  try {
    // (a) consent -> 开始导入
    useLocalFolders.setState({
      projects: {},
      flow: {
        path: 'D:\\docs', projectId: null, report: null, volume: null, defaultRules: [], busy: false, error: null,
        inspection: {
          kind: 'localFolder', reason: null, gitAvailable: true, gitState: 'ready', gitVersion: '2.47.0', gitReason: null,
          project: null, dataDir: 'C:\\data',
          volume: { fileSystem: 'NTFS', writeBack: 'yes', freeBytes: 1e9, neededBytes: 1e6, enough: true },
        },
      },
    });
    await mount(h(LocalFolderDialog));
    const agreeBtn = document.querySelector('[data-testid="local-folder-agree"]')!;
    assert.ok(agreeBtn, 'local-folder-agree exists');
    clock += 50;
    await clickEl(agreeBtn, { x: 80, y: 134, detail: 1, timeStamp: clock });
    assert.equal(agreed, 0, 'click on local-folder-agree within cooldown must send 0');
    await deliberateClick(agreeBtn);
    assert.equal(agreed, 1, 'deliberate click on local-folder-agree after cooldown must send 1');

    // (b) ask -> 仍然导入 & 去掉勾选的，重新导入
    useLocalFolders.setState({
      projects: { 'lp-1': baseProject },
      flow: { path: baseProject.path, projectId: 'lp-1', inspection: null, report: baseReport as never, volume: null, defaultRules: [], busy: false, error: null },
    });
    await settle();
    const answerBtn = document.querySelector('[data-testid="local-folder-answer"]')!;
    assert.ok(answerBtn, 'local-folder-answer exists');
    clock += 50;
    await clickEl(answerBtn, { x: 80, y: 134, detail: 1, timeStamp: clock });
    assert.equal(answered, 0, 'click on local-folder-answer within cooldown must send 0');
    await deliberateClick(answerBtn);
    assert.equal(answered, 1, 'deliberate click on local-folder-answer after cooldown must send 1');

    // Check a directory -> 去掉勾选的，重新导入
    const dirBox = document.querySelector('[data-testid="local-folder-largest"]')!.querySelector('input[type="checkbox"]')!;
    dirBox.dispatchEvent(new PageEvent('click', { detail: 1, button: 0, timeStamp: clock }));
    await settle();
    const skipBtn = findButton('去掉勾选的，重新导入')!;
    assert.ok(skipBtn, '去掉勾选的，重新导入 button appeared');
    clock += 50;
    await clickEl(skipBtn, { x: 80, y: 134, detail: 1, timeStamp: clock });
    assert.equal(agains, 0, 'click on 去掉勾选的，重新导入 within cooldown must send 0');
    await deliberateClick(skipBtn);
    assert.equal(agains, 1, 'deliberate click on 去掉勾选的，重新导入 after cooldown must send 1');

    // (c) failed -> 重新导入
    useLocalFolders.setState({
      projects: { 'lp-1': { ...baseProject, status: 'FAILED', ask: null } },
      flow: { path: baseProject.path, projectId: 'lp-1', inspection: null, report: null, volume: null, defaultRules: [], busy: false, error: null },
    });
    await settle();
    const againBtn = document.querySelector('[data-testid="local-folder-again"]')!;
    assert.ok(againBtn, 'local-folder-again exists');
    clock += 50;
    await clickEl(againBtn, { x: 80, y: 134, detail: 1, timeStamp: clock });
    assert.equal(agains, 1, 'click on local-folder-again within cooldown must send 0');
    await deliberateClick(againBtn);
    assert.equal(agains, 2, 'deliberate click on local-folder-again after cooldown must send 1');

    // (d) report -> 重新读取文件夹
    useLocalFolders.setState({
      projects: { 'lp-1': { ...baseProject, status: 'READY', hasCopy: true, ask: null } },
      flow: { path: baseProject.path, projectId: 'lp-1', inspection: null, report: { ...baseReport, tier: 'direct' } as never, volume: null, defaultRules: [], busy: false, error: null },
    });
    await settle();
    const refreshBtn = document.querySelector('[data-testid="local-folder-refresh"]')!;
    assert.ok(refreshBtn, 'local-folder-refresh exists');
    clock += 50;
    await clickEl(refreshBtn, { x: 80, y: 134, detail: 1, timeStamp: clock });
    assert.equal(agains, 2, 'click on local-folder-refresh within cooldown must send 0');
    await deliberateClick(refreshBtn);
    assert.equal(agains, 3, 'deliberate click on local-folder-refresh after cooldown must send 1');
  } finally {
    useLocalFolders.setState({ agree: origAgree, answer: origAnswer, again: origAgain, flow: null, projects: {} });
  }
});

// 24. PRESS2-B Step 3: whyNot scene wording (delete/remove/overwrite/import/clear never say 同意/允许)
test('whyNot wording matches action scene: delete/remove/overwrite/import/clear say their own verb and never say 同意 or 允许', async () => {
  const allReasons = [
    'elsewhere', 'came-under', 'not-seen-moving', 'just-changed', 'just-changed-key',
    'focus', 'away', 'away-key', 'unread', 'not-all-seen', 'changed',
  ] as const;
  const cases = [
    { scene: 'delete', not: '没有删除', verb: '删除' },
    { scene: 'remove', not: '没有移除', verb: '移除' },
    { scene: 'overwrite', not: '没有覆盖', verb: '覆盖' },
    { scene: 'import', not: '没有导入', verb: '导入' },
    { scene: 'clear', not: '没有清空', verb: '清空' },
    { scene: 'strike', not: '没有划掉', verb: '划掉' },
  ] as const;
  for (const c of cases) {
    for (const reason of allReasons) {
      const text = whyNot(reason, c.not, '这些内容', `确认${c.verb}`, c.scene);
      assert.doesNotMatch(text, /同意|允许|要执行的/, `${c.scene}/${reason}: ${text}`);
    }
    assert.match(whyNot('unread', c.not, '这些内容', `确认${c.verb}`, c.scene), new RegExp(`要${c.verb}的这些内容`));
    assert.match(whyNot('not-all-seen', c.not, '这些内容', `确认${c.verb}`, c.scene), new RegExp(`不看完也要${c.verb}`));
  }

  // ScheduleConfirm delete mode must say 没有删除, not 没有执行 / 同意 / 允许
  const task = {
    id: 't-del', name: '定时巡检', prompt: 'p', workspacePath: '/w', sessionId: 's1', enabled: true,
    schedule: { kind: 'interval' as const, everyMinutes: 60 },
    nextRunAt: null, lastRunAt: null, lastOutcome: null, createdAt: 1, updatedAt: 1,
  };
  await mount(h(ScheduleConfirm, {
    task, question: 'delete', supervisor: { id: 'claude', name: 'Claude', agent: null },
    onYes: async () => {}, onClose: () => {},
  }));
  const yesBtn = document.querySelector('[data-testid="schedule-confirm-yes"]')!;
  clock += 50;
  await clickEl(yesBtn, { x: 80, y: 134, detail: 1, timeStamp: clock });
  const alert = document.querySelector('[role="alert"]')!;
  assert.ok(alert, 'ScheduleConfirm delete rejection alert shown');
  assert.match(alert.textContent, /没有删除/, 'ScheduleConfirm delete rejection must say 没有删除');
  assert.doesNotMatch(alert.textContent, /同意|允许|没有执行/, 'ScheduleConfirm delete rejection must not say 同意/允许/没有执行');
});

// 25. PRESS2-C: WorktreeLeftoverStrikeOutBox (确认从清单划掉)
test('WorktreeLeftoverStrikeOutBox: shows GuardLabel cooling cue, blocks rapid press within cooldown, deliberate click sends 1, and rejection wording uses strike scene without 同意/允许', async () => {
  let struck = 0;
  const entry = {
    path: 'D:\\data\\worktrees\\s1\\t-strike',
    place: 'D:\\data\\worktrees\\s1\\t-strike',
    nowAt: null,
    session: 's1',
    sessionTitle: '示例对话',
    thread: 't-strike',
    repository: 'D:\\proj\\repo',
    why: '数据库里没有它的对话',
    foundAt: 1700000000000,
    state: 'gone' as const,
    note: null,
    confirmedAt: null,
    touched: false,
    stillRegistered: true,
    stillOver: true,
    underWay: false,
    quarantined: false,
    kind: 'member' as const,
    notRemovableHere: null,
  };
  const origElementFromPoint = document.elementFromPoint;
  try {
    await mount(h(WorktreeLeftoverStrikeOutBox, {
      entry,
      striking: false,
      onConfirm: () => { struck++; },
      onCancel: () => {},
    }));
    const textEl = document.querySelector('[data-agreed-text]')!;
    const confirmBtn = document.querySelector('[data-testid="worktree-leftover-strike-confirm"]')!;
    const cancelBtn = document.querySelector('[data-testid="worktree-leftover-strike-cancel"]')!;
    assert.ok(textEl && confirmBtn && cancelBtn, 'strike-out box elements exist');

    // Non-overlapping boxes for agreed text and buttons
    let overflow = true;
    buttonBoxes.set(textEl, box(20, 20, 520, 80));
    buttonBoxes.set(cancelBtn, box(20, 120, 100, 28));
    buttonBoxes.set(confirmBtn, box(140, 120, 160, 28));
    Object.defineProperty(textEl, 'clientHeight', { configurable: true, get: () => 80 });
    Object.defineProperty(textEl, 'scrollHeight', { configurable: true, get: () => (overflow ? 300 : 80) });
    Object.defineProperty(textEl, 'scrollTop', { configurable: true, get: () => 0 });
    document.elementFromPoint = (x: number, y: number) => {
      for (const el of [confirmBtn, cancelBtn, textEl]) {
        const r = buttonBoxes.get(el)!;
        if (x >= r.left && x <= r.right && y >= r.top && y <= r.bottom) return el;
      }
      return document.body;
    };

    // Cooling cue visible immediately (non-color: aria-disabled + dashed border + GuardLabel icon/text)
    assert.equal(confirmBtn.getAttribute('aria-disabled'), 'true', 'strike confirm aria-disabled while cooling');
    assert.match(confirmBtn.getAttribute('class') ?? '', /border-dashed/, 'strike confirm dashed border while cooling');
    const coolingLayer = confirmBtn.querySelector('[data-guard-cooling]')!;
    assert.ok(coolingLayer, 'strike confirm renders GuardLabel cooling cue');
    assert.match(coolingLayer.textContent, /请稍候/);
    assert.doesNotMatch(coolingLayer.getAttribute('class') ?? '', /\binvisible\b/, 'strike confirm cooling cue visible while cooling');

    // Rapid press within cooldown -> 0 calls, alert has no 同意/允许
    clock += 50;
    await clickEl(confirmBtn, { x: 200, y: 134, detail: 1, timeStamp: clock });
    assert.equal(struck, 0, 'rapid press on strike confirm within cooldown must send 0');
    const alert1 = document.querySelector('[data-testid="worktree-leftover-strike-press-alert"]')!;
    assert.ok(alert1, 'strike confirm rejection alert shown');
    assert.match(alert1.textContent, /没有划掉/);
    assert.doesNotMatch(alert1.textContent, /同意|允许|要执行的/);

    // After SEEN with unread overflow -> asks with strike scene (不看完也要划掉, never 允许)
    await deliberateClick(confirmBtn, 200, 134);
    assert.equal(struck, 0, 'first click with unread overflow must ask and send 0');
    const overflowAlert = document.querySelector('[data-testid="worktree-leftover-strike-press-alert"]')!;
    assert.ok(overflowAlert, 'strike confirm not-all-seen alert shown');
    assert.match(overflowAlert.textContent, /不看完也要划掉/, 'strike confirm not-all-seen must say 不看完也要划掉');
    assert.doesNotMatch(overflowAlert.textContent, /同意|允许|要执行的/, 'strike confirm alert must not say 同意/允许/要执行的');

    // After reading to bottom: double-click burst (detail=2) must be blocked by oneClickPerBurst
    overflow = false;
    textEl.dispatchEvent(new PageEvent('scroll'));
    await settle();
    moveTo(null, 500, 500);
    hitTarget = confirmBtn;
    seen();
    await settle();
    moveTo(confirmBtn, 200, 134);
    await clickEl(confirmBtn, { x: 200, y: 134, detail: 2, timeStamp: clock });
    assert.equal(struck, 0, 'double-click burst (detail=2) on strike confirm must be blocked by oneClickPerBurst');

    // After SEEN cooldown, cooling cue clears before deliberate click -> sends 1
    moveTo(null, 500, 500);
    hitTarget = confirmBtn;
    seen();
    await settle();
    assert.equal(confirmBtn.getAttribute('aria-disabled'), null, 'strike confirm aria-disabled clears after SEEN');
    moveTo(confirmBtn, 200, 134);
    await clickEl(confirmBtn, { x: 200, y: 134, detail: 1, timeStamp: clock });
    assert.equal(struck, 1, 'deliberate click on strike confirm after cooldown must send 1');
  } finally {
    document.elementFromPoint = origElementFromPoint;
  }
});

// 26. PRESS2-C: WorktreeLeftoverInspectBox (删除这个文件夹 & 清掉这条登记)
test('WorktreeLeftoverInspectBox: shows GuardLabel cooling cue, blocks rapid press within cooldown, deliberate click sends 1, and unread/not-all-seen wording uses delete/remove scene without 同意/允许', async () => {
  const removed: Array<{ path: string; seen: string }> = [];
  const baseEntry = {
    path: 'D:\\data\\worktrees\\s1\\t-del',
    place: 'D:\\data\\worktrees\\s1\\t-del',
    nowAt: null,
    session: 's1',
    sessionTitle: '示例对话',
    thread: 't-del',
    repository: 'D:\\proj\\repo',
    why: '数据库里没有它的对话',
    foundAt: 1700000000000,
    state: 'left' as const,
    note: null,
    confirmedAt: null,
    touched: false,
    stillRegistered: false,
    stillOver: true,
    underWay: false,
    quarantined: false,
    kind: 'member' as const,
    notRemovableHere: null,
  };
  const report = {
    lost: ['未提交文件：draft.txt'],
    stays: ['分支会留着'],
    unclear: [],
    seen: 'a'.repeat(64),
    nothing: false,
    files: 1,
    bytes: 512,
  };
  const origElementFromPoint = document.elementFromPoint;
  try {
    // (a) Delete folder mode (state: 'left') with overflow to also exercise not-all-seen wording
    let overflow = true;
    await mount(h(WorktreeLeftoverInspectBox, {
      entry: baseEntry,
      report,
      removing: false,
      onRemove: (e: { path: string }, s: string) => { removed.push({ path: e.path, seen: s }); },
      onCancel: () => {},
    }));
    const textEl = document.querySelector('[data-agreed-text]')!;
    const delBtn = document.querySelector('[data-testid="worktree-leftover-delete"]')!;
    const cancelBtn = document.querySelector('[data-testid="worktree-leftover-cancel-inspect"]')!;
    assert.ok(textEl && delBtn && cancelBtn, 'inspect box elements exist');

    buttonBoxes.set(textEl, box(20, 20, 520, 80));
    buttonBoxes.set(delBtn, box(20, 120, 160, 28));
    buttonBoxes.set(cancelBtn, box(200, 120, 100, 28));
    Object.defineProperty(textEl, 'clientHeight', { configurable: true, get: () => 80 });
    Object.defineProperty(textEl, 'scrollHeight', { configurable: true, get: () => (overflow ? 300 : 80) });
    Object.defineProperty(textEl, 'scrollTop', { configurable: true, get: () => 0 });
    document.elementFromPoint = (x: number, y: number) => {
      for (const el of [delBtn, cancelBtn, textEl]) {
        const r = buttonBoxes.get(el)!;
        if (x >= r.left && x <= r.right && y >= r.top && y <= r.bottom) return el;
      }
      return document.body;
    };

    // Cooling cue visible while cooling
    assert.equal(delBtn.getAttribute('aria-disabled'), 'true', 'delete button aria-disabled while cooling');
    assert.match(delBtn.getAttribute('class') ?? '', /border-dashed/, 'delete button dashed border while cooling');
    const coolingLayer = delBtn.querySelector('[data-guard-cooling]')!;
    assert.ok(coolingLayer, 'delete button renders GuardLabel cooling cue');
    assert.match(coolingLayer.textContent, /请稍候/);
    assert.doesNotMatch(coolingLayer.getAttribute('class') ?? '', /\binvisible\b/, 'delete button cooling cue visible while cooling');

    // Rapid press within cooldown -> 0 calls
    clock += 50;
    await clickEl(delBtn, { x: 80, y: 134, detail: 1, timeStamp: clock });
    assert.equal(removed.length, 0, 'rapid press on delete within cooldown must send 0');

    // After SEEN with unread overflow -> asks with delete scene (不看完也要删除, never 允许)
    await deliberateClick(delBtn, 80, 134);
    assert.equal(removed.length, 0, 'first click with unread overflow must ask and send 0');
    const overflowAlert = document.querySelector('[data-testid="worktree-leftover-press-alert"]')!;
    assert.ok(overflowAlert, 'not-all-seen alert shown');
    assert.match(overflowAlert.textContent, /不看完也要删除/, 'delete box not-all-seen must say 不看完也要删除');
    assert.doesNotMatch(overflowAlert.textContent, /同意|允许|要执行的/, 'delete box alert must not say 同意/允许/要执行的');

    // After reading to bottom + deliberate click -> sends 1
    overflow = false;
    textEl.dispatchEvent(new PageEvent('scroll'));
    await settle();
    await deliberateClick(delBtn, 80, 134);
    assert.equal(removed.length, 1, 'deliberate click on delete after reading must send 1');
    await unmount();

    // (b) Clear registration mode (state: 'gone') with overflow -> asks with remove scene (不看完也要移除, never 允许)
    overflow = true;
    await mount(h(WorktreeLeftoverInspectBox, {
      entry: { ...baseEntry, state: 'gone' as const, stillRegistered: true },
      report,
      removing: false,
      onRemove: (e: { path: string }, s: string) => { removed.push({ path: e.path, seen: s }); },
      onCancel: () => {},
    }));
    const regTextEl = document.querySelector('[data-agreed-text]')!;
    const regDelBtn = document.querySelector('[data-testid="worktree-leftover-delete"]')!;
    const regCancelBtn = document.querySelector('[data-testid="worktree-leftover-cancel-inspect"]')!;
    buttonBoxes.set(regTextEl, box(20, 20, 520, 80));
    buttonBoxes.set(regDelBtn, box(20, 120, 160, 28));
    buttonBoxes.set(regCancelBtn, box(200, 120, 100, 28));
    Object.defineProperty(regTextEl, 'clientHeight', { configurable: true, get: () => 80 });
    Object.defineProperty(regTextEl, 'scrollHeight', { configurable: true, get: () => (overflow ? 300 : 80) });
    Object.defineProperty(regTextEl, 'scrollTop', { configurable: true, get: () => 0 });
    document.elementFromPoint = (x: number, y: number) => {
      for (const el of [regDelBtn, regCancelBtn, regTextEl]) {
        const r = buttonBoxes.get(el)!;
        if (x >= r.left && x <= r.right && y >= r.top && y <= r.bottom) return el;
      }
      return document.body;
    };

    await deliberateClick(regDelBtn, 80, 134);
    assert.equal(removed.length, 1, 'first click on clear registration with unread overflow must send 0');
    const regAlert = document.querySelector('[data-testid="worktree-leftover-press-alert"]')!;
    assert.ok(regAlert, 'registration not-all-seen alert shown');
    assert.match(regAlert.textContent, /不看完也要移除/, 'registration box not-all-seen must say 不看完也要移除');
    assert.doesNotMatch(regAlert.textContent, /同意|允许|要执行的/, 'registration box alert must not say 同意/允许/要执行的');

    overflow = false;
    regTextEl.dispatchEvent(new PageEvent('scroll'));
    await settle();
    await deliberateClick(regDelBtn, 80, 134);
    assert.equal(removed.length, 2, 'deliberate click on clear registration after reading must send 1');
  } finally {
    document.elementFromPoint = origElementFromPoint;
  }
});

// 27. ConflictDecide (确认按以上选择处理冲突)
test('ConflictDecide: shows GuardLabel cooling cue once all decided, blocks rapid press within cooldown, uses overwrite scene wording without 同意/允许, and deliberate click sends 1', async () => {
  let confirmed = 0;
  let closed = 0;
  const origConfirmRecovery = useOfficeStore.getState().confirmRecovery;
  useOfficeStore.setState({
    confirmRecovery: async () => {
      confirmed++;
      return { ok: true };
    },
  });
  const preview = {
    sessionId: 's-cd',
    workspace: '/tmp/cd',
    runId: 'run-cd-1',
    goal: '冲突防误按',
    phase: 'REVIEWED' as const,
    revision: 1,
    expectedSha: 'a'.repeat(40),
    reason: '写回冲突',
    tasks: [],
    actions: ['overwrite' as const, 'end' as const],
    targetKind: 'localFolder' as const,
    writeBack: {
      id: 'wb-cd-1',
      state: 'conflict' as const,
      at: 1,
      message: '有冲突',
      conflicts: [{ path: 'A.txt', text: '你也改了它', canUseMember: true }],
      canOverwrite: true,
    },
  };
  const origElementFromPoint = document.elementFromPoint;
  try {
    await mount(h(ConflictDecide, { preview, disabled: false, onClose: () => { closed++; } }));
    const submitBtn = document.querySelector('[data-testid="conflict-confirm-submit"]')!;
    const summaryEl = document.querySelector('[data-testid="conflict-confirm-summary"]')!;
    const keepAllBtn = document.querySelector('[data-testid="conflict-keep-all-mine"]')!;
    assert.ok(submitBtn && summaryEl && keepAllBtn, 'ConflictDecide controls exist');

    // Before deciding: confirm button is HTML disabled and cooling cue is not shown.
    assert.equal(submitBtn.hasAttribute('disabled'), true, 'confirm button disabled before all decided');
    const coolingLayer = submitBtn.querySelector('[data-guard-cooling]')!;
    const readyLayer = submitBtn.querySelector('[data-guard-ready]')!;
    assert.ok(coolingLayer && readyLayer, 'ConflictDecide renders GuardLabel');
    assert.match(coolingLayer.getAttribute('class') ?? '', /\binvisible\b/, 'cooling cue hidden while disabled');

    // Decide all rows via 全部留我的 -> confirm button becomes enabled and enters cooling.
    await clickEl(keepAllBtn, { x: 80, y: 134, detail: 1, timeStamp: clock });
    assert.equal(submitBtn.hasAttribute('disabled'), false, 'confirm button enabled once all decided');
    assert.equal(submitBtn.getAttribute('aria-disabled'), 'true', 'confirm button aria-disabled while cooling');
    assert.match(submitBtn.getAttribute('class') ?? '', /border-dashed/, 'confirm button dashed border while cooling');
    assert.match(coolingLayer.textContent, /请稍候/, 'cooling cue has non-color text');
    assert.doesNotMatch(coolingLayer.getAttribute('class') ?? '', /\binvisible\b/, 'cooling cue visible while cooling');

    // Rapid click within cooldown sends 0.
    clock += 50;
    await clickEl(submitBtn, { x: 80, y: 134, detail: 1, timeStamp: clock });
    assert.equal(confirmed, 0, 'rapid click within cooldown must send 0');
    const rapidAlert = document.querySelector('[data-testid="conflict-not-meant"]')!;
    assert.ok(rapidAlert, 'rejection alert shown on rapid click');
    assert.match(rapidAlert.textContent, /没有写回/);
    assert.doesNotMatch(rapidAlert.textContent, /同意|允许|要执行的/);

    // Unread summary triggers overwrite scene wording (要覆盖的处理摘要, never 要执行的/允许).
    let summaryVisible = false;
    buttonBoxes.set(summaryEl, box(20, 20, 400, 60));
    buttonBoxes.set(submitBtn, box(20, 120, 180, 28));
    document.elementFromPoint = (x: number, y: number) => {
      const sb = buttonBoxes.get(submitBtn)!;
      if (x >= sb.left && x <= sb.right && y >= sb.top && y <= sb.bottom) return submitBtn;
      if (summaryVisible) {
        const tb = buttonBoxes.get(summaryEl)!;
        if (x >= tb.left && x <= tb.right && y >= tb.top && y <= tb.bottom) return summaryEl;
      }
      return document.body;
    };
    await deliberateClick(submitBtn, 80, 134);
    assert.equal(confirmed, 0, 'click while summary is unread must send 0');
    const unreadAlert = document.querySelector('[data-testid="conflict-not-meant"]')!;
    assert.ok(unreadAlert, 'unread alert shown');
    assert.match(unreadAlert.textContent, /没有写回：先看一眼要覆盖的处理摘要/, 'unread alert uses overwrite scene');
    assert.doesNotMatch(unreadAlert.textContent, /同意|允许|要执行的/, 'unread alert must not say 同意/允许/要执行的');

    // Summary visible + wait past SEEN -> cooling cue clears and deliberate click sends 1.
    summaryVisible = true;
    moveTo(null, 500, 500);
    hitTarget = null;
    seen();
    await settle();
    assert.equal(submitBtn.getAttribute('aria-disabled'), null, 'aria-disabled clears after SEEN');
    assert.doesNotMatch(submitBtn.getAttribute('class') ?? '', /border-dashed/, 'dashed border clears after SEEN');
    assert.match(coolingLayer.getAttribute('class') ?? '', /\binvisible\b/, 'cooling layer hidden after SEEN');
    assert.doesNotMatch(readyLayer.getAttribute('class') ?? '', /\binvisible\b/, 'ready layer visible after SEEN');
    moveTo(submitBtn, 80, 134);
    await clickEl(submitBtn, { x: 80, y: 134, detail: 1, timeStamp: clock });
    assert.equal(confirmed, 1, 'deliberate click after SEEN sends 1');
    assert.equal(closed, 1, 'panel closes on ok outcome');
  } finally {
    document.elementFromPoint = origElementFromPoint;
    useOfficeStore.setState({ confirmRecovery: origConfirmRecovery });
  }
});

// 28. ConflictDecide initial focus guard (L9CUIR-4 / M10)
test('ConflictDecide: initial focus lands on the named section container (tabIndex=-1), never on confirm or useMember buttons', async () => {
  const preview = {
    sessionId: 's-cd-focus',
    workspace: '/tmp/cd-focus',
    runId: 'run-cd-focus',
    goal: '初始焦点守卫',
    phase: 'REVIEWED' as const,
    revision: 1,
    expectedSha: 'a'.repeat(40),
    reason: '写回冲突',
    tasks: [],
    actions: ['overwrite' as const, 'end' as const],
    targetKind: 'localFolder' as const,
    writeBack: {
      id: 'wb-cd-focus',
      state: 'conflict' as const,
      at: 1,
      message: '有冲突',
      conflicts: [{ path: 'A.txt', text: '你也改了它', canUseMember: true }],
      canOverwrite: true,
    },
  };
  await mount(h(ConflictDecide, { preview, disabled: false, onClose: () => {} }));
  const section = document.querySelector('[data-testid="conflict-decide"]')!;
  const submitBtn = document.querySelector('[data-testid="conflict-confirm-submit"]')!;
  const useMemberBtn = document.querySelector('[data-testid="conflict-use-member-btn"]')!;
  assert.ok(section && submitBtn && useMemberBtn);
  assert.equal(section.getAttribute('tabindex'), '-1', 'conflict-decide section must have tabIndex=-1');
  const activeTid = document.activeElement?.getAttribute('data-testid') ?? null;
  assert.equal(activeTid, 'conflict-decide', 'initial focus must land on the conflict-decide section container');
  assert.notEqual(activeTid, 'conflict-confirm-submit', 'initial focus must never land on confirm button');
  assert.notEqual(activeTid, 'conflict-use-member-btn', 'initial focus must never land on useMember button');
});
