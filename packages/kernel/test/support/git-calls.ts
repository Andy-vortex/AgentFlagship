import { ChildProcess, type SpawnOptions } from 'node:child_process';
import path from 'node:path';

export interface GitCall {
  cwd: string;
  args: string[];
  startedAt: number;
  endedAt?: number;
  code?: number | null;
  signal?: NodeJS.Signals | null;
  stderr: string;
}

/** The normalized options Node passes to ChildProcess.prototype.spawn; args[0] is argv0. */
type InternalSpawnOptions = SpawnOptions & { file: string; args?: string[] };

const GIT = /(?:^|[\\/])git(?:\.exe)?$/i;
const MAX_STDERR = 2_000;

/**
 * Records every asynchronous `git` process the code under test starts, with its stderr and exit
 * status, for failure messages only. The product runs Git through promisified execFile, which keeps
 * the original function, so the hook sits on ChildProcess.prototype.spawn, which every async
 * child process goes through. It adds a listener and changes nothing the product sees.
 */
export function recordGitCalls(): { calls: GitCall[]; restore(): void } {
  const calls: GitCall[] = [];
  // ChildProcess.prototype.spawn is internal to Node and missing from its type definitions.
  const proto = ChildProcess.prototype as unknown as { spawn: (this: ChildProcess, options: InternalSpawnOptions) => unknown };
  const original = proto.spawn;
  proto.spawn = function (this: ChildProcess, options: InternalSpawnOptions) {
    const result = original.call(this, options);
    if (GIT.test(options.file)) {
      const call: GitCall = {
        cwd: String(options.cwd ?? process.cwd()),
        args: (options.args ?? []).slice(1),
        startedAt: Date.now(),
        stderr: '',
      };
      calls.push(call);
      this.stderr?.on('data', (chunk: Buffer | string) => {
        if (call.stderr.length < MAX_STDERR) call.stderr = (call.stderr + String(chunk)).slice(0, MAX_STDERR);
      });
      this.once('exit', (code, signal) => {
        call.code = code;
        call.signal = signal;
        call.endedAt = Date.now();
      });
    }
    return result;
  };
  return { calls, restore() { proto.spawn = original; } };
}

function samePath(a: string, b: string): boolean {
  const norm = (p: string) => {
    const resolved = path.resolve(p);
    return process.platform === 'win32' ? resolved.toLowerCase() : resolved;
  };
  const left = norm(a);
  const right = norm(b);
  return left === right || left.startsWith(right + path.sep);
}

/** Git calls that ran in, or named, the given worktree path or branch. */
export function gitCallsFor(calls: GitCall[], match: { path?: string; branch?: string }): GitCall[] {
  return calls.filter((call) =>
    (match.path && (samePath(call.cwd, match.path) || call.args.some((arg) => path.isAbsolute(arg) && samePath(arg, match.path!)))) ||
    (match.branch && call.args.some((arg) => arg.includes(match.branch!))));
}

export function describeGitCall(call: GitCall): string {
  const status = call.endedAt === undefined ? 'still running' : call.signal ? `signal ${call.signal}` : `exit ${call.code}`;
  const stderr = call.stderr.trim() ? `\n      stderr: ${call.stderr.trim().replace(/\r?\n/g, '\n              ')}` : '';
  return `    git ${call.args.join(' ')} (cwd ${call.cwd}; ${status}; ${call.endedAt === undefined ? '?' : call.endedAt - call.startedAt} ms)${stderr}`;
}
