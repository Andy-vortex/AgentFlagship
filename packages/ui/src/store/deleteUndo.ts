import type { SessionHasWork, SessionSummary } from '@agent-office/shared';
import type { StateCreator } from 'zustand';
import { apiClient } from '../api/client';
import { describeFailure, KernelError, type UiError } from '../api/errors';
import { forgetDraft } from './composerDraft';
import { refreshBoardSoon } from './workbench';
import type { OfficeStoreState } from './useOfficeStore';

/**
 * Deleting a conversation in the kernel is immediate and cannot be undone (DELETE /api/sessions/:id drops the
 * row, the uploads and the worktrees). Undo therefore lives here: the row disappears from the list at once,
 * and the real request is only sent when the undo window ends.
 *
 * Rules, in order of priority:
 * - Never delete something the user may still want: closing or reloading the window inside the undo window
 *   sends nothing. The id is kept in localStorage and the next start asks whether to finish the deletion.
 * - Never let the user believe it is gone when it is not: if the request fails, the row comes back and the
 *   error says so. If the outcome is unknown (no response), the kernel is asked once more before deciding, and goes on
 *   being asked for a while: it may be deleting still. What of the members stays is told whenever it is known to be gone.
 *   While the kernel says that it is deleting, the row stays away and the toast says so: there is nothing to undo, and
 *   nobody is asked whether to delete.
 * - Never delete work of the members without a word: the kernel refuses and tells what they left (SESSION_HAS_WORK).
 *   The row comes back and a dialog asks (DeleteConversationDialog.tsx). A yes deletes again, undoable as before, with
 *   the digest of what was shown; if that changed meanwhile, the kernel refuses again and the dialog shows the new list.
 */
export const UNDO_DELETE_MS = 5000;
/** After the user leaves the toast, at least this long remains to reach 「撤销」 again. */
export const UNDO_RESUME_MIN_MS = 2000;
/**
 * A delete without an answer within this time is treated as 「unknown」 and re-checked. The kernel answers when the
 * members' folders are gone, and it looks through them for up to 30 s before.
 * Measured on Windows: 5 members with 10,000 files each took up to 14 s, 20 members up to 26 s, 40 members 51 s.
 */
export const DELETE_REQUEST_TIMEOUT_MS = 120_000;
/** After an unknown outcome the kernel is asked again so often, and so many times. */
export const RECHECK_DELETE_MS = 10_000;
export const RECHECK_DELETE_TIMES = 30;
/** So often in a row without an answer, while it was deleting, and nobody knows any more. */
const SILENT_TIMES = 3;
export const PENDING_DELETES_KEY = 'ao.pendingDeletes';

export interface PendingDelete {
  session: SessionSummary;
  /** Where the row was, to put it back in the same place. */
  index: number;
  /** epoch ms when the request will be sent; ignored while paused. */
  deadline: number;
  /** Set while the toast is hovered or focused: ms left when paused. */
  pausedLeft?: number;
  /** The request is in flight; too late to undo. */
  committing?: boolean;
  /** No answer came, or another request was first, and the kernel says that it is deleting. */
  following?: boolean;
  /** The last time it was asked, the kernel did not answer. */
  silent?: boolean;
  wasActive: boolean;
  /** The conversation the screen moved to when the deleted one was open. */
  fallbackId?: string;
  /** The user agreed to losing what the members left: digest of the list that was shown. */
  discard?: string;
}

/** Not deleted: the members left something, and the user has not said what is to happen with it. */
export interface DeleteQuestion {
  id: string;
  title: string;
  left: SessionHasWork;
}

/** Deleted; this of the members is still there. */
export interface DeletedLeft {
  id: string;
  title: string;
  stays: string[];
}

export interface InterruptedDelete {
  id: string;
  title: string;
}

/** `sent`: the request went out, and no answer had come when the window closed. */
interface Stored extends InterruptedDelete {
  sent?: true;
}

/** What the kernel says of a conversation that was to go; `gone`: what of its members stays. */
type Known = { gone: string[] } | 'deleting' | 'kept' | 'unknown';

export interface DeleteUndoSlice {
  pendingDeletes: PendingDelete[];
  /** Deletes that were waiting when the window closed last time; the conversations still exist. */
  interruptedDeletes: InterruptedDelete[];
  /** Oldest first; one is asked at a time. */
  deleteQuestions: DeleteQuestion[];
  deletedLeft: DeletedLeft[];
  /** Hide the conversation now and delete it after UNDO_DELETE_MS unless undone. `discard`: see PendingDelete. */
  deleteSession: (sessionId: string, discard?: string) => Promise<void>;
  /** The answer to a question: delete what was shown with it, or keep the conversation. */
  answerDelete: (sessionId: string, agreed: boolean) => void;
  dismissDeletedLeft: (sessionId: string) => void;
  undoDelete: (sessionId: string) => void;
  /** Send the request now (end of the undo window). */
  commitDelete: (sessionId: string) => Promise<void>;
  /** Stop the clock while the user is on the toast; restart it when they leave. */
  holdDeletes: (held: boolean) => void;
  /** Bootstrap: read leftovers from the last window, keep only those the kernel still has. */
  restoreInterruptedDeletes: (existing: SessionSummary[]) => void;
  finishInterruptedDeletes: () => void;
  keepInterruptedDeletes: () => void;
}

function storage(): Storage | null {
  try {
    return (globalThis as { localStorage?: Storage }).localStorage ?? null;
  } catch {
    return null;
  }
}

function readStored(): Stored[] {
  try {
    const raw = storage()?.getItem(PENDING_DELETES_KEY);
    const parsed: unknown = raw ? JSON.parse(raw) : [];
    if (!Array.isArray(parsed)) return [];
    return parsed.flatMap((item) => item && typeof item === 'object' && typeof (item as InterruptedDelete).id === 'string'
      ? [{ id: (item as Stored).id, title: String((item as Stored).title ?? ''), ...((item as Stored).sent === true ? { sent: true as const } : {}) }] : []);
  } catch {
    return [];
  }
}

function writeStored(items: Stored[]) {
  try {
    const s = storage();
    if (!s) return;
    if (items.length) s.setItem(PENDING_DELETES_KEY, JSON.stringify(items));
    else s.removeItem(PENDING_DELETES_KEY);
  } catch {
    // Without storage a closed window simply keeps the conversation, which is the safe outcome.
  }
}

function remember(entry: Stored) {
  writeStored([...readStored().filter((i) => i.id !== entry.id), entry]);
}

function forget(id: string) {
  writeStored(readStored().filter((i) => i.id !== id));
}

/** From a `SESSION_NOT_FOUND`: what the members left, and whether that is all. */
function whatStays(gone: KernelError): string[] {
  const unsure = gone.leftUnsure && `没能确认成员的文件夹是不是都删掉了：${gone.leftUnsure}。以残留清单（数据目录里的 worktree-leftovers.json）为准`;
  return [...(gone.left ?? []), ...(unsure ? [unsure] : [])];
}

const titleOf = (s: SessionSummary) => s.title || '未命名对话';

export const createDeleteUndoSlice: StateCreator<OfficeStoreState, [], [], DeleteUndoSlice> = (set, get) => {
  // One timer per conversation; the token makes a late or stale timer a no-op instead of an early delete.
  const timers = new Map<string, { handle: ReturnType<typeof setTimeout>; token: number }>();
  let tokens = 0;
  let held = false;

  const cancel = (id: string) => {
    const timer = timers.get(id);
    if (timer) clearTimeout(timer.handle);
    timers.delete(id);
  };
  const schedule = (id: string, ms: number) => {
    cancel(id);
    const token = ++tokens;
    const handle = globalThis.setTimeout(() => {
      if (timers.get(id)?.token !== token) return;
      timers.delete(id);
      void get().commitDelete(id);
    }, ms);
    timers.set(id, { handle, token });
  };
  const patch = (id: string, change: Partial<PendingDelete>) =>
    set((s) => ({ pendingDeletes: s.pendingDeletes.map((p) => (p.session.id === id ? { ...p, ...change } : p)) }));
  const drop = (id: string) => set((s) => ({ pendingDeletes: s.pendingDeletes.filter((p) => p.session.id !== id) }));

  /** Put the row back where it was. */
  const restore = (entry: PendingDelete) => {
    set((s) => {
      if (s.sessions.some((x) => x.id === entry.session.id)) return {};
      const sessions = [...s.sessions];
      sessions.splice(Math.min(entry.index, sessions.length), 0, entry.session);
      return { sessions };
    });
  };

  /** Back to the conversation only if the screen is still where the delete sent it. */
  const backTo = (entry: PendingDelete) => {
    if (entry.wasActive && entry.fallbackId && get().activeSession?.id === entry.fallbackId) void get().switchSession(entry.session.id);
  };

  const fail = (error: UiError) => set({ errorBanner: error.headline, errorDetail: error });

  /** After a confirmed delete, leave the deleted conversation if it is still on screen. */
  const leaveIfOpen = async (id: string) => {
    if (get().activeSession?.id !== id) return;
    const next = get().sessions.find((s) => s.id !== id);
    if (next) await get().switchSession(next.id);
    else await get().createSession({});
  };

  /** No answer: ask the kernel what became of the conversation. */
  const ask = async (id: string): Promise<Known> => {
    try {
      const deleting = await apiClient.isBeingDeleted(id);
      return deleting === undefined ? 'unknown' : deleting ? 'deleting' : 'kept';
    } catch (err) {
      return err instanceof KernelError && err.code === 'SESSION_NOT_FOUND' ? { gone: whatStays(err) } : 'unknown';
    }
  };

  const tellLeft = (id: string, title: string, stays: string[]) => {
    if (stays.length) set((s) => ({ deletedLeft: [...s.deletedLeft.filter((d) => d.id !== id), { id, title, stays }] }));
  };

  /** The conversation is gone: so are its row and its question, and what stays is told. */
  const finish = async (id: string, title: string, stays: string[]) => {
    drop(id);
    forget(id);
    set((s) => ({ sessions: s.sessions.filter((x) => x.id !== id), deleteQuestions: s.deleteQuestions.filter((q) => q.id !== id) }));
    tellLeft(id, title, stays);
    forgetDraft(id);
    refreshBoardSoon();
    await leaveIfOpen(id);
  };

  const later = (run: () => void) => {
    // A test must not wait for it.
    (globalThis.setTimeout(run, RECHECK_DELETE_MS) as { unref?: () => void }).unref?.();
  };

  /** Its row is back, and it may go after all. */
  const recheck = (id: string, title: string, times = RECHECK_DELETE_TIMES) => later(async () => {
    const waiting = () => get().pendingDeletes.some((p) => p.session.id === id);
    if (waiting()) return;
    const known = await ask(id);
    if (waiting()) return;
    if (typeof known === 'object') await finish(id, title, known.gone);
    else if (known === 'deleting') {
      const index = get().sessions.findIndex((s) => s.id === id);
      if (index >= 0) follow({ session: get().sessions[index], index, deadline: 0, wasActive: false });
    } else if (times > 1) recheck(id, title, times - 1);
  });

  /** The kernel deletes it: nothing to undo or to ask, until it says what came of it. */
  const follow = (entry: PendingDelete) => {
    const id = entry.session.id;
    const following = { ...entry, committing: true, following: true };
    set((s) => ({
      sessions: s.sessions.filter((x) => x.id !== id),
      pendingDeletes: s.pendingDeletes.some((p) => p.session.id === id) ? s.pendingDeletes.map((p) => (p.session.id === id ? following : p)) : [...s.pendingDeletes, following],
      deleteQuestions: s.deleteQuestions.filter((q) => q.id !== id),
    }));
    const look = (silent: number) => later(async () => {
      const current = () => get().pendingDeletes.find((p) => p.session.id === id && p.following);
      if (!current()) return;
      const known = await ask(id);
      const now = current();
      if (!now) return;
      if (typeof known === 'object') return void await finish(id, titleOf(now.session), known.gone);
      patch(id, { silent: known === 'unknown' });
      if (known === 'deleting') return look(0);
      if (known === 'unknown' && silent + 1 < SILENT_TIMES) return look(silent + 1);
      drop(id);
      forget(id);
      restore(now);
      if (known === 'unknown') return unanswered(now, undefined);
      fail({
        headline: '删除对话失败：本地服务没有删掉它',
        hint: '对话还在，已放回列表。有的成员文件夹可能已经删了；是哪些、为什么没删完，在日志里（搜 WORKTREE）。可以再删一次，会从头看一遍再问你。',
        raw: 'GET /api/sessions/{id} · deleting: false',
        known: true, report: false, unsure: false,
      });
    });
    look(0);
  };

  /** The window closed before the answer came. */
  const resume = async ({ id, title }: Stored, session?: SessionSummary) => {
    const known = await ask(id);
    if (get().pendingDeletes.some((p) => p.session.id === id)) return;
    if (typeof known === 'object') return finish(id, title || '未命名对话', known.gone);
    if (!session) return;
    if (known === 'deleting') {
      remember({ id, title, sent: true });
      return follow({ session, index: Math.max(get().sessions.findIndex((s) => s.id === id), 0), deadline: 0, wasActive: false });
    }
    if (known === 'unknown') return recheck(id, titleOf(session));
    remember({ id, title });
    set((s) => ({ interruptedDeletes: [...s.interruptedDeletes.filter((i) => i.id !== id), { id, title: titleOf(session) }] }));
  };

  /** Nobody knows whether it was deleted: the row is back, and the kernel is asked again. */
  const unanswered = (entry: PendingDelete, failure: unknown) => {
    recheck(entry.session.id, titleOf(entry.session));
    const error = describeFailure('deleteSession', failure ?? new Error('no answer'));
    fail({
      ...error,
      hint: `没能确认是否已经删除，对话先放回列表；连接恢复后刷新页面，以列表为准。要是它后来删掉了，成员留下的文件夹记在残留清单（数据目录里的 worktree-leftovers.json）。${error.hint}`,
    });
  };

  return {
    pendingDeletes: [],
    interruptedDeletes: [],
    deleteQuestions: [],
    deletedLeft: [],

    answerDelete: (id, agreed) => {
      const question = get().deleteQuestions.find((q) => q.id === id);
      if (!question) return;
      set((s) => ({ deleteQuestions: s.deleteQuestions.filter((q) => q.id !== id) }));
      if (agreed) void get().deleteSession(id, question.left.seen);
    },

    dismissDeletedLeft: (id) => set((s) => ({ deletedLeft: s.deletedLeft.filter((d) => d.id !== id) })),

    deleteSession: async (id, discard) => {
      const state = get();
      if (state.pendingDeletes.some((p) => p.session.id === id)) return;
      const index = state.sessions.findIndex((s) => s.id === id);
      const session = index >= 0 ? state.sessions[index] : state.activeSession?.id === id ? state.activeSession : null;
      if (!session) return;
      const wasActive = state.activeSession?.id === id;
      const remaining = state.sessions.filter((s) => s.id !== id);
      const entry: PendingDelete = { session, index: Math.max(index, 0), deadline: Date.now() + UNDO_DELETE_MS, wasActive, discard };
      if (held) entry.pausedLeft = UNDO_DELETE_MS;
      set((s) => ({
        sessions: remaining,
        pendingDeletes: [...s.pendingDeletes, entry],
        interruptedDeletes: s.interruptedDeletes.filter((i) => i.id !== id),
        // Asked again from the start: an older question about it is answered by this.
        deleteQuestions: s.deleteQuestions.filter((q) => q.id !== id),
      }));
      remember({ id, title: titleOf(session) });
      if (!held) schedule(id, UNDO_DELETE_MS);
      if (wasActive) {
        if (remaining.length > 0) await get().switchSession(remaining[0].id);
        else await get().createSession({});
        const fallbackId = get().activeSession?.id;
        if (fallbackId && fallbackId !== id) patch(id, { fallbackId });
      }
    },

    undoDelete: (id) => {
      const entry = get().pendingDeletes.find((p) => p.session.id === id);
      if (!entry || entry.committing) return;
      cancel(id);
      drop(id);
      forget(id);
      restore(entry);
      backTo(entry);
    },

    commitDelete: async (id) => {
      const entry = get().pendingDeletes.find((p) => p.session.id === id);
      if (!entry || entry.committing) return;
      cancel(id);
      patch(id, { committing: true });
      const title = titleOf(entry.session);
      remember({ id, title, sent: true });
      let known: Known;
      let failure: unknown;
      let answered = true;
      try {
        const signal = typeof AbortSignal.timeout === 'function' ? AbortSignal.timeout(DELETE_REQUEST_TIMEOUT_MS) : undefined;
        known = { gone: (await apiClient.deleteSession(id, signal, entry.discard)).stays ?? [] };
      } catch (err) {
        failure = err;
        const code = err instanceof KernelError && err.kind === 'http' ? err.code : null;
        if (code === 'SESSION_BEING_DELETED') known = 'deleting';
        // An HTTP answer means the kernel decided; no answer means we do not know what happened.
        else if (code !== 'SESSION_NOT_FOUND' && err instanceof KernelError && err.kind === 'http') known = 'kept';
        else {
          answered = code === 'SESSION_NOT_FOUND';
          known = await ask(id);
          if (answered && typeof known !== 'object') known = { gone: [] };
        }
      }
      const current = get().pendingDeletes.find((p) => p.session.id === id) ?? entry;
      if (known === 'deleting') return follow(current);
      if (typeof known === 'object') return finish(id, titleOf(current.session), known.gone);
      drop(id);
      forget(id);
      restore(current);
      if (failure instanceof KernelError && failure.hasWork) {
        const left = failure.hasWork;
        set((s) => ({ deleteQuestions: [...s.deleteQuestions, { id, title: titleOf(current.session), left }] }));
        backTo(current);
        return;
      }
      if (known === 'unknown') return unanswered(current, failure);
      // It may only just be on its way.
      if (!answered) recheck(id, titleOf(current.session));
      const error = describeFailure('deleteSession', failure);
      fail({
        ...error,
        hint: answered
          ? `对话没有删除，已放回列表。${error.hint}`
          : `没有等到回话。刚才又问过本地服务：对话还在，现在没有在删，已放回列表。${error.hint}`,
      });
    },

    holdDeletes: (next) => {
      if (held === next) return;
      // Nothing waiting (e.g. the pointer is on the leftover notice): do not pause a delete that comes later.
      if (next && !get().pendingDeletes.some((p) => !p.committing)) return;
      held = next;
      const now = Date.now();
      for (const p of get().pendingDeletes) {
        if (p.committing) continue;
        if (next) {
          cancel(p.session.id);
          patch(p.session.id, { pausedLeft: Math.max(0, p.deadline - now) });
        } else {
          const left = Math.max(p.pausedLeft ?? p.deadline - now, UNDO_RESUME_MIN_MS);
          patch(p.session.id, { pausedLeft: undefined, deadline: now + left });
          schedule(p.session.id, left);
        }
      }
    },

    restoreInterruptedDeletes: (existing) => {
      const waiting = new Set(get().pendingDeletes.map((p) => p.session.id));
      const ids = new Map(existing.map((s) => [s.id, s]));
      const stored = readStored();
      // Asked for when the window closed: the kernel may be deleting it still, or have done so.
      for (const item of stored.filter((i) => i.sent && !waiting.has(i.id))) void resume(item, ids.get(item.id));
      // Gone already (deleted somewhere else): nothing to say, forget it.
      const left = stored.filter((i) => !i.sent && ids.has(i.id) || waiting.has(i.id));
      if (left.length !== stored.length) writeStored(left);
      set({
        interruptedDeletes: left.filter((i) => !waiting.has(i.id)).map((i) => ({ id: i.id, title: titleOf(ids.get(i.id)!) })),
      });
    },

    finishInterruptedDeletes: () => {
      const items = get().interruptedDeletes;
      set({ interruptedDeletes: [] });
      // Same path as a fresh delete, so this one can still be undone.
      for (const item of items) void get().deleteSession(item.id);
    },

    keepInterruptedDeletes: () => {
      for (const item of get().interruptedDeletes) forget(item.id);
      set({ interruptedDeletes: [] });
    },
  };
};

/** Sessions from the kernel minus the ones waiting to be deleted. */
export function withoutPending(sessions: SessionSummary[], pending: PendingDelete[]): SessionSummary[] {
  if (!pending.length) return sessions;
  const ids = new Set(pending.map((p) => p.session.id));
  return sessions.filter((s) => !ids.has(s.id));
}
