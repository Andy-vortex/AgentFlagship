import { homedir } from 'node:os';
import path from 'node:path';

export interface NpmCommand {
  file: string;
  args: string[];
  windowsVerbatimArguments?: boolean;
}

/**
 * How to start npm with the given arguments without handing anything else to a shell.
 *
 * On Windows npm is `npm.cmd`, which Node only starts through cmd.exe. The command line is
 * built the way Node's own `shell: true` builds it, and only plain tokens are accepted so
 * cmd.exe has nothing to expand, quote or redirect.
 */
export function npmCommand(
  args: readonly string[], platform: NodeJS.Platform = process.platform, comspec = process.env.ComSpec,
): NpmCommand {
  if (platform !== 'win32') return { file: 'npm', args: [...args] };
  const unsafe = args.find((arg) => !/^[\w.@/=+-]+$/.test(arg));
  if (unsafe !== undefined) throw new Error(`npm argument cannot be passed through cmd.exe: ${JSON.stringify(unsafe)}`);
  return { file: comspec || 'cmd.exe', args: ['/d', '/s', '/c', `"npm.cmd ${args.join(' ')}"`], windowsVerbatimArguments: true };
}

/**
 * npm's own default cache directory, for runs that point HOME at a temporary directory but
 * must still find packages the user already cached: `%LOCALAPPDATA%\npm-cache` on Windows,
 * `~/.npm` elsewhere.
 */
export function defaultNpmCache(
  platform: NodeJS.Platform = process.platform, env: NodeJS.ProcessEnv = process.env, home = homedir(),
): string {
  return platform === 'win32' ? path.win32.join(env.LOCALAPPDATA || home, 'npm-cache') : path.posix.join(home, '.npm');
}
