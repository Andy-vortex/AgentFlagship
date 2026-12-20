// Keyboard shortcuts as the user's platform writes them: ⌘, on macOS, Ctrl+, on Windows and Linux.
// The app's handlers accept either modifier (App.tsx: metaKey || ctrlKey); only the label differs.
import { isMacPlatform } from './desktop.ts';

const MAC: Record<string, string> = { Mod: '⌘', Shift: '⇧', Alt: '⌥', Enter: '⏎' };
const OTHER: Record<string, string> = { Mod: 'Ctrl' };
// macOS writes Alt and Shift before ⌘ (e.g. ⇧⌘N), matching Apple's menus.
const MAC_ORDER: Record<string, number> = { Alt: 1, Shift: 2, Mod: 3 };

/**
 * `combo` is written with `+` between keys and `Mod` for the platform's main modifier, e.g. 'Mod+,',
 * 'Mod+Shift+N', 'Mod+Enter'. macOS joins the symbols without separators (Shift/Alt before ⌘); elsewhere
 * keys are joined by +.
 */
export function shortcutLabel(combo: string, mac: boolean): string {
  // 'Mod+,' and 'Mod++' style: split on + that is followed by a key name.
  const keys = combo.split(/\+(?=.)/).map((k) => (k.length === 1 ? k.toUpperCase() : k));
  if (!mac) return keys.map((k) => OTHER[k] ?? k).join('+');
  const ordered = [...keys].sort((a, b) => (MAC_ORDER[a] ?? 4) - (MAC_ORDER[b] ?? 4));
  return ordered.map((k) => MAC[k] ?? k).join('');
}

/** shortcutLabel for this computer. */
export function keyLabel(combo: string): string {
  return shortcutLabel(combo, isMacPlatform());
}
