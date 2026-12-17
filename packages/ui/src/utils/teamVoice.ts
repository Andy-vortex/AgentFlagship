import type {
  AgentInfo,
  ChatMessage,
  PlanPayload,
  ThreadNode,
  ThreadStatus,
} from '@agent-office/shared';

/**
 * 主界面的「人话」投影：只从真实状态推导一句话，不编造。状态不足以支撑时，宁可少说。
 * 成员用「我」说话，对用户用「你」。纯函数，便于测试。
 */

export type MemberTone = 'working' | 'waiting' | 'failed' | 'done' | 'idle' | 'absent';

export interface MemberPresence {
  /** 用大白话说这位成员在团队里做什么 */
  role: string;
  /** 第一人称的一句当前状态 */
  sentence: string;
  tone: MemberTone;
  /** 这句话对应的线程，可用于打开它的过程 */
  threadId?: string;
}

const ACTIVE: ReadonlySet<ThreadStatus> = new Set(['DISPATCHING', 'RUNNING', 'REVIEWING', 'REWORKING']);
const LIVE: ReadonlySet<ThreadStatus> = new Set(['PENDING', 'DISPATCHING', 'RUNNING', 'REVIEWING', 'REWORKING']);

export const isLiveThread = (t: ThreadNode) => LIVE.has(t.status);

const ROLE_WORDS: Record<string, string> = {
  design: '理思路',
  implement: '写代码',
  verify: '检查和测试',
  docs: '写文档',
};

/** 最近一份有任务拆解的方案（待确认或已确认） */
export function latestPlan(messages: ChatMessage[]): PlanPayload | undefined {
  for (let i = messages.length - 1; i >= 0; i -= 1) {
    const plan = messages[i].planPayload;
    if (plan && plan.status !== 'CANCELLED' && plan.proposedTasks.length > 0) return plan;
  }
  return undefined;
}

export function memberRole(agent: AgentInfo, isLeader: boolean, plan?: PlanPayload): string {
  if (isLeader) return '带队拆任务';
  const words: string[] = [];
  for (const task of plan?.proposedTasks ?? []) {
    if (task.agentId !== agent.id || !task.role) continue;
    const word = ROLE_WORDS[task.role];
    if (word && !words.includes(word)) words.push(word);
  }
  if (plan?.team?.reviewer === agent.id && !words.includes('验收')) words.push('验收');
  if (words.length > 0) return words.join('、');
  return agent.kind === 'api' ? '在线模型' : '本机编程工具';
}

function pickThread(own: ThreadNode[]): ThreadNode | undefined {
  const byRecent = [...own].sort((a, b) => b.updatedAt - a.updatedAt);
  return (
    byRecent.find((t) => ACTIVE.has(t.status)) ??
    byRecent.find((t) => t.status === 'FAILED') ??
    byRecent.find((t) => t.status === 'PENDING') ??
    byRecent.find((t) => t.status === 'DONE')
  );
}

function shortReason(text: string | undefined): string {
  const line = (text ?? '').replace(/\s+/g, ' ').trim();
  return line.length > 40 ? line.slice(0, 39) + '…' : line;
}

function threadSentence(t: ThreadNode, queued: number): Pick<MemberPresence, 'sentence' | 'tone'> {
  const more = queued > 0 ? `，后面还有 ${queued} 件` : '';
  switch (t.status) {
    case 'RUNNING':
      return { sentence: `我在做「${t.title}」${more}`, tone: 'working' };
    case 'DISPATCHING':
      return { sentence: `轮到我了，正在准备「${t.title}」`, tone: 'working' };
    case 'REWORKING':
      return { sentence: `我在重做「${t.title}」，这是第 ${t.attempt} 次`, tone: 'working' };
    case 'REVIEWING':
      return { sentence: '我做完了，在等验收', tone: 'waiting' };
    case 'PENDING':
      return { sentence: `排着队，还没开始「${t.title}」`, tone: 'waiting' };
    case 'FAILED': {
      const reason = shortReason(t.receipt?.summary || t.reworkReason || t.latestLine);
      return { sentence: reason ? `我这步没做成：${reason}` : '我这步没做成', tone: 'failed' };
    }
    case 'DONE':
    default: {
      const files = t.receipt?.filesChanged;
      if (files === undefined) return { sentence: '我做完了', tone: 'done' };
      return { sentence: files > 0 ? `我做完了，改了 ${files} 个文件` : '我做完了，没有改文件', tone: 'done' };
    }
  }
}

/**
 * 一位成员此刻的状态句。
 * latestThreads 只传当前会话最新一轮的线程，旧轮次的结果不再代表「现在」。
 */
export function memberPresence(params: {
  agent: AgentInfo;
  isLeader: boolean;
  latestThreads: ThreadNode[];
  plan?: PlanPayload;
}): MemberPresence {
  const { agent, isLeader, latestThreads, plan } = params;
  const role = memberRole(agent, isLeader, plan);
  if (!agent.installed) {
    return { role, tone: 'absent', sentence: agent.kind === 'api' ? '还没配置好，暂时叫不到我' : '还没装好，暂时叫不到我' };
  }
  if (isLeader) {
    if (agent.status === 'PLANNING') return { role, tone: 'working', sentence: '我在想怎么拆这件事' };
    if (agent.status === 'AWAITING_PLAN_APPROVAL') return { role, tone: 'waiting', sentence: '方案写好了，等你点头' };
    const others = latestThreads.filter((t) => t.agentId !== agent.id && isLiveThread(t));
    if (others.length > 0 && !latestThreads.some((t) => t.agentId === agent.id && isLiveThread(t))) {
      return { role, tone: 'working', sentence: '活分下去了，我在等大家交差' };
    }
  }
  const own = latestThreads.filter((t) => t.agentId === agent.id);
  const picked = pickThread(own);
  if (picked) {
    const queued = picked.status === 'PENDING' ? 0 : own.filter((t) => t.id !== picked.id && t.status === 'PENDING').length;
    return { role, threadId: picked.id, ...threadSentence(picked, queued) };
  }
  if (agent.status === 'RUNNING' || agent.status === 'REWORKING' || agent.status === 'PLANNING') {
    return { role, tone: 'working', sentence: agent.currentTaskTitle ? `我在忙「${agent.currentTaskTitle}」` : '我在忙' };
  }
  if (agent.status === 'OFFLINE') return { role, tone: 'absent', sentence: '暂时联系不上我' };
  return { role, tone: 'idle', sentence: '空着，可以叫我' };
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

/** 进行中的一句话：谁在做什么，以及做到哪了 */
export function workLine(threads: ThreadNode[], plan?: PlanPayload): { who: string; progress: string } | null {
  const active = threads.filter((t) => ACTIVE.has(t.status));
  const pending = threads.filter((t) => t.status === 'PENDING');
  if (active.length === 0 && pending.length === 0) return null;
  const done = threads.filter((t) => t.status === 'DONE').length;
  let who: string;
  if (active.length === 1) {
    const t = active[0];
    who =
      t.status === 'REVIEWING'
        ? `${t.agentName} 交了「${t.title}」，在等验收`
        : t.status === 'REWORKING'
          ? `${t.agentName} 在重做「${t.title}」`
          : `${t.agentName} 在做「${t.title}」`;
  } else if (active.length > 1) {
    const names = [...new Set(active.map((t) => t.agentName))];
    who = `${names.join('、')} 在同时做 ${active.length} 件事`;
  } else {
    who = '大家排着队，马上开始';
  }
  const parts: string[] = [];
  const info = plan?.planningInfo;
  if (info && info.stageCount > 1) parts.push(`第 ${info.stage} 步，共 ${info.stageCount} 步`);
  parts.push(`${threads.length} 件事做完 ${done} 件`);
  return { who, progress: parts.join(' · ') };
}

/** 线程在对话里的一行经过 */
export function threadEvent(t: ThreadNode): { text: string; state: string } {
  const state: Record<ThreadStatus, string> = {
    PENDING: '排队中',
    DISPATCHING: '准备中',
    RUNNING: '在做',
    REVIEWING: '等验收',
    REWORKING: '在重做',
    DONE: '做完了',
    FAILED: '没做成',
  };
  return { text: `${t.agentName} 接手了「${t.title}」`, state: state[t.status] };
}

/** 输入框下方的一句提示：说清楚发出去之后会发生什么 */
export function sendHint(leaderName: string | undefined, requireApproval: boolean): string {
  if (!leaderName) return '还没有能带队的成员，先去添加一位';
  return requireApproval
    ? `${leaderName} 会先拿出方案，你点头后大家再动手`
    : `${leaderName} 会直接分派，不先给你看方案`;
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
