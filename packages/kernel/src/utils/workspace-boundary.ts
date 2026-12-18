import fs from 'node:fs';
import path from 'node:path';

/** Real path when the target exists, otherwise the lexically resolved path. */
export function canonicalPath(target: string): string {
  try {
    return fs.realpathSync.native(target);
  } catch {
    return path.resolve(target);
  }
}

function contains(root: string, target: string): boolean {
  const rel = path.relative(root, target);
  return rel === '' || (!rel.startsWith('..') && !path.isAbsolute(rel));
}

/**
 * True when `target` exists and, after resolving every symbolic link on the way, lies
 * outside the real path of `root`. A missing target is not an escape: callers report
 * it as not found.
 */
export function resolvesOutsideSync(root: string, target: string): boolean {
  let real: string;
  try {
    real = fs.realpathSync.native(target);
  } catch {
    return false;
  }
  return !contains(canonicalPath(root), real);
}

export async function resolvesOutside(root: string, target: string): Promise<boolean> {
  let real: string;
  try {
    real = await fs.promises.realpath(target);
  } catch {
    return false;
  }
  let realRoot: string;
  try {
    realRoot = await fs.promises.realpath(root);
  } catch {
    realRoot = path.resolve(root);
  }
  return !contains(realRoot, real);
}

/** Whether `candidate` names one of the known workspace roots (compared by real path). */
export function isKnownWorkspace(candidate: string, known: Iterable<string>): boolean {
  const wanted = canonicalPath(candidate);
  for (const root of known) {
    if (root && canonicalPath(root) === wanted) return true;
  }
  return false;
}
