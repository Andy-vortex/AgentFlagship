// A delivery whose member stopped at the limit of its account may be half of it: nowhere is it called finished,
// and the user reads why right where they would let it in.
import assert from 'node:assert/strict';
import { join } from 'node:path';
import { after, test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import type { AgentInfo, ThreadNode } from '@agent-office/shared';
import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { deriveMembers } from '../src/office3d/logic/members.ts';
import { deskSignals } from '../src/utils/deskSignals.ts';
import { memberPresence } from '../src/utils/teamVoice.ts';

const WHY = '⚠️ “写入 a.txt”：成员没有正常做完就停了，交付可能不完整。';
const root = fileURLToPath(new URL('../', import.meta.url));
Object.assign(globalThis, { localStorage: { getItem: () => null, setItem() {}, removeItem() {}, clear() {} } });
const { createServer } = await import(pathToFileURL(join(root, 'node_modules/vite/dist/node/index.js')).href);
const vite = await createServer({
  root, configFile: false, logLevel: 'error', esbuild: { jsx: 'automatic' },
  server: { middlewareMode: true, hmr: false, watch: null }, optimizeDeps: { noDiscovery: true, include: [] },
});
after(() => vite.close());
const load = (path: string) => vite.ssrLoadModule(path);
const text = (what: React.ReactElement) => renderToStaticMarkup(what).replace(/<[^>]*>/g, '');

const agent = { id: 'claude', name: 'claude', displayName: 'Claude Code', kind: 'cli', installed: true, status: 'IDLE', isSupervisor: false, progress: 0 } as AgentInfo;
const thread = (unfinished?: string) => ({ id: 't', sessionId: 's', runId: 'r', agentId: 'claude', agentName: 'Claude Code', title: '写入 a.txt', status: 'DONE', progress: 100,
  executionSpec: '', targetFiles: [], attachments: [], latestLine: '', logSnapshot: '', attempt: 1, maxAttempts: 3, createdAt: 1, updatedAt: 1,
  receipt: { status: 'PASSED', summary: '', durationMs: 1, filesChanged: 1, additions: 1, deletions: 0, files: [], ...(unfinished ? { unfinished } : {}) } }) as unknown as ThreadNode;

test('the confirmation of a merge or of writing back says it, and the others do not', async () => {
  const { RecoveryConfirmation } = await load('/src/components/RecoveryPanel.tsx');
  const shown = (action: string, unfinished?: string, targetKind?: string) => text(createElement(RecoveryConfirmation, { action, onCancel() {}, disabled: false,
    preview: { sessionId: 's', workspace: '/w', runId: 'r', goal: 'g', phase: 'REVIEWED', revision: 1, expectedSha: 'a', reason: '', actions: [action], tasks: [], targetKind, unfinished } }));
  for (const [action, kind] of [['publish', undefined], ['publish', 'localFolder'], ['overwrite', 'localFolder']] as const) {
    assert.ok(shown(action, WHY, kind).includes(WHY), action);
    assert.doesNotMatch(shown(action, undefined, kind), /可能不完整/);
  }
  assert.doesNotMatch(shown('end', WHY), /可能不完整/);
});

test('the receipt of the run names the tasks', async () => {
  const { DeliveryCard } = await load('/src/components/DeliveryBoard.tsx');
  const item = { sessionId: 's', runId: 'r', revision: 1, reason: 'AWAITING_MERGE', execution: 'done', review: 'passed', integration: 'candidate', completed: 1, total: 1, authorized: [], verified: [], canCheck: false, attention: true };
  assert.match(text(createElement(DeliveryCard, { item: { ...item, unfinished: ['one', 'two'] } })), /这些任务可能没做完：one、two。要不要用这个结果，请看过改动再决定。/);
  assert.doesNotMatch(text(createElement(DeliveryCard, { item })), /可能没做完/);
});

test('its member does not say it is done, in the conversation, the list or the office', async () => {
  const { RunSummary } = await load('/src/components/ChatTimeline.tsx');
  const says = (t: ThreadNode) => {
    const [member] = deriveMembers({ agents: [agent], threads: [t], supervisorAgentId: undefined, planStatus: 'IDLE', connected: true, signals: deskSignals('s', [], [t], [], true) });
    return [memberPresence({ agent, isLeader: false, latestThreads: [t] }).sentence, `${member.line} ${member.doing}`,
      text(createElement(RunSummary, { batch: { runId: 'r', startedAt: 1, threads: [t] }, leaderName: '主控' })).match(/这一轮[^。]*。/)?.[0] ?? ''];
  };
  for (const words of says(thread(WHY))) {
    assert.match(words, /可能没做完/);
    assert.doesNotMatch(words, /我做完了|都做完了|」做完了|做完 1 件/);
  }
  for (const words of says(thread())) assert.match(words, /做完了/);
});
