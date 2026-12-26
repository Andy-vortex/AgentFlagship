// The lot of whoever accepted block HK1, beside injection-model.test.ts: two places of one member, a second member,
// 「知道了」, a reload, refusals without typing, the worker gone, the same task given to a new worker, the kernel started
// anew. `Num` is what the page may know of a number by the answers that it was given; what it does and says is held against
// that. The kernel goes by crates/kernel/src/orchestrator/say.rs: a number is for one run, and forgotten with it.
// SEED and ROUNDS choose another lot.
import assert from 'node:assert/strict';
import { join } from 'node:path';
import { after, test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
const root = fileURLToPath(new URL('../', import.meta.url));
Object.defineProperty(globalThis, 'localStorage', { configurable: true, writable: true, value: { getItem: () => null, setItem() {}, removeItem() {}, clear() {} } });
const { createServer } = await import(pathToFileURL(join(root, 'node_modules/vite/dist/node/index.js')).href);
const vite = await createServer({ root, configFile: false, logLevel: 'error', server: { middlewareMode: true, hmr: false, watch: null }, optimizeDeps: { noDiscovery: true, include: [] } });
after(() => vite.close());
const { apiClient } = await vite.ssrLoadModule('/src/api/client.ts');
const { kernelHttpError } = await vite.ssrLoadModule('/src/api/errors.ts');
const { useOfficeStore } = await vite.ssrLoadModule('/src/store/useOfficeStore.ts');
const D = await vite.ssrLoadModule('/src/components/injectionDrafts.ts');
const { forgetRuns } = await vite.ssrLoadModule('/src/store/memberRuns.ts');
D.injectionClock.after = () => null; D.injectionClock.cancel = () => {};
const ROUNDS = Number(process.env.ROUNDS ?? 40000); let seed = Number(process.env.SEED ?? 7) >>> 0;
const rnd = () => { seed = (seed + 0x6d2b79f5) >>> 0; let t = seed; t = Math.imul(t ^ (t >>> 15), t | 1); t ^= t + Math.imul(t ^ (t >>> 7), t | 61); return ((t ^ (t >>> 14)) >>> 0) / 4294967296; };
const pick = <T,>(a: T[]): T => a[Math.floor(rnd() * a.length)];
const TEXTS = ['改一下', '先写测试']; const PLACES = ['quick:a', 'intervene:a', 'quick:b'];
const http = (status: number, code: string, error: string) => kernelHttpError(status, code ? { error, code } : { error }, '');
type Req = { key: string; thread: string; text: string; number: string; run?: string; ans: any; done: (a: any) => void };
type Member = { alive: boolean; run: string; worker: boolean; typed: Map<string, { un: boolean }>; got: Map<string, number> };
/** What the page may know of one number, by the answers that it was given. */
type Num = { number: string; known: string[]; got: number; run?: string };
let members: Record<string, Member>, open: Req[], books: Map<string, Num[]>, hide: Record<string, (() => void) | null>, act: { anew: boolean }, trail: string[];
const book = (key: string, text: string) => { const k = key + '|' + text; if (!books.has(k)) books.set(k, []); return books.get(k)!; };
const ENDED = () => ({ error: http(409, 'THREAD_ENDED', '成员已经结束，这条没有送到'), k: 'not' });
const UNREAD = () => ({ error: http(409, 'THREAD_INPUT_UNCONFIRMED', '成员随即结束了，不确定有没有读到这条'), k: 'unread' });
const CHANGED = (run: string) => ({ error: kernelHttpError(409, { error: '成员已经换了一次运行', code: 'THREAD_RUN_CHANGED', memberRun: run }, ''), now: run, k: 'not' });
function work(r: Req, dying = false) {
  if (r.ans) return; const m = members[r.thread];
  if (!m.worker) { r.ans = ENDED(); return; }
  const had = r.run === m.run ? m.typed.get(r.number) : undefined;
  const ok = { ok: { memberRun: r.run, thread: { memberRun: m.alive ? m.run : undefined } }, k: 'ok' };
  if (had) { r.ans = had.un ? UNREAD() : ok; return; }
  if (!m.alive) { r.ans = ENDED(); return; }
  if (r.run !== m.run) { r.ans = CHANGED(m.run); return; }
  m.got.set(r.text, (m.got.get(r.text) ?? 0) + 1);
  m.typed.set(r.number, { un: dying }); book(r.key, r.text).find((n) => n.number === r.number)!.got += 1;
  r.ans = dying ? UNREAD() : ok; holds(kept(), 'promised not twice, and the member got the words twice');
}
/** The run at work as far as the page has been told: at once. */
const heard = (thread: string) => useOfficeStore.getState().threads.find((t: any) => t.id === thread)?.memberRun;
const tell = () => { if (away) return; for (const [id, m] of Object.entries(members)) believed[id] = m.alive ? m.run : undefined; useOfficeStore.setState({ threads: Object.entries(members).map(([id, m]) => ({ id, memberRun: m.alive ? m.run : undefined })) }); };
/** Another conversation is open; what the page was told last of each member; the runs that got the words from another page. */
let away = false, elsewhere = new Set<string>(); const believed: Record<string, string | undefined> = {};
/** What is known of a line that is there goes by the run that the page knew, and by what the answer says of it. */
function learn(r: Req, a: any) { const known = believed[r.thread], now = a.ok ? a.ok.thread.memberRun : a.now; if (known === r.run && (a.ok || a.now)) believed[r.thread] = now; return a.ok && (known !== r.run || (away && now !== r.run)) ? 'earlier' : a.k; }
/**
 * 「不会多收到」 was said, and the button beside it pressed: of all numbers that had gone from this page by then
 * (what was refused may be sent once more afterwards, by the user), that run gets one. */
let promises: { thread: string; run?: string; numbers: Set<string> }[] = [];
const sameWords = (thread: string, text: string) => PLACES.filter((k) => k.split(':')[1] === thread).flatMap((k) => book(k, text));
const kept = () => promises.every(({ thread, run, numbers }) => members[thread].run !== run || [...members[thread].typed.keys()].filter((n) => numbers.has(n)).length <= 1);
/** What the kernel may tell every page after an answer that knew less, or was lost. */
let written: { r: Req; of: Num; at: number }[] = [];
function close(r: Req, a?: any) { open = open.filter((o) => o !== r); a ??= r.ans; const of = book(r.key, r.text).find((n) => n.number === r.number); of?.known.push(learn(r, a)); if (a.k === 'unknown' && r.ans && of) written.push({ r, of, at: of.known.length - 1 }); r.done(a); }
function tellAll({ r, of, at }: typeof written[number]) {
  written = written.filter((t) => t.r !== r); of.known[at] = of.known.includes('ok') ? 'ok' : r.ans.ok && r.run !== believed[r.thread] ? 'earlier' : r.ans.k;
  const outcome = r.ans.ok ? 'handed-over' : r.ans.k === 'unread' ? 'unconfirmed' : 'not-typed', { code, serverMessage: error } = r.ans.error ?? {};
  useOfficeStore.getState().handleWsEvent({ type: 'THREAD_INPUT_SETTLED', sessionId: 's', threadId: r.thread, inputId: r.number, outcome, ...(r.ans.ok ? {} : { code, error }) });
}
let from = ''; let broken: string[] = []; const holds = (ok: boolean, why: string) => { if (!ok) broken.push(why); };
apiClient.interveneThread = (thread: string, { input, inputId, memberRun }: any) => new Promise((ok, no) => {
  const nums = book(from, input); const last = nums.at(-1);
  if (last?.number !== inputId) {
    holds(!nums.some((n) => n.number === inputId), 'an older number is used again');
    // A new number without 「作为新的一句发送」: only where the page was told that the last one is there, or that nothing came of it.
    if (last && !act.anew) holds(last.known.includes('ok') || (last.known.length > 0 && last.known.every((k) => k === 'not')), `a new number unasked, the last one was known as ${JSON.stringify([...new Set(last.known)])}`);
    if (last && !act.anew) holds(!last.known.includes('earlier'), 'a new number after an earlier run unasked');
    nums.push({ number: inputId, known: [], got: 0, run: memberRun });
  }
  const r: Req = { key: from, thread, text: input, number: inputId, run: memberRun, ans: null, done: (a) => (a.ok ? ok(a.ok) : no(a.error)) };
  open.push(r); if (rnd() < 0.5) work(r);
});
const draft = (key: string) => D.draftAt(D.useInjectionDrafts.getState(), key);
const send = (key: string, how?: any) => { from = key; act = { anew: how?.how === 'anew' }; void D.sendInjection(key, key.split(':')[1], how); };
const buttons = (key: string) => { const d = draft(key); return d.sending ? [] : [d.note, d.earlier].filter((n: any) => n && n.text === d.text.trim()).map((n: any) => ({ text: n.text, ...D.noteWords(n, d.taken) })).filter((w: any) => w.offer); };
const settled = async () => { for (let n = 0; n < 12; n++) await null; };
let runs = 0;
const newMember = (): Member => ({ alive: true, run: `r${++runs}`, worker: true, typed: new Map(), got: new Map() });
let stale: { key: string; offer: any } | null = null;
const lose = { error: new TypeError('Failed to fetch'), k: 'unknown' };
function events(): [string, () => void][] {
  const e: [string, () => void][] = [];
  for (const key of PLACES) {
    const d = draft(key), at = key.replace('quick:', 'q').replace('intervene:', 'i');
    if (hide[key]) {
      if (!d.sending) {
        for (const t of TEXTS) e.push([`${at} 写「${t}」Enter`, () => { D.writeInjection(key, rnd() < 0.2 ? t + ' ' : t); send(key); }]);
        if (d.text.trim()) e.push([`${at} Enter`, () => send(key)]);
        for (const b of buttons(key)) e.push([`${at} 按钮${b.offer.how}`, () => {
          const nums = book(key, b.text), last = nums.at(-1)!, had = last?.got, promised = /放心|第二遍|多收到/.test(b.hint) && b.offer.how === 'again';
          stale = { key, offer: b.offer }; send(key, b.offer); if (b.offer.how === 'again') assert.equal(nums.at(-1), last, 'again: another number');
          if (promised) promises.push({ thread: key.split(':')[1], run: last.run, numbers: new Set(sameWords(key.split(':')[1], b.text).filter((n) => n.got || open.some((r) => r.number === n.number) || n.known.some((k) => k !== 'not')).map((n) => n.number)) });
          if (promised) { const r = open.at(-1)!; if (r.number === last.number && !r.ans && rnd() < 0.7) work(r); if (had) assert.equal(last.got, had, 'promised not twice, and it came twice'); }
        }]);
      } else e.push([`${at} 等到头`, () => D.stopWaiting(key)]);
      if (d.note) e.push([`${at} 知道了`, () => D.dismissNote(key, 'note')]);
      if (d.earlier) e.push([`${at} 知道了2`, () => D.dismissNote(key, 'earlier')]);
    }
    if (!away) e.push([`${at} 开关`, () => { if (hide[key]) { hide[key]!(); hide[key] = null; } else hide[key] = D.showInjection(key, { sent() {}, before() {} }); }]);
  }
  if (stale && hide[stale.key] && !draft(stale.key).sending) e.push(['旧按钮', () => send(stale!.key, stale!.offer)]);
  open.forEach((r, i) => {
    e.push([`答${i}`, () => { work(r); close(r); }], [`答${i}'`, () => { work(r); close(r); }], [`丢${i}`, () => { work(r); close(r, lose); }]);
    if (!r.ans) {
      e.push([`太忙${i}`, () => close(r, { error: http(409, 'THREAD_INPUT_TOO_LATE', '本地服务太忙，10 秒内没轮到这条，没有送'), k: 'not' })]);
      e.push([`排队${i}`, () => close(r, { error: http(409, 'THREAD_INPUT_PENDING', '前面还有一条正在写'), k: 'unknown' })]);
      if (!members[r.thread].typed.has(r.number)) e.push([`收不到${i}`, () => close(r, { error: http(409, 'THREAD_NOT_RECEIVING', '成员的输入通道已经关闭'), k: 'not' })]);
      e.push([`500 ${i}`, () => close(r, { error: http(500, '', 'boom'), k: 'not' })]);
    }
  });
  if (written.length) e.push(['事后说了', () => tellAll(written[0])], ['后写完的先说', () => tellAll(written.at(-1)!)]);
  for (const t of ['a', 'b']) {
    const m = members[t]; const last = () => { for (const r of open) if (r.thread === t && m.alive) work(r, true); };
    if (m.alive) e.push([`${t} 结束`, () => { last(); m.alive = false; tell(); }]);
    if (m.worker) e.push([`${t} 换进程`, () => { last(); members[t] = newMember(); tell(); }], [`${t} 工人走了`, () => { last(); m.alive = false; m.worker = false; tell(); }]);
    else e.push([`${t} 退回重派`, () => { members[t] = newMember(); tell(); }]);
  }
  if (rnd() < 0.2) e.push(['内核重启', () => { for (const r of [...open]) close(r, lose); members = { a: newMember(), b: newMember() }; tell(); }]);
  e.push(away ? ['回到会话', () => { away = false; tell(); useOfficeStore.setState({ errorBanner: null }); for (const k of PLACES) hide[k] = D.showInjection(k, { sent() {}, before() {} }); }]
    : ['去别的会话', () => { away = true; for (const k of PLACES) { hide[k]?.(); hide[k] = null; } useOfficeStore.setState({ threads: [], errorBanner: null }); }]);
  if (members.a.alive && rnd() < 0.3) e.push(['别的标签页发', () => { for (const t of TEXTS) elsewhere.add(`${members.a.run} ${t}`); }]);
  if (!away && rnd() < 0.1) e.push(['刷新', () => { D.useInjectionDrafts.setState({}, true); useOfficeStore.setState({ errorBanner: null, errorDetail: null }); books.clear(); promises = []; open = []; written = []; stale = null; }]);
  return e;
}
function check() {
  if (broken.length) { const [why] = broken; broken = []; throw new Error(why); }
  for (const key of PLACES) for (const n of [draft(key).note, draft(key).earlier]) if (n) {
    const w = D.noteWords(n, draft(key).taken), s = (w.headline + ' ' + w.hint).replaceAll('有没有送到', ''), nums = book(key, n.text), got = nums.reduce((a, b) => a + b.got, 0);
    if (/放心|不会收到第二遍|多收到/.test(w.hint) && /已经送到/.test(w.hint)) { assert.equal(w.offer?.how, 'again'); assert.equal(w.offer.line, nums.at(-1)?.number, 'the promise is about another number'); assert.equal(w.enter, null);
      const at = key.split(':')[1], twice = sameWords(at, n.text).filter((o) => o.number !== w.offer.line && o.run === nums.at(-1)!.run && ((members[at].run === o.run && members[at].typed.has(o.number)) || open.some((r) => r.number === o.number)));
      assert.equal(twice.length, 0, `said not to come twice, and it went there from another place: ${w.hint}`); }
    if (/没有送到/.test(s) && !/不知道|不确定/.test(s)) assert.ok(got === 0 || nums.at(-1)!.got === 0, `says not there: ${w.headline}`);
    if (/刚才那条.*已经交到/.test(w.headline)) assert.ok(!nums.at(-1)?.known.includes('earlier'), 'said to be there now, after the page was told: an earlier run');
    if (/已经交到|不用重发|都在成员手里/.test(w.headline)) { const at = key.split(':')[1]; assert.ok(heard(at) && (members[at].got.get(n.text) ?? 0) > 0, `the member at work has not got it: ${w.headline}`); }
    if (/没有收到|还没有发到/.test(w.headline)) { const at = key.split(':')[1]; assert.ok(!(/没有收到/.test(w.headline) && elsewhere.has(`${heard(at)} ${n.text}`)) && !(heard(at) === members[at].run && members[at].got.get(n.text)) && !open.some((r) => r.thread === at && r.text === n.text && r.run === heard(at)), `the member at work has it, or is about to: ${w.headline}`); }
    if (/之前一次运行时已经送到|那次运行已经结束/.test(w.headline)) { const m = members[key.split(':')[1]]; assert.ok(nums.some((o) => o.got > 0 && o.run !== (m.alive ? m.run : undefined)), `the run that has it is at work: ${w.headline}`); }
    if (/已经交到|已经送到|也送到了/.test(w.headline)) assert.ok(got > 0, `says there: ${w.headline}`);
  }
  for (const key of PLACES) { const { sending } = draft(key); assert.ok(!sending || open.some((r) => r.key === key && r.number === sending.line), 'the field waits, and nothing is on its way'); }
  const bar = useOfficeStore.getState().errorBanner ?? '';
  if (away) assert.doesNotMatch(bar, /那次运行已经结束|没有收到|还没有发到/, `the page does not see the member: ${bar}`);
  for (const [k, nums] of books) for (const n of nums) assert.ok(n.got <= 1, `${k} one number twice`);
}
test('several members and places at once, by lot: what the page does and says is what it may know', async () => {
  let steps = 0, bad = 0; const kinds = new Map<string, number>(), told = new Map<string, string>();
  for (let round = 0; round < ROUNDS; round++) {
    for (const k of PLACES) hide?.[k]?.();
    members = { a: newMember(), b: newMember() }; open = []; written = []; books = new Map(); promises = []; stale = null; trail = []; away = false; elsewhere = new Set(); forgetRuns(); tell(); broken = []; act = { anew: false }; hide = {} as any;
    D.useInjectionDrafts.setState({}, true); useOfficeStore.setState({ errorBanner: null, errorDetail: null });
    // Half of them with one place only: more happens to the same words.
    const only = round % 2 ? 'q' : ''; for (const k of PLACES) hide[k] = D.showInjection(k, { sent() {}, before() {} });
    const length = 4 + Math.floor(rnd() * 7);
    try {
      for (let n = 0; n < length; n++) {
        const all = events().filter(([name]) => !only || !(name.startsWith('ia') || name.startsWith('qb') || name.startsWith('b ') || name.includes('先写')));
        const some = all.filter(([name]) => !(/开关/.test(name) && rnd() < 0.8) && !(/工人走了|结束/.test(name) && rnd() < (/工人/.test(name) ? 0.85 : 0.6)) && !(/^知道了/.test(name) && rnd() < 0.5)); const more = some.flatMap((e) => (/按钮|Enter$/.test(e[0]) && !/写/.test(e[0]) ? [e, e, e, e] : /写「改/.test(e[0]) ? [e, e] : [e])); const [name, does] = pick(more.length ? more : all); trail.push(name); kinds.set(name.replace(/^(qa|ia|qb|a|b) /, '').replace(/\d'?$/, ''), (kinds.get(name.replace(/^(qa|ia|qb|a|b) /, '').replace(/\d'?$/, '')) ?? 0) + 1);
        does(); await settled(); check(); steps++;
      }
    } catch (e: any) { bad++; const m = String(e.message).split('\n')[0].replace(/[0-9a-f]{32}/g, '#'); const t = trail.join(' → '); if (!told.has(m) || told.get(m)!.length > t.length) told.set(m, t); }
  }
  console.log(`rounds ${ROUNDS} steps ${steps} violations ${bad} kinds ${JSON.stringify([...kinds])}`);
  assert.deepEqual([bad, ...[...told].map(([m, t]) => `${m} || ${t}`)], [0]);
  for (const kind of ['退回重派', '内核重启', '换进程', '太忙', '500 ', '知道了', '刷新', '按钮again', '按钮anew', '去别的会话', '回到会话', '别的标签页发', '事后说了', '后写完的先说']) assert.ok(kinds.has(kind), `${kind} happened`);
});
