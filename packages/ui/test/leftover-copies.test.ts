// L13b: 设置 → 关于与更新 tells which internal copies are left over, what was found in them and what was deleted, and lets the
// user decide. The real component on the small page of fixtures/miniPage.ts.
import assert from 'node:assert/strict';
import { join } from 'node:path';
import { after, test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import React from 'react';
import type { LocalCopyCheck, LocalLeftover, LocalLeftovers } from '@agent-office/shared';
import { PageEvent, User, openMiniPage } from './fixtures/miniPage.ts';
import { installFakeClock } from './fixtures/fakeClock.ts';

const root = fileURLToPath(new URL('../', import.meta.url));
const { createServer } = await import(pathToFileURL(join(root, 'node_modules/vite/dist/node/index.js')).href);
const vite = await createServer({
  root, configFile: false, logLevel: 'error', esbuild: { jsx: 'automatic' },
  server: { middlewareMode: true, hmr: false, watch: null }, optimizeDeps: { noDiscovery: true, include: [] },
});
const { document } = openMiniPage();
// The small page has none; nothing here takes the focused control away while the question is open.
Object.assign(globalThis, { MutationObserver: class { observe() {} disconnect() {} } });
const { createRoot } = await import('react-dom/client');
const { LeftoverCopies, LEFTOVER_INTRO, HALF_TEXT, CLEARED_NOTE } = await vite.ssrLoadModule('/src/components/LeftoverCopies.tsx');
const { WAY_OUT, NOT_MOVED, NOTHING_FOUND, LOOKING_TEXT, LAST_LOOK_TEXT, DELETING_TEXT } = await vite.ssrLoadModule('/src/components/CopyCheck.tsx');
const { kernelHttpError } = await vite.ssrLoadModule('/src/api/errors.ts');
const { useCopyProgress } = await vite.ssrLoadModule('/src/localFolder/progress.ts');
const { STOPPED_TEXT } = await vite.ssrLoadModule('/src/localFolder/model.ts');
const clock = installFakeClock();
const settle = () => clock.flush();
after(async () => { clock.restore(); await vite.close(); });

const NONE: LocalLeftovers = { checkedAt: 1, problem: null, copies: [], cleared: [] };
const BRANCH = { kind: 'branches', text: '有 1 个分支上的改动没有并进主线：agentoffice/run-x' };
const TREE = { kind: 'workTree', text: '还有成员的工作目录连着这一份', detail: 'C:\\tmp\\agentoffice-run-1\\checkout' };
const KEPT: LocalLeftover = {
  name: '0123456789ab', path: 'D:\\data\\local\\0123456789ab', state: 'checked', since: 7, why: null, found: [BRANCH, TREE], files: 3, bytes: 2048, checkedAt: 9,
};
const LAST = '如果那个文件夹已经不在了，这可能是这些文件的最后一份：里面有 3 个文件，存在 D:\\data\\local\\0123456789ab。';
const check = (more: Partial<LocalCopyCheck> = {}): LocalCopyCheck =>
  ({ digest: 'd1', path: KEPT.path, files: 3, bytes: 2048, found: [BRANCH, TREE], about: [LAST], folder: null, changed: false, ...more });
const asks = (more: Partial<LocalCopyCheck> = {}) => kernelHttpError(409, { error: '还没有删，请先看清楚。', code: 'LOCAL_PROJECT_UNMERGED', check: check(more) }, '');

type Remove = (name: string, seen?: string) => Promise<{ ok: true }>;
async function shown(answers: LocalLeftovers | (() => LocalLeftovers), remove: Remove, run: (at: Element) => Promise<void>, cancel: (id: string) => Promise<unknown> = no) {
  const container = document.createElement('div');
  document.body.appendChild(container);
  const app = createRoot(container as unknown as Element);
  const api = { list: async () => (typeof answers === 'function' ? answers() : answers), remove, cancel };
  app.render(React.createElement(LeftoverCopies, { api }));
  await settle();
  try { await run(container as unknown as Element); } finally { app.unmount(); await settle(); document.body.removeChild(container); }
}
const no = async (): Promise<{ ok: true }> => { throw new Error('not asked for'); };
/** In the list, or in the box of the question, which is not inside it. */
const by = (at: Element, id: string) => (at.querySelector(`[data-testid="${id}"]`) ?? document.body.querySelector(`[data-testid="${id}"]`)) as HTMLElement | null;
const focused = () => (document.activeElement as unknown as Element)?.getAttribute('data-testid');
const user = new User(settle);
/** Clicks where the pointer is. */
const press = (at: Element, id: string, nth = 1) => user.mouse(by(at, id) as never, nth);
let place = 0;
/** Goes there first, away from wherever it was. */
const go = async (at: Element, id: string) => { await user.move(place += 100, 0); await press(at, id); };
/** Matches `UNREAD_MS` in `src/components/CopyCheck.tsx` (not exported). */
const UNREAD_MS = 500;
/** Matches the `setTimeout(() => setFresh(false), 500)` backdrop guard in `src/components/LeftoverCopies.tsx`. */
const BACKDROP_GUARD_MS = 500;
/** As long as it takes until a question that came up can be answered with a yes. */
const read = () => clock.advance(UNREAD_MS + 20);
const goLater = async (at: Element, id: string) => { await read(); await go(at, id); };
/** Refuses everything but the digest of what it just told; records what it was asked. */
function kernel(told: Array<Partial<LocalCopyCheck>>) {
  const asked: Array<string | undefined> = [];
  let now = -1;
  const remove: Remove = async (_, seen) => {
    asked.push(seen);
    if (seen !== undefined && now >= 0 && seen === (told[now].digest ?? 'd1') && now === told.length - 1) return { ok: true };
    now = Math.min(now + 1, told.length - 1);
    throw asks(told[now]);
  };
  return { asked, remove };
}

test('nothing is shown while there is nothing to tell', async () => {
  await shown(NONE, no, async at => assert.equal(at.textContent, ''));
});

test('each copy tells its place, its size, since when it has no project and what was found in it', async () => {
  const unchecked: LocalLeftover = { ...KEPT, name: 'ffffffffffff', state: 'unchecked', why: '有程序正在用它', found: [], files: null, bytes: null, checkedAt: null };
  const nothing: LocalLeftover = { ...KEPT, name: 'eeeeeeeeeeee', found: [] };
  const half: LocalLeftover = { ...KEPT, name: '0123456789ab.deleting', state: 'half', why: '还有内容没删掉', found: [] };
  const cleared = [{ path: 'D:\\data\\local\\aaaaaaaaaaaa', bytes: 1024, why: '你在设置里删除的；当时没有查到只在这一份里才有的东西', at: 5 }];
  await shown({ ...NONE, copies: [KEPT, unchecked, nothing, half], cleared }, no, async at => {
    const text = at.textContent ?? '';
    const parts = [KEPT.path, BRANCH.text, TREE.text, TREE.detail, '2 KB', '3 个文件', '查过里面有什么', '还没能查里面有什么', '没能查的原因：有程序正在用它', '大小还没算过',
      '删到一半停下了，还剩一部分', '停下的原因：还有内容没删掉', HALF_TEXT, WAY_OUT, '已经删掉的（1）', CLEARED_NOTE, cleared[0].path, cleared[0].why, '1 KB', '上次检查：', '起没有项目在用', NOTHING_FOUND];
    for (const part of parts) assert.ok(text.includes(part), `${part} in ${text}`);
    // Told by words and by a sign, not by a colour.
    for (const copy of at.querySelectorAll('[data-testid="leftover-copy"]')) assert.ok(copy.querySelector('svg'), copy.textContent ?? '');
  });
  // Nothing is said to be deleted by itself; what the copied-out folder brings along is; and so is how many are kept.
  assert.match(LEFTOVER_INTRO, /软件不会自己删它们/);
  assert.match(WAY_OUT, /core\.hooksPath.*user\.name.*user\.email/);
  assert.match(CLEARED_NOTE, /最近 50 份/);
});

test('when nobody can tell which copies have no project, that is said with its reason', async () => {
  await shown({ ...NONE, problem: '项目登记读不完整' }, no, async at => {
    assert.ok(by(at, 'leftover-problem'), 'it is told');
    assert.equal(by(at, 'leftover-problem')!.getAttribute('role'), 'alert');
    assert.ok(by(at, 'leftover-problem')!.textContent!.includes('项目登记读不完整'));
  });
});

test('deleting first tells what is in it, with the focus on the no, and then deletes just that', async () => {
  const { asked, remove } = kernel([{}]);
  let left = [KEPT];
  await shown(() => ({ ...NONE, copies: left }), async (name, seen) => { const done = await remove(name, seen); left = []; return done; }, async at => {
    await go(at, 'leftover-remove');
    assert.deepEqual(asked, [undefined], 'the first press only asks');
    const question = by(at, 'leftover-question')!.textContent!;
    for (const part of ['里面查到 2 类别处可能没有的东西', BRANCH.text, TREE.detail, LAST, KEPT.path, '3 个文件']) assert.ok(question.includes(part), `${part} in ${question}`);
    assert.equal(focused(), 'leftover-keep');
    assert.equal(by(at, 'leftover-remove-yes')!.textContent, '里面的东西不要了，删除');
    assert.doesNotMatch(by(at, 'leftover-remove-yes')!.getAttribute('class') ?? '', /btn-primary/);
    await go(at, 'leftover-keep');
    assert.deepEqual([!!by(at, 'leftover-remove-yes'), asked.length], [false, 1]);
    // The next time it is asked from the beginning.
    await go(at, 'leftover-remove');
    await goLater(at, 'leftover-remove-yes');
    assert.deepEqual(asked, [undefined, undefined, 'd1']);
    assert.deepEqual([at.textContent, !!by(at, 'leftover-question')], ['', false]);
  });
});

test('a second click at the same place deletes nothing, however late it comes', async () => {
  const { asked, remove } = kernel([{}]);
  await shown({ ...NONE, copies: [KEPT] }, remove, async at => {
    await go(at, 'leftover-remove');
    await press(at, 'leftover-remove-yes', 2);
    // So late that the browser takes it for a click of its own.
    await clock.advance(700);
    await press(at, 'leftover-remove-yes');
    await press(at, 'leftover-remove-yes');
    assert.deepEqual(asked, [undefined]);
    assert.equal(by(at, 'copy-not-moved')!.textContent, NOT_MOVED);
    // A hand that trembles has not been anywhere else.
    await user.move(place + 5, 5);
    await press(at, 'leftover-remove-yes');
    assert.deepEqual(asked, [undefined]);
    // Away and back again.
    await user.move(place + 300, 0);
    await user.move(place, 0);
    await press(at, 'leftover-remove-yes');
    assert.deepEqual(asked, [undefined, 'd1']);
  });
});

test('a key that is held, or pressed while another one is down, deletes nothing', async () => {
  const { asked, remove } = kernel([{}]);
  await shown({ ...NONE, copies: [KEPT] }, remove, async at => {
    by(at, 'leftover-remove')!.focus();
    await user.down('Enter');
    assert.deepEqual([asked.length, focused()], [1, 'leftover-keep']);
    for (const says of [true, false]) await user.keep('Enter', says);
    assert.ok(by(at, 'leftover-remove-yes'), 'the key that asked does not answer as well, not even with a no');
    await read();
    by(at, 'leftover-remove-yes')!.focus();
    for (const says of [true, false]) await user.keep('Enter', says);
    await user.up('Enter');
    assert.deepEqual([asked.length, !!by(at, 'leftover-remove-yes')], [1, true]);
    // Space went down on the no and is still down.
    by(at, 'leftover-keep')!.focus();
    await user.down(' ');
    by(at, 'leftover-remove-yes')!.focus();
    await user.tap('Enter');
    assert.equal(asked.length, 1);
    await user.up(' ');
    // A press of its own is a yes.
    await user.tap('Enter');
    assert.deepEqual(asked, [undefined, 'd1']);
  });
});

test('a copy that changed meanwhile is told anew, and the yes is for the new list', async () => {
  const { asked, remove } = kernel([{}, { digest: 'd2', changed: true, found: [BRANCH, TREE, { kind: 'files', text: '有 1 个文件没有记录过：论文.txt' }] }]);
  await shown({ ...NONE, copies: [KEPT] }, remove, async at => {
    await go(at, 'leftover-remove');
    await goLater(at, 'leftover-remove-yes');
    assert.ok(by(at, 'copy-changed'), at.textContent ?? '');
    assert.ok(by(at, 'leftover-question')!.textContent!.includes('论文.txt'));
    assert.equal(focused(), 'leftover-keep');
    await read();
    await press(at, 'leftover-remove-yes');
    assert.deepEqual(asked, [undefined, 'd1'], 'the hand is where it said yes to the old list');
    await goLater(at, 'leftover-remove-yes');
    assert.deepEqual(asked, [undefined, 'd1', 'd2']);
  });
});

test('nothing found is said as that, and one whose deletion was stopped is asked about again', async () => {
  const about = [NOTHING_FOUND, LAST];
  await shown({ ...NONE, copies: [KEPT] }, kernel([{ found: [], about }]).remove, async at => {
    await go(at, 'leftover-remove');
    assert.ok(by(at, 'leftover-question')!.textContent!.includes(NOTHING_FOUND));
  });
  const { asked, remove } = kernel([{}]);
  await shown({ ...NONE, copies: [{ ...KEPT, state: 'half' }] }, remove, async at => {
    assert.equal(by(at, 'leftover-remove')!.textContent, '删除…');
    assert.ok(at.textContent!.includes(HALF_TEXT) && HALF_TEXT.includes('不会自己接着删'));
    await go(at, 'leftover-remove');
    assert.deepEqual([asked, !!by(at, 'leftover-question')], [[undefined], true]);
    await goLater(at, 'leftover-remove-yes');
    assert.deepEqual(asked, [undefined, 'd1']);
  });
});

test('a copy that cannot be deleted now says why in words, what the system said is unfolded, and nothing is given up', async () => {
  const asked: unknown[] = [];
  const remove = async (_: string, seen?: string): Promise<{ ok: true }> => {
    asked.push(seen);
    throw kernelHttpError(409, { error: '这一份现在不能删：有程序正在用它。', code: 'LOCAL_PROJECT_IN_USE', details: 'os error 32' }, '');
  };
  await shown({ ...NONE, copies: [KEPT] }, remove, async at => {
    await go(at, 'leftover-remove');
    const said = by(at, 'leftover-error')!.textContent!;
    assert.ok(said.includes('有程序正在用它') && !said.includes('os error'), said);
    assert.ok(by(at, 'leftover-question')!.textContent!.includes('os error 32'));
    await go(at, 'leftover-keep');
    await go(at, 'leftover-remove');
    assert.deepEqual([asked, !!by(at, 'leftover-remove-yes')], [[undefined, undefined], false], 'there is nothing to say yes to');
  });
});

const OTHER: LocalLeftover = { ...KEPT, name: 'bbbbbbbbbbbb', path: 'D:\\data\\local\\bbbbbbbbbbbb' };
/** Answers when told to. */
function slow() {
  const asked: Array<[string, string | undefined]> = [];
  let end = { resolve: (_: { ok: true }) => {}, reject: (_: unknown) => {} };
  const remove: Remove = (name, seen) => { asked.push([name, seen]); return new Promise((resolve, reject) => { end = { resolve, reject }; }); };
  return { asked, remove, answer: async () => { end.resolve({ ok: true }); await settle(); }, refuse: async (why: unknown) => { end.reject(why); await settle(); } };
}
const progress = async (step: 'looking' | 'deleting', files: number, total: number | null = null) => {
  useCopyProgress.getState().receive({ type: 'LOCAL_COPY_PROGRESS', id: KEPT.name, step, files, total });
  await settle();
};

test('one question at a time, in a box of its own: a click beside it is a no, and never the yes to another copy', async () => {
  const { asked, remove } = kernel([{}]);
  await shown({ ...NONE, copies: [KEPT, OTHER] }, remove, async at => {
    const [first, second] = at.querySelectorAll('[data-testid="leftover-remove"]') as unknown as HTMLButtonElement[];
    await user.move(place += 100, 0);
    await user.mouse(first as never);
    const box = by(at, 'leftover-question')!;
    assert.deepEqual([box.getAttribute('role'), box.getAttribute('aria-modal'), at.contains(box)], ['dialog', 'true', false], 'not in the list');
    assert.ok(box.textContent!.includes(KEPT.path) && !box.textContent!.includes(OTHER.path));
    assert.ok([first, second].every(one => one.hasAttribute('disabled')), 'no other one can be asked about meanwhile');
    // The second click of a double click falls beside it.
    await user.mouse(by(at, 'leftover-question-backdrop') as never);
    assert.ok(by(at, 'leftover-remove-yes'));
    await clock.advance(BACKDROP_GUARD_MS - 1);
    await user.mouse(by(at, 'leftover-question-backdrop') as never);
    assert.ok(by(at, 'leftover-remove-yes'), 'still open 1 ms before the backdrop guard ends');
    await clock.advance(1);
    await user.mouse(by(at, 'leftover-question-backdrop') as never);
    assert.deepEqual([!!by(at, 'leftover-remove-yes'), asked, first.hasAttribute('disabled')], [false, [undefined], false]);
  });
});

test('the yes counts only after half a second, for the mouse and for a key', async () => {
  const { asked, remove } = kernel([{}]);
  await shown({ ...NONE, copies: [KEPT] }, remove, async at => {
    await go(at, 'leftover-remove');
    await go(at, 'leftover-remove-yes');
    assert.deepEqual([asked, !!by(at, 'leftover-remove-yes')], [[undefined], true], 'the mouse was too early');
    by(at, 'leftover-remove-yes')!.focus();
    await user.tap('Enter');
    assert.deepEqual([asked, by(at, 'copy-not-moved')!.textContent], [[undefined], NOT_MOVED]);
    await goLater(at, 'leftover-remove-yes');
    assert.deepEqual(asked, [undefined, 'd1']);
  });
});

test('the yes is ignored 1 ms before UNREAD_MS and counts once it is reached, for both mouse and keyboard', async () => {
  {
    const { asked, remove } = kernel([{}]);
    await shown({ ...NONE, copies: [KEPT] }, remove, async at => {
      await go(at, 'leftover-remove');
      await clock.advance(UNREAD_MS - 1);
      await go(at, 'leftover-remove-yes');
      assert.deepEqual([asked, !!by(at, 'leftover-remove-yes')], [[undefined], true], 'mouse 1 ms before UNREAD_MS');
      await clock.advance(1);
      await go(at, 'leftover-remove-yes');
      assert.deepEqual([asked, !!by(at, 'leftover-remove-yes')], [[undefined, 'd1'], false], 'mouse at UNREAD_MS');
    });
  }
  {
    const { asked, remove } = kernel([{}]);
    await shown({ ...NONE, copies: [KEPT] }, remove, async at => {
      await go(at, 'leftover-remove');
      await clock.advance(UNREAD_MS - 1);
      by(at, 'leftover-remove-yes')!.focus();
      await user.tap('Enter');
      assert.deepEqual([asked, !!by(at, 'leftover-remove-yes')], [[undefined], true], 'keyboard 1 ms before UNREAD_MS');
      await clock.advance(1);
      await user.tap('Enter');
      assert.deepEqual([asked, !!by(at, 'leftover-remove-yes')], [[undefined, 'd1'], false], 'keyboard at UNREAD_MS');
    });
  }
});

test('the hand has to go to the yes: where it was when the question came up is not on the way', async () => {
  const { asked, remove } = kernel([{}]);
  await shown({ ...NONE, copies: [KEPT] }, remove, async at => {
    // Asked with a key, while the mouse rests somewhere; it was pressed last far away from there.
    await user.move(place += 100, 0);
    by(at, 'leftover-remove')!.focus();
    await user.tap('Enter');
    await read();
    await press(at, 'leftover-remove-yes');
    assert.deepEqual(asked, [undefined]);
    await go(at, 'leftover-remove-yes');
    assert.deepEqual(asked, [undefined, 'd1']);
  });
});

test('a hand that only trembles has not gone to the yes', async () => {
  const { asked, remove } = kernel([{}]);
  await shown({ ...NONE, copies: [KEPT] }, remove, async at => {
    await go(at, 'leftover-remove');
    await read();
    for (const [x, y] of [[3, 0], [-2, 4], [0, 20]]) await user.move(place + x, y);
    await press(at, 'leftover-remove-yes');
    assert.deepEqual([asked, !!by(at, 'copy-not-moved')], [[undefined], true]);
  });
});

test('a finger that taps where it tapped last says no yes; at another place it does', async () => {
  const { asked, remove } = kernel([{}]);
  const tap = async (at: Element, id: string, clientX: number) => {
    const where = { pointerType: 'touch', button: 0, clientX, clientY: 300 };
    for (const event of [new PageEvent('pointerdown', where), new PageEvent('click', { ...where, detail: 1 })]) by(at, id)!.dispatchEvent(event as never);
    await settle();
  };
  await shown({ ...NONE, copies: [KEPT] }, remove, async at => {
    await tap(at, 'leftover-remove', 40);
    await read();
    await tap(at, 'leftover-remove-yes', 50);
    assert.deepEqual([asked, !!by(at, 'copy-not-moved')], [[undefined], true]);
    await tap(at, 'leftover-remove-yes', 200);
    assert.deepEqual(asked, [undefined, 'd1']);
  });
});

test('the look tells how far it is and can be stopped, and what came of that is told', async () => {
  const { asked, remove, refuse } = slow();
  const stopped: string[] = [];
  await shown({ ...NONE, copies: [KEPT] }, remove, async at => {
    await go(at, 'leftover-remove');
    assert.ok(by(at, 'copy-progress')!.textContent!.includes(LOOKING_TEXT));
    assert.deepEqual([!!by(at, 'copy-progress-files'), !!by(at, 'leftover-remove-yes'), by(at, 'leftover-keep')!.textContent, focused()], [false, false, '取消', 'leftover-keep']);
    await progress('looking', 12_345);
    assert.equal(by(at, 'copy-progress-files')!.textContent, '已经看了 12,345 个文件。');
    await go(at, 'leftover-keep');
    assert.deepEqual([stopped, by(at, 'leftover-keep')!.textContent, by(at, 'leftover-keep')!.hasAttribute('disabled')], [[KEPT.name], '正在取消…', true]);
    // It may have come before the kernel began: said again while it still looks.
    await progress('looking', 12_400);
    assert.deepEqual(stopped, [KEPT.name, KEPT.name]);
    await refuse(kernelHttpError(409, { error: '已取消，这一份什么都没有动', code: 'LOCAL_PROJECT_CANCELLED' }, ''));
    assert.deepEqual([!!by(at, 'leftover-remove-yes'), by(at, 'leftover-said')?.textContent, asked.length], [false, STOPPED_TEXT, 1]);
    assert.ok(!by(at, 'leftover-remove')!.hasAttribute('disabled'));
  }, async id => { stopped.push(id); throw new Error('nothing to stop yet'); });
});

test('a deletion tells how far it is and that it cannot be stopped, and there is nothing to press meanwhile', async () => {
  const { asked, remove, answer, refuse } = slow();
  let left = [KEPT];
  await shown(() => ({ ...NONE, copies: left }), remove, async at => {
    await go(at, 'leftover-remove');
    await refuse(asks());
    await goLater(at, 'leftover-remove-yes');
    assert.deepEqual(asked, [[KEPT.name, undefined], [KEPT.name, 'd1']]);
    assert.equal(!!by(at, 'leftover-remove-yes'), false, 'one yes');
    await progress('looking', 2, 3);
    assert.ok(by(at, 'copy-progress')!.textContent!.includes(LAST_LOOK_TEXT + '已经看了 2 个文件，一共 3 个。'), by(at, 'copy-progress')!.textContent!);
    await progress('deleting', 1, 3);
    assert.equal(by(at, 'copy-progress')!.textContent, DELETING_TEXT + '已经删掉 1 个文件，一共 3 个。');
    assert.deepEqual([by(at, 'leftover-keep')!.textContent, by(at, 'leftover-keep')!.hasAttribute('disabled'), !!by(at, 'leftover-remove-yes')], ['不能中断', true, false]);
    assert.ok(by(at, 'leftover-remove')!.hasAttribute('disabled'));
    left = [];
    await answer();
    assert.deepEqual([at.textContent, !!by(at, 'leftover-question')], ['', false]);
  });
});

test('each answer says what it does, and does it', async () => {
  for (const [found, yes] of [[[], '删除'], [[BRANCH], '里面的东西不要了，删除']] as const) {
    const { asked, remove } = kernel([{ found: [...found], folder: { state: 'there', message: '' } }]);
    await shown({ ...NONE, copies: [KEPT] }, remove, async at => {
      await go(at, 'leftover-remove');
      const named = (text: string) => [...document.body.querySelectorAll('button')].find(one => one.textContent === text)!;
      await read();
      await user.move(place += 100, 0);
      await user.mouse(named('先不删'));
      assert.deepEqual([asked, !!by(at, 'leftover-remove-yes')], [[undefined], false]);
      await go(at, 'leftover-remove');
      await read();
      await user.move(place += 100, 0);
      await user.mouse(named(yes));
      assert.deepEqual(asked, [undefined, undefined, 'd1']);
    });
  }
});

test('one that was not deleted but did not get its name back says what it is called now and where, and can still be deleted', async () => {
  const why = '没删成，文件夹现在叫 0123456789ab.deleting，在 D:\\data\\local\\0123456789ab.deleting';
  const { asked, remove } = kernel([{}]);
  await shown({ ...NONE, copies: [{ ...KEPT, name: '0123456789ab.deleting', state: 'renamed', why }] }, remove, async at => {
    assert.ok(at.textContent!.includes('没删成，全部内容都还在') && at.textContent!.includes(why), at.textContent!);
    assert.ok(!at.textContent!.includes(HALF_TEXT));
    await go(at, 'leftover-remove');
    await goLater(at, 'leftover-remove-yes');
    assert.deepEqual(asked, [undefined, 'd1']);
  });
});
