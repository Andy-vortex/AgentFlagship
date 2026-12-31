// AP1-R: what is on the screen is what a yes brings back. Settings, members and choices change in any order here, the
// answers of the kernel come late or not at all; no yes may carry the digest of lists that are not on the screen.
import assert from 'node:assert/strict';
import { join } from 'node:path';
import { after, test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import type { LineupEntry, PlanCardShown, RecoveryPreview } from '@agent-office/shared';

const root = fileURLToPath(new URL('../', import.meta.url));
Object.assign(globalThis, { localStorage: { getItem: () => null, setItem() {}, removeItem() {}, clear() {} } });
const { createServer } = await import(pathToFileURL(join(root, 'node_modules/vite/dist/node/index.js')).href);
const vite = await createServer({
  root, configFile: false, logLevel: 'error', esbuild: { jsx: 'automatic' },
  server: { middlewareMode: true, hmr: false, watch: null }, optimizeDeps: { noDiscovery: true, include: [] },
});
after(() => vite.close());
const { createFolderLookup } = await vite.ssrLoadModule('/src/utils/localFolderProject.ts');
const { newsOf } = await vite.ssrLoadModule('/src/components/CardUpdated.tsx');
const { sameLineup, entryText } = await vite.ssrLoadModule('/src/components/Lineup.tsx');
const { shownFor } = await vite.ssrLoadModule('/src/store/recoverySlice.ts');

/** Always the same for the same seed. */
function dice(seed: number) {
  let state = seed;
  return (n: number) => {
    state = (Math.imul(state, 1664525) + 1013904223) >>> 0;
    return Math.floor((state / 2 ** 32) * n);
  };
}
const MODELS = [['m-free', 'free'], ['m-mini', 'cheap'], ['m', 'standard'], ['m-pro', 'flagship']] as const;
const MEMBERS = ['codex', 'gemini', 'qwen'];
type Routes = NonNullable<PlanCardShown['routes']>;

test('whatever changes, a yes brings back the digest of the lists on the screen, and another list is told', async () => {
  const roll = dice(1225);
  const digests = new Map<string, string>();
  const digestOf = (routes: Routes) => {
    const text = JSON.stringify(routes);
    if (!digests.has(text)) digests.set(text, 'd' + digests.size);
    return digests.get(text)!;
  };
  // The kernel: which model each member has and who is there.
  const kernel = { model: [1, 1, 2], there: [true, true, true] };
  const routesNow = (): Routes => {
    const list: LineupEntry[] = MEMBERS.flatMap((agentId, i) => (kernel.there[i] ? [{ agentId, agentName: agentId, targetKind: 'cli' as const, modelId: MODELS[kernel.model[i]][0], tier: MODELS[kernel.model[i]][1] }] : []));
    return { a: list, b: list.slice(1) };
  };
  const waiting: Array<() => void> = [];
  const lookup = createFolderLookup(() => {
    const routes = routesNow();
    const fails = roll(12) === 0;
    return new Promise<PlanCardShown>((done, fail) => {
      waiting.push(() => (fails ? fail(new Error('no answer')) : done({ digest: digestOf(routes), kind: 'git', project: null, volume: { writeBack: 'unknown', fileSystem: null }, cost: { workerConcurrency: 3 }, routes, limits: null })));
    });
  });
  const turn = () => new Promise((resolve) => setImmediate(resolve));
  lookup.watch('card');
  void lookup.ask('card');
  let read: { key: string; shown?: string; routes?: Routes } | undefined;
  const count = { yes: 0, news: 0, off: 0 };
  for (let step = 0; step < 3000; step++) {
    const what = roll(4);
    if (what === 0) {
      const i = roll(MEMBERS.length);
      if (roll(2)) kernel.model[i] = roll(MODELS.length); else kernel.there[i] = !kernel.there[i];
      void lookup.ask('card');
    } else if (what < 3) {
      if (waiting.length) waiting.splice(roll(waiting.length), 1)[0]();
      await turn();
    }
    const card = lookup.get('card');
    if (card.state === 'asking') { count.off += 1; continue; }
    if (card.shown) {
      const now = { key: 'card', shown: card.shown, routes: card.routes };
      const news = newsOf(read, now);
      const other = ['a', 'b'].filter((t) => read?.routes && JSON.stringify(read.routes[t]) !== JSON.stringify(card.routes![t]));
      assert.deepEqual(news ?? [], other, 'every task that goes another way is told');
      if (news) count.news += 1;
      read = now;
      assert.equal(card.shown, digestOf(card.routes!), 'the digest of these lists and of no others');
      count.yes += 1;
    } else assert.equal(card.routes, undefined, 'no lists without a digest');
  }
  assert.ok(count.yes > 300 && count.news > 100 && count.off > 300, JSON.stringify(count));
});

test('the user\'s own choice on the card is no news, and neither is the first answer', () => {
  const routes = { a: [] };
  assert.equal(newsOf(undefined, { key: 'k', shown: 'x', routes }), undefined);
  assert.equal(newsOf({ key: 'k', shown: 'x', routes }, { key: 'other', shown: 'y', routes }), undefined);
  assert.equal(newsOf({ key: 'k', shown: 'x', routes }, { key: 'k', shown: 'x', routes }), undefined);
  assert.deepEqual(newsOf({ key: 'k', shown: 'x', routes }, { key: 'k', shown: 'y', routes }), [], 'something else than who does it');
});

test('two places are the same only with the same member, model, tier and conditions; each is said in words', () => {
  const e: LineupEntry = { agentId: 'codex', agentName: 'Codex', targetKind: 'cli', modelId: 'm', tier: 'cheap' };
  const others: LineupEntry[] = [{ ...e, agentId: 'x' }, { ...e, targetKind: 'api' }, { ...e, providerId: 'p' }, { ...e, modelId: 'n' }, { ...e, insteadOf: 'n' }, { ...e, tier: 'flagship' }, { ...e, onlyAlone: true }, { ...e, waits: true }, { ...e, modelId: undefined, tier: undefined, ownDefault: true }];
  for (const other of others) assert.equal(sameLineup([e], [other]), false, JSON.stringify(other));
  assert.equal(sameLineup([e], [{ ...e }]), true);
  assert.equal(sameLineup([e, others[0]], [others[0], e]), false, 'the order counts');
  assert.deepEqual(['free', 'cheap', 'standard', 'flagship'].map((tier) => entryText({ ...e, tier }, 'C')), ['C · m（免费档）', 'C · m（便宜档）', 'C · m（标准档）', 'C · m（旗舰档）']);
  assert.equal(entryText({ agentId: 'c', agentName: 'c', targetKind: 'cli', ownDefault: true, onlyAlone: true }, 'C'), 'C · 它自己的默认模型（用哪个由这个工具决定），只在没有别的成员时');
  assert.equal(entryText({ ...e, waits: true }, 'C'), 'C · m（便宜档）。现在不能用，任务会等它');
  assert.equal(entryText({ ...e, modelId: 'o3', tier: 'flagship', insteadOf: 'm' }, 'C'), 'C · o3（旗舰档，按这次的思考档，不用 m）');
});

test('going on says what is another one than agreed to and names the new list; giving a task away names the list of the chosen member', async () => {
  const { RecoveryConfirmation } = await vite.ssrLoadModule('/src/components/RecoveryPanel.tsx');
  const { createElement } = await import('react');
  const { renderToStaticMarkup } = await import('react-dom/server');
  const at = (agentId: string, modelId: string, tier: LineupEntry['tier']): LineupEntry => ({ agentId, agentName: agentId, targetKind: 'cli', modelId, tier });
  const [was, now, other] = [at('codex', 'm-mini', 'cheap'), at('codex', 'm-pro', 'flagship'), at('qwen', 'm-free', 'free')];
  const task = { id: 'B', title: '前端', agentId: 'codex', status: 'retry', reason: '', attempts: 1, remaining: 2, files: [], diff: '' };
  const text = (tasks: object[], action = 'resume', left?: number) => {
    const preview = { sessionId: 's', workspace: '/w', runId: 'r', goal: 'g', phase: 'INTERRUPTED', revision: 1, expectedSha: '', reason: '', actions: ['resume'], shown: 'x', tasks,
      suggestion: { kind: 'offline', reason: '', taskId: 'B', affected: [], preserved: [], alternatives: [{ id: 'qwen', name: 'qwen', shown: 'y', routes: [other], ...(left === undefined ? {} : { remaining: left }) }, { id: 'codex', name: 'codex', shown: 'z', routes: [now] }] } };
    return renderToStaticMarkup(createElement(RecoveryConfirmation, { preview, action, agentId: 'qwen', onCancel() {}, disabled: false })).replace(/<[^>]*>/g, '');
  };
  assert.match(text([{ ...task, routes: [now, other], agreed: [was] }]), /和你上次同意的不一样：原来是 codex · m-mini（便宜档）。现在换成：执行：codex · m-pro（旗舰档）后备 1 个.*qwen · m-free（免费档）/);
  assert.match(text([{ ...task, routes: [now], agreed: [] }]), /和你上次同意的不一样：原来没有记下用谁、用什么模型。现在换成：执行：codex · m-pro/);
  assert.doesNotMatch(text([{ ...task, routes: [was] }]), /不一样/);
  const given = text([task], 'reassign');
  assert.match(given, /执行：qwen · m-free（免费档）/);
  assert.doesNotMatch(given, /m-pro/, 'only the member that is chosen');
  assert.match(given, /，剩余 2 次。/);
  assert.match(text([{ ...task, status: 'blocked', remaining: 0 }], 'reassign', 5), /，剩余 5 次。/, 'the tries of the member who takes it');
});

test('each click in the recovery list brings back the digest of what it is about', () => {
  const preview = { shown: 'run', suggestion: { alternatives: [{ id: 'x', shown: 'to-x' }, { id: 'y', shown: 'to-y' }] } } as unknown as RecoveryPreview;
  const of = (action: string, agentId?: string) => shownFor(preview, action, agentId).shown;
  assert.deepEqual([of('resume'), of('publish'), of('overwrite'), of('reassign', 'x'), of('reassign', 'y')], ['run', 'run', 'run', 'to-x', 'to-y']);
  assert.deepEqual([of('reassign', 'z'), of('end'), of('dismiss', 'x'), of('prepare')], [undefined, undefined, undefined, undefined]);
});
