import { existsSync, readFileSync } from 'node:fs';
import { isSameProcessAlive, killByIdentity, type ProcessIdentity } from './process.js';

export interface LeftoverDeps {
  alive?: (identity: ProcessIdentity) => boolean;
  kill?: (identity: ProcessIdentity, options: { sudo?: boolean }) => boolean;
  now?: () => number;
  sleep?: (ms: number) => Promise<void>;
}

/** How long the killed processes may take to be gone. */
const GONE_WITHIN_MS = 10_000;

/**
 * Ends what the stubs of a test started and left running: worker stubs that logged a start but no exit, and
 * the descendants they recorded, those of root too. Only a process that the log names by its pid and that
 * still has the test folder in its command line (and its start time, where that was recorded) is ended.
 * Rejects with the pids of those that are still there afterwards.
 */
export async function killLeftoverStubs(stubLog: string, root: string, deps: LeftoverDeps = {}): Promise<void> {
  if (!existsSync(stubLog)) return;
  const alive = deps.alive ?? isSameProcessAlive;
  const kill = deps.kill ?? killByIdentity;
  const now = deps.now ?? Date.now;
  const sleep = deps.sleep ?? ((ms: number) => new Promise<void>(resolve => { setTimeout(resolve, ms); }));
  const lines = readFileSync(stubLog, 'utf8')
    .split('\n')
    .filter(Boolean)
    .map(line => {
      try {
        return JSON.parse(line) as { event?: string; pid?: number; ppid?: number; callId?: string; startTime?: string | null; kind?: string; name?: string };
      } catch {
        return {};
      }
    });
  const found = new Map<string, { identity: ProcessIdentity; sudo: boolean; what: string }>();
  const add = (pid: number | undefined, startToken: string | undefined, sudo: boolean, what: string) => {
    // One process is a pid and its start time; a reused pid is another process.
    const key = `${pid} ${startToken ?? ''}`;
    if (pid && !found.has(key)) found.set(key, { identity: { pid, startToken, marker: root }, sudo, what });
  };
  // By call, not by pid: Windows gives the pid of a worker that exited to a later one, which would
  // then count as exited too and be left running.
  const exited = new Set(lines.filter(l => l.event === 'exit').map(l => l.callId));
  for (const l of lines) if (l.event === 'worker' && !exited.has(l.callId)) add(l.pid, undefined, false, 'worker');
  for (const l of lines) {
    // 'spawning' is there from the first moment, 'spawned' a little later and with the start time.
    if (l.event !== 'spawned' && l.event !== 'spawning') continue;
    const sudo = l.kind === 'sudo';
    add(l.pid, l.startTime ?? undefined, sudo, `${l.name ?? 'descendant'}${sudo ? ', of root' : ''}`);
    // The sudo that waits for it, which is of root as well.
    if (sudo) add(l.ppid, undefined, true, `sudo of ${l.name ?? 'descendant'}`);
  }
  let left = [...found.values()].filter(p => alive(p.identity));
  for (const p of left) kill(p.identity, { sudo: p.sudo });
  const deadline = now() + GONE_WITHIN_MS;
  for (;;) {
    left = left.filter(p => alive(p.identity));
    if (!left.length) return;
    if (now() >= deadline) break;
    await sleep(50);
  }
  throw new Error('the test left processes running that could not be ended: '
    + left.map(p => `pid ${p.identity.pid} (${p.what})`).join(', '));
}
