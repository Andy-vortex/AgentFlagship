import path from 'node:path';

/**
 * Comparison key for an absolute path printed by Git or resolved by Node.
 *
 * Git for Windows prints `C:/Users/x` where Node's realpath gives `C:\Users\x`, and
 * Windows file names compare without regard to case. Only that spelling is folded here:
 * nothing is resolved on disk, so a symlink or a moved directory never matches the path
 * Git registered. On other platforms the path is used exactly as given.
 */
export function gitPathKey(p: string, platform: NodeJS.Platform = process.platform): string {
  if (platform !== 'win32') return p;
  const normalized = path.win32.normalize(p);
  const root = path.win32.parse(normalized).root;
  return (normalized.length > root.length ? normalized.replace(/\\+$/, '') : normalized).toLowerCase();
}

export function sameGitPath(a: string, b: string, platform: NodeJS.Platform = process.platform): boolean {
  return gitPathKey(a, platform) === gitPathKey(b, platform);
}

/**
 * Whether `git worktree list --porcelain -z` registers `dir` as a worktree whose entry
 * also carries every given attribute line, such as `branch refs/heads/x` or `HEAD <sha>`.
 */
export function isRegisteredWorktree(
  listing: string, dir: string, attributes: readonly string[], platform: NodeJS.Platform = process.platform,
): boolean {
  return listing.split('\0\0').some((block) => {
    const [first, ...rest] = block.split('\0').filter(Boolean);
    return first !== undefined && first.startsWith('worktree ') &&
      sameGitPath(first.slice('worktree '.length), dir, platform) &&
      attributes.every((attribute) => rest.includes(attribute));
  });
}
