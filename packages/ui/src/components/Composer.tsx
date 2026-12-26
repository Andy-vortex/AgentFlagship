import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { AnimatePresence, motion } from 'framer-motion';
import { ArrowUp, FileText, Puzzle, X } from 'lucide-react';
import { assessTaskComplexity } from '@agent-office/shared';
import { useOfficeStore } from '../store/useOfficeStore';
import { useEnabledSkills } from '../store/useEnabledSkills';
import { formatBytes } from '../utils/format';
import { MOTION_BASE } from '../utils/motion';
import { sendHintSegments } from '../utils/teamVoice';
import { joinWithName } from './uiNames.ts';
import { composing, spendHeldKeys } from './heldKeys.ts';
import { ComposerMenu, THINKING_WORDS } from './ComposerMenu';
import { MemberAvatar } from './MemberAvatar';
import { keyLabel } from '../utils/shortcutLabel.ts';
import { useAttachmentUpload } from './useAttachmentUpload';

type Candidate = { id: string; label: string; sub: string; insert: string; agentId?: string; kind: 'cli' | 'api' | 'skill' };

/**
 * 输入框：写下想让团队做的事。默认只有「+」和发送两个按钮，其他选项都在「+」里。
 * 下面一句话说清楚发出去之后会发生什么。
 */
export const Composer: React.FC<{ onSent: () => void }> = ({ onSent }) => {
  const session = useOfficeStore((s) => s.activeSession);
  const agents = useOfficeStore((s) => s.agents);
  const pendingMention = useOfficeStore((s) => s.pendingMentionInsert);
  const consumePendingMention = useOfficeStore((s) => s.consumePendingMention);
  const thinkingMode = useOfficeStore((s) => s.thinkingMode);
  const sendMessage = useOfficeStore((s) => s.sendMessage);
  const setPreviewAttachment = useOfficeStore((s) => s.setPreviewAttachment);
  const skills = useEnabledSkills();
  const sessionId = session?.id;
  const { draft, upload, retry, canRetry, remove } = useAttachmentUpload(sessionId);
  const { inputText, setInputText, sending, setSending, pendingAttachments } = draft;
  const [prerequisitesActive, setPrerequisitesActive] = useState(true);
  const [command, setCommand] = useState<{ trigger: '@' | '/'; query: string; start: number } | null>(null);
  const [highlight, setHighlight] = useState(0);
  const textareaRef = useRef<HTMLTextAreaElement | null>(null);
  const fileInputRef = useRef<HTMLInputElement | null>(null);

  const enabledSkills = useMemo(() => skills.filter((s) => s.enabled), [skills]);
  const prerequisiteSkills = useMemo(() => enabledSkills.filter((s) => s.isPrerequisite), [enabledSkills]);
  const readyAgents = useMemo(() => agents.filter((a) => a.installed), [agents]);
  const leader = useMemo(
    () => agents.find((a) => a.id === session?.supervisorAgentId) ?? agents.find((a) => a.isSupervisor) ?? agents[0],
    [agents, session?.supervisorAgentId],
  );

  const hasDraft = inputText.trim().length > 0 || pendingAttachments.length > 0;
  const complexity = useMemo(() => {
    if (!hasDraft) return undefined;
    const skill = inputText.match(/\/skill:([^\s]+)/)?.[1];
    const result = assessTaskComplexity({
      text: inputText,
      attachmentCount: pendingAttachments.length,
      attachmentTotalBytes: pendingAttachments.reduce((sum, i) => sum + i.size, 0),
      skillName: skill,
      mode: thinkingMode,
    });
    return { level: result.level, reason: `难度估计 ${result.score}/100 · ${result.reasons.join('；')}` };
  }, [hasDraft, inputText, pendingAttachments, thinkingMode]);

  const insertText = useCallback((text: string) => {
    setInputText((prev) => `${prev && !prev.endsWith(' ') ? `${prev} ` : prev}${text}`);
    requestAnimationFrame(() => textareaRef.current?.focus());
  }, [setInputText]);

  // 其他地方（⌘K、用量面板）要往输入框里放字时发这个事件
  useEffect(() => {
    const onInsert = (evt: Event) => {
      const detail = (evt as CustomEvent<string | { text?: string }>).detail;
      const text = typeof detail === 'string' ? detail : detail?.text;
      if (text) insertText(text);
    };
    window.addEventListener('ao:insert-composer-text', onInsert);
    return () => window.removeEventListener('ao:insert-composer-text', onInsert);
  }, [insertText]);

  useEffect(() => {
    if (!pendingMention || !draft.ready) return;
    insertText(`@${pendingMention} `);
    consumePendingMention();
  }, [pendingMention, consumePendingMention, draft.ready, insertText]);

  // 随内容长高，最高 220px
  useEffect(() => {
    const el = textareaRef.current;
    if (!el) return;
    el.style.height = 'auto';
    el.style.height = `${Math.min(220, Math.max(64, el.scrollHeight))}px`;
  }, [inputText]);

  const candidates = useMemo<Candidate[]>(() => {
    if (!command) return [];
    const q = command.query.toLowerCase();
    if (command.trigger === '@') {
      return readyAgents
        .filter((a) => a.name.toLowerCase().includes(q) || a.displayName.toLowerCase().includes(q))
        .map((a) => ({ id: a.id, agentId: a.id, label: a.displayName, sub: `@${a.name}`, insert: `@${a.name} `, kind: a.kind }));
    }
    return enabledSkills
      .filter((sk) => sk.name.toLowerCase().includes(q) || sk.filename.replace(/\.md$/i, '').toLowerCase().includes(q))
      .map((sk) => ({
        id: sk.id,
        label: sk.name,
        sub: `${sk.isPrerequisite ? '团队规范 · ' : ''}${sk.description || ''}`,
        insert: `/skill:${sk.filename.replace(/\.md$/i, '')} `,
        kind: 'skill' as const,
      }));
  }, [command, readyAgents, enabledSkills]);

  const detect = (value: string, cursor: number) => {
    const before = value.slice(0, cursor);
    const m = before.match(/(?:^|\s)([@/])([^\s]*)$/);
    if (!m) return setCommand(null);
    setCommand({ trigger: m[1] as '@' | '/', query: m[2], start: before.length - m[2].length - 1 });
    setHighlight(0);
  };

  const apply = (text: string) => {
    const el = textareaRef.current;
    if (!command || !el) return;
    const cursor = el.selectionStart ?? inputText.length;
    const before = inputText.slice(0, command.start);
    setInputText(`${before}${text}${inputText.slice(cursor)}`);
    setCommand(null);
    requestAnimationFrame(() => {
      const pos = before.length + text.length;
      textareaRef.current?.focus();
      textareaRef.current?.setSelectionRange(pos, pos);
    });
  };

  const insertTrigger = (trigger: '@' | '/') => {
    const el = textareaRef.current;
    const cursor = el ? (el.selectionStart ?? inputText.length) : inputText.length;
    const before = inputText.slice(0, cursor);
    const inserted = `${before.length > 0 && !/\s$/.test(before) ? ' ' : ''}${trigger}`;
    const next = `${before}${inserted}${inputText.slice(cursor)}`;
    const pos = before.length + inserted.length;
    setInputText(next);
    detect(next, pos);
    requestAnimationFrame(() => {
      textareaRef.current?.focus();
      textareaRef.current?.setSelectionRange(pos, pos);
    });
  };

  const uploading = pendingAttachments.some((i) => i.uploading);
  const canSend = draft.ready && !sending && !uploading && hasDraft;

  const send = async () => {
    const trimmed = inputText.trim();
    const ready = pendingAttachments.filter((i) => !i.uploading && i.attachment).map((i) => i.attachment!);
    if (!draft.ready || useOfficeStore.getState().activeSession?.id !== sessionId) return;
    if ((!trimmed && ready.length === 0) || sending || uploading) return;
    const mention = trimmed.match(/@([\w.-]+)/)?.[1]?.toLowerCase();
    const target = mention
      ? agents.find((a) => a.name.toLowerCase() === mention || a.displayName.toLowerCase() === mention || a.id.toLowerCase() === mention)
      : undefined;
    setSending(true);
    try {
      await sendMessage({
        content: trimmed || '请查收附件并开始分析。',
        attachmentIds: ready.map((a) => a.id),
        targetAgentId: target?.id,
        skillName: trimmed.match(/\/skill:([^\s]+)/)?.[1],
        disablePrerequisites: prerequisiteSkills.length > 0 ? !prerequisitesActive : false,
      });
      pendingAttachments.forEach((i) => {
        if (i.previewObjectUrl) URL.revokeObjectURL(i.previewObjectUrl);
      });
      draft.clearSent(inputText, pendingAttachments);
      if (useOfficeStore.getState().activeSession?.id !== sessionId) return;
      setCommand(null);
      onSent();
    } catch {
      // 发送失败时草稿原样保留，错误由全局提示显示
    } finally {
      setSending(false);
    }
  };

  const onKeyDown = (e: React.KeyboardEvent<HTMLTextAreaElement>) => {
    // 输入法正在组字：回车、方向键、Esc 都是给输入法的
    if (composing(e.nativeEvent)) return;
    if (command && candidates.length > 0) {
      if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
        e.preventDefault();
        const d = e.key === 'ArrowDown' ? 1 : -1;
        setHighlight((i) => (i + d + candidates.length) % candidates.length);
        return;
      }
      if (e.key === 'Enter' || e.key === 'Tab') {
        e.preventDefault();
        apply(candidates[highlight].insert);
        // 选中就用掉了这一下：按住 ⌘/Ctrl + 回车不会接着把消息发出去
        spendHeldKeys();
        return;
      }
      if (e.key === 'Escape') {
        e.preventDefault();
        setCommand(null);
        return;
      }
    }
    if ((e.metaKey || e.ctrlKey) && e.key === 'Enter') {
      e.preventDefault();
      void send();
      // 按一下发一次：没发成时草稿还在，按住不放也不会再发
      spendHeldKeys();
    }
  };

  const onPaste = (e: React.ClipboardEvent<HTMLTextAreaElement>) => {
    const files = Array.from(e.clipboardData?.items ?? [])
      .filter((i) => i.kind === 'file')
      .map((i) => i.getAsFile())
      .filter((f): f is File => Boolean(f));
    if (files.length) {
      e.preventDefault();
      void upload(files);
    }
  };

  const hintSegments = sendHintSegments(leader?.installed ? leader.displayName : undefined, session?.requirePlanApproval ?? true);
  const extraNotes: string[] = [];
  if (thinkingMode !== 'auto') extraNotes.push(`思考：${THINKING_WORDS[thinkingMode].title}`);
  if (prerequisiteSkills.length > 0 && !prerequisitesActive) extraNotes.push('这次不带团队规范');

  return (
    <div className="relative">
      <AnimatePresence>
        {command && candidates.length > 0 && (
          <motion.div
            initial={{ opacity: 0, y: 6 }}
            animate={{ opacity: 1, y: 0 }}
            exit={{ opacity: 0, y: 6 }}
            transition={MOTION_BASE}
            role="listbox"
            aria-label={command.trigger === '@' ? '找一位成员' : '选一个技能'}
            className="absolute left-0 right-0 bottom-full mb-2 z-30 rounded-xl bg-ao-surface border border-ao-hairline shadow-ao-modal overflow-hidden"
          >
            <div className="px-3 h-8 flex items-center justify-between text-ao-caption text-ao-muted border-b border-ao-hairline">
              <span>{command.trigger === '@' ? '找一位成员，直接把话交给它' : '选一个技能，按它的步骤来做'}</span>
              <span className="font-mono-tabular">↑↓ ⏎</span>
            </div>
            <div className="max-h-[200px] overflow-y-auto p-1">
              {candidates.map((c, i) => (
                <button
                  key={c.id}
                  type="button"
                  role="option"
                  aria-selected={i === highlight}
                  onMouseEnter={() => setHighlight(i)}
                  onClick={() => apply(c.insert)}
                  className={`w-full h-9 px-2 rounded-lg flex items-center gap-3 text-left text-ao-body cursor-pointer ${i === highlight ? 'bg-ao-hover' : ''}`}
                >
                  {c.kind === 'skill' ? (
                    <Puzzle className="w-4 h-4 text-ao-muted shrink-0" aria-hidden="true" />
                  ) : (
                    <MemberAvatar agent={{ id: c.agentId ?? c.id, name: c.label, kind: c.kind }} size="sm" />
                  )}
                  <span className="text-ao-primary truncate">{c.label}</span>
                  <span className="text-ao-caption text-ao-muted truncate">{c.sub}</span>
                </button>
              ))}
            </div>
          </motion.div>
        )}
      </AnimatePresence>

      <div data-testid="immersive-composer" className="rounded-2xl ao-glass ao-composer-shell transition-[border-color,box-shadow] duration-ao-base ease-ao">
        {pendingAttachments.length > 0 && (
          <div className="px-3 pt-3 flex flex-wrap gap-2">
            {pendingAttachments.map((item) => (
              <div key={item.localId} className="h-7 pl-2 pr-1 rounded-lg bg-ao-hover flex items-center gap-2 text-ao-caption">
                {item.previewObjectUrl ? (
                  <img src={item.previewObjectUrl} alt="" className="w-4 h-4 rounded object-cover" />
                ) : (
                  <FileText className="w-3.5 h-3.5 text-ao-muted" aria-hidden="true" />
                )}
                <button
                  type="button"
                  onClick={() => item.attachment && setPreviewAttachment(item.attachment)}
                  className="text-ao-primary truncate max-w-[160px] hover:underline cursor-pointer"
                >
                  {item.fileName}
                </button>
                {item.error && !item.uploading ? (
                  <>
                    <span role="alert" data-testid="upload-error" title={item.error}
                      className="text-red-600 dark:text-red-400 truncate max-w-[240px]">
                      没传上：{item.error}
                    </span>
                    {canRetry(item.localId) && (
                      <button
                        type="button"
                        data-testid="upload-retry"
                        aria-label={`重传附件 ${item.fileName}`}
                        onClick={() => void retry(item.localId)}
                        className="h-5 px-1.5 rounded text-ao-accent hover:bg-ao-active cursor-pointer"
                      >
                        重传
                      </button>
                    )}
                  </>
                ) : (
                  <span className="text-ao-muted">{item.uploading ? '正在传…' : formatBytes(item.size)}</span>
                )}
                <button
                  type="button"
                  aria-label={`移除附件 ${item.fileName}`}
                  onClick={() => remove(item.localId)}
                  className="h-5 w-5 rounded flex items-center justify-center text-ao-muted hover:text-ao-primary hover:bg-ao-active cursor-pointer"
                >
                  <X className="w-3 h-3" aria-hidden="true" />
                </button>
              </div>
            ))}
          </div>
        )}

        {draft.status === 'failed' && (
          <button type="button" onClick={draft.retry} role="alert" className="px-4 pt-2 text-ao-body text-amber-700 dark:text-amber-300 cursor-pointer">
            草稿没存上：{draft.error}。点这里再试一次
          </button>
        )}

        <textarea
          ref={textareaRef}
          disabled={!draft.ready}
          data-testid="composer-textarea"
          aria-label="研发指令输入框"
          aria-describedby="composer-hint"
          data-draft={draft.status}
          value={inputText}
          onChange={(e) => {
            setInputText(e.target.value);
            detect(e.target.value, e.target.selectionStart ?? e.target.value.length);
          }}
          onKeyDown={onKeyDown}
          onPaste={onPaste}
          placeholder="想让团队做什么？输入 @ 可以直接找某位成员"
          className="block w-full min-h-[64px] max-h-[220px] bg-transparent px-4 pt-3 pb-1 text-ao-title leading-relaxed text-ao-primary placeholder:text-ao-muted outline-none resize-none overflow-y-auto"
        />

        <div className="min-h-12 py-1.5 pl-2 pr-2 flex items-center gap-2">
          <input
            ref={fileInputRef}
            type="file"
            multiple
            className="hidden"
            tabIndex={-1}
            aria-hidden="true"
            onChange={(e) => {
              if (e.target.files) void upload(e.target.files);
              e.target.value = '';
            }}
          />
          <ComposerMenu
            onAttach={() => fileInputRef.current?.click()}
            onMention={() => insertTrigger('@')}
            onSkill={() => insertTrigger('/')}
            prerequisites={{
              names: prerequisiteSkills.map((s) => s.name),
              active: prerequisitesActive,
              toggle: () => setPrerequisitesActive((v) => !v),
            }}
            preview={complexity}
          />
          <p id="composer-hint" className="flex-1 min-w-0 line-clamp-2 leading-snug text-ao-caption text-ao-muted">
            {hintSegments.map((seg, i) => {
              const prev = i > 0 ? hintSegments[i - 1] : '';
              const pad = prev && joinWithName([prev, seg]) !== `${prev}${seg}` ? ' ' : '';
              return (
                <React.Fragment key={i}>
                  {pad}
                  <span className="inline-block whitespace-nowrap">{seg}</span>
                </React.Fragment>
              );
            })}
            {extraNotes.length > 0 && (
              <>
                {' · '}
                <span className="inline-block whitespace-nowrap">{extraNotes.join(' · ')}</span>
              </>
            )}
          </p>
          <button
            type="button"
            data-testid="composer-send-button"
            disabled={!canSend}
            onClick={() => void send()}
            title={`发送 (${keyLabel('Mod+Enter')})`}
            className="h-8 pl-3 pr-2 rounded-lg shrink-0 flex items-center gap-2 text-ao-body font-medium ao-btn-primary ao-btn-send cursor-pointer disabled:cursor-not-allowed transition-[background-color,color,border-color] duration-ao-fast"
          >
            <span>{sending ? '发送中' : '发送'}</span>
            <span className="text-ao-caption opacity-60 whitespace-nowrap">{keyLabel('Mod+Enter')}</span>
            <ArrowUp className="w-3.5 h-3.5" aria-hidden="true" />
          </button>
        </div>
      </div>
    </div>
  );
};
