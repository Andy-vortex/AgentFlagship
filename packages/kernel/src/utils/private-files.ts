import fs from 'node:fs';
import path from 'node:path';

// Owner-only permissions for the local data directory. POSIX only: on Windows the
// mode bits do not express this, so every helper here is a no-op there.
export const PRIVATE_DIR_MODE = 0o700;
export const PRIVATE_FILE_MODE = 0o600;

const posix = process.platform !== 'win32';

type Warn = (message: string, detail?: unknown) => void;

function chmodIfLoose(target: string, mode: number, warn?: Warn): void {
  try {
    const stat = fs.lstatSync(target);
    if (stat.isSymbolicLink()) return;
    if ((stat.mode & 0o777) === mode) return;
    fs.chmodSync(target, mode);
  } catch (error) {
    if ((error as NodeJS.ErrnoException)?.code === 'ENOENT') return;
    warn?.('无法收紧本地数据权限: ' + target, error);
  }
}

/** Create the directory (and parents) if needed; the last level is owner-only. Never throws on chmod failure. */
export function ensurePrivateDir(dir: string, warn?: Warn): void {
  if (!fs.existsSync(dir)) fs.mkdirSync(dir, { recursive: true, mode: PRIVATE_DIR_MODE });
  if (posix) chmodIfLoose(dir, PRIVATE_DIR_MODE, warn);
}

/** Set an existing file to owner read/write only. Missing files are ignored. */
export function makeFilePrivate(file: string, warn?: Warn): void {
  if (posix) chmodIfLoose(file, PRIVATE_FILE_MODE, warn);
}

/**
 * Tighten an existing data directory at startup: the directory itself, its regular
 * files, and the files of the listed subdirectories that hold kernel data.
 * Other subdirectories (worktrees, skills) are left as they are: their contents
 * belong to projects and may need their own modes.
 */
export function tightenDataDir(dir: string, privateSubdirs: readonly string[] = [], warn?: Warn): void {
  if (!posix || !fs.existsSync(dir)) return;
  chmodIfLoose(dir, PRIVATE_DIR_MODE, warn);
  const tightenFiles = (target: string) => {
    let entries: fs.Dirent[];
    try {
      entries = fs.readdirSync(target, { withFileTypes: true });
    } catch (error) {
      warn?.('无法读取本地数据目录: ' + target, error);
      return;
    }
    for (const entry of entries) {
      if (entry.isFile()) chmodIfLoose(path.join(target, entry.name), PRIVATE_FILE_MODE, warn);
    }
  };
  tightenFiles(dir);
  for (const name of privateSubdirs) {
    const sub = path.join(dir, name);
    let stat: fs.Stats;
    try { stat = fs.lstatSync(sub); } catch { continue; }
    if (!stat.isDirectory()) continue;
    chmodIfLoose(sub, PRIVATE_DIR_MODE, warn);
    tightenFiles(sub);
  }
}
