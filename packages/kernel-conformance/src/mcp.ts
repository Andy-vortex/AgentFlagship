import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import path from 'node:path';
import { kernelLogTail, type FlowKernel } from './flow.js';
import { kernelCommand, makeBin } from './kernel.js';

/** A JSON-RPC answer as far as the tests read it. */
export interface McpAnswer {
  id: number;
  result?: {
    capabilities?: { tools?: unknown };
    tools?: Array<{ name: string; inputSchema: { required?: string[] } }>;
    isError?: boolean;
    content?: Array<{ text?: string }>;
  };
}

/** A client of a `--mcp-stdio` process: requests by id, frames that are not JSON kept apart. */
export interface McpClient {
  request(method: string, params: unknown): Promise<McpAnswer>;
  call(name: string, args: unknown): Promise<{ isError: boolean; text: string }>;
  /** Ends stdin; resolves with the exit code, or undefined if the process is still running after `waitMs`. */
  close(waitMs: number): Promise<number | null | undefined>;
  kill(): Promise<void>;
  stray: string[];
}

/** Starts `--mcp-stdio` on a flow kernel's folders, so it shares that kernel's database, stubs and stub log. */
export function startMcp(kernel: FlowKernel): McpClient {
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
  const pending = new Map<number, (message: McpAnswer) => void>();
  const stray: string[] = [];
  child.stdout.on('data', chunk => {
    buffer += chunk;
    let newline: number;
    while ((newline = buffer.indexOf('\n')) >= 0) {
      const line = buffer.slice(0, newline).trim();
      buffer = buffer.slice(newline + 1);
      if (!line) continue;
      let message: McpAnswer;
      try { message = JSON.parse(line); } catch { stray.push(line); continue; }
      pending.get(message.id)?.(message);
    }
  });
  let nextId = 1;
  const request = (method: string, params: unknown) => new Promise<McpAnswer>((resolve, reject) => {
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
      if (running()) {
        child.kill();
        await exited;
      }
      // As for the kernel (releaseChildHandles in kernel.ts): what a killed server had just started
      // may still hold its pipes, and an open pipe keeps the test process from ever exiting.
      for (const pipe of [child.stdin, child.stdout, child.stderr]) pipe.destroy();
    },
  };
}
