import { refreshBoardSoon, updateBoard } from './workbench';
import {
  shouldRefreshRecoveryForWsEvent,
  shouldRefreshWorkbenchForWsEvent,
} from './wsRefreshPolicy';
import { carryStreams, liveWindow, restoreWindow, viewingPast } from '../utils/timeline';
import { recordFlowEvent, type FlowEvent } from '../utils/flowEvents';
import { applyThreadUpdated } from '../utils/exitConfirmation';
import { withRun, unplaced } from '../utils/threadBatches';
import { hearAnswer, hearThreads } from './memberRuns.ts';
import { create } from 'zustand';
import {
  DEFAULT_MODEL_ROUTING_POLICY,
  SUPERVISOR_STREAM_THREAD_ID,
  simulateWorkerRoutingCascade,
  summarizeRoutingPool,
  type AgentInfo,
  type Attachment,
  type ChatMessage,
  type CliStoreItem,
  type CreateCustomAgentRequest,
  type CreateSessionRequest,
  type CustomAgentConfig,
  type ImportLocalRelayRequest,
  type ImportSkillRequest,
  type InterveneThreadRequest,
  type InterveneThreadResponse,
  type LocalRelaySnapshot,
  type ModelRoutingPolicy,
  type ProjectMemory,
  type ProposedTask,
  type DispatchSelection, type TeamChoice,
  type ProviderConfig,
  type RoutingPoolSummary,
  type RoutingSimulationReport,
  type SendMessageRequest,
  type SessionDetail,
  type SessionSummary,
  type SkillItem,
  type ThinkingMode,
  type ThreadNode,
  type UpdateModelRoutingPolicyRequest,
  type UpdateSessionRequest,
  type UpsertMemoryRequest,
  type UpsertProviderRequest,
  type UpsertSkillRequest,
  type WsClientEvent,
  type WsServerEvent,
} from '@agent-office/shared';
import { apiClient } from '../api/client';
import { connectKernelSocket, kernelVersion } from '../api/session';
import { createRecoverySlice, type RecoverySlice } from './recoverySlice';
import { createRunPlacesSlice, type RunPlacesSlice } from './runPlaces';
import { createSessionRenameSlice, type SessionRenameSlice } from './sessionRename';
import { createDeleteUndoSlice, withoutPending, type DeleteUndoSlice } from './deleteUndo';
import { KernelError, asksAgain, describeFailure, type ActionId, type UiError } from '../api/errors';
import { cleanLegacySceneKeys } from '../office3d/logic/legacy';
import { routeWorldEvent } from '../world/events';
import { useLocalFolders } from '../localFolder';
import { useCopyProgress } from '../localFolder/progress';
import { routeOrgEvent } from '../org/store';
import { routeScheduleEvent } from '../schedule/store';
import { routeSettledInput } from './settledInputs';
import { cardKey, folderLookup } from './folderLookup';
import { useWorktreeLeftovers } from './worktreeLeftovers';

// The old 3D engine kept a scene theme and a quality level in localStorage. The new office has
// neither setting; drop the two keys once, quietly, so nothing stale is left behind.
try {
  cleanLegacySceneKeys(typeof window === 'undefined' ? undefined : window.localStorage);
} catch {
  // no storage in this environment
}

function readInitialLeftRailExpanded(): boolean {
  try {
    // 中小视口（< 1280px）默认自动收起左侧栏，优先保障中央聊天区宽度
    if (typeof window !== 'undefined' && window.innerWidth < 1280) {
      return false;
    }
    const saved = window.localStorage.getItem('ao.leftRail.expanded');
    if (saved === 'true') return true;
    if (saved === 'false') return false;
    return true;
  } catch {
    return false;
  }
}

export type ViewMode = '2d' | '3d' | 'list' | 'split';
export type StageDisplayMode = 'docked' | 'floating';
export type StageHeightMode = 'compact' | 'standard' | 'expanded';
export type ThemeMode = 'system' | 'light' | 'dark';
export type ResolvedTheme = 'light' | 'dark';
export type SettingsTab =
  | 'providers'
  | 'relays'
  | 'routing'
  | 'localFolders'
  | 'dispatch'
  | 'insights'
  | 'bench'
  | 'skills'
  | 'cli'
  | 'update'
  | 'org'
  | 'worldOffice';
export type InspectorTab = 'terminal' | 'spec' | 'receipt';
export type WsConnectionStatus = 'connecting' | 'connected' | 'disconnected';

function readInitialRoutingPolicy(): ModelRoutingPolicy {
  try {
    const raw = window.localStorage.getItem('ao.routing.policy');
    if (raw) {
      const parsed = JSON.parse(raw) as Partial<ModelRoutingPolicy>;
      return { ...DEFAULT_MODEL_ROUTING_POLICY, ...parsed };
    }
  } catch {
    // ignore
  }
  return { ...DEFAULT_MODEL_ROUTING_POLICY };
}

function saveLocalRoutingPolicy(policy: ModelRoutingPolicy): void {
  try {
    window.localStorage.setItem('ao.routing.policy', JSON.stringify(policy));
  } catch {
    // ignore
  }
}

function readInitialThemeMode(): ThemeMode {
  try {
    const saved = window.localStorage.getItem('ao.theme.mode');
    if (saved === 'system' || saved === 'light' || saved === 'dark') {
      return saved;
    }
  } catch {
    // ignore
  }
  return 'system';
}

function readInitialThinkingMode(): ThinkingMode {
  try {
    const saved = window.localStorage.getItem('ao.thinking.mode');
    if (saved === 'auto' || saved === 'low' || saved === 'medium' || saved === 'high') {
      return saved;
    }
  } catch {
    // ignore
  }
  return 'auto';
}

export function resolveTheme(mode: ThemeMode): ResolvedTheme {
  if (mode === 'light' || mode === 'dark') return mode;
  try {
    if (window.matchMedia && window.matchMedia('(prefers-color-scheme: dark)').matches) {
      return 'dark';
    }
  } catch {
    // ignore
  }
  return 'light';
}

export function applyThemeToDocument(resolved: ResolvedTheme): void {
  if (typeof document === 'undefined') return;
  const root = document.documentElement;
  root.dataset.theme = resolved;
  root.classList.toggle('dark', resolved === 'dark');
  root.style.colorScheme = resolved;
}

const initialThemeMode = readInitialThemeMode();
const initialResolvedTheme = resolveTheme(initialThemeMode);
applyThemeToDocument(initialResolvedTheme);

type PtyListener = (chunk: string, options?: { reset?: boolean }) => void;

/** PTY 实时流监听器注册表（组件外高频写入不触发 React 全树重渲染） */
const ptyListeners = new Map<string, Set<PtyListener>>();

/** 单线程 PTY 缓冲区上限（48KB）与 LRU 最大缓存线程数 */
const MAX_PTY_BUFFER_CHARS = 48_000;
const MAX_CACHED_PTY_THREADS = 8;
const PTY_STORE_FLUSH_MS = 150;

/** 模块级实时流式缓冲与节流批刷新状态（消除逐 token 克隆 Zustand 对象的 GC 抖动） */
const livePtyBuffers = new Map<string, string>();
const pendingPtyLatestLines = new Map<string, string>();
let ptyFlushTimer: number | null = null;

/** 读取指定线程当前最新的 PTY 文本缓冲（优先命中模块级未刷盘热数据） */
export function getPtyBuffer(threadId: string): string {
  return livePtyBuffers.get(threadId) ?? useOfficeStore.getState().ptyBuffers[threadId] ?? '';
}

function enforceLivePtyLru(pinnedThreadId?: string | null): void {
  while (livePtyBuffers.size > MAX_CACHED_PTY_THREADS) {
    let victim: string | null = null;
    for (const key of livePtyBuffers.keys()) {
      if (key === SUPERVISOR_STREAM_THREAD_ID || key === pinnedThreadId) continue;
      victim = key;
      break;
    }
    if (!victim) break;
    livePtyBuffers.delete(victim);
  }
}

function writeLivePtyBuffer(threadId: string, text: string, pinnedThreadId?: string | null): string {
  const bounded = text.length > MAX_PTY_BUFFER_CHARS ? text.slice(-MAX_PTY_BUFFER_CHARS) : text;
  livePtyBuffers.delete(threadId);
  livePtyBuffers.set(threadId, bounded);
  enforceLivePtyLru(pinnedThreadId);
  return bounded;
}

function snapshotLivePtyBuffers(): Record<string, string> {
  const out: Record<string, string> = {};
  for (const [k, v] of livePtyBuffers.entries()) {
    out[k] = v;
  }
  return out;
}

function prunePtyBuffersForSession(detail: SessionDetail): Record<string, string> {
  if (ptyFlushTimer !== null && typeof window !== 'undefined') {
    window.clearTimeout(ptyFlushTimer);
    ptyFlushTimer = null;
  }
  pendingPtyLatestLines.clear();

  const validIds = new Set(detail.threads.map((t) => t.id));
  for (const key of Array.from(livePtyBuffers.keys())) {
    if (key !== SUPERVISOR_STREAM_THREAD_ID && !validIds.has(key)) {
      livePtyBuffers.delete(key);
    }
  }

  // 仅预热最近更新的最多 MAX_CACHED_PTY_THREADS 个线程日志，避免切会话保留冗余旧缓冲
  const recentWithLogs = detail.threads
    .filter((t) => Boolean(t.logSnapshot))
    .slice(-MAX_CACHED_PTY_THREADS);
  for (const t of recentWithLogs) {
    const existing = livePtyBuffers.get(t.id) ?? '';
    if (t.logSnapshot.length >= existing.length) {
      writeLivePtyBuffer(t.id, t.logSnapshot);
    }
  }
  enforceLivePtyLru();
  return snapshotLivePtyBuffers();
}

let wsInstance: WebSocket | null = null;
let wsReconnectTimer: number | null = null;
let wsHeartbeatTimer: number | null = null;
let wsAttempt = 0;
let sessionRequest = 0;
/** The 「新建对话」 that has no answer yet, by its sessionRequest. Going to another conversation meanwhile ends it. */
let newConversation = 0;
let pageRequest = 0;

/** 选取最活跃的线程作为默认聚焦对象 */
function pickMostActiveThread(threads: ThreadNode[]): string | null {
  if (threads.length === 0) return null;
  const activeStatuses = new Set(['RUNNING', 'DISPATCHING', 'REWORKING', 'REVIEWING']);
  const active = threads
    .filter((t) => activeStatuses.has(t.status))
    .sort((a, b) => b.updatedAt - a.updatedAt);
  if (active.length > 0) return active[0].id;

  const pending = threads
    .filter((t) => t.status === 'PENDING')
    .sort((a, b) => b.updatedAt - a.updatedAt);
  if (pending.length > 0) return pending[0].id;

  const sorted = [...threads].sort((a, b) => b.updatedAt - a.updatedAt);
  return sorted[0]?.id ?? null;
}

/** 从末尾提取单行非空 ANSI 剥离摘要 */
function extractLatestLine(chunk: string): string | null {
  const stripped = chunk.replace(/\x1b\[[0-9;]*[a-zA-Z]/g, '');
  const lines = stripped
    .split(/\r?\n/)
    .map((l) => l.trim())
    .filter(Boolean);
  return lines.length > 0 ? lines[lines.length - 1] : null;
}

export interface OfficeStoreState extends RecoverySlice, RunPlacesSlice, DeleteUndoSlice, SessionRenameSlice {
  bootstrapped: boolean;
  loading: boolean;
  wsStatus: WsConnectionStatus;
  errorBanner: string | null;
  /** Reason, next step and original text for errorBanner; shown only while errorBanner === errorDetail.headline. */
  errorDetail: UiError | null;

  activeSession: SessionSummary | null;
  sessions: SessionSummary[];
  messages: ChatMessage[];
  history?: SessionDetail['history'];
  turnPage: (direction: 'older' | 'newer' | 'latest') => Promise<void>;
  flowEvents: FlowEvent[];
  threads: ThreadNode[];
  agents: AgentInfo[];
  cliStore: CliStoreItem[];
  skills: SkillItem[];
  providers: ProviderConfig[];
  customAgents: CustomAgentConfig[];
  memories: ProjectMemory[];
  workspacePath: string;

  /** 选中的线程 ID */
  selectedThreadId: string | null;
  /** 工作台当前展示的轮次范围：'latest' 最新一轮 / 'all' 全部历史 / 指定 runId */
  selectedRunId: string | 'latest' | 'all';
  /** 是否由用户手动锁定了线程（避免运行中自动抢焦点） */
  manualThreadLock: boolean;
  /** 浮窗内部视图模式（2D 拓扑 / 3D 办公室 / 完整办公列表 / 分屏） */
  viewMode: ViewMode;
  /** 工作台显示开关、侧边停靠/独立浮窗模式、自适应停靠宽度比例及浮窗最大化状态 */
  stageFloatOpen: boolean;
  stageDisplayMode: StageDisplayMode;
  stageDockedWidthPercent: number;
  stageFloatMaximized: boolean;
  /** 外观主题模式（跟随系统 / 浅色 / 深色） */
  themeMode: ThemeMode;
  /** 当前实际解析后的亮度主题 */
  resolvedTheme: ResolvedTheme;
  /** 上方舞台高度模式 */
  stageHeightMode: StageHeightMode;
  /** 拖拽调整后的自定义舞台高度（px），为 null 时使用预设档位 */
  stageCustomHeightPx: number | null;
  /** 右侧停靠监视栏开关、宽度与当前 Tab */
  inspectorOpen: boolean;
  inspectorWidthPx: number;
  inspectorTab: InspectorTab;
  /** 全局 ⌘K 快捷指令面板开关 */
  commandPaletteOpen: boolean;
  /** 历史会话与记忆抽屉 */
  historyDrawerOpen: boolean;
  /** 设置弹窗开关与当前页签 */
  settingsModalOpen: boolean;
  settingsTab: SettingsTab;
  /** 当前预览的附件 */
  previewAttachment: Attachment | null;
  /** 全局/输入框思考强度调度模式：自适应或手动锁定档位 */
  thinkingMode: ThinkingMode;
  /** 左侧空间工具栏是否处于展开状态 */
  leftRailExpanded: boolean;
  /** 成本感知分层模型路由策略与候选池摘要 */
  routingPolicy: ModelRoutingPolicy;
  routingPool: RoutingPoolSummary | null;
  /** 本地智能代理 / 中转程序扫描快照 */
  localRelaySnapshot: LocalRelaySnapshot | null;
  scanningLocalRelays: boolean;
  /** 是否正在重新扫描本机 CLI */
  scanningAgents: boolean;
  /** 是否正在刷新各智能体模型额度 */
  refreshingQuotas: boolean;
  /** CLI 安装终端日志缓存 */
  cliInstallLogs: Record<string, string>;
  /** 各线程 PTY 输出累积缓冲 */
  ptyBuffers: Record<string, string>;
  /** 皇冠主控当前是否处于实时流式响应/规划输出中 */
  supervisorStreaming: boolean;
  /** 待插入输入框的 @Agent 快捷内容 */
  pendingMentionInsert: string | null;

  // 核心初始化与连接
  bootstrap: () => Promise<void>;
  connectWs: () => void;
  sendWsEvent: (event: WsClientEvent) => void;
  subscribePty: (threadId: string, listener: PtyListener) => () => void;
  clearError: () => void;
  setError: (msg: string) => void;

  // 视图与界面交互状态
  setViewMode: (mode: ViewMode) => void;
  openStageFloat: (mode?: ViewMode, displayMode?: StageDisplayMode) => void;
  toggleStageFloat: (mode: ViewMode) => void;
  closeStageFloat: () => void;
  setStageDisplayMode: (mode: StageDisplayMode) => void;
  setStageDockedWidthPercent: (percent: number) => void;
  toggleStageFloatMaximized: () => void;
  setThemeMode: (mode: ThemeMode) => void;
  syncSystemTheme: () => void;
  setStageHeightMode: (mode: StageHeightMode) => void;
  setStageCustomHeightPx: (px: number | null) => void;
  setInspectorOpen: (open: boolean) => void;
  setInspectorWidthPx: (px: number) => void;
  setInspectorTab: (tab: InspectorTab) => void;
  toggleInspector: () => void;
  setCommandPaletteOpen: (open: boolean) => void;
  toggleCommandPalette: () => void;
  setHistoryDrawerOpen: (open: boolean) => void;
  openSettings: (tab?: SettingsTab) => void;
  closeSettings: () => void;
  setSettingsTab: (tab: SettingsTab) => void;
  setPreviewAttachment: (att: Attachment | null) => void;
  setThinkingMode: (mode: ThinkingMode) => void;
  setLeftRailExpanded: (expanded: boolean, persist?: boolean) => void;
  toggleLeftRail: () => void;
  selectThread: (
    threadId: string | null,
    manual?: boolean,
    openInspector?: boolean,
    targetTab?: InspectorTab,
  ) => void;
  setSelectedRunId: (runId: string | 'latest' | 'all') => void;
  requestInsertMention: (agentName: string) => void;
  consumePendingMention: () => void;

  // 会话与协同指令动作
  createSession: (payload?: CreateSessionRequest) => Promise<void>;
  planFocus: string | null;
  switchSession: (sessionId: string, deliveryFocus?: string, planFocus?: string) => Promise<void>;
  updateActiveSession: (payload: UpdateSessionRequest) => Promise<void>;
  sendMessage: (payload: SendMessageRequest) => Promise<void>;
  uploadAttachment: (file: File) => Promise<Attachment>;
  /** Resolves to why the user has to confirm again, when what was shown on the card (`shown`) does not hold any more. */
  approvePlan: (planId: string, messageId?: string, editedTasks?: ProposedTask[], revisionCount?: number, dispatchSelection?: DispatchSelection, teamChoice?:TeamChoice, shown?: string) => Promise<{ headline: string; why: string } | undefined>;
  /** Whether the kernel took it; when not, the banner says why. */
  revisePlan: (planId: string, feedback: string, messageId?: string) => Promise<boolean>;
  cancelPlan: (planId: string, messageId?: string, reason?: string) => Promise<void>;
  stopAll: () => Promise<void>;
  /** Whether the kernel took it. `sayHere` gets the reason first: true when it says it itself, then the bar under the top bar does not. */
  interveneThread: (threadId: string, payload: InterveneThreadRequest, sayHere?: (failure: UiError) => boolean) => Promise<InterveneThreadResponse | null>;

  // 系统管理动作（扫描、刷新额度、CLI 安装、Skill、Provider、自定义成员、记忆）
  scanAgents: () => Promise<void>;
  refreshAgentQuotas: () => Promise<void>;
  installCli: (cliId: string) => Promise<void>;
  upsertSkill: (payload: UpsertSkillRequest) => Promise<SkillItem>;
  deleteSkill: (skillId: string) => Promise<void>;
  importSkill: (payload: ImportSkillRequest) => Promise<SkillItem>;
  upsertProvider: (payload: UpsertProviderRequest) => Promise<void>;
  deleteProvider: (providerId: string) => Promise<void>;
  upsertCustomAgent: (payload: CreateCustomAgentRequest) => Promise<void>;
  deleteCustomAgent: (agentId: string) => Promise<void>;
  upsertMemory: (payload: UpsertMemoryRequest) => Promise<ProjectMemory>;
  deleteMemory: (memoryId: string) => Promise<void>;
  /** What went wrong; what is shown then is worked out from what this page last knew. */
  refreshRoutingPolicy: () => Promise<UiError | null>;
  updateRoutingPolicy: (patch: UpdateModelRoutingPolicyRequest) => Promise<ModelRoutingPolicy>;
  simulateRoutingPolicy: (override?: UpdateModelRoutingPolicyRequest) => Promise<{
    report: RoutingSimulationReport;
    policy: ModelRoutingPolicy;
    pool: RoutingPoolSummary;
    /** Worked out here: the kernel did not answer or does not serve this route. */
    estimated?: true;
    /** Why local estimation was used: kernel unreachable/5xx vs older kernel without the route (404/501). */
    estimateReason?: 'unreachable' | 'unsupported';
  }>;
  refreshLocalRelays: (forceScan?: boolean) => Promise<LocalRelaySnapshot | null>;
  importLocalRelay: (payload: ImportLocalRelayRequest) => Promise<void>;
  setCliModelOverride: (agentId: string, modelId: string | null) => Promise<void>;
  handleWsEvent: (event: WsServerEvent) => void;
}

/** 从 SessionDetail 应用至 store 切片（同步裁剪旧会话 PTY 缓冲） */
function applySessionDetail(
  detail: SessionDetail,
): {
  activeSession: SessionSummary;
  messages: ChatMessage[];
  history?: SessionDetail['history'];
  threads: ThreadNode[];
  memories: ProjectMemory[];
  selectedThreadId: string | null;
  ptyBuffers: Record<string, string>;
} {
  const nextBuffers = prunePtyBuffersForSession(detail);
  return {
    activeSession: detail.session,
    messages: detail.messages,
    history: detail.history,
    threads: detail.threads,
    memories: detail.memories,
    selectedThreadId: pickMostActiveThread(detail.threads),
    ptyBuffers: nextBuffers,
  };
}

/** Error banner state for a failed action: 「<动作>失败：<原因>」 plus the next step and the original text. */
/** For a typed 「确认方案」: what the one card that waits shows. With none or more than one the words are about nothing. */
function cardInFront(session: SessionSummary, messages: ChatMessage[]): { shown?: string } {
  const [card, another] = messages.filter((m) => m.type === 'PLAN_APPROVAL_CARD' && m.planPayload?.status === 'PENDING' && !m.planPayload.heldTurn);
  if (!card?.planPayload || another) return {};
  const { shown } = folderLookup.get(cardKey(session.workspacePath, session.id, card.planPayload, card.id));
  return shown ? { shown } : {};
}

/** A due sentence that waits to be started comes as a plan card, and is none. */
const isHeldTurn = (messages: ChatMessage[], planId: string) => messages.some((m) => m.planPayload?.planId === planId && m.planPayload.heldTurn);

function failed(action: ActionId, err: unknown): Pick<OfficeStoreState, 'errorBanner' | 'errorDetail'> {
  const error = describeFailure(action, err);
  return { errorBanner: error.headline, errorDetail: error };
}

// After a change that was made, the lists are read again. Not getting them is no failure of the change: whoever asked
// must not be told that nothing was deleted or saved when it was. What the kernel's answer holds has to do then.

async function providerLists(answer: unknown): Promise<Partial<Pick<OfficeStoreState, 'providers' | 'customAgents'>>> {
  const fresh = await apiClient.listProviders().catch(() => null);
  const { providers, customAgents } = (fresh ?? answer ?? {}) as Partial<Pick<OfficeStoreState, 'providers' | 'customAgents'>>;
  return { ...(Array.isArray(providers) && { providers }), ...(Array.isArray(customAgents) && { customAgents }) };
}

async function skillsWith(saved: SkillItem, known: SkillItem[]): Promise<SkillItem[]> {
  return apiClient.listSkills().catch(() => (known.some((k) => k.id === saved.id) ? known.map((k) => (k.id === saved.id ? saved : k)) : [...known, saved]));
}

export const useOfficeStore = create<OfficeStoreState>((set, get, store) => ({
  ...createRecoverySlice(set, get, store),
  ...createRunPlacesSlice(set, get, store),
  ...createSessionRenameSlice<OfficeStoreState>(apiClient)(set, get, store),
  ...createDeleteUndoSlice(set, get, store),
  bootstrapped: false,
  planFocus: null,
  loading: false,
  wsStatus: 'disconnected',
  errorBanner: null,
  errorDetail: null,

  activeSession: null,
  sessions: [],
  messages: [],
  flowEvents: [],
  threads: [],
  agents: [],
  cliStore: [],
  skills: [],
  providers: [],
  customAgents: [],
  memories: [],
  workspacePath: '',

  selectedThreadId: null,
  selectedRunId: 'latest',
  manualThreadLock: false,
  viewMode: '2d',
  stageFloatOpen: false,
  stageDisplayMode: 'docked',
  stageDockedWidthPercent: 56,
  stageFloatMaximized: false,
  themeMode: initialThemeMode,
  resolvedTheme: initialResolvedTheme,
  stageHeightMode: 'standard',
  stageCustomHeightPx: null,
  inspectorOpen: false,
  inspectorWidthPx: 460,
  inspectorTab: 'terminal',
  commandPaletteOpen: false,
  historyDrawerOpen: false,
  settingsModalOpen: false,
  settingsTab: 'providers',
  previewAttachment: null,
  thinkingMode: readInitialThinkingMode(),
  leftRailExpanded: readInitialLeftRailExpanded(),
  routingPolicy: readInitialRoutingPolicy(),
  routingPool: null,
  localRelaySnapshot: null,
  scanningLocalRelays: false,
  scanningAgents: false,
  refreshingQuotas: false,
  cliInstallLogs: {},
  ptyBuffers: {},
  supervisorStreaming: false,
  pendingMentionInsert: null,

  clearError: () => set({ errorBanner: null, errorDetail: null }),
  setError: (msg) => set({ errorBanner: msg, errorDetail: null }),

  bootstrap: async () => {
    set({ loading: true, errorBanner: null });
    try {
      const data = await apiClient.bootstrap();
      get().resetRecoveries();
      // A rename still in flight keeps its new title over the list the kernel sent (sessionRename.ts).
      data.sessions = get().absorbSessionList(data.sessions);
      data.activeSession.session = get().absorbSessionUpdate(data.activeSession.session);
      const sessionPatch = applySessionDetail(data.activeSession);
      const nextPolicy = data.routingPolicy ?? get().routingPolicy;
      const nextPool =
        data.routingPool ??
        summarizeRoutingPool({
          supervisorAgentId: data.activeSession.session.supervisorAgentId,
          agents: data.agents,
          providers: data.providers,
          policy: nextPolicy,
        });
      if (data.routingPolicy) {
        saveLocalRoutingPolicy(data.routingPolicy);
      }
      set({
        bootstrapped: true,
        loading: false,
        sessions: withoutPending(data.sessions, get().pendingDeletes),
        agents: data.agents,
        cliStore: data.cliStore,
        skills: data.skills,
        providers: data.providers,
        customAgents: data.customAgents,
        workspacePath: data.workspacePath || data.activeSession.session.workspacePath,
        routingPolicy: nextPolicy,
        routingPool: nextPool,
        manualThreadLock: false,
        ...sessionPatch,
      });

      get().restoreInterruptedDeletes(data.sessions);
      if (get().wsStatus === 'connected') void get().refreshRecoveries();
      // 确保连接 WS 并订阅当前会话
      get().connectWs();
      get().sendWsEvent({
        type: 'SUBSCRIBE_SESSION',
        sessionId: data.activeSession.session.id,
      });
    } catch (err) {
      set({
        loading: false,
        ...failed('bootstrap', err),
      });
    }
  },

  connectWs: () => {
    if (
      wsInstance &&
      (wsInstance.readyState === WebSocket.OPEN || wsInstance.readyState === WebSocket.CONNECTING)
    ) {
      return;
    }

    if (wsReconnectTimer !== null) {
      window.clearTimeout(wsReconnectTimer);
      wsReconnectTimer = null;
    }

    const protocol = window.location.protocol === 'https:' ? 'wss:' : 'ws:';
    const wsUrl = `${protocol}//${window.location.host}/ws`;
    set({ wsStatus: 'connecting' });

    const ws = connectKernelSocket(wsUrl);
    wsInstance = ws;

    ws.onopen = () => {
      if (wsInstance !== ws) return;
      const resume = wsAttempt > 0;
      wsAttempt = 0;
      // Told on the screen before the user agrees to anything (OtherKernel.tsx).
      kernelVersion.matches().catch(() => {});
      void useWorktreeLeftovers.getState().onConnected();
      set({ wsStatus: 'connected' });
      const activeId = get().activeSession?.id;
      if (activeId) {
        const history = get().history;
        const timeline = resume && history ? {
          end: viewingPast(history) ? history.ids.at(-1) : undefined,
          known: history.versions,
        } : undefined;
        ws.send(JSON.stringify({ type: 'SUBSCRIBE_SESSION', sessionId: activeId, resume, timeline }));
        void get().refreshRecoveries();
      }
      if (wsHeartbeatTimer !== null) {
        window.clearInterval(wsHeartbeatTimer);
      }
      wsHeartbeatTimer = window.setInterval(() => {
        if (ws.readyState === WebSocket.OPEN) {
          const sid = get().activeSession?.id;
          if (sid) {
            ws.send(JSON.stringify({ type: 'SUBSCRIBE_SESSION', sessionId: sid }));
          }
        }
      }, 25_000);
    };

    ws.onmessage = (evt) => {
      if (wsInstance !== ws) return;
      try {
        const parsed = JSON.parse(String(evt.data)) as WsServerEvent;
        get().handleWsEvent(parsed);
      } catch {
        // 忽略非 JSON 心跳或格式异常帧
      }
    };

    ws.onclose = () => {
      if (wsInstance !== ws) return;
      kernelVersion.forget();
      get().resetRecoveries();
      if (wsHeartbeatTimer !== null) {
        window.clearInterval(wsHeartbeatTimer);
        wsHeartbeatTimer = null;
      }
      set({ wsStatus: 'disconnected' });
      wsInstance = null;
      const delay = Math.min(5000, 1000 * Math.pow(1.5, wsAttempt));
      wsAttempt += 1;
      wsReconnectTimer = window.setTimeout(() => {
        get().connectWs();
      }, delay);
    };

    ws.onerror = () => {
      ws.close();
    };
  },

  sendWsEvent: (event) => {
    if (wsInstance && wsInstance.readyState === WebSocket.OPEN) {
      wsInstance.send(JSON.stringify(event));
    }
  },

  subscribePty: (threadId, listener) => {
    let setForThread = ptyListeners.get(threadId);
    if (!setForThread) {
      setForThread = new Set();
      ptyListeners.set(threadId, setForThread);
    }
    setForThread.add(listener);
    return () => {
      const current = ptyListeners.get(threadId);
      if (!current) return;
      current.delete(listener);
      if (current.size === 0) {
        ptyListeners.delete(threadId);
      }
    };
  },

  handleWsEvent: (event) => {
    if (routeWorldEvent(event)) return;
    if (event.type === 'LOCAL_PROJECT_UPDATED') {
      folderLookup.projectChanged(event);
      useLocalFolders.getState().receive(event);
      return;
    }
    if (event.type === 'LOCAL_COPY_PROGRESS') {
      useCopyProgress.getState().receive(event);
      return;
    }
    if (event.type === 'WORKTREE_LEFTOVERS_UPDATED') {
      void useWorktreeLeftovers.getState().onSignal();
      return;
    }
    if (routeOrgEvent(event)) return;
    if (routeScheduleEvent(event)) return;
    if (routeSettledInput(event)) return;
    const state = get();
    if (shouldRefreshWorkbenchForWsEvent(event)) {
      refreshBoardSoon();
    }
    switch (event.type) {
      case 'SESSION_RESUMED': {
        if (event.sessionId !== state.activeSession?.id) break;
        const detail = event.detail;
        if (detail) detail.session = state.absorbSessionUpdate(detail.session);
        if (!detail || detail.session.id !== event.sessionId) {
          set({errorBanner:'重连后找不到原对话，请切换对话。'});
          break;
        }
        if (event.order && detail.history) {
          const restored = restoreWindow(state.messages, detail.messages, event.order);
          if (!restored) {
            void state.turnPage('latest');
            break;
          }
          detail.messages = restored;
        }
        const keepFocus = detail.threads.some(t=>t.id===state.selectedThreadId);
        const changed = detail.session.workspacePath !== state.workspacePath;
        if (changed) state.resetRecoveries();
        const patch = applySessionDetail(detail);
        set({
          ...patch,
          workspacePath:detail.session.workspacePath,
          sessions:state.sessions.map(s=>s.id===event.sessionId ? detail.session : s),
          selectedThreadId:keepFocus ? state.selectedThreadId : patch.selectedThreadId,
          manualThreadLock:keepFocus && state.manualThreadLock,
          supervisorStreaming:detail.messages.some(m=>m.streaming),
        });
        if (changed) void get().refreshRecoveries();
        break;
      }
      case 'SESSION_UPDATED': {
        const updated = state.absorbSessionUpdate(event.session);
        // Waiting to be deleted: keep it hidden, but restore the latest version on undo.
        if (state.pendingDeletes.some((p) => p.session.id === updated.id)) {
          set({ pendingDeletes: state.pendingDeletes.map((p) => (p.session.id === updated.id ? { ...p, session: updated } : p)) });
          break;
        }
        const exists = state.sessions.some((s) => s.id === updated.id);
        const sessions = exists
          ? state.sessions.map((s) => (s.id === updated.id ? updated : s))
          : [updated, ...state.sessions];
        const isCurrent = state.activeSession?.id === updated.id;
        if (isCurrent && updated.workspacePath !== state.activeSession?.workspacePath) state.resetRecoveries();
        set({
          sessions,
          activeSession: isCurrent ? updated : state.activeSession,
          workspacePath: isCurrent ? updated.workspacePath : state.workspacePath,
        });
        if (shouldRefreshRecoveryForWsEvent(event, { activeSessionId: state.activeSession?.id })) {
          state.scheduleRecoveryRefresh();
        }
        break;
      }

      case 'MESSAGE_ADDED': {
        if (event.message.sessionId !== state.activeSession?.id) break;
        const duplicateMessage = state.messages.some((m) => m.id === event.message.id);
        if (duplicateMessage) break;
        set(liveWindow(state, event.message, true));
        if (shouldRefreshRecoveryForWsEvent(event, { activeSessionId: state.activeSession?.id, duplicateMessage })) {
          state.scheduleRecoveryRefresh();
        }
        break;
      }

      case 'MESSAGE_UPDATED': {
        if (event.message.sessionId !== state.activeSession?.id) break;
        const incomingMsg: ChatMessage = {
          ...event.message,
          streaming: Boolean(event.message.streaming),
        };
        const windowPatch = liveWindow(state, incomingMsg, false);
        const endedSupervisorStream =
          state.supervisorStreaming &&
          !incomingMsg.streaming &&
          (incomingMsg.type === 'EXECUTION_FEEDBACK' ||
            incomingMsg.type === 'PLAN_APPROVAL_CARD' ||
            incomingMsg.type === 'SUPERVISOR_PLAN');
        set({
          ...windowPatch,
          ...(endedSupervisorStream ? { supervisorStreaming: false } : {}),
        });
        if (shouldRefreshRecoveryForWsEvent(event, { activeSessionId: state.activeSession?.id })) {
          state.scheduleRecoveryRefresh();
        }
        break;
      }

      case 'MESSAGE_STREAM_DELTA': {
        if (event.sessionId !== state.activeSession?.id) break;
        const idx = state.messages.findIndex((m) => m.id === event.messageId);
        if (idx === -1) break;
        const prev = state.messages[idx];
        const nextContent =
          event.content !== undefined ? event.content : `${prev.content}${event.delta}`;
        if (nextContent === prev.content && prev.streaming) break;
        set(liveWindow(state, { ...prev, content: nextContent, streaming: true }, false));
        break;
      }

      case 'THREAD_HANDOFF':
      case 'BATCH_REVIEW_UPDATED':
        if (shouldRefreshRecoveryForWsEvent(event, { activeSessionId: state.activeSession?.id })) {
          state.scheduleRecoveryRefresh();
        }
        set({ flowEvents: recordFlowEvent(state.flowEvents, event) });
        break;

      case 'THREAD_UPDATED': {
        if (event.thread.sessionId !== state.activeSession?.id) break;
        const prevThread = state.threads.find((t) => t.id === event.thread.id);
        const incoming = withRun(event.thread, prevThread);
        if (shouldRefreshRecoveryForWsEvent(event, { activeSessionId: state.activeSession?.id, threadStatusChanged: prevThread?.status !== incoming.status })) {
          state.scheduleRecoveryRefresh();
          if (unplaced(incoming)) state.askForRuns();
        }
        const exists = Boolean(prevThread);
        const threads = applyThreadUpdated(state.threads, incoming);

        const prevBuf = livePtyBuffers.get(incoming.id) ?? state.ptyBuffers[incoming.id] ?? '';
        let nextBuffers = state.ptyBuffers;
        if (incoming.logSnapshot && incoming.logSnapshot.length > prevBuf.length) {
          const delta = incoming.logSnapshot.startsWith(prevBuf)
            ? incoming.logSnapshot.slice(prevBuf.length)
            : '';
          writeLivePtyBuffer(incoming.id, incoming.logSnapshot, state.selectedThreadId);
          nextBuffers = snapshotLivePtyBuffers();
          if (delta) {
            const listeners = ptyListeners.get(incoming.id);
            if (listeners) {
              listeners.forEach((fn) => fn(delta));
            }
          }
        }

        const isActiveStatus =
          incoming.status === 'DISPATCHING' ||
          incoming.status === 'RUNNING' ||
          incoming.status === 'REVIEWING' ||
          incoming.status === 'REWORKING';
        const isNewlyCreatedActive = !exists && isActiveStatus;
        const justStartedRunning =
          exists &&
          prevThread?.status !== incoming.status &&
          (incoming.status === 'DISPATCHING' || incoming.status === 'RUNNING');

        // 新任务开始执行时：自动解锁焦点、选中最新轮次，但不抢开右侧监视栏
        let nextSelected = state.selectedThreadId;
        let nextManualLock = state.manualThreadLock;
        let nextSelectedRunId = state.selectedRunId;

        if (isNewlyCreatedActive || justStartedRunning) {
          nextSelected = incoming.id;
          nextManualLock = false;
          nextSelectedRunId = 'latest';
        } else if (!state.manualThreadLock || !nextSelected) {
          nextSelected = pickMostActiveThread(threads);
        } else {
          const currentSelected = threads.find((t) => t.id === nextSelected);
          if (!currentSelected) {
            nextSelected = pickMostActiveThread(threads);
          }
        }

        set({
          threads,
          ptyBuffers: nextBuffers,
          selectedThreadId: nextSelected,
          manualThreadLock: nextManualLock,
          selectedRunId: nextSelectedRunId,
        });
        break;
      }

      case 'PTY_DATA': {
        const { threadId, data, reset, sessionId } = event;
        if (sessionId && state.activeSession?.id && sessionId !== state.activeSession.id) {
          break;
        }
        // 推送给已挂载的 xterm 实例（同步 60fps 零延迟）
        const listeners = ptyListeners.get(threadId);
        if (listeners) {
          listeners.forEach((fn) => fn(data, reset ? { reset: true } : undefined));
        }

        // 模块级累积缓冲区 + LRU 淘汰，避免逐 token 拷贝大对象触发高频 GC
        const prev = reset ? '' : (livePtyBuffers.get(threadId) ?? state.ptyBuffers[threadId] ?? '');
        writeLivePtyBuffer(threadId, prev + data, state.selectedThreadId);

        const latest = extractLatestLine(data);
        if (latest && threadId !== SUPERVISOR_STREAM_THREAD_ID) {
          pendingPtyLatestLines.set(threadId, latest);
        }

        let nextSupervisorStreaming = state.supervisorStreaming;
        let nextSelected = state.selectedThreadId;
        if (threadId === SUPERVISOR_STREAM_THREAD_ID) {
          nextSupervisorStreaming = reset
            ? true
            : data.includes('[主控流式输出完成]')
              ? false
              : true;
          if (reset) {
            const lockedThread =
              state.manualThreadLock && state.selectedThreadId
                ? state.threads.find((t) => t.id === state.selectedThreadId)
                : null;
            const lockedRunning =
              lockedThread &&
              (lockedThread.status === 'RUNNING' ||
                lockedThread.status === 'DISPATCHING' ||
                lockedThread.status === 'REWORKING' ||
                lockedThread.status === 'REVIEWING');
            if (!lockedRunning) {
              nextSelected = SUPERVISOR_STREAM_THREAD_ID;
            }
          }
        }

        const immediateStateChange =
          Boolean(reset) ||
          nextSupervisorStreaming !== state.supervisorStreaming ||
          nextSelected !== state.selectedThreadId;

        const commitPtyFlush = () => {
          ptyFlushTimer = null;
          const pendingMap = new Map(pendingPtyLatestLines);
          pendingPtyLatestLines.clear();
          const cur = get();
          let nextThreads = cur.threads;
          if (pendingMap.size > 0) {
            let changed = false;
            nextThreads = cur.threads.map((t) => {
              const line = pendingMap.get(t.id);
              if (line && line !== t.latestLine) {
                changed = true;
                return { ...t, latestLine: line };
              }
              return t;
            });
            if (!changed) nextThreads = cur.threads;
          }
          set({
            ptyBuffers: snapshotLivePtyBuffers(),
            threads: nextThreads,
          });
        };

        if (immediateStateChange) {
          if (ptyFlushTimer !== null) {
            window.clearTimeout(ptyFlushTimer);
            ptyFlushTimer = null;
          }
          const pendingMap = new Map(pendingPtyLatestLines);
          pendingPtyLatestLines.clear();
          let nextThreads = state.threads;
          if (pendingMap.size > 0) {
            nextThreads = state.threads.map((t) => {
              const line = pendingMap.get(t.id);
              return line && line !== t.latestLine ? { ...t, latestLine: line } : t;
            });
          }
          set({
            ptyBuffers: snapshotLivePtyBuffers(),
            supervisorStreaming: nextSupervisorStreaming,
            selectedThreadId: nextSelected,
            threads: nextThreads,
          });
        } else if (ptyFlushTimer === null) {
          ptyFlushTimer = window.setTimeout(commitPtyFlush, PTY_STORE_FLUSH_MS);
        }
        break;
      }

      case 'CLI_INSTALL_PROGRESS': {
        const p = event.payload;
        set({
          cliStore: state.cliStore.map((item) =>
            item.id === p.cliId
              ? {
                  ...item,
                  installing: p.status === 'STARTING' || p.status === 'INSTALLING',
                  installProgress: p.progress,
                  installed: p.status === 'COMPLETED' ? true : item.installed,
                  executablePath: p.executablePath ?? item.executablePath,
                }
              : item,
          ),
          cliInstallLogs: {
            ...state.cliInstallLogs,
            [p.cliId]: p.error ? `错误：${p.error}` : p.logLine,
          },
        });
        break;
      }

      case 'AGENTS_UPDATED': {
        set({
          agents: event.agents.map(a => ({ ...a, isSupervisor: a.id === state.activeSession?.supervisorAgentId })),
          cliStore: event.cliStore,
        });
        break;
      }

      case 'MEMORY_ADDED': {
        const mem = event.memory;
        if (mem.workspacePath !== state.activeSession?.workspacePath) break;
        const exists = state.memories.some((m) => m.id === mem.id);
        const memories = (
          exists
            ? state.memories.map((m) => (m.id === mem.id ? mem : m))
            : [mem, ...state.memories]
        ).sort((a, b) => {
          const pinDiff = Number(Boolean(b.pinned)) - Number(Boolean(a.pinned));
          return pinDiff !== 0 ? pinDiff : b.updatedAt - a.updatedAt;
        });
        set({ memories });
        break;
      }

      case 'SKILLS_UPDATED': {
        set({ skills: event.skills });
        break;
      }

      case 'PROVIDERS_UPDATED': {
        const nextPool = summarizeRoutingPool({
          supervisorAgentId: state.activeSession?.supervisorAgentId ?? 'claude',
          agents: state.agents,
          providers: event.providers,
          policy: state.routingPolicy,
        });
        set({
          providers: event.providers,
          customAgents: event.customAgents,
          routingPool: nextPool,
        });
        break;
      }

      case 'ROUTING_POLICY_UPDATED': {
        saveLocalRoutingPolicy(event.policy);
        set({
          routingPolicy: event.policy,
          routingPool: event.pool,
        });
        break;
      }

      case 'ERROR': {
        if (event.sessionId && event.sessionId !== state.activeSession?.id) break;
        set({ errorBanner: event.message });
        break;
      }
    }
  },

  setViewMode: (viewMode) => set({ viewMode }),
  openStageFloat: (mode, displayMode) =>
    set((s) => ({
      stageFloatOpen: true,
      viewMode: mode ?? s.viewMode,
      stageDisplayMode: displayMode ?? (s.stageFloatOpen ? s.stageDisplayMode : 'docked'),
      ...(displayMode === 'docked' ? { stageFloatMaximized: false } : {}),
    })),
  toggleStageFloat: (mode) =>
    set((s) => {
      if (!s.stageFloatOpen) {
        return {
          stageFloatOpen: true,
          viewMode: mode,
          stageDisplayMode: 'docked',
          stageFloatMaximized: false,
        };
      }
      if (s.viewMode !== mode) {
        return { viewMode: mode };
      }
      if (s.stageDisplayMode === 'docked') {
        return {
          stageDisplayMode: 'floating',
          stageFloatMaximized: false,
        };
      }
      return {
        stageFloatOpen: false,
        stageDisplayMode: 'docked',
        stageFloatMaximized: false,
      };
    }),
  closeStageFloat: () =>
    set({
      stageFloatOpen: false,
      stageDisplayMode: 'docked',
      stageFloatMaximized: false,
    }),
  setStageDisplayMode: (stageDisplayMode) =>
    set({
      stageDisplayMode,
      ...(stageDisplayMode === 'docked' ? { stageFloatMaximized: false } : {}),
    }),
  setStageDockedWidthPercent: (percent) =>
    set({
      stageDockedWidthPercent: Math.min(74, Math.max(32, Math.round(percent * 10) / 10)),
    }),
  toggleStageFloatMaximized: () =>
    set((s) => ({ stageFloatMaximized: !s.stageFloatMaximized })),
  setThemeMode: (themeMode) => {
    try {
      window.localStorage.setItem('ao.theme.mode', themeMode);
    } catch {
      // ignore
    }
    const resolvedTheme = resolveTheme(themeMode);
    applyThemeToDocument(resolvedTheme);
    set({ themeMode, resolvedTheme });
  },
  syncSystemTheme: () => {
    const mode = get().themeMode;
    const resolvedTheme = resolveTheme(mode);
    applyThemeToDocument(resolvedTheme);
    if (resolvedTheme !== get().resolvedTheme) {
      set({ resolvedTheme });
    }
  },
  setStageHeightMode: (stageHeightMode) =>
    set({ stageHeightMode, stageCustomHeightPx: null }),
  setStageCustomHeightPx: (stageCustomHeightPx) => set({ stageCustomHeightPx }),
  setInspectorOpen: (inspectorOpen) => set({ inspectorOpen }),
  setInspectorWidthPx: (inspectorWidthPx) =>
    set({ inspectorWidthPx: Math.min(620, Math.max(360, Math.round(inspectorWidthPx))) }),
  setInspectorTab: (inspectorTab) => set({ inspectorTab }),
  toggleInspector: () => set((s) => ({ inspectorOpen: !s.inspectorOpen })),
  setCommandPaletteOpen: (commandPaletteOpen) => set({ commandPaletteOpen }),
  toggleCommandPalette: () => set((s) => ({ commandPaletteOpen: !s.commandPaletteOpen })),
  setHistoryDrawerOpen: (historyDrawerOpen) => set({ historyDrawerOpen }),
  openSettings: (tab) =>
    set((s) => ({
      settingsModalOpen: true,
      settingsTab: tab ?? s.settingsTab,
    })),
  closeSettings: () => set({ settingsModalOpen: false }),
  setSettingsTab: (settingsTab) => set({ settingsTab }),
  setPreviewAttachment: (previewAttachment) => set({ previewAttachment }),
  setThinkingMode: (thinkingMode) => {
    try {
      window.localStorage.setItem('ao.thinking.mode', thinkingMode);
    } catch {
      // ignore
    }
    set({ thinkingMode });
  },
  setLeftRailExpanded: (leftRailExpanded, persist = true) => {
    if (persist) {
      try {
        window.localStorage.setItem('ao.leftRail.expanded', String(leftRailExpanded));
      } catch {
        // ignore
      }
    }
    set({ leftRailExpanded });
  },
  toggleLeftRail: () => {
    const next = !get().leftRailExpanded;
    try {
      window.localStorage.setItem('ao.leftRail.expanded', String(next));
    } catch {
      // ignore
    }
    set({ leftRailExpanded: next });
  },

  selectThread: (threadId, manual = true, openInspector = true, targetTab) =>
    set((s) => ({
      selectedThreadId: threadId,
      manualThreadLock: manual && threadId !== null,
      inspectorOpen: threadId !== null && openInspector ? true : s.inspectorOpen,
      inspectorTab:
        targetTab ?? (threadId !== s.selectedThreadId ? 'terminal' : s.inspectorTab),
    })),

  setSelectedRunId: (selectedRunId) => set({ selectedRunId }),

  requestInsertMention: (agentName) => set({ pendingMentionInsert: agentName }),
  consumePendingMention: () => set({ pendingMentionInsert: null }),

  createSession: async (payload) => {
    // Clicked again before the first one is there: that one is it. A caller that needs one of its own passes a payload.
    if (!payload && newConversation && newConversation === sessionRequest) return;
    const request = ++sessionRequest;
    if (!payload) newConversation = request;
    try {
      const res = await apiClient.createSession({
        workspacePath: get().workspacePath || undefined,
        supervisorAgentId: get().activeSession?.supervisorAgentId,
        requirePlanApproval: get().activeSession?.requirePlanApproval ?? true,
        ...payload,
      });

      let detail: SessionDetail;
      if ('messages' in res) {
        detail = res;
      } else {
        detail = await apiClient.getSession(res.session.id);
      }

      if (request !== sessionRequest) return;
      const sessions = [
        detail.session,
        ...get().sessions.filter((s) => s.id !== detail.session.id),
      ];
      get().resetRecoveries();
      const patch = applySessionDetail(detail);
      const agents = get().agents.map(a => ({ ...a, isSupervisor: a.id === detail.session.supervisorAgentId }));
      set({
        previewAttachment: null, pendingMentionInsert: null,
        supervisorStreaming: detail.messages.some(m => m.streaming), agents,
        routingPool: summarizeRoutingPool({ supervisorAgentId: detail.session.supervisorAgentId,
          agents, providers: get().providers, policy: get().routingPolicy }),
        sessions,
        manualThreadLock: false,
        selectedRunId: 'latest',
        planFocus: null,
        historyDrawerOpen: false,
        errorBanner: null,
        workspacePath: detail.session.workspacePath,
        ...patch,
      });
      void updateBoard({ type: 'focus', sessionId: detail.session.id });
      get().sendWsEvent({ type: 'SUBSCRIBE_SESSION', sessionId: detail.session.id });
      void get().refreshRecoveries();
    } catch (err) {
      if (request !== sessionRequest) return;
      set(failed('createSession', err));
    } finally {
      if (newConversation === request) newConversation = 0;
    }
  },

  turnPage: async direction => {
    const { history, activeSession } = get();
    if (!history || !activeSession) return;
    const id = activeSession.id;
    const request = ++pageRequest;
    const epoch = sessionRequest;
    const cursor = direction === 'older' ? { before: history.ids[0] }
      : direction === 'newer' ? { after: history.ids.at(-1) } : {};
    const current = () => request === pageRequest && epoch === sessionRequest && get().activeSession?.id === id;
    try {
      // Never overwrite a more recent live change with a late HTTP response.
      for (let attempt = 0; attempt < 3; attempt++) {
        const before = get().messages;
        const meta = get().history;
        const snapshot = await apiClient.timeline(id, cursor);
        if (!current() || snapshot.sessionId !== id) return;
        // Streaming tokens alone don't invalidate a page; carry the latest chunks across.
        if (get().messages !== before && get().messages.some((m, i) => m !== before[i] && !m.streaming)) continue;
        if (meta?.total !== get().history?.total || before.length !== get().messages.length) continue;
        set(carryStreams(get().messages, snapshot.messages, snapshot.history));
        return;
      }
      throw new Error('消息正在更新，请再试一次');
    } catch (err) {
      if (current()) set(failed('turnPage', err));
    }
  },

  switchSession: async (sessionId, deliveryFocus, planFocus) => {
    const request = ++sessionRequest;
    try {
      const detail = await apiClient.getSession(sessionId);
      if (request !== sessionRequest) return;
      get().resetRecoveries();
      const patch = applySessionDetail(detail);
      const agents = get().agents.map(a => ({ ...a, isSupervisor: a.id === detail.session.supervisorAgentId }));
      set({
        previewAttachment: null, pendingMentionInsert: null,
        supervisorStreaming: detail.messages.some(m => m.streaming), agents,
        routingPool: summarizeRoutingPool({ supervisorAgentId: detail.session.supervisorAgentId,
          agents, providers: get().providers, policy: get().routingPolicy }),
        manualThreadLock: false,
        selectedRunId: deliveryFocus ?? 'latest',
        deliveryFocus: deliveryFocus ?? null,
        planFocus: planFocus ?? null,
        historyDrawerOpen: false,
        errorBanner: null,
        workspacePath: detail.session.workspacePath,
        ...patch,
      });
      void updateBoard({ type: 'focus', sessionId });
      get().sendWsEvent({ type: 'SUBSCRIBE_SESSION', sessionId });
      void get().refreshRecoveries();
    } catch (err) {
      if (request !== sessionRequest) return;
      set(failed('switchSession', err));
    }
  },

  updateActiveSession: async (payload) => {
    const active = get().activeSession;
    if (!active) return;
    try {
      const updated = get().absorbSessionUpdate(await apiClient.updateSession(active.id, payload));
      if (get().activeSession?.id !== active.id) return;
      if (updated.workspacePath !== get().activeSession?.workspacePath) get().resetRecoveries();
      set((s) => ({
        activeSession: updated,
        workspacePath: updated.workspacePath,
        sessions: s.sessions.map((item) => (item.id === updated.id ? updated : item)),
      }));
      get().scheduleRecoveryRefresh();
    } catch (err) {
      set(failed('updateSession', err));
    }
  },

  sendMessage: async (payload) => {
    const active = get().activeSession;
    if (!active) return;
    set({ manualThreadLock: false, selectedRunId: 'latest' });
    try {
      await apiClient.sendMessage(active.id, {
        ...payload,
        thinkingMode: payload.thinkingMode ?? get().thinkingMode,
        ...cardInFront(active, get().messages),
      });
    } catch (err) {
      if (get().activeSession?.id === active.id) set(failed('sendMessage', err));
      throw err;
    }
  },

  uploadAttachment: async (file) => {
    const active = get().activeSession;
    if (!active) throw new Error('当前没有打开的对话');
    const res = await apiClient.uploadAttachment(active.id, file);
    return res.attachment;
  },

  approvePlan: async (planId, messageId, editedTasks, revisionCount, dispatchSelection, teamChoice, shown) => {
    const active = get().activeSession;
    if (!active) return;
    set({ manualThreadLock: false, selectedRunId: 'latest' });
    try {
      await apiClient.approvePlan(active.id, { planId, messageId, editedTasks, revisionCount, dispatchSelection, teamChoice, shown });
    } catch (err) {
      const again = asksAgain(err);
      if (again) {
        // The card says it. It asks for the rest itself; the plan comes with the session's messages.
        const fresh = await apiClient.getSession(active.id).then((d) => d.messages.find((m) => m.id === messageId), () => undefined);
        if (fresh) set((s) => ({ messages: s.messages.map((m) => (m.id === fresh.id ? fresh : m)) }));
        return again;
      }
      set(failed(isHeldTurn(get().messages, planId) ? 'startHeldTurn' : 'approvePlan', err));
    }
  },

  revisePlan: async (planId, feedback, messageId) => {
    const active = get().activeSession;
    if (!active) return false;
    try {
      await apiClient.revisePlan(active.id, { planId, feedback, messageId });
      return true;
    } catch (err) {
      set(failed('revisePlan', err));
      return false;
    }
  },

  cancelPlan: async (planId, messageId, reason) => {
    const active = get().activeSession;
    if (!active) return;
    try {
      await apiClient.cancelPlan(active.id, { planId, messageId, reason });
    } catch (err) {
      set(failed(isHeldTurn(get().messages, planId) ? 'dropHeldTurn' : 'cancelPlan', err));
    }
  },

  stopAll: async () => {
    const active = get().activeSession;
    if (!active) return;
    try {
      await apiClient.stopAll(active.id);
    } catch (err) {
      set(failed('stopAll', err));
    }
  },

  interveneThread: async (threadId, payload, sayHere) => {
    // Every answer about a line says which run of the member is at work. It is news only while the page still has the run
    // that it sent: what the page was told since is newer.
    const hear = (memberRun: string | undefined) => {
      if (payload.action !== 'input') return;
      hearAnswer(threadId, payload.memberRun, memberRun);
      const known = get().threads.find((t) => t.id === threadId);
      if (!known || known.memberRun !== payload.memberRun || known.memberRun === memberRun) return;
      set({ threads: get().threads.map((t) => (t === known ? { ...t, memberRun } : t)) });
    };
    try {
      const answer = await apiClient.interveneThread(threadId, payload);
      if (answer.thread) hear(answer.thread.memberRun);
      return answer;
    } catch (err) {
      if (err instanceof KernelError && err.memberRun) hear(err.memberRun);
      const failure = describeFailure(payload.action === 'input' ? 'inject' : 'intervene', err);
      if (!sayHere?.(failure)) set({ errorBanner: failure.headline, errorDetail: failure });
      return null;
    }
  },

  scanAgents: async () => {
    set({ scanningAgents: true });
    try {
      const res = await apiClient.scanAgents();
      set({
        agents: res.agents,
        cliStore: res.cliStore,
        scanningAgents: false,
      });
    } catch (err) {
      set({
        scanningAgents: false,
        ...failed('scanAgents', err),
      });
    }
  },

  refreshAgentQuotas: async () => {
    if (get().refreshingQuotas) return;
    set({ refreshingQuotas: true });
    try {
      const res = await apiClient.refreshAgentQuotas();
      if (Array.isArray(res?.agents)) {
        set({ agents: res.agents, refreshingQuotas: false });
      } else {
        const scanRes = await apiClient.scanAgents().catch(() => null);
        set((s) => ({
          agents: scanRes ? scanRes.agents : s.agents,
          cliStore: scanRes ? scanRes.cliStore : s.cliStore,
          refreshingQuotas: false,
        }));
      }
    } catch (err) {
      // 兼容旧版未重启动的内核（404），降级重新扫描而不弹出错误横幅；其余失败要说：屏上还是原来的数字
      const missing = err instanceof KernelError && err.status === 404;
      try {
        const scanRes = await apiClient.scanAgents();
        set({
          agents: scanRes.agents,
          cliStore: scanRes.cliStore,
          refreshingQuotas: false,
          ...(missing ? {} : failed('refreshUsage', err)),
        });
      } catch {
        set({ refreshingQuotas: false, ...failed('refreshUsage', err) });
      }
    }
  },

  installCli: async (cliId) => {
    set((s) => ({
      cliStore: s.cliStore.map((item) =>
        item.id === cliId ? { ...item, installing: true, installProgress: 2 } : item,
      ),
      cliInstallLogs: {
        ...s.cliInstallLogs,
        [cliId]: '正在初始化安装终端…',
      },
    }));
    try {
      await apiClient.installCli(cliId);
    } catch (err) {
      set((s) => ({
        cliStore: s.cliStore.map((item) =>
          item.id === cliId ? { ...item, installing: false } : item,
        ),
        ...failed('installCli', err),
      }));
    }
  },

  upsertSkill: async (payload) => {
    const saved = await apiClient.upsertSkill(payload);
    set({ skills: await skillsWith(saved, get().skills) });
    return saved;
  },

  deleteSkill: async (skillId) => {
    await apiClient.deleteSkill(skillId);
    set((s) => ({ skills: s.skills.filter((sk) => sk.id !== skillId) }));
  },

  importSkill: async (payload) => {
    const imported = await apiClient.importSkill(payload);
    set({ skills: await skillsWith(imported, get().skills) });
    return imported;
  },

  upsertProvider: async (payload) => {
    set(await providerLists(await apiClient.upsertProvider(payload)));
  },

  deleteProvider: async (providerId) => {
    const lists = await providerLists(await apiClient.deleteProvider(providerId));
    set((s) => ({ providers: s.providers.filter((p) => p.id !== providerId), ...lists }));
  },

  upsertCustomAgent: async (payload) => {
    const done = await apiClient.upsertCustomAgent(payload);
    const [lists, scanData] = await Promise.all([providerLists(done), apiClient.scanAgents().catch(() => null)]);
    set((s) => ({ ...lists, agents: scanData ? scanData.agents : s.agents }));
  },

  deleteCustomAgent: async (agentId) => {
    const done = await apiClient.deleteCustomAgent(agentId);
    const [lists, scanData] = await Promise.all([providerLists(done), apiClient.scanAgents().catch(() => null)]);
    set((s) => ({
      customAgents: s.customAgents.filter((a) => a.id !== agentId),
      ...lists,
      agents: scanData ? scanData.agents : s.agents,
    }));
  },

  upsertMemory: async (payload) => {
    const res = await apiClient.upsertMemory(payload);
    if (get().activeSession?.workspacePath === payload.workspacePath) set({ memories: res.memories });
    return res.memory;
  },

  deleteMemory: async (memoryId) => {
    await apiClient.deleteMemory(memoryId);
    set((s) => ({ memories: s.memories.filter((m) => m.id !== memoryId) }));
  },

  refreshRoutingPolicy: async () => {
    try {
      const res = await apiClient.getRoutingPolicy();
      saveLocalRoutingPolicy(res.policy);
      set({ routingPolicy: res.policy, routingPool: res.pool });
      return null;
    } catch (err) {
      const s = get();
      const pool = summarizeRoutingPool({
        supervisorAgentId: s.activeSession?.supervisorAgentId ?? 'claude',
        agents: s.agents,
        providers: s.providers,
        policy: s.routingPolicy,
      });
      set({ routingPool: pool });
      return describeFailure('refreshPool', err);
    }
  },

  updateRoutingPolicy: async (patch) => {
    // Only a confirmed save may change the policy shown here; failures propagate to the caller.
    const res = await apiClient.updateRoutingPolicy(patch);
    saveLocalRoutingPolicy(res.policy);
    set({ routingPolicy: res.policy, routingPool: res.pool });
    return res.policy;
  },

  simulateRoutingPolicy: async (override) => {
    try {
      return await apiClient.simulateRoutingPolicy(
        override ? { policy: override } : undefined,
      );
    } catch (err) {
      // Any HTTP refusal with a business error code (SUPERVISOR_NOT_PERMITTED, ORG_NO_WORKERS,
      // ORG_UNREADABLE, ORG_NOT_READ, or any other coded 4xx) is an explicit answer from the kernel
      // and must surface honestly instead of being masked by a local estimate.
      if (err instanceof KernelError && err.kind === 'http' && typeof err.code === 'string' && err.code.trim().length > 0) {
        throw err;
      }
      const estimateReason: 'unreachable' | 'unsupported' =
        err instanceof KernelError && err.kind === 'http' && (err.status === 404 || err.status === 501)
          ? 'unsupported'
          : 'unreachable';
      const s = get();
      const effective: ModelRoutingPolicy = override
        ? { ...s.routingPolicy, ...override, updatedAt: Date.now() }
        : s.routingPolicy;
      const supervisorId = s.activeSession?.supervisorAgentId ?? 'claude';
      const pool = summarizeRoutingPool({
        supervisorAgentId: supervisorId,
        agents: s.agents,
        providers: s.providers,
        policy: effective,
      });
      const report = simulateWorkerRoutingCascade({
        supervisorAgentId: supervisorId,
        agents: s.agents,
        providers: s.providers,
        policy: effective,
      });
      return { report, policy: effective, pool, estimated: true, estimateReason };
    }
  },

  refreshLocalRelays: async (forceScan = false) => {
    set({ scanningLocalRelays: true });
    try {
      const snapshot = forceScan
        ? await apiClient.scanLocalRelays()
        : await apiClient.getLocalRelays();
      set({ localRelaySnapshot: snapshot, scanningLocalRelays: false });
      return snapshot;
    } catch (err) {
      set({
        scanningLocalRelays: false,
        ...failed('scanRelays', err),
      });
      return null;
    }
  },

  importLocalRelay: async (payload) => {
    const res = await apiClient.importLocalRelay(payload);
    saveLocalRoutingPolicy(res.routingPolicy);
    set({
      providers: res.providers,
      routingPolicy: res.routingPolicy,
      routingPool: res.routingPool,
      localRelaySnapshot: res.snapshot,
    });
  },

  setCliModelOverride: async (agentId, modelId) => {
    const res = await apiClient.setCliModelOverride({ agentId, modelId });
    set({
      agents: res.agents,
      routingPool: res.pool,
      localRelaySnapshot: res.snapshot,
    });
  },
}));

useOfficeStore.subscribe(({ threads }, before) => { if (threads !== before.threads) hearThreads(threads); });
