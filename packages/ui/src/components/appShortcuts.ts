// The shortcuts of the whole app and the desktop menu: the same six actions, one table (block HK1). Held down, a shortcut
// runs once, until its key comes up; its repeats are taken all the same, so that neither the browser nor the desktop
// menu makes something of them.
import { useEffect, useRef } from 'react';
import { useOfficeStore } from '../store/useOfficeStore.ts';
import { isElectronDesktop, type DesktopMenuAction } from '../utils/desktop.ts';
import { isNewPress } from './heldKeys.ts';

type Chord = Pick<KeyboardEvent, 'key' | 'ctrlKey' | 'metaKey' | 'altKey' | 'shiftKey'>;

/** ⌘K palette, ⌘B left rail, ⌘J process pane, ⌘, settings, ⌘⇧N new conversation; on the desktop also ⌘N and ⌘O. Ctrl does as well as ⌘. */
export function shortcutAction(e: Chord, desktop: boolean): DesktopMenuAction | null {
  if (!(e.metaKey || e.ctrlKey) || e.altKey) return null;
  switch (e.key.toLowerCase()) {
    case 'k': return 'command-palette';
    case 'b': return e.shiftKey ? null : 'toggle-sidebar';
    case 'j': return e.shiftKey ? null : 'toggle-inspector';
    case ',': return 'open-settings';
    case 'n': return e.shiftKey || desktop ? 'new-session' : null;
    case 'o': return desktop && !e.shiftKey ? 'open-workspace' : null;
    default: return null;
  }
}

/** Mounted once, by App. */
export function useAppShortcuts(openWorkspace: () => void): void {
  const open = useRef(openWorkspace);
  useEffect(() => { open.current = openWorkspace; }, [openWorkspace]);
  useEffect(() => {
    const run = (action: DesktopMenuAction) => {
      const store = useOfficeStore.getState();
      if (action === 'new-session') void store.createSession({}); // every press is one of its own (held-shortcuts.test.ts)
      else if (action === 'open-workspace') open.current();
      else if (action === 'open-settings') store.openSettings('cli');
      else if (action === 'toggle-sidebar') store.toggleLeftRail();
      else if (action === 'toggle-inspector') store.toggleInspector();
      else if (action === 'command-palette') store.toggleCommandPalette();
    };
    const onKeyDown = (e: KeyboardEvent) => {
      const action = e.isComposing ? null : shortcutAction(e, isElectronDesktop());
      if (!action) return;
      e.preventDefault();
      if (isNewPress(e)) run(action);
    };
    window.addEventListener('keydown', onKeyDown, true);
    const unsubscribe = window.agentOfficeDesktop?.onMenuAction?.(run);
    return () => {
      window.removeEventListener('keydown', onKeyDown, true);
      unsubscribe?.();
    };
  }, []);
}
