import assert from 'node:assert/strict';
import test from 'node:test';
import { TONE_PRESETS, type TonePreset } from '@agent-office/shared/world';
import {
  BANNED,
  CATCHPHRASE_MAX,
  MILESTONE_MAX,
  NAME_MAX,
  TEMPLATES,
  TITLE_MAX,
  cleanFactText,
  voiceLine,
  type VoiceFact,
  type VoiceKind,
} from '../../src/office3d/logic/voice.ts';

const GRAPHEME = new Intl.Segmenter('zh', { granularity: 'grapheme' });
const graphemeCount = (text: string) => [...GRAPHEME.segment(text)].length;

const EXPECTED: Readonly<Record<VoiceKind, Readonly<Record<TonePreset, string>>>> = {
  start: {
    default: '开始做{title}',
    warm: '我来做{title}啦～',
    concise: '做{title}',
    humorous: '{title}，我接住啦',
    formal: '已开始处理{title}',
    calm: '先把{title}做起来',
    energetic: '{title}交给我！冲！',
  },
  review: {
    default: '{title}做完了，在验收',
    warm: '{title}做好啦，在验收呢～',
    concise: '{title}，验收中',
    humorous: '{title}交卷啦，等阅卷',
    formal: '{title}已完成，进入验收',
    calm: '{title}做完了，正在验收',
    energetic: '{title}做完啦！验收走起！',
  },
  rework: {
    default: '再改一版{title}',
    warm: '{title}我再改改～',
    concise: '返工{title}',
    humorous: '{title}回炉再烤一烤',
    formal: '{title}进入返工',
    calm: '{title}再打磨一下',
    energetic: '{title}再来一版！',
  },
  failed: {
    default: '{title}出错了，等你看看',
    warm: '{title}出了点状况，麻烦你看一眼～',
    concise: '{title}出错，请查看',
    humorous: '{title}摔了一跤，等你扶一下',
    formal: '{title}执行出错，请您查看',
    calm: '{title}出错了，等你来看',
    energetic: '{title}出错啦！等你来看看！',
  },
  done: {
    default: '{title}做完了',
    warm: '{title}做好啦～',
    concise: '{title}，做完',
    humorous: '{title}收工，给自己鼓个掌',
    formal: '{title}已完成',
    calm: '{title}做完了，歇口气',
    energetic: '{title}做完啦！耶！',
  },
  approval: {
    default: '方案等你确认',
    warm: '方案写好啦，等你点头～',
    concise: '方案待确认',
    humorous: '方案写好了，就等你盖章',
    formal: '方案已提交，请您确认',
    calm: '方案在这儿，等你确认',
    energetic: '方案出炉啦！等你拍板！',
  },
  receipt: {
    default: '{title}等你处理',
    warm: '{title}在等你处理哦～',
    concise: '{title}待处理',
    humorous: '{title}在门口排队等你',
    formal: '{title}需要您处理',
    calm: '{title}等你来处理',
    energetic: '{title}等你出手！',
  },
  waitNamed: {
    default: '等{name}做完',
    warm: '等{name}忙完，我再接着来～',
    concise: '等{name}',
    humorous: '在{name}后面排队，乖乖等',
    formal: '等待{name}完成',
    calm: '先等{name}做完',
    energetic: '等{name}做完，我接着上！',
  },
  waitQueue: {
    default: '排队中',
    warm: '我先排个队～',
    concise: '排队',
    humorous: '乖乖排队中',
    formal: '任务排队中',
    calm: '排着队，不着急',
    energetic: '排队中，随时准备上！',
  },
  waitTeam: {
    default: '等大家做完',
    warm: '等大家做完，我再来验收～',
    concise: '等大家',
    humorous: '等大家交卷，我来阅卷',
    formal: '等待团队完成后验收',
    calm: '等大家做完再验收',
    energetic: '大家加油！我在这儿等着验收！',
  },
  milestone: {
    default: '{milestone}！',
    warm: '{milestone}，谢谢大家～',
    concise: '{milestone}',
    humorous: '{milestone}！撒花撒花',
    formal: '达成里程碑：{milestone}',
    calm: '{milestone}，继续稳稳地做',
    energetic: '{milestone}！耶！',
  },
  arrive: {
    default: '来了',
    warm: '我来啦～',
    concise: '到',
    humorous: '闪亮登场',
    formal: '到岗',
    calm: '我到了',
    energetic: '我来啦！',
  },
  lunch: {
    default: '午休中',
    warm: '午休一下～',
    concise: '午休',
    humorous: '午饭时间，充个电',
    formal: '午休时间',
    calm: '歇一会儿',
    energetic: '午休充电中！',
  },
  salary: {
    default: '领到工资了',
    warm: '发工资啦，谢谢你～',
    concise: '工资到账',
    humorous: '工资到手，奶茶安排',
    formal: '工资已到账，谢谢',
    calm: '工资收到了',
    energetic: '发工资啦！开心！',
  },
};

test('voice: every occasion has a line in each of the seven tones', () => {
  const kinds = Object.keys(TEMPLATES) as VoiceKind[];
  assert.equal(kinds.length, 14);
  assert.ok(kinds.includes('salary'));
  let total = 0;
  for (const kind of kinds) {
    const tones = Object.keys(TEMPLATES[kind]);
    assert.deepEqual(tones, [...TONE_PRESETS], `tones for ${kind}`);
    for (const tone of TONE_PRESETS) {
      assert.equal(typeof TEMPLATES[kind][tone], 'string', `${kind}.${tone}`);
      assert.ok(TEMPLATES[kind][tone].length > 0, `${kind}.${tone} non-empty`);
      total += 1;
    }
  }
  assert.equal(total, 98);
});

test('voice: the lines are exactly the ones in the brief', () => {
  assert.deepEqual(TEMPLATES, EXPECTED);
});

test('voice: no banned word, no digit, no percent sign in any line', () => {
  for (const must of ['进度', '%', '快', '马上', '预计', '差不多', '应该']) {
    assert.ok((BANNED as readonly string[]).includes(must), `BANNED includes ${must}`);
  }
  for (const [kind, row] of Object.entries(TEMPLATES)) {
    for (const [tone, raw] of Object.entries(row)) {
      const plain = raw.replace(/\{(title|name|milestone)\}/g, '');
      for (const word of BANNED) {
        assert.ok(!plain.includes(word), `${kind}.${tone} contains banned word "${word}": ${raw}`);
      }
      assert.ok(!/[0-9０-９]/.test(plain), `${kind}.${tone} contains a digit: ${raw}`);
    }
  }
});

test('voice: every line carries its fact or is a plain state', () => {
  const withTitle: readonly VoiceKind[] = ['start', 'review', 'rework', 'failed', 'receipt'];
  const plainKinds: readonly VoiceKind[] = ['approval', 'waitQueue', 'waitTeam', 'arrive', 'lunch', 'salary'];
  for (const kind of withTitle) {
    for (const tone of TONE_PRESETS) {
      const line = TEMPLATES[kind][tone];
      assert.equal(line.match(/\{title\}/g)?.length ?? 0, 1, `${kind}.${tone} has one {title}`);
      assert.ok(!/\{(?!title\})/.test(line), `${kind}.${tone} has no other placeholder`);
    }
  }
  for (const tone of TONE_PRESETS) {
    const named = TEMPLATES.waitNamed[tone];
    assert.equal(named.match(/\{name\}/g)?.length ?? 0, 1, `waitNamed.${tone} has one {name}`);
    const ms = TEMPLATES.milestone[tone];
    assert.equal(ms.match(/\{milestone\}/g)?.length ?? 0, 1, `milestone.${tone} has one {milestone}`);
  }
  for (const kind of plainKinds) {
    for (const tone of TONE_PRESETS) {
      assert.ok(!TEMPLATES[kind][tone].includes('{'), `${kind}.${tone} has no placeholder`);
    }
  }
});

test('voice: the fact is filled in, with spaces where Chinese meets Latin', () => {
  assert.equal(voiceLine({ kind: 'start', title: 'Fix login' }, { tone: 'default', catchphrase: '' }), '开始做「Fix login」');
  assert.equal(voiceLine({ kind: 'waitNamed', name: 'Codex CLI' }, { tone: 'default', catchphrase: '' }), '等 Codex CLI 做完');
  assert.equal(voiceLine({ kind: 'waitNamed', name: '小林' }, { tone: 'default', catchphrase: '' }), '等小林做完');
  assert.equal(voiceLine({ kind: 'milestone', milestone: '第 100 单' }, { tone: 'default', catchphrase: '' }), '第 100 单！');
  assert.equal(voiceLine({ kind: 'approval' }, { tone: 'formal', catchphrase: '' }), '方案已提交，请您确认');
});

test('voice: long and odd titles are cleaned and cut, never broken inside a character', () => {
  assert.equal(cleanFactText('a\nb\tc\u0007d\u202Ee\u3000f', 20), 'a b cde f');
  const thirty = '一二三四五六七八九十'.repeat(3);
  assert.equal(cleanFactText(thirty, TITLE_MAX), '一二三四五六七八九十一二…');
  const family = '👨‍👩‍👧';
  const cut = cleanFactText(family.repeat(13), TITLE_MAX);
  assert.equal(cut, `${family.repeat(12)}…`);
  assert.equal(cleanFactText('<b>x</b>', TITLE_MAX), '<b>x</b>');
  assert.equal(voiceLine({ kind: 'start', title: '<b>x</b>' }, { tone: 'default', catchphrase: '' }), '开始做「<b>x</b>」');
  for (const bad of ['   ', '', null, 42]) {
    assert.equal(cleanFactText(bad, TITLE_MAX), null);
    assert.equal(voiceLine({ kind: 'start', title: bad as unknown as string }, { tone: 'default', catchphrase: '' }), null);
  }
});

test('voice: unknown tone falls back to default; payday says the catchphrase, or a line in the tone', () => {
  assert.equal(voiceLine({ kind: 'start', title: '表单' }, { tone: 'shouty', catchphrase: '' }), '开始做「表单」');
  for (const tone of TONE_PRESETS) {
    assert.equal(voiceLine({ kind: 'salary' }, { tone, catchphrase: '稳住，我们能赢' }), '稳住，我们能赢');
  }
  assert.equal(voiceLine({ kind: 'salary' }, { tone: 'humorous', catchphrase: '' }), '工资到手，奶茶安排');
  assert.equal(voiceLine({ kind: 'salary' }, { tone: 'humorous', catchphrase: '   ' }), '工资到手，奶茶安排');
  assert.equal(voiceLine({ kind: 'salary' }, { tone: 'unknown-tone', catchphrase: '' }), '领到工资了');
  const twentyOne = '一二三四五六七八九十一二三四五六七八九十一';
  assert.equal(voiceLine({ kind: 'salary' }, { tone: 'default', catchphrase: twentyOne }), `${twentyOne.slice(0, CATCHPHRASE_MAX)}…`);
});

test('voice: no line is longer than 40 characters', () => {
  const maxTitle = '测'.repeat(TITLE_MAX + 5);
  const maxName = '名'.repeat(NAME_MAX + 5);
  const maxMilestone = '碑'.repeat(MILESTONE_MAX + 5);
  const maxCatchphrase = '口'.repeat(CATCHPHRASE_MAX + 5);
  const facts: readonly VoiceFact[] = [
    { kind: 'start', title: maxTitle },
    { kind: 'review', title: maxTitle },
    { kind: 'rework', title: maxTitle },
    { kind: 'failed', title: maxTitle },
    { kind: 'approval' },
    { kind: 'receipt', title: maxTitle },
    { kind: 'waitNamed', name: maxName },
    { kind: 'waitQueue' },
    { kind: 'waitTeam' },
    { kind: 'milestone', milestone: maxMilestone },
    { kind: 'arrive' },
    { kind: 'lunch' },
    { kind: 'salary' },
  ];
  for (const fact of facts) {
    for (const tone of TONE_PRESETS) {
      const line = voiceLine(fact, { tone, catchphrase: '' });
      assert.ok(line !== null, `${fact.kind}.${tone}`);
      assert.ok(graphemeCount(line) <= 40, `${fact.kind}.${tone} length ${graphemeCount(line)}: ${line}`);
    }
  }
  const custom = voiceLine({ kind: 'salary' }, { tone: 'default', catchphrase: maxCatchphrase });
  assert.ok(custom !== null && graphemeCount(custom) <= 40);
});
