// Local folder projects as the UI knows them, and the folder being opened. Events
// (LOCAL_PROJECT_UPDATED) are the source of truth; an answer to a request is used only when no event
// about that project arrived while it was under way, because the two travel on different connections.
import { create } from 'zustand';
import type { LocalCopyCheck, LocalFolderInspection, LocalProject, LocalProjectDetail, LocalProjectReport, LocalProjectServerEvent, LocalProjectVolume, UpdateLocalProjectRequest } from '@agent-office/shared';
import type { LocalFolderApi } from './api.ts';
import { useCopyProgress } from './progress.ts';
import { ASK_TITLE, CONSENT_TITLE, askLines, awayState, checkOf, consentLines, textHash, wasStopped } from './model.ts';

/** The panel: opened for a picked folder (`openAfter`) or for the report of an existing project. */
export interface FolderFlow {
  path: string;
  inspection: LocalFolderInspection | null;
  projectId: string | null;
  report: LocalProjectReport | null;
  /** The disks, read together with the report. */
  volume: LocalProjectVolume | null;
  /** The kernel's own ignore list, read together with the report. */
  defaultRules: LocalProjectDetail['defaultRules'];
  /** Where the folder itself is, read together with the report. */
  folder: LocalProjectDetail['folder'] | null;
  /** What was moved out of the copy because it may be nowhere else. */
  setAside: LocalProjectDetail['setAside'];
  /** What is in the copy, while the question whether to remove the project is open. */
  check: LocalCopyCheck | null;
  /** The look into the copy was stopped by the user, and nothing came of the removal. */
  stopped: boolean;
  /** A request is under way. */
  busy: boolean;
  error: unknown;
}

export interface LocalFolderState {
  projects: Record<string, LocalProject>;
  /** When a project was last heard of, for the time left of an import. */
  heardAt: number;
  flow: FolderFlow | null;
  /**
   * Imports whose panel was put away, by project id, oldest first. The panel never comes back by itself
   * and never takes the focus: the title bar tells how each one ended until the user opens it.
   */
  away: string[];
  load(): Promise<void>;
  receive(event: LocalProjectServerEvent): void;
  /** A folder the user picked. Calls `openProject` at once for Git projects and folders already imported. */
  pick(path: string): Promise<void>;
  recheck(): Promise<void>;
  agree(): Promise<void>;
  answer(): Promise<void>;
  /** Import or refresh again, after changing the rules when `change` is given. */
  again(change?: UpdateLocalProjectRequest | null): Promise<void>;
  cancel(): Promise<void>;
  /** The user does not want the folder after all: removes the record (there is no copy yet) and closes. */
  giveUp(): Promise<void>;
  /**
   * Asks what would go with the project (`flow.check`); with `seen`, the digest of what the user was shown, it is their
   * yes to removing it with everything the app keeps of it. The folder stays as it is.
   */
  remove(seen?: string): Promise<void>;
  /** The user does not want to wait for what is being looked up for `remove`. Too late once the deletion has begun. */
  stopRemoving(): Promise<void>;
  /** The user's no. */
  keep(): void;
  /** Drops the open question of a project that already has a copy. */
  keepOld(): Promise<void>;
  open(): Promise<void>;
  showReport(project: LocalProject): Promise<void>;
  /** The user opens an import that was put away. */
  show(id: string): Promise<void>;
  close(): void;
}

export function createLocalFolderStore(api: LocalFolderApi, openProject: (path: string) => Promise<void>) {
  /** Events seen per project; a request compares before and after. */
  const seen = new Map<string, number>();
  const count = (id: string) => seen.get(id) ?? 0;

  return create<LocalFolderState>((set, get) => {
    const patch = (change: Partial<FolderFlow>) => set(s => (s.flow ? { flow: { ...s.flow, ...change } } : {}));
    const put = (project: LocalProject) => set(s => ({ projects: { ...s.projects, [project.id]: project }, heardAt: Date.now() }));
    const drop = (id: string) => set(s => {
      const projects = { ...s.projects };
      delete projects[id];
      return { projects };
    });
    const putAway = (id: string) => set(s => (s.away.includes(id) ? {} : { away: [...s.away, id] }));
    const takeBack = (id: string) => set(s => (s.away.includes(id) ? { away: s.away.filter(x => x !== id) } : {}));
    /** Something was started for `id`: when its panel is gone by now, the title bar has to tell the outcome. */
    const follow = (id: string) => { if (get().flow?.projectId !== id) putAway(id); };
    /** Another folder is about to take the panel. */
    const leave = () => {
      const project = current();
      if (project?.progress) putAway(project.id);
    };
    /** One request of the panel: `busy` while it runs, its error shown there. Ignored once the panel moved on. */
    const step = async (work: (flow: FolderFlow) => Promise<void>) => {
      const flow = get().flow;
      if (!flow || flow.busy) return;
      patch({ busy: true, error: null });
      const path = flow.path;
      try {
        await work(flow);
        if (get().flow?.path === path) patch({ busy: false });
      } catch (error) {
        if (get().flow?.path === path) patch({ busy: false, error });
      }
    };
    const accept = async (id: string, request: () => Promise<{ project: LocalProject | null }>) => {
      const before = count(id);
      const { project } = await request();
      if (project && count(id) === before) put(project);
    };
    const loadReport = async (id: string) => {
      const before = count(id);
      const detail = await api.detail(id);
      if (count(id) === before) put(detail.project);
      if (get().flow?.projectId === id) patch({ report: detail.report, volume: detail.volume, defaultRules: detail.defaultRules, folder: detail.folder ?? null, setAside: detail.setAside ?? [] });
    };
    /** Removes it, or shows why it is not: what is in the copy is a question and no failure. */
    const removed = async (id: string, seen?: string): Promise<LocalCopyCheck | null> => {
      useCopyProgress.getState().forget(id);
      if (get().flow?.projectId === id) patch({ stopped: false });
      try {
        await (seen === undefined ? api.remove(id) : api.remove(id, seen));
      } catch (error) {
        if (wasStopped(error)) {
          if (get().flow?.projectId === id) patch({ check: null, stopped: true });
          return null;
        }
        const check = checkOf(error);
        if (get().flow?.projectId === id) patch({ check });
        if (check) return check;
        throw error;
      }
      drop(id);
      takeBack(id);
      if (get().flow?.projectId === id) set({ flow: null });
      return null;
    };
    const inspect = async (path: string) => {
      const inspection = await api.inspect(path);
      if (get().flow?.path !== path) return;
      if (inspection.kind === 'git' || inspection.project?.hasCopy) {
        if (inspection.project) {
          put(inspection.project);
          // Opening the project tells that it went well; a question or a failure stays in the title bar.
          if (awayState(inspection.project) === 'done') takeBack(inspection.project.id);
        }
        set({ flow: null });
        await openProject(inspection.project?.path ?? path);
        return;
      }
      if (inspection.project) put(inspection.project);
      patch({ inspection, projectId: inspection.project?.id ?? null });
      if (inspection.project) {
        takeBack(inspection.project.id);
        await loadReport(inspection.project.id);
      }
    };
    const fresh = (path: string): FolderFlow =>
      ({ path, inspection: null, projectId: null, report: null, volume: null, defaultRules: [], folder: null, setAside: [], check: null, stopped: false, busy: false, error: null });
    const current = () => {
      const id = get().flow?.projectId;
      return id ? get().projects[id] : undefined;
    };

    return {
      projects: {},
      heardAt: 0,
      flow: null,
      away: [],
      load: async () => {
        const before = new Map(seen);
        const { projects } = await api.list();
        set(s => {
          const next: Record<string, LocalProject> = {};
          for (const p of projects) next[p.id] = p;
          // Projects an event spoke about meanwhile keep what the event said, gone ones included.
          for (const [id, n] of seen) {
            if (n === (before.get(id) ?? 0)) continue;
            if (s.projects[id]) next[id] = s.projects[id];
            else delete next[id];
          }
          return { projects: next, away: s.away.filter(id => next[id]) };
        });
        const project = current();
        const flow = get().flow;
        // The import ended while the connection was down.
        if (flow?.projectId && project && !project.progress && !flow.report) await loadReport(project.id);
      },
      receive: ({ id, project }) => {
        seen.set(id, count(id) + 1);
        const was = get().projects[id];
        if (!project) {
          drop(id);
          takeBack(id);
          if (get().flow?.projectId === id && !get().flow?.busy) set({ flow: null });
          return;
        }
        put(project);
        if (get().flow?.projectId === id && !project.progress && was?.progress) {
          void loadReport(id).catch(error => patch({ error }));
        }
      },
      pick: async path => {
        leave();
        set({ flow: fresh(path) });
        await step(() => inspect(path));
      },
      recheck: () => step(flow => inspect(flow.path)),
      agree: () => step(async flow => {
        const { path, inspection } = flow;
        if (!inspection) return;
        const hash = await textHash(CONSENT_TITLE, consentLines(path, inspection.dataDir, inspection.volume));
        const { project } = await api.create({ path, consent: { accepted: true, textHash: hash } });
        if (!count(project.id)) put(project);
        // Closed or on to another folder before the answer came: the import runs all the same.
        if (get().flow?.path !== path) {
          putAway(project.id);
          return;
        }
        patch({ projectId: project.id });
        // It may have ended before the answer came.
        if (!get().projects[project.id]?.progress) await loadReport(project.id);
      }),
      answer: () => step(async () => {
        const project = current();
        if (!project?.ask) return;
        const ask = project.ask;
        const hash = await textHash(ASK_TITLE, askLines(project));
        await accept(project.id, () => api.answer(project.id, { askId: ask.id, accepted: true, textHash: hash }));
        follow(project.id);
      }),
      again: change => step(async () => {
        const project = current();
        if (!project) return;
        if (change) await accept(project.id, () => api.update(project.id, change));
        await accept(project.id, () => api.refresh(project.id));
        follow(project.id);
      }),
      cancel: () => step(async () => {
        const project = current();
        if (project) await accept(project.id, () => api.cancel(project.id));
      }),
      giveUp: () => step(async () => {
        const project = current();
        if (!project || project.hasCopy) return set({ flow: null });
        const check = await removed(project.id);
        // Nothing was ever kept of it: there is nothing to agree to but what the user just said.
        if (check && !check.found.length && !check.files && !check.changed) await removed(project.id, check.digest);
      }),
      remove: seen => step(async () => {
        const project = current();
        if (project) await removed(project.id, seen);
      }),
      stopRemoving: async () => {
        const project = current();
        // What it was stopped at, or that it was too late, is the answer to the removal itself.
        if (project) await api.cancel(project.id).catch(() => undefined);
      },
      keep: () => patch({ check: null, stopped: false, error: null }),
      keepOld: () => step(async () => {
        const project = current();
        if (!project) return;
        await accept(project.id, () => api.cancel(project.id));
        await loadReport(project.id);
      }),
      open: () => step(async flow => {
        await openProject(current()?.path ?? flow.path);
        set({ flow: null });
      }),
      showReport: async project => {
        leave();
        takeBack(project.id);
        set({ flow: { ...fresh(project.path), projectId: project.id } });
        await step(() => loadReport(project.id));
      },
      show: async id => {
        const project = get().projects[id];
        if (project) await get().showReport(project);
        else takeBack(id);
      },
      close: () => {
        // While something runs, closing only puts the panel away.
        leave();
        set({ flow: null });
      },
    };
  });
}
