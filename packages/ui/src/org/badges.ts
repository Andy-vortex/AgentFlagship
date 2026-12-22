// Position badge colours: the one table for the organization page's dots, the 3D office card and, later,
// the badge a person wears. Always drawn as a small shape next to the position's name, never as text or
// as the only signal, so 3:1 against both themes' surfaces is enough (test/org-store.test.ts checks it).
import type { OrgBadge } from '@agent-office/shared';

export const ORG_BADGE_COLOR: Readonly<Record<OrgBadge, string>> = {
  gray: '#76859b',
  red: '#e0494d',
  orange: '#dd6418',
  amber: '#b97a0b',
  green: '#2f9a56',
  teal: '#14938a',
  blue: '#3b82e6',
  indigo: '#6f73ea',
  purple: '#9b62e0',
  pink: '#db4f92',
  gold: '#a8841a',
};

export const ORG_BADGE_NAME: Readonly<Record<OrgBadge, string>> = {
  gray: '灰', red: '红', orange: '橙', amber: '琥珀', green: '绿', teal: '青', blue: '蓝', indigo: '靛', purple: '紫', pink: '粉', gold: '金',
};
