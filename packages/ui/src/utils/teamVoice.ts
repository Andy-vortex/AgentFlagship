import type {
  AgentInfo,
  ChatMessage,
  PlanPayload,
  PlanStatus,
  ThreadNode,
  ThreadStatus,
} from '@agent-office/shared';
import { UI_TERMS, joinWithName } from '../components/uiNames.ts';
import { plainGitStart, tellsNextStep } from './gitStartText.ts';
import type { OfficeMember } from '../office3d/logic/members.ts';
import { isAtWork, isPartlyPaused, isPaused, partlyAmong, stateNamed, stateOf, stateOfAgent } from './shownStatus.ts';

/**
 * 主界面的「人话」投影：只从真实状态推导一句话，不编造。状态不足以支撑时，宁可少说。
 * 成员用「我」说话，对用户用「你」。纯函数，便于测试。
 */

export type MemberTone = 'working' | 'paused' | 'partly' | 'waiting' | 'failed' | 'done' | 'idle' | 'absent';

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
  /** 这句话对应的线程，可用于打开它的过程 */
  threadId?: string;
}

const LIVE: ReadonlySet<ThreadStatus> = new Set(['PENDING', 'DISPATCHING', 'RUNNING', 'REVIEWING', 'REWORKING']);

export const isLiveThread = (t: ThreadNode) => LIVE.has(t.status);

/**
 * 带队的成员自己手上没有活、活都分给了别人且还没做完：在等大家交差。
 * 名单（memberPresence）和 3D 办公室（office3d/logic/members.ts）都用这一条，免得一边说在等、一边说歇着。
 */
export function leaderAwaitsTeam(leaderId: string, threads: readonly ThreadNode[]): boolean {
  return threads.some((t) => t.agentId !== leaderId && isLiveThread(t)) && !threads.some((t) => t.agentId === leaderId && isLiveThread(t));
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

function pickThread(own: ThreadNode[]): ThreadNode | undefined {
  const byRecent = [...own].sort((a, b) => b.updatedAt - a.updatedAt);
  return (
    // One that stands in part waits for the user: before what goes on by itself.
    byRecent.find(isPartlyPaused) ??
    byRecent.find(isAtWork) ??
    byRecent.find(isPaused) ??
    byRecent.find((t) => t.status === 'FAILED') ??
    byRecent.find((t) => t.status === 'PENDING') ??
    byRecent.find((t) => t.status === 'DONE')
  );
}

function shortReason(text: string | undefined): string {
  const line = plainGitStart((text ?? '').replace(/\s+/g, ' ').trim());
  return line.length > 40 && !tellsNextStep(line) ? line.slice(0, 39) + '…' : line;
}

function threadSentence(t: ThreadNode, queued: number, title: string, reasonWidth?: number): Pick<MemberPresence, 'sentence' | 'tone'> {
  const more = queued > 0 ? `，后面还有 ${queued} 件` : '';
  const { kind, stuck, remedy } = stateOf(t);
  switch (kind) {
    case 'PAUSED':
      return { sentence: `我被你暂停了，「${title}」${stuck}${more}`, tone: 'paused' };
    case 'PARTLY':
    case 'MAYBE_PARTLY':
      return { sentence: `「${title}」${stuck}，${remedy}${more}`, tone: 'partly' };
    case 'RUNNING':
      return { sentence: `我在做「${title}」${more}`, tone: 'working' };
    case 'DISPATCHING':
      return { sentence: `轮到我了，正在准备「${title}」`, tone: 'working' };
    case 'REWORKING':
      return { sentence: `我在重做「${title}」，这是第 ${t.attempt} 次`, tone: 'working' };
    case 'REVIEWING':
      return { sentence: '我做完了，在等验收', tone: 'waiting' };
    case 'PENDING':
      return { sentence: `排着队，还没开始「${title}」`, tone: 'waiting' };
    case 'ENDED':
      return { sentence: `你中止了「${title}」，我停下了`, tone: 'idle' };
    case 'FAILED': {
      const full = shortReason(t.receipt?.summary || t.reworkReason || t.latestLine);
      const reason = reasonWidth ? clipText(full, reasonWidth) : full;
      return { sentence: reason ? `我这步没做成：${reason}` : '我这步没做成', tone: 'failed' };
    }
    case 'DONE':
    default: {
      const files = t.receipt?.filesChanged;
      if (t.receipt?.unfinished) return { sentence: `我因为账号的用量或付款问题停下了，可能没做完${files ? `，改了 ${files} 个文件` : ''}`, tone: 'waiting' };
      if (files === undefined) return { sentence: '我做完了', tone: 'done' };
      return { sentence: files > 0 ? `我做完了，改了 ${files} 个文件` : '我做完了，没有改文件', tone: 'done' };
    }
  }
}

/**
 * 一位成员此刻的状态句。
 * latestThreads 只传当前会话最新一轮的线程，旧轮次的结果不再代表「现在」。
 * 传入 officeMember（由 office3d/logic/members.ts deriveMembers 算出）时，状态判断与 3D / 花名册统一。
 */
export function memberPresence(params: {
  agent: AgentInfo;
  isLeader: boolean;
  latestThreads: ThreadNode[];
  plan?: PlanPayload;
  officeMember?: Pick<OfficeMember, 'activity' | 'phase' | 'line' | 'doing' | 'threadId' | 'action'>;
}): MemberPresence {
  const { agent, isLeader, latestThreads, plan, officeMember } = params;
  const words = memberRoleWords(agent, isLeader, plan);
  const base = { role: memberRole(agent, isLeader, plan), roleFull: words.join('、') };
  const say = (tone: MemberTone, sentence: string, brief: string = sentence): MemberPresence => ({ ...base, tone, sentence, brief });
  if (!agent.installed) {
    return say('absent', agent.kind === 'api' ? '还没配置好，暂时叫不到我' : '还没装好，暂时叫不到我');
  }
  if (officeMember?.activity === 'waitingUser') {
    if (officeMember.action?.type === 'approval') return say('waiting', officeMember.action.held ? '有句定时的话等你开始' : '方案写好了，等你点头');
    if (officeMember.action?.type === 'receipt') {
      const sentence = officeMember.doing || `${officeMember.action.label}，需要你处理`;
      return {
        ...say('waiting', sentence, clipText(sentence, BRIEF_REASON_WIDTH)),
        threadId: officeMember.threadId,
      };
    }
  }
  if (isLeader) {
    if (agent.status === 'PLANNING' || (officeMember?.activity === 'working' && officeMember.line === '在想方案')) {
      return say('working', '我在想怎么拆这件事');
    }
    if (agent.status === 'AWAITING_PLAN_APPROVAL') return say('waiting', '方案写好了，等你点头');
    // This conversation has no such card, or the branch above had said so.
    if (agent.status === 'AWAITING_TURN_START') return say('waiting', '别的对话里有句定时的话等你开始');
    if (leaderAwaitsTeam(agent.id, latestThreads)) return say('working', '活分下去了，我在等大家交差');
  }
  const own = latestThreads.filter((t) => t.agentId === agent.id);
  const picked = (officeMember?.threadId ? own.find((t) => t.id === officeMember.threadId) : undefined) ?? pickThread(own);
  if (picked) {
    const queued = picked.status === 'PENDING' ? 0 : own.filter((t) => t.id !== picked.id && t.status === 'PENDING').length;
    const full = threadSentence(picked, queued, picked.title);
    const brief = threadSentence(picked, queued, clipText(picked.title, BRIEF_TITLE_WIDTH), BRIEF_REASON_WIDTH);
    return { ...say(full.tone, full.sentence, brief.sentence), threadId: picked.id };
  }
  if (agent.status === 'RUNNING' || agent.status === 'REWORKING' || agent.status === 'PLANNING') {
    const title = agent.currentTaskTitle;
    const task = stateOfAgent(agent);
    if (task?.shape === 'pause') return say('paused', `我被你暂停了，手上的事${task.stuck}`);
    if (task?.shape === 'partly') return say('partly', `别的对话里的事${task.stuck}，到那里${task.remedy}`);
    return title
      ? say('working', `我在忙「${title}」`, `我在忙「${clipText(title, BRIEF_TITLE_WIDTH)}」`)
      : say('working', '我在忙');
  }
  if (agent.status === 'OFFLINE') return say('absent', '暂时联系不上我');
  return say('idle', '空着，可以叫我');
}

/** The line above the composer while something waits for the user, or null. A due sentence waits in its own conversation only. */
export function waitingLine(planStatus: PlanStatus | undefined, leader: Pick<AgentInfo, 'status' | 'displayName'> | undefined): string | null {
  if (planStatus === 'AWAITING_TURN_START') return '有句定时的话没有自动开始，等你点';
  if (planStatus === 'AWAITING_PLAN_APPROVAL' || leader?.status === 'AWAITING_PLAN_APPROVAL') return `${leader?.displayName ?? '带队的成员'} 拿出了方案，等你点头`;
  return null;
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

/** 进行中的一句话：谁在做什么，以及做到哪了。交了等验收的不算「在做」，排队的不说什么时候开始。 */
/** nameOf: the member's display name by agent id (world/hooks useMemberNames); without it the thread's own agentName. */
export function workLine(threads: ThreadNode[], plan?: PlanPayload, nameOf?: (agentId: string) => string): { who: string; progress: string; paused: boolean; partly: boolean } | null {
  const nameFor = (t: ThreadNode) => (nameOf ? nameOf(t.agentId) : t.agentName);
  const paused = threads.filter(isPaused);
  const { list: pausedWord, stuck: pausedStuck } = stateNamed('PAUSED');
  const standing = threads.filter(isPartlyPaused);
  const partly = partlyAmong(standing);
  const reviewing = threads.filter((t) => isAtWork(t) && t.status === 'REVIEWING');
  const working = threads.filter((t) => isAtWork(t) && t.status !== 'REVIEWING');
  const pending = threads.filter((t) => t.status === 'PENDING');
  if (working.length === 0 && reviewing.length === 0 && pending.length === 0 && paused.length === 0 && !partly) return null;
  const done = threads.filter((t) => t.status === 'DONE').length;
  let who: string;
  if (partly) {
    // First of all: it does not go on as a whole until the user does something. The button beside it opens that.
    const what = standing.length === 1 ? `「${standing[0].title}」` : ` ${standing.length} 件事`;
    who = `${[...new Set(standing.map(nameFor))].join('、')} 的${what}${partly.stuck}：点「看过程」，再${partly.remedy}`;
  } else if (working.length === 1) {
    const t = working[0];
    who =
      t.status === 'DISPATCHING'
        ? `${nameFor(t)} 正要开始「${t.title}」`
        : t.status === 'REWORKING'
          ? `${nameFor(t)} 在重做「${t.title}」`
          : `${nameFor(t)} 在做「${t.title}」`;
  } else if (working.length > 1) {
    const names = [...new Set(working.map(nameFor))];
    who = `${names.join('、')} 在同时做 ${working.length} 件事`;
  } else if (paused.length === 1) {
    who = `${nameFor(paused[0])} ${pausedWord}，「${paused[0].title}」${pausedStuck}`;
  } else if (paused.length > 1) {
    who = `${[...new Set(paused.map(nameFor))].join('、')} ${pausedWord}，${paused.length} 件事${pausedStuck}`;
  } else if (reviewing.length === 1) {
    who = `${nameFor(reviewing[0])} 交了「${reviewing[0].title}」，在等验收`;
  } else if (reviewing.length > 1) {
    who = `交了 ${reviewing.length} 件，在等验收`;
  } else {
    who = pending.length === 1 ? `「${pending[0].title}」排着队，还没开始` : `${pending.length} 件事排着队，还没开始`;
  }
  if (partly && working.length > 0) who += `，另有 ${working.length} 件在做`;
  if ((partly || working.length > 0) && paused.length > 0) who += `，另有 ${paused.length} 件${pausedWord}`;
  if (standing.length + working.length + paused.length > 0 && reviewing.length > 0) who += `，另有 ${reviewing.length} 件在等验收`;
  const parts: string[] = [];
  const info = plan?.planningInfo;
  if (info && info.stageCount > 1) parts.push(`第 ${info.stage} 步，共 ${info.stageCount} 步`);
  parts.push(`${threads.length} 件事做完 ${done} 件`);
  return { who, progress: parts.join(' · '), paused: !partly && working.length === 0 && paused.length > 0, partly: !!partly };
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
  return { ...p, sentence: '断开前：' + p.sentence, brief: '断开前：' + p.brief, tone: 'idle' };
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
