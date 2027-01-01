import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import {
  BUBBLE_MS,
  EMPTY_BUBBLES,
  LUNCH,
  MAX_BUBBLES,
  MAX_CHIPS,
  MOOD,
  SPEAK_GAP_MS,
  expireBubbles,
  factsBetween,
  lunchFacts,
  moodOfKind,
  offerBubbles,
  persistentMoods,
  sleepingLabel,
  salaryFacts,
  sayOverride,
  withDrinking,
  type BubbleOffer,
  type MoodKey,
} from '../../src/office3d/logic/bubbles.ts';
import { drinkingNow, setDrinking, subscribeDrinking } from '../../src/office3d/logic/drinking.ts';
import { STATUS_ICON, type Activity, type OfficeMember, type Phase } from '../../src/office3d/logic/members.ts';
import { chipPlace, layoutBubbles, type BubbleBox, type Rect, type TagPlacement } from '../../src/office3d/logic/tags.ts';
import { voiceLine } from '../../src/office3d/logic/voice.ts';

function member(id: string, activity: Activity, extra: Partial<OfficeMember> = {}): OfficeMember {
  return {
    id,
    mentionName: id,
    toolName: id.toUpperCase(),
    isSupervisor: false,
    activity,
    line: null,
    doing: '',
    detail: null,
    ...extra,
  };
}

function makeTag(id: string, left: number, top: number, width = 140, height = 36, visible = true): TagPlacement {
  return {
    id,
    left,
    top,
    width,
    height,
    lift: 0,
    shift: 0,
    visible,
    size: 'full',
    compact: false,
    layer: 0,
    leader: null,
  };
}

function rectsOverlap(a: Rect, b: Rect, gap = 0): boolean {
  return a.left < b.right + gap && b.left < a.right + gap && a.top < b.bottom + gap && b.top < a.bottom + gap;
}

test('facts: nothing on the first look, nothing around a dropped connection', () => {
  const working = [member('a', 'working', { taskTitle: '登录页' })];
  const resting = [member('a', 'resting')];
  const offline = [member('a', 'offline')];
  assert.deepEqual(factsBetween(null, working), []);
  assert.deepEqual(factsBetween(offline, working), []);
  assert.deepEqual(factsBetween(resting, offline), []);
  assert.deepEqual(factsBetween([member('a', 'resting'), member('b', 'offline')], [member('a', 'working', { taskTitle: '登录页' }), member('b', 'resting')]), []);
});

test('facts: each change of state gives its own fact', () => {
  const approvalAction = { type: 'approval' as const, sessionId: 's', messageId: 'm', key: 'k', label: '待审批', detail: 'd' };
  const receiptAction = { type: 'receipt' as const, sessionId: 's', runId: 'r', key: 'k', label: '待合入', detail: 'd' };
  const threadAction = { type: 'thread' as const, sessionId: 's', threadId: 't', key: 'k', label: '执行异常', detail: 'd' };

  assert.deepEqual(
    factsBetween([member('a', 'resting')], [member('a', 'working', { taskTitle: '登录页' })]),
    [{ memberId: 'a', fact: { kind: 'start', title: '登录页' } }],
  );
  assert.deepEqual(
    factsBetween([member('a', 'working', { taskTitle: '登录页' })], [member('a', 'working', { phase: 'reviewing', taskTitle: '登录页' })]),
    [{ memberId: 'a', fact: { kind: 'review', title: '登录页' } }],
  );
  assert.deepEqual(
    factsBetween([member('a', 'working', { taskTitle: '登录页' })], [member('a', 'working', { phase: 'reworking', taskTitle: '登录页' })]),
    [{ memberId: 'a', fact: { kind: 'rework', title: '登录页' } }],
  );
  assert.deepEqual(
    factsBetween([member('a', 'working', { taskTitle: '登录页' })], [member('a', 'waitingUser', { phase: 'failed', taskTitle: '登录页', action: threadAction })]),
    [{ memberId: 'a', fact: { kind: 'failed', title: '登录页' } }],
  );
  assert.deepEqual(
    factsBetween([member('a', 'working')], [member('a', 'waitingUser', { action: approvalAction })]),
    [{ memberId: 'a', fact: { kind: 'approval' } }],
  );
  // A due sentence that was not begun is no plan, and nobody says so.
  assert.deepEqual(factsBetween([member('a', 'working')], [member('a', 'waitingUser', { action: { ...approvalAction, held: true as const } })]), []);
  assert.deepEqual(
    factsBetween([member('a', 'working')], [member('a', 'waitingUser', { action: receiptAction, taskTitle: '支付接口' })]),
    [{ memberId: 'a', fact: { kind: 'receipt', title: '支付接口' } }],
  );
  assert.deepEqual(
    factsBetween([member('a', 'resting')], [member('a', 'waitingColleague', { waitingFor: 'Codex CLI', taskTitle: '后续' })]),
    [{ memberId: 'a', fact: { kind: 'waitNamed', name: 'Codex CLI' } }],
  );
  assert.deepEqual(
    factsBetween([member('lead', 'resting', { isSupervisor: true })], [member('lead', 'waitingColleague', { isSupervisor: true })]),
    [{ memberId: 'lead', fact: { kind: 'waitTeam' } }],
  );
  assert.deepEqual(
    factsBetween([member('a', 'resting')], [member('a', 'waitingColleague', { taskTitle: '排队任务' })]),
    [{ memberId: 'a', fact: { kind: 'waitQueue' } }],
  );
  assert.deepEqual(
    factsBetween([member('a', 'resting')], [member('a', 'resting'), member('b', 'resting')]),
    [{ memberId: 'b', fact: { kind: 'arrive' } }],
  );
  assert.deepEqual(
    factsBetween([member('a', 'working', { taskTitle: '登录页' })], [member('a', 'working', { taskTitle: '登录页' })]),
    [],
  );
  // reworking -> working (no phase): previous activity was already working, so no new `start` fact.
  assert.deepEqual(
    factsBetween(
      [member('a', 'working', { phase: 'reworking', taskTitle: '登录页' })],
      [member('a', 'working', { taskTitle: '登录页' })],
    ),
    [],
  );
});

test('facts: no title, no line', () => {
  const receiptAction = { type: 'receipt' as const, sessionId: 's', runId: 'r', key: 'k', label: '待合入', detail: 'd' };
  const threadAction = { type: 'thread' as const, sessionId: 's', threadId: 't', key: 'k', label: '执行异常', detail: 'd' };
  for (const blank of [undefined, '', '   ']) {
    assert.deepEqual(factsBetween([member('a', 'resting')], [member('a', 'working', { taskTitle: blank })]), []);
    assert.deepEqual(factsBetween([member('a', 'working')], [member('a', 'working', { phase: 'reviewing', taskTitle: blank })]), []);
    assert.deepEqual(factsBetween([member('a', 'working')], [member('a', 'working', { phase: 'reworking', taskTitle: blank })]), []);
    assert.deepEqual(factsBetween([member('a', 'working')], [member('a', 'waitingUser', { phase: 'failed', taskTitle: blank, action: threadAction })]), []);
    assert.deepEqual(factsBetween([member('a', 'working')], [member('a', 'waitingUser', { action: receiptAction, taskTitle: blank })]), []);
  }
  assert.deepEqual(
    factsBetween([member('lead', 'resting', { isSupervisor: true })], [member('lead', 'working', { isSupervisor: true, planning: true, taskTitle: '方案' })]),
    [],
  );
});

test('schedule: one line per member per 20 seconds', () => {
  const present = new Set(['a']);
  const offer = (text: string): BubbleOffer => ({ memberId: 'a', kind: 'start', text, mood: null });
  let s = offerBubbles(EMPTY_BUBBLES, [offer('第一句')], 0, present);
  assert.equal(s.active.length, 1);
  assert.equal(s.active[0].text, '第一句');

  s = offerBubbles(s, [offer('五秒后')], 5_000, present);
  assert.equal(s.active.length, 0, 'first expired at 4000; 5000 is still inside 20 s gap');

  s = offerBubbles(s, [offer('临界前')], SPEAK_GAP_MS - 1, present);
  assert.equal(s.active.length, 0);

  s = offerBubbles(s, [offer('二十秒')], SPEAK_GAP_MS, present);
  assert.equal(s.active.length, 1);
  assert.equal(s.active[0].text, '二十秒');
});

test('schedule: at most four at once, the most urgent first, ties by id', () => {
  const present = new Set(['z', 'a', 'b', 'y', 'c', 'd', 'e']);
  const offers: BubbleOffer[] = [
    { memberId: 'z', kind: 'failed', text: '出错', mood: null },
    { memberId: 'a', kind: 'start', text: '开始', mood: null },
    { memberId: 'b', kind: 'arrive', text: '来了', mood: 'hello' },
    { memberId: 'y', kind: 'approval', text: '审批', mood: null },
    { memberId: 'c', kind: 'review', text: '验收', mood: null },
    { memberId: 'd', kind: 'lunch', text: '午休', mood: 'lunch' },
  ];
  let s = offerBubbles(EMPTY_BUBBLES, offers, 0, present);
  assert.equal(s.active.length, MAX_BUBBLES);
  assert.deepEqual(s.active.map(b => [b.memberId, b.kind]), [
    ['z', 'failed'],
    ['y', 'approval'],
    ['c', 'review'],
    ['a', 'start'],
  ]);

  // Still full at t=1000: new offer is dropped and not queued.
  s = offerBubbles(s, [{ memberId: 'e', kind: 'failed', text: '新出错', mood: null }], 1_000, present);
  assert.equal(s.active.length, 4);
  assert.ok(!s.active.some(b => b.memberId === 'e'));

  // After all 4 expire at t=4000, e can speak.
  s = offerBubbles(s, [{ memberId: 'e', kind: 'start', text: '现在说', mood: null }], BUBBLE_MS, present);
  assert.deepEqual(s.active.map(b => b.memberId), ['e']);
});

test('schedule: a line goes after 4 seconds; people who left lose theirs', () => {
  const present = new Set(['a', 'b']);
  let s = offerBubbles(EMPTY_BUBBLES, [
    { memberId: 'a', kind: 'arrive', text: '来了', mood: 'hello' },
    { memberId: 'b', kind: 'arrive', text: '常驻', mood: 'hello', hold: true },
  ], 0, present);

  const at3999 = expireBubbles(s, BUBBLE_MS - 1, present);
  assert.equal(at3999, s, 'unchanged returns the same object');
  assert.equal(at3999.active.length, 2);

  s = expireBubbles(s, BUBBLE_MS, present);
  assert.deepEqual(s.active.map(b => b.memberId), ['b']);

  const at100k = expireBubbles(s, 100_000, present);
  assert.equal(at100k, s);
  assert.deepEqual(at100k.active.map(b => b.memberId), ['b']);

  const afterLeave = expireBubbles(at100k, 100_000, new Set(['a']));
  assert.equal(afterLeave.active.length, 0);
});

test('moods: one icon per mood; status moods reuse the status icons and draw no chip', () => {
  const expected: Record<MoodKey, { icon: string; chip: boolean; label: string }> = {
    planning: { icon: 'Lightbulb', chip: true, label: '在想方案' },
    reviewing: { icon: 'Search', chip: false, label: '验收' },
    reworking: { icon: 'Repeat', chip: false, label: '返工' },
    failed: { icon: 'TriangleAlert', chip: false, label: '出错' },
    tea: { icon: 'Coffee', chip: true, label: '喝水' },
    lunch: { icon: 'Moon', chip: true, label: '午休' },
    asleep: { icon: 'Moon', chip: true, label: '睡着了' },
    celebrate: { icon: 'PartyPopper', chip: true, label: '庆祝' },
    hello: { icon: 'Hand', chip: true, label: '打招呼' },
    handoff: { icon: 'FolderOpen', chip: true, label: '交接' },
    done: { icon: 'ThumbsUp', chip: false, label: '做完了' },
    offline: { icon: 'Ellipsis', chip: true, label: '离线' },
  };
  assert.deepEqual(MOOD, expected);

  // Nothing is said in the room when the supervisor starts to check: it has no bubble, so no mood.
  const statusMatch: Array<[Exclude<Phase, 'accepting'>, string, string]> = [
    ['reviewing', 'search', 'Search'],
    ['reworking', 'repeat', 'Repeat'],
    ['failed', 'alert', 'TriangleAlert'],
  ];
  for (const [phase, statusIcon, moodIcon] of statusMatch) {
    assert.equal(STATUS_ICON[phase], statusIcon);
    assert.equal(MOOD[phase].icon, moodIcon);
    assert.equal(MOOD[phase].chip, false);
  }

  assert.equal(moodOfKind('salary'), 'celebrate');
  assert.equal(moodOfKind('milestone'), 'celebrate');
  assert.equal(moodOfKind('arrive'), 'hello');
  assert.equal(moodOfKind('lunch'), 'lunch');
  for (const k of ['start', 'review', 'rework', 'failed', 'approval', 'receipt', 'waitNamed', 'waitQueue', 'waitTeam'] as const) {
    assert.equal(moodOfKind(k), null, k);
  }

  const members: OfficeMember[] = [
    member('r1', 'resting'),
    member('r2', 'resting'),
    member('r3', 'resting'),
    member('r4', 'resting'),
    member('r5', 'resting'),
    member('r6', 'resting'),
    member('r7', 'resting'),
    member('lead', 'working', { isSupervisor: true, planning: true }),
    member('rev', 'working', { phase: 'reviewing' }),
  ];
  // Outside lunch: only planning.
  assert.deepEqual(persistentMoods(members, 600, [], new Set(), new Set()), [{ memberId: 'lead', mood: 'planning' }]);
  // Inside lunch: planning first, then those asleep by id, capped at MAX_CHIPS, skipping anyone with an active bubble.
  const active = [{ key: 'r1#1', memberId: 'r1', kind: 'lunch' as const, text: '午休中', mood: 'lunch' as const, until: 4000 }];
  const asleep = new Set(members.map(m => m.id));
  const chips = persistentMoods(members, LUNCH.from, active, new Set(), asleep);
  assert.equal(chips.length, MAX_CHIPS);
  assert.deepEqual(chips, [
    { memberId: 'lead', mood: 'planning' },
    { memberId: 'r2', mood: 'lunch' },
    { memberId: 'r3', mood: 'lunch' },
    { memberId: 'r4', mood: 'lunch' },
    { memberId: 'r5', mood: 'lunch' },
    { memberId: 'r6', mood: 'lunch' },
  ]);
});

test('Zz: only over somebody who is asleep in the picture, at lunch as well as at night; it says which', () => {
  const members = [member('a', 'resting'), member('b', 'resting'), member('w', 'working', { taskTitle: '做活' })];
  const none: ReadonlySet<string> = new Set();
  assert.deepEqual(persistentMoods(members, LUNCH.from, [], none, none), [], 'resting at noon, wide awake');
  assert.deepEqual(persistentMoods(members, LUNCH.from, [], none, new Set(['b', 'w'])), [{ memberId: 'b', mood: 'lunch' }]);
  assert.deepEqual(persistentMoods(members, 23 * 60, [], none, new Set(['a'])), [{ memberId: 'a', mood: 'asleep' }]);
  assert.deepEqual(['lunch', 'asleep', 'planning'].map(m => sleepingLabel(m as MoodKey)), ['午休中', '睡着了', null]);
});

test('a sip: a cup over whoever drinks and rests, after every chip that lasts, one for each and never more than there is room for', () => {
  const none: ReadonlySet<string> = new Set();
  const members = [member('b', 'resting'), member('a', 'resting'), member('w', 'working', { taskTitle: '做活' }), member('lead', 'working', { isSupervisor: true, planning: true })];
  const all = new Set(members.map(m => m.id));
  const lamp = { memberId: 'lead', mood: 'planning' as const };
  assert.deepEqual(withDrinking([lamp], members, [], none, all), [lamp, { memberId: 'a', mood: 'tea' }, { memberId: 'b', mood: 'tea' }], 'not over somebody at work, nor beside a lamp');
  assert.deepEqual(withDrinking([lamp], members, [], none, none), [lamp], 'nobody drinks');
  const waits = [member('u', 'waitingUser'), member('f', 'waitingUser', { phase: 'failed' }), member('q', 'waitingColleague'), member('p', 'paused')];
  assert.deepEqual(withDrinking([], waits, [], none, new Set(waits.map(m => m.id))), [], 'only over who rests: a cup would hide who waits for the user');
  const says = { key: 'a#1', memberId: 'a', kind: 'salary' as const, text: '发工资啦', mood: 'celebrate' as const, until: 4000 };
  assert.deepEqual(withDrinking([], members, [says], new Set(['b']), all), [], 'a says something, b carries a folder');
  const offline = [member('a', 'offline'), member('b', 'resting')];
  assert.deepEqual(withDrinking(persistentMoods(offline, 600, [], none, none), offline, [], none, all), [{ memberId: 'a', mood: 'offline' }]);
  // Nobody who sleeps loses the Zz for a sip of somebody else.
  const many = Array.from({ length: MAX_CHIPS }, (_, i) => member(`z${i}`, 'resting'));
  const zz = persistentMoods([...many, members[1]], 23 * 60, [], none, new Set(many.map(m => m.id)));
  assert.equal(zz.length, MAX_CHIPS);
  assert.deepEqual(withDrinking(zz, [...many, members[1]], [], none, all), zz);
  assert.deepEqual(withDrinking(zz.slice(1), [...many, ...members], [], none, all).slice(-1), [{ memberId: 'a', mood: 'tea' }], 'one place left');
});

test('who drinks: told once for each change, and the same set until then', () => {
  let told = 0;
  const off = subscribeDrinking(() => { told += 1; });
  setDrinking('a', false);
  assert.equal(told, 0);
  setDrinking('a', true);
  const now = drinkingNow();
  setDrinking('a', true);
  assert.deepEqual([told, [...now], drinkingNow() === now], [1, ['a'], true]);
  setDrinking('a', false);
  assert.deepEqual([told, drinkingNow().size, now.size], [2, 0, 1]);
  off();
  setDrinking('a', true);
  setDrinking('a', false);
  assert.equal(told, 2);
});

test('lunch: once per member per lunch window, never on opening the view', () => {
  const members = [member('a', 'resting'), member('b', 'working', { taskTitle: '做活' })];
  const said = new Set<string>();
  assert.deepEqual(lunchFacts(members, LUNCH.from - 1, said), []);
  assert.deepEqual(lunchFacts(members, LUNCH.from, said), [{ memberId: 'a', fact: { kind: 'lunch' } }]);
  assert.deepEqual(lunchFacts(members, LUNCH.from + 10, said), []);
  assert.deepEqual(lunchFacts(members, LUNCH.to, said), []);
  assert.equal(said.size, 0, 'cleared outside window');
  assert.deepEqual(lunchFacts(members, LUNCH.from, said), [{ memberId: 'a', fact: { kind: 'lunch' } }]);

  // Pre-filled on mount: does not speak when opening the view.
  const mounted = new Set(members.map(m => m.id));
  assert.deepEqual(lunchFacts(members, LUNCH.from + 30, mounted), []);
});

test('payday: only members in the room; catchphrase first, else the tone line', () => {
  const present = new Set(['a']);
  const facts = salaryFacts(['a', 'b'], present);
  assert.deepEqual(facts, [{ memberId: 'a', fact: { kind: 'salary' } }]);

  const noPhrase = offerBubbles(EMPTY_BUBBLES, facts.map(f => ({
    memberId: f.memberId,
    kind: f.fact.kind,
    text: voiceLine(f.fact, { tone: 'warm', catchphrase: '' }),
    mood: moodOfKind(f.fact.kind),
  })), 0, present);
  assert.equal(noPhrase.active[0].text, '发工资啦，谢谢你～');
  assert.equal(noPhrase.active[0].mood, 'celebrate');

  const withPhrase = offerBubbles(EMPTY_BUBBLES, facts.map(f => ({
    memberId: f.memberId,
    kind: f.fact.kind,
    text: voiceLine(f.fact, { tone: 'warm', catchphrase: '今天加鸡腿' }),
    mood: moodOfKind(f.fact.kind),
  })), 0, present);
  assert.equal(withPhrase.active[0].text, '今天加鸡腿');
  assert.equal(withPhrase.active[0].mood, 'celebrate');
});

test('say switch: read once, at most 8, only known kinds, lines still from the templates', () => {
  assert.equal(sayOverride(undefined), null);
  assert.equal(sayOverride({ __AO_OFFICE3D_SAY__: 'nope' }), null);
  assert.equal(sayOverride({ __AO_OFFICE3D_SAY__: { facts: 'nope' } }), null);

  const ten = Array.from({ length: 10 }, (_, i) => ({ id: `m${i}`, kind: 'arrive', tone: 'warm' }));
  const parsed = sayOverride({ __AO_OFFICE3D_SAY__: { hold: 'yes', facts: ten } });
  assert.ok(parsed !== null);
  assert.equal(parsed.hold, false, 'hold only accepts literal true');
  assert.equal(parsed.offers.length, 8);

  const mixed = sayOverride({
    __AO_OFFICE3D_SAY__: {
      hold: true,
      facts: [
        { id: 'a', kind: 'shout', title: 'hi' },
        { id: 'b', kind: 'start' },
        { id: 'c', kind: 'start', title: '登录校验', tone: 'energetic' },
      ],
    },
  });
  assert.ok(mixed !== null);
  assert.equal(mixed.hold, true);
  assert.equal(mixed.offers.length, 1);
  assert.equal(mixed.offers[0].memberId, 'c');
  assert.equal(
    voiceLine(mixed.offers[0].fact, { tone: mixed.offers[0].tone, catchphrase: '' }),
    '「登录校验」交给我！冲！',
  );
});

test('chipPlace: on the corner of its own tag, or beside it when another tag is there; whoever is near stays whole', () => {
  const view = { width: 1200, height: 720 };
  const size = { width: 39, height: 22 };
  const rect = (t: { left: number; top: number; width: number; height: number }): Rect => ({ left: t.left, top: t.top, right: t.left + t.width, bottom: t.top + t.height });
  const covers = (at: { left: number; top: number }, r: Rect) => at.left < r.right && r.left < at.left + size.width && at.top < r.bottom && r.top < at.top + size.height;
  // Where the chip stood before it could move at all.
  const corner = (t: TagPlacement) => ({
    left: Math.max(8, Math.min(view.width - 8 - size.width, Math.round(t.left + t.width - size.width + 6))),
    top: Math.max(8, Math.min(view.height - 8 - size.height, Math.round(t.top - size.height + 6))),
    moved: false,
  });
  // Tags in a pile, as over the sofa at noon: each right above the next one, 3px apart.
  const pile = [makeTag('codex', 420, 300, 96), makeTag('aider', 418, 339, 76), makeTag('claude', 306, 361, 110), makeTag('auggie', 276, 406, 100)];
  const taken: Rect[] = [];
  for (const own of pile) {
    const others = pile.filter(t => t !== own).map(rect);
    const at = chipPlace(own, size, others, taken, view);
    for (const r of [...others, ...taken]) assert.ok(!covers(at, r), `${own.id}: ${JSON.stringify(at)} on ${JSON.stringify(r)}`);
    const text = { left: own.left + 3, top: own.top + 3, right: own.left + own.width - 3, bottom: own.top + own.height - 3 };
    assert.ok(!at.moved || !covers(at, text), `${own.id}: on its own words`);
    assert.ok(at.left + size.width >= own.left - 2 && at.left <= own.left + own.width + 2 && at.top + size.height >= own.top - 2 && at.top <= own.top + own.height + 2, `${own.id}: right at its tag`);
    taken.push({ left: at.left, top: at.top, right: at.left + size.width, bottom: at.top + size.height });
  }
  assert.equal(chipPlace(pile[1], size, [rect(pile[0])], [], view).moved, true, 'the corner was taken');

  // No other tag there: exactly the old corner, in the middle and at every edge, whatever control or chip is near, and with a tag right beside it.
  const all: Rect = { left: 0, top: 0, right: view.width, bottom: view.height };
  for (const own of [...pile, makeTag('edge', 1094, 8, 98), makeTag('left', 8, 300, 30), makeTag('half', 659.6, 343, 101.6)]) {
    const beside = rect(makeTag('beside', corner(own).left + size.width, own.top, 100));
    assert.deepEqual(chipPlace(own, size, [], [], view), corner(own), own.id);
    assert.deepEqual(chipPlace(own, size, [beside], [all], view), corner(own), `${own.id}: a control and a chip move nobody`);
  }
  // The tag of the neighbour begins 3px before the chip ends (codex and cursor in verify-office3d-bubbles.py).
  const codex = makeTag('codex', 300, 343, 97);
  const cursor = rect(makeTag('cursor', 400, 324, 99));
  assert.ok(covers(corner(codex), cursor));
  const aside = chipPlace(codex, size, [cursor], [], view);
  assert.ok(aside.moved && !covers(aside, cursor), JSON.stringify(aside));
  // On the upper left corner it touches the edge of its own tag, not the name that begins there.
  const blocked = [cursor, rect(makeTag('left', 200, 343, 90))];
  const left = chipPlace(codex, size, blocked, [], view);
  assert.ok(left.moved && left.left === 294 && left.top + size.height <= 343 + 3, JSON.stringify(left));
  // Of the free places the one where no control or chip is; with no free place it stays on its corner.
  const next = chipPlace(codex, size, [cursor], [{ left: aside.left, top: aside.top, right: aside.left + 10, bottom: aside.top + 10 }], view);
  assert.ok(next.moved && !covers(next, cursor) && (next.left !== aside.left || next.top !== aside.top), JSON.stringify(next));
  assert.deepEqual(chipPlace(codex, size, [all], [], view), corner(codex));
});

test('layoutBubbles: never on a tag, a coin band, the toolbar or another bubble; inside the view; dropped when there is no room', () => {
  const tags: TagPlacement[] = [
    makeTag('m1', 120, 220),
    makeTag('m2', 320, 220),
    makeTag('m3', 520, 220),
    makeTag('m4', 720, 220),
    makeTag('m5', 920, 220),
    makeTag('hidden', 120, 420, 140, 36, false),
  ];
  const toolbar: Rect = { left: 0, top: 0, right: 1200, bottom: 52 };
  const coinBands = new Map<string, number>([['m2', 32]]);
  const boxes: BubbleBox[] = [
    { id: 'b1', memberId: 'm1', width: 160, height: 28 },
    { id: 'b2', memberId: 'm2', width: 160, height: 28 },
    { id: 'b3', memberId: 'm3', width: 160, height: 28 },
    { id: 'b4', memberId: 'm4', width: 160, height: 28 },
    { id: 'bh', memberId: 'hidden', width: 160, height: 28 },
  ];

  const opts = { viewWidth: 1200, viewHeight: 720, obstacles: [toolbar], coinBands, gap: 2, margin: 8 };
  const first = layoutBubbles(boxes, tags, opts);
  const second = layoutBubbles(boxes, tags, opts);
  assert.deepEqual([...first.entries()], [...second.entries()], 'deterministic');
  assert.equal(first.has('bh'), false, 'hidden tag gets no bubble');
  assert.equal(first.size, 4);

  const obstacles: Rect[] = [
    toolbar,
    ...tags.filter(t => t.visible).map(t => ({ left: t.left, top: t.top, right: t.left + t.width, bottom: t.top + t.height })),
    { left: 320, top: 220 - 32, right: 320 + 140, bottom: 220 }, // m2 coin band
  ];

  const placedRects: Rect[] = [];
  for (const b of boxes) {
    const pos = first.get(b.id);
    if (!pos) continue;
    const r: Rect = { left: pos.left, top: pos.top, right: pos.left + b.width, bottom: pos.top + b.height };
    assert.ok(r.left >= 8 && r.top >= 8 && r.right <= 1200 - 8 && r.bottom <= 720 - 8, `${b.id} inside view`);
    for (const o of obstacles) {
      assert.equal(rectsOverlap(r, o, 2), false, `${b.id} clear of obstacle`);
    }
    for (const other of placedRects) {
      assert.equal(rectsOverlap(r, other, 2), false, `${b.id} clear of other bubble`);
    }
    placedRects.push(r);
  }

  // Tight canvas 300x200 with crowded tags: at least one bubble is dropped rather than overlapping.
  const tightTags = [
    makeTag('m1', 12, 80, 130, 36),
    makeTag('m2', 152, 80, 130, 36),
    makeTag('m3', 12, 130, 130, 36),
    makeTag('m4', 152, 130, 130, 36),
  ];
  const tightToolbar: Rect = { left: 0, top: 0, right: 300, bottom: 52 };
  const tight = layoutBubbles(boxes.slice(0, 4), tightTags, {
    viewWidth: 300,
    viewHeight: 200,
    obstacles: [tightToolbar],
    gap: 2,
    margin: 8,
  });
  assert.ok(tight.size < 4, `expected drop in 300x200, got ${tight.size}`);
});

test('a11y: bubbles are decoration — hidden from screen readers, no live region, no HTML injection', () => {
  const read = (p: string) => readFileSync(new URL(p, import.meta.url), 'utf8');
  const bubblesSrc = read('../../src/office3d/ui/Bubbles.tsx');
  const tagLayerSrc = read('../../src/office3d/ui/TagLayer.tsx');
  const listsSrc = read('../../src/office3d/ui/Lists.tsx');

  for (const forbidden of ['aria-live', 'role=', 'aria-label', 'dangerouslySetInnerHTML', 'innerHTML', 'insertAdjacentHTML']) {
    assert.ok(!bubblesSrc.includes(forbidden), `Bubbles.tsx must not contain ${forbidden}`);
  }
  assert.ok(bubblesSrc.includes('aria-hidden="true"'), 'MoodIcon sets aria-hidden="true"');
  assert.ok(tagLayerSrc.includes('className="o3d-tags" aria-hidden="true"'), 'TagLayer stays aria-hidden');
  assert.equal(listsSrc.match(/aria-live="polite"/g)?.length ?? 0, 1, 'Lists.tsx keeps exactly one aria-live="polite"');
});

test('layoutBubbles: a bubble stays right above its own tag or is not shown', () => {
  const toolbar: Rect = { left: 0, top: 0, right: 1200, bottom: 52 };
  const tags: TagPlacement[] = [
    makeTag('blocked', 200, 62, 140, 36),
    makeTag('open', 500, 260, 140, 36),
    makeTag('low', 800, 260, 140, 36),
    makeTag('mid', 850, 240, 40, 14),
  ];
  const boxes: BubbleBox[] = [
    { id: 'b-blocked', memberId: 'blocked', width: 180, height: 28 },
    { id: 'b-open', memberId: 'open', width: 180, height: 28 },
    { id: 'b-low', memberId: 'low', width: 180, height: 28 },
  ];
  const res = layoutBubbles(boxes, tags, {
    viewWidth: 1200,
    viewHeight: 720,
    obstacles: [toolbar],
    gap: 2,
    margin: 8,
  });

  assert.equal(res.has('b-blocked'), false, 'blocked by toolbar: must be omitted, not drifted away');

  const openPos = res.get('b-open');
  assert.ok(openPos, 'open tag gets a bubble');
  assert.equal(openPos.tier, 1);
  const openAnchorX = 500 + 140 / 2;
  const openAnchorY = 260 - 2;
  const openBottom = openPos.top + 28;
  assert.ok(openBottom <= openAnchorY + 2, 'bubble sits above anchor');
  assert.ok(openAnchorY - openBottom <= 24, 'vertical distance <= 24');
  assert.ok(openAnchorX >= openPos.left + 12 && openAnchorX <= openPos.left + 180 - 12, 'anchor x inside tail inset');

  // `mid` sits in the vertical corridor between `low` and a lifted position; tier 1 must reject the corridor jump.
  const lowPos = res.get('b-low');
  assert.ok(lowPos, 'low tag falls back to tier 2');
  assert.equal(lowPos.tier, 2, 'corridor blocked by mid tag cannot be tier 1');
});

test('layoutBubbles: falls back to tier 2 over another tag when tier 1 has no room', () => {
  const tagA = makeTag('a', 200, 200, 140, 36);
  const tagB = makeTag('b', 200, 158, 140, 36);
  const res = layoutBubbles(
    [{ id: 'ba', memberId: 'a', width: 180, height: 28 }],
    [tagA, tagB],
    { viewWidth: 1200, viewHeight: 720, gap: 2, margin: 8 },
  );
  const pos = res.get('ba');
  assert.ok(pos, 'tier 2 places bubble directly above A even though B sits right above A');
  assert.equal(pos.tier, 2);
  const anchorX = tagA.left + tagA.width / 2;
  const anchorY = tagA.top - 2;
  const rect: Rect = { left: pos.left, top: pos.top, right: pos.left + 180, bottom: pos.top + 28 };
  assert.ok(rect.bottom <= anchorY + 2);
  assert.ok(anchorY - rect.bottom <= 24);
  assert.ok(anchorX >= rect.left + 12 && anchorX <= rect.right - 12);
  assert.equal(
    rectsOverlap(rect, { left: tagA.left, top: tagA.top, right: tagA.left + tagA.width, bottom: tagA.top + tagA.height }, 2),
    false,
    'never overlaps own tag',
  );
  assert.equal(
    rectsOverlap(rect, { left: tagB.left, top: tagB.top, right: tagB.left + tagB.width, bottom: tagB.top + tagB.height }, 0),
    true,
    'tier 2 covers other tag rather than drifting elsewhere',
  );
});

test('layoutBubbles: when two bubbles would overlap, the earlier one stays and the later one is dropped', () => {
  const tags: TagPlacement[] = [
    makeTag('a', 200, 200, 140, 36),
    makeTag('b', 220, 200, 140, 36),
  ];
  const res = layoutBubbles(
    [
      { id: 'b1', memberId: 'a', width: 200, height: 28 },
      { id: 'b2', memberId: 'b', width: 200, height: 28 },
    ],
    tags,
    { viewWidth: 1200, viewHeight: 720, gap: 2, margin: 8 },
  );
  assert.equal(res.has('b1'), true, 'earlier bubble stays');
  assert.equal(res.has('b2'), false, 'later overlapping bubble is dropped');
});

