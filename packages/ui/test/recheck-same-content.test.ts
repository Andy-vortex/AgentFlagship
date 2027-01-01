// "Check again" while a confirmation is open (CDSIG4). What the confirmation covers did not change: no word of a change, and
// no new cooling because of the answer. What did change: both. The press on "check again" itself is a press, and no press
// agrees to anything within SEEN of the one before it: until then the button says 「请稍候」, whatever the answer holds and
// however soon it comes. That is counted from that press, not from the answer.
import assert from 'node:assert/strict';
import { join } from 'node:path';
import { after, test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import React from 'react';
import type { RecoveryPreview } from '@agent-office/shared';
import { PageEvent, installGuardClock, openMiniPage, settle, type PageElement } from './fixtures/miniPage.ts';

const uiRoot = fileURLToPath(new URL('../', import.meta.url));
if (!('localStorage' in globalThis)) {
  Object.defineProperty(globalThis, 'localStorage', {
    configurable: true, writable: true, value: { getItem: () => null, setItem() {}, removeItem() {}, clear() {} },
  });
}
const { createServer } = await import(pathToFileURL(join(uiRoot, 'node_modules/vite/dist/node/index.js')).href);
const vite = await createServer({
  root: uiRoot, configFile: false, logLevel: 'error', esbuild: { jsx: 'automatic' },
  server: { middlewareMode: true, hmr: false, watch: null }, optimizeDeps: { noDiscovery: true, include: [] },
});
after(() => vite.close());
// Before there is a page: the store would draw its theme on it.
const { useOfficeStore } = await vite.ssrLoadModule('/src/store/useOfficeStore.ts');
const { apiClient } = await vite.ssrLoadModule('/src/api/client.ts');
const { document } = openMiniPage();
const guard = installGuardClock(document);
// Here buttons go off and on again under the eye of pressOrigin.ts. A browser names a button that is off like any other one
// (looked up in Chromium); the page above has nothing there, which would count as covered and start the time anew.
const nothingUnderOff = document.elementFromPoint.bind(document);
document.elementFromPoint = (x: number, y: number) =>
  document.documentElement.querySelectorAll('[data-agrees-to]').find((el) => {
    const b = el.getBoundingClientRect();
    return x >= b.left && x <= b.right && y >= b.top && y <= b.bottom;
  }) ?? nothingUnderOff(x, y);
const { createRoot } = await import('react-dom/client');
const { SEEN } = await vite.ssrLoadModule('/src/components/pressOrigin.ts');
const { RecoveryPanel } = await vite.ssrLoadModule('/src/components/RecoveryPanel.tsx');

const FRAME = 16;
const REASON = '成员「Codex」现在的职位只允许修改 docs/**，不能改这些文件';
/** As the kernel answers for a folder of the user, with every field that the confirmation draws or signs. */
const base: RecoveryPreview = {
  sessionId: 's1', workspace: '/w', runId: 'run_same', goal: '目标', phase: 'REVIEWED', revision: 1, expectedSha: 'a'.repeat(40),
  reason: '已验收', tasks: [], actions: ['publish', 'end'], targetKind: 'localFolder', shown: 'shown-1', candidateBranch: 'office/a',
  unfinished: '还差一点', positionNotice: [{ taskId: 't1', files: ['a.txt', 'b.txt'], reason: REASON }],
};
const conflicted: RecoveryPreview = {
  ...base, runId: 'run_same_conflict', actions: ['overwrite', 'end'],
  writeBack: { id: 'w1', state: 'conflict', at: 1, message: '有冲突', canOverwrite: true, conflicts: [{ path: 'a.txt', text: '你也改了它', canUseMember: true }] },
} as RecoveryPreview;

const button = (label: string) => {
  const found = document.documentElement.querySelectorAll('button').find((b) => b.textContent.trim() === label);
  assert.ok(found, `no button 「${label}」`);
  return found;
};
/** A press with the mouse far from the confirmation, as the one on 「重新核对」 is. */
const pressAt = (el: PageElement) => {
  const at = { button: 0, pointerType: 'mouse', clientX: 700, clientY: 700, screenX: 700, screenY: 700, width: 1, height: 1, timeStamp: performance.now() };
  el.dispatchEvent(new PageEvent('pointerdown', at));
  el.dispatchEvent(new PageEvent('pointerup', at));
  el.dispatchEvent(new PageEvent('click', { ...at, detail: 1 }));
};

/** Opens the confirmation of `first`, with its cooling over. `recheck` presses 「重新核对」 and answers `ms` later. */
async function opened(first: RecoveryPreview, body: (at: {
  yes: PageElement; cooling: () => boolean; says: () => boolean;
  recheck: (answer: RecoveryPreview, ms: number) => Promise<void>;
}) => Promise<void>) {
  const list = apiClient.listRecoveries;
  useOfficeStore.setState({
    wsStatus: 'connected', recoveryLoading: false, recoveryPending: null, recoveriesKnown: true, deliveries: [], recoveries: [first],
    activeSession: { id: 's1', workspacePath: '/w' },
  });
  const container = document.createElement('div');
  document.body.appendChild(container);
  const app = createRoot(container as unknown as Element);
  try {
    app.render(React.createElement(RecoveryPanel));
    await settle();
    const overwrite = first.actions.includes('overwrite');
    pressAt(button(overwrite ? '处理冲突的文件' : '写回文件夹'));
    await settle();
    if (overwrite) { pressAt(document.querySelector('[data-testid="conflict-keep-mine-btn"]')!); await settle(); }
    await guard.ready();
    const yes = document.querySelector(`[data-testid="${overwrite ? 'conflict' : 'recovery'}-confirm-submit"]`)!;
    const cooling = () => yes.getAttribute('aria-disabled') === 'true';
    const says = () => Boolean(document.querySelector(`[data-testid="${overwrite ? 'conflict' : 'recovery'}-not-meant"]`));
    assert.equal(yes.hasAttribute('disabled') || cooling(), false, 'ready before the check');
    await body({
      yes, cooling, says,
      recheck: async (answer, ms) => {
        let send: () => void = () => {};
        // Read from text, as every answer is: nothing of it is an object the page had before.
        apiClient.listRecoveries = () => new Promise((done) => { send = () => done(JSON.parse(JSON.stringify({ recoveries: [answer], deliveries: [] }))); });
        pressAt(button('重新核对'));
        await settle();
        assert.equal(yes.hasAttribute('disabled'), true, 'off while it is being checked');
        for (let t = 0; t < ms; t += FRAME) guard.tick(FRAME);
        await settle();
        send();
        await settle();
        assert.equal(yes.hasAttribute('disabled'), false, 'on again with the answer');
      },
    });
  } finally {
    apiClient.listRecoveries = list;
    app.unmount();
    await settle();
    document.body.removeChild(container);
  }
}

for (const [what, first] of [['recovery', base], ['conflict', conflicted]] as const) {
  test(`${what}: the same answer, five times, once the press on 重新核对 is long enough ago: never cools again, never says that something changed`, async () => {
    await opened(first, async ({ cooling, says, recheck }) => {
      for (let n = 0; n < 5; n++) {
        await recheck(first, SEEN + 50);
        for (let frame = 0; frame < 5; frame++) {
          assert.equal(cooling(), false, `check ${n}, frame ${frame}`);
          guard.tick(FRAME);
          await settle();
        }
        assert.equal(says(), false);
      }
    });
  });

  test(`${what}: the same answer at once: only the half second after the press on 重新核对 itself is waited for, not one after the answer`, async () => {
    await opened(first, async ({ cooling, says, recheck }) => {
      const pressed = performance.now();
      await recheck(first, 200);
      assert.equal(cooling(), true, 'a press right after another one agrees to nothing, and the button says so');
      assert.equal(says(), false);
      while (performance.now() - pressed < SEEN) { assert.equal(cooling(), true); guard.tick(FRAME); await settle(); }
      guard.tick(FRAME);
      await settle();
      assert.equal(cooling(), false, 'over SEEN after the press: the answer 200 ms later started nothing');
      assert.equal(says(), false);
    });
  });
}

test('recovery: an answer that differs in one thing the confirmation covers cools again and says so, whichever it is', async () => {
  const notice = base.positionNotice![0];
  const others: [string, Partial<RecoveryPreview>][] = [
    ['shown', { shown: 'shown-2' }], ['expectedSha', { expectedSha: 'b'.repeat(40) }], ['targetKind', { targetKind: undefined }],
    ['goal', { goal: '别的目标' }], ['candidateBranch', { candidateBranch: 'office/b' }], ['unfinished', { unfinished: '还差两点' }],
    ['notice reason', { positionNotice: [{ ...notice, reason: `${REASON}了` }] }], ['notice files', { positionNotice: [{ ...notice, files: ['a.txt'] }] }],
  ];
  for (const [what, other] of others) {
    await opened(base, async ({ cooling, says, recheck }) => {
      await recheck({ ...base, ...other }, SEEN + 50);
      assert.equal(cooling(), true, `${what}: cools`);
      assert.equal(says(), true, `${what}: says so`);
    });
  }
});

test('recovery: what is not what the confirmation covers (order of the names, blanks around a text, the line of the card) changes nothing', async () => {
  const notice = base.positionNotice![0];
  await opened(base, async ({ cooling, says, recheck }) => {
    await recheck({ ...base, positionNotice: [{ ...notice, files: [...notice.files].reverse(), reason: ` ${REASON} ` }], goal: ' 目标', reason: '已验收，又核对过' }, SEEN + 50);
    for (let frame = 0; frame < 5; frame++) { assert.equal(cooling(), false, `frame ${frame}`); guard.tick(FRAME); await settle(); }
    assert.equal(says(), false);
  });
});

test('conflict: while a decided file is read again the button is off, and what it agrees to stays the same once it is read', async () => {
  const read = apiClient.conflictContent;
  let send: () => void = () => {};
  const side = { status: 'present', size: 2, content: 'x\n', truncated: false, reason: null };
  apiClient.conflictContent = () => new Promise((done) => { send = () => done({
    path: 'a.txt', conflictReason: '你也改了它', canUseMember: true, seen: 'seen-1', seenUnavailableReason: null, user: side, member: side,
  }); });
  try {
    await opened(conflicted, async ({ yes, says }) => {
      const name = yes.getAttribute('data-agrees-to');
      pressAt(document.querySelector('[data-testid="conflict-view-btn"]')!);
      await settle();
      assert.equal(yes.hasAttribute('disabled'), true, 'off while the file is read');
      assert.match(document.querySelector('[data-testid="conflict-confirm-summary"]')!.textContent, /正在重新读取/);
      send();
      await settle();
      assert.equal(yes.hasAttribute('disabled'), false);
      assert.equal(yes.getAttribute('data-agrees-to'), name);
      assert.equal(says(), false);
    });
  } finally {
    apiClient.conflictContent = read;
  }
});
