import type {
  ChatMessage,
  ProjectMemory,
  ProjectMemoryCategory,
  ThreadNode,
} from '@agent-office/shared';
import { stripAnsiAndControl, stripModelThinkingTags } from './cli-output-cleaner.js';

const CATEGORY_LABEL_MAP: Record<ProjectMemoryCategory, string> = {
  preference: '偏好',
  architecture: '架构',
  pitfall: '避坑',
  experience: '经验',
};

const STOP_TOKENS = new Set([
  '一下',
  '一个',
  '一些',
  '这个',
  '那个',
  '这里',
  '那里',
  '今天',
  '明天',
  '昨天',
  '昨晚',
  '前天',
  '刚才',
  '之前',
  '上次',
  '复盘',
  '总结',
  '结合',
  '实际',
  '表现',
  '帮我',
  '请问',
  '怎么',
  '如何',
  '什么',
  '为什么',
  '让你',
  '给我',
  '我们',
  '你们',
  '他们',
  '可以',
  '能不能',
  '是否',
  '进行',
  '做一个',
]);

function extractSearchTokens(query?: string): string[] {
  const cleaned = (query || '').toLowerCase().trim();
  if (!cleaned) return [];
  const tokens = new Set<string>();
  const addToken = (tok: string) => {
    const t = tok.trim();
    if (!t || STOP_TOKENS.has(t)) return;
    tokens.add(t);
  };

  const latinMatches = cleaned.match(/[a-z0-9_.-]{2,}/g) ?? [];
  for (const t of latinMatches) addToken(t);

  // 识别中英混排关键短词（如 a股、大a、3d、t+1 等）
  const hybridMatches = cleaned.match(/[a-z0-9]+[\u4e00-\u9fa5]|[\u4e00-\u9fa5][a-z0-9]+/g) ?? [];
  for (const h of hybridMatches) {
    addToken(h);
    if (h === '大a' || h === 'a股') {
      addToken('a股');
      addToken('大a');
      addToken('股市');
    }
  }

  const cjkRuns = cleaned.match(/[\u4e00-\u9fa5]{2,}/g) ?? [];
  for (const run of cjkRuns) {
    if (run.length <= 8) addToken(run);
    for (let i = 0; i < run.length - 1; i += 1) {
      addToken(run.slice(i, i + 2));
    }
  }
  return Array.from(tokens).slice(0, 36);
}

interface QueryTimeHint {
  targetDayKeys: Set<string>;
  preferEvening: boolean;
}

function toLocalDayKey(ts: number): string {
  const d = new Date(ts);
  const mm = String(d.getMonth() + 1).padStart(2, '0');
  const dd = String(d.getDate()).padStart(2, '0');
  return `${d.getFullYear()}-${mm}-${dd}`;
}

function toMonthDayKey(ts: number): string {
  const d = new Date(ts);
  const mm = String(d.getMonth() + 1).padStart(2, '0');
  const dd = String(d.getDate()).padStart(2, '0');
  return `${mm}-${dd}`;
}

function extractQueryTimeHint(query?: string, nowTs: number = Date.now()): QueryTimeHint {
  const q = query || '';
  const targetDayKeys = new Set<string>();
  const preferEvening = /(?:昨晚|昨天晚|昨夜|晚间|夜里|深夜|晚上)/.test(q);

  if (/(?:昨天|昨晚|昨日|昨夜|前一天)/.test(q)) {
    targetDayKeys.add(toLocalDayKey(nowTs - 86_400_000));
  }
  if (/前天/.test(q)) {
    targetDayKeys.add(toLocalDayKey(nowTs - 2 * 86_400_000));
  }

  // 解析显式日期（如 12月6日 / 12月6号 / 12-06）
  const cnDateRe = /(\d{1,2})月(\d{1,2})[日号]/g;
  let m: RegExpExecArray | null;
  while ((m = cnDateRe.exec(q)) !== null) {
    const mm = m[1].padStart(2, '0');
    const dd = m[2].padStart(2, '0');
    targetDayKeys.add(`MD:${mm}-${dd}`);
  }
  const dashDateRe = /(?:^|[^\d])(\d{2})-(\d{2})(?:[^\d]|$)/g;
  while ((m = dashDateRe.exec(q)) !== null) {
    targetDayKeys.add(`MD:${m[1]}-${m[2]}`);
  }

  return { targetDayKeys, preferEvening };
}

/**
 * 解析日期提示字符串（如 “昨天”“昨晚”“前天”“12月6日”“12-06”）为本地自然日起止毫秒范围
 */
export function extractDateRangeFromHint(
  hint?: string,
  nowTs: number = Date.now()
): { startTs?: number; endTs?: number } {
  const q = (hint || '').trim();
  if (!q) return {};
  const dayStartEnd = (baseDate: Date): { startTs: number; endTs: number } => {
    const start = new Date(baseDate.getFullYear(), baseDate.getMonth(), baseDate.getDate(), 0, 0, 0, 0).getTime();
    const end = new Date(baseDate.getFullYear(), baseDate.getMonth(), baseDate.getDate(), 23, 59, 59, 999).getTime();
    return { startTs: start, endTs: end };
  };

  if (/(?:昨天|昨晚|昨日|昨夜|前一天)/.test(q)) {
    const d = new Date(nowTs - 86_400_000);
    const base = dayStartEnd(d);
    if (/(?:昨晚|昨天晚|昨夜|晚间|夜里|深夜|晚上)/.test(q)) {
      const eveStart = new Date(d.getFullYear(), d.getMonth(), d.getDate(), 17, 0, 0, 0).getTime();
      return { startTs: eveStart, endTs: base.endTs };
    }
    return base;
  }
  if (/前天/.test(q)) {
    return dayStartEnd(new Date(nowTs - 2 * 86_400_000));
  }
  if (/今天|今日/.test(q)) {
    return dayStartEnd(new Date(nowTs));
  }
  const cnMatch = /(\d{1,2})月(\d{1,2})[日号]/.exec(q);
  if (cnMatch) {
    const now = new Date(nowTs);
    const d = new Date(now.getFullYear(), Number(cnMatch[1]) - 1, Number(cnMatch[2]));
    return dayStartEnd(d);
  }
  const dashMatch = /(?:^|[^\d])(\d{2})-(\d{2})(?:[^\d]|$)/.exec(q);
  if (dashMatch) {
    const now = new Date(nowTs);
    const d = new Date(now.getFullYear(), Number(dashMatch[1]) - 1, Number(dashMatch[2]));
    return dayStartEnd(d);
  }
  return {};
}

function formatMsgTimestamp(ts?: number): string {
  if (!ts || !Number.isFinite(ts)) return '';
  const d = new Date(ts);
  const mm = String(d.getMonth() + 1).padStart(2, '0');
  const dd = String(d.getDate()).padStart(2, '0');
  const hh = String(d.getHours()).padStart(2, '0');
  const min = String(d.getMinutes()).padStart(2, '0');
  return `[${mm}-${dd} ${hh}:${min}] `;
}

/**
 * 构建工作区跨会话长期记忆块：置顶项强制优先，其余按与当前指令相关性 + 时间新鲜度排序
 */
export function buildWorkspaceLongTermMemoryBlock(params: {
  memories: ProjectMemory[];
  query?: string;
  maxItems?: number;
  maxChars?: number;
}): string {
  const memories = params.memories ?? [];
  if (memories.length === 0) return '';

  const maxItems = params.maxItems ?? 6;
  const maxChars = params.maxChars ?? 1200;
  const queryTokens = extractSearchTokens(params.query);

  const pinned = memories.filter((m) => m.pinned);
  const regular = memories.filter((m) => !m.pinned);

  const scoredRegular = regular
    .map((m, idx) => {
      const hay = m.ruleSummary.toLowerCase();
      let hits = 0;
      for (const tok of queryTokens) {
        if (hay.includes(tok)) hits += 1;
      }
      return { mem: m, hits, recencyRank: regular.length - idx };
    })
    .sort((a, b) => {
      if (b.hits !== a.hits) return b.hits - a.hits;
      return b.mem.updatedAt - a.mem.updatedAt || b.recencyRank - a.recencyRank;
    })
    .map((entry) => entry.mem);

  const ordered = [...pinned, ...scoredRegular].slice(0, maxItems);
  const lines: string[] = ['[工作区长期记忆（跨会话持久生效）]'];
  let usedChars = lines[0].length;

  for (const m of ordered) {
    const label = CATEGORY_LABEL_MAP[m.category ?? 'experience'] ?? '经验';
    const star = m.pinned ? '★ ' : '';
    const line = `- ${star}[${label}] ${truncateCompact(m.ruleSummary, 220)}`;
    if (lines.length > 1 && usedChars + line.length + 1 > maxChars) break;
    lines.push(line);
    usedChars += line.length + 1;
  }

  return lines.length > 1 ? lines.join('\n') : '';
}

/**
 * 筛选会话中用于构建记忆和滚动摘要的对话消息（按时间升序，剔除冗长方案书模板噪音）
 */
export function getRelevantConversationMessages(
  messages: ChatMessage[],
  excludeMessageId?: string
): ChatMessage[] {
  return (messages ?? []).filter((m) => {
    if (excludeMessageId && m.id === excludeMessageId) return false;
    return (
      m.type === 'USER_TEXT' ||
      m.type === 'EXECUTION_FEEDBACK' ||
      m.type === 'PLAN_APPROVAL_CARD'
    );
  });
}

function formatConversationLine(msg: ChatMessage, userMax = 500, replyMax = 1400): string | null {
  const tsPrefix = formatMsgTimestamp(msg.timestamp);
  if (msg.type === 'USER_TEXT') {
    const body = truncateCompact(msg.content, userMax);
    return body ? `- ${tsPrefix}指挥官: ${body}` : null;
  }
  if (msg.type === 'PLAN_APPROVAL_CARD') {
    const status = msg.planPayload?.status ?? 'PENDING';
    const taskNames = (msg.planPayload?.proposedTasks ?? [])
      .map((t) => t.title)
      .slice(0, 4)
      .join(' / ');
    return `- ${tsPrefix}${msg.senderName || '主控'} (执行方案 · ${status}): ${
      taskNames ? truncateCompact(taskNames, replyMax) : truncateCompact(msg.content, replyMax)
    }`;
  }
  if (msg.type === 'EXECUTION_FEEDBACK') {
    const body = truncateCompact(msg.content, replyMax);
    return body ? `- ${tsPrefix}${msg.senderName || '主控汇报'}: ${body}` : null;
  }
  return null;
}

export interface MemoryBudgetConfig {
  keepRecentTurns: number;
  recentMaxChars: number;
  userLineMaxChars: number;
  replyLineMaxChars: number;
  checkpointMaxChars: number;
  recallMaxChars: number;
  longTermMaxChars: number;
  compactionTokenThreshold: number;
}

/**
 * 按模型真实上下文窗口（context_window）与角色动态计算记忆预算与压缩阈值
 */
export function computeMemoryBudget(params: {
  role: 'supervisor' | 'worker';
  contextWindowTokens?: number;
}): MemoryBudgetConfig {
  const isSupervisor = params.role === 'supervisor';
  const ctx = params.contextWindowTokens && params.contextWindowTokens > 0
    ? params.contextWindowTokens
    : 128_000;

  if (ctx >= 180_000) {
    // 200K ~ 1M+ 大窗口模型：高保真保留长段原文
    return isSupervisor
      ? {
          keepRecentTurns: 36,
          recentMaxChars: 24_000,
          userLineMaxChars: 900,
          replyLineMaxChars: 3_200,
          checkpointMaxChars: 4_500,
          recallMaxChars: 7_000,
          longTermMaxChars: 1_800,
          compactionTokenThreshold: 18_000,
        }
      : {
          keepRecentTurns: 24,
          recentMaxChars: 16_000,
          userLineMaxChars: 700,
          replyLineMaxChars: 2_400,
          checkpointMaxChars: 3_000,
          recallMaxChars: 6_000,
          longTermMaxChars: 1_000,
          compactionTokenThreshold: 18_000,
        };
  }

  if (ctx >= 100_000) {
    // 100K ~ 180K 中大窗口模型
    return isSupervisor
      ? {
          keepRecentTurns: 28,
          recentMaxChars: 16_000,
          userLineMaxChars: 700,
          replyLineMaxChars: 2_200,
          checkpointMaxChars: 3_800,
          recallMaxChars: 6_000,
          longTermMaxChars: 1_500,
          compactionTokenThreshold: Math.min(16_000, Math.round(ctx * 0.12)),
        }
      : {
          keepRecentTurns: 20,
          recentMaxChars: 12_000,
          userLineMaxChars: 600,
          replyLineMaxChars: 1_800,
          checkpointMaxChars: 2_400,
          recallMaxChars: 5_000,
          longTermMaxChars: 900,
          compactionTokenThreshold: Math.min(16_000, Math.round(ctx * 0.12)),
        };
  }

  // < 100K 小窗口模型
  return isSupervisor
    ? {
        keepRecentTurns: 18,
        recentMaxChars: 9_000,
        userLineMaxChars: 500,
        replyLineMaxChars: 1_400,
        checkpointMaxChars: 2_400,
        recallMaxChars: 3_500,
        longTermMaxChars: 1_200,
        compactionTokenThreshold: Math.max(3_500, Math.round(ctx * 0.12)),
      }
    : {
        keepRecentTurns: 12,
        recentMaxChars: 6_500,
        userLineMaxChars: 420,
        replyLineMaxChars: 1_100,
        checkpointMaxChars: 1_600,
        recallMaxChars: 3_000,
        longTermMaxChars: 700,
        compactionTokenThreshold: Math.max(3_500, Math.round(ctx * 0.12)),
      };
}

/**
 * 估算一组消息的大致 Token 数（中英混合按每字符约 0.55 token 保守估算）
 */
export function estimateMessagesTokens(messages: ChatMessage[]): number {
  let chars = 0;
  for (const m of messages) {
    chars += (m.content || '').length + 24;
  }
  return Math.ceil(chars * 0.55);
}

/**
 * 判断会话是否达到结构化 Checkpoint 压缩条件（支持按 Token 阈值与溢出条数触发）
 */
export function shouldTriggerStructuredCompaction(params: {
  relevantMessages: ChatMessage[];
  summarizedCount: number;
  contextWindowTokens?: number;
  force?: boolean;
}): {
  shouldCompact: boolean;
  keepRecent: number;
  overflowCount: number;
  uncompactedMessages: ChatMessage[];
  uncompactedTokens: number;
} {
  const budget = computeMemoryBudget({
    role: 'supervisor',
    contextWindowTokens: params.contextWindowTokens,
  });
  const total = params.relevantMessages.length;
  const keepRecent = params.force
    ? Math.min(8, Math.max(0, total - 2))
    : Math.min(26, Math.max(14, Math.round(budget.keepRecentTurns * 0.65)));

  if (total <= (params.force ? 2 : keepRecent)) {
    return {
      shouldCompact: false,
      keepRecent,
      overflowCount: 0,
      uncompactedMessages: [],
      uncompactedTokens: 0,
    };
  }

  const overflowCount = Math.max(0, total - keepRecent);
  const prevCount = Math.max(0, Math.min(overflowCount, params.summarizedCount || 0));
  const uncompactedMessages = params.relevantMessages.slice(prevCount, overflowCount);
  const uncompactedTokens = estimateMessagesTokens(uncompactedMessages);

  if (params.force) {
    return {
      shouldCompact: overflowCount > prevCount || total > keepRecent,
      keepRecent,
      overflowCount,
      uncompactedMessages: uncompactedMessages.length > 0
        ? uncompactedMessages
        : params.relevantMessages.slice(0, overflowCount),
      uncompactedTokens,
    };
  }

  const countOverflow = overflowCount - prevCount;
  const shouldCompact =
    countOverflow >= 6 ||
    (countOverflow >= 2 && uncompactedTokens >= budget.compactionTokenThreshold);

  return {
    shouldCompact,
    keepRecent,
    overflowCount,
    uncompactedMessages,
    uncompactedTokens,
  };
}

export const STRUCTURED_CHECKPOINT_SYSTEM_PROMPT = `你是 AgentOffice 会话记忆压缩引擎。请将[已有检查点]与[新增早期对话]无损合并为一份高信息密度的 5 段结构化 Checkpoint（总长度不超过 1800 字），严格使用以下 5 个 Markdown 二级标题，每条尽量保留 [MM-DD HH:mm] 时间、具体数值结论、预测判断、关键文件路径与状态（禁止寒暄和 CLI 警告噪音）：
## 1. 用户目标与关键请求
## 2. 已完成进展与关键数据结论
## 3. 关键发现、决策与避坑
## 4. 涉及文件与任务状态
## 5. 待跟进事项`;

const CHECKPOINT_SECTIONS = [
  '## 1. 用户目标与关键请求',
  '## 2. 已完成进展与关键数据结论',
  '## 3. 关键发现、决策与避坑',
  '## 4. 涉及文件与任务状态',
  '## 5. 待跟进事项',
] as const;

type CheckpointSectionKey = (typeof CHECKPOINT_SECTIONS)[number];

function parseCheckpointBuckets(raw?: string): Record<CheckpointSectionKey, string[]> {
  const buckets: Record<CheckpointSectionKey, string[]> = {
    '## 1. 用户目标与关键请求': [],
    '## 2. 已完成进展与关键数据结论': [],
    '## 3. 关键发现、决策与避坑': [],
    '## 4. 涉及文件与任务状态': [],
    '## 5. 待跟进事项': [],
  };
  const text = (raw || '').trim();
  if (!text) return buckets;

  let currentSection: CheckpointSectionKey = '## 2. 已完成进展与关键数据结论';
  for (const rawLine of text.split('\n')) {
    const line = rawLine.trim();
    if (!line) continue;
    const matchedHeading = CHECKPOINT_SECTIONS.find((sec) => line.startsWith(sec.slice(0, 5)));
    if (matchedHeading) {
      currentSection = matchedHeading;
      continue;
    }
    if (line.startsWith('- 指挥官:') || /^-\s+\[\d{2}-\d{2}\s+\d{2}:\d{2}\]\s+指挥官:/.test(line)) {
      buckets['## 1. 用户目标与关键请求'].push(line);
    } else if (/^warning:\s+--mode auto/i.test(line)) {
      continue;
    } else {
      buckets[currentSection].push(line);
    }
  }
  return buckets;
}

/**
 * 确定性 5 段结构化 Checkpoint 压缩：将滑出窗口的早期消息与已有检查点归类合并（AI 压缩前的即时保底与无损合并方案）
 */
export function buildDeterministicRollingSummary(params: {
  previousSummary?: string;
  olderMessages: ChatMessage[];
  maxChars?: number;
}): string {
  const maxChars = params.maxChars ?? 3600;
  const buckets = parseCheckpointBuckets(params.previousSummary);

  for (const msg of params.olderMessages) {
    if (msg.type === 'USER_TEXT') {
      const line = formatConversationLine(msg, 240, 240);
      if (line) buckets['## 1. 用户目标与关键请求'].push(line);
    } else if (msg.type === 'PLAN_APPROVAL_CARD') {
      const line = formatConversationLine(msg, 220, 260);
      if (line) buckets['## 4. 涉及文件与任务状态'].push(line);
    } else if (msg.type === 'EXECUTION_FEEDBACK') {
      const cleanBody = truncateCompact(msg.content, 360);
      if (!cleanBody) continue;
      const tsPrefix = formatMsgTimestamp(msg.timestamp);
      const line = `- ${tsPrefix}${msg.senderName || '主控汇报'}: ${cleanBody}`;
      if (/(?:❌|未能完成|失败|⚠️|待跟进|需要.*补充|缺少)/.test(cleanBody)) {
        buckets['## 5. 待跟进事项'].push(line);
      } else if (/(?:原因|发现|避坑|规范|架构|决定|注意)/.test(cleanBody)) {
        buckets['## 3. 关键发现、决策与避坑'].push(line);
      } else {
        buckets['## 2. 已完成进展与关键数据结论'].push(line);
      }
      // 提取涉及文件路径片段
      const fileMatches = cleanBody.match(/[\w.-]+\.(?:ts|tsx|js|jsx|json|md|py|html|css|glb)/g);
      if (fileMatches && fileMatches.length > 0) {
        const uniqFiles = Array.from(new Set(fileMatches)).slice(0, 6).join(', ');
        buckets['## 4. 涉及文件与任务状态'].push(`- ${tsPrefix}相关文件: ${uniqFiles}`);
      }
    }
  }

  const outSections: string[] = [];
  let totalChars = 0;
  const perSectionCap = Math.max(360, Math.floor(maxChars / 4));

  for (const sec of CHECKPOINT_SECTIONS) {
    const deduped = Array.from(new Set(buckets[sec]));
    if (deduped.length === 0) continue;
    // 优先保留最新条目
    const picked: string[] = [];
    let secChars = sec.length + 1;
    for (let i = deduped.length - 1; i >= 0; i -= 1) {
      const l = deduped[i];
      if (picked.length > 0 && secChars + l.length + 1 > perSectionCap) break;
      if (totalChars + secChars + l.length + 2 > maxChars && outSections.length > 0) break;
      picked.unshift(l);
      secChars += l.length + 1;
    }
    if (picked.length > 0) {
      outSections.push([sec, ...picked].join('\n'));
      totalChars += secChars + 2;
    }
  }

  return outSections.join('\n\n').trim();
}

const ACTIVE_STATUSES = new Set([
  'PENDING',
  'DISPATCHING',
  'RUNNING',
  'REVIEWING',
  'REWORKING',
]);

function truncateCompact(text: string, maxChars: number): string {
  const compact = stripModelThinkingTags(stripAnsiAndControl(text))
    .replace(/^warning:\s+--mode auto.*$/gim, '')
    .replace(/\n{2,}/g, '\n')
    .trim();
  if (!compact) return '';
  if (compact.length <= maxChars) return compact;
  return `${compact.slice(0, maxChars).trimEnd()}…`;
}

function formatDurationSec(durationMs?: number): string {
  if (!durationMs || durationMs <= 0) return '--';
  return `${(durationMs / 1000).toFixed(1)}s`;
}

function getPendingPlanCards(messages: ChatMessage[]): ChatMessage[] {
  return messages.filter(
    (m) => m.type === 'PLAN_APPROVAL_CARD' && m.planPayload?.status === 'PENDING'
  );
}

/**
 * 构建当前会话的实时任务台账（进行中 / 待确认方案 / 失败 / 最近已完成）
 */
export function buildSessionTaskLedger(params: {
  threads: ThreadNode[];
  messages: ChatMessage[];
  maxThreads?: number;
}): string {
  const maxThreads = params.maxThreads ?? 8;
  const pendingPlans = getPendingPlanCards(params.messages);
  const threads = params.threads ?? [];

  if (threads.length === 0 && pendingPlans.length === 0) {
    return '';
  }

  const lines: string[] = ['[当前会话任务台账]'];

  if (pendingPlans.length > 0) {
    const latestPlan = pendingPlans[pendingPlans.length - 1];
    const tasks = latestPlan.planPayload?.proposedTasks ?? [];
    const taskTitles = tasks.map((t) => `「${t.title}」(${t.agentName})`).join('、');
    lines.push(
      `- ⏳ **待指挥官确认方案**：共 ${tasks.length} 项待派发子任务${
        taskTitles ? `：${truncateCompact(taskTitles, 240)}` : ''
      }`
    );
  }

  const activeThreads = threads.filter((t) => ACTIVE_STATUSES.has(t.status));
  const failedThreads = threads.filter((t) => t.status === 'FAILED');
  const doneThreads = threads.filter((t) => t.status === 'DONE');

  // 优先保留全部进行中任务，再按时间倒序补充最近失败与已完成任务
  const selected: ThreadNode[] = [...activeThreads];
  const recentFinished = [...failedThreads, ...doneThreads].sort(
    (a, b) => b.updatedAt - a.updatedAt
  );
  for (const thr of recentFinished) {
    if (selected.length >= maxThreads) break;
    if (!selected.some((s) => s.id === thr.id)) {
      selected.push(thr);
    }
  }

  for (const thr of selected) {
    if (ACTIVE_STATUSES.has(thr.status)) {
      const detail = thr.latestLine ? ` · ${truncateCompact(thr.latestLine, 90)}` : '';
      lines.push(
        `- 🔄 **[未完成/${thr.status}]** 「${thr.title}」→ 负责: ${thr.agentName} · 进度 ${thr.progress}%${detail}`
      );
    } else if (thr.status === 'FAILED') {
      const reason =
        thr.receipt?.summary || thr.reworkReason || thr.latestLine || '执行未通过';
      lines.push(
        `- ❌ **[失败未完成]** 「${thr.title}」→ 负责: ${thr.agentName} · 原因: ${truncateCompact(reason, 120)}`
      );
    } else {
      const dur = formatDurationSec(thr.receipt?.durationMs);
      const filesInfo =
        thr.receipt && thr.receipt.filesChanged > 0
          ? `改动 ${thr.receipt.filesChanged} 个文件`
          : '无代码改动';
      const summary = thr.receipt?.summary
        ? ` · ${truncateCompact(thr.receipt.summary, 110)}`
        : '';
      lines.push(
        `- ✅ **[已完成]** 「${thr.title}」→ 负责: ${thr.agentName} · ${dur} · ${filesInfo}${summary}`
      );
    }
  }

  return lines.join('\n');
}

function buildRecentHistoryWithIds(params: {
  messages: ChatMessage[];
  excludeMessageId?: string;
  maxTurns?: number;
  maxChars?: number;
  userMax?: number;
  replyMax?: number;
}): { text: string; includedIds: Set<string> } {
  const maxTurns = params.maxTurns ?? 16;
  const maxChars = params.maxChars ?? 8000;
  const userMax = params.userMax ?? 500;
  const replyMax = params.replyMax ?? 1400;

  const relevant = getRelevantConversationMessages(params.messages, params.excludeMessageId);
  if (relevant.length === 0) return { text: '', includedIds: new Set() };

  const sliced = relevant.slice(-maxTurns);
  const formattedEntries: Array<{ id: string; line: string }> = [];

  for (const msg of sliced) {
    const line = formatConversationLine(msg, userMax, replyMax);
    if (line) formattedEntries.push({ id: msg.id, line });
  }

  if (formattedEntries.length === 0) return { text: '', includedIds: new Set() };

  // 控制总字符预算：优先保留最新对话（从后往前累加）
  const kept: string[] = [];
  const includedIds = new Set<string>();
  let usedChars = 0;
  for (let i = formattedEntries.length - 1; i >= 0; i--) {
    const entry = formattedEntries[i];
    if (kept.length > 0 && usedChars + entry.line.length + 1 > maxChars) {
      break;
    }
    kept.unshift(entry.line);
    includedIds.add(entry.id);
    usedChars += entry.line.length + 1;
  }

  return {
    text: ['[最近对话记忆（按时间顺序）]', ...kept].join('\n'),
    includedIds,
  };
}

/**
 * 构建当前会话最近的多轮对话记忆（按时间升序，自动排除当前正在发送的消息）
 */
export function buildRecentConversationHistory(params: {
  messages: ChatMessage[];
  excludeMessageId?: string;
  maxTurns?: number;
  maxChars?: number;
}): string {
  return buildRecentHistoryWithIds(params).text;
}

/**
 * 按当前提问中的关键词与时间线索（如“昨天晚上”“前天”“12月6日”）从完整历史消息中召回关联原文
 */
export function buildRelevantHistoricalRecall(params: {
  messages: ChatMessage[];
  query?: string;
  excludeMessageId?: string;
  skipMessageIds?: Set<string>;
  maxChars?: number;
  nowTs?: number;
}): string {
  const query = (params.query || '').trim();
  if (!query) return '';

  const maxChars = params.maxChars ?? 4500;
  const nowTs = params.nowTs ?? Date.now();
  const tokens = extractSearchTokens(query);
  const timeHint = extractQueryTimeHint(query, nowTs);
  if (tokens.length === 0 && timeHint.targetDayKeys.size === 0) return '';

  const allRelevant = getRelevantConversationMessages(params.messages, params.excludeMessageId).filter(
    (m) => m.type === 'USER_TEXT' || m.type === 'EXECUTION_FEEDBACK'
  );
  if (allRelevant.length === 0) return '';

  const scoreMessage = (msg: ChatMessage): number => {
    let score = 0;
    const hay = stripModelThinkingTags(stripAnsiAndControl(msg.content || '')).toLowerCase();
    for (const tok of tokens) {
      if (hay.includes(tok)) {
        score += tok.length >= 3 ? 3 : 2;
      }
    }
    if (msg.timestamp && timeHint.targetDayKeys.size > 0) {
      const fullDay = toLocalDayKey(msg.timestamp);
      const mdKey = `MD:${toMonthDayKey(msg.timestamp)}`;
      if (timeHint.targetDayKeys.has(fullDay) || timeHint.targetDayKeys.has(mdKey)) {
        score += 4;
        if (timeHint.preferEvening) {
          const hr = new Date(msg.timestamp).getHours();
          if (hr >= 18) score += 3;
        }
      }
    }
    return score;
  };

  const candidates = allRelevant
    .map((msg, idx) => ({ msg, idx, score: scoreMessage(msg) }))
    .filter((item) => {
      if (params.skipMessageIds?.has(item.msg.id)) return false;
      const minThreshold = timeHint.targetDayKeys.size > 0 ? 4 : 3;
      return item.score >= minThreshold;
    })
    .sort((a, b) => b.score - a.score || b.msg.timestamp - a.msg.timestamp);

  if (candidates.length === 0) return '';

  // 配对收集：命中 USER_TEXT 时自动带出其紧邻的 EXECUTION_FEEDBACK；命中回答时自动带出前一条触发提问
  const pickedIndices = new Set<number>();
  for (const cand of candidates.slice(0, 4)) {
    pickedIndices.add(cand.idx);
    if (cand.msg.type === 'USER_TEXT') {
      for (let j = cand.idx + 1; j < allRelevant.length && j <= cand.idx + 2; j += 1) {
        if (allRelevant[j].type === 'EXECUTION_FEEDBACK') {
          if (!params.skipMessageIds?.has(allRelevant[j].id)) {
            pickedIndices.add(j);
          }
          break;
        }
      }
    } else if (cand.msg.type === 'EXECUTION_FEEDBACK') {
      for (let j = cand.idx - 1; j >= 0 && j >= cand.idx - 2; j -= 1) {
        if (allRelevant[j].type === 'USER_TEXT') {
          if (!params.skipMessageIds?.has(allRelevant[j].id)) {
            pickedIndices.add(j);
          }
          break;
        }
      }
    }
  }

  const orderedIndices = Array.from(pickedIndices).sort((a, b) => a - b);
  const lines: string[] = ['[关联历史记录原文召回（按当前问题自动检索）]'];
  let usedChars = lines[0].length;

  for (const idx of orderedIndices) {
    const msg = allRelevant[idx];
    const line = formatConversationLine(msg, 600, 2400);
    if (!line) continue;
    if (lines.length > 1 && usedChars + line.length + 1 > maxChars) break;
    lines.push(line);
    usedChars += line.length + 1;
  }

  return lines.length > 1 ? lines.join('\n') : '';
}

/**
 * 组合工作区长期记忆、结构化检查点、关联历史原文召回、跨会话召回、实时任务台账与最近多轮对话记忆（按模型上下文窗口动态缩放预算）
 */
export function buildSessionMemoryContext(params: {
  threads: ThreadNode[];
  messages: ChatMessage[];
  excludeMessageId?: string;
  role: 'supervisor' | 'worker';
  rollingSummary?: string;
  memories?: ProjectMemory[];
  currentQuery?: string;
  contextWindowTokens?: number;
  crossSessionMatches?: Array<ChatMessage & { sessionTitle?: string }>;
  mcpToolsAvailable?: boolean;
}): string {
  const isSupervisor = params.role === 'supervisor';
  const budget = computeMemoryBudget({
    role: params.role,
    contextWindowTokens: params.contextWindowTokens,
  });

  const longTerm = buildWorkspaceLongTermMemoryBlock({
    memories: params.memories ?? [],
    query: params.currentQuery,
    maxItems: isSupervisor ? 8 : 5,
    maxChars: budget.longTermMaxChars,
  });
  const rollingBlock = params.rollingSummary?.trim()
    ? `[会话前情提要（结构化 Checkpoint 压缩记忆）]\n${truncateCompact(
        params.rollingSummary,
        budget.checkpointMaxChars
      )}`
    : '';
  const ledger = buildSessionTaskLedger({
    threads: params.threads,
    messages: params.messages,
    maxThreads: isSupervisor ? 10 : 6,
  });
  const recent = buildRecentHistoryWithIds({
    messages: params.messages,
    excludeMessageId: params.excludeMessageId,
    maxTurns: budget.keepRecentTurns,
    maxChars: budget.recentMaxChars,
    userMax: budget.userLineMaxChars,
    replyMax: budget.replyLineMaxChars,
  });
  const recall = buildRelevantHistoricalRecall({
    messages: params.messages,
    query: params.currentQuery,
    excludeMessageId: params.excludeMessageId,
    skipMessageIds: recent.includedIds,
    maxChars: budget.recallMaxChars,
  });

  let crossSessionBlock = '';
  const crossMatches = (params.crossSessionMatches ?? []).filter(
    (m) => !recent.includedIds.has(m.id)
  );
  if (crossMatches.length > 0) {
    const crossLines: string[] = ['[跨会话关联历史召回（同工作区其他历史会话）]'];
    let used = crossLines[0].length;
    const crossCap = Math.min(2400, Math.round(budget.recallMaxChars * 0.45));
    for (const m of crossMatches.slice(0, 4)) {
      const ts = formatMsgTimestamp(m.timestamp);
      const sessTag = m.sessionTitle ? `《${truncateCompact(m.sessionTitle, 24)}》` : '历史会话';
      const body = truncateCompact(m.content, 600);
      if (!body) continue;
      const line = `- ${ts}[${sessTag}] ${m.type === 'USER_TEXT' ? '指挥官' : m.senderName || '主控'}: ${body}`;
      if (crossLines.length > 1 && used + line.length + 1 > crossCap) break;
      crossLines.push(line);
      used += line.length + 1;
    }
    if (crossLines.length > 1) crossSessionBlock = crossLines.join('\n');
  }

  const mcpHint =
    isSupervisor &&
    params.mcpToolsAvailable &&
    (params.messages.length > budget.keepRecentTurns ||
      crossMatches.length > 0 ||
      Boolean(params.rollingSummary?.trim()))
      ? '[历史全量归档查档能力]\n如需核对被压缩的早期原文细节、跨会话讨论或精确数值，可调用 MCP 工具 `search_conversation_history` 检索并调用 `read_history_message` 读取完整未截断记录。'
      : '';

  return [mcpHint, longTerm, rollingBlock, recall, crossSessionBlock, ledger, recent.text]
    .filter(Boolean)
    .join('\n\n');
}

/**
 * 识别用户是否在追问当前/之前任务的完成情况或进度（排除明确要求开发/修改的新建指令）
 */
export function isTaskStatusInquiry(text: string): boolean {
  const cleaned = (text || '').trim();
  if (!cleaned || cleaned.length > 80) return false;

  const isStatusQuestionEnding =
    /(?:是否完成|完成了吗|完成没有|做好了吗|做好了没|好了吗|好了没|做到哪了?|进展如何|进度如何|什么状态|还有没完成)[？?！!。]*$/.test(
      cleaned
    );
  if (isStatusQuestionEnding) {
    return !/^(?:帮我|请|去|给我|麻烦).*(?:并|然后).*(?:实现|开发|新增|重构|修改|编写|创建|安装|改造|修复|搭建|接入|部署)/.test(
      cleaned
    );
  }

  const hasBuildAction =
    /(?:实现|开发|新增|重构|修改|编写|创建|安装|改造|修复|搭建|接入|部署)/.test(cleaned);
  if (hasBuildAction) return false;

  return /(?:进度|进展|什么状态|之前的任务|刚才的任务|上一个任务|上次.*任务|任务.*完)/.test(
    cleaned
  );
}

/** 提取最新一轮任务批次（优先按 runId 聚合，否则按 15 秒创建窗口聚拢） */
function selectLatestBatchThreads(threads: ThreadNode[]): ThreadNode[] {
  if (!threads || threads.length === 0) return [];
  let latest = threads[0];
  for (let i = 1; i < threads.length; i++) {
    const cur = threads[i];
    if ((cur.createdAt ?? 0) >= (latest.createdAt ?? 0)) {
      latest = cur;
    }
  }
  if (latest.runId) {
    const sameRun = threads.filter((t) => t.runId === latest.runId);
    if (sameRun.length > 0) return sameRun;
  }
  const latestTs = latest.createdAt ?? 0;
  return threads.filter((t) => Math.abs((t.createdAt ?? 0) - latestTs) <= 15_000);
}

/**
 * 基于真实 SQLite thread_nodes 与待审批方案生成客观准确的进度汇报（仅聚焦当前/最新一轮任务）
 */
export function buildDeterministicTaskStatusReport(params: {
  threads: ThreadNode[];
  messages: ChatMessage[];
}): string {
  const threads = params.threads ?? [];
  const pendingPlans = getPendingPlanCards(params.messages ?? []);
  const activeThreads = threads.filter((t) => ACTIVE_STATUSES.has(t.status));
  const latestBatch = selectLatestBatchThreads(threads);
  const latestFailedThreads = latestBatch.filter((t) => t.status === 'FAILED');

  if (threads.length === 0 && pendingPlans.length === 0) {
    return '当前会话还没有派发过任务或待确认方案；如果你需要我处理某项工作，请直接说明具体目标。';
  }

  const unfinishedCount =
    activeThreads.length + pendingPlans.length + latestFailedThreads.length;
  const sections: string[] = [];

  if (unfinishedCount > 0) {
    const breakdown: string[] = [];
    if (activeThreads.length > 0) breakdown.push(`${activeThreads.length} 项执行中`);
    if (pendingPlans.length > 0) breakdown.push(`${pendingPlans.length} 项待确认方案`);
    if (latestFailedThreads.length > 0) breakdown.push(`${latestFailedThreads.length} 项失败/中断`);
    sections.push(
      `**结论：当前仍有未完成任务**（共 ${unfinishedCount} 项：${breakdown.join('，')}）。`
    );

    if (activeThreads.length > 0) {
      sections.push(
        '### 🔄 进行中任务\n' +
          activeThreads
            .map(
              (t) =>
                `- **${t.title}**（负责：${t.agentName} · 状态：${t.status} · 进度 ${t.progress}%）${
                  t.latestLine ? `\n  > 最新状态：${truncateCompact(t.latestLine, 120)}` : ''
                }`
            )
            .join('\n')
      );
    }

    if (pendingPlans.length > 0) {
      const latest = pendingPlans[pendingPlans.length - 1];
      const tasks = latest.planPayload?.proposedTasks ?? [];
      sections.push(
        '### ⏳ 待确认执行方案\n' +
          tasks
            .map((t, idx) => `${idx + 1}. **${t.title}** → 拟委派 ${t.agentName}`)
            .join('\n')
      );
    }

    if (latestFailedThreads.length > 0) {
      sections.push(
        '### ❌ 当前失败 / 未通过任务\n' +
          latestFailedThreads
            .map((t) => {
              const reason =
                t.receipt?.summary || t.reworkReason || t.latestLine || '执行未通过';
              return `- **${t.title}**（负责：${t.agentName}）：${truncateCompact(reason, 140)}`;
            })
            .join('\n')
      );
    }

    return sections.join('\n\n');
  }

  const latestDone = latestBatch.filter((t) => t.status === 'DONE');
  const displayBatch = latestDone.length > 0 ? latestDone : latestBatch;
  const header =
    displayBatch.length <= 1
      ? '**结论：当前任务已完成。**'
      : `**结论：当前任务（${displayBatch.length} 项子任务）已全部完成。**`;
  sections.push(header);

  if (displayBatch.length > 0) {
    sections.push(
      displayBatch
        .map((t) => {
          const dur = formatDurationSec(t.receipt?.durationMs);
          const summary = t.receipt?.summary
            ? ` · ${truncateCompact(t.receipt.summary, 120)}`
            : '';
          return `- ✅ **${t.title}**（负责：${t.agentName} · 用时 ${dur}）${summary}`;
        })
        .join('\n')
    );
  }

  return sections.join('\n\n');
}
