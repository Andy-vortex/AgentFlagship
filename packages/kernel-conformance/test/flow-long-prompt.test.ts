// O3-F1 Windows long worker prompt pre-flight & refusal blackbox conformance tests.
// Verifies that on Windows the Rust kernel:
// - computes the full CreateProcessW UTF-16 command-line length (including containment shim prefix
//   and portable-pty quoting/escaping) before spawning a worker terminal,
// - allows prompts just under the 32,000-unit kernel budget to start and complete on attempt 1,
// - refuses prompts just over (or far over) the budget without launching the CLI and without
//   retrying (attempt 1, FAILED receipt with failureCode="PROMPT_TOO_LONG" and plain-language
//   summary, WORK_INCOMPLETE delivery, bounded terminal lines, valid WS event schema),
// - re-checks on every attempt so a rework that grows a prompt past the budget is refused on
//   attempt 2 without launching the CLI a second time.
import assert from 'node:assert/strict';
import { existsSync, mkdtempSync, readFileSync, rmSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { describe, it, type TestContext } from 'node:test';
import { stripVTControlCharacters } from 'node:util';
import {
  policyFor,
  startFlowKernel,
  SUPERVISOR,
  until,
  WORKER,
  type FlowKernel,
} from '../src/flow.js';
import type { EventSocket } from '../src/kernel.js';

type AgentKind = typeof SUPERVISOR | typeof WORKER;
type TextKind = 'ascii' | 'chinese' | 'quotes';

const BUDGET = 32_000;
const UNDER_BAND = 700;
const OVER_BAND = 800;
const SHIM_DUMMY_TOKEN = '0'.repeat(32);

const skipSuite = process.platform !== 'win32'
  ? 'Windows-only CreateProcessW command-line budget pre-flight tests'
  : false;

/**
 * Independent TypeScript reference implementation of `portable-pty` 0.9.0
 * `CommandBuilder::append_quoted` (`src/cmdbuilder.rs:702-742`), returning UTF-16 code units.
 * Used as an external oracle against the kernel's Rust implementation.
 */
function quotedUnits(arg: string): number {
  let needsQuotes = arg.length === 0;
  for (let i = 0; !needsQuotes && i < arg.length; i += 1) {
    const c = arg.charCodeAt(i);
    if (c === 0x20 || c === 0x09 || c === 0x0a || c === 0x0b || c === 0x22) {
      needsQuotes = true;
    }
  }
  if (!needsQuotes) {
    return arg.length;
  }
  let count = 1; // opening '"'
  let i = 0;
  while (i < arg.length) {
    let backslashes = 0;
    while (i < arg.length && arg.charCodeAt(i) === 0x5c) {
      i += 1;
      backslashes += 1;
    }
    if (i === arg.length) {
      count += backslashes * 2;
      break;
    }
    if (arg.charCodeAt(i) === 0x22) {
      count += backslashes * 2 + 2;
    } else {
      count += backslashes + 1;
    }
    i += 1;
  }
  count += 1; // closing '"'
  return count;
}

/**
 * Independent reference of `portable-pty` 0.9.0 `CommandBuilder::cmdline` (`src/cmdbuilder.rs:668-697`):
 * quoted program + single space + each quoted arg + terminating NUL.
 */
function commandLineUnits(program: string, args: string[]): number {
  let total = quotedUnits(program);
  for (const a of args) total += 1 + quotedUnits(a);
  return total + 1;
}

function shimCommandLineUnits(kernelBin: string, execPath: string, script: string, stubArgs: string[]): number {
  return commandLineUnits(kernelBin, ['--contain-shim', 'pty', SHIM_DUMMY_TOKEN, '--', execPath, script, ...stubArgs]);
}

function resolveKernelBin(): string {
  const raw = process.env.AO_KERNEL_CMD;
  assert.ok(raw, 'AO_KERNEL_CMD must be set when running kernel conformance tests');
  const parsed = JSON.parse(raw) as unknown;
  assert.ok(Array.isArray(parsed) && typeof parsed[0] === 'string' && parsed[0].length > 0, `unexpected AO_KERNEL_CMD: ${raw}`);
  return parsed[0];
}

function makePayload(kind: TextKind, len: number, tag: string, calibration = false): string {
  const header = calibration ? `[calib:${tag}] ` : `[probe:${tag}] `;
  const need = Math.max(1, len - header.length);
  let body: string;
  if (kind === 'ascii') {
    body = (calibration ? 'b' : 'a').repeat(need);
  } else if (kind === 'chinese') {
    body = (calibration ? '标' : '测').repeat(need);
  } else {
    body = '\\"'.repeat(Math.ceil(need / 2)).slice(0, need);
  }
  return header + body;
}

interface PromptLogEntry {
  name?: string;
  role?: string;
  callId?: string;
  args?: string[];
}

function readPromptLog(file: string): PromptLogEntry[] {
  if (!existsSync(file)) return [];
  return readFileSync(file, 'utf8')
    .split(/\r?\n/)
    .filter(Boolean)
    .map(line => JSON.parse(line) as PromptLogEntry);
}

interface SessionRun {
  thread: Record<string, any>;
  delivery: Record<string, any>;
  matchedCalls: Array<Record<string, any>>;
  promptEntries: PromptLogEntry[];
  strippedLog: string;
  promptLenLogged: number[];
}

async function setupCaseKernel(
  t: TestContext,
  workers: Array<Record<string, unknown>>,
): Promise<{ kernel: FlowKernel; events: EventSocket<any>; promptLog: string; kernelBin: string }> {
  const promptDir = mkdtempSync(path.join(os.tmpdir(), 'af-long-prompt-'));
  const promptLog = path.join(promptDir, 'prompts.jsonl');
  t.after(() => rmSync(promptDir, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 }));

  const kernel = await startFlowKernel(t, {
    env: { AF_STUB_PROMPT_LOG: promptLog },
    script: { workers },
  });
  const events = await kernel.ws<any>();
  const put = await kernel.api<any>('PUT /api/routing-policy', {
    body: policyFor(kernel.workspace, { checks: false, review: false }),
  });
  assert.equal(put.status, 200);
  return { kernel, events, promptLog, kernelBin: resolveKernelBin() };
}

async function dispatchAndWait(
  kernel: FlowKernel,
  events: EventSocket<any>,
  promptLog: string,
  agent: AgentKind,
  title: string,
  content: string,
): Promise<SessionRun> {
  const created = await kernel.api<any>('POST /api/sessions', {
    body: { title, workspacePath: kernel.workspace },
  });
  assert.equal(created.status, 201);
  const sessionId: string = created.body.session.session.id;

  const sent = await kernel.api<any>('POST /api/sessions/{id}/messages', {
    params: { id: sessionId },
    body: { content, targetAgentId: agent, disablePrerequisites: true, thinkingMode: 'medium' },
  });
  assert.equal(sent.status, 201, JSON.stringify(sent.body));

  const thread = await until(async () => {
    const detail = await kernel.api<any>('GET /api/sessions/{id}', { params: { id: sessionId } });
    const th = detail.body.session.threads?.[0];
    if (!th) return undefined;
    if (th.status === 'DONE' || th.status === 'FAILED') return th;
    return undefined;
  }, `thread terminal state for ${title}`, 60_000);

  const delivery = await until(async () => {
    const view = await kernel.api<any>('GET /api/sessions/{id}/recoveries', {
      params: { id: sessionId },
      headers: { 'X-Delivery-View': '1' },
    });
    const list = (view.body.deliveries ?? []) as Array<Record<string, unknown>>;
    const d = list[0];
    if (!d) return undefined;
    if (d.reason !== 'ACTIVE' && d.reason !== 'RETURNED') return d;
    return undefined;
  }, `delivery receipt for ${title}`, 60_000);

  const matchedCalls = kernel.calls().filter(
    call => call.event === 'worker' && call.name === agent && typeof call.cwd === 'string' && String(call.cwd).includes(String(thread.id)),
  );
  // By call id, not pid: this log also holds the calibration call, whose pid Windows may have given to this one.
  const callIds = new Set(matchedCalls.map(c => String(c.callId)));
  const promptEntries = readPromptLog(promptLog).filter(
    e => e.role === 'worker' && e.name === agent && Array.isArray(e.args) && callIds.has(String(e.callId)),
  );
  const ptyEvents = events.events
    .filter((e: any) => e.type === 'PTY_DATA' && e.threadId === thread.id)
    .map((e: any) => String(e.data ?? ''))
    .join('');
  const strippedLog = stripVTControlCharacters(ptyEvents || String(thread.logSnapshot ?? ''));
  const promptLenLogged = [...strippedLog.matchAll(/<prompt \((\d+) chars\)>/g)].map(m => Number(m[1]));

  return { thread, delivery, matchedCalls, promptEntries, strippedLog, promptLenLogged };
}

interface Calibration {
  calUnits: number;
  execPath: string;
  script: string;
  occurrences: number;
  solvePayloadLen: (targetUnits: number, targetTag: string) => { payloadLen: number; predictedUnits: number };
}

async function calibrate(
  kernel: FlowKernel,
  events: EventSocket<any>,
  promptLog: string,
  kernelBin: string,
  agent: AgentKind,
  kind: TextKind,
  calTag: string,
): Promise<Calibration> {
  const calPayload = makePayload(kind, 800, calTag, true);
  const res = await dispatchAndWait(kernel, events, promptLog, agent, `cal-${calTag}`, calPayload);
  assert.equal(res.thread.status, 'DONE', `calibration session must reach DONE, got ${res.thread.status}`);
  assert.equal(res.matchedCalls.length, 1, 'calibration must invoke stub once');
  assert.equal(res.promptEntries.length, 1, 'calibration must record argv in prompt log');

  const call = res.matchedCalls[0];
  const execPath = String(call.execPath ?? '');
  const script = String(call.script ?? '');
  assert.ok(execPath.length > 0 && script.length > 0, `worker call missing execPath/script: ${JSON.stringify(call)}`);

  const calArgs = res.promptEntries[0].args!;
  const promptIdx = calArgs.findIndex(a => a.includes(calPayload));
  assert.ok(promptIdx >= 0, 'calibration payload not found in stub argv');
  const promptArg = calArgs[promptIdx];
  const parts = promptArg.split(calPayload);
  const occurrences = parts.length - 1;
  assert.ok(occurrences >= 1, 'calibration payload must appear at least once in prompt arg');

  const calUnits = shimCommandLineUnits(kernelBin, execPath, script, calArgs);

  const predictUnits = (payloadLen: number, targetTag: string): number => {
    const candidatePayload = makePayload(kind, payloadLen, targetTag);
    const simulatedArgs = calArgs.slice();
    simulatedArgs[promptIdx] = parts.join(candidatePayload);
    return shimCommandLineUnits(kernelBin, execPath, script, simulatedArgs);
  };

  const solvePayloadLen = (targetUnits: number, targetTag: string) => {
    let lo = 800;
    let hi = 70_000;
    while (lo < hi) {
      const mid = (lo + hi) >> 1;
      if (predictUnits(mid, targetTag) < targetUnits) lo = mid + 1;
      else hi = mid;
    }
    return { payloadLen: lo, predictedUnits: predictUnits(lo, targetTag) };
  };

  return { calUnits, execPath, script, occurrences, solvePayloadLen };
}

function assertRefusedReceipt(
  res: SessionRun,
  events: EventSocket<any>,
  expectedAttempt: number,
  expectedStubInvocations: number,
  bandCheck: 'tight' | 'far',
): { measuredUnits: number; limit: number } {
  assert.equal(
    res.thread.status,
    'FAILED',
    `expected FAILED thread, got ${res.thread.status} (attempt=${res.thread.attempt}, calls=${res.matchedCalls.length}, prompts=${JSON.stringify(res.promptLenLogged)}, matches=${JSON.stringify(res.matchedCalls.map(c => c.match))})`,
  );
  assert.equal(Number(res.thread.attempt), expectedAttempt, `expected attempt=${expectedAttempt}, got ${res.thread.attempt}`);
  assert.equal(res.matchedCalls.length, expectedStubInvocations, `expected ${expectedStubInvocations} stub invocations`);

  const receipt = res.thread.receipt;
  assert.ok(receipt, 'FAILED thread must have a receipt');
  assert.equal(receipt.status, 'FAILED');
  assert.equal(receipt.failureCode, 'PROMPT_TOO_LONG');
  assert.match(
    String(receipt.summary ?? ''),
    /^这个任务的说明太长（约 \d+ 字），成员启动不了。请把任务拆小，或减少附件和前置说明。$/,
  );
  // 206 as a number of its own: the measured length may well contain those digits (32060).
  assert.doesNotMatch(String(receipt.summary ?? ''), /os error|CreateProcessW|\b206\b/);
  assert.doesNotMatch(String(receipt.testOutput ?? ''), /os error|CreateProcessW|\b206\b/);
  assert.equal(res.delivery.reason, 'WORK_INCOMPLETE');

  const lines = res.strippedLog.split(/\r?\n/);
  for (const line of lines) {
    assert.ok(line.length <= 600, `PTY_DATA line length ${line.length} exceeds 600: ${line.slice(0, 120)}...`);
  }
  assert.deepEqual(events.invalid, [], `unexpected invalid WS events: ${JSON.stringify(events.invalid)}`);

  const m = String(receipt.testOutput ?? '').match(/命令行长度\s+(\d+)\s*\/\s*上限\s+(\d+)/);
  assert.ok(m, `could not parse command line length from receipt.testOutput: ${receipt.testOutput}`);
  const measuredUnits = Number(m[1]);
  const limit = Number(m[2]);
  assert.equal(limit, BUDGET);
  if (bandCheck === 'tight') {
    assert.ok(
      measuredUnits > BUDGET && measuredUnits <= BUDGET + OVER_BAND,
      `measured refused length ${measuredUnits} outside (${BUDGET}, ${BUDGET + OVER_BAND}]`,
    );
  } else {
    assert.ok(measuredUnits > 60_000, `far-over refused length ${measuredUnits} should exceed 60,000`);
  }
  return { measuredUnits, limit };
}

const DEFAULT_PASS_WORKERS = [{
  lines: ['开始处理任务', '已完成分析并核对边界，本次无需修改文件。', '任务完成，结果已完整输出。'],
  lineDelayMs: 0,
  exit: 0,
}];

describe('windows long worker prompt pre-flight and refusal (O3-F1)', { skip: skipSuite }, () => {
  it('claude ascii just under the budget starts', { timeout: 70_000 }, async (t) => {
    const { kernel, events, promptLog, kernelBin } = await setupCaseKernel(t, DEFAULT_PASS_WORKERS);
    const cal = await calibrate(kernel, events, promptLog, kernelBin, SUPERVISOR, 'ascii', 'cal-aa');
    const { payloadLen, predictedUnits } = cal.solvePayloadLen(BUDGET - 300, 'run-zz');
    const res = await dispatchAndWait(kernel, events, promptLog, SUPERVISOR, 'run-zz', makePayload('ascii', payloadLen, 'run-zz'));

    assert.equal(res.thread.status, 'DONE');
    assert.equal(Number(res.thread.attempt), 1);
    assert.equal(res.matchedCalls.length, 1);
    assert.equal(res.promptEntries.length, 1);
    const args = res.promptEntries[0].args!;
    const pIdx = args.indexOf('-p');
    assert.ok(pIdx >= 0 && pIdx + 1 < args.length, 'claude args must contain -p <prompt>');
    assert.equal(res.promptLenLogged[0], args[pIdx + 1].length, 'logged <prompt (N chars)> must match stub prompt arg');

    const measuredUnits = shimCommandLineUnits(
      kernelBin,
      String(res.matchedCalls[0].execPath),
      String(res.matchedCalls[0].script),
      args,
    );
    assert.ok(
      measuredUnits >= BUDGET - UNDER_BAND && measuredUnits <= BUDGET,
      `measured pass length ${measuredUnits} outside [${BUDGET - UNDER_BAND}, ${BUDGET}]`,
    );
    assert.deepEqual(events.invalid, []);
    t.diagnostic(`measured=${measuredUnits} predicted=${predictedUnits} drift=${measuredUnits - predictedUnits} promptChars=${res.promptLenLogged[0]}`);
  });

  it('claude ascii just over the budget is refused once', { timeout: 70_000 }, async (t) => {
    const { kernel, events, promptLog, kernelBin } = await setupCaseKernel(t, DEFAULT_PASS_WORKERS);
    const cal = await calibrate(kernel, events, promptLog, kernelBin, SUPERVISOR, 'ascii', 'cal-bb');
    // The full shim command line has to land inside (32,000, 32,000 + shim prefix], so that leaving
    // out the prefix would falsely allow the spawn. The prefix has the length of this kernel's path:
    // aim at its middle. In a kernel of its own, as the calibration was: a second session of the same
    // kernel also recalls the first, which adds more than the prefix leaves room for.
    const prefix = shimCommandLineUnits(kernelBin, cal.execPath, cal.script, []) - commandLineUnits(cal.execPath, [cal.script]);
    const { payloadLen, predictedUnits } = cal.solvePayloadLen(BUDGET + Math.round(prefix / 2), 'run-yy');
    const fresh = await setupCaseKernel(t, DEFAULT_PASS_WORKERS);
    const res = await dispatchAndWait(fresh.kernel, fresh.events, fresh.promptLog, SUPERVISOR, 'run-yy', makePayload('ascii', payloadLen, 'run-yy'));
    const { measuredUnits } = assertRefusedReceipt(res, fresh.events, 1, 0, 'tight');
    assert.ok(measuredUnits - prefix <= BUDGET, `measured ${measuredUnits} is over the budget even without the shim prefix (${prefix})`);
    t.diagnostic(`measured=${measuredUnits} prefix=${prefix} predicted=${predictedUnits} drift=${measuredUnits - predictedUnits} promptChars=${res.promptLenLogged[0]}`);
  });

  it('codex ascii just over the budget is refused once', { timeout: 70_000 }, async (t) => {
    const { kernel, events, promptLog, kernelBin } = await setupCaseKernel(t, DEFAULT_PASS_WORKERS);
    const cal = await calibrate(kernel, events, promptLog, kernelBin, WORKER, 'ascii', 'cal-cc');
    const { payloadLen, predictedUnits } = cal.solvePayloadLen(BUDGET + 80, 'run-xx');
    const res = await dispatchAndWait(kernel, events, promptLog, WORKER, 'run-xx', makePayload('ascii', payloadLen, 'run-xx'));
    const { measuredUnits } = assertRefusedReceipt(res, events, 1, 0, 'tight');
    t.diagnostic(`measured=${measuredUnits} predicted=${predictedUnits} drift=${measuredUnits - predictedUnits} promptChars=${res.promptLenLogged[0]}`);
  });

  it('claude quotes just under the budget starts', { timeout: 70_000 }, async (t) => {
    const { kernel, events, promptLog, kernelBin } = await setupCaseKernel(t, DEFAULT_PASS_WORKERS);
    const cal = await calibrate(kernel, events, promptLog, kernelBin, SUPERVISOR, 'quotes', 'cal-dd');
    const { payloadLen, predictedUnits } = cal.solvePayloadLen(BUDGET - 300, 'run-ww');
    const res = await dispatchAndWait(kernel, events, promptLog, SUPERVISOR, 'run-ww', makePayload('quotes', payloadLen, 'run-ww'));

    assert.equal(res.thread.status, 'DONE');
    assert.equal(Number(res.thread.attempt), 1);
    assert.equal(res.matchedCalls.length, 1);
    assert.equal(res.promptEntries.length, 1);
    const args = res.promptEntries[0].args!;
    const pIdx = args.indexOf('-p');
    assert.ok(pIdx >= 0 && pIdx + 1 < args.length, 'claude args must contain -p <prompt>');
    assert.equal(res.promptLenLogged[0], args[pIdx + 1].length, 'logged <prompt (N chars)> must match stub prompt arg');

    const measuredUnits = shimCommandLineUnits(
      kernelBin,
      String(res.matchedCalls[0].execPath),
      String(res.matchedCalls[0].script),
      args,
    );
    assert.ok(
      measuredUnits >= BUDGET - UNDER_BAND && measuredUnits <= BUDGET,
      `measured quotes pass length ${measuredUnits} outside [${BUDGET - UNDER_BAND}, ${BUDGET}]`,
    );
    assert.deepEqual(events.invalid, []);
    t.diagnostic(`measured=${measuredUnits} predicted=${predictedUnits} drift=${measuredUnits - predictedUnits} promptChars=${res.promptLenLogged[0]}`);
  });

  it('claude quotes just over the budget is refused once', { timeout: 70_000 }, async (t) => {
    const { kernel, events, promptLog, kernelBin } = await setupCaseKernel(t, DEFAULT_PASS_WORKERS);
    const cal = await calibrate(kernel, events, promptLog, kernelBin, SUPERVISOR, 'quotes', 'cal-ee');
    const { payloadLen, predictedUnits } = cal.solvePayloadLen(BUDGET + 80, 'run-vv');
    const res = await dispatchAndWait(kernel, events, promptLog, SUPERVISOR, 'run-vv', makePayload('quotes', payloadLen, 'run-vv'));
    const { measuredUnits } = assertRefusedReceipt(res, events, 1, 0, 'tight');
    t.diagnostic(`measured=${measuredUnits} predicted=${predictedUnits} drift=${measuredUnits - predictedUnits} promptChars=${res.promptLenLogged[0]}`);
  });

  it('claude chinese just over the budget is refused once', { timeout: 70_000 }, async (t) => {
    const { kernel, events, promptLog, kernelBin } = await setupCaseKernel(t, DEFAULT_PASS_WORKERS);
    const cal = await calibrate(kernel, events, promptLog, kernelBin, SUPERVISOR, 'chinese', 'cal-ff');
    const { payloadLen, predictedUnits } = cal.solvePayloadLen(BUDGET + 80, 'run-uu');
    const res = await dispatchAndWait(kernel, events, promptLog, SUPERVISOR, 'run-uu', makePayload('chinese', payloadLen, 'run-uu'));
    const { measuredUnits } = assertRefusedReceipt(res, events, 1, 0, 'tight');
    t.diagnostic(`measured=${measuredUnits} predicted=${predictedUnits} drift=${measuredUnits - predictedUnits} promptChars=${res.promptLenLogged[0]}`);
  });

  it('a rework that grows the prompt past the budget is refused on attempt 2', { timeout: 70_000 }, async (t) => {
    const reworkWorkers = [
      { match: '上次返工纠偏要求', lines: ['返工完成。'], lineDelayMs: 0, exit: 0 },
      // Attempt 1 ends normally but leaves out the file the task names. (A non-zero exit is a crash, which is never retried.)
      { match: '[probe:run-zz]', write: { 'other.txt': 'not the file asked for\n' }, lines: ['已完成分析并写入说明，本次先交付一部分内容。'], lineDelayMs: 0, exit: 0 },
      { lines: ['开始处理任务', '标定完成。'], lineDelayMs: 0, exit: 0 },
    ];
    const { kernel, events, promptLog, kernelBin } = await setupCaseKernel(t, reworkWorkers);
    const cal = await calibrate(kernel, events, promptLog, kernelBin, SUPERVISOR, 'ascii', 'cal-aa');
    // The prediction leaves out what naming a file adds to every attempt (the target list and the delivery hint, about 770).
    const { payloadLen, predictedUnits } = cal.solvePayloadLen(BUDGET - 1250, 'run-zz');
    // The rework reason, the last receipt and its checks each quote the missing path, so a long one makes attempt 2 grow.
    const wanted = ` packages/${'d'.repeat(220)}.md`;
    const full = makePayload('ascii', payloadLen, 'run-zz');
    const res = await dispatchAndWait(kernel, events, promptLog, SUPERVISOR, 'run-zz', full.slice(0, -wanted.length) + wanted);

    const { measuredUnits } = assertRefusedReceipt(res, events, 2, 1, 'tight');
    assert.equal(res.promptLenLogged.length, 2, `expected 2 prompt length logs across attempts, got ${JSON.stringify(res.promptLenLogged)}`);
    assert.ok(
      res.promptLenLogged[1] - res.promptLenLogged[0] >= 600,
      `attempt 2 prompt (${res.promptLenLogged[1]}) must grow by >= 600 over attempt 1 (${res.promptLenLogged[0]})`,
    );
    t.diagnostic(
      `attempt1_predicted=${predictedUnits} attempt2_measured=${measuredUnits} prompt1=${res.promptLenLogged[0]} prompt2=${res.promptLenLogged[1]} growth=${res.promptLenLogged[1] - res.promptLenLogged[0]}`,
    );
  });

  it('far over the limit is refused once', { timeout: 70_000 }, async (t) => {
    const { kernel, events, promptLog, kernelBin } = await setupCaseKernel(t, DEFAULT_PASS_WORKERS);
    const cal = await calibrate(kernel, events, promptLog, kernelBin, SUPERVISOR, 'ascii', 'cal-08');
    // Payload sized so the total prompt is ~64,000 chars.
    const res = await dispatchAndWait(kernel, events, promptLog, SUPERVISOR, 'run-08', makePayload('ascii', 31_000, 'run-08'));
    const { measuredUnits } = assertRefusedReceipt(res, events, 1, 0, 'far');
    t.diagnostic(`calUnits=${cal.calUnits} measured=${measuredUnits} promptChars=${res.promptLenLogged[0]}`);
  });
});
