import type { SessionSummary, UpdateSessionRequest } from '@agent-office/shared';
import type { StateCreator } from 'zustand';
import { ACTION_LABELS, describeFailure, type UiError } from '../api/errors.ts';

/** 会话标题上限（world-rulings 第 10 条）：按 Unicode 字符（码点）数，和内核一致；超限内核回 400 INVALID_SESSION。 */
export const SESSION_TITLE_MAX = 100;

export type SessionTitleCheck = { ok: true; title: string } | { ok: false; reason: string };

const CONTROL = /\p{Cc}/u;

/** 界面侧先拦一道：去掉首尾空白后 1–100 字、不含控制字符（换行、制表符等）。内核仍然会再查一遍。 */
export function checkSessionTitle(raw: string): SessionTitleCheck {
  const title = raw.trim();
  if (!title) return { ok: false, reason: '标题不能是空的' };
  if (CONTROL.test(title)) return { ok: false, reason: '标题里不能有换行、制表符这类控制字符' };
  const length = [...title].length;
  if (length > SESSION_TITLE_MAX) return { ok: false, reason: `标题最多 ${SESSION_TITLE_MAX} 个字，现在是 ${length} 个` };
  return { ok: true, title };
}

/** 哪个入口正在就地编辑：同一时刻只有一个输入框。 */
export type RenameSurface = 'header' | 'rail' | 'drawer';

/**
 * “正在某个入口改名”的记录已经没有输入框可对应了：那个入口收起了（抽屉关了），或者那条对话已经不在列表里。
 * 输入框这时是直接被卸掉的，不经过回车、Esc 或失焦，记录得由入口自己收掉（world-rulings：留给 P1 的第一条）。
 */
export function renameOutlives(
  renaming: { sessionId: string; surface: RenameSurface } | null,
  surface: RenameSurface,
  shown: boolean,
  sessionIds: readonly string[],
): boolean {
  if (!renaming || renaming.surface !== surface) return false;
  return !shown || !sessionIds.includes(renaming.sessionId);
}

interface PendingRename {
  /** 本次请求的序号；同一会话连续改两次时，只有最新的那次决定界面上的标题。 */
  token: number;
  /** 乐观显示的新标题。 */
  optimistic: string;
  /** 内核那边最后一次确认的标题：失败时回滚到它。改名期间收到推送也会更新它。 */
  confirmed: string;
}

export interface SessionRenameSlice {
  renaming: { sessionId: string; surface: RenameSurface } | null;
  renamePending: Record<string, PendingRename>;
  /** 给读屏播报用：每次保存成功或失败换一个 seq。 */
  renameStatus: { kind: 'saved' | 'failed'; text: string; seq: number } | null;
  startRename: (sessionId: string, surface: RenameSurface) => void;
  stopRename: () => void;
  /** 改任意会话（不必是当前打开的）的标题。乐观更新，失败回滚并提示。返回是否保存成功。 */
  renameSession: (sessionId: string, rawTitle: string) => Promise<boolean>;
  /** 收到内核推来的会话（WS 推送、别的接口的返回）时先过一遍：改名还没回来时保留正在显示的新标题。 */
  absorbSessionUpdate: (session: SessionSummary) => SessionSummary;
  /**
   * 整表重新拉取（启动、重连后的 bootstrap）时用：每一条都像推送一样过一遍，改名还没回来的那几条保留新标题，
   * 并记下内核现在的标题（world-rulings：留给 P1 的第二条）。
   */
  absorbSessionList: (sessions: SessionSummary[]) => SessionSummary[];
}

/** 挂这个切片的 store 至少要有这几样。 */
export interface RenameHost extends SessionRenameSlice {
  sessions: SessionSummary[];
  activeSession: SessionSummary | null;
  errorBanner: string | null;
  errorDetail: UiError | null;
  /** 等待删除（可撤销）的对话：改名的结果也要落到暂存的那份上，撤销后标题才是对的。 */
  pendingDeletes?: Array<{ session: SessionSummary }>;
}

export interface RenameApi {
  updateSession: (sessionId: string, payload: UpdateSessionRequest) => Promise<SessionSummary>;
}

function retitle<T extends RenameHost>(state: T, id: string, change: (s: SessionSummary) => SessionSummary): Partial<T> {
  const next = {
    sessions: state.sessions.map((s) => (s.id === id ? change(s) : s)),
    activeSession: state.activeSession?.id === id ? change(state.activeSession) : state.activeSession,
  } as Partial<T>;
  if (state.pendingDeletes?.some((p) => p.session.id === id)) {
    (next as Partial<RenameHost>).pendingDeletes = state.pendingDeletes.map((p) => (p.session.id === id ? { ...p, session: change(p.session) } : p));
  }
  return next;
}

function without(pending: Record<string, PendingRename>, id: string): Record<string, PendingRename> {
  const next = { ...pending };
  delete next[id];
  return next;
}

export function createSessionRenameSlice<T extends RenameHost>(api: RenameApi): StateCreator<T, [], [], SessionRenameSlice> {
  return (set, get) => {
    let counter = 0;
    let statusSeq = 0;
    const announce = (kind: 'saved' | 'failed', text: string) =>
      set({ renameStatus: { kind, text, seq: ++statusSeq } } as Partial<T>);

    return {
      renaming: null,
      renamePending: {},
      renameStatus: null,

      startRename: (sessionId, surface) => set({ renaming: { sessionId, surface } } as Partial<T>),
      stopRename: () => set({ renaming: null } as Partial<T>),

      absorbSessionUpdate: (session) => {
        const pending = get().renamePending[session.id];
        if (!pending) return session;
        set({ renamePending: { ...get().renamePending, [session.id]: { ...pending, confirmed: session.title } } } as Partial<T>);
        return { ...session, title: pending.optimistic };
      },

      absorbSessionList: (sessions) => {
        const pendingNow = get().renamePending;
        if (!sessions.some((s) => pendingNow[s.id])) return sessions;
        const pending = { ...pendingNow };
        const out = sessions.map((s) => {
          const p = pending[s.id];
          if (!p) return s;
          pending[s.id] = { ...p, confirmed: s.title };
          return { ...s, title: p.optimistic };
        });
        set({ renamePending: pending } as Partial<T>);
        return out;
      },

      renameSession: async (sessionId, rawTitle) => {
        const check = checkSessionTitle(rawTitle);
        if (!check.ok) {
          const error: UiError = {
            headline: `${ACTION_LABELS.renameSession}失败：${check.reason}`,
            hint: '标题没有改。去掉换行等字符、控制在 100 字以内后再试。',
            raw: '',
            known: true,
            report: false,
            unsure: false,
          };
          set({ errorBanner: error.headline, errorDetail: error } as Partial<T>);
          announce('failed', error.headline);
          return false;
        }
        const { title } = check;
        const state = get();
        const current = state.sessions.find((s) => s.id === sessionId) ??
          (state.activeSession?.id === sessionId ? state.activeSession : undefined) ??
          state.pendingDeletes?.find((p) => p.session.id === sessionId)?.session;
        if (!current) return false;
        const before = state.renamePending[sessionId];
        if (!before && current.title === title) return true;

        const token = ++counter;
        set({
          ...retitle(state, sessionId, (s) => ({ ...s, title })),
          renamePending: { ...state.renamePending, [sessionId]: { token, optimistic: title, confirmed: before ? before.confirmed : current.title } },
        } as Partial<T>);

        try {
          const saved = await api.updateSession(sessionId, { title });
          const now = get();
          const pending = now.renamePending[sessionId];
          if (pending && pending.token !== token) {
            // 后面又改了一次：界面继续显示更新的那个，只记下内核已确认的标题。
            set({ renamePending: { ...now.renamePending, [sessionId]: { ...pending, confirmed: saved.title } } } as Partial<T>);
            return true;
          }
          set({
            ...retitle(now, sessionId, (s) => ({ ...s, title: saved.title, updatedAt: Math.max(s.updatedAt, saved.updatedAt) })),
            renamePending: without(now.renamePending, sessionId),
          } as Partial<T>);
          announce('saved', `已改名为「${saved.title}」`);
          return true;
        } catch (err) {
          const now = get();
          const pending = now.renamePending[sessionId];
          // 后面又改了一次：那次的结果说了算，这里不回滚也不提示。
          if (!pending || pending.token !== token) return false;
          const failure = describeFailure('renameSession', err);
          const error: UiError = { ...failure, hint: `标题已恢复为「${pending.confirmed || '未命名对话'}」。${failure.hint}` };
          set({
            ...retitle(now, sessionId, (s) => ({ ...s, title: pending.confirmed })),
            renamePending: without(now.renamePending, sessionId),
            errorBanner: error.headline,
            errorDetail: error,
          } as Partial<T>);
          announce('failed', error.headline);
          return false;
        }
      },
    };
  };
}
