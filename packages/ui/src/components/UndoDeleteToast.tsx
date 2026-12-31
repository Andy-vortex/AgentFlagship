import React, { useCallback, useEffect, useRef, useState } from 'react';
import { GitBranch, Trash2, Undo2 } from 'lucide-react';
import { useOfficeStore } from '../store/useOfficeStore';
import { UNDO_DELETE_MS } from '../store/deleteUndo';
import { GUARD_COOLING_CLASS, GuardLabel } from './GuardLabel';
import { oneClickPerBurst } from './oneClick.ts';
import { agreesTo, useGuardCooling, whyNot } from './pressOrigin.ts';
import { useSecondPress } from './secondPress.ts';

const SECONDS = Math.round(UNDO_DELETE_MS / 1000);

/** Until the window ends nothing is deleted at all, so 「撤销」 brings everything back; afterwards nothing does. */
const UNDO_TEXT = {
  plain: `${SECONDS} 秒后才真的删，现在撤销什么都不会少；删掉以后不能撤销。成员有没保存的成果时会先问你。`,
  discard: `${SECONDS} 秒后连同成员没保存的成果一起删，现在撤销什么都不会少；删掉以后找不回来。`,
};

/**
 * 「将删除 · 撤销」: one row per conversation waiting to be deleted (store/deleteUndo.ts).
 * The clock stops while the pointer or keyboard focus is on the toast.
 * Also tells the user about deletes the last window closed before sending, and where work of the members of a deleted
 * conversation still is.
 */
export const UndoDeleteToast: React.FC = () => {
  const pending = useOfficeStore((s) => s.pendingDeletes);
  const interrupted = useOfficeStore((s) => s.interruptedDeletes);
  const undoDelete = useOfficeStore((s) => s.undoDelete);
  const holdDeletes = useOfficeStore((s) => s.holdDeletes);
  const finish = useOfficeStore((s) => s.finishInterruptedDeletes);
  const keep = useOfficeStore((s) => s.keepInterruptedDeletes);
  const deletedLeft = useOfficeStore((s) => s.deletedLeft);
  const dismissLeft = useOfficeStore((s) => s.dismissDeletedLeft);
  const rootRef = useRef<HTMLDivElement | null>(null);
  const newest = pending.at(-1)?.session.id;
  // Focus we place ourselves must not stop the clock, or a plain click on the trash icon would never delete.
  const placingFocus = useRef(false);
  const userFocused = useRef(false);
  const [notTaken, setNotTaken] = useState<{ key: string; text: string } | null>(null);
  const interruptedShowing = interrupted.map((i) => i.id).join(',');
  const interruptedGuardName = interrupted.length > 0 ? `interrupted-delete ${interruptedShowing}` : '';
  const interruptedCooling = useGuardCooling(interruptedGuardName);
  const shownNotTaken = interrupted.length > 0 && notTaken?.key === interruptedShowing ? notTaken.text : '';
  const onInterruptedChanged = useCallback(() => setNotTaken(null), []);
  const second = useSecondPress<string>(interrupted.length > 0 ? [interruptedShowing] : [], onInterruptedChanged);

  // The delete button sat in the row that just vanished, so keyboard focus fell to the page. Hand it to 「撤销」.
  useEffect(() => {
    if (!newest) return;
    const active = document.activeElement;
    if (active && active !== document.body) return;
    placingFocus.current = true;
    try {
      rootRef.current?.querySelector<HTMLButtonElement>(`[data-undo-id="${CSS.escape(newest)}"]`)?.focus();
    } finally {
      placingFocus.current = false;
    }
  }, [newest]);

  // Nothing on screen any more: never leave the clock stopped.
  useEffect(() => {
    if (!pending.length) holdDeletes(false);
  }, [pending.length, holdDeletes]);

  // The pointer on the toast, or focus the user moved there (Tab), stops the clock. The toast itself is not a control.
  const visible = pending.length > 0 || interrupted.length > 0 || deletedLeft.length > 0;
  useEffect(() => {
    const el = rootRef.current;
    if (!el) return;
    userFocused.current = false;
    const hold = () => holdDeletes(true);
    const pointerOut = () => { if (!userFocused.current) holdDeletes(false); };
    const focusIn = () => {
      if (placingFocus.current) return;
      userFocused.current = true;
      holdDeletes(true);
    };
    const focusOut = (e: FocusEvent) => {
      if (el.contains(e.relatedTarget as Node | null)) return;
      userFocused.current = false;
      if (!el.matches(':hover')) holdDeletes(false);
    };
    el.addEventListener('pointerenter', hold);
    el.addEventListener('pointerleave', pointerOut);
    el.addEventListener('focusin', focusIn);
    el.addEventListener('focusout', focusOut);
    return () => {
      el.removeEventListener('pointerenter', hold);
      el.removeEventListener('pointerleave', pointerOut);
      el.removeEventListener('focusin', focusIn);
      el.removeEventListener('focusout', focusOut);
      // The toast goes away under the pointer (e.g. after 「保留」): pointerleave never fires, so release here.
      holdDeletes(false);
    };
  }, [visible, holdDeletes]);

  if (!visible) return null;

  return (
    <div
      ref={rootRef}
      data-testid="undo-delete-toast"
      className="fixed left-1/2 -translate-x-1/2 bottom-6 z-[60] w-[min(440px,calc(100vw-32px))] flex flex-col gap-2"
    >
      <div role="status" aria-live="polite" className="flex flex-col gap-2">
        {pending.map((p) => (
          <div
            key={p.session.id}
            data-testid="undo-delete-row"
            data-session-id={p.session.id}
            className="rounded-xl bg-ao-surface border border-ao-hairline shadow-ao-drawer px-3 py-2 flex items-center gap-2 text-ao-body text-ao-primary"
          >
            <Trash2 className="w-3.5 h-3.5 shrink-0 text-ao-muted" aria-hidden="true" />
            <span className="min-w-0 flex-1">
              <span className="block truncate" title={p.session.title || '未命名对话'}>{p.committing ? '正在删除' : '将删除'}「{p.session.title || '未命名对话'}」</span>
              {!p.committing && (
                <span data-testid="undo-delete-truth" className="block text-ao-caption text-ao-muted">
                  {p.discard ? UNDO_TEXT.discard : UNDO_TEXT.plain}
                </span>
              )}
              {p.following && (
                <span data-testid="undo-delete-following" className="block text-ao-caption text-ao-muted">{p.silent
                  ? '本地服务刚才还在删，现在问不到它，不知道删完没有。正在再问，现在拦不住。'
                  : '本地服务还在删，没有做完，现在拦不住了。做完以后，有文件夹留下的话这里会说；成员的分支不会删。'}</span>
              )}
            </span>
            {p.committing ? (
              <span className="shrink-0 text-ao-caption text-ao-muted">正在删除…</span>
            ) : (
              <button
                type="button"
                data-undo-id={p.session.id}
                data-testid="undo-delete"
                onClick={() => undoDelete(p.session.id)}
                aria-label={`撤销删除「${p.session.title || '未命名对话'}」`}
                title={`${SECONDS} 秒内可以撤销；指向这里时暂停计时`}
                className="shrink-0 h-7 px-2.5 rounded-md bg-ao-active hover:bg-ao-hover text-ao-primary font-medium flex items-center gap-1 cursor-pointer"
              >
                <Undo2 className="w-3.5 h-3.5" aria-hidden="true" />
                <span>撤销</span>
              </button>
            )}
          </div>
        ))}
      </div>
      {deletedLeft.map((d) => (
        <div
          key={d.id}
          role="status"
          data-testid="deleted-left"
          className="rounded-xl bg-ao-surface border border-ao-hairline shadow-ao-drawer px-3 py-2 text-ao-body text-ao-primary"
        >
          <p className="flex items-start gap-1.5">
            <GitBranch className="mt-0.5 w-3.5 h-3.5 shrink-0 text-ao-muted" aria-hidden="true" />
            <span className="min-w-0 break-words">「{d.title}」已经删掉。成员留下的：</span>
          </p>
          <ul className="mt-1 pl-9 max-h-32 overflow-y-auto list-disc text-ao-caption text-ao-secondary select-text">
            {d.stays.map((line) => <li key={line} className="break-all">{line}</li>)}
          </ul>
          <div className="mt-2 flex justify-end">
            <button
              type="button"
              data-testid="deleted-left-ok"
              onClick={() => dismissLeft(d.id)}
              className="h-7 px-2.5 rounded-md bg-ao-active hover:bg-ao-hover text-ao-primary font-medium cursor-pointer"
            >
              知道了
            </button>
          </div>
        </div>
      ))}
      {interrupted.length > 0 && (
        <div
          role="alert"
          data-testid="interrupted-deletes"
          data-focus-place
          {...oneClickPerBurst}
          className="rounded-xl bg-ao-surface border border-amber-500/40 shadow-ao-drawer px-3 py-2 text-ao-body text-ao-primary"
        >
          <p className="break-words">
            上次关闭前有 {interrupted.length} 段对话还没来得及删除，现在仍然保留着：
            {interrupted.slice(0, 3).map((i) => `「${i.title}」`).join('、')}
            {interrupted.length > 3 ? ` 等 ${interrupted.length} 段` : ''}
          </p>
          <div className="mt-2 flex justify-end gap-2">
            <button
              type="button"
              data-testid="interrupted-keep"
              onClick={keep}
              className="h-7 px-2.5 rounded-md text-ao-secondary hover:text-ao-primary hover:bg-ao-hover cursor-pointer"
            >
              保留
            </button>
            <button
              type="button"
              data-testid="interrupted-delete"
              aria-disabled={interruptedCooling || undefined}
              {...agreesTo(
                interruptedGuardName,
                (waited) => {
                  if (!waited || second.press(interruptedShowing, interruptedShowing, false, waited) !== 'agree') {
                    setNotTaken({ key: interruptedShowing, text: whyNot('just-changed', '没有删除', '待删除的对话', '删除', 'delete') });
                    return false;
                  }
                  setNotTaken(null);
                  void finish();
                  return true;
                },
                (why) => setNotTaken({ key: interruptedShowing, text: whyNot(why, '没有删除', '待删除的对话', '删除', 'delete') }),
              )}
              className={`h-7 px-2.5 rounded-md border bg-red-500/15 hover:bg-red-500/25 text-red-700 dark:text-red-300 font-medium cursor-pointer ${
                interruptedCooling ? `border-red-500/40 ${GUARD_COOLING_CLASS}` : 'border-transparent'
              }`}
            >
              <GuardLabel label="删除" cooling={interruptedCooling} />
            </button>
          </div>
          {shownNotTaken && <p role="alert" className="mt-1.5 text-ao-caption text-red-600 dark:text-red-400">{shownNotTaken}</p>}
        </div>
      )}
    </div>
  );
};
