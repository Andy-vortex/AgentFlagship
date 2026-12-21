// The keyboard shortcuts of the 3D office: one table drives both what the keys do (Office3DView) and what
// the 「?」 help lists (ui/ShortcutHelp.tsx). Pure; covered by test/office3d/shortcuts.test.ts.
//
// Rules (design 2.5): the keys work only while focus is inside the 3D view; never while typing in a
// field or inside a card, panel or dialog of the view; never with Ctrl, ⌘ or Alt held, so the app's own
// shortcuts (⌘/Ctrl + K, B, J, «,», N) and the browser's (Ctrl + 0, +, -) are left alone.
import { ZONE_IDS, type ZoneId } from './officePlan.ts';

/** Short names of the zones, in key order (1–8). */
export const ZONE_LABEL: Readonly<Record<ZoneId, string>> = Object.freeze({
  desks: '工位', board: '白板', meeting: '会议', lounge: '休息', shop: '商店区', terrace: '露台', lobby: '大堂', executive: '高管室',
});

/** Zone label guaranteed to end with 「区」 where appropriate (avoids 「商店区区」「露台区」「大堂区」「高管室区」). */
export function zoneAreaLabel(zone: ZoneId): string {
  const label = ZONE_LABEL[zone];
  if (zone === 'terrace' || zone === 'lobby' || zone === 'executive') return label;
  return label.endsWith('区') ? label : `${label}区`;
}

/** Said when a zone key is pressed for a zone this office does not have yet. */
export function zoneLockedNote(zone: ZoneId): string {
  if (zone === 'meeting') return '会议区还没解锁：解锁「大开间」后才有会议桌，镜头先不动。';
  if (zone === 'terrace') return '露台还没解锁：买下「屋顶花园」后才有露台，镜头先不动。';
  if (zone === 'lobby') return '大堂还没解锁：买下「前台大堂」后才有大堂，镜头先不动。';
  if (zone === 'executive') return '高管室还没解锁：办公室扩建到最高一档后才有高管室，镜头先不动。';
  return `${zoneAreaLabel(zone)}还没解锁，镜头先不动。`;
}

export type ShortcutAction =
  | { kind: 'zone'; zone: ZoneId }
  | { kind: 'home' }
  | { kind: 'orbit'; azimuth: -1 | 0 | 1; polar: -1 | 0 | 1 }
  | { kind: 'pan'; right: -1 | 0 | 1; forward: -1 | 0 | 1 }
  | { kind: 'zoom'; dir: 1 | -1 }
  | { kind: 'help' };

export interface Shortcut {
  id: string;
  /** `KeyboardEvent.key` values that trigger it. */
  keys: readonly string[];
  /** Shift must be held (true), must not be held (false), or does not matter ('any', for ? and +). */
  shift: boolean | 'any';
  /** The keys as shown in the help. */
  label: string;
  description: string;
  group: 'view' | 'members';
  /**
   * What the view does. Null for keys listed in the help but handled elsewhere (the name tags and the
   * card already take Tab, Enter and Esc); the view does not bind those.
   */
  action: ShortcutAction | null;
}

export const SHORTCUT_GROUPS: ReadonlyArray<{ id: Shortcut['group']; title: string }> = [
  { id: 'view', title: '镜头' },
  { id: 'members', title: '成员' },
];

const zoneKeys: Shortcut[] = ZONE_IDS.map((zone, i) => ({
  id: `zone-${zone}`,
  keys: [String(i + 1)],
  shift: false,
  label: String(i + 1),
  description: `看${zoneAreaLabel(zone)}`,
  group: 'view',
  action: { kind: 'zone', zone },
}));

export const SHORTCUTS: readonly Shortcut[] = Object.freeze([
  { id: 'home', keys: ['0'], shift: false, label: '0', description: '回到默认视角', group: 'view', action: { kind: 'home' } },
  ...zoneKeys,
  { id: 'zoom-in', keys: ['+', '='], shift: 'any', label: '+', description: '拉近', group: 'view', action: { kind: 'zoom', dir: 1 } },
  { id: 'zoom-out', keys: ['-'], shift: 'any', label: '-', description: '拉远', group: 'view', action: { kind: 'zoom', dir: -1 } },
  { id: 'turn-left', keys: ['ArrowLeft'], shift: false, label: '←', description: '向左转', group: 'view', action: { kind: 'orbit', azimuth: -1, polar: 0 } },
  { id: 'turn-right', keys: ['ArrowRight'], shift: false, label: '→', description: '向右转', group: 'view', action: { kind: 'orbit', azimuth: 1, polar: 0 } },
  { id: 'tilt-up', keys: ['ArrowUp'], shift: false, label: '↑', description: '更往下看（俯视）', group: 'view', action: { kind: 'orbit', azimuth: 0, polar: -1 } },
  { id: 'tilt-down', keys: ['ArrowDown'], shift: false, label: '↓', description: '更平着看', group: 'view', action: { kind: 'orbit', azimuth: 0, polar: 1 } },
  { id: 'pan-left', keys: ['ArrowLeft'], shift: true, label: 'Shift + ←', description: '画面往左移', group: 'view', action: { kind: 'pan', right: -1, forward: 0 } },
  { id: 'pan-right', keys: ['ArrowRight'], shift: true, label: 'Shift + →', description: '画面往右移', group: 'view', action: { kind: 'pan', right: 1, forward: 0 } },
  { id: 'pan-forward', keys: ['ArrowUp'], shift: true, label: 'Shift + ↑', description: '画面往里移', group: 'view', action: { kind: 'pan', right: 0, forward: 1 } },
  { id: 'pan-back', keys: ['ArrowDown'], shift: true, label: 'Shift + ↓', description: '画面往外移', group: 'view', action: { kind: 'pan', right: 0, forward: -1 } },
  { id: 'help', keys: ['?'], shift: 'any', label: '?', description: '打开这份快捷键说明', group: 'view', action: { kind: 'help' } },
  { id: 'next-member', keys: ['Tab'], shift: false, label: 'Tab / Shift + Tab', description: '在成员名牌之间移动', group: 'members', action: null },
  { id: 'open-card', keys: ['Enter'], shift: false, label: 'Enter', description: '打开名片', group: 'members', action: null },
  { id: 'close', keys: ['Escape'], shift: false, label: 'Esc', description: '每次只关最上面的一层；什么都没开时收起工作台', group: 'members', action: null },
] satisfies Shortcut[]);

/** What `shortcutFor` needs of a keyboard event. */
export interface KeyLike {
  key: string;
  shiftKey?: boolean;
  ctrlKey?: boolean;
  metaKey?: boolean;
  altKey?: boolean;
  isComposing?: boolean;
}

/**
 * The bound shortcut for this key press, or null. Presses with Ctrl, ⌘ or Alt, and presses while an input
 * method is composing, never match.
 */
export function shortcutFor(e: KeyLike, table: readonly Shortcut[] = SHORTCUTS): Shortcut | null {
  if (e.ctrlKey || e.metaKey || e.altKey || e.isComposing) return null;
  const shift = Boolean(e.shiftKey);
  return table.find(s => s.action !== null && s.keys.includes(e.key) && (s.shift === 'any' || s.shift === shift)) ?? null;
}

/** What `keyIsForSomethingElse` needs of the element a key press went to (an HTMLElement fits). */
export interface KeyTargetLike {
  readonly tagName?: string;
  readonly type?: string;
  readonly isContentEditable?: boolean;
  closest?(selector: string): object | null;
}

/** Input types that do not take typed text or arrow keys. */
const BUTTON_INPUTS = new Set(['button', 'checkbox', 'submit', 'reset', 'image', 'color', 'file']);

/** Elements whose keys belong to themselves: dialogs, menus and text-like widgets. */
export const OVERLAY_SELECTOR = [
  '[role="dialog"]', '[role="alertdialog"]', '[aria-modal="true"]', '[role="menu"]', '[role="listbox"]',
  '[role="textbox"]', '[role="combobox"]', '[role="slider"]', '[role="spinbutton"]', '[data-shortcuts-off]',
].join(',');

/**
 * True when a key press at `target` must be left alone: typing in a field (input, textarea, select,
 * editable text) or anywhere in a card, panel or dialog. `insideView` tells whether a found dialog is part
 * of the 3D view; the view itself may sit in a larger dialog (the floating workspace window), which does not
 * count.
 */
export function keyIsForSomethingElse(target: KeyTargetLike | null | undefined, insideView: (el: object) => boolean = () => true): boolean {
  if (!target) return false;
  const tag = (target.tagName ?? '').toUpperCase();
  if (tag === 'TEXTAREA' || tag === 'SELECT') return true;
  if (tag === 'INPUT') {
    const type = (target.type ?? 'text').toLowerCase();
    // A checkbox or button inside a panel is still caught by the overlay check below.
    if (!BUTTON_INPUTS.has(type)) return true;
  }
  if (target.isContentEditable) return true;
  const overlay = typeof target.closest === 'function' ? target.closest(OVERLAY_SELECTOR) : null;
  return overlay !== null && insideView(overlay);
}
