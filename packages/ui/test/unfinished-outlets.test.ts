// A task whose member stopped at an account limit (status: DONE + receipt.unfinished) has its own ShownStatus
// ('UNFINISHED') in utils/shownStatus.ts. Every outlet takes its words and shape from that one source:
// never "完成 / 做完了 / 已落地 / 已回传 / 100%", and always a distinct hourglass shape alongside "可能没做完".
import assert from 'node:assert/strict';
import { readFileSync, readdirSync } from 'node:fs';
import { join } from 'node:path';
import { after, afterEach, test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import React from 'react';
import type { AgentInfo, ThreadNode } from '@agent-office/shared';
import { User, openMiniPage, settle, type PageElement } from './fixtures/miniPage.ts';
import { shownStatus, stateOf } from '../src/utils/shownStatus.ts';
import { threadNow } from '../src/utils/memberState.ts';
import { threadEvent } from '../src/utils/teamVoice.ts';

const FORBIDDEN = /完成|做完了|已落地|已回传/;
const WHY = '用量达到上限';

const root = fileURLToPath(new URL('../', import.meta.url));
const src = fileURLToPath(new URL('../src/', import.meta.url));
Object.defineProperty(globalThis, 'localStorage', { configurable: true, writable: true, value: { getItem: () => null, setItem() {}, removeItem() {}, clear() {} } });
const { createServer } = await import(pathToFileURL(join(root, 'node_modules/vite/dist/node/index.js')).href);
const vite = await createServer({
  root, configFile: false, logLevel: 'error', esbuild: { jsx: 'automatic' },
  server: { middlewareMode: true, hmr: false, watch: null }, optimizeDeps: { noDiscovery: true, include: [] }, ssr: { noExternal: [/^@xterm\//] },
  plugins: [{
    name: 'no-terminal', enforce: 'pre',
    resolveId: (id: string) => (id.startsWith('@xterm/') ? '\0no-terminal' : undefined),
    load: (id: string) => (id === '\0no-terminal' ? 'const none = () => new Proxy(() => none(), { get: (_, key) => (key === Symbol.toPrimitive ? () => 0 : none()) }); export class Terminal { constructor() { return none(); } } export class FitAddon { constructor() { return none(); } }' : undefined),
  }],
});
const load = (path: string) => vite.ssrLoadModule(path);
const { useOfficeStore } = await load('/src/store/useOfficeStore.ts');
const { window, document } = openMiniPage();
Object.assign(window, { setInterval, clearInterval, setTimeout, clearTimeout });
Object.assign(document.documentElement, { dataset: {}, classList: { toggle() {}, add() {}, remove() {}, contains: () => false } });
class Observer { observe() {} unobserve() {} disconnect() {} }
Object.assign(globalThis, { ResizeObserver: Observer, MutationObserver: Observer, IntersectionObserver: Observer });
Object.defineProperty(globalThis, 'navigator', { configurable: true, value: { userAgent: 'node', platform: 'node', language: 'zh-CN' } });
Object.assign(globalThis, { fetch: async () => new Response('{}', { status: 200, headers: { 'Content-Type': 'application/json' } }) });
const { createRoot } = await import('react-dom/client');
await load('/src/components/heldKeys.ts');
const { Flow2DView } = await load('/src/components/Flow2DView.tsx');
const { DispatchEvent, RunSummary } = await load('/src/components/ChatTimeline.tsx');
const { OfficeDirectoryView } = await load('/src/components/OfficeDirectoryView.tsx');
const { CommandPaletteModal } = await load('/src/components/CommandPaletteModal.tsx');
const { InspectorPane } = await load('/src/components/InspectorPane.tsx');
const { deskSignals } = await load('/src/utils/deskSignals.ts');

const container = document.createElement('div');
document.body.appendChild(container);
const app = createRoot(container as unknown as Element);
const user = new User(async () => { for (let n = 0; n < 8; n++) await new Promise((done) => setImmediate(done)); });
const h = React.createElement;
const find = (id: string) => document.querySelector(`[data-testid="${id}"]`);
const text = (el: PageElement | null | undefined) => el?.textContent.trim() ?? '';
let opened = 0;
const show = async (what: React.FC<any>, props: object = {}) => { app.render(h(what, { key: opened++, ...props })); await settle(); };
after(async () => { app.unmount(); await settle(); await vite.close(); });
afterEach(async () => {
  app.render(null);
  await settle();
  useOfficeStore.setState({ threads: [], agents: [], sessions: [], deliveries: [], messages: [], commandPaletteOpen: false });
});

const agents = [
  { id: 'claude', name: 'claude', displayName: 'Claude Code', kind: 'cli', installed: true, status: 'IDLE', isSupervisor: true },
  { id: 'codex', name: 'codex', displayName: 'Codex CLI', kind: 'cli', installed: true, status: 'IDLE', isSupervisor: false },
] as AgentInfo[];

const unfinishedThread = (more: Partial<ThreadNode> = {}): ThreadNode => ({
  id: 't-cut', sessionId: 's', runId: 'r', taskId: 't-cut', title: '写入 a.txt', agentId: 'codex', agentName: 'codex',
  status: 'DONE', progress: 100, executionSpec: '', targetFiles: [], attachments: [], latestLine: '', logSnapshot: '',
  attempt: 1, maxAttempts: 3, createdAt: 10, updatedAt: 20, worktreePath: '/w',
  receipt: { status: 'PASSED', summary: '', durationMs: 1200, filesChanged: 1, additions: 3, deletions: 0, files: [], unfinished: WHY },
  ...more,
}) as unknown as ThreadNode;

function seed(threads: ThreadNode[], more: object = {}) {
  const session = { id: 's', title: '对话', workspacePath: '/w', supervisorAgentId: 'claude', requirePlanApproval: true, createdAt: 1, updatedAt: 1, status: 'IDLE', planStatus: 'IDLE' };
  useOfficeStore.setState({
    activeSession: session, sessions: [session], agents, threads, deliveries: [], messages: [], skills: [],
    wsStatus: 'connected', selectedRunId: 'latest', selectedThreadId: threads[0]?.id ?? null,
    inspectorTab: 'terminal', inspectorOpen: true, commandPaletteOpen: false,
    recoveriesKnown: true, recoveryError: null, ...more,
  });
}

test('(a) stateOf for a DONE + receipt.unfinished task never uses finished words in any column', () => {
  const t = unfinishedThread();
  assert.equal(shownStatus(t), 'UNFINISHED');
  const state = stateOf(t);
  assert.equal(state.kind, 'UNFINISHED');
  assert.equal(state.atWork, false);
  assert.equal(state.shape, null);
  for (const col of ['list', 'chat', 'node', 'edge', 'desk', 'card', 'output'] as const) {
    const val = state[col];
    if (val === null) continue;
    assert.doesNotMatch(val, FORBIDDEN, `stateOf.${col}: ${val}`);
    assert.match(val, /可能没做完/, `stateOf.${col}: ${val}`);
  }
  assert.equal(threadEvent(t).state, '可能没做完');
});

test('(b) every outlet (AgentTaskNode, RunSummary, DispatchEvent, OfficeDirectoryView, CommandPaletteModal, InspectorPane) says 可能没做完, never 100% or finished words, with a waiting hourglass sign', async () => {
  const t = unfinishedThread();
  const batch = { runId: 'r', startedAt: 10, threads: [t] };
  seed([t], { commandPaletteOpen: true });

  // 1. AgentTaskNode (via Flow2DView)
  await show(Flow2DView);
  const node = find('agent-task-node-t-cut');
  const nodeStatus = find('node-status-t-cut');
  assert.ok(node && nodeStatus, 'AgentTaskNode rendered');
  assert.doesNotMatch(text(node), FORBIDDEN);
  assert.ok(!text(node).includes('100%'), `AgentTaskNode must not show 100%: ${text(node)}`);
  assert.match(text(nodeStatus), /可能没做完/);
  assert.equal(nodeStatus.querySelector('[data-node-mark]')?.getAttribute('data-node-mark'), 'waiting');
  assert.ok(nodeStatus.querySelector('[data-node-mark]')?.querySelector('svg'), 'AgentTaskNode draws hourglass SVG, not a plain dot');

  // 2. RunSummary task row
  await show(RunSummary, { batch, leaderId: 'claude', leaderName: 'Claude Code' });
  const summaryRow = document.querySelector('li');
  assert.ok(summaryRow, 'RunSummary row rendered');
  assert.doesNotMatch(text(summaryRow), FORBIDDEN);
  assert.ok(!text(summaryRow).includes('100%'));
  assert.match(text(summaryRow), /可能没做完/);
  assert.equal(summaryRow.querySelector('[data-node-mark]')?.getAttribute('data-node-mark'), 'waiting');
  assert.ok(summaryRow.querySelector('[data-node-mark]')?.querySelector('svg'));

  // 3. DispatchEvent task row
  await show(DispatchEvent, { batch, leaderName: 'Claude Code' });
  const dispatchRow = document.querySelector('li');
  assert.ok(dispatchRow, 'DispatchEvent row rendered');
  assert.doesNotMatch(text(dispatchRow), FORBIDDEN);
  assert.ok(!text(dispatchRow).includes('100%'));
  assert.match(text(dispatchRow), /可能没做完/);
  assert.equal(dispatchRow.querySelector('[data-node-mark]')?.getAttribute('data-node-mark'), 'waiting');
  assert.ok(dispatchRow.querySelector('[data-node-mark]')?.querySelector('svg'));

  // 4. OfficeDirectoryView task row
  await show(OfficeDirectoryView);
  const ledgerRow = find('directory-thread-row-t-cut');
  assert.ok(ledgerRow, 'OfficeDirectoryView row rendered');
  assert.doesNotMatch(text(ledgerRow), FORBIDDEN);
  assert.ok(!text(ledgerRow).includes('100%'));
  assert.match(text(ledgerRow), /可能没做完/);
  assert.equal(ledgerRow.querySelector('[data-node-mark]')?.getAttribute('data-node-mark'), 'waiting');
  assert.ok(ledgerRow.querySelector('[data-node-mark]')?.querySelector('svg'));

  // 5. CommandPaletteModal terminal row
  await show(CommandPaletteModal);
  const paletteRow = find('command-item-term-t-cut');
  assert.ok(paletteRow, 'CommandPaletteModal row rendered');
  assert.doesNotMatch(text(paletteRow), FORBIDDEN);
  assert.ok(!text(paletteRow).includes('100%'), `CommandPaletteModal must not show 100%: ${text(paletteRow)}`);
  assert.match(text(paletteRow), /可能没做完/);
  assert.equal(paletteRow.querySelector('[data-node-mark]')?.getAttribute('data-node-mark'), 'waiting');
  assert.ok(paletteRow.querySelector('[data-node-mark]')?.querySelector('svg'));

  // 6. InspectorPane terminal status bar
  await show(InspectorPane);
  const liveStatus = find('terminal-live-status');
  assert.ok(liveStatus, 'InspectorPane terminal status rendered');
  assert.doesNotMatch(text(liveStatus), FORBIDDEN);
  assert.match(text(liveStatus), /可能没做完/);
  assert.equal(liveStatus.querySelector('[data-node-mark]')?.getAttribute('data-node-mark'), 'waiting');
  assert.ok(liveStatus.querySelector('[data-node-mark]')?.querySelector('svg'));
});

test('(c-1) 必改 1 repro: 2D AgentTaskNode with DONE + receipt.unfinished and no pending receipt shows hourglass + 可能没做完 (not 完成 / 100% / green)', async () => {
  const t = unfinishedThread();
  seed([t]);
  await show(Flow2DView);
  const node = find('agent-task-node-t-cut');
  const statusEl = find('node-status-t-cut');
  assert.ok(node && statusEl);
  assert.equal(statusEl.querySelector('[data-node-mark]')?.getAttribute('data-node-mark'), 'waiting');
  assert.equal(text(statusEl), '可能没做完');
  assert.doesNotMatch(text(node), /完成|100%/);
  assert.ok(text(node).includes('--'), 'unknown progress shown as --');
  const bars = node.querySelectorAll('div').filter((d) => d.style.backgroundColor);
  assert.ok(bars.every((d) => !/#10B981|rgb\(16,\s*185,\s*129\)/i.test(String(d.style.backgroundColor))), 'must not use DONE green progress bar');
  assert.ok(bars.every((d) => d.style.width !== '100%'), 'must not fill progress bar to 100%');

  // Pending receipt signal still takes precedence over unfinished (order unchanged)
  const delivery = { sessionId: 's', runId: 'r', revision: 1, reason: 'AWAITING_MERGE', execution: 'done', review: 'passed', integration: 'candidate', completed: 1, total: 1, authorized: [], verified: [], canCheck: false, attention: true };
  const signals = deskSignals('s', [], [t], [delivery], true);
  assert.equal(threadNow(t, signals).why, 'receipt');
  assert.equal(threadNow(t, null).why, 'unfinished');
});

test('(c-2) 必改 2 repro: RunSummary, DispatchEvent and OfficeDirectoryView never say 做完了 / 已落地, and 已落地 filter excludes it', async () => {
  const t = unfinishedThread();
  const batch = { runId: 'r', startedAt: 10, threads: [t] };
  seed([t]);

  // RunSummary heading AND task row agree
  await show(RunSummary, { batch, leaderId: 'claude', leaderName: 'Claude Code' });
  const heading = document.querySelector('p');
  const row = document.querySelector('li');
  assert.match(text(heading), /这一轮 1 件事，做完 0 件，1 件可能没做完。/);
  assert.doesNotMatch(text(row), /做完了/);
  assert.match(text(row), /可能没做完/);

  // DispatchEvent row
  await show(DispatchEvent, { batch, leaderName: 'Claude Code' });
  const dispatchLi = document.querySelector('li');
  assert.doesNotMatch(text(dispatchLi), /做完了/);
  assert.match(text(dispatchLi), /可能没做完/);

  // OfficeDirectoryView: visible in 全部状态 with 可能没做完, excluded from 已落地
  await show(OfficeDirectoryView);
  const ledgerRow = find('directory-thread-row-t-cut');
  assert.ok(ledgerRow);
  assert.doesNotMatch(text(ledgerRow), /已落地/);
  assert.match(text(ledgerRow), /可能没做完/);

  await user.mouse(find('directory-ledger-status-done')!);
  assert.equal(find('directory-thread-row-t-cut'), null, '已落地 filter must exclude UNFINISHED tasks');
});

/** Only shownStatus.ts decides task status from receipt.unfinished; the rest only display reason text or metrics. */
const UNFINISHED_READS: Record<string, [number, string]> = {
  'utils/shownStatus.ts': [1, 'the single source that derives ShownStatus UNFINISHED from receipt.unfinished'],
  'components/DeliveryBoard.tsx': [4, 'displays the list of unfinished task names on the delivery receipt card'],
  'components/RecoveryPanel.tsx': [4, 'displays the unfinished warning reason on the recovery card and confirmation'],
  'components/InsightsTab.tsx': [1, 'displays benchmark unfinished-task count (not thread status)'],
};

const walk = (dir: string): string[] =>
  readdirSync(dir, { withFileTypes: true }).flatMap((e) => (e.isDirectory() ? walk(join(dir, e.name)) : /\.tsx?$/.test(e.name) ? [join(dir, e.name)] : []));

test('source guard: only shownStatus.ts reads receipt.unfinished to decide task status (reason/metric readers are whitelisted)', () => {
  const stripComments = (path: string) => readFileSync(path, 'utf8').replace(/\/\*[\s\S]*?\*\/|^\s*\/\/.*$/gm, '');
  const found: Record<string, number> = {};
  for (const file of walk(src)) {
    const rel = file.slice(src.length).replaceAll('\\', '/');
    const count = [...stripComments(file).matchAll(/\.unfinished\b|\bunfinished\s*\?/g)].length;
    if (count > 0) found[rel] = count;
  }
  assert.deepEqual(
    found,
    Object.fromEntries(Object.entries(UNFINISHED_READS).map(([path, [n]]) => [path, n])),
    'unexpected direct read of unfinished outside shownStatus.ts and whitelisted reason/metric displays',
  );
  for (const [path, [, why]] of Object.entries(UNFINISHED_READS)) assert.ok(why, path);
});
