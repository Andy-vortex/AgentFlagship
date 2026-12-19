// Keyboard shortcuts as the user's platform writes them: ⌘, on macOS, Ctrl+, on Windows and Linux.
// The app's handlers accept either modifier (App.tsx: metaKey || ctrlKey); only the label differs.
import { isMacPlatform } from './desktop.ts';

const MAC: Record<string, string> = { Mod: '⌘', Shift: '⇧', Alt: '⌥', Enter: '⏎' };
const OTHER: Record<string, string> = { Mod: 'Ctrl' };

/**
 * `combo` is written with `+` between keys and `Mod` for the platform's main modifier, e.g. 'Mod+,',
 * 'Mod+Shift+N', 'Mod+Enter'. macOS joins the symbols without separators; elsewhere keys are joined by +.
 */
export function shortcutLabel(combo: string, mac: boolean): string {
  // 'Mod+,' and 'Mod++' style: split on + that is followed by a key name.
  const keys = combo.split(/\+(?=.)/);
  return mac ? keys.map((k) => MAC[k] ?? k).join('') : keys.map((k) => OTHER[k] ?? k).join('+');
}

/** shortcutLabel for this computer. */
export function keyLabel(combo: string): string {
  return shortcutLabel(combo, isMacPlatform());
}
