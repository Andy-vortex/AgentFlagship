// A line for a member against everything that can happen to it (block HK1): what the user presses, what becomes of the
// answers, and what the member does, in every order. The field, its words and buttons are the real ones
// (injectionDrafts.ts, injectionWords.ts, the store); only the request to the kernel is answered by a model of it.
// Every run of the member gets the words at most as often as the user wanted them sent to that run: written as new, or
// 「作为新的一句发送」. What the page says is true of the run that is at work as far as the page has been told.
// Several members and places at once: injection-lots.test.ts.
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
  dismissNote, draftAt, injectionClock, noteWords, sendInjection, showInjection, stopWaiting, useInjectionDrafts, writeInjection,
} = await vite.ssrLoadModule('/src/components/injectionDrafts.ts');
const { forgetRuns } = await vite.ssrLoadModule('/src/store/memberRuns.ts');
injectionClock.after = () => null;
injectionClock.cancel = () => {};

const WORDS = '改一下';
const OTHER = '先写测试';
const KEY = 'quick:t';
const refused = (code: string, error: string, more: object = {}) => kernelHttpError(409, { error, code, ...more }, '');
const PROMISE = /放心|不会收到第二遍|不会因此多收到/;

/** What the page was told of one time: `ok` for the run that it knew to be at work, `earlier` for one before that. */
type Kind = 'ok' | 'earlier' | 'not' | 'unread' | 'unknown';
interface Answer { ok?: { memberRun?: string; thread: { memberRun?: string } }; error?: unknown; now?: string; kind: Kind }
interface Request { text: string; number: string; run?: string; answer: Answer | null; done: (answer: Answer) => void }
const UNREAD = (): Answer => ({ error: refused('THREAD_INPUT_UNCONFIRMED', '成员随即结束了，不确定有没有读到这条'), kind: 'unread' });

/**
 * The rules of crates/kernel/src/orchestrator/say.rs: a line is for one run, typed for that one only, once per number; the
 * numbers go with the run. `atOnce`: a request is worked on when it comes, else when it is answered.
 */
class World {
  atOnce: boolean;
  /** Every run has its own name, also after a new start of the kernel. */
  runs = 1;
  alive = true;
  typed = new Map<string, { unconfirmed: boolean }>();
  open: Request[] = [];
  /** The words: the numbers under which they went out, the run that each was for, and what the page was told of each. */
  numbers: { number: string; run?: string; known: Kind[] }[] = [];
  got = new Map<string, number>();
  /** So often the user wanted them sent to a run. */
  asked = new Map<string, number>();
  /** How often a member had them when the user last wrote them as new. */
  gotBefore = 0;
  anew = false;
  shown = true;
  hide = () => {};
  /** Another conversation is open: the page hears of the member only by the answers. */
  away = false;
  /** The run that the page was told of last. */
  believed: string | undefined;
  /** The runs that got the words from another page. */
  elsewhere = new Set<string>();
  /** What the kernel tells of a write whose sender had been told that nobody knows, or had gone: any time after that. */
  told: { text: string; number: string; run?: string; of?: { known: Kind[] }; at: number; answer: Answer }[] = [];
  /** An answer has just said that the run at work has the words. */
  confirmed = false;

  constructor(atOnce: boolean) { this.atOnce = atOnce; }

  get run() { return `r${this.runs}`; }
  get atWork() { return this.alive ? this.run : undefined; }
  get all() { return [...this.got.values()].reduce((a, b) => a + b, 0); }

  /** `dying`: the process ends right after the write. */
  work(request: Request, dying = false) {
    if (request.answer) return;
    const { number, text, run } = request;
    const kept = run === this.run ? this.typed.get(number) : undefined;
    if (kept) request.answer = kept.unconfirmed ? UNREAD() : { ok: { memberRun: run, thread: { memberRun: this.atWork } }, kind: 'ok' };
    else if (!this.alive) request.answer = { error: refused('THREAD_ENDED', '成员已经结束，这条没有送到'), kind: 'not' };
    else if (run !== this.run) request.answer = { error: refused('THREAD_RUN_CHANGED', '成员已经换了一次运行，这一次没有打字', { memberRun: this.run }), now: this.run, kind: 'not' };
    else {
      this.typed.set(number, { unconfirmed: dying });
      if (text === WORDS) this.got.set(run, (this.got.get(run) ?? 0) + 1);
      request.answer = dying ? UNREAD() : { ok: { memberRun: run, thread: { memberRun: run } }, kind: 'ok' };
    }
  }

  /** The end of the process: what is on its way is written right before it, if it is for it. */
  ends() { if (this.alive) for (const r of this.open) this.work(r, true); this.alive = false; }

  /** Another run, which knows nothing of the numbers. `heard`: the page is told at once. */
  next(heard = true) { this.runs += 1; this.alive = true; this.typed.clear(); if (heard) this.tell(); }

  tell() {
    if (this.away) return;
    this.believed = this.atWork;
    useOfficeStore.setState({ threads: [{ id: 't', memberRun: this.atWork }] });
  }

  close(request: Request, answer: Answer = request.answer!) {
    this.open = this.open.filter((r) => r !== request);
    const of = this.numbers.find((n) => n.number === request.number);
    of?.known.push(answer.ok && request.run !== (this.away && answer.ok.thread.memberRun !== request.run ? undefined : this.believed) ? 'earlier' : answer.kind);
    const now = answer.ok ? answer.ok.thread.memberRun : answer.now;
    if (request.text === WORDS && answer.ok && request.run === this.believed && now === request.run) this.confirmed = true;
    if (this.believed === request.run && (answer.ok || now)) this.believed = now;
    if (answer.kind === 'unknown' && request.answer) this.told.push({ ...request, of, at: (of?.known.length ?? 0) - 1, answer: request.answer });
    request.done(answer);
  }
}

let world = new World(true);
let broken: string | null = null;
apiClient.interveneThread = (_thread: string, { input, inputId, memberRun }: { input: string; inputId: string; memberRun?: string }) => new Promise((resolve, reject) => {
  const request: Request = { text: input, number: inputId, run: memberRun, answer: null, done: (a) => (a.ok ? resolve(a.ok) : reject(a.error)) };
  world.open.push(request);
  if (input === WORDS) {
    const last = world.numbers.at(-1);
    if (last?.number === inputId) { if (last.run !== memberRun) broken = 'a number is sent for another run than before'; } else {
      if (world.numbers.some((n) => n.number === inputId)) broken = 'an older number is used again';
      // Without 「作为新的一句发送」 only where the page was told that the words are there, and so they are written once more
      // since, or that nothing came of them.
      const there = !!last?.known.includes('ok') && !last.known.includes('earlier');
      if (last && !world.anew && !there && !(last.known.length > 0 && last.known.every((k) => k === 'not'))) broken = `a new number that nobody asked for; the last one was known as ${last.known}`;
      if (there || !last) world.gotBefore = world.all;
      world.numbers.push({ number: inputId, run: memberRun, known: [] });
      if (memberRun) world.asked.set(memberRun, (world.asked.get(memberRun) ?? 0) + 1);
    }
  }
  if (world.atOnce) world.work(request);
});
/** The run at work as far as the page has been told. */
const heard = (): string | undefined => useOfficeStore.getState().threads.find((t: { id: string }) => t.id === 't')?.memberRun;

const draft = () => draftAt(useInjectionDrafts.getState(), KEY);
const notes = () => [draft().note, draft().earlier].filter((n) => n !== null);
/** The button for the words in the field, as ThreadInjection.tsx shows it. */
const button = (how: string) => {
  if (!world.shown || draft().sending) return undefined;
  return notes().filter((n) => n.text === draft().text.trim()).map((n) => noteWords(n, draft().taken).offer).find((o) => o?.how === how);
};
const appear = () => { world.hide = showInjection(KEY, { sent() {}, before() {} }); };
/** What the user does in the field or beside it; `anew`: by the button for that. */
const send = (act?: { how: string }) => { world.anew = act?.how === 'anew'; void sendInjection(KEY, 't', act); };

interface Event { can: () => boolean; does: () => void }
const free = () => world.shown && !draft().sending;
const LOST = (): Answer => ({ error: new TypeError('Failed to fetch'), kind: 'unknown' });
const lose = (r: Request) => { world.work(r); world.close(r, LOST()); };
const waiting = () => world.open.find((r) => !r.answer);
const EVENTS: Record<string, Event> = {
  发送: { can: free, does: () => { if (draft().text.trim() !== WORDS) writeInjection(KEY, WORDS); send(); } },
  Enter: { can: () => free() && draft().text.trim() !== '', does: () => send() },
  再发一次: { can: () => !!button('again'), does: () => {
    const [last, got] = [world.numbers.at(-1), world.all];
    const typed = !!last?.run && last.run === world.run && world.typed.has(last.number);
    const mine = draft().text.trim() === WORDS;
    send(button('again')!);
    if (!mine) return;
    assert.equal(world.numbers.at(-1), last, '「再发一次」 took another number');
    if (typed) assert.equal(world.all, got, '「再发一次」 reached the member a second time');
  } },
  作为新的一句发送: { can: () => !!button('anew'), does: () => send(button('anew')!) },
  改发别的: { can: () => free() && draft().text !== OTHER, does: () => { writeInjection(KEY, OTHER); send(); } },
  等到头了: { can: () => !!draft().sending, does: () => stopWaiting(KEY) },
  回答到了: { can: () => world.open.length > 0, does: () => { const [r] = world.open; world.work(r); world.close(r); } },
  后发的先答: { can: () => world.open.length > 1, does: () => { const r = world.open.at(-1)!; world.work(r); world.close(r); } },
  回答丢了: { can: () => world.open.length > 0, does: () => lose(world.open[0]) },
  后发的丢了: { can: () => world.open.length > 1, does: () => lose(world.open.at(-1)!) },
  没轮到: { can: () => !!waiting(), does: () => world.close(waiting()!, { error: refused('THREAD_INPUT_PENDING', '前面还有一条正在写，这一次没有打字'), kind: 'unknown' }) },
  太忙: { can: () => !!waiting(), does: () => world.close(waiting()!, { error: refused('THREAD_INPUT_TOO_LATE', '本地服务太忙，10 秒内没轮到这条，没有送'), kind: 'not' }) },
  出错了: { can: () => !!waiting(), does: () => world.close(waiting()!, { error: kernelHttpError(500, { error: 'boom' }, ''), kind: 'not' }) },
  还在写: { can: () => world.open.some((r) => !r.answer && r.run === world.atWork && !world.typed.has(r.number)), does: () => {
    const r = world.open.find((one) => !one.answer && one.run === world.atWork && !world.typed.has(one.number))!;
    world.work(r);
    world.close(r, { error: refused('THREAD_INPUT_WRITING', '成员还没有把这条收下，写入还没结束'), kind: 'unknown' });
  } },
  '还在写，最后没写进去': { can: () => world.alive && world.open.some((r) => !r.answer && r.run === world.atWork && !world.typed.has(r.number)), does: () => {
    const r = world.open.find((one) => !one.answer && one.run === world.atWork && !world.typed.has(one.number))!;
    r.answer = { error: refused('THREAD_NOT_RECEIVING', '成员的输入通道已经关闭，这条没有送到'), kind: 'not' };
    world.close(r, { error: refused('THREAD_INPUT_WRITING', '成员还没有把这条收下，写入还没结束'), kind: 'unknown' });
  } },
  事后说了: { can: () => world.told.length > 0, does: () => {
    const { text, number, run, of, at, answer } = world.told.shift()!;
    // Of a number that is known to be there it says nothing new.
    if (of) of.known[at] = of.known.includes('ok') ? 'ok' : answer.ok && run !== world.believed ? 'earlier' : answer.kind;
    if (text === WORDS && answer.ok && !world.away && run === world.believed) world.confirmed = true;
    const { code, serverMessage } = (answer.error ?? {}) as { code?: string; serverMessage?: string };
    const outcome = answer.ok ? 'handed-over' : answer.kind === 'unread' ? 'unconfirmed' : 'not-typed';
    useOfficeStore.getState().handleWsEvent({ type: 'THREAD_INPUT_SETTLED', sessionId: 's', threadId: 't', inputId: number, outcome, ...(answer.ok ? {} : { code, error: serverMessage }) });
  } },
  成员结束: { can: () => world.alive, does: () => { world.ends(); world.tell(); } },
  成员换进程: { can: () => true, does: () => { world.ends(); world.next(); } },
  '换了进程，页面还不知道': { can: () => true, does: () => { world.ends(); world.next(false); } },
  页面知道了: { can: () => !world.away && heard() !== world.atWork, does: () => world.tell() },
  // The worker is gone, and what is on its way finds nobody; then the same task gets a new one.
  退回重派: { can: () => !world.alive, does: () => { for (const r of world.open) world.work(r); world.next(); } },
  内核重启: { can: () => true, does: () => { world.alive = false; for (const r of [...world.open]) world.close(r, LOST()); world.next(); } },
  知道了: { can: () => world.shown && notes().length > 0, does: () => { dismissNote(KEY, 'note'); dismissNote(KEY, 'earlier'); } },
  刷新页面: { can: () => world.numbers.length > 0 && !world.away, does: () => {
    for (const r of world.open) world.work(r);
    [world.open, world.numbers, world.told] = [[], [], []];
    useInjectionDrafts.setState({}, true);
    useOfficeStore.setState({ errorBanner: null, errorDetail: null });
    forgetRuns();
    world.tell();
  } },
  关掉输入处又打开: { can: () => !world.away, does: () => { if (world.shown) world.hide(); else appear(); world.shown = !world.shown; } },
  // As `switchSession` does it: other threads are in view, and the bar is cleared.
  去别的会话: { can: () => !world.away, does: () => {
    if (world.shown) world.hide();
    [world.shown, world.away] = [false, true];
    useOfficeStore.setState({ threads: [{ id: 'other', memberRun: 'o1' }], errorBanner: null });
  } },
  回到会话: { can: () => world.away, does: () => { world.away = false; world.tell(); useOfficeStore.setState({ errorBanner: null }); appear(); world.shown = true; } },
  别的标签页发同一句: { can: () => world.alive && !world.elsewhere.has(world.run), does: () => { world.elsewhere.add(world.run); } },
};

/** What must hold at every moment. */
function check() {
  assert.equal(broken, null, broken ?? '');
  const { sending } = draft();
  if (sending) assert.ok(world.open.some((r) => r.number === sending.line), 'the field waits, and nothing is on its way');
  if (world.confirmed && !sending) assert.notEqual(draft().text.trim(), WORDS, 'the member has the words, and they are still in the field');
  world.confirmed = false;
  for (const [run, got] of world.got) assert.ok(got <= (world.asked.get(run) ?? 0), `${run} got it ${got} times, asked for ${world.asked.get(run) ?? 0} times`);
  const { errorBanner, errorDetail } = useOfficeStore.getState();
  const said = notes().map((n) => ({ text: n.text, ...noteWords(n, draft().taken) }));
  const all = [...said.map((s) => s.headline + s.hint), `${errorBanner ?? ''}${errorDetail?.hint ?? ''}`];
  const last = world.numbers.at(-1);
  for (const { text, headline, hint, offer, enter } of said) {
    if (text !== WORDS) continue;
    if (PROMISE.test(headline + hint)) {
      assert.equal(offer?.how, 'again', `no number for: ${hint}`);
      assert.equal(offer.line, last!.number, 'the promise is about another number');
      assert.equal(enter, null, 'Enter sends what nobody knows about');
      const twice = world.numbers.filter((n) => n.number !== offer.line && n.run === last!.run && (world.typed.has(n.number) || world.open.some((r) => r.number === n.number)));
      assert.deepEqual(twice, [], `said not to come twice, and it is there under another number: ${hint}`);
    }
    // Under its number nothing more can come of it: the member had it and left, or another run is at work.
    if (last!.known.includes('unread') || (heard() && last!.run !== heard())) assert.notEqual(offer?.how, 'again', `no way on: ${headline}`);
  }
  assert.ok(said.filter(({ text }) => text === WORDS).length <= 1, 'the same words are told of twice, side by side');
  for (const words of all.filter((w) => w.includes(`「${WORDS}」`))) {
    const claim = words.replace(/要是.*/, '');
    // True of the run at work, not of any that has been.
    if (/已经交到|不用重发|都在成员手里/.test(claim)) assert.ok(heard() && (world.got.get(heard()!) ?? 0) > 0, `the member that is at work has not got it: ${words}`);
    // Nor that this run has not got it while it has, or while the words are on their way to it, from whichever page; and of
    // this page what is true of it.
    const [sent, out] = [(world.got.get(heard() ?? '') ?? 0) > 0, world.open.some((r) => r.text === WORDS && r.run === heard())];
    if (/没有收到/.test(claim)) assert.ok(!sent && !out && !world.elsewhere.has(heard() ?? ''), `the member that is at work has it, or is about to: ${words}`);
    if (/还没有发到/.test(claim)) assert.ok(heard() && !sent && !out, `it went to the run at work from here: ${words}`);
    // A run is called over only when it is.
    if (/之前一次运行时已经送到|那次运行已经结束/.test(claim)) assert.ok([...world.got.keys()].some((run) => run !== world.atWork), `the run that has it is at work: ${words}`);
    if (/已经换了一次运行/.test(claim)) assert.ok(world.numbers.some((n) => n.run !== world.atWork || n.run !== world.run), `it is still the same run: ${words}`);
    if (world.away) assert.doesNotMatch(words, /那次运行已经结束|没有收到|还没有发到/, 'the page does not see the member');
    if (world.away && /作为新的一句/.test(words)) assert.ok(last!.known.every((k) => k === 'not'), `it may be there: ${words}`);
    if (/已经(交到|送到)|也送到了/.test(claim)) assert.ok(world.all > 0, `it is not there: ${words}`);
    else if (!/不知道|不确定/.test(words)) assert.equal(world.all - world.gotBefore, 0, `it is there: ${words}`);
  }
}

const settled = async () => { for (let n = 0; n < 12; n++) await null; };
async function start(atOnce: boolean) {
  world.hide();
  world = new World(atOnce);
  broken = null;
  forgetRuns();
  world.tell();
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
  const { said: _said, went, ...rest } = draft();
  const field = { ...rest, went: went.filter((w: { run: string | null }) => [world.run, heard(), world.believed].includes(w.run ?? undefined)) };
  const lines = new Map<string, string>();
  const runs = new Map<string, string>();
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
    if ((name === 'run' || name === 'memberRun') && typeof value === 'string') return runs.get(value) ?? (runs.set(value, `r${runs.size}`), runs.get(value));
    if (value instanceof Error) return value.message;
    // Of these only the words differ, and those have been checked: what comes next goes by whether the number is lost.
    if (name === 'error' && (value as { unsure?: boolean } | null)?.unsure) return (value as { raw: string }).raw.includes('UNCONFIRMED') ? 'lost' : 'open';
    if (name === 'error' && value === null) return 'open';
    return value;
  };
  const { typed, open, numbers, alive, run, atWork, gotBefore, shown, atOnce, all } = world;
  const last = numbers.at(-1);
  return JSON.stringify([
    field, last && { number: last.number, run: last.run, known: [...new Set(last.known)].sort() },
    open.map(({ text, number, run: meant, answer }) => ({ text, number, run: meant, answer })),
    world.told.map(({ text, number, run: meant, answer }) => ({ text, number, run: meant, answer: answer.kind })),
    [...typed].filter(([number]) => lines.has(number) || open.some((o) => o.number === number) || JSON.stringify(field).includes(number))
      .map(([number, t]) => ({ number, unconfirmed: t.unconfirmed })),
    { run }, { run: atWork }, { run: heard() }, { run: world.believed }, world.away, world.elsewhere.has(heard() ?? ''), world.elsewhere.has(run), alive, all > gotBefore, all > 0, (world.got.get(heard() ?? '') ?? 0) > 0, shown, atOnce, errorBanner, errorDetail?.hint,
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

// Every order of up to four; from there on, up to six, one order for each way that things can stand. By hand: EVERY=5
// DEEPEST=8 looks at 900,000 orders and takes about eight minutes.
const EVERY = Number(process.env.EVERY ?? 4);
const DEEPEST = Number(process.env.DEEPEST ?? 6);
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
      most = Math.max(most, world.all);
    } catch (error) { await report(order, atOnce, error as Error); }
  }
  assert.deepEqual([...reached].sort(), Object.keys(EVENTS).sort(), 'each of them happened');
  assert.ok(most >= 3, 'and the words did reach the member');
});

// What the acceptor saw on the real page, step by step: the member had it twice.
test('sent anew to the next run, the answer lost, and sent again: once more, not twice', async () => {
  for (const atOnce of [true, false]) {
    assert.equal(await follow(['发送', '回答丢了', '成员换进程', 'Enter', '作为新的一句发送', '回答丢了', 'Enter', '再发一次', '回答到了'], atOnce), true);
    assert.deepEqual([world.all, [...world.asked.values()], world.numbers.length, draft().text], [2, [1, 1], 2, '']);
  }
});

// What the acceptor saw next: the task given back to a new worker, and the kernel started anew. One in each run at most.
test('the task is given back, or the kernel starts anew: what was sent before is not typed for the run that follows', async () => {
  for (const atOnce of [true, false]) for (const change of [['成员结束', '退回重派'], ['内核重启'], ['换了进程，页面还不知道']]) {
    assert.equal(await follow(['发送', '回答丢了', ...change], atOnce), true);
    if (change[0].includes('不知道')) {
      // The page still offers it under its number, for the run that it knows; the kernel types nothing, and says why.
      await step('再发一次');
      await step('回答到了');
      assert.equal(heard(), world.run, 'the page has learnt it from the answer');
    }
    assert.deepEqual([[...world.got], button('again')], [[['r1', 1]], undefined]);
    await step('作为新的一句发送');
    await step('回答到了');
    assert.deepEqual([[...world.got], draft().text], [[['r1', 1], ['r2', 1]], '']);
  }
});

// Two answers for one number, the older one first: neither says that the run at work has it.
test('late answers are told for the run that they are about, whichever comes first', async () => {
  for (const order of [['回答到了', '回答到了'], ['后发的先答', '回答到了']]) {
    await follow(['发送', '等到头了', '再发一次', '等到头了', '成员换进程', ...order], true);
    const { headline, offer } = noteWords(notes()[0], draft().taken);
    assert.match(headline, /^「改一下」在成员之前一次运行时已经送到；从这个页面还没有发到现在这次运行，/);
    assert.deepEqual([offer, draft().text], [{ how: 'anew' }, WORDS]);
  }
  // Said while it was true, and no longer once another run is at work: in the bar, too.
  await follow(['发送', '等到头了', '关掉输入处又打开', '回答到了'], true);
  assert.match(useOfficeStore.getState().errorBanner!, /已经交到成员手里了，不用重发/);
  await step('成员换进程');
  assert.match(useOfficeStore.getState().errorBanner!, /从这个页面还没有发到现在这次运行/);
});

test('a button that was drawn before more was known does nothing: the words are told again', async () => {
  await follow(['发送', '回答丢了'], true);
  const before = button('again');
  await step('成员换进程');
  assert.equal(button('anew')?.how, 'anew');
  const { said } = draft();
  void sendInjection(KEY, 't', before);
  await settled();
  assert.deepEqual([world.numbers.length, draft().sending, draft().said], [1, null, said + 1]);
});

// Seven and eight steps, longer than the orders gone through above: the run that got it has told, another one is at work, and
// the older answer comes last. The words are still in doubt for that one: they do not go out as new ones by Enter.
test('an older answer that comes after the run is over does not make a new line of the words', async () => {
  for (const atOnce of [true, false]) for (const first of ['回答到了', '后发的先答']) for (const over of ['成员结束', '成员换进程']) {
    // The member had it with the first of the two answers; the other request is answered with what is known of its number.
    assert.equal(await follow(['发送', '等到头了', '再发一次', first, over, '回答到了', '发送'], atOnce), true);
    assert.deepEqual([world.numbers.length, world.open.length, world.all, button('anew')?.how], [1, 0, 1, 'anew'], `${first}, ${over}`);
    if (!world.alive) await step('退回重派');
    await step('作为新的一句发送');
    await step('回答到了');
    assert.deepEqual([[...world.got.values()], draft().text], [[1, 1], '']);
  }
});

// What the acceptor saw: the run at work had it, and the page said that it had not, beside a second notice.
test('the first answer comes while the same words are on their way to the run at work, or after: it is not said that this one has not got them', async () => {
  for (const closed of [false, true]) {
    await follow(['发送', '等到头了', '成员换进程', '作为新的一句发送'], true);
    if (closed) await step('关掉输入处又打开');
    await step('回答到了');
    assert.deepEqual([notes(), useOfficeStore.getState().errorBanner], [[], null], 'nothing yet: the answer that is waited for will tell');
    await step('等到头了');
    assert.equal(notes().length, 1);
    const { headline, offer } = noteWords(notes()[0], draft().taken);
    assert.match(headline, /^「改一下」在成员之前一次运行时已经送到了；后来这次没等到回音，还不知道有没有送到/);
    assert.equal(offer.line, world.numbers[1].number);
    if (closed) assert.equal(useOfficeStore.getState().errorBanner, headline);
    await step('回答到了');
    assert.deepEqual([...world.got.values()], [1, 1]);
  }
});

test('the words went to the run at work from the other place: said there and in the bar, and taken back when nothing came of it', async () => {
  const OF_BOTH = /^「改一下」在成员之前一次运行时已经送到，后来也往现在这次运行发过；/;
  const NOT_HERE = /从这个页面还没有发到现在这次运行/;
  for (const closed of [false, true]) {
    await follow(['发送', '等到头了', '成员换进程', ...(closed ? ['关掉输入处又打开'] : []), '回答到了'], true);
    const says = () => (closed ? useOfficeStore.getState().errorBanner! : noteWords(notes()[0], draft().taken).headline);
    assert.match(says(), NOT_HERE);
    writeInjection('intervene:t', WORDS);
    void sendInjection('intervene:t', 't');
    await settled();
    assert.match(says(), OF_BOTH);
    const [request] = world.open;
    if (closed) { world.close(request); await settled(); assert.match(says(), OF_BOTH, 'there for good'); } else {
      world.close(request, { error: refused('THREAD_INPUT_TOO_LATE', '没有送'), kind: 'not' });
      await settled();
      assert.match(says(), NOT_HERE);
    }
  }
});

// What the acceptor saw: the member was at work all the time; the page said that its run was over, kept the words in the
// field, and Enter gave them to the same process a second time.
test('the answer comes while another conversation is open: the field is empty when the user is back, and Enter sends nothing', async () => {
  for (const atOnce of [true, false]) for (const before of [[], ['等到头了'], ['回答丢了', '再发一次'], ['等到头了', '再发一次']]) {
    assert.equal(await follow(['发送', ...before, '去别的会话', '回答到了'], atOnce), true);
    assert.doesNotMatch(useOfficeStore.getState().errorBanner ?? '', /之前一次运行|已经结束|作为新的/);
    await step('回到会话');
    assert.equal(draft().text, '');
    const { length } = world.open;
    send();
    await settled();
    assert.deepEqual([world.open.length, world.numbers.length, [...world.got.values()]], [length, 1, [1]], before.join());
  }
  // The kernel says in its answer that another run is at work by now: the words stay, and are told when it is in view again.
  await follow(['发送', '去别的会话', '成员换进程'], true);
  world.close(world.open[0], { ok: { memberRun: 'r1', thread: { memberRun: 'r2' } }, kind: 'ok' });
  await settled();
  assert.equal(draft().text, WORDS, 'the page has heard it from the answer');
  await step('回到会话');
  assert.match(noteWords(notes()[0], draft().taken).headline, /在成员之前一次运行时已经送到/);
  await follow(['发送', '等到头了', '去别的会话', '成员换进程', '回到会话', '回答到了'], true);
  assert.match(noteWords(notes()[0], draft().taken).headline, /在成员之前一次运行时已经送到/);
  assert.equal(draft().text, WORDS);
});

test('a bar that was cleared stays so, whatever run is at work next', async () => {
  await follow(['发送', '等到头了', '关掉输入处又打开', '回答到了'], true);
  assert.match(useOfficeStore.getState().errorBanner!, /已经交到成员手里了/);
  useOfficeStore.setState({ errorBanner: null });
  await step('成员换进程');
  assert.equal(useOfficeStore.getState().errorBanner, null);
});

// What the acceptor saw: another page had given the words to the run at work, and this one said that it had not got them.
test('another page has sent the same words to the run at work: only what went from this one is told', async () => {
  for (const order of [['别的标签页发同一句', '回答到了'], ['回答到了', '别的标签页发同一句']]) for (const closed of [false, true]) {
    await follow(['发送', '等到头了', '成员换进程', ...(closed ? ['关掉输入处又打开'] : []), ...order], true);
    const { headline } = noteWords(notes()[0], draft().taken);
    assert.equal(headline, '「改一下」在成员之前一次运行时已经送到；从这个页面还没有发到现在这次运行，别处有没有发过这里看不到；要发给它，可以作为新的一句发送。');
    if (closed) assert.equal(useOfficeStore.getState().errorBanner, headline);
    else { await step('Enter'); assert.equal(world.numbers.length, 1, 'not by Enter'); }
  }
});

// A read of the conversation that was overtaken by the next run (the acceptor's cases g and gx).
test('an old list of threads names a run that is over: nothing is said of it, and the field does not wait for ever', async () => {
  await follow(['成员换进程', '发送'], true);
  const old = () => useOfficeStore.setState({ threads: [{ id: 't', memberRun: 'r1' }] });
  old();
  await step('回答到了');
  assert.deepEqual([draft().text, draft().sending, notes(), world.got.get('r2')], ['', null, [], 1]);
  await follow(['成员换进程', '发送', '等到头了'], true);
  old();
  await step('回答到了');
  assert.match(noteWords(notes()[0], draft().taken).headline, /^「改一下」已经送到过成员那里；/);
  // One that names nobody, though the run is at work: a new line goes out for nobody, and is refused when that run is in
  // view again, which has the words by now. The wait ends, and it is said what became of both.
  await follow(['发送', '等到头了'], true);
  useOfficeStore.setState({ threads: [{ id: 't' }] });
  await settled();
  world.close(world.open[0]);
  await settled();
  send(button('anew')!);
  world.tell();
  world.close(world.open[0]);
  await settled();
  assert.deepEqual([draft().sending, world.got.get('r1')], [null, 1]);
  assert.match(noteWords(notes()[0], draft().taken).headline, /^「改一下」更早那次已经送到了；后来这次没有送（/);
});
