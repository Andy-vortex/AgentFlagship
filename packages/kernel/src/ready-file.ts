import { randomBytes } from 'node:crypto';
import { renameSync, rmSync, writeFileSync } from 'node:fs';

export interface KernelReadyMessage {
  type: 'kernel-ready';
  port: number;
  token: string;
}

/**
 * `--ready-file <path>` (or `--ready-file=<path>`): where to publish the ready message for a
 * launcher that is not a Node parent with an IPC channel. Taken from argv only, never from the
 * environment, so CLIs and the MCP child that inherit the kernel's environment never learn it.
 */
export function readyFileFromArgv(argv: readonly string[]): string | undefined {
  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i];
    if (arg.startsWith('--ready-file=')) return arg.slice('--ready-file='.length) || undefined;
    if (arg === '--ready-file') {
      const next = argv[i + 1];
      return next && !next.startsWith('--') ? next : undefined;
    }
  }
  return undefined;
}

/**
 * Write the message next to its final path with owner-only mode, then rename it into place, so a
 * reader sees either no file or the whole JSON. On Windows the mode is not applied; the file
 * inherits the folder's ACL, so the launcher must choose a private folder.
 */
export function writeReadyFile(file: string, message: KernelReadyMessage): void {
  const temp = file + '.' + randomBytes(6).toString('hex') + '.tmp';
  try {
    writeFileSync(temp, JSON.stringify(message), { mode: 0o600, flag: 'wx' });
    renameSync(temp, file);
  } catch (error) {
    rmSync(temp, { force: true });
    throw error;
  }
}
