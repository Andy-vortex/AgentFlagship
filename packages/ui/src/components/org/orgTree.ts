// The organization chart as data: who reports to whom, where each card goes, and which moves are refused.
// Pure; the drawing is OrgChart.tsx. Works on the page's draft, so nothing here is saved by itself.
import { ORG_LIMITS, ORG_USER_NODE } from '@agent-office/shared/org';
import type { OrgDepartmentInput, OrgMemberInput } from '@agent-office/shared';
import { hasForbidden } from '../../world/model.ts';
import { cleanName } from './orgDraft.ts';
import type { OrgDraft } from './orgDraft.ts';

export interface OrgTreeNode { id: string; children: OrgTreeNode[] }
export interface OrgTree {
  /** People who report to the user, each with everyone below them. */
  roots: OrgTreeNode[];
  /** People with no superior, one who is not shown, or caught in a circle: not placed yet. */
  loose: string[];
}

const superiorOf = (draft: OrgDraft, id: string): string | null => draft.members.find((m) => m.agentId === id)?.reportsTo ?? null;

/** `people`: everyone the page lists, in display order; siblings keep that order. */
export function treeOf(draft: OrgDraft, people: readonly string[]): OrgTree {
  const placed = new Set<string>();
  const below = (superior: string): OrgTreeNode[] =>
    people.filter((id) => superiorOf(draft, id) === superior).map((id) => {
      placed.add(id);
      return { id, children: below(id) };
    });
  const roots = below(ORG_USER_NODE);
  return { roots, loose: people.filter((id) => !placed.has(id)) };
}

/** Everyone below `id`, however deep (a circle in the data ends where it began). */
export function subordinatesOf(draft: OrgDraft, id: string): Set<string> {
  const out = new Set<string>();
  const visit = (superior: string) => {
    for (const m of draft.members) {
      if (m.reportsTo !== superior || m.agentId === id || out.has(m.agentId)) continue;
      out.add(m.agentId);
      visit(m.agentId);
    }
  };
  visit(id);
  return out;
}

export type MoveRefusal = 'self' | 'circle';

/** Why `id` cannot report to `to`; null when it can. The local service refuses a circle too. */
export function moveRefusal(draft: OrgDraft, id: string, to: string | null): MoveRefusal | null {
  if (to === id) return 'self';
  return to !== null && to !== ORG_USER_NODE && subordinatesOf(draft, id).has(to) ? 'circle' : null;
}

/** What the card under a held one says: letting go moves it there, or why it does not. */
export function dropHint(draft: OrgDraft, id: string, to: string): { ok: boolean; text: string } {
  return moveRefusal(draft, id, to) === null ? { ok: true, text: '放到这里' } : { ok: false, text: '不能放：会绕成一圈' };
}

function patchMember(draft: OrgDraft, id: string, patch: Partial<Omit<OrgMemberInput, 'agentId'>>): OrgDraft {
  if (draft.members.some((m) => m.agentId === id)) {
    return { ...draft, members: draft.members.map((m) => (m.agentId === id ? { ...m, ...patch } : m)) };
  }
  return { ...draft, members: [...draft.members, { agentId: id, positionId: null, departmentId: null, reportsTo: null, personalDuty: '', limits: {}, ...patch }] };
}

/** Moves someone, with everyone below them, under `to`. A refused move returns the same draft. */
export function setSuperior(draft: OrgDraft, id: string, to: string | null): OrgDraft {
  return moveRefusal(draft, id, to) || superiorOf(draft, id) === to ? draft : patchMember(draft, id, { reportsTo: to });
}

export function setDepartment(draft: OrgDraft, id: string, departmentId: string | null): OrgDraft {
  return patchMember(draft, id, { departmentId });
}

// ---- departments ------------------------------------------------------------------------------

export function newDepartmentId(random: () => string = () => crypto.randomUUID()): string {
  return `dept_${random().replace(/-/g, '').slice(0, 16)}`;
}

/** Why a department cannot be called that; null when it can. */
export function departmentProblem(draft: OrgDraft, name: string): string | null {
  const text = cleanName(name);
  const { min, max } = ORG_LIMITS.departmentName;
  if (hasForbidden(text)) return '不能包含换行或不可见的控制字符';
  if ([...text].length < min) return '先填部门名称';
  if ([...text].length > max) return `最多 ${max} 个字`;
  if (draft.departments.some((d) => cleanName(d.name) === text)) return '已经有这个部门了';
  return draft.departments.length >= ORG_LIMITS.departments.max ? `最多 ${ORG_LIMITS.departments.max} 个部门` : null;
}

export function addDepartment(draft: OrgDraft, id: string, name: string): OrgDraft {
  if (departmentProblem(draft, name)) return draft;
  const department: OrgDepartmentInput = { id, name: cleanName(name), sortOrder: Math.max(-1, ...draft.departments.map((d) => d.sortOrder)) + 1 };
  return { ...draft, departments: [...draft.departments, department] };
}

export function removeDepartment(draft: OrgDraft, id: string): OrgDraft {
  return {
    ...draft,
    departments: draft.departments.filter((d) => d.id !== id),
    members: draft.members.map((m) => (m.departmentId === id ? { ...m, departmentId: null } : m)),
  };
}

// ---- where the cards go -----------------------------------------------------------------------

export const CARD = { width: 148, height: 54, gapX: 14, gapY: 30, stackGap: 8, indent: 18 } as const;

export interface CardPlace { id: string; x: number; y: number }
export interface OrgChartLayout {
  width: number;
  height: number;
  /** The user first (ORG_USER_NODE), then everyone placed. */
  cards: CardPlace[];
  /** SVG paths from a superior to each direct subordinate. */
  lines: { to: string; path: string }[];
}

/**
 * A top-down tree: each superior centred over the row of their people. Several people with nobody below them
 * are stacked in one column instead of a row, so a team of doers does not make the chart wide.
 */
export function layoutTree(roots: readonly OrgTreeNode[]): OrgChartLayout {
  const { width: W, height: H, gapX, gapY, stackGap, indent } = CARD;
  const cards: CardPlace[] = [];
  const lines: OrgChartLayout['lines'] = [];
  let bottom: number = H;
  const stacks = (node: OrgTreeNode) => node.children.length > 1 && node.children.every((c) => !c.children.length);
  const widthOf = (node: OrgTreeNode): number => {
    if (!node.children.length) return W;
    if (stacks(node)) return W + indent;
    return Math.max(W, node.children.reduce((sum, c) => sum + widthOf(c), 0) + gapX * (node.children.length - 1));
  };
  const put = (node: OrgTreeNode, left: number, y: number): number => {
    const span = widthOf(node);
    bottom = Math.max(bottom, y + H);
    if (stacks(node)) {
      const x = left;
      cards.push({ id: node.id, x, y });
      node.children.forEach((c, i) => {
        const cy = y + H + gapY / 2 + i * (H + stackGap);
        cards.push({ id: c.id, x: x + indent, y: cy });
        lines.push({ to: c.id, path: `M${x + indent / 2} ${y + H}V${cy + H / 2}H${x + indent}` });
        bottom = Math.max(bottom, cy + H);
      });
      return x + W / 2;
    }
    let at = left + (span - (node.children.reduce((sum, c) => sum + widthOf(c), 0) + gapX * Math.max(0, node.children.length - 1))) / 2;
    const centres = node.children.map((c) => {
      const centre = put(c, at, y + H + gapY);
      at += widthOf(c) + gapX;
      return centre;
    });
    const centre = centres.length ? (centres[0] + centres[centres.length - 1]) / 2 : left + span / 2;
    cards.push({ id: node.id, x: centre - W / 2, y });
    node.children.forEach((c, i) => lines.push({ to: c.id, path: `M${centre} ${y + H}V${y + H + gapY / 2}H${centres[i]}V${y + H + gapY}` }));
    return centre;
  };
  const top: OrgTreeNode = { id: ORG_USER_NODE, children: [...roots] };
  put(top, 0, 0);
  const user = cards.findIndex((c) => c.id === ORG_USER_NODE);
  cards.unshift(...cards.splice(user, 1));
  return { width: Math.max(...cards.map((c) => c.x + W)), height: bottom, cards, lines };
}

/** The card under a point of the chart, for dropping; null between cards. */
export function cardAt(layout: OrgChartLayout, x: number, y: number): string | null {
  return layout.cards.find((c) => x >= c.x && x <= c.x + CARD.width && y >= c.y && y <= c.y + CARD.height)?.id ?? null;
}
