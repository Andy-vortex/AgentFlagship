import { AsyncLocalStorage } from 'node:async_hooks';
import { appendFileSync, existsSync, readFileSync, rmSync } from 'node:fs';
import path from 'node:path';
import type { TestContext } from 'node:test';
import { isPidAlive } from './process.js';

// Names and times the waits of a flow test, so a case that runs into its time limit says which wait
// it was in. The helpers of flow.ts and kernel.ts open the steps; a test only wraps its body in
// traced() (or its hooks and cases in one StepTrace). Without that wrapper nothing is recorded.
// No step has a limit of its own, and nothing here waits, retries or changes a result.
//
//   AF_STEP_TIMES=1   print one line with every step's time after each traced case
//   AF_KEEP_FAILED=1  keep the temp folders of a failed traced case and print their paths

interface Step {
  name: string;
  startedAt: number;
  endedAt?: number;
  failed?: boolean;
  /** Steps opened inside this one: the polls of an until(), the git commands of a preparation. */
  calls: number;
  slowest?: { name: string; ms: number };
  open: Set<Step>;
}

/** A hook or a case. `ended`: the runner's time limit ended it, and what its body still does is no news. */
interface Section { name: string; startedAt: number; steps: Step[]; ended?: boolean }

interface Place { trace: StepTrace; section: Section; parent?: Step }
const context = new AsyncLocalStorage<Place>();
/** Folders of failed cases, which removeFolder() leaves in place with AF_KEEP_FAILED=1. */
const failedFolders = new Set<string>();

const secs = (ms: number) => (ms / 1000).toFixed(1) + ' s';
const spent = (s: Step, now: number) => (s.endedAt ?? now) - s.startedAt;

function describeStep(s: Step, now: number): string {
  const inner = s.calls
    ? ` (${s.calls} calls inside${s.slowest ? `, slowest ${s.slowest.name} ${secs(s.slowest.ms)}` : ''})`
    : '';
  return `${s.name}: ${secs(spent(s, now))}${s.failed ? ' FAILED' : ''}${inner}`;
}

/** Time of a section that no step covers: the test's own code. Steps may overlap (Promise.all). */
function outsideSteps(section: Section, now: number): number {
  let covered = 0;
  let until = section.startedAt;
  for (const s of section.steps) {
    const end = s.endedAt ?? now;
    covered += Math.max(0, end - Math.max(until, s.startedAt));
    until = Math.max(until, end);
  }
  return now - section.startedAt - covered;
}

/**
 * The last lines of the kernel's own log, if it keeps one where the Rust kernel does
 * (`<home>/.agenthub/logs/kernel.log`), for assertion messages: a failure on a system nobody can
 * run locally then says what the kernel saw.
 */
export function kernelLogTail(kernel: { home: string }, lines = 30): string {
  const file = path.join(kernel.home, '.agenthub', 'logs', 'kernel.log');
  if (!existsSync(file)) return '';
  return '\nkernel log:\n' + readFileSync(file, 'utf8').trimEnd().split('\n').slice(-lines).join('\n');
}

/** The steps of one case, or of a describe block whose hooks and cases share a kernel. */
export class StepTrace {
  private sections: Section[] = [];
  private folders = new Map<string, { home?: string }>();
  private kernels = new Set<number>();

  /** Wraps a before() hook: its steps count as a section of their own, and a failure carries the report. */
  hook(fn: () => Promise<void>): () => Promise<void> {
    return () => this.run(this.begin('before hook'), fn);
  }

  /** Wraps a test body. Its own failure and the runner's time limit both end up with the report. */
  test(fn: (t: TestContext) => Promise<void>): (t: TestContext) => Promise<void> {
    return async t => {
      const section = this.begin(t.name);
      let settled = false;
      // The runner's limit ends the case without the body noticing. It aborts the signal right after
      // it recorded its error and before any cleanup, so the kernel, its log and its children are
      // still there; the report goes into that error, which is what the reporters print.
      t.signal.addEventListener('abort', () => {
        if (settled) return;
        section.ended = true;
        const text = this.report(section);
        const failure = (t as { error?: (Error & { cause?: unknown }) | null }).error;
        if (failure) failure.cause = new Error(messageOf(failure.cause ?? failure) + text, { cause: failure.cause });
        else t.diagnostic(text);
        this.printTimes(section, 'TIME LIMIT');
      }, { once: true });
      try {
        await this.run(section, () => fn(t));
      } finally {
        settled = true;
      }
    };
  }

  private begin(name: string): Section {
    const section: Section = { name, startedAt: Date.now(), steps: [] };
    this.sections.push(section);
    return section;
  }

  private async run(section: Section, fn: () => Promise<void>): Promise<void> {
    try {
      await context.run({ trace: this, section }, fn);
      if (!section.ended) this.printTimes(section, 'ok');
    } catch (error) {
      // After the runner's limit the body fails on a kernel that is being stopped: already reported.
      if (section.ended) throw error;
      const text = this.report(section);
      this.printTimes(section, 'FAILED');
      throw new Error(messageOf(error) + text, { cause: error });
    }
  }

  open(name: string, { section, parent }: Place): Step {
    const s: Step = { name, startedAt: Date.now(), calls: 0, open: new Set() };
    if (parent) {
      parent.calls++;
      parent.open.add(s);
    } else {
      section.steps.push(s);
      this.note(section, `${new Date(s.startedAt).toISOString()} start ${name}`);
    }
    return s;
  }

  close(s: Step, { section, parent }: Place, failed = false): void {
    s.endedAt = Date.now();
    if (failed) s.failed = true;
    const ms = spent(s, s.endedAt);
    if (parent) {
      parent.open.delete(s);
      if (!parent.slowest || ms > parent.slowest.ms) parent.slowest = { name: s.name, ms };
    } else {
      this.note(section, `${new Date(s.endedAt).toISOString()} ${failed ? 'fail ' : 'end  '} ${describeStep(s, s.endedAt)}`);
    }
  }

  addFolder(root: string, home?: string): void {
    this.folders.set(root, { home });
  }

  addKernel(pid: number): void {
    this.kernels.add(pid);
  }

  /**
   * Top-level steps also go to <root>/steps.log as they happen: when the limit of the whole file
   * ends the test process, no report can be made, but the folder (and this file) stays behind.
   */
  private note(section: Section, line: string): void {
    const root = [...this.folders].findLast(([, f]) => f.home)?.[0];
    if (!root || section.ended) return;
    try { appendFileSync(path.join(root, 'steps.log'), line + '\n'); } catch { /* the folder is gone */ }
  }

  /** Where the case is, what came before, what still runs and what the kernel logged last. */
  private report(section: Section): string {
    const now = Date.now();
    for (const root of this.folders.keys()) failedFolders.add(root);
    const lines: string[] = [];
    const open = section.steps.filter(s => s.endedAt === undefined);
    const last = section.steps.at(-1);
    for (const s of open) {
      lines.push('waiting in step: ' + describeStep(s, now));
      for (const inner of s.open) lines.push('  now inside: ' + describeStep(inner, now));
    }
    if (!open.length) {
      lines.push(last ? `${last.failed ? 'failed in' : 'failed after'} step: ${describeStep(last, now)}` : 'failed before the first step');
    }
    for (const s of this.sections.slice(0, this.sections.indexOf(section))) lines.push(`earlier: ${s.name}: ${s.steps.length} steps, ${secs(s.steps.reduce((sum, x) => sum + spent(x, now), 0))}`);
    lines.push(`steps of this case (${secs(now - section.startedAt)} so far, ${secs(outsideSteps(section, now))} of it outside any step):`);
    for (const s of section.steps) lines.push(`  +${secs(s.startedAt - section.startedAt)} ${describeStep(s, now)}${s.endedAt === undefined ? ' STILL OPEN' : ''}`);
    lines.push(this.liveProcesses());
    if (process.env.AF_KEEP_FAILED === '1') for (const root of this.folders.keys()) lines.push('folder kept: ' + root);
    const home = [...this.folders.values()].findLast(f => f.home)?.home;
    return '\n' + lines.join('\n') + (home ? kernelLogTail({ home }, 20) || '\nkernel log: none' : '');
  }

  /** Counts the recorded processes that still have their pid; git children of the kernel are not recorded. */
  private liveProcesses(): string {
    const kernels = [...this.kernels].filter(pid => isPidAlive(pid));
    const stubs = new Map<number, string>();
    for (const root of this.folders.keys()) {
      const file = path.join(root, 'stub-calls.log');
      if (!existsSync(file)) continue;
      for (const line of readFileSync(file, 'utf8').split('\n').filter(Boolean)) {
        let call: { pid?: number; event?: string; name?: string };
        try { call = JSON.parse(line); } catch { continue; }
        if (!call.pid) continue;
        if (call.event === 'exit') stubs.delete(call.pid);
        else stubs.set(call.pid, `${call.name} ${call.event} ${call.pid}`);
      }
    }
    const live = [...stubs].filter(([pid]) => isPidAlive(pid)).map(([, label]) => label);
    return `live processes of this test: ${kernels.length + live.length} (kernels ${kernels.length}, stub CLIs ${live.length}${live.length ? ': ' + live.join(', ') : ''})`;
  }

  private printTimes(section: Section, result: string): void {
    if (process.env.AF_STEP_TIMES !== '1') return;
    const now = Date.now();
    const steps = section.steps.map(s => `${s.name}=${(spent(s, now) / 1000).toFixed(2)}` +
      (s.calls ? `(x${s.calls}, max ${((s.slowest?.ms ?? 0) / 1000).toFixed(2)})` : '') + (s.endedAt === undefined ? '(open)' : ''));
    console.log(`[steps] ${section.name} | ${result} ${((now - section.startedAt) / 1000).toFixed(2)} | outside=${(outsideSteps(section, now) / 1000).toFixed(2)} | ${steps.join(' | ')}`);
  }
}

const messageOf = (error: unknown) => (error instanceof Error ? error.message : String(error));

/** Wraps the body of a case that starts everything it uses itself. */
export function traced(fn: (t: TestContext) => Promise<void>): (t: TestContext) => Promise<void> {
  return t => new StepTrace().test(fn)(t);
}

/** Runs `run` as a named step of the current trace; just runs it when there is none. */
export function step<T>(name: string, run: () => Promise<T>): Promise<T> {
  const at = context.getStore();
  if (!at) return run();
  const s = at.trace.open(name, at);
  return context.run({ ...at, parent: s }, run).then(
    value => { at.trace.close(s, at); return value; },
    error => { at.trace.close(s, at, true); throw error; },
  );
}

/** step() for work that blocks, such as the fixture's own git commands. */
export function stepSync<T>(name: string, run: () => T): T {
  const at = context.getStore();
  if (!at) return run();
  const s = at.trace.open(name, at);
  let failed = true;
  try {
    const value = context.run({ ...at, parent: s }, run);
    failed = false;
    return value;
  } finally {
    at.trace.close(s, at, failed);
  }
}

/** Tells the current trace about a test folder: its kernel log, its stub log and whether to keep it. */
export function trackFolder(root: string, home?: string): void {
  context.getStore()?.trace.addFolder(root, home);
}

export function trackKernel(pid: number | undefined): void {
  if (pid !== undefined) context.getStore()?.trace.addKernel(pid);
}

/** Removes a test folder, unless its traced case failed and AF_KEEP_FAILED=1 asks to keep it. */
export function removeFolder(root: string): void {
  if (process.env.AF_KEEP_FAILED === '1' && failedFolders.has(root)) {
    console.log('[steps] folder kept: ' + root);
    return;
  }
  rmSync(root, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 });
}
