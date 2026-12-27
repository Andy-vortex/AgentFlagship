// Pure helpers over the run rows of scheduled tasks: which ones did not work, which of those the user has not
// looked at yet, and how rows from the routes and from the socket become one list.
import type { ScheduleRunView } from '@agent-office/shared';

/** The sentence was not posted, or it was and nothing came of it. */
export const isProblem = (run: ScheduleRunView): boolean => run.status !== 'posted' || run.reasonCode !== null;

/** A row that stands for one more skip, or that says since when its planning broke off, is news again. */
export const seenKey = (run: ScheduleRunView): string => `${run.id}|${run.occurrences}|${run.reasonCode ?? ''}`;

export type Seen = Readonly<Record<string, readonly string[]>>;

/** The rows of one task that did not work and were not looked at. */
export function unreadRuns(runs: readonly ScheduleRunView[], seen: readonly string[] = []): ScheduleRunView[] {
  return runs.filter((run) => isProblem(run) && !seen.includes(seenKey(run)));
}

/** Newest first, each run once; where both have it, the row of `newer` stands. */
export function mergeRuns(older: readonly ScheduleRunView[], newer: readonly ScheduleRunView[]): ScheduleRunView[] {
  const byId = new Map([...older, ...newer].map((run) => [run.id, run]));
  return [...byId.values()].sort((a, b) => b.runNumber - a.runNumber);
}
