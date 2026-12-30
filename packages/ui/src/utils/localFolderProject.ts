// Which projects are local folders (not Git repositories). Only the kernel can tell: it looks for `.git` at and
// above the folder and knows the registered folders by their real path, so the UI asks it instead of comparing paths.
import type { LocalProjectServerEvent, LocalWriteBack, PlanCardShown } from '@agent-office/shared';

/** `failed`: nobody could tell, which is not the same as `other` (the kernel said: not a local folder project). */
export type FolderAnswer = (
  | { state: 'asking' | 'failed' | 'other' }
  | { state: 'local'; id: string; path: string; writeBack: LocalWriteBack; fileSystem: string | null }
) & {
  /** `PlanCardShown.digest`: what an approval of the card brings back. Absent when the kernel did not answer. */
  shown?: string;
  /** How many members may work at once, as of the same answer. */
  concurrency?: number;
  /** `PlanCardShown.routes`, as of the same answer. */
  routes?: NonNullable<PlanCardShown['routes']>;
  /** `PlanCardShown.limits`, as of the same answer. `null` means positions are not enforced. */
  limits?: PlanCardShown['limits'];
};

/** The part of a `PlanCardShown` (and of a `LocalFolderInspection`) that is about the folder, and the rest if it is there. */
export type FolderFacts = {
  kind: PlanCardShown['kind'];
  project: { id: string; path: string } | null;
  volume?: { writeBack: LocalWriteBack; fileSystem: string | null } | null;
} & Partial<Pick<PlanCardShown, 'digest' | 'cost' | 'routes' | 'limits'>>;

const ASKING: FolderAnswer = { state: 'asking' };
const FAILED: FolderAnswer = { state: 'failed' };
const OTHER: FolderAnswer = { state: 'other' };

/** A folder that is gone or cannot be read (`unsupported`, a disk that is not plugged in) may still be a registered one. */
export function readInspection({ kind, project, volume, digest, cost, routes, limits }: FolderFacts): FolderAnswer {
  const rest = {
    ...(digest ? { shown: digest } : {}),
    ...(cost ? { concurrency: cost.workerConcurrency } : {}),
    ...(routes ? { routes } : {}),
    ...(limits !== undefined ? { limits } : {}),
  };
  if (kind === 'unsupported') return { ...FAILED, ...rest };
  if (kind !== 'localFolder' || !project) return { ...OTHER, ...rest };
  return { ...rest, state: 'local', id: project.id, path: project.path, writeBack: volume?.writeBack ?? 'unknown', fileSystem: volume?.fileSystem ?? null };
}

/** The last part of a path, as the user calls the folder; a disk's root has none and keeps its whole path. */
export function folderName(path: string): string {
  const windows = /^[A-Za-z]:|^\\\\/.test(path);
  return path.split(windows ? /[\\/]+/ : /\/+/).filter(part => part && !/^[A-Za-z]:$/.test(part)).at(-1) ?? path;
}

/** A question without an answer after this long has failed; the user can ask again. */
export const ASK_LIMIT_MS = 15_000;

/** What the kernel says of the workspaces somebody looks at. Nothing is remembered once nobody does. */
export function createFolderLookup(
  inspect: (workspace: string, signal: AbortSignal) => Promise<FolderFacts>,
  limitMs = ASK_LIMIT_MS,
) {
  const known = new Map<string, { answer: FolderAnswer; asked: number; watchers: number }>();
  const listeners = new Set<() => void>();
  const entryOf = (workspace: string) => {
    const entry = known.get(workspace) ?? { answer: ASKING, asked: 0, watchers: 0 };
    known.set(workspace, entry);
    return entry;
  };
  async function ask(workspace: string): Promise<void> {
    const entry = entryOf(workspace);
    const turn = ++entry.asked;
    const settle = (answer: FolderAnswer) => {
      // Only the latest question counts: an answer from before a change must not come after it.
      if (entry.asked !== turn) return;
      entry.answer = answer;
      listeners.forEach(listener => listener());
    };
    settle(ASKING);
    const limit = new AbortController();
    const timer = setTimeout(() => limit.abort(new DOMException('no answer', 'TimeoutError')), limitMs);
    try {
      settle(readInspection(await inspect(workspace, limit.signal)));
    } catch {
      settle(FAILED);
    } finally {
      clearTimeout(timer);
    }
  }
  return {
    ask,
    get: (workspace: string): FolderAnswer => known.get(workspace)?.answer ?? ASKING,
    subscribe(listener: () => void): () => void {
      listeners.add(listener);
      return () => { listeners.delete(listener); };
    },
    /** Keeps `workspace` up to date until the returned function is called. */
    watch(workspace: string): () => void {
      const entry = entryOf(workspace);
      entry.watchers += 1;
      return () => {
        entry.watchers -= 1;
        if (!entry.watchers && known.get(workspace) === entry) known.delete(workspace);
      };
    },
    /**
     * A local folder project was added, changed or deleted: every watched workspace it can concern is asked again.
     * An import tells how far it is about once a second. That is no news for a workspace known to be something else,
     * whose approve button would go off, and lose the focus, each time; the event at its end is.
     */
    projectChanged({ id, project }: LocalProjectServerEvent): void {
      for (const [workspace, { answer, watchers }] of known) {
        if (!watchers || (answer.state === 'other' && project?.progress)) continue;
        if (answer.state !== 'local' || answer.id === id) void ask(workspace);
      }
    },
  };
}
