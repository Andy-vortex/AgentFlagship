import React, { useCallback, useId, useState } from 'react';
import { ArrowDown, ArrowUp, Check, Pencil, Plus, Trash2, X } from 'lucide-react';
import type { OrgGrantKey, OrgPositionInput } from '@agent-office/shared';
import { ORG_BADGES, ORG_GRANT_INFO, ORG_LIMITS, ORG_MCP_TOOLS, ORG_TASK_ROLES } from '@agent-office/shared/org';
import { ORG_BADGE_COLOR, ORG_BADGE_NAME } from '../../org/badges.ts';
import { GUARD_COOLING_CLASS, GuardLabel } from '../GuardLabel';
import { oneClickPerBurst } from '../oneClick.ts';
import { agreesTo, useGuardCooling, whyNot } from '../pressOrigin.ts';
import { useSecondPress } from '../secondPress.ts';
import {
  holdersOf, movePosition, patchDuties, patchGrants, patchPosition, payTyped, removePosition, settled, toggleRole, typePay, type DraftProblem, type OrgDraft,
} from './orgDraft.ts';
import { PAY_TEXT, payMoved, payMovedText, type PayOrg } from './orgPay.ts';
import { GRANT_TEXT, ORG_TEXT, ROLE_TEXT, mcpToolName, orgText } from './orgText.ts';
import { GrantList } from './GrantList';
import { skillText } from './allowList.ts';
import { useSkillOptions } from './skillNames.ts';
import { BadgeMark } from './BadgeMark';
import { REMOVED_WHILE_HELD } from './enforceText.ts';
import { BADGE_SHAPES, OWN_SHAPES, badgeLook } from '../../org/badgeShapes.ts';

const inputClass =
  'w-full h-7 px-2 rounded-md bg-ao-surface border outline-none text-ao-body text-ao-primary placeholder:text-ao-muted transition-colors';
const edge = (bad: boolean) => (bad ? 'border-red-500/60' : 'border-ao-hairline focus:border-ao-strong');
const iconButton = 'w-7 h-7 rounded-md flex items-center justify-center text-ao-secondary ao-btn cursor-pointer disabled:cursor-not-allowed disabled:opacity-50';

interface PositionEditorProps {
  draft: OrgDraft;
  position: OrgPositionInput;
  /** The number of the shape on its badge (draftShapes). */
  badgeShape: number;
  problems: readonly DraftProblem[];
  /** The salary multiplier that is saved, also for a deleted position made anew under its name; null for a new one. */
  savedPct: number | null;
  /** What is saved: who loses which multiplier with this position is said against it. */
  stored: PayOrg;
  /** Whether the limits are in effect; when not, each one says so. */
  enforced: boolean;
  nameOf: (agentId: string) => string;
  onChange: (draft: OrgDraft) => void;
}

const TOOL_OPTIONS = ORG_MCP_TOOLS.map((key) => ({ key, name: mcpToolName(key) }));

/** What an empty number means (see GRANT_TEXT and org/memberOrg.ts grantValue). */
const EMPTY_NUMBER: Partial<Record<OrgGrantKey, string>> = { maxAttempts: `默认 ${ORG_LIMITS.maxAttempts.max}`, timeLimitSecs: '跟随通用' };

const NotInEffect: React.FC = () => (
  <span className="shrink-0 px-1.5 rounded border border-ao-hairline text-ao-caption text-ao-muted" data-testid="org-grant-inactive">{ORG_TEXT.inactiveTag}</span>
);

const Problem: React.FC<{ id: string; text: string | undefined }> = ({ id, text }) =>
  text ? <p id={id} className="mt-1 text-ao-caption text-red-600 dark:text-red-400">{text}</p> : null;

export const PositionEditor: React.FC<PositionEditorProps> = ({ draft, position, badgeShape, savedPct, stored, problems, enforced, nameOf, onChange }) => {
  const uid = useId();
  const [removing, setRemoving] = useState(false);
  const [removeNotTaken, setRemoveNotTaken] = useState('');
  const skills = useSkillOptions();
  const { id, grants, duties } = position;
  const problem = (field: string) => problems.find((p) => p.positionId === id && p.field === field)?.text;
  const index = draft.positions.findIndex((p) => p.id === id);
  const holders = holdersOf(draft, id);
  const only = draft.positions.length <= ORG_LIMITS.positions.min;
  const words = orgText(enforced);
  const look = badgeLook(badgeShape);
  const remove = () => { setRemoving(false); setRemoveNotTaken(''); onChange(removePosition(draft, id)); };
  const removeGuard = removing && holders.length > 0 ? `org-position-remove ${id}` : '';
  const removeCooling = useGuardCooling(removeGuard);
  const removeShowing = JSON.stringify([id, holders]);
  const onRemoveChanged = useCallback(() => setRemoveNotTaken(''), []);
  const removeSecond = useSecondPress<string>(removeGuard ? [removeShowing] : [], onRemoveChanged);

  const grantRow = (key: OrgGrantKey) => {
    const { label, note } = GRANT_TEXT[key];
    const value = grants[key] ?? null;
    const inputId = `${uid}-${key}`;
    const noteId = `${inputId}-note`;
    const bad = problem(key);
    const text = (
      <span className="min-w-0 flex-1">
        <span className="text-ao-body text-ao-primary">{label}</span>
        {note && <span id={noteId} className="block text-ao-caption text-ao-muted">{note}</span>}
      </span>
    );
    if (typeof value === 'boolean') {
      return (
        <label key={key} htmlFor={inputId} className="flex items-start gap-2 py-1.5 cursor-pointer">
          <input
            id={inputId} type="checkbox" data-testid={`org-grant-${key}`} checked={value} aria-describedby={note ? noteId : undefined}
            onChange={(e) => onChange(patchGrants(draft, id, { [key]: e.target.checked }))}
            className="mt-0.5 w-3 h-3 accent-[var(--ao-accent)] cursor-pointer shrink-0"
          />
          {text}{!enforced && <NotInEffect />}
        </label>
      );
    }
    if (key === 'roles') {
      return (
        <div key={key} role="group" aria-label={label} className="py-1.5">
          <div className="flex items-start gap-2">{text}{!enforced && <NotInEffect />}</div>
          <div className="mt-1.5 flex flex-wrap gap-1.5">
            {ORG_TASK_ROLES.map((role) => (
              <button
                key={role} type="button" aria-pressed={grants.roles.includes(role)} data-testid={`org-role-${role}`}
                onClick={() => onChange(patchGrants(draft, id, { roles: toggleRole(grants.roles, role) }))}
                className={`h-6 px-2.5 rounded-full border text-ao-caption cursor-pointer transition-colors ${grants.roles.includes(role)
                  ? 'border-ao-accent bg-ao-accent-soft text-ao-primary font-medium' : 'border-ao-hairline text-ao-muted hover:text-ao-primary'}`}
              >
                {ROLE_TEXT[role]}
              </button>
            ))}
          </div>
        </div>
      );
    }
    if (key === 'writeScope') {
      return (
        <div key={key} className="py-1.5">
          <label htmlFor={inputId} className="flex items-start gap-2">{text}{!enforced && <NotInEffect />}</label>
          <textarea
            id={inputId} data-testid="org-grant-writeScope" rows={Math.min(5, Math.max(2, grants.writeScope.length))} spellCheck={false}
            value={grants.writeScope.join('\n')} placeholder="不限" aria-invalid={bad ? true : undefined}
            aria-describedby={bad ? `${inputId}-bad` : noteId}
            onChange={(e) => onChange(patchGrants(draft, id, { writeScope: e.target.value ? e.target.value.split('\n') : [] }))}
            className={`mt-1.5 w-full px-2 py-1 rounded-md bg-ao-surface border outline-none resize-none font-mono text-ao-body text-ao-primary placeholder:text-ao-muted ${edge(!!bad)}`}
          />
          <Problem id={`${inputId}-bad`} text={bad} />
        </div>
      );
    }
    if (key === 'skills' || key === 'mcpTools') {
      return (
        <div key={key} className="py-1.5">
          <div className="flex items-start gap-2">{text}{!enforced && <NotInEffect />}</div>
          <GrantList
            name={key} label={label} noteId={noteId} list={grants[key]} options={key === 'skills' ? skills : TOOL_OPTIONS}
            nameOf={key === 'skills' ? skillText(skills) : mcpToolName} onChange={(list) => onChange(patchGrants(draft, id, { [key]: list }))}
          />
          <Problem id={`${inputId}-bad`} text={bad} />
        </div>
      );
    }
    return (
      <div key={key} className="py-1.5">
        <div className="flex items-start gap-2">
          <label htmlFor={inputId} className="min-w-0 flex-1">{text}</label>
          <input
            id={inputId} type="text" inputMode="numeric" data-testid={`org-grant-${key}`} placeholder={EMPTY_NUMBER[key] ?? '不限'} value={typeof value !== 'number' || Number.isNaN(value) ? '' : String(value)}
            aria-invalid={bad ? true : undefined} aria-describedby={bad ? `${inputId}-bad` : noteId}
            onChange={(e) => {
              const digits = e.target.value.replace(/\D/g, '').slice(0, 6);
              onChange(patchGrants(draft, id, { [key]: digits ? Number(digits) : null }));
            }}
            className={`${inputClass} !w-20 text-right tabular-nums ${edge(!!bad)}`}
          />
          {!enforced && <NotInEffect />}
        </div>
        <Problem id={`${inputId}-bad`} text={bad} />
      </div>
    );
  };

  return (
    <section aria-label={`职位：${position.name || '未命名'}`} data-testid="org-position-editor" className="min-w-0 space-y-4">
      <div className="flex items-end gap-2">
        <div className="min-w-0 flex-1">
          <label htmlFor={`${uid}-name`} className="block mb-1 text-ao-body text-ao-secondary">职位名称</label>
          <input
            id={`${uid}-name`} data-testid="org-position-name" value={position.name} autoComplete="off" spellCheck={false}
            aria-invalid={problem('name') ? true : undefined} aria-describedby={problem('name') ? `${uid}-name-bad` : undefined}
            onChange={(e) => onChange(patchPosition(draft, id, { name: e.target.value }))}
            className={`${inputClass} ${edge(!!problem('name'))}`}
          />
        </div>
        <div className="w-28 shrink-0">
          <label htmlFor={`${uid}-rank`} className="block mb-1 text-ao-body text-ao-secondary">职级</label>
          <select
            id={`${uid}-rank`} data-testid="org-position-rank" value={position.rank} onChange={(e) => onChange(patchPosition(draft, id, { rank: Number(e.target.value) }))}
            className={`${inputClass} ${edge(false)}`}
          >
            {Array.from({ length: ORG_LIMITS.rank.max }, (_, i) => i + 1).map((n) => <option key={n} value={n}>{n === 1 ? '1（最高）' : n}</option>)}
          </select>
        </div>
        <button type="button" className={iconButton} aria-label="上移" title="上移" disabled={index === 0} onClick={() => onChange(movePosition(draft, id, -1))}><ArrowUp className="w-3.5 h-3.5" aria-hidden="true" /></button>
        <button type="button" className={iconButton} aria-label="下移" title="下移" disabled={index === draft.positions.length - 1} onClick={() => onChange(movePosition(draft, id, 1))}><ArrowDown className="w-3.5 h-3.5" aria-hidden="true" /></button>
        <button
          type="button" className={iconButton} aria-label="删除这个职位" title={only ? '至少保留一个职位' : '删除这个职位'} disabled={only} data-testid="org-position-remove"
          onClick={() => (holders.length ? setRemoving(true) : remove())}
        ><Trash2 className="w-3.5 h-3.5" aria-hidden="true" /></button>
      </div>
      <Problem id={`${uid}-name-bad`} text={problem('name')} />
      {removing && holders.length > 0 && (
        <div role="alert" data-testid="org-position-remove-confirm" data-focus-place {...oneClickPerBurst} className="p-3 rounded-lg border border-amber-500/60 bg-amber-500/10 space-y-2">
          <p className="text-ao-body text-ao-primary">{holders.map(nameOf).join('、')} 正担任这个职位，删掉后会变成没有职位{words.afterRemoval}{enforced && REMOVED_WHILE_HELD}</p>
          {payMoved(stored, settled(removePosition(draft, id))).filter((row) => holders.includes(row.id)).map((row) => (
            <p key={row.id} data-testid={`org-position-remove-pay-${row.id}`} className="text-ao-body text-ao-primary break-words">{nameOf(row.id)}：{payMovedText(row)}</p>
          ))}
          <div className="flex gap-2">
            <button
              type="button"
              data-testid="org-position-remove-yes"
              aria-disabled={removeCooling || undefined}
              {...agreesTo(
                removeGuard,
                (waited) => {
                  if (!waited || removeSecond.press(removeShowing, removeShowing, false, waited) !== 'agree') {
                    setRemoveNotTaken(whyNot('just-changed', '没有删除', '删除职位说明', '仍然删除', 'delete'));
                    return false;
                  }
                  remove();
                  return true;
                },
                (why) => setRemoveNotTaken(whyNot(why, '没有删除', '删除职位说明', '仍然删除', 'delete')),
              )}
              className={`h-7 px-3 rounded-md text-ao-body text-ao-primary ao-btn cursor-pointer${removeCooling ? ` ${GUARD_COOLING_CLASS}` : ''}`}
            >
              <GuardLabel label="仍然删除" cooling={removeCooling} />
            </button>
            <button type="button" onClick={() => { setRemoving(false); setRemoveNotTaken(''); }} className="h-7 px-3 rounded-md text-ao-body text-ao-secondary ao-btn-quiet cursor-pointer">不删了</button>
          </div>
          {removeNotTaken && <p role="alert" data-testid="org-position-remove-not-meant" className="text-ao-caption text-red-600 dark:text-red-400">{removeNotTaken}</p>}
        </div>
      )}
      <div role="group" aria-label="职位颜色" className="flex flex-wrap items-center gap-x-1 gap-y-1">
        <BadgeMark look={look} color={ORG_BADGE_COLOR[position.badge]} size={20} className="mr-1" />
        <span className="mr-1 text-ao-body text-ao-secondary">颜色</span>
        {/* Each says its name: a colour alone is not told apart by everybody. */}
        {ORG_BADGES.map((badge) => {
          const chosen = position.badge === badge;
          return (
            <button
              key={badge} type="button" aria-pressed={chosen}
              onClick={() => onChange(patchPosition(draft, id, { badge }))}
              className={`h-6 px-1.5 rounded-md border flex items-center gap-1 text-ao-caption cursor-pointer ${chosen ? 'border-ao-primary text-ao-primary font-medium' : 'border-transparent text-ao-secondary hover:bg-ao-hover'}`}
            >
              <span aria-hidden="true" className="w-3 h-3 rounded-full flex items-center justify-center" style={{ backgroundColor: ORG_BADGE_COLOR[badge] }}>
                {chosen && <Check data-chosen="" className="w-2.5 h-2.5 text-white" strokeWidth={3.5} />}
              </span>
              {ORG_BADGE_NAME[badge]}
            </button>
          );
        })}
        <span data-testid="org-badge-words" className="ml-1 text-ao-caption text-ao-muted">{look.inverse && '白底'}{ORG_BADGE_NAME[position.badge]}色{BADGE_SHAPES[look.shape].name}</span>
      </div>
      <p data-testid="org-badge-note" className="!mt-1 text-ao-caption text-ao-muted">
        图形由程序分配，每个职位都不一样，改名、换颜色都不会变。{look.inverse && `自己建的职位超过 ${OWN_SHAPES} 个后图形会再用一遍，这时改成白底彩色图形来区分。`}
      </p>

      <div className="pt-3 border-t border-ao-hairline">
        <div className="flex items-start gap-2">
          <label htmlFor={`${uid}-pay`} className="min-w-0 flex-1">
            <span className="block text-ao-body font-medium text-ao-primary">{PAY_TEXT.title}（{ORG_LIMITS.payMultiplierPct.min}% 到 {ORG_LIMITS.payMultiplierPct.max}%）</span>
            <span id={`${uid}-pay-note`} data-testid="org-position-pay-note" className="block text-ao-caption text-ao-muted">{PAY_TEXT.effect}</span>
          </label>
          <input
            id={`${uid}-pay`} type="text" inputMode="numeric" autoComplete="off" data-testid="org-position-pay" value={payTyped(draft, position)}
            aria-invalid={problem('payMultiplierPct') ? true : undefined} aria-describedby={`${uid}-pay-note${problem('payMultiplierPct') ? ` ${uid}-pay-bad` : ''}`}
            onChange={(e) => onChange(typePay(draft, id, e.target.value))}
            className={`${inputClass} !w-20 text-right tabular-nums ${edge(!!problem('payMultiplierPct'))}`}
          />
          <span aria-hidden="true" className="leading-7 text-ao-body text-ao-secondary">%</span>
        </div>
        <Problem id={`${uid}-pay-bad`} text={problem('payMultiplierPct')} />
        {savedPct !== null && !draft.saved.some((p) => p.id === id) && (
          <p data-testid="org-position-pay-same" className="mt-1 text-ao-caption text-ao-primary">{PAY_TEXT.sameName}</p>
        )}
        {savedPct !== null && savedPct !== position.payMultiplierPct && (
          <p data-testid="org-position-pay-changed" className="mt-1 flex items-center gap-1.5 text-ao-caption text-ao-primary">
            <Pencil className="w-3 h-3 shrink-0" aria-hidden="true" />已改动，还没有保存：现在是 {savedPct}%。
          </p>
        )}
      </div>

      <div className="pt-3 border-t border-ao-hairline">
        <h4 className="text-ao-body font-medium text-ao-primary">{words.softTitle}</h4>
        <p className="mb-2 text-ao-caption text-ao-muted">{words.softBody}</p>
        <label htmlFor={`${uid}-summary`} className="flex justify-between mb-1 text-ao-body text-ao-secondary">
          <span>一句话说明</span><span aria-hidden="true" className="text-ao-caption text-ao-muted">{[...duties.summary.trim()].length}/{ORG_LIMITS.dutySummary.max}</span>
        </label>
        <input
          id={`${uid}-summary`} data-testid="org-duty-summary" value={duties.summary} autoComplete="off" aria-invalid={problem('summary') ? true : undefined}
          aria-describedby={problem('summary') ? `${uid}-summary-bad` : undefined}
          onChange={(e) => onChange(patchDuties(draft, id, { summary: e.target.value }))} className={`${inputClass} ${edge(!!problem('summary'))}`}
        />
        <Problem id={`${uid}-summary-bad`} text={problem('summary')} />
        <ul className="mt-2 space-y-1.5" aria-label="具体职责">
          {duties.items.map((item, i) => (
            <li key={i}>
              <div className="flex items-center gap-1.5">
                <input
                  value={item} aria-label={`具体职责第 ${i + 1} 条`} data-testid={`org-duty-item-${i}`} placeholder="例如：完成后说明改了什么" aria-invalid={problem(`items.${i}`) ? true : undefined}
                  onChange={(e) => onChange(patchDuties(draft, id, { items: duties.items.map((x, j) => (j === i ? e.target.value : x)) }))}
                  className={`${inputClass} ${edge(!!problem(`items.${i}`))}`}
                />
                <button type="button" className={`${iconButton} shrink-0`} aria-label={`删除第 ${i + 1} 条职责`} onClick={() => onChange(patchDuties(draft, id, { items: duties.items.filter((_, j) => j !== i) }))}>
                  <X className="w-3.5 h-3.5" aria-hidden="true" />
                </button>
              </div>
              <Problem id={`${uid}-item-${i}-bad`} text={problem(`items.${i}`)} />
            </li>
          ))}
        </ul>
        {duties.items.length < ORG_LIMITS.dutyItems.maxCount && (
          <button type="button" data-testid="org-duty-add" onClick={() => onChange(patchDuties(draft, id, { items: [...duties.items, ''] }))} className="mt-2 h-7 px-2 rounded-md flex items-center gap-1 text-ao-body text-ao-secondary ao-btn-quiet cursor-pointer">
            <Plus className="w-3 h-3" aria-hidden="true" />加一条职责
          </button>
        )}
      </div>

      <div className="pt-3 border-t border-ao-hairline">
        <h4 className="text-ao-body font-medium text-ao-primary">{words.hardTitle}</h4>
        <p className="text-ao-caption text-ao-muted">{words.hardNote}</p>
        <div className="mt-1 divide-y divide-ao-hairline">{ORG_GRANT_INFO.map(({ key }) => grantRow(key))}</div>
      </div>
    </section>
  );
};
