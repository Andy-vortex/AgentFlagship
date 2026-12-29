import React, { useEffect, useId, useRef, useState } from 'react';
import { AlertTriangle, GitBranch, HelpCircle, XCircle } from 'lucide-react';
import type { LeftByMember } from '@agent-office/shared';
import { useOfficeStore } from '../store/useOfficeStore';
import type { DeleteQuestion } from '../store/deleteUndo';
import { Dialog } from './Dialog';

/**
 * So long is what a question shows on the screen before its buttons take anything. Longer than the second click of a
 * double click may take: that one was meant for the question before, whose button was in the same place.
 */
export const READ_FIRST_MS = 1000;

/**
 * Whether a press is an answer: the question has been on the screen for READ_FIRST_MS, and the press began after that. It
 * began when the finger, the button or the key went down, and nothing that comes later begins it anew: of a finger that
 * goes up, a browser tells `mousedown` only then.
 */
function useReadFirst() {
  const [ready, setReady] = useState(false);
  const early = useRef(false);
  /** What is down now, by its pointer or key, and whether it went down too early; `null`: not on one of the buttons. */
  const down = useRef(new Map<number | string, boolean | null>());
  useEffect(() => {
    let timer: ReturnType<typeof setTimeout> | undefined;
    // In a window that nobody sees it is not shown.
    const begin = () => {
      clearTimeout(timer);
      if (document.visibilityState !== 'hidden') timer = setTimeout(() => setReady(true), READ_FIRST_MS);
    };
    begin();
    document.addEventListener('visibilitychange', begin);
    const elsewhere = (e: PointerEvent) => { down.current.set(e.pointerId, null); }; // heard before the button is
    // The click that follows is that of the pointer that went up. One that was down before the question came is too early.
    const up = (e: PointerEvent) => {
      const was = down.current.get(e.pointerId);
      if (was !== null) early.current = was ?? true;
      down.current.delete(e.pointerId);
    };
    const cancel = (e: PointerEvent) => { down.current.delete(e.pointerId); };
    window.addEventListener('pointerdown', elsewhere, true);
    window.addEventListener('pointerup', up, true);
    window.addEventListener('pointercancel', cancel, true);
    return () => {
      clearTimeout(timer);
      document.removeEventListener('visibilitychange', begin);
      window.removeEventListener('pointerdown', elsewhere, true);
      window.removeEventListener('pointerup', up, true);
      window.removeEventListener('pointercancel', cancel, true);
    };
  }, []);
  const pressed = (by: number | string) => { early.current = !ready; down.current.set(by, !ready); };
  const answers = (act: () => void) => ({
    'aria-disabled': !ready,
    onPointerDown: (e: React.PointerEvent) => pressed(e.pointerId),
    // The focus stays on 先不删 as well.
    onMouseDown: (e: React.MouseEvent) => { if (!ready) e.preventDefault(); },
    onKeyDown: (e: React.KeyboardEvent) => { if (e.repeat) early.current = true; else pressed(e.key); },
    // Of the space bar the click comes after this.
    onKeyUp: (e: React.KeyboardEvent) => { early.current = down.current.get(e.key) ?? early.current; down.current.delete(e.key); },
    onClick: () => { if (ready && !early.current) act(); },
  });
  return { ready, answers };
}

/**
 * Before a conversation goes whose members left something that is nowhere else: who left what where, what of it is lost,
 * what the kernel could not tell and what stays (store/deleteUndo.ts). The focus is on 「先不删」; Escape and a click beside the dialog mean that too.
 */
export const DeleteConversationDialog: React.FC = () => {
  const question = useOfficeStore((s) => s.deleteQuestions[0]);
  const answer = useOfficeStore((s) => s.answerDelete);
  const titleId = useId();
  const keep = () => { if (question) answer(question.id, false); };
  return (
    <Dialog
      // One dialog per question: the next one takes the focus to its own 「先不删」.
      key={question ? `${question.id} ${question.left.seen}` : 'none'}
      open={!!question}
      onClose={keep}
      labelledBy={titleId}
      portal
      layerClassName="z-[70]"
      testId="delete-conversation-dialog"
      className="w-full max-w-[520px] max-h-[80vh] flex flex-col bg-ao-surface rounded-2xl shadow-ao-modal p-5"
    >
      {question && <Body question={question} titleId={titleId} onKeep={keep} onDelete={() => answer(question.id, true)} />}
    </Dialog>
  );
};

const Body: React.FC<{ question: DeleteQuestion; titleId: string; onKeep: () => void; onDelete: () => void }> = ({ question, titleId, onKeep, onDelete }) => {
  const { ready, answers } = useReadFirst();
  const { members, changed } = question.left;
  const loses = members.some((m) => m.whole && (m.goes.length > 0 || m.unclear.length > 0));
  const unseen = members.some((m) => !m.whole);
  return (
    <>
      <h2 id={titleId} className="text-ao-heading font-semibold text-ao-primary break-words">
        {loses ? `「${question.title}」里有没保存的成果，还要删吗？`
          : unseen ? `「${question.title}」没能看全，里面可能有没保存的成果，还要删吗？`
            : `「${question.title}」的成员留下了东西，还要删吗？`}
      </h2>
      {changed && (
        <p role="alert" data-testid="delete-changed" className="mt-2 flex items-start gap-1.5 text-ao-body font-medium text-ao-primary">
          <AlertTriangle className="mt-0.5 w-3.5 h-3.5 shrink-0" aria-hidden="true" />
          你上次看过以后，里面的内容又变了，所以没有删。下面是现在的样子。
        </p>
      )}
      <p className="mt-1 text-ao-body text-ao-secondary">
        {loses
          ? `对话还没有删。删掉它，${unseen ? '看全了的工作文件夹' : '成员的工作文件夹'}会一起删，标着「找不回来」的东西别处没有，标着「看不清」的可能别处也没有。`
          : unseen
            ? '对话还没有删。删掉它，只有看全了、里面没有别处没有的东西的工作文件夹会一起删。'
            : '对话还没有删。删掉它，成员的工作文件夹会一起删，里面没有别处没有的东西；下面这些会留下，之后可以按写的位置去找。'}
      </p>
      {unseen && (
        <p data-testid="delete-unseen" className="mt-1 flex items-start gap-1.5 text-ao-body font-medium text-ao-primary">
          <AlertTriangle className="mt-0.5 w-3.5 h-3.5 shrink-0" aria-hidden="true" />
          标着「没能看全」的文件夹里可能有别处没有的东西。它们会留着不删，但对话没了，就只能按下面写的位置自己去找。
        </p>
      )}
      <ul className="mt-3 min-h-0 overflow-y-auto space-y-2" data-testid="delete-members" aria-label="成员留下的成果">
        {members.map((m) => <Member key={m.path} member={m} />)}
      </ul>
      <div className="mt-4 flex justify-end gap-2 shrink-0">
        <button type="button" data-autofocus="" data-testid="delete-keep" {...answers(onKeep)} className={`h-8 px-3 rounded-md text-ao-body font-medium ao-btn-primary ${ready ? 'cursor-pointer' : 'cursor-wait'}`}>
          先不删
        </button>
        <button type="button" data-testid="delete-confirm" {...answers(onDelete)} className={`h-8 px-3 rounded-md text-ao-body text-ao-primary ao-btn ${ready ? 'cursor-pointer' : 'cursor-wait opacity-60'}`}>
          {loses ? '不要这些成果，删除对话' : '删除对话，留下这些'}
        </button>
      </div>
    </>
  );
};

const Member: React.FC<{ member: LeftByMember }> = ({ member }) => (
  <li data-testid="delete-member" className="p-2.5 rounded-lg border border-ao-hairline text-ao-body text-ao-primary">
    <p className="font-medium break-words">{member.name || member.thread}{member.title ? `：${member.title}` : ''}{member.whole ? '' : '（没能看全）'}</p>
    <p className="text-ao-caption text-ao-muted break-all select-text">{member.path}</p>
    {member.goes.length > 0 && <Lines icon={<XCircle className="mt-0.5 w-3.5 h-3.5 shrink-0" aria-hidden="true" />} head={member.whole ? '删掉就找不回来：' : '已经看到这些别处没有，可能还有别的：'} lines={member.goes} />}
    {member.unclear.length > 0 && <Lines icon={<HelpCircle className="mt-0.5 w-3.5 h-3.5 shrink-0" aria-hidden="true" />} head="看不清还有没有别的，也会一起删：" lines={member.unclear} />}
    {member.stays.length > 0 && <Lines icon={<GitBranch className="mt-0.5 w-3.5 h-3.5 shrink-0" aria-hidden="true" />} head="删掉对话也会留下：" lines={member.stays} />}
  </li>
);

const Lines: React.FC<{ icon: React.ReactNode; head: string; lines: string[] }> = ({ icon, head, lines }) => (
  <div className="mt-1.5 flex items-start gap-1.5">
    {icon}
    <div className="min-w-0">
      <p className="font-medium">{head}</p>
      <ul className="pl-4 list-disc">{lines.map((line) => <li key={line} className="break-all">{line}</li>)}</ul>
    </div>
  </div>
);
