// Local folder projects: a folder that is not a Git repository, opened as a project through an
// internal copy the kernel keeps in its data folder. Members work on the copy; the user's folder is
// only written by a write-back the user approved (`WriteBack` in delivery.ts). Types and lists only, no imports. Contract: docs/kernel-contract/openapi.yaml
// (`/api/local-projects`), the event in ws.md. Times are Unix epoch milliseconds, sizes are bytes,
// paths inside the folder are relative with `/` and a folder ends in `/`.

/** The routes. Only `answerLocalProject` carries the user's yes to a large folder, and only `recognizeLocalProject` their word that another folder is theirs. */
export const LOCAL_PROJECT_ROUTES = {
  listLocalProjects: { method: 'GET', path: '/api/local-projects' },
  createLocalProject: { method: 'POST', path: '/api/local-projects' },
  inspectLocalFolder: { method: 'POST', path: '/api/local-projects/inspect' },
  listLocalLeftovers: { method: 'GET', path: '/api/local-projects/leftovers' },
  deleteLocalLeftover: { method: 'DELETE', path: '/api/local-projects/leftovers/{name}' },
  getLocalProject: { method: 'GET', path: '/api/local-projects/{id}' },
  updateLocalProject: { method: 'PATCH', path: '/api/local-projects/{id}' },
  deleteLocalProject: { method: 'DELETE', path: '/api/local-projects/{id}' },
  answerLocalProject: { method: 'POST', path: '/api/local-projects/{id}/answer' },
  recognizeLocalProject: { method: 'POST', path: '/api/local-projects/{id}/recognize' },
  cancelLocalProject: { method: 'POST', path: '/api/local-projects/{id}/cancel' },
  refreshLocalProject: { method: 'POST', path: '/api/local-projects/{id}/refresh' },
} as const;

/** `code` of a refused request. */
export const LOCAL_PROJECT_ERROR_CODES = [
  'INVALID_LOCAL_PROJECT',
  'LOCAL_PROJECT_NOT_FOUND',
  'LOCAL_PROJECT_EXISTS',
  'LOCAL_PROJECT_BUSY',
  /** A plan, a dispatch or a run uses the internal copy, in this process or another one. */
  'LOCAL_PROJECT_IN_USE',
  /** The question was answered already, replaced by a newer scan, or belongs to another project. */
  'LOCAL_PROJECT_ASK_GONE',
  'LOCAL_PROJECT_DELETE_FAILED',
  /** Nothing was deleted yet: `check` tells what is in the copy. Delete with `seen` = the digest of what the user saw. */
  'LOCAL_PROJECT_UNMERGED',
  /** The user stopped the look into the copy that a deletion begins with. Nothing was deleted. */
  'LOCAL_PROJECT_CANCELLED',
  /** `recognizeLocalProject`: without what the user was shown, or the folder there is another one by now. Nothing was kept. */
  'SHOWN_MISSING',
  'SHOWN_CHANGED',
  'LOCAL_FOLDER_IS_GIT',
  'GIT_MISSING',
  /** Git did not answer in time or could not be run; nothing is known about it, and nothing was started. */
  'GIT_NOT_RESPONDING',
] as const;
export type LocalProjectErrorCode = (typeof LOCAL_PROJECT_ERROR_CODES)[number];

/** `LocalProject.problem.code`: why the last import, refresh or delete did not end well. */
export const LOCAL_PROJECT_PROBLEM_CODES = [
  'LOCAL_PROJECT_TOO_LARGE',
  'LOCAL_PROJECT_DISK_FULL',
  'LOCAL_PROJECT_CANCELLED',
  /** The kernel ended during the first import. */
  'LOCAL_PROJECT_INTERRUPTED',
  /** The rules changed while a question was open. */
  'LOCAL_PROJECT_CHANGED',
  'LOCAL_PROJECT_RULES_INVALID',
  'LOCAL_PROJECT_COPY_FAILED',
  'LOCAL_PROJECT_DELETE_FAILED',
  /** A removal stopped before the first file went: the whole copy is there under another name, which `message` says. */
  'LOCAL_PROJECT_REMOVAL_STOPPED',
  'LOCAL_FOLDER_MISSING',
  'LOCAL_FOLDER_IS_GIT',
  'LOCAL_FOLDER_UNREADABLE',
  /** Git did not answer in time or could not be run: nothing is known to be wrong with the copy; trying again is the way on. */
  'GIT_NOT_RESPONDING',
] as const;
export type LocalProjectProblemCode = (typeof LOCAL_PROJECT_PROBLEM_CODES)[number];

/**
 * `NEEDS_APPROVAL`: the folder is large and `ask` waits for the user. `TOO_LARGE`: refused, no
 * answer lets it in. `READY`: there is an internal copy; `problem` may still tell why the last
 * refresh failed (the copy then keeps its last content).
 */
export type LocalProjectStatus =
  | 'SCANNING'
  | 'COPYING'
  | 'RECORDING'
  | 'DELETING'
  | 'NEEDS_APPROVAL'
  | 'READY'
  | 'TOO_LARGE'
  | 'FAILED';

export interface LocalProjectProgress {
  files: number;
  bytes: number;
  /** Known once the scan is done; `null` before. */
  totalFiles: number | null;
  totalBytes: number | null;
  startedAt: number;
}

/** "This folder is large, import anyway?" for one scan of this project. */
export interface LocalProjectAsk {
  id: string;
  files: number;
  bytes: number;
}

export interface LocalProject {
  id: string;
  /** The user's folder: the `workspacePath` of its sessions. */
  path: string;
  status: LocalProjectStatus;
  /** An import has gone through at least once. */
  hasCopy: boolean;
  problem: { code: LocalProjectProblemCode; message: string } | null;
  /** Not null exactly while an import, refresh or delete runs. */
  progress: LocalProjectProgress | null;
  ask: LocalProjectAsk | null;
  /** The user's own rules, `.gitignore` syntax; none starts with `!`. */
  ignore: string[];
  /** Left-out sensitive files and folders the user ticked to bring in, one by one. */
  include: string[];
  /** Default rules the user switched off. */
  disabledRules: string[];
  singleFileBytes: number;
  lastSyncAt: number | null;
  createdAt: number;
}

/** `unknown` until the kernel can tell; `yes` also for exFAT and FAT32; `no`: import works, writing back does not. */
export type LocalWriteBack = 'unknown' | 'yes' | 'no';

export interface LocalProjectVolume {
  fileSystem: string | null;
  writeBack: LocalWriteBack;
  /** Free space on the disk of the data folder; `null` while unknown. */
  freeBytes: number | null;
  /** What an import of this content needs; `null` while the content is unknown. */
  neededBytes: number | null;
  /** `null` while either number is unknown. */
  enough: boolean | null;
}

export interface LocalFolderInspection {
  /** `git`: open it as before. `localFolder`: can be opened through an internal copy. */
  kind: 'git' | 'localFolder' | 'unsupported';
  /** Why it is unsupported, for the user. */
  reason: string | null;
  /** Git is installed and new enough (`MIN_GIT` in `crates/kernel/src/git_version.rs`): `gitState` is `ready`. */
  gitAvailable: boolean;
  /** `noAnswer`: Git did not answer in time or could not be run; that is not `missing`. */
  gitState: 'ready' | 'tooOld' | 'missing' | 'noAnswer';
  gitVersion: string | null;
  /** Why Git gave no answer, for the user; null unless `gitState` is `noAnswer`. */
  gitReason: string | null;
  /** The project already registered for exactly this folder. */
  project: LocalProject | null;
  dataDir: string;
  volume: LocalProjectVolume;
}

/** `include`: `tick` = add the path to `LocalProject.include`; `raiseLimit` = raise `singleFileBytes`; `no` = cannot be brought in. */
export interface LocalLeftOutList {
  /** All of them; `items` holds at most 500. */
  total: number;
  items: Array<{ path: string; bytes?: number; reason?: string }>;
  include: 'tick' | 'raiseLimit' | 'no';
}

export interface LocalProjectReport {
  scannedAt: number;
  tier: 'direct' | 'confirm' | 'refused';
  totalFiles: number;
  totalBytes: number;
  /** The scan stopped early; the totals are a lower bound. */
  truncated: boolean;
  largestDirs: Array<{ path: string; files: number; bytes: number }>;
  /** Entries left out by an ignore rule: folders, listed in `ignoredFolders`, and files, only counted. */
  ignored: number;
  /** The folders among `ignored`, left out whole. Not there in a report stored by a version that only counted them. */
  ignoredFolders?: LocalLeftOutList;
  leftOut: {
    sensitive: LocalLeftOutList;
    tooLarge: LocalLeftOutList;
    cloudOnly: LocalLeftOutList;
    unreadable: LocalLeftOutList;
    links: LocalLeftOutList;
    unsupportedNames: LocalLeftOutList;
  };
  /** Imported, but worth knowing; `kept`: unreadable now, the copy keeps the last content. */
  notes: {
    nestedRepos: LocalLeftOutList;
    readOnly: LocalLeftOutList;
    hardLinks: LocalLeftOutList;
    longPaths: LocalLeftOutList;
    kept: LocalLeftOutList;
  };
}

export interface LocalProjectResponse {
  project: LocalProject;
}

/** `project` is `null` when it was a copy no project uses that was being looked through. */
export interface CancelLocalProjectResponse {
  project: LocalProject | null;
}

export interface LocalProjectsResponse {
  projects: LocalProject[];
}

/** Where the user's folder is, looked at when the detail is asked for. */
export interface LocalProjectFolder {
  /**
   * `there`: it can be read. `diskAway`: its drive, disk or network place is not connected. `notThere`: nothing
   * is at its place; moved, renamed or deleted cannot be told apart. `replaced`: a link or a file stands there.
   * `unreadable`: no permission to look. `noAnswer`: the disk did not answer in time. `otherFolder`: a folder that
   * is not the registered one. `unsureFolder`: nobody can tell whether it is. Into neither anything is written.
   */
  state: 'there' | 'diskAway' | 'notThere' | 'replaced' | 'unreadable' | 'noAnswer' | 'otherFolder' | 'unsureFolder';
  /** For the user; `null` when it is there. */
  message: string | null;
  /** With the last two: what the user was shown, for `recognizeLocalProject`. */
  shown?: string;
}

export interface LocalProjectDetail {
  project: LocalProject;
  /** The last scan; `null` before the first and, for a project without a copy, after a restart. */
  report: LocalProjectReport | null;
  volume: LocalProjectVolume;
  /** The default ignore list; `locked` rules cannot be switched off. */
  defaultRules: Array<{ rule: string; locked: boolean }>;
  folder: LocalProjectFolder;
  /**
   * What was in the internal copy and nowhere else when it was brought up to date, or put back after an update that failed:
   * moved out, whole, to a folder of its own. The latest first.
   */
  setAside: LocalSetAside[];
}

export interface LocalSetAside {
  /** The folder it is in now; everything has the place below it that it had in the copy. */
  path: string;
  files: number;
  /** The first few, with `/`. */
  names: string[];
}

/** One thing in an internal copy that may be nowhere else, or that could not be found out (`kind` `unknown`). */
export interface LocalCopyFinding {
  kind: string;
  /** For the user, complete by itself: how many, and the first few names. */
  text: string;
  /** Long paths, ids and what git said. */
  detail?: string;
}

/** What a refused deletion tells (`code` `LOCAL_PROJECT_UNMERGED`), looked up on the disk right then. */
export interface LocalCopyCheck {
  /** Of all that was found, with the complete lists: what the user agrees to, sent back as `seen`. */
  digest: string;
  path: string;
  /** Files members work on; `bytes` is the whole copy, `null` when it could not be counted. */
  files: number;
  bytes: number | null;
  found: LocalCopyFinding[];
  /** Sentences for the user that go with the list: what was not found, where the user's own files are, what else goes. */
  about: string[];
  /** Where the user's folder is; `null` for a copy without a project: nobody knows which folder it was. */
  folder: LocalProjectFolder | null;
  /** The digest that was sent is of something else: the copy changed since. */
  changed: boolean;
}

/** An internal copy no project uses any more, as a lost or older database leaves it. Only the user deletes one. */
export interface LocalLeftover {
  /** The name of its folder. */
  name: string;
  path: string;
  /**
   * `unchecked`: nobody could look into it yet. `checked`: `found` is what was in it at `checkedAt`. `half`: a deletion
   * the user agreed to stopped in the middle; what is left stays until they are asked about it and agree once more.
   * `renamed`: it was not deleted, but did not get its name back; all of it is there, and it can be deleted like any other.
   */
  state: 'unchecked' | 'checked' | 'half' | 'renamed';
  /** When it was first seen to have no project; `null` until the next start. */
  since: number | null;
  /** For the user: why it could not be looked into or not be deleted to the end, or what it is called now and where it is. */
  why: string | null;
  found: LocalCopyFinding[];
  /** `null` while nobody counted. */
  files: number | null;
  bytes: number | null;
  checkedAt: number | null;
}

export interface LocalLeftovers {
  /** The last check at a start; `null` before the first. */
  checkedAt: number | null;
  /** Why it cannot be told which copies have no project, for the user. */
  problem: string | null;
  copies: LocalLeftover[];
  /** The last 50 the user had deleted, the latest first. `why`: how, and what they had been told. */
  cleared: Array<{ path: string; bytes: number | null; why: string; at: number }>;
}

export interface InspectLocalFolderRequest {
  path: string;
}

/** Each field present replaces the stored one as a whole; `singleFileBytes: null` restores 50 MiB. */
export interface UpdateLocalProjectRequest {
  ignore?: string[];
  include?: string[];
  disabledRules?: string[];
  /** 1 … 209715200 (200 MiB). */
  singleFileBytes?: number | null;
}

/** `textHash`: SHA-256 (64 lower-case hexadecimal characters) of the text the user saw. */
export interface CreateLocalProjectRequest extends UpdateLocalProjectRequest {
  path: string;
  consent: { accepted: true; textHash: string };
}

/** The answer holds for this folder up to the size `ask` told; a refresh that finds more asks again. */
export interface AnswerLocalProjectRequest {
  askId: string;
  accepted: true;
  textHash: string;
}

/** The user's word that the folder that is there is theirs. `shown`: from `LocalProjectFolder`. */
export interface RecognizeLocalProjectRequest {
  shown: string;
}

/** Sent to every socket. `project` is `null` once the project was removed. */
export type LocalProjectServerEvent = { type: 'LOCAL_PROJECT_UPDATED'; id: string; project: LocalProject | null };

/**
 * How far the look into a copy that is to be deleted is, or the deletion. `id`: of its project, or the first twelve
 * characters of its folder's name. `looking` can be stopped (`cancelLocalProject`), `deleting` cannot. `total` is `null`
 * while nobody counted yet.
 */
export type LocalCopyProgressEvent = { type: 'LOCAL_COPY_PROGRESS'; id: string; step: 'looking' | 'deleting'; files: number; total: number | null };
