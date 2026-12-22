import React, { useEffect, useMemo, useState } from 'react';
import { AnimatePresence, motion } from 'framer-motion';
import { Check } from 'lucide-react';
import { useOfficeStore } from '../store/useOfficeStore';
import { MOTION_FAST } from '../utils/motion';
import { MemberAvatar } from './MemberAvatar';
import { MemberTitle } from './org/MemberTitle';
import { ORG_TEXT } from './org/orgText.ts';
import { useMemberOrgs } from '../org/hooks';
import { supervisorRefusal } from '../org/refusal.ts';
import { useOrgStore } from '../org/store.ts';
import { usePopover } from './usePopover';

/** 换一位成员带队：带队的人负责把你的话拆成几件事并分给大家。 */
export const SupervisorPicker: React.FC<{ className?: string }> = ({ className = '' }) => {
  const agents = useOfficeStore((s) => s.agents);
  const activeSession = useOfficeStore((s) => s.activeSession);
  const updateActiveSession = useOfficeStore((s) => s.updateActiveSession);
  const org = useOrgStore((s) => s.org);
  const orgOf = useMemberOrgs();
  const { open, setOpen, triggerRef, panelRef, style } = usePopover({ width: 300 });
  const [highlight, setHighlight] = useState(0);

  const current = useMemo(
    () => agents.find((a) => a.id === activeSession?.supervisorAgentId) ?? agents.find((a) => a.isSupervisor) ?? agents[0],
    [agents, activeSession?.supervisorAgentId],
  );
  const options = useMemo(() => [...agents].sort((a, b) => Number(b.installed) - Number(a.installed)), [agents]);

  // 每次展开时高亮当前主控（在渲染时调整，不在 effect 里同步 setState）
  const [highlightFor, setHighlightFor] = useState<string | null>(null);
  const openKey = open ? `${current?.id ?? ''}|${options.map((a) => a.id).join(',')}` : null;
  if (openKey !== highlightFor) {
    setHighlightFor(openKey);
    if (open) {
      const idx = options.findIndex((a) => a.id === current?.id);
      setHighlight(idx >= 0 ? idx : 0);
    }
  }

  useEffect(() => {
    if (!open) return;
    requestAnimationFrame(() => panelRef.current?.querySelector<HTMLButtonElement>('[aria-checked="true"]')?.focus());
  }, [open, options, current?.id, panelRef]);

  const choose = async (id: string) => {
    setOpen(false);
    triggerRef.current?.focus();
    if (!activeSession || activeSession.supervisorAgentId === id) return;
    await updateActiveSession({ supervisorAgentId: id });
  };

  const onKeyDown = (e: React.KeyboardEvent) => {
    if (!open || options.length === 0) return;
    const move = (delta: number) => {
      e.preventDefault();
      const next = (highlight + delta + options.length) % options.length;
      setHighlight(next);
      panelRef.current?.querySelectorAll<HTMLButtonElement>('[role="menuitemradio"]')[next]?.focus();
    };
    if (e.key === 'ArrowDown') move(1);
    else if (e.key === 'ArrowUp') move(-1);
  };

  return (
    <>
      <button
        ref={triggerRef}
        type="button"
        data-testid="topbar-supervisor-trigger"
        aria-label="换一位成员带队"
        aria-haspopup="menu"
        aria-expanded={open}
        onClick={() => setOpen((v) => !v)}
        className={`h-6 px-2 rounded-md text-ao-caption text-ao-muted hover:text-ao-primary ao-btn-quiet cursor-pointer ${open ? 'bg-ao-active text-ao-primary' : ''} ${className}`}
      >
        换人
      </button>
      <AnimatePresence>
        {open && (
          <motion.div
            ref={panelRef}
            style={style}
            initial={{ opacity: 0, y: -4 }}
            animate={{ opacity: 1, y: 0 }}
            exit={{ opacity: 0, y: -4 }}
            transition={MOTION_FAST}
            role="menu"
            aria-label="选择带队的成员"
            onKeyDown={onKeyDown}
            className="z-50 rounded-xl bg-ao-surface border border-ao-hairline shadow-ao-modal p-1 max-h-[min(70vh,36rem)] overflow-y-auto ao-panel-scroll"
          >
            <p className="px-2 pt-1 pb-2 text-ao-caption text-ao-muted">
              带队的人先读懂你的话，再拆成几件事分给大家。
            </p>
            {org && options.some((a) => orgOf(a.id)?.position) && (
              <p data-testid="supervisor-org-note" className="px-2 pb-2 text-ao-caption text-ao-muted">{org.enforced ? ORG_TEXT.active : `${ORG_TEXT.inactive}，谁都可以带队`}。拆任务的只有带队这一位，经理不会自己再往下拆。</p>
            )}
            {options.length === 0 && <p className="px-2 py-3 text-ao-body text-ao-muted">还没有能带队的成员</p>}
            {options.map((agent, idx) => {
              const selected = agent.id === current?.id;
              // Who is not installed cannot lead anyway: one reason is enough.
              const refusal = agent.installed ? supervisorRefusal(org, agent.id) : null;
              const duty = orgOf(agent.id)?.position?.duties.summary;
              return (
                <button
                  key={agent.id}
                  type="button"
                  role="menuitemradio"
                  aria-checked={selected}
                  disabled={!agent.installed}
                  aria-disabled={refusal ? true : undefined}
                  title={refusal ?? undefined}
                  data-testid={`supervisor-option-${agent.id}`}
                  onMouseEnter={() => setHighlight(idx)}
                  onClick={() => { if (!refusal) void choose(agent.id); }}
                  className={`w-full min-h-9 py-1 px-2 rounded-lg flex items-center gap-2 text-left text-ao-body transition-colors duration-ao-fast ${
                    idx === highlight ? 'bg-ao-hover' : ''
                  } ${agent.installed && !refusal ? 'cursor-pointer text-ao-primary' : 'cursor-not-allowed text-ao-muted'}`}
                >
                  <MemberAvatar agent={agent} size="sm" tone={agent.installed ? undefined : 'absent'} />
                  <span className="flex-1 min-w-0">
                    <span className="flex items-center gap-2 min-w-0">
                      <span className="truncate shrink-0 max-w-[60%]">{agent.displayName}</span>
                      <MemberTitle agentId={agent.id} />
                    </span>
                    {(refusal || duty) && <span className={`block text-ao-caption text-ao-muted ${refusal ? '' : 'truncate'}`}>{refusal ?? duty}</span>}
                  </span>
                  {!agent.installed && <span className="text-ao-caption">还没装好</span>}
                  {selected && <Check className="w-3.5 h-3.5 text-ao-accent shrink-0" aria-hidden="true" />}
                </button>
              );
            })}
          </motion.div>
        )}
      </AnimatePresence>
    </>
  );
};
