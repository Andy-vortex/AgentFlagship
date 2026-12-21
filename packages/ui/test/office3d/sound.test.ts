// Block WU11: optional Web Audio synthesized office sounds.
import assert from 'node:assert/strict';
import test from 'node:test';
import type { LedgerEntry, OwnedItem } from '@agent-office/shared';
import type { LedgerAnnouncement } from '../../src/world/store.ts';
import { CUES, cueForAnnouncement, cueLength, type CueName } from '../../src/office3d/sound/cues.ts';
import {
  DEFAULT_SOUND_SETTINGS,
  SOUND_SETTINGS_KEY,
  readSoundSettings,
  writeSoundSettings,
  type StorageLike,
} from '../../src/office3d/sound/settings.ts';
import {
  createSoundEngine,
  type AudioBufferLike,
  type AudioBufferSourceNodeLike,
  type AudioLike,
  type AudioNodeLike,
  type AudioParamLike,
  type BiquadFilterNodeLike,
  type GainNodeLike,
  type OscillatorNodeLike,
} from '../../src/office3d/sound/engine.ts';

interface ParamCall {
  op: 'setValueAtTime' | 'exponentialRampToValueAtTime' | 'setTargetAtTime';
  value: number;
  time: number;
  tc?: number;
}

function makeParam(initial = 0): AudioParamLike & { calls: ParamCall[] } {
  const calls: ParamCall[] = [];
  return {
    value: initial,
    calls,
    setValueAtTime(value: number, startTime: number) {
      this.value = value;
      calls.push({ op: 'setValueAtTime', value, time: startTime });
    },
    exponentialRampToValueAtTime(value: number, endTime: number) {
      this.value = value;
      calls.push({ op: 'exponentialRampToValueAtTime', value, time: endTime });
    },
    setTargetAtTime(target: number, startTime: number, timeConstant: number) {
      this.value = target;
      calls.push({ op: 'setTargetAtTime', value: target, time: startTime, tc: timeConstant });
    },
  };
}

interface RecordedOsc extends OscillatorNodeLike {
  frequency: AudioParamLike & { calls: ParamCall[] };
  startedAt: number | null;
  stoppedAt: number | null;
  disconnected: boolean;
}

interface RecordedSource extends AudioBufferSourceNodeLike {
  startedAt: number | null;
  stoppedAt: number | null;
  disconnected: boolean;
}

interface RecordedGain extends GainNodeLike {
  gain: AudioParamLike & { calls: ParamCall[] };
  disconnected: boolean;
}

interface RecordedFilter extends BiquadFilterNodeLike {
  frequency: AudioParamLike & { calls: ParamCall[] };
  Q: AudioParamLike & { calls: ParamCall[] };
  disconnected: boolean;
}

interface FakeAudioContext extends AudioLike {
  state: AudioContextState;
  oscillators: RecordedOsc[];
  sources: RecordedSource[];
  gains: RecordedGain[];
  filters: RecordedFilter[];
  buffers: number;
  resumeCalls: number;
  suspendCalls: number;
  closeCalls: number;
  autoResume: boolean;
  resolveResume: (() => void) | null;
}

function makeFakeContext(clock: { now: number }, initialState: AudioContextState = 'running', autoResume = true): FakeAudioContext {
  const oscillators: RecordedOsc[] = [];
  const sources: RecordedSource[] = [];
  const gains: RecordedGain[] = [];
  const filters: RecordedFilter[] = [];
  const destination: AudioNodeLike = { connect: () => destination, disconnect: () => {} };

  const ctx: FakeAudioContext = {
    get currentTime() {
      return clock.now / 1000;
    },
    sampleRate: 48000,
    state: initialState,
    destination,
    oscillators,
    sources,
    gains,
    filters,
    buffers: 0,
    resumeCalls: 0,
    suspendCalls: 0,
    closeCalls: 0,
    autoResume,
    resolveResume: null,
    createOscillator() {
      const freq = makeParam(440);
      const osc: RecordedOsc = {
        type: 'sine',
        frequency: freq,
        startedAt: null,
        stoppedAt: null,
        disconnected: false,
        connect: () => osc,
        disconnect() {
          osc.disconnected = true;
        },
        start(when = 0) {
          osc.startedAt = when;
        },
        stop(when = 0) {
          osc.stoppedAt = when;
        },
        addEventListener() {},
      };
      oscillators.push(osc);
      return osc;
    },
    createGain() {
      const gainParam = makeParam(1);
      const node: RecordedGain = {
        gain: gainParam,
        disconnected: false,
        connect: () => node,
        disconnect() {
          node.disconnected = true;
        },
      };
      gains.push(node);
      return node;
    },
    createBiquadFilter() {
      const freq = makeParam(350);
      const q = makeParam(1);
      const node: RecordedFilter = {
        type: 'lowpass',
        frequency: freq,
        Q: q,
        disconnected: false,
        connect: () => node,
        disconnect() {
          node.disconnected = true;
        },
      };
      filters.push(node);
      return node;
    },
    createBuffer(_channels: number, length: number): AudioBufferLike {
      ctx.buffers += 1;
      const data = new Float32Array(length);
      return { getChannelData: () => data };
    },
    createBufferSource() {
      const src: RecordedSource = {
        buffer: null,
        startedAt: null,
        stoppedAt: null,
        disconnected: false,
        connect: () => src,
        disconnect() {
          src.disconnected = true;
        },
        start(when = 0) {
          src.startedAt = when;
        },
        stop(when = 0) {
          src.stoppedAt = when;
        },
        addEventListener() {},
      };
      sources.push(src);
      return src;
    },
    resume() {
      ctx.resumeCalls += 1;
      if (ctx.autoResume) {
        ctx.state = 'running';
        return Promise.resolve();
      }
      return new Promise<void>((resolve) => {
        ctx.resolveResume = () => {
          ctx.state = 'running';
          resolve();
        };
      });
    },
    suspend() {
      ctx.suspendCalls += 1;
      ctx.state = 'suspended';
      return Promise.resolve();
    },
    close() {
      ctx.closeCalls += 1;
      ctx.state = 'closed';
      return Promise.resolve();
    },
  };
  return ctx;
}

function makeHarness(options?: { initialState?: AudioContextState; autoResume?: boolean; nullContext?: boolean; seed?: number }) {
  const clock = { now: 0 };
  let nextTimerId = 1;
  const timers = new Map<number, { at: number; fn: () => void }>();
  const contexts: FakeAudioContext[] = [];
  let createCalls = 0;

  let rng = options?.seed ?? 123456789;
  const random = () => {
    rng = (rng * 1664525 + 1013904223) >>> 0;
    return rng / 0x100000000;
  };

  const engine = createSoundEngine({
    createContext: () => {
      createCalls += 1;
      if (options?.nullContext) return null;
      const ctx = makeFakeContext(clock, options?.initialState ?? 'running', options?.autoResume ?? true);
      contexts.push(ctx);
      return ctx;
    },
    now: () => clock.now,
    random,
    setTimer: (fn, ms) => {
      const id = nextTimerId++;
      timers.set(id, { at: clock.now + ms, fn });
      return id;
    },
    clearTimer: (id) => {
      timers.delete(id);
    },
  });

  function advance(ms: number) {
    const target = clock.now + ms;
    while (true) {
      let earliestId: number | null = null;
      let earliestAt = Infinity;
      for (const [id, entry] of timers) {
        if (entry.at <= target && entry.at < earliestAt) {
          earliestAt = entry.at;
          earliestId = id;
        }
      }
      if (earliestId === null) break;
      const entry = timers.get(earliestId);
      timers.delete(earliestId);
      clock.now = earliestAt;
      entry?.fn();
    }
    clock.now = target;
  }

  return {
    engine,
    clock,
    contexts,
    get createCalls() {
      return createCalls;
    },
    get activeTimers() {
      return timers.size;
    },
    advance,
  };
}

function memoryStorage(initial?: Record<string, string>): StorageLike {
  const map = new Map<string, string>(Object.entries(initial ?? {}));
  return {
    getItem: (key) => map.get(key) ?? null,
    setItem: (key, value) => {
      map.set(key, value);
    },
  };
}

function makeSalaryEntry(id: number): LedgerEntry {
  return { id, kind: 'salary', createdAt: 0, agentId: 'a1', gross: 100, memberDelta: 90, treasuryDelta: 10 };
}

function makePurchaseEntry(id: number): LedgerEntry {
  return { id, kind: 'purchase', createdAt: 0, agentId: null, gross: 100, memberDelta: 0, treasuryDelta: -100 };
}

function makeOwned(itemId: string): OwnedItem {
  return { id: 'owned-' + itemId, itemId, owner: 'treasury', acquiredAt: 0, ledgerId: 1 };
}

test('T1: settings defaults and normalization handle corrupt, out-of-range, and throwing storage', () => {
  assert.deepEqual(readSoundSettings(memoryStorage()), DEFAULT_SOUND_SETTINGS);
  assert.deepEqual(readSoundSettings(memoryStorage()), { on: false, volume: 50 });
  assert.deepEqual(readSoundSettings(memoryStorage({ [SOUND_SETTINGS_KEY]: '{bad json' })), { on: false, volume: 50 });
  assert.deepEqual(readSoundSettings(memoryStorage({ [SOUND_SETTINGS_KEY]: JSON.stringify({ on: 'yes', volume: 50 }) })), { on: false, volume: 50 });
  assert.deepEqual(readSoundSettings(memoryStorage({ [SOUND_SETTINGS_KEY]: JSON.stringify({ on: true, volume: 999 }) })), { on: true, volume: 100 });
  assert.deepEqual(readSoundSettings(memoryStorage({ [SOUND_SETTINGS_KEY]: JSON.stringify({ on: true, volume: -3 }) })), { on: true, volume: 0 });
  assert.deepEqual(readSoundSettings(memoryStorage({ [SOUND_SETTINGS_KEY]: JSON.stringify({ on: true, volume: 47 }) })), { on: true, volume: 50 });

  const throwingStorage: StorageLike = {
    getItem() {
      throw new Error('denied');
    },
    setItem() {
      throw new Error('denied');
    },
  };
  assert.deepEqual(readSoundSettings(throwingStorage), { on: false, volume: 50 });
});

test('T2: settings round-trip and throwing write is swallowed', () => {
  const storage = memoryStorage();
  writeSoundSettings(storage, { on: true, volume: 70 });
  assert.deepEqual(readSoundSettings(storage), { on: true, volume: 70 });

  const throwingStorage: StorageLike = {
    getItem: () => null,
    setItem() {
      throw new Error('quota');
    },
  };
  assert.doesNotThrow(() => writeSoundSettings(throwingStorage, { on: true, volume: 80 }));
});

test('T3: when off, playing cues and typing for 1 minute creates 0 AudioContexts', () => {
  const h = makeHarness();
  h.engine.setConditions({ viewVisible: true, pageVisible: true, focused: true, typing: 5 });
  assert.equal(h.engine.play('salary'), false);
  assert.equal(h.engine.play('purchase'), false);
  assert.equal(h.engine.play('milestone'), false);
  h.advance(60_000);
  assert.equal(h.createCalls, 0);
});

test('T4: when on but viewVisible, pageVisible, or focused is false, play returns false and creates no context or nodes', () => {
  const cases: Array<Partial<{ viewVisible: boolean; pageVisible: boolean; focused: boolean }>> = [
    { viewVisible: false, pageVisible: true, focused: true },
    { viewVisible: true, pageVisible: false, focused: true },
    { viewVisible: true, pageVisible: true, focused: false },
  ];
  for (const cond of cases) {
    const h = makeHarness();
    h.engine.setSettings({ on: true, volume: 50 });
    h.engine.setConditions(cond);
    assert.equal(h.engine.play('salary'), false);
    assert.equal(h.createCalls, 0);
    assert.equal(h.contexts.length, 0);
  }
});

test('T5: salary, purchase, and milestone reuse one AudioContext and schedule exact oscillator specs', () => {
  const h = makeHarness();
  h.engine.setSettings({ on: true, volume: 50 });
  h.engine.setConditions({ viewVisible: true, pageVisible: true, focused: true });

  assert.equal(h.engine.play('salary'), true);
  assert.equal(h.createCalls, 1);
  const ctx = h.contexts[0];
  assert.equal(ctx.oscillators.length, 3);
  assert.equal(ctx.sources.length, 0);
  assert.deepEqual(
    ctx.oscillators.map((o) => [o.type, o.frequency.calls[0]?.value, o.startedAt]),
    [
      ['sine', 1046.5, 0],
      ['sine', 1567.98, 0.07],
      ['triangle', 3135.96, 0.07],
    ],
  );

  const beforePurchase = ctx.oscillators.length;
  assert.equal(h.engine.play('purchase'), true);
  assert.equal(h.createCalls, 1);
  const purchaseOscs = ctx.oscillators.slice(beforePurchase);
  assert.equal(purchaseOscs.length, 2);
  assert.deepEqual(
    purchaseOscs.map((o) => [o.type, o.frequency.calls[0]?.value, o.startedAt]),
    [
      ['sine', 260, 0],
      ['sine', 1318.51, 0.06],
    ],
  );
  assert.deepEqual(purchaseOscs[0].frequency.calls[1], {
    op: 'exponentialRampToValueAtTime',
    value: 720,
    time: 0.07,
  });

  const beforeMilestone = ctx.oscillators.length;
  assert.equal(h.engine.play('milestone'), true);
  assert.equal(h.createCalls, 1);
  const milestoneOscs = ctx.oscillators.slice(beforeMilestone);
  assert.equal(milestoneOscs.length, 4);
  assert.deepEqual(
    milestoneOscs.map((o) => [o.type, o.frequency.calls[0]?.value, o.startedAt]),
    [
      ['triangle', 523.25, 0],
      ['triangle', 659.25, 0.12],
      ['triangle', 783.99, 0.24],
      ['triangle', 1046.5, 0.36],
    ],
  );
  assert.equal(ctx.sources.length, 0);
});

test('T6: per-cue minimum gap blocks repeats under minGapMs without blocking other cues', () => {
  const h = makeHarness();
  h.engine.setSettings({ on: true, volume: 50 });
  h.engine.setConditions({ viewVisible: true, pageVisible: true, focused: true });

  assert.equal(h.engine.play('salary'), true);
  h.advance(599);
  assert.equal(h.engine.play('salary'), false);
  assert.equal(h.engine.play('purchase'), true);
  h.advance(1);
  assert.equal(h.engine.play('salary'), true);
});

test('T7: at most 3 concurrent non-typing cues play at once; a 4th plays after the first ends', () => {
  const h = makeHarness();
  h.engine.setSettings({ on: true, volume: 50 });
  h.engine.setConditions({ viewVisible: true, pageVisible: true, focused: true });

  assert.equal(h.engine.play('purchase'), true); // ends at 144 ms
  assert.equal(h.engine.play('door'), true); // ends at 124 ms
  assert.equal(h.engine.play('greet'), true); // ends at 276 ms
  assert.equal(h.engine.play('salary'), false);

  h.advance(Math.ceil(cueLength(CUES.door) * 1000));
  assert.equal(h.engine.play('salary'), true);
});

test('T8: suspended context causes play to resume and drop without nodes, while preview awaits resume and plays', async () => {
  const h = makeHarness({ initialState: 'suspended', autoResume: false });
  h.engine.setSettings({ on: true, volume: 50 });
  h.engine.setConditions({ viewVisible: true, pageVisible: true, focused: true });

  assert.equal(h.engine.play('salary'), false);
  const ctx = h.contexts[0];
  assert.equal(ctx.resumeCalls, 1);
  assert.equal(ctx.oscillators.length, 0);
  assert.equal(ctx.sources.length, 0);

  const previewPromise = h.engine.preview('purchase');
  assert.equal(ctx.oscillators.length, 0);
  assert.ok(ctx.resolveResume);
  ctx.resolveResume();
  assert.equal(await previewPromise, true);
  assert.equal(ctx.oscillators.length, 2);
});

test('T9: hiding suspends context and stops typing timer; showing resumes without creating a new context', () => {
  const h = makeHarness();
  h.engine.setSettings({ on: true, volume: 50 });
  h.engine.setConditions({ viewVisible: true, pageVisible: true, focused: true, typing: 2 });

  h.advance(2000);
  assert.equal(h.createCalls, 1);
  const ctx = h.contexts[0];
  const sourcesBeforeHide = ctx.sources.length;
  assert.ok(sourcesBeforeHide > 0);

  h.engine.setConditions({ pageVisible: false });
  assert.equal(ctx.suspendCalls, 1);
  assert.equal(h.activeTimers, 0);

  h.advance(10_000);
  assert.equal(ctx.sources.length, sourcesBeforeHide);

  h.engine.setConditions({ pageVisible: true });
  assert.equal(ctx.resumeCalls, 1);
  assert.equal(h.createCalls, 1);
});

test('T10: toggling off closes context; toggling back on creates a new context on next play', () => {
  const h = makeHarness();
  h.engine.setSettings({ on: true, volume: 50 });
  h.engine.setConditions({ viewVisible: true, pageVisible: true, focused: true });

  assert.equal(h.engine.play('salary'), true);
  assert.equal(h.createCalls, 1);
  const firstCtx = h.contexts[0];

  h.engine.setSettings({ on: false, volume: 50 });
  assert.equal(firstCtx.closeCalls, 1);

  h.engine.setSettings({ on: true, volume: 50 });
  assert.equal(h.createCalls, 1);
  h.advance(1000);
  assert.equal(h.engine.play('salary'), true);
  assert.equal(h.createCalls, 2);
});

test('T11: typing cadence follows active worker count and stops under reducedMotion while salary still plays', () => {
  const h0 = makeHarness();
  h0.engine.setSettings({ on: true, volume: 50 });
  h0.engine.setConditions({ viewVisible: true, pageVisible: true, focused: true, typing: 0 });
  h0.advance(10_000);
  assert.equal(h0.createCalls, 0);

  const h1 = makeHarness({ seed: 42 });
  h1.engine.setSettings({ on: true, volume: 50 });
  h1.engine.setConditions({ viewVisible: true, pageVisible: true, focused: true, typing: 1 });
  h1.advance(60_000);
  const times1 = h1.contexts[0].sources.map((s) => Math.round((s.startedAt ?? 0) * 1000));
  assert.ok(times1.length > 20, `expected > 20 clicks for n=1, got ${times1.length}`);
  for (let i = 1; i < times1.length; i += 1) {
    const gap = times1[i] - times1[i - 1];
    const inClickRange = gap >= 160 && gap <= 560;
    const inPauseRange = gap >= 800 && gap <= 2400;
    assert.ok(inClickRange || inPauseRange, `unexpected n=1 gap ${gap} ms`);
  }

  const h4 = makeHarness({ seed: 99 });
  h4.engine.setSettings({ on: true, volume: 50 });
  h4.engine.setConditions({ viewVisible: true, pageVisible: true, focused: true, typing: 4 });
  h4.advance(60_000);
  const times4 = h4.contexts[0].sources.map((s) => Math.round((s.startedAt ?? 0) * 1000));
  assert.ok(times4.length > 40, `expected > 40 clicks for n=4, got ${times4.length}`);
  for (let i = 1; i < times4.length; i += 1) {
    const gap = times4[i] - times4[i - 1];
    const inClickRange = gap >= 80 && gap <= 300;
    const inPauseRange = gap >= 800 && gap <= 2400;
    assert.ok(inClickRange || inPauseRange, `unexpected n=4 gap ${gap} ms`);
  }

  const hr = makeHarness();
  hr.engine.setSettings({ on: true, volume: 50 });
  hr.engine.setConditions({ viewVisible: true, pageVisible: true, focused: true, typing: 4, reducedMotion: true });
  hr.advance(10_000);
  assert.equal(hr.createCalls, 0);
  assert.equal(hr.engine.play('salary'), true);
  assert.equal(hr.contexts[0].sources.length, 0);
  assert.equal(hr.contexts[0].oscillators.length, 3);
});

test('T12: cue parameter table obeys soft, short, non-harsh invariants', () => {
  const allowedWaves = new Set(['sine', 'triangle', 'noise']);
  for (const name of Object.keys(CUES) as CueName[]) {
    const spec = CUES[name];
    assert.ok(spec.minGapMs > 0, `${name}: minGapMs must be > 0`);
    assert.ok(cueLength(spec) <= 0.9, `${name}: length ${cueLength(spec)} > 0.9`);
    for (const note of spec.notes) {
      assert.ok(allowedWaves.has(note.wave), `${name}: disallowed wave ${note.wave}`);
      assert.ok(note.attack >= 0.002, `${name}: attack ${note.attack} < 0.002`);
      const peaks = Array.isArray(note.peak) ? note.peak : [note.peak];
      for (const p of peaks) {
        assert.ok(p > 0 && p <= 0.22, `${name}: peak ${p} out of (0, 0.22]`);
      }
      const freqs: number[] = [];
      if (note.hz !== undefined) freqs.push(note.hz);
      if (note.hzTo !== undefined) freqs.push(note.hzTo);
      if (note.bandHz !== undefined) {
        freqs.push(...(Array.isArray(note.bandHz) ? note.bandHz : [note.bandHz]));
      }
      for (const f of freqs) {
        assert.ok(f >= 120 && f <= 4500, `${name}: frequency ${f} out of [120, 4500]`);
      }
    }
  }
});

test('T13: cueForAnnouncement maps ledger announcements with milestone > salary > purchase priority', () => {
  const catalogCategory = (id: string) => (id.startsWith('room.') ? 'room' : 'furniture');
  const unknownCategory = () => null;

  const salaryOnly: LedgerAnnouncement = { entries: [makeSalaryEntry(1)], acquired: [], source: 'event' };
  const purchaseOnly: LedgerAnnouncement = { entries: [makePurchaseEntry(2)], acquired: [makeOwned('furniture.plant')], source: 'purchase' };
  const expansion: LedgerAnnouncement = { entries: [makePurchaseEntry(3)], acquired: [makeOwned('room.expansion-1')], source: 'purchase' };
  const both: LedgerAnnouncement = { entries: [makePurchaseEntry(4), makeSalaryEntry(5)], acquired: [makeOwned('furniture.plant')], source: 'event' };
  const empty: LedgerAnnouncement = { entries: [], acquired: [], source: 'event' };

  assert.equal(cueForAnnouncement(salaryOnly, catalogCategory), 'salary');
  assert.equal(cueForAnnouncement(purchaseOnly, catalogCategory), 'purchase');
  assert.equal(cueForAnnouncement(expansion, catalogCategory), 'milestone');
  assert.equal(cueForAnnouncement(both, catalogCategory), 'salary');
  assert.equal(cueForAnnouncement(expansion, unknownCategory), 'purchase');
  assert.equal(cueForAnnouncement(empty, catalogCategory), null);
});

test('T14: when createContext returns null, play and preview return false without throwing', async () => {
  const h = makeHarness({ nullContext: true });
  h.engine.setSettings({ on: true, volume: 50 });
  h.engine.setConditions({ viewVisible: true, pageVisible: true, focused: true });

  assert.equal(h.engine.play('salary'), false);
  assert.equal(await h.engine.preview('purchase'), false);
});

test('T15: master volume maps 50 to 0.25 and updates to 0.5 via setTargetAtTime without creating a new context', () => {
  const h = makeHarness();
  h.engine.setSettings({ on: true, volume: 50 });
  h.engine.setConditions({ viewVisible: true, pageVisible: true, focused: true });

  assert.equal(h.engine.play('salary'), true);
  assert.equal(h.createCalls, 1);
  const masterGain = h.contexts[0].gains[0];
  assert.equal(masterGain.gain.calls[0]?.op, 'setValueAtTime');
  assert.equal(masterGain.gain.calls[0]?.value, 0.25);

  h.engine.setSettings({ on: true, volume: 100 });
  assert.equal(h.createCalls, 1);
  const targetCall = masterGain.gain.calls.find((c) => c.op === 'setTargetAtTime');
  assert.ok(targetCall);
  assert.equal(targetCall.value, 0.5);
});
