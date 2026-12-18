import assert from 'node:assert/strict';
import { spawn, type ChildProcess } from 'node:child_process';
import { mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { it } from 'node:test';
import { contractDir } from '../src/contract.js';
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
