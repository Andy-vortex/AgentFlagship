import React, { useEffect, useRef, useState } from 'react';
import { AnimatePresence, motion } from 'framer-motion';
import { ArrowUpRight, AtSign, Check, ChevronRight, ClipboardCheck, Lightbulb, Paperclip, Plus, Puzzle, ShieldCheck } from 'lucide-react';
import type { ThinkingLevel, ThinkingMode } from '@agent-office/shared';
import { useOfficeStore } from '../store/useOfficeStore';
import { MOTION_FAST } from '../utils/motion';
import { ThinkingLevelBadge } from './ThinkingLevelBadge';
import { usePopover } from './usePopover';

export const THINKING_WORDS: Record<ThinkingMode, { title: string; desc: string }> = {
  auto: { title: '自动', desc: '按这件事的难易自己决定想多深' },
  low: { title: '快一点', desc: '小问题、改一两处，先求快' },
  medium: { title: '标准', desc: '平常写代码、修问题用这个' },
  high: { title: '想深一点', desc: '难题和大改动，多花点时间想清楚' },
};

export interface ComposerMenuProps {
  onAttach: () => void;
  onMention: () => void;
  onSkill: () => void;
  prerequisites: { names: string[]; active: boolean; toggle: () => void };
  /** 有草稿时，自动档会先估一下这件事的难易 */
  preview?: { level: ThinkingLevel; reason: string };
}

const row =
  'w-full min-h-9 px-2 py-1 rounded-lg flex items-center gap-3 text-left text-ao-body text-ao-primary hover:bg-ao-hover focus-visible:bg-ao-hover transition-colors duration-ao-fast cursor-pointer';
const icon = 'w-4 h-4 text-ao-muted shrink-0';

/**
 * 输入框左下角的「+」：不常用的开关都收在这里，平时只看到一个按钮。
 * 菜单里的每一项都保留了原来的测试标识，做的事也和原来一样。
 */
export const ComposerMenu: React.FC<ComposerMenuProps> = ({ onAttach, onMention, onSkill, prerequisites, preview }) => {
  const session = useOfficeStore((s) => s.activeSession);
  const updateActiveSession = useOfficeStore((s) => s.updateActiveSession);
  const openSettings = useOfficeStore((s) => s.openSettings);
  const thinkingMode = useOfficeStore((s) => s.thinkingMode);
  const setThinkingMode = useOfficeStore((s) => s.setThinkingMode);
  const { open, setOpen, triggerRef, panelRef, style } = usePopover({ width: 296, placement: 'above', gap: 8 });
  const [thinkingOpen, setThinkingOpen] = useState(false);
  const firstItem = useRef<HTMLButtonElement | null>(null);
  const requireApproval = session?.requirePlanApproval ?? true;

  // 菜单收起时一并收起思考深度子菜单（在渲染时调整，不在 effect 里同步 setState）
  if (!open && thinkingOpen) setThinkingOpen(false);

  useEffect(() => {
    if (!open) return;
    requestAnimationFrame(() => firstItem.current?.focus());
  }, [open]);

  const close = () => {
    setOpen(false);
    triggerRef.current?.focus();
  };
  const then = (fn: () => void) => () => {
    setOpen(false);
    fn();
  };

  const onKeyDown = (e: React.KeyboardEvent) => {
    if (e.key !== 'ArrowDown' && e.key !== 'ArrowUp') return;
    e.preventDefault();
    const items = Array.from(panelRef.current?.querySelectorAll<HTMLButtonElement>('[data-menu-item]') ?? []);
    const at = items.indexOf(document.activeElement as HTMLButtonElement);
    const next = e.key === 'ArrowDown' ? (at + 1) % items.length : (at - 1 + items.length) % items.length;
    items[next]?.focus();
  };

  return (
    <>
      <button
        ref={triggerRef}
        type="button"
        data-testid="composer-menu-trigger"
        aria-label="更多选项：附件、叫成员、技能、思考深度、先看方案"
        aria-haspopup="menu"
        aria-expanded={open}
        title="附件、叫成员、技能和其他选项"
        onClick={() => setOpen((v) => !v)}
        className={`h-8 w-8 rounded-lg flex items-center justify-center ao-btn-quiet cursor-pointer ${
          open ? 'bg-ao-active text-ao-primary' : 'text-ao-muted hover:text-ao-primary'
        }`}
      >
        <Plus className={`w-4 h-4 transition-transform duration-ao-base ease-ao ${open ? 'rotate-45' : ''}`} aria-hidden="true" />
      </button>
      <AnimatePresence>
        {open && (
          <motion.div
            ref={panelRef}
            style={style}
            role="menu"
            aria-label="输入选项"
            onKeyDown={onKeyDown}
            initial={{ opacity: 0, y: 6 }}
            animate={{ opacity: 1, y: 0 }}
            exit={{ opacity: 0, y: 6 }}
            transition={MOTION_FAST}
            className="z-50 rounded-xl bg-ao-surface border border-ao-hairline shadow-ao-modal p-1"
          >
            <button ref={firstItem} data-menu-item type="button" role="menuitem" data-testid="composer-pill-attachment" aria-label="上传附件文档或截图" onClick={then(onAttach)} className={row}>
              <Paperclip className={icon} aria-hidden="true" />
              <span className="flex-1">添加文件或截图</span>
              <span className="text-ao-caption text-ao-muted">也能直接粘贴</span>
            </button>
            <button data-menu-item type="button" role="menuitem" data-testid="composer-pill-mention" onClick={then(onMention)} className={row}>
              <AtSign className={icon} aria-hidden="true" />
              <span className="flex-1">找某位成员</span>
              <span className="text-ao-caption text-ao-muted font-mono-tabular">@</span>
            </button>
            <button data-menu-item type="button" role="menuitem" data-testid="composer-pill-skill" onClick={then(onSkill)} className={row}>
              <Puzzle className={icon} aria-hidden="true" />
              <span className="flex-1">用一个技能</span>
              <span className="text-ao-caption text-ao-muted font-mono-tabular">/</span>
            </button>

            <div className="my-1 h-px bg-ao-hairline" />

            {prerequisites.names.length > 0 ? (
              <button
                data-menu-item
                type="button"
                role="menuitemcheckbox"
                aria-checked={prerequisites.active}
                data-testid="composer-pill-prerequisites"
                title={`团队规范：${prerequisites.names.join('、')}`}
                onClick={prerequisites.toggle}
                className={row}
              >
                <ShieldCheck className={icon} aria-hidden="true" />
                <span className="flex-1">
                  这次带上团队规范
                  <span className="block text-ao-caption text-ao-muted">{prerequisites.names.length} 条，发出去之前自动附上</span>
                </span>
                <Switch on={prerequisites.active} />
              </button>
            ) : (
              <button data-menu-item type="button" role="menuitem" data-testid="composer-pill-prerequisites-empty" onClick={then(() => openSettings('skills'))} className={row}>
                <ShieldCheck className={icon} aria-hidden="true" />
                <span className="flex-1">
                  团队规范
                  <span className="block text-ao-caption text-ao-muted">还没有，去技能里设一条</span>
                </span>
                <ArrowUpRight className="w-3.5 h-3.5 text-ao-muted" aria-hidden="true" />
              </button>
            )}

            <button
              data-menu-item
              type="button"
              role="menuitemcheckbox"
              aria-checked={requireApproval}
              data-testid="topbar-plan-approval-toggle"
              aria-label="切换方案确认门禁开关"
              onClick={() => void updateActiveSession({ requirePlanApproval: !requireApproval })}
              className={row}
            >
              <ClipboardCheck className={icon} aria-hidden="true" />
              <span className="flex-1">
                先给我看方案
                <span className="block text-ao-caption text-ao-muted">{requireApproval ? '你点头后大家再动手' : '关着：会直接分派'}</span>
              </span>
              <Switch on={requireApproval} />
            </button>

            <button
              data-menu-item
              type="button"
              role="menuitem"
              aria-expanded={thinkingOpen}
              data-testid="composer-thinking-selector"
              data-thinking-mode={thinkingMode}
              onClick={() => setThinkingOpen((v) => !v)}
              className={row}
            >
              <Lightbulb className={icon} aria-hidden="true" />
              <span className="flex-1">思考深度</span>
              {thinkingMode === 'auto' && preview ? (
                <ThinkingLevelBadge level={preview.level} prefix="自动 → " reason={preview.reason} testId="composer-thinking-preview" />
              ) : (
                <span className="text-ao-caption text-ao-muted">{THINKING_WORDS[thinkingMode].title}</span>
              )}
              <ChevronRight className={`w-3.5 h-3.5 text-ao-muted transition-transform duration-ao-fast ${thinkingOpen ? 'rotate-90' : ''}`} aria-hidden="true" />
            </button>
            {thinkingOpen && (
              <div data-testid="composer-thinking-menu" role="group" aria-label="思考深度" className="ml-7 mb-1 border-l border-ao-hairline pl-1">
                {(Object.keys(THINKING_WORDS) as ThinkingMode[]).map((mode) => {
                  const selected = thinkingMode === mode;
                  return (
                    <button
                      key={mode}
                      data-menu-item
                      type="button"
                      role="menuitemradio"
                      aria-checked={selected}
                      data-testid={`thinking-option-${mode}`}
                      onClick={() => {
                        setThinkingMode(mode);
                        close();
                      }}
                      className="w-full px-2 py-1 rounded-md flex items-start gap-2 text-left hover:bg-ao-hover focus-visible:bg-ao-hover cursor-pointer"
                    >
                      <span className="flex-1 min-w-0">
                        <span className={`block text-ao-body ${selected ? 'text-ao-primary font-medium' : 'text-ao-secondary'}`}>{THINKING_WORDS[mode].title}</span>
                        <span className="block text-ao-caption text-ao-muted">{THINKING_WORDS[mode].desc}</span>
                      </span>
                      {selected && <Check className="w-3.5 h-3.5 mt-0.5 text-ao-accent shrink-0" aria-hidden="true" />}
                    </button>
                  );
                })}
                <button
                  data-menu-item
                  type="button"
                  data-testid="open-routing-settings-from-composer"
                  onClick={then(() => openSettings('routing'))}
                  className="w-full px-2 py-1 rounded-md flex items-center justify-between text-left text-ao-caption text-ao-muted hover:text-ao-primary hover:bg-ao-hover cursor-pointer"
                >
                  <span>设置免费优先和备用模型</span>
                  <ArrowUpRight className="w-3 h-3" aria-hidden="true" />
                </button>
              </div>
            )}
          </motion.div>
        )}
      </AnimatePresence>
    </>
  );
};

/** 开关样子的小指示，只是显示状态；整行才是可点的按钮。 */
const Switch: React.FC<{ on: boolean }> = ({ on }) => (
  <span aria-hidden="true" className={`relative w-7 h-4 rounded-full shrink-0 transition-colors duration-ao-fast ${on ? 'bg-ao-accent-dot' : 'bg-ao-subtle'}`}>
    <span className={`absolute top-0.5 left-0.5 w-3 h-3 rounded-full bg-white shadow-sm transition-transform duration-ao-base ease-ao ${on ? 'translate-x-3' : ''}`} />
  </span>
);
