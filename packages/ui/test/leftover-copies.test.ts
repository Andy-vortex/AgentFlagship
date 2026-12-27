// L13b: 设置 → 关于与更新 tells which internal copies are left over and why, what was deleted, and lets the user decide. The
// real component on the small page of fixtures/miniPage.ts.
import assert from 'node:assert/strict';
import { join } from 'node:path';
import { after, test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import React from 'react';
import type { LocalLeftovers } from '@agent-office/shared';
import { User, openMiniPage, settle } from './fixtures/miniPage.ts';

const root = fileURLToPath(new URL('../', import.meta.url));
const { createServer } = await import(pathToFileURL(join(root, 'node_modules/vite/dist/node/index.js')).href);
const vite = await createServer({
  root, configFile: false, logLevel: 'error', esbuild: { jsx: 'automatic' },
  server: { middlewareMode: true, hmr: false, watch: null }, optimizeDeps: { noDiscovery: true, include: [] },
});
after(() => vite.close());
const { document } = openMiniPage();
const { createRoot } = await import('react-dom/client');
const { LeftoverCopies, LEFTOVER_WAY_OUT } = await vite.ssrLoadModule('/src/components/LeftoverCopies.tsx');
const { kernelHttpError } = await vite.ssrLoadModule('/src/api/errors.ts');

const NONE: LocalLeftovers = { checkedAt: 1, problem: null, copies: [], cleared: [] };
const KEPT = { name: '0123456789ab', path: 'D:\\data\\local\\0123456789ab', state: 'kept' as const, why: '有分支上的改动没有并进主线：agentoffice/run-x', bytes: 2048 };
const asks = () => kernelHttpError(409, { error: `这一份还没删：${KEPT.why}。确定不要了，请再确认一次`, code: 'LOCAL_PROJECT_UNMERGED' }, '');

async function shown(answers: LocalLeftovers | (() => LocalLeftovers), remove: (name: string, discard?: boolean) => Promise<{ ok: true }>, run: (at: Element) => Promise<void>) {
  const container = document.createElement('div');
  document.body.appendChild(container);
  const app = createRoot(container as unknown as Element);
  const api = { list: async () => (typeof answers === 'function' ? answers() : answers), remove };
  app.render(React.createElement(LeftoverCopies, { api }));
  await settle();
  try { await run(container as unknown as Element); } finally { app.unmount(); await settle(); document.body.removeChild(container); }
}
const no = async (): Promise<{ ok: true }> => { throw new Error('not asked for'); };
const by = (at: Element, id: string) => at.querySelector(`[data-testid="${id}"]`) as HTMLElement | null;
const user = new User();
const press = (at: Element, id: string, nth = 1) => user.mouse(by(at, id) as never, nth);

test('nothing is shown while there is nothing to tell', async () => {
  await shown(NONE, no, async at => assert.equal(at.textContent, ''));
});

test('each copy tells its place, its size, that it stays and why; and each deleted one why it could be', async () => {
  const waits = { ...KEPT, name: 'ffffffffffff', state: 'waits' as const, why: '已经 3 天没有项目在用它', bytes: null };
  const half = { ...KEPT, name: '0123456789ab.deleting', state: 'half' as const, why: '还有内容没删掉' };
  const cleared = [{ path: 'D:\\data\\local\\aaaaaaaaaaaa', bytes: 1024, why: '超过 30 天没有项目在用它；没有找到没写回的成果', at: 5 }];
  await shown({ ...NONE, copies: [KEPT, waits, half], cleared }, no, async at => {
    const text = at.textContent ?? '';
    for (const part of [KEPT.path, KEPT.why, '2 KB', '留着没删', '还在等', waits.why, '大小还没算过', '没删干净，下次启动接着删', half.why, LEFTOVER_WAY_OUT, '已经删掉的（1）', cleared[0].path, cleared[0].why, '1 KB', '上次检查：']) {
      assert.ok(text.includes(part), `${part} in ${text}`);
    }
    // Told by words and by a sign, not by a colour.
    assert.equal([...at.querySelectorAll('svg')].filter(sign => sign.closest('[data-testid="leftover-copy"]')).length, 3);
  });
});

test('when nobody can tell which copies have no project, that is said with its reason', async () => {
  await shown({ ...NONE, problem: '项目登记读不完整' }, no, async at => {
    assert.ok(by(at, 'leftover-problem'), 'it is told');
    assert.equal(by(at, 'leftover-problem')!.getAttribute('role'), 'alert');
    assert.ok(by(at, 'leftover-problem')!.textContent!.includes('项目登记读不完整'));
  });
});

test('deleting asks first, tells what is in it, and gives it up only at the second yes', async () => {
  const asked: unknown[] = [];
  let left = [KEPT];
  const remove = async (name: string, discard?: boolean): Promise<{ ok: true }> => {
    asked.push([name, discard]);
    if (!discard) throw asks();
    left = [];
    return { ok: true };
  };
  await shown(() => ({ ...NONE, copies: left }), remove, async at => {
    await press(at, 'leftover-remove');
    assert.deepEqual(asked, [], 'the first press only asks');
    assert.notEqual((document.activeElement as unknown as Element)?.getAttribute('data-testid'), 'leftover-remove-yes');
    await press(at, 'leftover-keep');
    assert.equal(by(at, 'leftover-remove-yes'), null);
    await press(at, 'leftover-remove');
    await press(at, 'leftover-remove-yes');
    assert.deepEqual(asked, [[KEPT.name, false]]);
    // The kernel's own words, which are about this copy, and not those that are about a project.
    assert.equal(by(at, 'leftover-error')!.textContent, `这一份还没删：${KEPT.why}。确定不要了，请再确认一次`);
    assert.equal(by(at, 'leftover-remove-yes')!.textContent, '里面的东西不要了，删除');
    await press(at, 'leftover-remove-yes', 2);
    assert.equal(asked.length, 1, 'the second click of a double click gives nothing up');
    // No: the next time it is asked from the beginning.
    await press(at, 'leftover-keep');
    await press(at, 'leftover-remove');
    assert.equal(by(at, 'leftover-remove-yes')!.textContent, '检查并删除');
    await press(at, 'leftover-remove-yes');
    await press(at, 'leftover-remove-yes');
    assert.deepEqual(asked.slice(1), [[KEPT.name, false], [KEPT.name, true]]);
    assert.equal(at.textContent, '');
  });
});

test('a copy that cannot be deleted now says why, and is not given up by the next press', async () => {
  const asked: unknown[] = [];
  const remove = async (_: string, discard?: boolean): Promise<{ ok: true }> => {
    asked.push(discard);
    throw kernelHttpError(409, { error: '这一份现在不能删：有程序正在用它', code: 'LOCAL_PROJECT_IN_USE' }, '');
  };
  await shown({ ...NONE, copies: [KEPT] }, remove, async at => {
    await press(at, 'leftover-remove');
    await press(at, 'leftover-remove-yes');
    assert.ok(by(at, 'leftover-error')!.textContent!.includes('有程序正在用它'));
    await press(at, 'leftover-remove-yes');
    assert.deepEqual(asked, [false, false]);
  });
});
