import React, { useEffect, useId, useMemo, useRef, useState } from 'react';
import { AlertTriangle, Ban, Check, Plus, UserRound, X } from 'lucide-react';
import type { AgentInfo } from '@agent-office/shared';
import { ORG_USER_NODE } from '@agent-office/shared/org';
import { composing } from '../heldKeys.ts';
import { MemberAvatar } from '../MemberAvatar';
import { PositionMark } from './BadgeMark';
import { isLost, type OrgDraft } from './orgDraft.ts';
import { ORG_TEXT, orgText } from './orgText.ts';
import {
  CARD, addDepartment, cardAt, departmentProblem, dropHint, layoutTree, moveRefusal, newDepartmentId, removeDepartment, setDepartment, setSuperior, treeOf,
} from './orgTree.ts';

interface OrgChartProps {
  /** Whether the restrictions are in effect: what the lines do depends on it. */
  enforced: boolean;
  draft: OrgDraft;
  /** draftShapes of it. */
  shapes: ReadonlyMap<string, number>;
  /** Everyone the page lists, in display order. */
  people: readonly string[];
  agents: readonly AgentInfo[];
  nameOf: (agentId: string) => string;
  onChange: (draft: OrgDraft) => void;
}

/** A pointer that moves less than this is a click, not a drag. */
const DRAG_FROM = 5;
const fieldClass = 'w-full h-7 px-2 rounded-md bg-ao-surface border border-ao-hairline focus:border-ao-strong outline-none text-ao-body text-ao-primary placeholder:text-ao-muted';

/** A drop target is told apart by line and words, not by colour: solid and 「放到这里」, or dashed and why not. */
const dropEdge = (ok: boolean) => (ok ? 'border-2 border-solid border-[var(--ao-accent)] bg-ao-accent-soft' : 'border-2 border-dashed border-red-500');

/** Above the held card (z-10), which covers the target; under it in the top row, where there is no room above. */
const DropLabel: React.FC<{ ok: boolean; text: string; below: boolean }> = ({ ok, text, below }) => (
  <span
    data-testid="org-chart-drop" data-ok={ok}
    className={`absolute z-20 left-1/2 -translate-x-1/2 ${below ? 'top-full mt-1' : 'bottom-full mb-1'} px-1.5 rounded border border-ao-strong bg-ao-surface flex items-center gap-1 whitespace-nowrap pointer-events-none text-ao-caption font-medium text-ao-primary`}
  >
    {ok ? <Check className="w-3 h-3" aria-hidden="true" /> : <Ban className="w-3 h-3" aria-hidden="true" />}{text}
  </span>
);

interface Drag { id: string; startX: number; startY: number; dx: number; dy: number; moved: boolean; over: string | null }

/**
 * Who reports to whom. Dragging a card onto another moves it there; the two lists under the chart do the
 * same from the keyboard. Edits the page's draft only.
 */
export const OrgChart: React.FC<OrgChartProps> = ({ enforced, draft, shapes, people, agents, nameOf, onChange }) => {
  const uid = useId();
  const canvas = useRef<HTMLDivElement>(null);
  const [selected, setSelected] = useState<string | null>(null);
  const [drag, setDrag] = useState<Drag | null>(null);
  const [note, setNote] = useState('');
  const [department, setDepartmentName] = useState('');
  const [departmentNote, setDepartmentNote] = useState<string | null>(null);
  const tree = useMemo(() => treeOf(draft, people), [draft, people]);
  const layout = useMemo(() => layoutTree(tree.roots), [tree]);
  const memberOf = (id: string) => draft.members.find((m) => m.agentId === id);
  const label = (id: string) => (id === ORG_USER_NODE ? '你' : nameOf(id));

  // While a card is held, Escape lets go of it and nothing else (the settings window stays open).
  const holding = drag !== null;
  useEffect(() => {
    if (!holding) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== 'Escape') return;
      e.preventDefault();
      e.stopImmediatePropagation();
      setDrag(null);
    };
    window.addEventListener('keydown', onKey, true);
    return () => window.removeEventListener('keydown', onKey, true);
  }, [holding]);

  const move = (id: string, to: string | null) => {
    const refusal = moveRefusal(draft, id, to);
    if (refusal === 'circle' && to) {
      setNote(`没有移动：${label(to)} 已经在 ${label(id)} 下面，这样会绕成一圈。`);
      return;
    }
    if (refusal || (memberOf(id)?.reportsTo ?? null) === to) return;
    setNote(to === null ? `${label(id)} 现在没有上级。` : `${label(id)} 现在汇报给${to === ORG_USER_NODE ? '你' : ` ${label(to)}`}。`);
    onChange(setSuperior(draft, id, to));
  };

  const targetAt = (e: React.PointerEvent, id: string): string | null => {
    const box = canvas.current?.getBoundingClientRect();
    const hit = box ? cardAt(layout, e.clientX - box.left, e.clientY - box.top) : null;
    return hit === id ? null : hit;
  };

  const card = (id: string, at?: { x: number; y: number }) => {
    const member = memberOf(id);
    const position = draft.positions.find((p) => p.id === member?.positionId);
    const lost = isLost(draft, member?.positionId ?? null);
    const unit = draft.departments.find((d) => d.id === member?.departmentId);
    const mine = drag?.id === id && drag.moved ? drag : null;
    const drop = drag?.moved && drag.over === id ? dropHint(draft, drag.id, id) : null;
    return (
      <button
        key={id} type="button" data-testid={`org-chart-${id}`} aria-pressed={selected === id}
        aria-label={`${label(id)}，${lost ? ORG_TEXT.positionLost : position?.name ?? '没有职位'}${unit ? `，${unit.name}` : ''}`}
        onClick={() => setSelected(id)}
        onPointerDown={(e) => {
          if (e.button !== 0) return;
          e.currentTarget.setPointerCapture(e.pointerId);
          setDrag({ id, startX: e.clientX, startY: e.clientY, dx: 0, dy: 0, moved: false, over: null });
        }}
        onPointerMove={(e) => {
          if (drag?.id !== id) return;
          const dx = e.clientX - drag.startX;
          const dy = e.clientY - drag.startY;
          setDrag({ ...drag, dx, dy, moved: drag.moved || Math.hypot(dx, dy) >= DRAG_FROM, over: targetAt(e, id) });
        }}
        onPointerUp={() => {
          if (drag?.id === id && drag.moved && drag.over) move(id, drag.over);
          setDrag(null);
        }}
        onPointerCancel={() => setDrag(null)}
        className={`${at ? 'absolute' : 'relative'} px-2 flex items-center gap-2 rounded-xl ${drop ? '' : 'border'} bg-ao-surface text-left touch-none select-none ${mine ? 'z-10 cursor-grabbing shadow-ao-modal opacity-90' : 'cursor-grab transition-colors'} ${
          drop ? dropEdge(drop.ok) : selected === id ? 'border-ao-accent' : 'border-ao-hairline hover:border-ao-strong'}`}
        style={{ width: CARD.width, height: CARD.height, ...(at ? { left: at.x, top: at.y } : {}), ...(mine ? { transform: `translate(${mine.dx}px, ${mine.dy}px)`, pointerEvents: 'none' } : {}) }}
      >
        <MemberAvatar agent={agents.find((a) => a.id === id)} fallbackName={id} />
        <span className="min-w-0 flex-1">
          <span className="block truncate text-ao-body font-medium text-ao-primary">{label(id)}</span>
          <span className="flex items-center gap-1 text-ao-caption text-ao-secondary">
            {lost && <AlertTriangle className="w-3 h-3 text-red-600 dark:text-red-400 shrink-0" aria-hidden="true" />}
            {position && <PositionMark position={{ badge: position.badge, badgeShape: shapes.get(position.id)! }} size={12} />}
            <span className="truncate">{lost ? ORG_TEXT.positionLostShort : position ? position.name.trim() || '未命名' : '没有职位'}{unit ? ` · ${unit.name}` : ''}</span>
          </span>
        </span>
        {drop && <DropLabel {...drop} below={false} />}
      </button>
    );
  };

  const over = drag?.moved ? drag.over : null;
  const current = selected && people.includes(selected) ? selected : null;
  const add = () => {
    const problem = departmentProblem(draft, department);
    setDepartmentNote(problem);
    if (problem) return;
    onChange(addDepartment(draft, newDepartmentId(), department));
    setDepartmentName('');
  };

  return (
    <section aria-label="架构图" data-testid="org-chart" className="pt-4 border-t border-ao-hairline">
      <h3 className="text-ao-body font-medium text-ao-primary">架构图</h3>
      <p className="text-ao-caption text-ao-muted">{orgText(enforced).chartNote}</p>
      <div className="mt-2 rounded-xl border border-ao-hairline bg-ao-canvas p-3 overflow-x-auto">
        <div ref={canvas} className="relative mx-auto" style={{ width: layout.width, height: layout.height }}>
          <svg aria-hidden="true" className="absolute inset-0 pointer-events-none" width={layout.width} height={layout.height}>
            {layout.lines.map((l) => <path key={l.to} d={l.path} fill="none" stroke="var(--ao-border-strong)" strokeWidth={1.5} />)}
          </svg>
          {layout.cards.map((c) => (c.id === ORG_USER_NODE ? (
            <div
              key={c.id} data-testid="org-chart-user" title={ORG_TEXT.onlyYou}
              className={`absolute px-2 flex items-center gap-2 rounded-xl ${over === ORG_USER_NODE ? dropEdge(true) : 'border border-ao-strong bg-ao-elevated'}`}
              style={{ width: CARD.width, height: CARD.height, left: c.x, top: c.y }}
            >
              <span aria-hidden="true" className="w-7 h-7 shrink-0 rounded-full flex items-center justify-center bg-ao-surface border border-ao-hairline"><UserRound className="w-3.5 h-3.5 text-ao-accent" /></span>
              <span className="min-w-0"><span className="block text-ao-body font-medium text-ao-primary">你</span><span className="block text-ao-caption text-ao-secondary">只有你能点头</span></span>
              {drag && over === ORG_USER_NODE && <DropLabel {...dropHint(draft, drag.id, ORG_USER_NODE)} below />}
            </div>
          ) : card(c.id, c)))}
        </div>
        {tree.loose.length > 0 && (
          <div data-testid="org-chart-loose" className="mt-4 pt-3 border-t border-dashed border-ao-strong">
            <p className="mb-2 text-ao-caption text-ao-muted">还没排进来：拖到上级的卡片上，或点一下在下面选。</p>
            <div className="flex flex-wrap gap-2">{tree.loose.map((id) => card(id))}</div>
          </div>
        )}
      </div>
      <p role="status" data-testid="org-chart-note" className="min-h-[1.25rem] mt-1 text-ao-caption text-ao-secondary">{drag?.moved ? '' : note}</p>

      {current ? (
        <div className="grid grid-cols-1 sm:grid-cols-2 gap-3" data-testid="org-chart-fields">
          <div>
            <label htmlFor={`${uid}-to`} className="block mb-1 text-ao-body text-ao-secondary">{label(current)} 汇报给</label>
            <select id={`${uid}-to`} data-testid="org-chart-superior" value={memberOf(current)?.reportsTo ?? ''} onChange={(e) => move(current, e.target.value || null)} className={fieldClass}>
              <option value="">没有上级</option>
              <option value={ORG_USER_NODE}>你</option>
              {people.filter((id) => id !== current).map((id) => {
                const refused = moveRefusal(draft, current, id) !== null;
                return <option key={id} value={id} disabled={refused}>{label(id)}{refused ? '（是他的下属）' : ''}</option>;
              })}
            </select>
          </div>
          <div>
            <label htmlFor={`${uid}-unit`} className="block mb-1 text-ao-body text-ao-secondary">部门</label>
            <select id={`${uid}-unit`} data-testid="org-chart-department" value={memberOf(current)?.departmentId ?? ''} onChange={(e) => onChange(setDepartment(draft, current, e.target.value || null))} className={fieldClass}>
              <option value="">没有部门</option>
              {draft.departments.map((d) => <option key={d.id} value={d.id}>{d.name}</option>)}
            </select>
          </div>
        </div>
      ) : <p className="text-ao-caption text-ao-muted">点一张卡片，可以改他的上级和部门。</p>}

      <div className="mt-3 flex flex-wrap items-center gap-1.5" data-testid="org-departments">
        <span className="mr-1 text-ao-body text-ao-secondary">部门</span>
        {draft.departments.map((d) => (
          <span key={d.id} className="h-7 pl-2.5 pr-1 rounded-full border border-ao-hairline flex items-center gap-1 text-ao-body text-ao-primary">
            {d.name}
            <button type="button" aria-label={`删除部门 ${d.name}`} title="删除，里面的人变成没有部门" onClick={() => onChange(removeDepartment(draft, d.id))} className="w-5 h-5 rounded-full flex items-center justify-center text-ao-muted hover:text-ao-primary cursor-pointer">
              <X className="w-3 h-3" aria-hidden="true" />
            </button>
          </span>
        ))}
        <input
          aria-label="新部门名称" data-testid="org-department-name" value={department} placeholder="新部门" autoComplete="off" aria-invalid={departmentNote ? true : undefined}
          onChange={(e) => { setDepartmentName(e.target.value); setDepartmentNote(null); }}
          onKeyDown={(e) => { if (e.key === 'Enter' && !composing(e.nativeEvent)) { e.preventDefault(); add(); } }}
          className={`${fieldClass} !w-28`}
        />
        <button type="button" data-testid="org-department-add" onClick={add} className="h-7 px-2 rounded-md flex items-center gap-1 text-ao-body text-ao-secondary ao-btn-quiet cursor-pointer"><Plus className="w-3 h-3" aria-hidden="true" />加部门</button>
        {departmentNote && <span role="alert" className="text-ao-caption text-red-600 dark:text-red-400">{departmentNote}</span>}
      </div>
    </section>
  );
};
