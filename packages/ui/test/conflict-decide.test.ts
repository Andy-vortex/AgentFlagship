// L9C-UI: per-file write-back conflict resolution state machine, receipt keptByUser grouping, and source guards.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { after, test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import path from 'node:path';
import React from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import type { ConflictContentResponse, RecoveryPreview, WriteBack } from '@agent-office/shared';
import {
  CONTENT_CHANGED_NOTE,
  INCOMPLETE_CONTENT_NOTE,
  MISMATCH_NOTE,
  NOT_SUBMITTED_NOTE,
  SCOPE_CHANGED_NOTE,
  SENT_UNTRACKED_NOTE,
  UNSURE_READ_NOTE,
  UNSURE_SUBMIT_NOTE,
  applyContentError,
  applyContentLoaded,
  applySubmitRejection,
  buildOverwriteDecisions,
  canSelectUseMember,
  chooseAllKeepMine,
  chooseForRow,
  confirmSummaryText,
  createConflictDecideState,
  hasIncompleteDisplay,
  startContentLoad,
  summarizeDecisions,
  syncConflictScope,
  toggleContentExpanded,
  type ConflictEntry,
} from '../src/localFolder/conflictDecisions.ts';
import { shownPath, wholePath } from '../src/localFolder/model.ts';
import { writeBackGroups } from '../src/localFolder/writeBackView.ts';

const root = fileURLToPath(new URL('../', import.meta.url));
const { createServer } = await import(pathToFileURL(path.join(root, 'node_modules/vite/dist/node/index.js')).href);
const vite = await createServer({
  root,
  configFile: false,
  logLevel: 'error',
  esbuild: { jsx: 'automatic' },
  server: { middlewareMode: true, hmr: false, watch: null },
  optimizeDeps: { noDiscovery: true, include: [] },
});
after(() => vite.close());

const { WriteBackFileList } = await vite.ssrLoadModule('/src/components/WriteBackFileList.tsx');
const { ConflictDecide, runConflictSubmit } = await vite.ssrLoadModule('/src/components/ConflictDecide.tsx');
const { createRecoverySlice } = await vite.ssrLoadModule('/src/store/recoverySlice.ts');
const { apiClient } = await vite.ssrLoadModule('/src/api/client.ts');
const { KernelError } = await vite.ssrLoadModule('/src/api/errors.ts');

const SEEN_A1 = 'a'.repeat(64);
const SEEN_A2 = 'b'.repeat(64);
const SEEN_B1 = 'c'.repeat(64);

function sampleContent(over: Partial<ConflictContentResponse> = {}): ConflictContentResponse {
  return {
    path: 'a.txt',
    conflictReason: '你也改了它',
    canUseMember: true,
    seen: SEEN_A1,
    seenUnavailableReason: null,
    user: { status: 'present', size: 12, content: 'user version', truncated: false, reason: null },
    member: { status: 'present', size: 14, content: 'member version', truncated: false, reason: null },
    ...over,
  };
}

const twoConflicts: ConflictEntry[] = [
  { path: 'a.txt', text: '你也改了它', canUseMember: true },
  { path: 'dir/b.txt', text: '你已经把它删掉或改名了', canUseMember: true },
];

test('cannot select useMember before content is loaded and expanded; keepMine is always selectable', () => {
  let s = createConflictDecideState('run-1', 1, twoConflicts);
  assert.equal(canSelectUseMember(s.rows[0]).allowed, false);

  // Attempting useMember before loading does nothing
  s = chooseForRow(s, 'a.txt', 'useMember');
  assert.equal(s.rows[0].choice, 'undecided');

  // keepMine works immediately without loading content
  s = chooseForRow(s, 'dir/b.txt', 'keepMine');
  assert.equal(s.rows[1].choice, 'keepMine');

  // Load content -> expanded -> now useMember is allowed
  s = startContentLoad(s, 'a.txt');
  s = applyContentLoaded(s, 'a.txt', sampleContent({ path: 'a.txt', seen: SEEN_A1 }));
  assert.equal(canSelectUseMember(s.rows[0]).allowed, true);

  // Collapse content -> cannot select useMember while collapsed
  s = toggleContentExpanded(s, 'a.txt');
  assert.equal(canSelectUseMember(s.rows[0]).allowed, false);
  s = chooseForRow(s, 'a.txt', 'useMember');
  assert.equal(s.rows[0].choice, 'undecided');

  // Expand again -> now selecting useMember succeeds and binds current seen
  s = toggleContentExpanded(s, 'a.txt');
  s = chooseForRow(s, 'a.txt', 'useMember');
  assert.equal(s.rows[0].choice, 'useMember');
  assert.equal(s.rows[0].seenForChoice, SEEN_A1);
});

test('reloading content with a changed seen resets useMember back to undecided with notice', () => {
  let s = createConflictDecideState('run-1', 1, twoConflicts);
  s = startContentLoad(s, 'a.txt');
  s = applyContentLoaded(s, 'a.txt', sampleContent({ path: 'a.txt', seen: SEEN_A1 }));
  s = chooseForRow(s, 'a.txt', 'useMember');
  assert.equal(s.rows[0].choice, 'useMember');

  // Reload returns a new seen -> choice resets to undecided and notice explains why
  s = startContentLoad(s, 'a.txt');
  s = applyContentLoaded(s, 'a.txt', sampleContent({ path: 'a.txt', seen: SEEN_A2 }));
  assert.equal(s.rows[0].choice, 'undecided');
  assert.equal(s.rows[0].seenForChoice, null);
  assert.equal(s.rows[0].notice, CONTENT_CHANGED_NOTE);

  // Re-selecting useMember binds the new seen (SEEN_A2), never the old one (SEEN_A1)
  s = chooseForRow(s, 'a.txt', 'useMember');
  s = chooseForRow(s, 'dir/b.txt', 'keepMine');
  const decisions = buildOverwriteDecisions(twoConflicts, s);
  assert.deepEqual(decisions, [
    { path: 'a.txt', choice: 'useMember', seen: SEEN_A2 },
    { path: 'dir/b.txt', choice: 'keepMine' },
  ]);
});

test('buildOverwriteDecisions uses exact byte-for-byte paths, equal count, and rejects stale seenForChoice', () => {
  const weirdConflicts: ConflictEntry[] = [
    { path: '  a\\b\u202ec.txt ', text: '你也改了它', canUseMember: true },
    { path: 'second.txt', text: '你也改了它', canUseMember: true },
  ];
  let s = createConflictDecideState('run-1', 1, weirdConflicts);
  s = startContentLoad(s, weirdConflicts[0].path);
  s = applyContentLoaded(s, weirdConflicts[0].path, sampleContent({ path: weirdConflicts[0].path, seen: SEEN_A1 }));
  s = chooseForRow(s, weirdConflicts[0].path, 'useMember');

  // Incomplete -> null
  assert.equal(buildOverwriteDecisions(weirdConflicts, s), null);

  s = chooseForRow(s, weirdConflicts[1].path, 'keepMine');
  const decisions = buildOverwriteDecisions(weirdConflicts, s);
  assert.ok(decisions);
  assert.equal(decisions.length, weirdConflicts.length);
  assert.equal(decisions[0].path, weirdConflicts[0].path);
  assert.equal(decisions[0].choice, 'useMember');
  assert.equal(decisions[0].seen, SEEN_A1);
  assert.equal(decisions[1].path, weirdConflicts[1].path);
  assert.equal(decisions[1].choice, 'keepMine');
  assert.equal('seen' in decisions[1], false);

  // Tampering seenForChoice so it disagrees with currently displayed data.seen -> rejected (null)
  const mismatched = {
    ...s,
    rows: s.rows.map((r, i) => (i === 0 ? { ...r, seenForChoice: SEEN_B1 } : r)),
  };
  assert.equal(buildOverwriteDecisions(weirdConflicts, mismatched), null);
});

test('scope change (runId, revision, or conflicts list) invalidates all prior decisions with explanation', () => {
  let s = createConflictDecideState('run-1', 1, twoConflicts);
  s = chooseAllKeepMine(s);
  assert.equal(summarizeDecisions(s).allDecided, true);

  // Same scope -> state object unchanged
  const same = syncConflictScope(s, 'run-1', 1, twoConflicts);
  assert.equal(same, s);

  // Revision changed -> reset
  const nextRev = syncConflictScope(s, 'run-1', 2, twoConflicts);
  assert.equal(summarizeDecisions(nextRev).decided, 0);
  assert.equal(nextRev.banner?.text, SCOPE_CHANGED_NOTE);

  // Run changed -> reset
  const nextRun = syncConflictScope(s, 'run-2', 1, twoConflicts);
  assert.equal(summarizeDecisions(nextRun).decided, 0);
  assert.equal(nextRun.banner?.text, SCOPE_CHANGED_NOTE);

  // Conflict list changed -> reset
  const nextList = syncConflictScope(s, 'run-1', 1, [twoConflicts[0]]);
  assert.equal(nextList.rows.length, 1);
  assert.equal(nextList.rows[0].choice, 'undecided');
  assert.equal(nextList.banner?.text, SCOPE_CHANGED_NOTE);
});

test('cannot select useMember when canUseMember is false or seen is null; incomplete display shows note', () => {
  const conflicts: ConflictEntry[] = [
    { path: 'ro.txt', text: '文件是只读的', canUseMember: false },
    { path: 'unreadable.txt', text: '你也改了它', canUseMember: true },
    { path: 'big.bin', text: '你也改了它', canUseMember: true },
  ];
  let s = createConflictDecideState('run-1', 1, conflicts);

  // canUseMember === false
  const roGate = canSelectUseMember(s.rows[0]);
  assert.equal(roGate.allowed, false);
  assert.match(roGate.reason ?? '', /只读/);
  s = chooseForRow(s, 'ro.txt', 'useMember');
  assert.equal(s.rows[0].choice, 'undecided');

  // seen === null after load
  s = startContentLoad(s, 'unreadable.txt');
  s = applyContentLoaded(
    s,
    'unreadable.txt',
    sampleContent({
      path: 'unreadable.txt',
      seen: null,
      seenUnavailableReason: '无法读取你的文件夹里的这份文件，暂时不能改用成员的版本',
      user: { status: 'unreadable', size: null, content: null, truncated: false, reason: '权限不足' },
    }),
  );
  const unGate = canSelectUseMember(s.rows[1]);
  assert.equal(unGate.allowed, false);
  assert.match(unGate.reason ?? '', /无法读取/);
  s = chooseForRow(s, 'unreadable.txt', 'useMember');
  assert.equal(s.rows[1].choice, 'undecided');

  // Binary / truncated with seen issued -> selectable, and hasIncompleteDisplay is true
  const binData = sampleContent({
    path: 'big.bin',
    seen: SEEN_B1,
    user: { status: 'present', size: 1024, content: null, truncated: false, reason: '这是二进制文件，不能按文字显示' },
  });
  assert.equal(hasIncompleteDisplay(binData), true);
  assert.match(INCOMPLETE_CONTENT_NOTE, /编辑器/);
  s = startContentLoad(s, 'big.bin');
  s = applyContentLoaded(s, 'big.bin', binData);
  assert.equal(canSelectUseMember(s.rows[2]).allowed, true);
  s = chooseForRow(s, 'big.bin', 'useMember');
  assert.equal(s.rows[2].choice, 'useMember');
});

test('chooseAllKeepMine marks every file keepMine and confirmSummaryText tells the truth about non-conflicting files', () => {
  let s = createConflictDecideState('run-1', 1, twoConflicts);
  s = chooseAllKeepMine(s);
  const sum = summarizeDecisions(s);
  assert.equal(sum.allDecided, true);
  assert.equal(sum.useMemberCount, 0);
  assert.equal(sum.keepMineCount, 2);

  const zeroUse = confirmSummaryText(0, 2);
  assert.match(zeroUse, /将保留 2 个你的版本/);
  assert.match(zeroUse, /成员改了、你没改过的其他文件照常写进你的文件夹/);
  assert.doesNotMatch(zeroUse, /不会改动你的文件夹/);

  const mixed = confirmSummaryText(1, 1);
  assert.match(mixed, /将把 1 个文件换成成员的版本.*保留 1 个你的版本/);
  assert.match(mixed, /成员改了、你没改过的其他文件照常写进你的文件夹/);
  assert.doesNotMatch(mixed, /不会改动你的文件夹/);
});

test('confirmSummaryText never claims 不会改动你的文件夹 for any combination of counts', () => {
  for (const useMemberCount of [0, 1, 2, 10]) {
    for (const keepMineCount of [0, 1, 2, 10]) {
      const text = confirmSummaryText(useMemberCount, keepMineCount);
      assert.doesNotMatch(text, /不会改动你的文件夹/);
      assert.match(text, /其他文件照常写进你的文件夹/);
    }
  }
});

test('recoverySlice uses 写没写成 copy only for local folder write-back actions, not for resume/end/etc.', async () => {
  const makePreview = (
    actions: RecoveryPreview['actions'],
    targetKind?: RecoveryPreview['targetKind'],
  ): RecoveryPreview => ({
    sessionId: 's1',
    workspace: '/tmp/w',
    runId: 'run-1',
    goal: '测试',
    phase: 'REVIEWED',
    revision: 1,
    expectedSha: 'a'.repeat(40),
    reason: '测试',
    tasks: [],
    actions,
    ...(targetKind ? { targetKind } : {}),
  });

  const runUnsure = async (preview: RecoveryPreview, action: RecoveryPreview['actions'][number]) => {
    let storeState: Record<string, unknown> = {
      activeSession: { id: 's1', workspacePath: '/tmp/w' },
      wsStatus: 'connected',
    };
    const set = (partial: Record<string, unknown> | ((s: Record<string, unknown>) => Record<string, unknown>)) => {
      const next = typeof partial === 'function' ? partial(storeState) : partial;
      storeState = { ...storeState, ...next };
    };
    const get = () => storeState;
    const slice = createRecoverySlice(set, get, {});
    storeState = { ...storeState, ...slice, recoveries: [preview] };

    const origConfirm = apiClient.confirmRecovery;
    const origList = apiClient.listRecoveries;
    apiClient.confirmRecovery = async () => {
      throw new KernelError({ kind: 'timeout', raw: 'TimeoutError' });
    };
    apiClient.listRecoveries = async () => ({ recoveries: [preview], deliveries: [] });
    try {
      await (storeState.confirmRecovery as (
        p: RecoveryPreview,
        a: RecoveryPreview['actions'][number],
      ) => Promise<unknown>)(preview, action);
    } finally {
      apiClient.confirmRecovery = origConfirm;
      apiClient.listRecoveries = origList;
    }
    return String(storeState.recoveryError ?? '');
  };

  // resume: must NOT say 写没写成
  const resumeErr = await runUnsure(makePreview(['resume', 'end']), 'resume');
  assert.doesNotMatch(resumeErr, /写没写成/);
  assert.match(resumeErr, /本地服务太久没有响应/);

  // end / dismiss / prepare / git publish: must NOT say 写没写成
  for (const act of ['end', 'dismiss', 'prepare', 'publish'] as const) {
    const err = await runUnsure(makePreview([act]), act);
    assert.doesNotMatch(err, /写没写成/, `action=${act} must not say 写没写成`);
  }

  // overwrite & localFolder publish: MUST say 不知道写没写成
  const overwriteErr = await runUnsure(makePreview(['overwrite'], 'localFolder'), 'overwrite');
  assert.equal(overwriteErr, UNSURE_SUBMIT_NOTE);
  const localPublishErr = await runUnsure(makePreview(['publish'], 'localFolder'), 'publish');
  assert.equal(localPublishErr, UNSURE_SUBMIT_NOTE);
});

test('runConflictSubmit shows truthful not-submitted notice and keeps decisions when confirmRecovery returns undefined', async () => {
  let s = createConflictDecideState('run-1', 1, twoConflicts);
  s = chooseAllKeepMine(s);
  const preview: RecoveryPreview = {
    sessionId: 's1',
    workspace: '/tmp/w',
    runId: 'run-1',
    goal: '测试',
    phase: 'REVIEWED',
    revision: 1,
    expectedSha: 'a'.repeat(40),
    reason: '冲突',
    tasks: [],
    actions: ['overwrite', 'end'],
    targetKind: 'localFolder',
    writeBack: { state: 'conflict', at: 1, message: '有冲突', conflicts: twoConflicts, canOverwrite: true },
  };
  let closed = false;
  let rejectedState: unknown = null;
  let notSubmittedMsg: string | null = null;
  const result = await runConflictSubmit({
    conflicts: twoConflicts,
    state: s,
    preview,
    confirmRecovery: async () => undefined,
    onClose: () => {
      closed = true;
    },
    onRejected: (next: unknown) => {
      rejectedState = next;
    },
    onNotSubmitted: (notice: string) => {
      notSubmittedMsg = notice;
    },
    onDetached: () => {
      assert.fail('must not call onDetached when confirmRecovery returns undefined');
    },
  });
  assert.equal(result, 'not-submitted');
  assert.equal(closed, false);
  assert.equal(rejectedState, null);
  assert.equal(notSubmittedMsg, NOT_SUBMITTED_NOTE);
  const shownNotice = String(notSubmittedMsg ?? '');
  assert.ok(shownNotice.length > 0);
  assert.doesNotMatch(shownNotice, /失败/);
  assert.doesNotMatch(shownNotice, /已提交/);
  // Decisions remain untouched
  assert.equal(s.rows[0].choice, 'keepMine');
  assert.equal(s.rows[1].choice, 'keepMine');
});

test('confirmRecovery & runConflictSubmit distinguish 3 facts truthfully (not sent, sent-detached, sent-failed on switched session, sent-ok)', async () => {
  const makePreview = (): RecoveryPreview => ({
    sessionId: 's1',
    workspace: '/tmp/w',
    runId: 'run-1',
    goal: '测试',
    phase: 'REVIEWED',
    revision: 1,
    expectedSha: 'a'.repeat(40),
    reason: '冲突',
    tasks: [],
    actions: ['overwrite', 'end'],
    targetKind: 'localFolder',
    writeBack: { state: 'conflict', at: 1, message: '有冲突', conflicts: twoConflicts, canOverwrite: true },
  });

  const makeStore = (preview: RecoveryPreview, overrides: Record<string, unknown> = {}) => {
    let storeState: Record<string, unknown> = {
      activeSession: { id: 's1', workspacePath: '/tmp/w' },
      wsStatus: 'connected',
    };
    const set = (partial: Record<string, unknown> | ((s: Record<string, unknown>) => Record<string, unknown>)) => {
      const next = typeof partial === 'function' ? partial(storeState) : partial;
      storeState = { ...storeState, ...next };
    };
    const get = () => storeState;
    const slice = createRecoverySlice(set, get, {});
    storeState = { ...storeState, ...slice, recoveries: [preview], ...overrides };
    return {
      get: () => storeState,
      set,
      confirmRecovery: (
        p: RecoveryPreview,
        a: 'overwrite',
        agentId: undefined,
        decisions: unknown,
      ) =>
        (storeState.confirmRecovery as (
          p: RecoveryPreview,
          a: 'overwrite',
          agentId: undefined,
          decisions: unknown,
        ) => Promise<unknown>)(p, a, agentId, decisions),
    };
  };

  const decided = chooseAllKeepMine(createConflictDecideState('run-1', 1, twoConflicts));
  const origConfirm = apiClient.confirmRecovery;
  const origList = apiClient.listRecoveries;

  try {
    // ① 守门没过 → 没有发请求（数请求次数 = 0）、面板话是“没有提交”那句
    {
      const preview = makePreview();
      const store = makeStore(preview, { wsStatus: 'disconnected' });
      let requestCount = 0;
      apiClient.confirmRecovery = async () => {
        requestCount += 1;
        return { ok: true, duplicate: false };
      };
      apiClient.listRecoveries = async () => ({ recoveries: [preview], deliveries: [] });

      let rawOutcome: unknown = 'sentinel';
      let notSubmittedMsg: string | null = null;
      let closed = false;
      const result = await runConflictSubmit({
        conflicts: twoConflicts,
        state: decided,
        preview,
        confirmRecovery: async (p: RecoveryPreview, a: 'overwrite', id: undefined, d: unknown) => {
          rawOutcome = await store.confirmRecovery(p, a, id, d);
          return rawOutcome as never;
        },
        onClose: () => { closed = true; },
        onRejected: () => assert.fail('must not reject when guard fails'),
        onNotSubmitted: (notice: string) => { notSubmittedMsg = notice; },
        onDetached: () => assert.fail('must not detach when guard fails'),
      });
      assert.equal(requestCount, 0);
      assert.equal(rawOutcome, undefined);
      assert.equal(result, 'not-submitted');
      assert.equal(closed, false);
      assert.equal(notSubmittedMsg, NOT_SUBMITTED_NOTE);
      assert.match(String(notSubmittedMsg), /没有提交/);
    }

    // ② 请求发出去后 recoveryPending 被换掉 → 请求次数 = 1、返回的不是 undefined、面板的话不含“没有提交”
    {
      const preview = makePreview();
      const store = makeStore(preview);
      let requestCount = 0;
      apiClient.confirmRecovery = async () => {
        requestCount += 1;
        // Simulate reset / another preview replacing recoveryPending while request is in flight
        store.set({ recoveryPending: null });
        return { ok: true, duplicate: false };
      };
      apiClient.listRecoveries = async () => ({ recoveries: [preview], deliveries: [] });

      let rawOutcome: unknown = 'sentinel';
      let closed = false;
      let detachedNotice: string | null = null;
      let detachedState: ReturnType<typeof createConflictDecideState> | null = null;
      const result = await runConflictSubmit({
        conflicts: twoConflicts,
        state: decided,
        preview,
        confirmRecovery: async (p: RecoveryPreview, a: 'overwrite', id: undefined, d: unknown) => {
          rawOutcome = await store.confirmRecovery(p, a, id, d);
          return rawOutcome as never;
        },
        onClose: () => { closed = true; },
        onRejected: () => assert.fail('must not reject when detached'),
        onNotSubmitted: () => assert.fail('must not say not-submitted when request was already sent'),
        onDetached: (next: ReturnType<typeof createConflictDecideState>, notice: string) => {
          detachedState = next;
          detachedNotice = notice;
        },
      });
      assert.equal(requestCount, 1);
      assert.notEqual(rawOutcome, undefined);
      assert.deepEqual(rawOutcome, { ok: null, detached: true });
      assert.equal(result, 'detached');
      assert.equal(closed, false);
      assert.equal(detachedNotice, SENT_UNTRACKED_NOTE);
      const shown = String(detachedNotice ?? '');
      assert.doesNotMatch(shown, /没有提交/);
      assert.doesNotMatch(shown, /失败/);
      assert.doesNotMatch(shown, /已写好/);
      assert.match(shown, /已经发出去/);
      assert.match(shown, /当前卡片和交付回执/);
      assert.ok(detachedState);
      assert.equal((detachedState as ReturnType<typeof createConflictDecideState>).banner?.kind, 'unsure');
      assert.equal((detachedState as ReturnType<typeof createConflictDecideState>).banner?.text, SENT_UNTRACKED_NOTE);
      // Decisions are cleared so the confirm button is disabled and cannot be blindly clicked again
      assert.equal(summarizeDecisions(detachedState as ReturnType<typeof createConflictDecideState>).decided, 0);
    }

    // ③ 请求失败且会话已换 → 返回 ok: false（不关面板，且不污染新会话的 recoveryError）
    {
      const preview = makePreview();
      const store = makeStore(preview);
      let requestCount = 0;
      apiClient.confirmRecovery = async () => {
        requestCount += 1;
        // Session switches while request is in flight, then request fails
        store.set({ activeSession: { id: 's2', workspacePath: '/tmp/other' } });
        throw new KernelError({
          kind: 'http',
          status: 409,
          code: 'OVERWRITE_SELECTION_MISMATCH',
          serverMessage: '名单变了',
          raw: 'conflict',
        });
      };
      apiClient.listRecoveries = async () => ({ recoveries: [], deliveries: [] });

      let rawOutcome: unknown = 'sentinel';
      let closed = false;
      let rejected = false;
      const result = await runConflictSubmit({
        conflicts: twoConflicts,
        state: decided,
        preview,
        confirmRecovery: async (p: RecoveryPreview, a: 'overwrite', id: undefined, d: unknown) => {
          rawOutcome = await store.confirmRecovery(p, a, id, d);
          return rawOutcome as never;
        },
        onClose: () => { closed = true; },
        onRejected: () => { rejected = true; },
        onNotSubmitted: () => assert.fail('must not say not-submitted on failure'),
        onDetached: () => assert.fail('must not detach when recoveryPending still matches'),
      });
      assert.equal(requestCount, 1);
      assert.equal((rawOutcome as { ok?: unknown })?.ok, false);
      assert.equal((rawOutcome as { code?: unknown })?.code, 'OVERWRITE_SELECTION_MISMATCH');
      assert.equal(result, 'rejected');
      assert.equal(closed, false);
      assert.equal(rejected, true);
      // Shared recoveryError is NOT written into the new session
      assert.equal(store.get().recoveryError, null);
    }

    // ④ 请求成功 → ok: true
    {
      const preview = makePreview();
      const store = makeStore(preview);
      let requestCount = 0;
      apiClient.confirmRecovery = async () => {
        requestCount += 1;
        return { ok: true, duplicate: false };
      };
      apiClient.listRecoveries = async () => ({ recoveries: [], deliveries: [] });

      let rawOutcome: unknown = 'sentinel';
      let closed = false;
      const result = await runConflictSubmit({
        conflicts: twoConflicts,
        state: decided,
        preview,
        confirmRecovery: async (p: RecoveryPreview, a: 'overwrite', id: undefined, d: unknown) => {
          rawOutcome = await store.confirmRecovery(p, a, id, d);
          return rawOutcome as never;
        },
        onClose: () => { closed = true; },
        onRejected: () => assert.fail('must not reject on success'),
        onNotSubmitted: () => assert.fail('must not say not-submitted on success'),
        onDetached: () => assert.fail('must not detach on success'),
      });
      assert.equal(requestCount, 1);
      assert.deepEqual(rawOutcome, { ok: true });
      assert.equal(result, 'closed');
      assert.equal(closed, true);
    }
  } finally {
    apiClient.confirmRecovery = origConfirm;
    apiClient.listRecoveries = origList;
  }
});

test('submit rejections and unsure transport errors follow truthful rules (never say 失败 when unsure)', () => {
  let s = createConflictDecideState('run-1', 1, twoConflicts);
  s = startContentLoad(s, 'a.txt');
  s = applyContentLoaded(s, 'a.txt', sampleContent({ path: 'a.txt', seen: SEEN_A1 }));
  s = chooseForRow(s, 'a.txt', 'useMember');
  s = chooseForRow(s, 'dir/b.txt', 'keepMine');

  // OVERWRITE_SEEN_STALE mentioning a.txt -> resets a.txt and collapses its content, keeps dir/b.txt
  const stale = applySubmitRejection(
    s,
    'OVERWRITE_SEEN_STALE',
    '以下 1 个文件在你看过之后又变了（或暂时没法读取），请重新查看再决定：\n- a.txt（没有权限读取“a.txt”）',
    false,
  );
  assert.equal(stale.rows[0].choice, 'undecided');
  assert.equal(stale.rows[0].content.status, 'idle');
  assert.equal(stale.rows[1].choice, 'keepMine');
  assert.match(stale.banner?.text ?? '', /看过之后又变了/);
  assert.match(stale.rows[0].notice ?? '', /可能变了，或暂时没法读取/);
  assert.doesNotMatch(stale.rows[0].notice ?? '', /^看过之后文件又变了/);

  // OVERWRITE_SEEN_STALE from mirror check failure (no file list) -> resets all useMember rows truthfully
  const staleMirror = applySubmitRejection(
    s,
    'OVERWRITE_SEEN_STALE',
    '没能核对成员交回的改动：git diff 失败',
    false,
  );
  assert.equal(staleMirror.rows[0].choice, 'undecided');
  assert.equal(staleMirror.rows[0].content.status, 'idle');
  assert.equal(staleMirror.rows[1].choice, 'keepMine');
  assert.match(staleMirror.banner?.text ?? '', /没能核对成员交回的改动/);
  assert.match(staleMirror.rows[0].notice ?? '', /可能变了，或暂时没法读取/);

  // OVERWRITE_SELECTION_MISMATCH -> resets all and explains list changed
  const mismatch = applySubmitRejection(s, 'OVERWRITE_SELECTION_MISMATCH', '名单变了', false);
  assert.equal(mismatch.rows[0].choice, 'undecided');
  assert.equal(mismatch.rows[1].choice, 'undecided');
  assert.equal(mismatch.banner?.text, MISMATCH_NOTE);

  // Unsure submit -> never says 失败, says 不知道写没写成
  const unsureSubmit = applySubmitRejection(s, null, '连不上本地服务', true);
  assert.equal(unsureSubmit.banner?.kind, 'unsure');
  assert.equal(unsureSubmit.banner?.text, UNSURE_SUBMIT_NOTE);
  assert.doesNotMatch(unsureSubmit.banner?.text ?? '', /失败/);

  // Unsure read -> never says 失败, says 不知道读没读到
  const unsureRead = applyContentError(s, 'a.txt', '超时', true);
  assert.equal(unsureRead.rows[0].content.status, 'error');
  if (unsureRead.rows[0].content.status === 'error') {
    assert.equal(unsureRead.rows[0].content.message, UNSURE_READ_NOTE);
    assert.doesNotMatch(unsureRead.rows[0].content.message, /失败/);
  }
});

test('WriteBack keptByUser group renders with distinct icon, keptByUserCount, folding, and truncation note', () => {
  const wb: WriteBack = {
    id: 'wb-keep-1',
    state: 'written',
    at: 1700000000000,
    message: '已写回 1 个文件，按你的选择保留了 6 个文件。',
    files: [{ path: 'a.txt', kind: 'modified' }],
    fileCount: 1,
    keptByUser: ['k1.txt', 'k2.txt', 'k3.txt', 'k4.txt', 'k5.txt', 'k6.txt'],
    keptByUserCount: 520,
    kept: ['other.txt'],
  };
  const groups = writeBackGroups(wb);
  const keptByUser = groups.find((g) => g.key === 'keptByUser');
  assert.ok(keptByUser, 'keptByUser group must exist');
  assert.equal(keptByUser.title, '按你的选择保留了你的版本（成员的改动没有写进去）');
  assert.equal(keptByUser.count, 520);
  assert.equal(keptByUser.truncatedNote, '一共 520 个，这里列了前 6 个');

  const html = renderToStaticMarkup(React.createElement(WriteBackFileList, { writeBack: wb }));
  assert.match(html, /data-testid="wb-group-keptByUser"/);
  assert.match(html, /按你的选择保留了你的版本（成员的改动没有写进去）/);
  assert.match(html, /520 项/);
  assert.match(html, /还有 1 个/);
  assert.match(html, /一共 520 个，这里列了前 6 个/);
  assert.match(html, /data-testid="wb-group-keptByUser"[\s\S]*?data-icon="user-check"/);
  // Distinct icon silhouette from kept and files groups
  const extractSvg = (key: string) => {
    const m = html.match(new RegExp(`data-testid="wb-group-${key}"[\\s\\S]*?<svg[^>]*>([\\s\\S]*?)</svg>`));
    return m?.[1] ?? '';
  };
  assert.ok(extractSvg('keptByUser').length > 0);
  assert.notEqual(extractSvg('keptByUser'), extractSvg('kept'));
  assert.notEqual(extractSvg('keptByUser'), extractSvg('files'));
});

test('ConflictDecide SSR structure keeps confirm bar outside scrollable conflict list and source guards hold', () => {
  const html = renderToStaticMarkup(
    React.createElement(ConflictDecide, {
      preview: {
        sessionId: 's1',
        workspace: '/tmp/w',
        runId: 'run-1',
        goal: '测试',
        phase: 'REVIEWED',
        revision: 1,
        expectedSha: 'a'.repeat(40),
        reason: '冲突',
        tasks: [],
        actions: ['overwrite', 'end'],
        targetKind: 'localFolder',
        writeBack: {
          state: 'conflict',
          at: 1,
          message: '有冲突',
          conflicts: twoConflicts,
          canOverwrite: true,
        },
      },
      disabled: false,
      onClose: () => undefined,
    }),
  );

  // Confirm bar appears after the closing </ul> of conflict-list (never inside any row)
  const listStart = html.indexOf('data-testid="conflict-list"');
  const listEnd = html.indexOf('</ul>', listStart);
  const confirmBar = html.indexOf('data-testid="conflict-confirm-bar"');
  assert.ok(listStart >= 0 && listEnd > listStart && confirmBar > listEnd);

  // Source guards on ConflictDecide.tsx and conflictDecisions.ts
  const componentSrc = readFileSync(path.join(root, 'src/components/ConflictDecide.tsx'), 'utf8');
  const logicSrc = readFileSync(path.join(root, 'src/localFolder/conflictDecisions.ts'), 'utf8');
  assert.doesNotMatch(componentSrc, /dangerouslySetInnerHTML/);
  assert.doesNotMatch(componentSrc, /\bsetInterval\b/);
  assert.doesNotMatch(componentSrc, /全部用成员/);
  assert.doesNotMatch(logicSrc, /chooseAllUseMember|全部用成员/);
  // Anti-mispress guards wired in ConflictDecide.tsx
  assert.match(componentSrc, /\bagreesTo\(/);
  assert.match(componentSrc, /\buseSecondPress\(/);
  assert.match(componentSrc, /\breadFirst\b/);
  assert.match(componentSrc, /\boneClickPerBurst\b/);
  assert.match(componentSrc, /\busePressGate\(/);
});

test('browser script conflict fixtures match current kernel shape (canUseMember + publish/overwrite actions)', () => {
  const repoRoot = path.resolve(root, '../..');
  const lfSrc = readFileSync(path.join(repoRoot, 'scripts/verify-local-folder-browser.py'), 'utf8');
  const conflictBlock = lfSrc.match(/l9b_wb_conflict\s*=\s*dict\([\s\S]*?\n\s*\)/)?.[0] ?? '';
  assert.ok(conflictBlock.length > 0, 'l9b_wb_conflict block not found');
  const rows = [...conflictBlock.matchAll(/dict\(path=[^\n]+\)/g)].map((m) => m[0]);
  assert.ok(rows.length >= 2, 'l9b_wb_conflict must have conflict rows');
  for (const row of rows) {
    assert.match(row, /\bcanUseMember=(True|False)\b/, `conflict fixture row missing canUseMember: ${row}`);
  }
  const recBlock = lfSrc.match(/l9b_recoveries\s*=\s*\[[\s\S]*?\n\s*\]/)?.[0] ?? '';
  assert.match(recBlock, /actions=\['end',\s*'publish',\s*'overwrite'\]/);

  const cdSrc = readFileSync(path.join(repoRoot, 'scripts/verify-conflict-decide-browser.py'), 'utf8');
  const cdRecBlock = cdSrc.match(/mock_recoveries\s*=\s*\[[\s\S]*?\}\s*\]/)?.[0] ?? '';
  assert.match(cdRecBlock, /'actions':\s*\['end',\s*'publish',\s*'overwrite'\]/);
});

// ---------------- L9CUIR: regression & blind-spot tests ----------------

test('L9CUIR-1: reloading a decided row disables confirm with real reason, keeps biconditional with buildOverwriteDecisions, and invalid submit is never silent', async () => {
  const conflicts: ConflictEntry[] = [
    { path: 'A.txt', text: '你也改了它', canUseMember: true },
    { path: 'B.txt', text: '你也改了它', canUseMember: true },
  ];
  let s = createConflictDecideState('run-1', 1, conflicts);
  s = startContentLoad(s, 'A.txt');
  s = applyContentLoaded(s, 'A.txt', sampleContent({ path: 'A.txt', seen: SEEN_A1 }));
  s = chooseForRow(s, 'A.txt', 'useMember');
  s = chooseForRow(s, 'B.txt', 'keepMine');
  assert.ok(buildOverwriteDecisions(conflicts, s), 'ready before reload');

  // Click reload on A.txt -> status is loading -> cannot build decisions & summarizeDecisions.canConfirm must be false
  const reloading = startContentLoad(s, 'A.txt');
  assert.equal(buildOverwriteDecisions(conflicts, reloading), null);
  const sumReload = summarizeDecisions(reloading) as ReturnType<typeof summarizeDecisions> & {
    canConfirm?: boolean;
    confirmBlockedReason?: string | null;
  };
  assert.equal(sumReload.canConfirm, false, 'confirm must be disabled while any row is loading');
  assert.match(sumReload.confirmBlockedReason ?? '', /A\.txt.*正在重新读取/);

  // Even if runConflictSubmit is somehow invoked in an invalid state, it must not be silent
  let invalidNotice: string | null = null;
  let called = 0;
  const preview: RecoveryPreview = {
    sessionId: 's1', workspace: '/tmp/w', runId: 'run-1', goal: '测试', phase: 'REVIEWED', revision: 1,
    expectedSha: 'a'.repeat(40), reason: '冲突', tasks: [], actions: ['overwrite', 'end'], targetKind: 'localFolder',
    writeBack: { state: 'conflict', at: 1, message: '有冲突', conflicts, canOverwrite: true },
  };
  const outcome = await runConflictSubmit({
    conflicts,
    state: reloading,
    preview,
    confirmRecovery: async () => { called += 1; return { ok: true }; },
    onClose: () => assert.fail('must not close'),
    onRejected: () => assert.fail('must not reject'),
    onNotSubmitted: () => assert.fail('must not call onNotSubmitted'),
    onDetached: () => assert.fail('must not detach'),
    onInvalid: (notice: string) => { invalidNotice = notice; },
  });
  assert.equal(outcome, 'invalid');
  assert.equal(called, 0);
  assert.ok(invalidNotice && String(invalidNotice).length > 0, 'invalid path must notify user truthfully');
  assert.match(String(invalidNotice), /没有提交/);
  assert.doesNotMatch(String(invalidNotice), /失败/);

  // Read error on A.txt -> resets useMember to undecided -> confirm disabled with truthful reason
  const failed = applyContentError(reloading, 'A.txt', '权限不足', false);
  assert.equal(buildOverwriteDecisions(conflicts, failed), null);
  const sumFailed = summarizeDecisions(failed) as ReturnType<typeof summarizeDecisions> & {
    canConfirm?: boolean;
    confirmBlockedReason?: string | null;
  };
  assert.equal(sumFailed.canConfirm, false);
  assert.match(sumFailed.confirmBlockedReason ?? '', /A\.txt.*读取失败/);

  // Unsure read error on A.txt -> must NOT say 失败
  const unsureFailed = applyContentError(reloading, 'A.txt', '超时', true);
  const sumUnsure = summarizeDecisions(unsureFailed) as ReturnType<typeof summarizeDecisions> & {
    canConfirm?: boolean;
    confirmBlockedReason?: string | null;
  };
  assert.equal(sumUnsure.canConfirm, false);
  assert.doesNotMatch(sumUnsure.confirmBlockedReason ?? '', /失败/);
  assert.match(sumUnsure.confirmBlockedReason ?? '', /A\.txt/);

  // Content changed on reload -> choice invalidated -> confirm disabled with reason mentioning A.txt
  const changed = applyContentLoaded(reloading, 'A.txt', sampleContent({ path: 'A.txt', seen: SEEN_A2 }));
  assert.equal(buildOverwriteDecisions(conflicts, changed), null);
  const sumChanged = summarizeDecisions(changed) as ReturnType<typeof summarizeDecisions> & {
    canConfirm?: boolean;
    confirmBlockedReason?: string | null;
  };
  assert.equal(sumChanged.canConfirm, false);
  assert.match(sumChanged.confirmBlockedReason ?? '', /A\.txt/);
});

test('L9CUIR-2: two >240-char paths differing only in the middle render distinct full paths equal to wholePath', () => {
  const prefix = 'a/'.repeat(65); // 130 chars
  const suffix = '/z.txt'.padStart(130, 'b'); // 130 chars
  const p1 = `${prefix}MIDDLE_ONE${suffix}`;
  const p2 = `${prefix}MIDDLE_TWO${suffix}`;
  assert.notEqual(p1, p2);
  assert.equal(shownPath(p1), shownPath(p2), 'precondition: shownPath would collide');
  assert.notEqual(wholePath(p1), wholePath(p2));

  const html = renderToStaticMarkup(
    React.createElement(ConflictDecide, {
      preview: {
        sessionId: 's1', workspace: '/w', runId: 'run-long', goal: 'g', phase: 'REVIEWED', revision: 1,
        expectedSha: 'a'.repeat(40), reason: 'r', tasks: [], actions: ['overwrite'], targetKind: 'localFolder',
        writeBack: {
          state: 'conflict', at: 1, message: 'm', canOverwrite: true,
          conflicts: [
            { path: p1, text: '你也改了它', canUseMember: true },
            { path: p2, text: '你也改了它', canUseMember: true },
          ],
        },
      },
      disabled: false,
      onClose: () => undefined,
    }),
  );
  const matches = [...html.matchAll(/data-testid="conflict-row-path"[^>]*>([^<]+)<\/bdi>/g)].map((m) => m[1]);
  assert.equal(matches.length, 2);
  assert.notEqual(matches[0], matches[1], 'two distinct >240-char paths must not render identically');
  assert.equal(matches[0], wholePath(p1));
  assert.equal(matches[1], wholePath(p2));
});

test('L9CUIR-4: ARIA attributes (aria-expanded/aria-controls, full-path aria-label on row buttons, aria-live="polite", focusable section)', () => {
  const longPath = 'seg/'.repeat(65) + 'UNIQUE_MIDDLE/' + 'end.txt'.padStart(60, 'x');
  const html = renderToStaticMarkup(
    React.createElement(ConflictDecide, {
      preview: {
        sessionId: 's1', workspace: '/w', runId: 'run-a11y', goal: 'g', phase: 'REVIEWED', revision: 1,
        expectedSha: 'a'.repeat(40), reason: 'r', tasks: [], actions: ['overwrite'], targetKind: 'localFolder',
        writeBack: {
          state: 'conflict', at: 1, message: 'm', canOverwrite: true,
          conflicts: [
            { path: 'a.txt', text: '你也改了它', canUseMember: true },
            { path: longPath, text: '你也改了它', canUseMember: true },
          ],
        },
      },
      disabled: false,
      onClose: () => undefined,
    }),
  );
  // Section is focusable (-1) with accessible name
  assert.match(html, /<section[^>]*tabindex="-1"[^>]*aria-label="处理冲突的文件"/);
  // Progress count and confirm summary have aria-live="polite" (never assertive)
  assert.match(html, /data-testid="conflict-progress-count"[^>]*aria-live="polite"|aria-live="polite"[^>]*data-testid="conflict-progress-count"/);
  assert.match(html, /data-testid="conflict-confirm-summary"[^>]*aria-live="polite"|aria-live="polite"[^>]*data-testid="conflict-confirm-summary"/);
  assert.doesNotMatch(html, /aria-live="assertive"/);
  // View buttons have aria-expanded and aria-controls, and row buttons carry full file path in aria-label
  assert.match(html, /data-testid="conflict-view-btn"[^>]*aria-expanded="false"/);
  assert.match(html, /data-testid="conflict-view-btn"[^>]*aria-controls="[^"]+"/);
  const fullLong = wholePath(longPath);
  for (const tid of ['conflict-view-btn', 'conflict-keep-mine-btn', 'conflict-use-member-btn']) {
    const tags = [...html.matchAll(new RegExp(`<button[^>]*data-testid="${tid}"[^>]*>`, 'g'))].map((m) => m[0]);
    assert.equal(tags.length, 2, `${tid} must appear twice`);
    assert.ok(tags[0].includes('aria-label=') && tags[0].includes('a.txt'), `${tid}[0] aria-label must include a.txt: ${tags[0]}`);
    assert.ok(tags[1].includes('aria-label=') && tags[1].includes(fullLong), `${tid}[1] aria-label must include full >240-char path`);
  }
});

test('L9CUIR-5 (M9): when two rows chose useMember and OVERWRITE_SEEN_STALE names only one, only the named row resets and collapses while the other stays useMember', () => {
  let s = createConflictDecideState('run-1', 1, twoConflicts);
  s = applyContentLoaded(startContentLoad(s, 'a.txt'), 'a.txt', sampleContent({ path: 'a.txt', seen: SEEN_A1 }));
  s = applyContentLoaded(startContentLoad(s, 'dir/b.txt'), 'dir/b.txt', sampleContent({ path: 'dir/b.txt', seen: SEEN_B1 }));
  s = chooseForRow(s, 'a.txt', 'useMember');
  s = chooseForRow(s, 'dir/b.txt', 'useMember');

  const afterStale = applySubmitRejection(
    s,
    'OVERWRITE_SEEN_STALE',
    '以下 1 个文件在你看过之后又变了（或暂时没法读取），请重新查看再决定：\n- a.txt',
    false,
  );
  // Only a.txt resets and collapses
  assert.equal(afterStale.rows[0].choice, 'undecided');
  assert.equal(afterStale.rows[0].seenForChoice, null);
  assert.equal(afterStale.rows[0].content.status, 'idle');
  // dir/b.txt remains useMember with its loaded content and seen intact
  assert.equal(afterStale.rows[1].choice, 'useMember');
  assert.equal(afterStale.rows[1].seenForChoice, SEEN_B1);
  assert.equal(afterStale.rows[1].content.status, 'loaded');
});

test('L9CUIR-6: Q1/Q2/Q6 attack cases (case mismatch, extra/missing conflict, truncated/binary/sensitive/unreadable/load-error, 422/500/RECOVERY_CONFLICT)', () => {
  const conflicts: ConflictEntry[] = [
    { path: 'A.txt', text: '你也改了它', canUseMember: true },
    { path: 'B.txt', text: '你也改了它', canUseMember: true },
  ];
  let s = createConflictDecideState('run-1', 1, conflicts);
  s = applyContentLoaded(startContentLoad(s, 'A.txt'), 'A.txt', sampleContent({ path: 'A.txt', seen: SEEN_A1 }));
  s = chooseForRow(s, 'A.txt', 'useMember');
  s = chooseForRow(s, 'B.txt', 'keepMine');

  // Case mismatch, extra, missing -> rejected (null)
  const caseDiff: ConflictEntry[] = [
    { path: 'a.txt', text: '你也改了它', canUseMember: true },
    { path: 'B.txt', text: '你也改了它', canUseMember: true },
  ];
  assert.equal(buildOverwriteDecisions(caseDiff, s), null);
  assert.equal(buildOverwriteDecisions([...conflicts, { path: 'D.txt', text: '你也改了它', canUseMember: true }], s), null);
  assert.equal(buildOverwriteDecisions([conflicts[0]], s), null);
  const synced = syncConflictScope(s, 'run-1', 1, caseDiff);
  assert.equal(summarizeDecisions(synced).decided, 0);

  // Truncated / sensitive / load error
  const trunc = sampleContent({
    path: 'A.txt', seen: SEEN_A1,
    user: { status: 'present', size: 100000, content: 'x'.repeat(100), truncated: true, reason: null },
  });
  assert.equal(hasIncompleteDisplay(trunc), true);
  const sens = sampleContent({
    path: 'A.txt', seen: SEEN_A1,
    user: { status: 'present', size: 32, content: null, truncated: false, reason: '这类文件的内容不在这里显示，请在你的文件夹里打开看' },
    member: { status: 'present', size: 36, content: null, truncated: false, reason: '这类文件的内容不在这里显示，请在你的文件夹里打开看' },
  });
  assert.equal(hasIncompleteDisplay(sens), true);

  // 422 / 500 keep decisions; RECOVERY_CONFLICT resets all
  const s422 = applySubmitRejection(s, null, '参数校验未通过 (422)', false);
  assert.equal(s422.banner?.kind, 'error');
  assert.equal(s422.rows[0].choice, 'useMember');
  assert.equal(s422.rows[1].choice, 'keepMine');

  const s500 = applySubmitRejection(s, 'INTERNAL_ERROR', '本地服务处理时出错了', false);
  assert.equal(s500.banner?.kind, 'error');
  assert.equal(s500.rows[0].choice, 'useMember');

  const sRec = applySubmitRejection(s, 'RECOVERY_CONFLICT', '现场已变化', false);
  assert.equal(sRec.banner?.kind, 'warning');
  assert.equal(summarizeDecisions(sRec).decided, 0);
});
