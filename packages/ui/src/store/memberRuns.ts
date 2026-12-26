// What the page knows of the run of a member that is at work (block HK1). That a run is over, or that nobody is at work, is
// said only where the kernel has said so: in a thread that it sent, or in its answer about a line. A thread that is not in
// view (another conversation is open) says nothing about its member, and a list that still names a run which another one has
// followed is an old one: then the page is not sure, and all it has is what it was told last.
import type { ThreadNode } from '@agent-office/shared';

/** `run`: null for nobody at work. There is no `run` as long as the page is not `sure`, so it cannot be taken for that. */
export type AtWork = { sure: true; run: string | null } | { sure: false; last: string | null };

/** `runs`: all that the page was told of, one after the other; none comes back. */
interface Told { runs: string[]; last: string | null }
const told = new Map<string, Told>();
/** For a test: a page that was just opened. */
export const forgetRuns = () => told.clear();

function hear(thread: string, run: string | null) {
  const runs = told.get(thread)?.runs ?? [];
  if (run !== null && runs.includes(run) && runs.at(-1) !== run) return;
  told.set(thread, { runs: run === null || runs.at(-1) === run ? runs : [...runs, run], last: run });
}

type Threads = readonly Pick<ThreadNode, 'id' | 'memberRun'>[];
export const hearThreads = (threads: Threads) => threads.forEach((t) => hear(t.id, t.memberRun ?? null));
/** An answer about a line for the run `sentFor`: news only while nothing newer was told. */
export function hearAnswer(thread: string, sentFor: string | undefined, run: string | undefined) {
  if ((told.get(thread)?.last ?? null) === (sentFor ?? null)) hear(thread, run ?? null);
}

export function atWork(threads: Threads, thread: string): AtWork {
  const listed = threads.find((t) => t.id === thread);
  const { runs, last }: Told = told.get(thread) ?? { runs: [], last: null };
  const run = listed?.memberRun ?? null;
  const old = run !== null && runs.includes(run) && runs.at(-1) !== run;
  return listed && !old ? { sure: true, run } : { sure: false, last };
}
