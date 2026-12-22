// Which projects are local folders (not Git repositories). Only the kernel can tell: it looks for `.git` at and
// above the folder and knows the registered folders by their real path, so the UI asks it instead of comparing paths.
import type { LocalFolderInspection } from '@agent-office/shared';

/** The folder of a registered local folder project; `null` for a Git project and for a folder nobody registered. */
export function registeredFolder(inspection: LocalFolderInspection): string | null {
  return inspection.kind === 'localFolder' ? inspection.project?.path ?? null : null;
}

/** The last part of a path, as the user calls the folder; a disk's root has none and keeps its whole path. */
export function folderName(path: string): string {
  const windows = /^[A-Za-z]:|^\\\\/.test(path);
  return path.split(windows ? /[\\/]+/ : /\/+/).filter(part => part && !/^[A-Za-z]:$/.test(part)).at(-1) ?? path;
}

/** What the kernel last said of each workspace. A failed question leaves the last answer standing. */
export function createFolderLookup(inspect: (path: string) => Promise<LocalFolderInspection>) {
  const known = new Map<string, string | null>();
  const listeners = new Set<() => void>();
  return {
    /** `undefined` until the kernel has answered. */
    get: (workspace: string | undefined): string | null | undefined => (workspace ? known.get(workspace) : undefined),
    subscribe(listener: () => void): () => void {
      listeners.add(listener);
      return () => { listeners.delete(listener); };
    },
    async refresh(workspace: string): Promise<void> {
      try {
        known.set(workspace, registeredFolder(await inspect(workspace)));
      } catch {
        return;
      }
      listeners.forEach(listener => listener());
    },
  };
}
