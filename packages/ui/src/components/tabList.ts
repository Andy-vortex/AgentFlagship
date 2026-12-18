// One set of tab semantics for every place that switches between views or categories (settings, the
// inspector, the floating workspace's view switch, the roster's filters): role=tablist / tab / tabpanel,
// aria-selected and aria-controls, only the chosen tab in the Tab order, and the arrow keys (plus Home
// and End) move to the next tab and switch at once, as a click does. No React state of its own, so it is
// a plain function and the unit tests can drive it without a page.
import type { KeyboardEvent } from 'react';
import { rovingIndex } from './dialogLogic.ts';

export interface TabListOptions<K extends string> {
  /** The tabs in screen order. */
  keys: readonly K[];
  active: K;
  onSelect: (key: K) => void;
  /** Makes the element ids: `<prefix>-tab-<key>` for tabs, `<prefix>-panel` for the panel. */
  idPrefix: string;
  /** Screen-reader name of the tab list. */
  label: string;
  orientation?: 'horizontal' | 'vertical';
  /** The panel the tabs control, when it is not `<prefix>-panel` (several tab lists over one panel). */
  panelId?: string;
}

export interface TabProps {
  id: string;
  role: 'tab';
  'aria-selected': boolean;
  'aria-controls': string;
  tabIndex: 0 | -1;
  onKeyDown: (e: Pick<KeyboardEvent, 'key' | 'preventDefault' | 'altKey' | 'ctrlKey' | 'metaKey'>) => void;
}

export interface TabList<K extends string> {
  list: { role: 'tablist'; 'aria-label': string; 'aria-orientation': 'horizontal' | 'vertical' };
  tab: (key: K) => TabProps;
  /** Props for the panel; `labelledBy` adds more labelling tabs (a second tab list over the same panel). */
  panel: (...labelledBy: string[]) => { id: string; role: 'tabpanel'; 'aria-labelledby': string };
  tabId: (key: K) => string;
  /** What a click on a tab does. */
  select: (key: K) => void;
}

export function tabElementId(prefix: string, key: string): string {
  return `${prefix}-tab-${key}`;
}

/** Which tab an arrow key, Home or End moves to from `active`, or null when the key is not one of those. */
export function nextTab<K extends string>(keys: readonly K[], active: K, key: string): K | null {
  const at = rovingIndex(keys.length, keys.indexOf(active), key);
  return at === null ? null : keys[at];
}

export function tabList<K extends string>(opts: TabListOptions<K>): TabList<K> {
  const { keys, active, onSelect, idPrefix, label, orientation = 'horizontal' } = opts;
  const panelId = opts.panelId ?? `${idPrefix}-panel`;
  const tabId = (key: K) => tabElementId(idPrefix, key);
  // A tab that is not in the list (yet) would leave nothing in the Tab order: then the first one takes it.
  const current = keys.includes(active) ? active : keys[0];
  return {
    list: { role: 'tablist', 'aria-label': label, 'aria-orientation': orientation },
    tabId,
    select: (key) => onSelect(key),
    tab: (key) => ({
      id: tabId(key),
      role: 'tab',
      'aria-selected': key === active,
      'aria-controls': panelId,
      tabIndex: key === current ? 0 : -1,
      onKeyDown: (e) => {
        if (e.altKey || e.ctrlKey || e.metaKey) return;
        const next = nextTab(keys, key, e.key);
        if (next === null) return;
        e.preventDefault();
        onSelect(next);
        if (typeof document !== 'undefined') document.getElementById(tabId(next))?.focus();
      },
    }),
    panel: (...labelledBy) => ({
      id: panelId,
      role: 'tabpanel',
      'aria-labelledby': [tabId(active), ...labelledBy].join(' '),
    }),
  };
}
