// O3 Windows long worker prompt probe (current behavior, not desired).
// Pins the current Windows CreateProcessW 32,767 UTF-16 command-line failure boundary for both
// `claude` (`-p <prompt> ...`) and `codex` (`exec ... <prompt>`) worker forms across ASCII,
// Chinese, and quote/backslash-heavy prompts, plus the current failure manifestation (6 wasted
// retries, `[执行异常] ... os error 206`, FAILED receipt, WORK_INCOMPLETE delivery).
// All assertions below pin CURRENT behavior, not desired behavior.
import assert from 'node:assert/strict';
import { after, before, describe, it } from 'node:test';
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

interface ProbeCase {
  agent: AgentKind;
  kind: TextKind;
  payloadChars: number;
  expectPass: boolean;
}

interface ProbeOutcome {
  passed: boolean;
  threadStatus: string;
  attempt: number;
  promptLenLogged: number | null;
  stubPromptChars: number | null;
  stubInvocations: number;
  errorLines: string[];
  receiptStatus: string | null;
  receiptSummary: string | null;
  deliveryReason: string | null;
  deliveryIntegration: string | null;
}

const skipSuite = process.platform !== 'win32'
  ? 'Windows-only CreateProcessW 32,767 UTF-16 command-line length probe'
  : false;

function makePayload(kind: TextKind, len: number, tag: string): string {
  const header = `[probe:${tag}] `;
  const need = Math.max(1, len - header.length);
  let body: string;
  if (kind === 'ascii') {
    body = 'a'.repeat(need);
  } else if (kind === 'chinese') {
    body = '测'.repeat(need);
  } else {
    body = '\\"'.repeat(Math.ceil(need / 2)).slice(0, need);
  }
  return header + body;
}

describe('windows long worker prompt probe (current behavior, not desired)', { skip: skipSuite }, () => {
  let kernel: FlowKernel;
  let events: EventSocket<any>;
  const cleanups: Array<() => unknown> = [];

  before(async () => {
    kernel = await startFlowKernel({ after: (fn: () => unknown) => { cleanups.push(fn); } }, {
      script: {
        workers: [{
          lines: ['开始处理任务', '已完成分析并核对边界，本次无需修改文件。', '任务完成，结果已完整输出。'],
          lineDelayMs: 0,
          exit: 0,
        }],
      },
    });
    events = await kernel.ws<any>();
    const put = await kernel.api<any>('PUT /api/routing-policy', {
      body: policyFor(kernel.workspace, { checks: false, review: false, workerConcurrency: 6 }),
    });
    assert.equal(put.status, 200);
  });

  after(async () => {
    for (const fn of cleanups.reverse()) await fn();
  });

  async function runCase(c: ProbeCase, tag: string): Promise<ProbeOutcome> {
    const payload = makePayload(c.kind, c.payloadChars, tag);
    const created = await kernel.api<any>('POST /api/sessions', {
      body: { title: `probe-${tag}`, workspacePath: kernel.workspace },
    });
    assert.equal(created.status, 201);
    const sessionId: string = created.body.session.session.id;

    // `@member` direct dispatch has no 16,000-char plan_json cap on executionSpec and exercises
    // the exact worker prompt -> cli_args -> PtySpec -> containment shim -> CreateProcessW path.
    const sent = await kernel.api<any>('POST /api/sessions/{id}/messages', {
      params: { id: sessionId },
      body: { content: payload, targetAgentId: c.agent, disablePrerequisites: true, thinkingMode: 'medium' },
    });
    assert.equal(sent.status, 201, JSON.stringify(sent.body));

    const terminal = await until(async () => {
      const detail = await kernel.api<any>('GET /api/sessions/{id}', { params: { id: sessionId } });
      const thread = detail.body.session.threads?.[0];
      if (!thread) return undefined;
      if (thread.status === 'DONE' || thread.status === 'FAILED') return thread;
      return undefined;
    }, `thread terminal state for ${tag}`, 60_000);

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
    }, `delivery receipt for ${tag}`, 60_000);

    const matchedCalls = kernel.calls().filter(
      call => call.event === 'worker' && call.name === c.agent && typeof call.cwd === 'string' && String(call.cwd).includes(String(terminal.id)),
    );
    const ptyEvents = events.events
      .filter((e: any) => e.type === 'PTY_DATA' && e.threadId === terminal.id)
      .map((e: any) => String(e.data ?? ''))
      .join('');
    const strippedLog = stripVTControlCharacters(ptyEvents || String(terminal.logSnapshot ?? ''));
    const promptMatch = strippedLog.match(/<prompt \((\d+) chars\)>/);
    const promptLenLogged = promptMatch ? Number(promptMatch[1]) : null;
    const errorLines = strippedLog.split(/\r?\n/).map(l => l.trim()).filter(l => l.includes('[执行异常]'));

    return {
      passed: terminal.status === 'DONE' && matchedCalls.length > 0,
      threadStatus: String(terminal.status),
      attempt: Number(terminal.attempt ?? 0),
      promptLenLogged,
      stubPromptChars: matchedCalls.length > 0 ? Number(matchedCalls[0].promptChars ?? 0) : null,
      stubInvocations: matchedCalls.length,
      errorLines,
      receiptStatus: terminal.receipt?.status ? String(terminal.receipt.status) : null,
      receiptSummary: terminal.receipt?.summary ? String(terminal.receipt.summary) : null,
      deliveryReason: delivery.reason ? String(delivery.reason) : null,
      deliveryIntegration: delivery.integration ? String(delivery.integration) : null,
    };
  }

  it('pins pass/fail boundaries across claude/codex and ascii/chinese/quotes (current behavior, not desired)', { timeout: 90_000 }, async () => {
    // Pass cases sit safely below the measured boundary (~32.2K for ascii/chinese, ~17.4K for quotes);
    // fail cases sit safely above it (~34K for ascii/chinese, ~21K for quotes).
    const passCases: ProbeCase[] = [
      { agent: SUPERVISOR, kind: 'ascii', payloadChars: 11_000, expectPass: true },
      { agent: SUPERVISOR, kind: 'chinese', payloadChars: 11_000, expectPass: true },
      { agent: SUPERVISOR, kind: 'quotes', payloadChars: 5_000, expectPass: true },
      { agent: WORKER, kind: 'ascii', payloadChars: 11_000, expectPass: true },
      { agent: WORKER, kind: 'chinese', payloadChars: 11_000, expectPass: true },
      { agent: WORKER, kind: 'quotes', payloadChars: 5_000, expectPass: true },
    ];
    const failCases: ProbeCase[] = [
      { agent: SUPERVISOR, kind: 'ascii', payloadChars: 15_000, expectPass: false },
      { agent: SUPERVISOR, kind: 'chinese', payloadChars: 15_000, expectPass: false },
      { agent: SUPERVISOR, kind: 'quotes', payloadChars: 8_500, expectPass: false },
      { agent: WORKER, kind: 'ascii', payloadChars: 15_000, expectPass: false },
      { agent: WORKER, kind: 'chinese', payloadChars: 15_000, expectPass: false },
      { agent: WORKER, kind: 'quotes', payloadChars: 8_500, expectPass: false },
    ];

    const passResults = await Promise.all(
      passCases.map(c => runCase(c, `pass-${c.agent}-${c.kind}`).then(r => ({ c, r }))),
    );
    for (const { c, r } of passResults) {
      assert.equal(r.passed, c.expectPass, `${c.agent}/${c.kind} below boundary should pass (prompt=${r.promptLenLogged})`);
      assert.equal(r.threadStatus, 'DONE');
      assert.equal(r.attempt, 1);
      assert.equal(r.stubInvocations, 1);
      assert.ok((r.stubPromptChars ?? 0) >= 12_000, `${c.agent}/${c.kind} stub must receive full prompt, got ${r.stubPromptChars}`);
    }

    const failResults = await Promise.all(
      failCases.map(c => runCase(c, `fail-${c.agent}-${c.kind}`).then(r => ({ c, r }))),
    );
    for (const { c, r } of failResults) {
      assert.equal(r.passed, c.expectPass, `${c.agent}/${c.kind} above boundary should fail (prompt=${r.promptLenLogged})`);
      assert.equal(r.threadStatus, 'FAILED');
      assert.equal(r.attempt, 6, `${c.agent}/${c.kind} currently wastes all 6 retries on the same over-length prompt`);
      assert.equal(r.stubInvocations, 0, `${c.agent}/${c.kind} stub must not launch when CreateProcessW fails`);
      assert.equal(r.errorLines.length, 6, `${c.agent}/${c.kind} must log [执行异常] on every failed attempt`);
      assert.match(r.errorLines[0] ?? '', /^\[执行异常\] 无法启动进程: CreateProcessW /);
      assert.match(r.errorLines[0] ?? '', /os error 206\)$/);
      assert.equal(r.receiptStatus, 'FAILED');
      assert.equal(
        r.receiptSummary,
        '执行失败（已尝试 6/6 次）：子任务进程非正常退出 (exitCode=1)，需核验输出并重试',
      );
      assert.equal(r.deliveryReason, 'WORK_INCOMPLETE');
      assert.equal(r.deliveryIntegration, 'none');
    }

    assert.deepEqual(events.invalid, []);
  });
});
