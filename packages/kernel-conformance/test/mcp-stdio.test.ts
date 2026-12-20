import assert from 'node:assert/strict';
import { execFileSync, spawn, type ChildProcess } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { after, before, describe, it } from 'node:test';
import { contractDir } from '../src/contract.js';
import { kernelLogTail, policyFor, startFlowKernel, until, WORKER, type FlowKernel } from '../src/flow.js';
import { kernelCommand, makeBin } from '../src/kernel.js';

const toolsFile = path.join(contractDir, 'mcp-tools.json');

/** Newline-delimited JSON-RPC over the kernel's stdio, as the MCP stdio transport defines it. */
it('--mcp-stdio speaks MCP on stdio and lists the documented tools', { timeout: 90_000 }, async t => {
  const root = realpathSync(mkdtempSync(path.join(os.tmpdir(), 'af-conformance-mcp-')));
  // After hooks run in the order they were added, so this one ends the kernel itself before the
  // folder goes: on Windows a running kernel's folder cannot be removed.
  const started: { kernel?: ChildProcess } = {};
  t.after(async () => {
    const kernel = started.kernel;
    if (kernel && kernel.exitCode === null && kernel.signalCode === null) {
      const exited = new Promise(resolve => kernel.once('exit', resolve));
      kernel.kill();
      await exited;
    }
    rmSync(root, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 });
  });
  const home = path.join(root, 'home');
  const workspace = path.join(root, 'project');
  const bin = path.join(root, 'bin');
  for (const dir of [home, workspace]) mkdirSync(dir);
  const { argv, cwd } = kernelCommand();
  // Stub CLIs first on PATH: the scan in this mode must not find a real CLI either.
  const PATH = makeBin(bin).join(path.delimiter);
  const child = spawn(argv[0], [...argv.slice(1), '--mcp-stdio'], {
    cwd: cwd ?? root,
    env: { PATH, HOME: home, USERPROFILE: home, AGENT_OFFICE_WORKSPACE: workspace, SYSTEMROOT: process.env.SYSTEMROOT, TEMP: process.env.TEMP, TMP: process.env.TMP },
    stdio: ['pipe', 'pipe', 'pipe'], windowsHide: true,
  });
  started.kernel = child;
  let stderr = '';
  child.stderr.on('data', b => { stderr += b; });
  let buffer = '';
  const pending = new Map<number, (message: any) => void>();
  const stray: string[] = [];
  child.stdout.on('data', chunk => {
    buffer += chunk;
    let newline: number;
    while ((newline = buffer.indexOf('\n')) >= 0) {
      const line = buffer.slice(0, newline).trim();
      buffer = buffer.slice(newline + 1);
      if (!line) continue;
      let message: any;
      try { message = JSON.parse(line); } catch { stray.push(line); continue; }
      pending.get(message.id)?.(message);
    }
  });
  let nextId = 1;
  const request = (method: string, params: unknown) => new Promise<any>((resolve, reject) => {
    const id = nextId++;
    const timer = setTimeout(() => reject(new Error(method + ' timed out\n' + stderr)), 60_000);
    pending.set(id, message => { clearTimeout(timer); resolve(message); });
    child.stdin.write(JSON.stringify({ jsonrpc: '2.0', id, method, params }) + '\n');
  });

  const init = await request('initialize', { protocolVersion: '2025-06-18', capabilities: {}, clientInfo: { name: 'kernel-conformance', version: '1' } });
  assert.equal(init.jsonrpc, '2.0');
  assert.ok(init.result?.capabilities?.tools, 'the server offers tools');
  child.stdin.write(JSON.stringify({ jsonrpc: '2.0', method: 'notifications/initialized' }) + '\n');
  const listed = await request('tools/list', {});
  const tools = (listed.result.tools as Array<{ name: string; inputSchema: unknown }>)
    .map(tool => ({ name: tool.name, inputSchema: tool.inputSchema }))
    .sort((a, b) => a.name.localeCompare(b.name));
  if (process.env.AO_CONTRACT_WRITE === '1') {
    writeFileSync(toolsFile, JSON.stringify({ $comment: 'tools/list of --mcp-stdio (name and inputSchema). Refresh: AO_CONTRACT_WRITE=1 on this test.', tools }, null, 2) + '\n');
  }
  const expected = JSON.parse(readFileSync(toolsFile, 'utf8')).tools;
  assert.deepEqual(tools, expected);
  assert.deepEqual(stray, [], 'stdout carries only MCP frames');
  child.stdin.end();
});

/** A client of a `--mcp-stdio` process: requests by id, frames that are not JSON kept apart. */
interface McpClient {
  request(method: string, params: unknown): Promise<any>;
  call(name: string, args: unknown): Promise<{ isError: boolean; text: string }>;
  /** Ends stdin; resolves with the exit code, or undefined if the process is still running after `waitMs`. */
  close(waitMs: number): Promise<number | null | undefined>;
  kill(): Promise<void>;
  stray: string[];
}

/** Starts `--mcp-stdio` on a flow kernel's folders, so it shares that kernel's database, stubs and stub log. */
function startMcp(kernel: FlowKernel): McpClient {
  const { argv, cwd } = kernelCommand();
  const tmp = path.join(kernel.root, 'tmp');
  const keep = ['SYSTEMROOT', 'SystemRoot', 'WINDIR', 'PATHEXT', 'COMSPEC', 'LANG', 'LC_ALL'];
  const env: NodeJS.ProcessEnv = {
    ...Object.fromEntries(keep.filter(k => process.env[k] !== undefined).map(k => [k, process.env[k]])),
    PATH: makeBin(path.join(kernel.root, 'bin')).join(path.delimiter),
    HOME: kernel.home, USERPROFILE: kernel.home, AGENT_OFFICE_WORKSPACE: kernel.workspace,
    AF_STUB_LOG: kernel.stubLog, TMPDIR: tmp, TEMP: tmp, TMP: tmp,
  };
  const child = spawn(argv[0], [...argv.slice(1), '--mcp-stdio'], { cwd: cwd ?? kernel.root, env, stdio: ['pipe', 'pipe', 'pipe'], windowsHide: true });
  const exited = new Promise<number | null>(resolve => child.once('exit', code => resolve(code)));
  let stderr = '';
  child.stderr.on('data', b => { stderr = (stderr + b).slice(-20000); });
  let buffer = '';
  const pending = new Map<number, (message: any) => void>();
  const stray: string[] = [];
  child.stdout.on('data', chunk => {
    buffer += chunk;
    let newline: number;
    while ((newline = buffer.indexOf('\n')) >= 0) {
      const line = buffer.slice(0, newline).trim();
      buffer = buffer.slice(newline + 1);
      if (!line) continue;
      let message: any;
      try { message = JSON.parse(line); } catch { stray.push(line); continue; }
      pending.get(message.id)?.(message);
    }
  });
  let nextId = 1;
  const request = (method: string, params: unknown) => new Promise<any>((resolve, reject) => {
    const id = nextId++;
    const timer = setTimeout(() => reject(new Error(method + ' timed out\n' + stderr + kernelLogTail(kernel))), 60_000);
    pending.set(id, message => { clearTimeout(timer); resolve(message); });
    child.stdin.write(JSON.stringify({ jsonrpc: '2.0', id, method, params }) + '\n');
  });
  const running = () => child.exitCode === null && child.signalCode === null;
  return {
    request,
    stray,
    async call(name, args) {
      const answer = await request('tools/call', { name, arguments: args });
      assert.ok(answer.result, JSON.stringify(answer));
      return { isError: answer.result.isError === true, text: answer.result.content?.[0]?.text ?? '' };
    },
    async close(waitMs) {
      child.stdin.end();
      return Promise.race([exited, new Promise<undefined>(resolve => setTimeout(() => resolve(undefined), waitMs))]);
    },
    async kill() {
      if (!running()) return;
      child.kill();
      await exited;
    },
  };
}

// dispatch_worker (parity.md M4): the supervisor's MCP tool that hands one task to a named member.
// The run is the orchestrator's ordinary one, started in the MCP process beside the running kernel
// and sharing its database, so the kernel's HTTP routes show it.
describe('--mcp-stdio dispatch_worker', () => {
  // The case of the workspace-command gate (PR #9, "work dispatched through the MCP dispatch tool is
  // held by the same gate") is required of the kernel AO_KERNEL_CMD names only: the TypeScript kernel
  // of this line predates that gate and runs approved checks without asking.
  const rustOnly = process.env.AO_KERNEL_CMD ? false : 'new black-box case, required of the kernel named by AO_KERNEL_CMD only';
  // A member that really works is needed for the plain dispatch case; on Windows the TypeScript kernel of
  // this line cannot start the npm cmd-shim stubs (see cross-kernel-db in rust-kernel-progress.json).
  const memberRuns = !process.env.AO_KERNEL_CMD && process.platform === 'win32'
    ? 'the TypeScript kernel of this line cannot start an npm cmd-shim CLI on Windows' : false;
  const CHECK = 'node check.cjs';
  let kernel: FlowKernel;
  let mcp: McpClient;
  let held: string;
  let free: string;
  let marker: string;
  let quotaFile: string;
  const QUOTA = JSON.stringify({ codex: { modelId: 'o4-mini', usedTokens: 7, promptTokens: 7, completionTokens: 0, source: 'cli-config', updatedAt: 1 } });
  const cleanups: Array<() => unknown> = [];
  const t = { after: (fn: () => unknown) => { cleanups.push(fn); } };
  before(async () => {
    kernel = await startFlowKernel(t, {
      prepare({ root, workspace, home }) {
        marker = path.join(root, 'check-ran.txt');
        // Usage the kernel recorded earlier: the MCP process must leave the file as it is.
        quotaFile = path.join(home, '.agenthub', 'quota-usage.json');
        mkdirSync(path.dirname(quotaFile), { recursive: true });
        writeFileSync(quotaFile, QUOTA);
        writeFileSync(path.join(workspace, 'check.cjs'), `require('node:fs').appendFileSync(${JSON.stringify(marker)}, 'ran\\n');\n`);
        const file = path.join(workspace, 'package.json');
        const pkg = JSON.parse(readFileSync(file, 'utf8'));
        pkg.scripts.test = CHECK;
        writeFileSync(file, JSON.stringify(pkg, null, 2) + '\n');
        execFileSync('git', ['add', '-A'], { cwd: workspace, stdio: 'ignore' });
        execFileSync('git', ['commit', '-qm', 'check script'], { cwd: workspace, stdio: 'ignore' });
      },
      script: { workers: [{ match: '[执行单] task_1 ', write: { 'mcp.txt': 'mcp\n' } }] },
    });
    held = (await kernel.api<any>('GET /api/bootstrap')).body.activeSession.session.id;
    const created = await kernel.api<any>('POST /api/sessions', { body: { workspacePath: kernel.workspace, requirePlanApproval: false } });
    assert.equal(created.status, 201);
    free = created.body.session.session?.id ?? created.body.session.id;
    assert.equal((await kernel.api<any>('PUT /api/routing-policy', { body: policyFor(kernel.workspace, { checks: false }) })).status, 200);
    mcp = startMcp(kernel);
    t.after(() => mcp.kill());
    const init = await mcp.request('initialize', { protocolVersion: '2025-06-18', capabilities: {}, clientInfo: { name: 'kernel-conformance', version: '1' } });
    assert.ok(init.result?.capabilities?.tools, JSON.stringify(init));
  });
  after(async () => { for (const fn of cleanups.reverse()) await fn(); });

  const dispatch = (session: string, extra: Record<string, unknown> = {}) => mcp.call('dispatch_worker', {
    session_id: session, agent_id: WORKER, task_title: 'MCP 派发 mcp.txt', execution_spec: '在工作区根目录创建 mcp.txt，内容为一行文字。',
    target_files: ['mcp.txt'], ...extra,
  });
  const runIds = async () => new Set(((await kernel.api<any>('GET /api/sessions/{id}/recoveries', { params: { id: free },
    headers: { 'X-Delivery-View': '1' } })).body.deliveries as Array<{ runId: string }>).map(d => d.runId));
  /** The delivery receipt of the run that is new since `known`, once it has stopped for `reason`. */
  const settled = async (known: Set<string>, reason: string) => {
    let last: unknown;
    try {
      return await until(async () => {
        const list = (await kernel.api<any>('GET /api/sessions/{id}/recoveries', { params: { id: free },
          headers: { 'X-Delivery-View': '1' } })).body.deliveries as Array<Record<string, unknown>>;
        last = list.filter(d => !known.has(d.runId as string));
        return list.find(d => !known.has(d.runId as string) && d.reason === reason);
      }, 'the dispatched run stops: ' + reason, 120_000);
    } catch (error) {
      throw new Error((error as Error).message + '; receipts: ' + JSON.stringify(last) + kernelLogTail(kernel), { cause: error });
    }
  };
  const threads = async () => (await kernel.api<any>('GET /api/sessions/{id}', { params: { id: free } })).body.session.threads as
    Array<{ id: string; agentId: string; title: string; status: string }>;

  it('lists dispatch_worker with its contract schema', async () => {
    const listed = await mcp.request('tools/list', {});
    const tool = (listed.result.tools as Array<{ name: string; inputSchema: any }>).find(x => x.name === 'dispatch_worker');
    assert.ok(tool, 'dispatch_worker is offered');
    assert.deepEqual(tool.inputSchema.required, ['session_id', 'agent_id', 'task_title', 'execution_spec']);
  });

  it('wrong arguments answer the SDK validation error', async () => {
    const answer = await mcp.call('dispatch_worker', { session_id: free, agent_id: 5, target_files: 'x' });
    assert.equal(answer.isError, true);
    assert.match(answer.text, /^MCP error -32602: Input validation error: Invalid arguments for tool dispatch_worker: /);
    for (const issue of ['Expected string, received number at agent_id', 'Required at task_title', 'Required at execution_spec',
      'Expected array, received string at target_files']) assert.ok(answer.text.includes(issue), issue + ' in ' + answer.text);
  });

  it('without the project grant the call is refused and nothing is dispatched', async () => {
    const answer = await dispatch(free);
    assert.deepEqual(answer, { isError: true, text: 'MCP 工具未获本项目授权或目标不属于当前会话' });
    assert.deepEqual(await threads(), []);
  });

  it('a session that requires plan approval refuses it', async () => {
    const catalog = await kernel.api<any>('GET /api/sessions/{id}/plugins', { params: { id: free } });
    const item = catalog.body.items.find((i: { id: string }) => i.id === 'mcp:dispatch_worker');
    assert.ok(item, 'the catalog lists the tool');
    const granted = await kernel.api<any>('PATCH /api/sessions/{id}/plugins', { params: { id: free },
      body: { id: item.id, enabled: true, revision: item.revision, confirmed: true } });
    assert.equal(granted.status, 200);
    const answer = await dispatch(held);
    assert.deepEqual(answer, { isError: true, text: '当前会话要求先提出方案并由用户确认' });
  });

  it('dispatches a task of its own to the named member and answers its thread', { skip: memberRuns, timeout: 180_000 }, async () => {
    const known = await runIds();
    const answer = await dispatch(free);
    assert.equal(answer.isError, false, answer.text);
    const body = JSON.parse(answer.text);
    assert.equal(body.ok, true);
    assert.match(body.threadId, /^thr_/);
    assert.equal(typeof body.status, 'string');
    const thread = (await threads()).find(x => x.id === body.threadId);
    assert.ok(thread, 'the kernel shows the thread');
    assert.equal(thread.agentId, WORKER);
    assert.equal(thread.title, 'MCP 派发 mcp.txt');
    // No check is approved for the workspace, so the run keeps its candidate and does not merge.
    await settled(known, 'CHECK_PERMISSION');
    assert.ok(kernel.calls().some(c => c.event === 'worker' && c.match === '[执行单] task_1 '), 'the member ran the task');
    assert.equal(existsSync(path.join(kernel.workspace, 'mcp.txt')), false, 'nothing was merged');
    // The run of the MCP process is metered into the shared database (telemetry row, dispatch
    // transcript) but never into quota-usage.json, which only the kernel writes (the TypeScript
    // kernel's stdio mode has no quota tracker at all).
    const summary = (await kernel.api<any>('GET /api/telemetry/token-efficiency', { query: { sessionId: free } })).body;
    const row = (summary.recent as Array<{ agentId: string; phase: string; threadId: string }>).find(r => r.threadId === body.threadId);
    assert.deepEqual([row?.agentId, row?.phase], [WORKER, 'worker'], JSON.stringify(summary.recent));
    const logs = (await kernel.api<any>('GET /api/routing-policy/dispatch-logs', { query: { sessionId: free } })).body.logs as Array<{ id: string; threadId: string; workerAgentId: string }>;
    assert.ok(logs.some(l => l.threadId === body.threadId && l.workerAgentId === WORKER && !l.id.startsWith('legacy_')), JSON.stringify(logs));
    assert.equal(readFileSync(quotaFile, 'utf8'), QUOTA, 'the MCP process does not write quota-usage.json');
  });

  it('a dispatched run is held by the workspace-command gate', { skip: rustOnly, timeout: 180_000 }, async () => {
    assert.equal((await kernel.api<any>('PUT /api/routing-policy', { body: policyFor(kernel.workspace) })).status, 200);
    const known = await runIds();
    const answer = await dispatch(free);
    assert.equal(answer.isError, false, answer.text);
    await settled(known, 'CHECK_PERMISSION');
    assert.equal(existsSync(marker), false, 'the unapproved script did not run');
    const requests = (await kernel.api<any>('GET /api/workspace-commands', { query: { workspacePath: kernel.workspace } })).body.requests as
      Array<{ status: string; source: string; commands: unknown }>;
    assert.deepEqual(requests.map(r => [r.status, r.source, r.commands]), [['pending', 'package.json', [{ name: 'test', command: CHECK }]]]);
  });

  it('after the end of stdin the process ends once its runs are over', { skip: rustOnly, timeout: 60_000 }, async () => {
    assert.deepEqual(mcp.stray, [], 'stdout carries only MCP frames');
    assert.equal(await mcp.close(30_000), 0);
  });
});
