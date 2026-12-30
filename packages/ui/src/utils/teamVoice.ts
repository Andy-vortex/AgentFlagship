import type {
  AgentInfo,
  ChatMessage,
  PlanPayload,
  ThreadNode,
} from '@agent-office/shared';
import { BEFORE, UI_TERMS, joinWithName } from '../components/uiNames.ts';
import { plainGitStart, tellsNextStep } from './gitStartText.ts';
import type { OfficeMember } from '../office3d/logic/members.ts';
import { foremost, isLiveThread, memberNow, threadNow, type MemberTone, type Why } from './memberState.ts';
import { partlyAmong, stateNamed, stateOf, type ShownStatus } from './shownStatus.ts';

/**
 * 主界面的「人话」投影：只从真实状态推导一句话，不编造。状态不足以支撑时，宁可少说。
 * 成员用「我」说话，对用户用「你」。纯函数，便于测试。
 */

export type { MemberTone };

export interface MemberPresence {
  /** 用大白话说这位成员在团队里做什么，最多两个词，放得进名单的一行 */
  role: string;
  /** 完整的分工，用于悬停提示 */
  roleFull: string;
  /** 第一人称的一句当前状态，任务名完整 */
  sentence: string;
  /** 同一句话，任务名过长时缩短，名单里最多两行放得下 */
  brief: string;
  tone: MemberTone;
  /** 头像上那个标记的名字（读屏、悬停）；null：没有标记 */
  mark: string | null;
  /** 这句话对应的线程，可用于打开它的过程 */
  threadId?: string;
}

const ROLE_WORDS: Record<string, string> = {
  design: '理思路',
  implement: '写代码',
  verify: '验证',
  docs: '写文档',
};

/** 显示宽度：中文等全角字符算 2，其余算 1 */
function displayWidth(text: string): number {
  let width = 0;
  for (const ch of text) width += /[\u1100-\uffff]/.test(ch) ? 2 : 1;
  return width;
}

/** 按显示宽度截短，超出时以「…」结尾 */
export function clipText(text: string, maxWidth: number): string {
  if (displayWidth(text) <= maxWidth) return text;
  let out = '';
  let width = 0;
  for (const ch of text) {
    const w = displayWidth(ch);
    if (width + w > maxWidth - 2) break;
    out += ch;
    width += w;
  }
  return out.trimEnd() + '…';
}

/** 名单里的任务名最多占这么宽（约 10 个汉字），整句才放得进两行 */
const BRIEF_TITLE_WIDTH = 20;
const BRIEF_REASON_WIDTH = 30;

/** 最近一份有任务拆解的方案（待确认或已确认） */
export function latestPlan(messages: ChatMessage[]): PlanPayload | undefined {
  for (let i = messages.length - 1; i >= 0; i -= 1) {
    const plan = messages[i].planPayload;
    if (plan && plan.status !== 'CANCELLED' && plan.proposedTasks.length > 0) return plan;
  }
  return undefined;
}

/** 这位成员的分工词，按方案里出现的顺序 */
export function memberRoleWords(agent: AgentInfo, isLeader: boolean, plan?: PlanPayload): string[] {
  if (isLeader) return [UI_TERMS.leaderRole];
  const words: string[] = [];
  for (const task of plan?.proposedTasks ?? []) {
    if (task.agentId !== agent.id || !task.role) continue;
    const word = ROLE_WORDS[task.role];
    if (word && !words.includes(word)) words.push(word);
  }
  if (plan?.team?.reviewer === agent.id && !words.includes('验收')) words.push('验收');
  if (words.length > 0) return words;
  return [agent.kind === 'api' ? '在线模型' : '本机编程工具'];
}

/** 名单一行放得下的分工：最多两个词，多出来的用「等」带过，不在词中间截断 */
export function memberRole(agent: AgentInfo, isLeader: boolean, plan?: PlanPayload): string {
  const words = memberRoleWords(agent, isLeader, plan);
  return words.length > 2 ? words.slice(0, 2).join('、') + '等' : words.join('、');
}

function shortReason(text: string | undefined): string {
  const line = plainGitStart((text ?? '').replace(/\s+/g, ' ').trim());
  return line.length > 40 && !tellsNextStep(line) ? line.slice(0, 39) + '…' : line;
}

/** 流程图上的两个按钮：排着队、要用户决定的任务从那里继续或取消。 */
const DECIDE = '点「恢复」或「取消任务」';

function threadSentence(t: ThreadNode, queued: number, title: string, reasonWidth?: number): string {
  const more = queued > 0 ? `，后面还有 ${queued} 件` : '';
  const { kind, stuck, remedy } = stateOf(t);
  switch (kind) {
    case 'ASKING':
      return `「${title}」等你决定，到流程图里${DECIDE}`;
    case 'PAUSED':
      return `我被你暂停了，「${title}」${stuck}${more}`;
    case 'PARTLY':
    case 'MAYBE_PARTLY':
      return `「${title}」${stuck}，${remedy}${more}`;
    case 'RUNNING':
      return `我在做「${title}」${more}`;
    case 'DISPATCHING':
      return `轮到我了，正在准备「${title}」`;
    case 'REWORKING':
      return `我在重做「${title}」，这是第 ${t.attempt} 次`;
    case 'REVIEWING':
      return '我做完了，在等验收';
    case 'PENDING':
      return `排着队，还没开始「${title}」`;
    case 'ENDED':
      return `你中止了「${title}」，我停下了`;
    case 'FAILED': {
      const full = shortReason(t.receipt?.summary || t.reworkReason || t.latestLine);
      const reason = reasonWidth ? clipText(full, reasonWidth) : full;
      return reason ? `我这步没做成：${reason}` : '我这步没做成';
    }
    case 'UNFINISHED': {
      const files = t.receipt?.filesChanged;
      return `我因为账号的用量或付款问题停下了，可能没做完${files ? `，改了 ${files} 个文件` : ''}`;
    }
    case 'DONE': {
      const files = t.receipt?.filesChanged;
      if (files === undefined) return '我做完了';
      return files > 0 ? `我做完了，改了 ${files} 个文件` : '我做完了，没有改文件';
    }
  }
}

/**
 * 一位成员此刻的状态句。是什么状态由 memberNow（utils/memberState.ts）说，这里只把它说成人话。
 * latestThreads 只传当前会话最新一轮的线程，旧轮次的结果不再代表「现在」。
 * officeMember 是 deriveMembers（3D / 花名册）算过的同一位，带着同一个答案；那里没有的（没配置好、手上也没有任务的在线模型）自己问一次。
 */
export function memberPresence(params: {
  agent: AgentInfo;
  isLeader: boolean;
  latestThreads: ThreadNode[];
  plan?: PlanPayload;
  officeMember: Pick<OfficeMember, 'now'> | undefined;
}): MemberPresence {
  const { agent, isLeader, latestThreads, plan, officeMember } = params;
  const words = memberRoleWords(agent, isLeader, plan);
  const now = officeMember?.now ?? memberNow({ agent, isLeader, threads: latestThreads, planStatus: undefined, signals: null });
  const { why, thread, action, away } = now;
  const say = (sentence: string, brief: string = sentence, threadId?: string): MemberPresence =>
    ({ role: memberRole(agent, isLeader, plan), roleFull: words.join('、'), sentence, brief, tone: now.tone, mark: now.name, ...(threadId ? { threadId } : {}) });
  if (away) {
    const { title, state } = away;
    if (why === 'paused') return say(`我被你暂停了，手上的事${state!.stuck}`);
    if (why === 'partly') return say(`别的对话里的事${state!.stuck}，到那里${state!.remedy}`);
    return title ? say(`我在忙「${title}」`, `我在忙「${clipText(title, BRIEF_TITLE_WIDTH)}」`) : say('我在忙');
  }
  switch (why) {
    case 'absent':
      if (agent.installed) return say('暂时联系不上我');
      return say(agent.kind === 'api' ? '还没配置好，暂时叫不到我' : '还没装好，暂时叫不到我');
    case 'approval':
      return say('方案写好了，等你点头');
    case 'held':
      return say('有句定时的话等你开始');
    case 'heldAway':
      return say('别的对话里有句定时的话等你开始');
    case 'receipt': {
      const sentence = `「${thread!.title.replace(/\s+/g, ' ').trim() || '这一步'}」${action!.label}，需要你处理`;
      return say(sentence, clipText(sentence, BRIEF_REASON_WIDTH), thread!.id);
    }
    case 'unfinished':
      return say('可能没做完，账号的用量或付款有问题', '可能没做完，账号的用量或付款有问题', thread!.id);
    case 'planning':
      return say('我在想怎么拆这件事');
    case 'accepting':
      return say('活都交回来了，我在验收');
    case 'team':
      return say('活分下去了，我在等大家交差');
    case 'idle':
      return say('空着，可以叫我');
    default: {
      const t = thread!;
      const queued = t.status === 'PENDING' ? 0 : latestThreads.filter((x) => x.agentId === agent.id && x.id !== t.id && x.status === 'PENDING').length;
      return say(threadSentence(t, queued, t.title), threadSentence(t, queued, clipText(t.title, BRIEF_TITLE_WIDTH), BRIEF_REASON_WIDTH), t.id);
    }
  }
}

/** The button in the history that leads to what waits: plans, or cards when a due sentence, which is no plan, is among them. */
export function pendingCards(count: number, messages: readonly Pick<ChatMessage, 'planPayload'>[]): string {
  return messages.some((m) => m.planPayload?.status === 'PENDING' && m.planPayload.heldTurn) ? `${count} 张卡在等你处理` : `${count} 份方案在等你点头`;
}

/** 人类习惯的时间：刚刚 / 5 分钟前 / 下午 3:05 / 昨天 上午 9:12 / 3月2日 */
export function humanTime(ts: number, now: number = Date.now()): string {
  if (!Number.isFinite(ts)) return '';
  const diff = now - ts;
  if (diff < 60_000 && diff > -60_000) return '刚刚';
  if (diff > 0 && diff < 3_600_000) return `${Math.floor(diff / 60_000)} 分钟前`;
  const d = new Date(ts);
  const today = new Date(now);
  const sameDay = (a: Date, b: Date) =>
    a.getFullYear() === b.getFullYear() && a.getMonth() === b.getMonth() && a.getDate() === b.getDate();
  const h = d.getHours();
  const period = h < 6 ? '凌晨' : h < 12 ? '上午' : h < 18 ? '下午' : '晚上';
  const clock = `${period} ${h % 12 === 0 ? 12 : h % 12}:${String(d.getMinutes()).padStart(2, '0')}`;
  if (sameDay(d, today)) return clock;
  const yesterday = new Date(today);
  yesterday.setDate(today.getDate() - 1);
  if (sameDay(d, yesterday)) return `昨天 ${clock}`;
  if (d.getFullYear() === today.getFullYear()) return `${d.getMonth() + 1}月${d.getDate()}日`;
  return `${d.getFullYear()}年${d.getMonth() + 1}月${d.getDate()}日`;
}

/** 完整时间，用于悬停提示 */
export function fullTime(ts: number): string {
  const d = new Date(ts);
  const p = (n: number) => String(n).padStart(2, '0');
  return `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())} ${p(d.getHours())}:${p(d.getMinutes())}:${p(d.getSeconds())}`;
}

/**
 * 这一轮的一句话：先说最要紧的那件（次序和成员的标记同一个，见 utils/memberState.ts 的 foremost），再数别的。
 * tone 和 thread 就是这句话开头说的那件事，标记照它画。交了等验收的不算「在做」，排队的不说什么时候开始。
 * open：这一轮还没收，没人在做时也还说得出没做成的那件。
 * nameOf: the member's display name by agent id (world/hooks useMemberNames); without it the thread's own agentName.
 */
export function workLine(threads: ThreadNode[], plan?: PlanPayload, nameOf?: (agentId: string) => string, open = false): { who: string; progress: string; tone: MemberTone; mark: string | null; thread: ThreadNode } | null {
  // 回执说的是整轮，不是其中一件：输入框上方另有一句（runNow），这里只看任务自己。
  const first = foremost(threads, null);
  if (!first || !(threads.some(isLiveThread) || (open && first.why === 'failed'))) return null;
  const nameFor = (t: ThreadNode) => (nameOf ? nameOf(t.agentId) : t.agentName);
  const all = threads.map((t) => threadNow(t, null));
  const of = (why: Why) => all.filter((n) => n.why === why).map((n) => n.thread!);
  const lead = of(first.why);
  const [t] = lead;
  const one = lead.length === 1;
  const names = [...new Set(lead.map(nameFor))].join('、');
  const { list: pausedWord, stuck: pausedStuck } = stateNamed('PAUSED');
  const partly = partlyAmong(of('partly'));
  const doing: Partial<Record<ShownStatus, string>> = { DISPATCHING: '正要开始', REWORKING: '在重做' };
  const said: Partial<Record<Why, () => string>> = {
    ask: () => `${one ? `「${t.title}」` : `${lead.length} 件事`}没有开始，等你决定：点「流程图」，再${DECIDE}`,
    unfinished: () => `${names} 的${one ? `「${t.title}」` : ` ${lead.length} 件事`}可能没做完`,
    failed: () => `${names} 的${one ? `「${t.title}」` : ` ${lead.length} 件事`}没做成：点「看过程」看原因`,
    // It does not go on as a whole until the user does something. The button beside it opens that.
    partly: () => `${names} 的${one ? `「${t.title}」` : ` ${lead.length} 件事`}${partly!.stuck}：点「看过程」，再${partly!.remedy}`,
    working: () => (one ? `${names} ${doing[t.status] ?? '在做'}「${t.title}」` : `${names} 在同时做 ${lead.length} 件事`),
    paused: () => `${names} ${pausedWord}，${one ? `「${t.title}」` : `${lead.length} 件事`}${pausedStuck}`,
    reviewing: () => (one ? `${names} 交了「${t.title}」，在等验收` : `交了 ${lead.length} 件，在等验收`),
    queued: () => (one ? `「${t.title}」排着队，还没开始` : `${lead.length} 件事排着队，还没开始`),
  };
  let who = said[first.why]!();
  const rest: [Why, string][] = [['failed', '没做成'], ['partly', partly?.list ?? ''], ['working', '在做'], ['paused', pausedWord], ['reviewing', '在等验收']];
  for (const [why, word] of rest) if (why !== first.why && of(why).length > 0) who += `，另有 ${of(why).length} 件${word}`;
  const parts: string[] = [];
  const info = plan?.planningInfo;
  if (info && info.stageCount > 1) parts.push(`第 ${info.stage} 步，共 ${info.stageCount} 步`);
  parts.push(`${threads.length} 件事做完 ${of('done').length} 件`);
  return { who, progress: parts.join(' · '), tone: first.tone, mark: first.name, thread: first.thread! };
}

/** 线程在对话里的一行经过 */
export function threadEvent(t: ThreadNode): { text: string; state: string } {
  // 还在排队、刚要开始、没做成或被中止的，不一定真的接手过，只说这件事归谁
  const picked = t.status !== 'PENDING' && t.status !== 'DISPATCHING' && t.status !== 'FAILED';
  return { text: picked ? `${t.agentName} 接手了「${t.title}」` : `${t.agentName} 负责「${t.title}」`, state: stateOf(t).chat };
}

/** 输入框下方的一句提示（按词组分段，便于窄栏在词组间折行而不拆词） */
export function sendHintSegments(leaderName: string | undefined, requireApproval: boolean): readonly string[] {
  if (!leaderName) return [UI_TERMS.composerHintNoLeader];
  return requireApproval
    ? [
        UI_TERMS.composerHintApprovalLead,
        leaderName,
        UI_TERMS.composerHintApprovalAction,
        UI_TERMS.composerHintApprovalConfirm,
      ]
    : [UI_TERMS.composerHintDirectLead, leaderName, UI_TERMS.composerHintDirectAction];
}

/** 输入框下方的一句提示：说清楚发出去之后会发生什么 */
export function sendHint(leaderName: string | undefined, requireApproval: boolean): string {
  return joinWithName(sendHintSegments(leaderName, requireApproval));
}

/**
 * 方案卡片开头的一句话。方案里看不出是你点的头还是会话设成了不用确认，
 * 所以只有带着你的派工选择或团队模板时才说「你同意了」。
 */
export function planLead(plan: PlanPayload, hasDetails: boolean): string {
  const count = plan.proposedTasks.length;
  const info = plan.planningInfo;
  const stage = info && info.stageCount > 1 ? `（第 ${info.stage} 步，共 ${info.stageCount} 步）` : '';
  const skill = plan.skillName ? `，按技能「${plan.skillName}」来` : '';
  switch (plan.status) {
    case 'APPROVED': {
      const byYou = plan.team !== undefined || plan.dispatchDecisions !== undefined;
      return `我把这件事拆成 ${count} 件${skill}，${byYou ? '你同意了' : '方案定了'}。${stage}`;
    }
    case 'REVISION_REQUESTED':
      return '你对这份方案提了修改意见。';
    case 'CANCELLED':
      return '这份方案取消了。';
    default:
      if (count) return `我把这件事拆成 ${count} 件${skill}，你看行不行。${stage}`;
      return hasDetails || (plan.planningInfo && plan.planningDiagnostics?.length)
        ? '这次没能拆出可以动手的事，原因在下面。你可以让我重新想一次。'
        : '这次没能拆出可以动手的事。你可以让我重新想一次。';
  }
}

const SYSTEM_LINES: Record<string, string> = {
  '已紧急终止当前会话全部活跃执行线程。': '你让大家停下了，正在做的事都已中止。',
  '执行方案已取消。': '这份方案取消了。',
};

/** 内核的系统事件文案换成人话；不认识的原样显示 */
export function systemEventText(content: string): string {
  const known = SYSTEM_LINES[content.trim()];
  if (known) return known;
  if (content.startsWith('方案已取消：')) return '这份方案取消了：' + content.slice('方案已取消：'.length);
  return content;
}

/** 和本机内核断开时的状态句：写明是断开前的，名单上的头像也不再显示成在做或在等（不呼吸、不亮色）。 */
export function presenceBeforeDisconnect(p: MemberPresence): MemberPresence {
  if (p.tone === 'absent') return p;
  return { ...p, sentence: BEFORE + p.sentence, brief: BEFORE + p.brief, tone: 'idle', mark: null };
}

/**
 * 把一句话切成普通文字和「…」引起来的部分（连同紧跟的标点），引起来的部分在界面上整段换行，
 * 不会在任务名中间断开（例如「编写帮助文/档」）。
 */
export function quotedSegments(text: string): { text: string; quoted: boolean }[] {
  const out: { text: string; quoted: boolean }[] = [];
  const re = /「[^」]*」[，。、；：！？]?/g;
  let at = 0;
  for (const m of text.matchAll(re)) {
    if (m.index > at) out.push({ text: text.slice(at, m.index), quoted: false });
    out.push({ text: m[0], quoted: true });
    at = m.index + m[0].length;
  }
  if (at < text.length) out.push({ text: text.slice(at), quoted: false });
  return out;
}
