// A line for a member against everything that can happen to it (block HK1): what the user presses, what becomes of the
// answers, and what the member does, in every order. The field, its words and buttons are the real ones
// (injectionDrafts.ts, injectionWords.ts, the store); only the request to the kernel is answered by a model of it.
// The member gets the words once for each time that the user wrote them as new or pressed 「作为新的一句发送」, never more.
import assert from 'node:assert/strict';
import { join } from 'node:path';
import { after, test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';

const root = fileURLToPath(new URL('../', import.meta.url));
Object.defineProperty(globalThis, 'localStorage', {
  configurable: true, writable: true, value: { getItem: () => null, setItem() {}, removeItem() {}, clear() {} },
});
const { createServer } = await import(pathToFileURL(join(root, 'node_modules/vite/dist/node/index.js')).href);
const vite = await createServer({
  root, configFile: false, logLevel: 'error', server: { middlewareMode: true, hmr: false, watch: null }, optimizeDeps: { noDiscovery: true, include: [] },
});
after(() => vite.close());
const { apiClient } = await vite.ssrLoadModule('/src/api/client.ts');
const { kernelHttpError } = await vite.ssrLoadModule('/src/api/errors.ts');
const { useOfficeStore } = await vite.ssrLoadModule('/src/store/useOfficeStore.ts');
const {
  draftAt, injectionClock, noteWords, sendInjection, showInjection, stopWaiting, useInjectionDrafts, writeInjection,
} = await vite.ssrLoadModule('/src/components/injectionDrafts.ts');
injectionClock.after = () => null;
injectionClock.cancel = () => {};

const WORDS = '改一下';
const OTHER = '先写测试';
const KEY = 'quick:t';
const refused = (code: string, error: string) => kernelHttpError(409, { error, code }, '');
const PROMISE = /放心|不会收到第二遍|不会因此多收到/;

type Answer = { ok: { earlierRun?: boolean } } | { error: unknown };
interface Request { text: string; number: string; answer: Answer | null; done: (answer: Answer) => void }

/** The rules of crates/kernel/src/orchestrator/say.rs. `atOnce`: a request is worked on when it comes, else when it is answered. */
class World {
  atOnce: boolean;
  run = 1;
  alive = true;
  typed = new Map<string, { run: number; unconfirmed: boolean }>();
  open: Request[] = [];
  /** The numbers under which the words went out, in that order. */
  numbers: string[] = [];
  got = 0;
  /** So often the user has asked for them. */
  asked = 0;
  /** How often the member had them when the user last wrote them as new. */
  gotBefore = 0;
  told = true;
  shown = true;
  hide = () => {};

  constructor(atOnce: boolean) { this.atOnce = atOnce; }

  /** `dying`: the process ends right after the write. */
  work(request: Request, dying = false) {
    if (request.answer) return;
    const { number, text } = request;
    const kept = this.typed.get(number);
    if (kept) {
      request.answer = kept.unconfirmed ? { error: refused('THREAD_INPUT_UNCONFIRMED', '成员随即结束了，不确定有没有读到这条') } : { ok: { earlierRun: !this.alive || kept.run !== this.run } };
      return;
    }
    if (!this.alive) { request.answer = { error: refused('THREAD_ENDED', '成员已经结束，这条没有送到') }; return; }
    this.typed.set(number, { run: this.run, unconfirmed: dying });
    if (text === WORDS) this.got += 1;
    request.answer = dying ? { error: refused('THREAD_INPUT_UNCONFIRMED', '成员随即结束了，不确定有没有读到这条') } : { ok: {} };
  }

  close(request: Request, answer?: Answer) {
    this.open = this.open.filter((r) => r !== request);
    request.done(answer ?? request.answer!);
  }
}

let world = new World(true);
apiClient.interveneThread = (_thread: string, { input, inputId }: { input: string; inputId: string }) => new Promise((resolve, reject) => {
  const request: Request = { text: input, number: inputId, answer: null, done: (a) => ('ok' in a ? resolve(a.ok) : reject(a.error)) };
  world.open.push(request);
  if (input === WORDS) world.numbers.push(inputId);
  if (world.atOnce) world.work(request);
});

const draft = () => draftAt(useInjectionDrafts.getState(), KEY);
const notes = () => [draft().note, draft().earlier].filter((n) => n !== null);
/** The button for the words in the field, as ThreadInjection.tsx shows it. */
const button = (how: string) => {
  if (!world.shown || draft().sending) return undefined;
  return notes().filter((n) => n.text === draft().text.trim()).map((n) => noteWords(n, draft().taken).offer).find((o) => o?.how === how);
};
const appear = () => { world.hide = showInjection(KEY, { sent() {}, before() {} }); };
/** The user has the words in the field and wants them to go: new ones, unless nobody has told what became of the last. */
function writes() {
  if (draft().text.trim() === WORDS) return;
  if (world.told) { world.asked += 1; world.gotBefore = world.got; world.told = false; }
  writeInjection(KEY, WORDS);
}

interface Event { can: () => boolean; does: () => void }
const free = () => world.shown && !draft().sending;
const lose = (r: Request) => { world.work(r); world.close(r, { error: new TypeError('Failed to fetch') }); };
const EVENTS: Record<string, Event> = {
  发送: { can: free, does: () => { writes(); void sendInjection(KEY, 't'); } },
  Enter: { can: () => free() && draft().text.trim() !== '', does: () => void sendInjection(KEY, 't') },
  再发一次: { can: () => !!button('again'), does: () => {
    const [last, got] = [world.numbers.at(-1), world.got];
    const typed = world.typed.has(last!);
    const mine = draft().text === WORDS;
    void sendInjection(KEY, 't', button('again'));
    if (!mine) return;
    assert.equal(world.numbers.at(-1), last, '「再发一次」 took another number');
    if (typed) assert.equal(world.got, got, '「再发一次」 reached the member a second time');
  } },
  作为新的一句发送: { can: () => !!button('anew'), does: () => { if (draft().text === WORDS) world.asked += 1; void sendInjection(KEY, 't', button('anew')); } },
  改发别的: { can: () => free() && draft().text !== OTHER, does: () => { writeInjection(KEY, OTHER); void sendInjection(KEY, 't'); } },
  等到头了: { can: () => !!draft().sending, does: () => stopWaiting(KEY) },
  回答到了: { can: () => world.open.length > 0, does: () => { const [r] = world.open; world.work(r); world.close(r); } },
  后发的先答: { can: () => world.open.length > 1, does: () => { const r = world.open.at(-1)!; world.work(r); world.close(r); } },
  回答丢了: { can: () => world.open.length > 0, does: () => lose(world.open[0]) },
  后发的丢了: { can: () => world.open.length > 1, does: () => lose(world.open.at(-1)!) },
  没轮到: { can: () => world.open.some((r) => !r.answer), does: () => world.close(world.open.find((r) => !r.answer)!, { error: refused('THREAD_INPUT_PENDING', '前面还有一条正在写，这一次没有打字') }) },
  还在写: { can: () => world.open.some((r) => !r.answer && !world.typed.has(r.number) && world.alive), does: () => {
    const r = world.open.find((one) => !one.answer && !world.typed.has(one.number))!;
    world.work(r);
    world.close(r, { error: refused('THREAD_INPUT_WRITING', '成员还没有把这条收下，写入还没结束') });
  } },
  成员结束: { can: () => world.alive, does: () => { for (const r of world.open) world.work(r, true); world.alive = false; } },
  成员换进程: { can: () => true, does: () => { if (world.alive) for (const r of world.open) world.work(r, true); world.run += 1; world.alive = true; } },
  关掉输入处又打开: { can: () => true, does: () => { if (world.shown) world.hide(); else appear(); world.shown = !world.shown; } },
};

/** What must hold at every moment. */
function check() {
  assert.ok(world.got <= world.asked, `the member got it ${world.got} times, asked for ${world.asked} times`);
  const { errorBanner, errorDetail } = useOfficeStore.getState();
  const said = notes().map((n) => ({ text: n.text, ...noteWords(n, draft().taken) }));
  const all = [...said.map((s) => s.headline + s.hint), `${errorBanner ?? ''}${errorDetail?.hint ?? ''}`];
  for (const { text, headline, hint, offer, enter } of said) {
    if (PROMISE.test(headline + hint) && text === WORDS) {
      assert.equal(offer?.how, 'again', `no number for: ${hint}`);
      assert.equal(offer.line, world.numbers.at(-1), 'the promise is about another number');
      assert.equal(enter, null, 'Enter sends what nobody knows about');
    }
  }
  const since = world.got - world.gotBefore;
  for (const words of all.filter((w) => w.includes(`「${WORDS}」`))) {
    if (/已经(交到|送到)|也送到了/.test(words.replace(/要是.*/, ''))) assert.ok(world.got > 0, `it is not there: ${words}`);
    else if (!/不知道|不确定/.test(words)) assert.equal(since, 0, `it is there: ${words}`);
  }
  // The user knows that they have it: written once more, the words are new ones.
  if (said.some((s) => s.text === WORDS && s.tone === 'arrived' && !s.headline.includes('上一次运行')) || (draft().text === '' && world.numbers.length > 0)) world.told = true;
}

const settled = async () => { for (let n = 0; n < 12; n++) await null; };
async function start(atOnce: boolean) {
  world.hide();
  world = new World(atOnce);
  useInjectionDrafts.setState({}, true);
  useOfficeStore.setState({ errorBanner: null, errorDetail: null });
  appear();
}
async function step(name: string) {
  EVENTS[name].does();
  await settled();
  check();
  if (draft().sending) {
    const { length } = world.open;
    void sendInjection(KEY, 't');
    await settled();
    assert.equal(world.open.length, length, 'sent while one is on its way');
  }
}
/** What can happen next; what would change nothing is left out: without it this is a shorter order, seen before. */
const possible = () => Object.keys(EVENTS).filter((name) => EVENTS[name].can());
/** One more 「再发一次」 where the words promise that it is safe, up to its answer. */
async function takeAtItsWord() {
  if (!EVENTS.再发一次.can() || !PROMISE.test(notes().map((n) => noteWords(n, draft().taken).hint).join())) return;
  await step('再发一次');
  await step(world.open.length > 1 ? '后发的先答' : '回答到了');
}
/**
 * Everything that what comes next depends on. Numbers and times are named by their order: which ones they are makes no
 * difference. Two orders that lead to the same are gone on from once.
 */
function whereItStands(): string {
  const { errorBanner, errorDetail } = useOfficeStore.getState();
  const { said: _said, ...field } = draft();
  const lines = new Map<string, string>();
  const ids = new Set<number>();
  const everyId = (value: unknown): void => {
    if (Array.isArray(value)) return value.forEach(everyId);
    if (value === null || typeof value !== 'object') return;
    for (const [name, inner] of Object.entries(value)) if (name === 'id' || name === 'taken') ids.add(inner as number); else everyId(inner);
  };
  everyId(field);
  const order = [...ids].sort((a, b) => a - b);
  const named = (name: string, value: unknown) => {
    if (name === 'id' || name === 'taken') return order.indexOf(value as number);
    if (name === 'number' || (name === 'line' && typeof value === 'string')) return lines.get(value as string) ?? (lines.set(value as string, `n${lines.size}`), lines.get(value as string));
    if (value instanceof Error) return value.message;
    // Of these only the words differ, and those have been checked: what comes next goes by whether the number is lost.
    if (name === 'error' && (value as { unsure?: boolean } | null)?.unsure) return (value as { raw: string }).raw.includes('UNCONFIRMED') ? 'lost' : 'open';
    if (name === 'error' && value === null) return 'open';
    return value;
  };
  const { typed, open, numbers, alive, run, got, asked, gotBefore, told, shown, atOnce } = world;
  return JSON.stringify([
    field, numbers.slice(-1).map((number) => ({ number })),
    open.map(({ text, number, answer }) => ({ text, number, answer })),
    [...typed].filter(([number]) => lines.has(number) || open.some((o) => o.number === number) || JSON.stringify(field).includes(number))
      .map(([number, t]) => ({ number, now: t.run === run, unconfirmed: t.unconfirmed })),
    alive, asked - got, got - gotBefore, got > 0, told, shown, atOnce, errorBanner, errorDetail?.hint,
  ], named);
}

const follow = async (order: string[], atOnce: boolean) => {
  await start(atOnce);
  for (const name of order) {
    if (!EVENTS[name].can()) return false;
    await step(name);
  }
  return true;
};
/** Why this order goes wrong, or null. */
const fault = async (order: string[], atOnce: boolean): Promise<Error | null> => {
  try { if (await follow(order, atOnce)) await takeAtItsWord(); return null; } catch (error) { return error as Error; }
};
/** Leaves out what is not needed for it to go wrong, and tells the rest. */
async function report(order: string[], atOnce: boolean, error: Error): Promise<never> {
  for (let n = 0; n < order.length;) {
    const shorter = order.toSpliced(n, 1);
    const still = await fault(shorter, atOnce);
    if (still) [order, error, n] = [shorter, still, 0]; else n += 1;
  }
  throw new assert.AssertionError({ message: `${order.join(' → ')} (${atOnce ? 'typed when it comes' : 'typed when it is answered'}): ${error.message}` });
}

// Every order of up to five; from there on, up to eight, one order for each way that things can stand.
const EVERY = 5;
const DEEPEST = 8;
test('whatever happens in whatever order: never more often at the member than asked for', async () => {
  const orders: number[] = [];
  const seen = new Set<string>();
  // Shorter ones first, so that what is told is the shortest that goes wrong.
  let level: [string[], boolean][] = [[[], true], [[], false]];
  for (let length = 0; length <= DEEPEST; length++) {
    const longer: typeof level = [];
    orders.push(level.length);
    for (const [order, atOnce] of level) {
      let names: string[] = [];
      try {
        await follow(order, atOnce);
        const at = length >= EVERY ? whereItStands() : '';
        if (!seen.has(at)) names = possible();
        if (at) seen.add(at);
        await takeAtItsWord();
      } catch (error) { await report(order, atOnce, error as Error); }
      if (length < DEEPEST) longer.push(...names.map((name): [string[], boolean] => [[...order, name], atOnce]));
    }
    level = longer;
  }
  console.log(`orders by length: ${orders.join(' ')}`);
  assert.ok(orders[EVERY] > 5_000 && orders[DEEPEST] > orders[EVERY], orders.join(' '));
});

test('longer orders, by lot', async () => {
  let seed = 20261225;
  const lot = (n: number) => { seed = (Math.imul(seed, 1103515245) + 12345) >>> 0; return (seed >>> 8) % n; };
  const reached = new Set<string>();
  let most = 0;
  for (let round = 0; round < 40_000; round++) {
    const order: string[] = [];
    const atOnce = round % 2 === 0;
    try {
      await start(atOnce);
      for (let n = 0; n < (round < 20_000 ? 6 : 12); n++) {
        const names = possible();
        order.push(names[lot(names.length)]);
        reached.add(order.at(-1)!);
        await step(order.at(-1)!);
      }
      await takeAtItsWord();
      most = Math.max(most, world.got);
    } catch (error) { await report(order, atOnce, error as Error); }
  }
  assert.deepEqual([...reached].sort(), Object.keys(EVENTS).sort(), 'each of them happened');
  assert.ok(most >= 3, 'and the words did reach the member');
});

// What the acceptor saw on the real page, step by step: the member had it twice.
test('sent anew to the next run, the answer lost, and sent again: once more, not twice', async () => {
  for (const atOnce of [true, false]) {
    assert.equal(await follow(['发送', '回答丢了', '成员换进程', '再发一次', '回答到了', '作为新的一句发送', '回答丢了', 'Enter', '再发一次', '回答到了'], atOnce), true);
    assert.deepEqual([world.got, world.asked, new Set(world.numbers).size, draft().text], [2, 2, 2, '']);
  }
});

test('a button that was drawn before more was known does nothing: the words are told again', async () => {
  await follow(['发送', '回答丢了', '成员换进程'], true);
  const before = button('again');
  await step('再发一次');
  await step('回答到了');
  assert.equal(button('anew')?.how, 'anew');
  const { said } = draft();
  void sendInjection(KEY, 't', before);
  await settled();
  assert.deepEqual([world.numbers.length, draft().sending, draft().said], [2, null, said + 1]);
});
