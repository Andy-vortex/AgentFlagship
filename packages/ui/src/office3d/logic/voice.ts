// Speech bubble lines for the 3D office: fixed templates in each member's tone, filled only with real facts
// (task title, colleague name, milestone name, user catchphrase). Pure; runs under node --test.
import { TONE_PRESETS, type TonePreset } from '@agent-office/shared/world';
import { joinWithName } from '../../components/uiNames.ts';

export type VoiceKind =
  | 'start' | 'review' | 'rework' | 'failed' | 'done' // need {title}
  | 'approval' | 'receipt'                          // waiting for the user; receipt needs {title}
  | 'waitNamed' | 'waitQueue' | 'waitTeam'          // waiting for a colleague; waitNamed needs {name}
  | 'salary' | 'milestone' | 'arrive' | 'lunch';    // milestone needs {milestone}

export type VoiceFact =
  | { kind: 'start' | 'review' | 'rework' | 'failed' | 'done' | 'receipt'; title: string }
  | { kind: 'waitNamed'; name: string }
  | { kind: 'milestone'; milestone: string }
  | { kind: 'approval' | 'waitQueue' | 'waitTeam' | 'salary' | 'arrive' | 'lunch' };

export interface Voice {
  tone: string;
  catchphrase: string;
}

export const TITLE_MAX = 12;
export const NAME_MAX = 10;
export const MILESTONE_MAX = 14;
export const CATCHPHRASE_MAX = 20;

export const BANNED = [
  '进度', '%', '％', '百分', '完成度', '快', '马上', '即将', '稍等', '预计', '估计', '大概', '差不多', '应该',
  '分钟', '小时', '秒', '今天之内', '加班', '熬夜', '保证', '一定', '肯定', '搞定', '成功', '顺利', '没问题', '放心',
] as const;

export const TEMPLATES: Readonly<Record<VoiceKind, Readonly<Record<TonePreset, string>>>> = {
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

const TONE_SET: ReadonlySet<string> = new Set(TONE_PRESETS);
const GRAPHEME = new Intl.Segmenter('zh', { granularity: 'grapheme' });

/**
 * Cleans user/fact text for a speech bubble: collapses whitespace to single spaces first, then strips
 * control/format characters (keeping U+200D so ZWJ emoji families stay intact), trims, and cuts by
 * grapheme clusters with an ellipsis. Never HTML-escapes (React renders text nodes safely).
 */
export function cleanFactText(text: unknown, max: number): string | null {
  if (typeof text !== 'string') return null;
  const cleaned = text
    .replace(/\s+/gu, ' ')
    .replace(/[\p{Cc}\p{Cf}\u2028\u2029]/gu, ch => (ch === '\u200D' ? ch : ''))
    .replace(/ {2,}/g, ' ')
    .trim();
  if (!cleaned) return null;
  const clusters = [...GRAPHEME.segment(cleaned)].map(s => s.segment);
  if (clusters.length <= max) return cleaned;
  return `${clusters.slice(0, max).join('')}…`;
}

function fill(template: string, token: string, value: string): string {
  const idx = template.indexOf(token);
  if (idx === -1) return template;
  return joinWithName([template.slice(0, idx), value, template.slice(idx + token.length)]);
}

/** Formats one speech bubble line from a real fact and a member's voice, or null if required text is empty. */
export function voiceLine(fact: VoiceFact, voice: Voice): string | null {
  const tone: TonePreset = TONE_SET.has(voice.tone) ? (voice.tone as TonePreset) : 'default';
  if (fact.kind === 'salary') {
    const phrase = cleanFactText(voice.catchphrase, CATCHPHRASE_MAX);
    return phrase ?? TEMPLATES.salary[tone];
  }
  const template = TEMPLATES[fact.kind][tone];
  switch (fact.kind) {
    case 'start':
    case 'review':
    case 'rework':
    case 'failed':
    case 'done':
    case 'receipt': {
      const title = cleanFactText(fact.title, TITLE_MAX);
      return title === null ? null : fill(template, '{title}', `「${title}」`);
    }
    case 'waitNamed': {
      const name = cleanFactText(fact.name, NAME_MAX);
      return name === null ? null : fill(template, '{name}', name);
    }
    case 'milestone': {
      const milestone = cleanFactText(fact.milestone, MILESTONE_MAX);
      return milestone === null ? null : fill(template, '{milestone}', milestone);
    }
    default:
      return template;
  }
}
