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

test('going on with it is a choice of its own, says what it costs, and is no default', async () => {
  const { RecoveryConfirmation, RecoveryCard } = await load('/src/components/RecoveryPanel.tsx');
  const task = (id: string) => ({ id, title: '写入 ' + id, status: 'reuse', reason: '', agentId: 'claude', attempts: 1, remaining: 5, sha: 'b'.repeat(40), files: [],
    routes: [{ agentId: 'claude', agentName: 'Claude Code', targetKind: 'cli', ownDefault: true }] });
  const preview = (more: object) => ({ sessionId: 's', workspace: '/w', runId: 'r', goal: 'g', phase: 'REVIEWED', revision: 1, expectedSha: 'a', reason: WHY, unfinished: WHY,
    actions: ['publish', 'resume', 'end'], tasks: [task('a'), task('b')], shown: 'outer', continues: { tasks: ['a'], shown: 'inner' }, ...more });
  const card = renderToStaticMarkup(createElement(RecoveryCard, { preview: preview({}) }));
  const buttons = [...card.matchAll(/<button([^>]*)>([^<]*)<\/button>/g)].map(m => [m[2], /ao-btn-primary/.test(m[1])]);
  assert.deepEqual(buttons, [['合入候选提交', true], ['续做', false], ['保留现场并结束', false]]);
  assert.ok(card.includes(WHY));
  const said = (more: object, action = 'resume') => renderToStaticMarkup(createElement(RecoveryConfirmation, { action, onCancel() {}, disabled: false, preview: preview(more) }));
  for (const [kind, use] of [[undefined, /合入还要你另外确认/], ['localFolder', /写回你的文件夹还要你另外确认/]] as const) {
    const html = said({ targetKind: kind }), words = html.replace(/<[^>]*>/g, '');
    assert.match(words, use);
    for (const part of [WHY, '已有的改动不会丢', '每个任务最多启动一次，做完复核一次，复核不通过也不会自动返工', '会用到成员的额度或费用，启动过的任务会用掉一次尝试',
      '账号还没恢复的话，很可能又会马上停下', '会回到现在这样：这份交付还在，可以再决定，只是启动过的任务少一次剩余次数', '这次新做出来的改动也会留着，并告诉你在哪里',
      `中途点停止，或中止其中一个任务，会结束这一轮，之后不能再从这里${kind ? '写回' : '合入'}或续做；原来那份和做到一半的都留着，也会告诉你在哪里。`, '可复用 · 写入 b', '确认续做'])
      assert.ok(words.includes(part), part);
    const rows = [...html.matchAll(/<li>(.*?)<\/li>/g)].map(m => m[1]!.replace(/<[^>]*>/g, ''));
    assert.deepEqual(rows.map(row => row.split(' · ').slice(0, 2)), [['续做', '写入 a'], ['可复用', '写入 b']]);
    assert.doesNotMatch(words, /仅重新验收|继续剩余任务/);
    // The review sends nothing back by itself after this click, so it starts nobody for the task that is kept.
    assert.ok(rows[1]!.includes('这次不会启动它，以后要重做时才会用到：') && !words.includes('验收要求返工时'), rows[1]);
    // Nothing takes the focus or the Enter key by itself.
    assert.doesNotMatch(html, /autofocus|type="submit"|<form/i);
    assert.equal([...html.matchAll(/<button /g)].length, [...html.matchAll(/<button type="button"/g)].length);
  }
  // Where the number depends on how the members end, it is not told as one.
  const rowsOf = (more: object) => [...said({ tasks: [{ ...task('a'), ...more }] }).matchAll(/<li>(.*?)<\/li>/g)].map(m => m[1]!.replace(/<[^>]*>/g, ''));
  assert.match(rowsOf({ remaining: 1, remainingRange: [1, 4] })[0]!, / · 剩余 1 到 4 次（成员异常退出的话会少得更快）/);
  assert.match(rowsOf({ remaining: 2 })[0]!, / · 剩余 2 次(?!（)/);
  assert.match(said({ actions: ['resume', 'dismiss'] }, 'dismiss'), /收起这张卡片，不续做也不合入/);
  // With and without a try left, the way out is called the same: the message of the run names it.
  for (const more of [{}, { continues: undefined }]) {
    const waits = renderToStaticMarkup(createElement(RecoveryCard, { preview: preview({ phase: 'BLOCKED', actions: ['dismiss'], ...more }) }));
    assert.deepEqual([...waits.matchAll(/<button type="button"[^>]*>([^<]*)<\/button>/g)].map(m => m[1]), ['收起，不续做']);
  }
  const { shownFor } = await load('/src/store/recoverySlice.ts');
  assert.deepEqual([shownFor(preview({}), 'resume'), shownFor(preview({}), 'publish'), shownFor(preview({ continues: undefined }), 'resume')],
    [{ shown: 'inner' }, { shown: 'outer' }, { shown: 'outer' }]);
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
    return [memberPresence({ agent, isLeader: false, latestThreads: [t], officeMember: member }).sentence, `${member.line} ${member.doing}`,
      text(createElement(RunSummary, { batch: { runId: 'r', startedAt: 1, threads: [t] }, leaderName: '主控' })).match(/这一轮[^。]*。/)?.[0] ?? ''];
  };
  for (const words of says(thread(WHY))) {
    assert.match(words, /可能没做完/);
    assert.doesNotMatch(words, /我做完了|都做完了|」做完了|做完 1 件/);
  }
  for (const words of says(thread())) assert.match(words, /做完了/);
});
