// The words at the foot of 「布置办公室」 (block ARR). That something was moved, put out or put away is said only once the kernel
// has it; until then it is on its way, and without an answer nobody knows. Pure; test/office3d/arrangeSaid.test.ts.
import { CircleHelp, Hourglass, type LucideIcon } from 'lucide-react';
import type { FurniturePlacement, WorldLayout } from '@agent-office/shared';
import type { LayoutChange, LayoutOutcome, LayoutSaveState } from '../../world/layoutQueue.ts';
import { cellText, type FurnitureRow } from './companyFurniture.ts';

/** What the user did last, or what a click in the picture found. */
export type Said =
  | { kind: 'text'; text: string }
  /** A piece was selected; where it stands is read when it is said. */
  | { kind: 'picked'; ownedId: string }
  /**
   * `target`: the piece or the decor place. `done` is given where the piece stands when it is said (null: nowhere, or on its way),
   * for another page may move it later. `earlier`: how the press before this one on the same thing ended. `extra`: a second press right after it was not counted.
   */
  | { kind: 'act'; target: string; doing: string; done: Done; state: 'sending' | 'stored'; earlier?: 'stored' | 'refused'; extra?: true };

export type Done = (at: string | null) => string;

export const NOTHING: Said = { kind: 'text', text: '' };
export const NOT_COUNTED = '后面紧跟着的那一下没有算。';

export const targetOf = (change: LayoutChange): string => ('ownedId' in change && change.kind !== 'chooseDecor' ? change.ownedId : (change as { slot: string }).slot);

export type Saving = 'sending' | 'unknown';

/** What has not been confirmed yet, by piece or decor place. Only the first was sent without an answer; the others wait behind it. */
export function savingOf(save: Pick<LayoutSaveState, 'changes' | 'failed'>): ReadonlyMap<string, Saving> {
  return new Map(save.changes.map((c, i) => [targetOf(c), save.failed && i === 0 ? 'unknown' : 'sending'] as const).reverse());
}

export const SAVING_STATE: Readonly<Record<Saving, { label: string; Icon: LucideIcon }>> = {
  sending: { label: '正在存', Icon: Hourglass },
  unknown: { label: '不知道存没存上', Icon: CircleHelp },
};

/** 挪, 转, 摆上, 收回 or 换上, seen from what the kernel's layout says now. */
export function verbOf(change: LayoutChange, stored: Pick<WorldLayout, 'placements'> | null): string {
  if (change.kind === 'putAway') return '收回仓库';
  if (change.kind !== 'place') return '换上';
  const was: FurniturePlacement | undefined = stored?.placements.find(p => p.ownedId === change.ownedId);
  if (!was) return '摆上';
  return was.col === change.col && was.row === change.row ? '转成' : '挪成';
}

/** While no answer came: what is not known, and what reading the office again said. */
export function unknownText(save: LayoutSaveState, stored: Pick<WorldLayout, 'placements'> | null, nameOf: (itemId: string) => string): string {
  const [first, ...rest] = save.changes;
  if (!save.failed || !first) return '';
  const name = 'itemId' in first ? nameOf(first.itemId) : '默认装修';
  const verb = verbOf(first, stored);
  return `不知道「${name}」有没有${verb}：没收到本地服务的回答。`
    + (save.checked ? `重新读过一次，还没有${verb}。` : '现在也读不到最新的布置。')
    + (rest.length ? `后面还有 ${rest.length} 处改动没送出去。` : '')
    + (save.retrying ? '过一会儿会自动再试。' : '自动重试也没成功。');
}

/** The line itself. */
export function saidText(said: Said, rows: readonly FurnitureRow[], saving: ReadonlyMap<string, Saving>): string {
  if (said.kind === 'text') return said.text;
  if (said.kind === 'picked') {
    const row = rows.find(r => r.ownedId === said.ownedId);
    if (!row?.placement) return '';
    // Where it stands is not said while that is still on its way.
    return `选中了${row.item.name}${saving.has(said.ownedId) ? '' : `，${cellText(row.placement)}`}。用清单里的方向按钮挪动。`;
  }
  // Refused or without an answer: the lines above say so, and here nothing is claimed.
  const unsure = saving.get(said.target);
  const placement = unsure ? null : rows.find(r => r.ownedId === said.target)?.placement;
  const at = placement ? cellText(placement) : null;
  // After a refused one 「往右挪一格」 would count from a place it never had: only where it stands now is said.
  const after = said.earlier === 'refused' ? '后一下存上了：' : '';
  const main = said.state === 'stored' ? after + (after && at ? `按最后的样子摆好了，现在${at}。` : said.done(at)) : unsure === 'sending' ? said.doing : unsure ? beforeIt(said) : '';
  return main + (said.extra ? NOT_COUNTED : '');
}

/** The press before is stored while this one is not: said, or 没挪成 would pass for both. */
const beforeIt = (said: Said & { kind: 'act' }) => (said.earlier === 'stored' ? '前一下存上了。' : '');

/** The answer to an older press on the same thing, heard while the newer one is still open. */
export function earlierSaid(said: Said, target: string, outcome: LayoutOutcome): Said {
  if (said.kind !== 'act' || said.target !== target || said.state !== 'sending' || (!outcome.ok && outcome.reason !== 'refused')) return said;
  return { ...said, earlier: outcome.ok ? 'stored' : 'refused' };
}

/** What an answer makes of the line; `refusal`: why not, when the lines above do not say it already. */
export function settledSaid(said: Said, outcome: LayoutOutcome, refusal: string): Said {
  if (said.kind !== 'act') return said;
  if (outcome.ok) return { ...said, state: 'stored' };
  if (outcome.reason === 'dropped') return { kind: 'text', text: '没有存上：小世界已经换过了。' };
  return { kind: 'text', text: (outcome.reason === 'refused' ? refusal + beforeIt(said) : '') + (said.extra ? NOT_COUNTED : '') };
}
