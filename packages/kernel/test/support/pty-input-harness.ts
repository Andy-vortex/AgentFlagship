// Process-level harness for pty-input-errors.test.ts. It installs the kernel's real fatal-exit
// handlers, so an unhandled 'error' event or rejection ends this process with code 1, exactly as
// it would end the kernel. argv[2] picks the PtyManager mode ('child-process' or 'node-pty');
// argv[3] picks the scenario:
//   exiting  - a worker exits on its own while input keeps arriving, then input arrives after it
//              has exited (the real race behind a user typing into a member that just finished);
//   io-error - the I/O failures that race produces (EPIPE on the input pipe, an error on the
//              terminal's output socket) are raised on a live worker's streams directly, so the
//              outcome does not depend on timing.
// argv[4] is a scratch directory the worker scripts are written to (and run from).
// Prints "survived" and exits 0 when the process outlives the scenario.
import { EventEmitter } from 'node:events';
import { writeFileSync } from 'node:fs';
import path from 'node:path';
import { installFatalExitHandlers } from '../../src/fatal-exit.js';
import { PtyManager } from '../../src/pty/pty-manager.js';

installFatalExitHandlers({ timeoutMs: 2000 });

const mode = process.argv[2];
const scenario = process.argv[3];
if (mode !== 'child-process' && mode !== 'node-pty') throw new Error('unknown mode ' + mode);
const pool = new PtyManager({ usePty: mode === 'node-pty', killGraceMs: 200 });
const dir = process.argv[4];
if (!dir) throw new Error('missing scratch directory');

// The child-process fallback runs through cmd.exe on Windows, which would read '>' in an inline
// script as a redirection; the workers are therefore small script files run by relative name.
writeFileSync(path.join(dir, 'exits.cjs'), 'setTimeout(() => process.exit(0), 100);\n');
// Exits by itself rather than being stopped: on Windows the fallback's kill() reaches cmd.exe only.
writeFileSync(path.join(dir, 'lingers.cjs'), 'setTimeout(() => process.exit(0), 1000);\n');
const node = mode === 'child-process' && process.platform === 'win32' && /\s/.test(process.execPath)
  ? `"${process.execPath}"`
  : process.execPath;

function epipe(): Error {
  return Object.assign(new Error('write EPIPE'), { code: 'EPIPE', errno: -32, syscall: 'write' });
}

async function exiting(): Promise<void> {
  let exited = false;
  let resolveExit!: () => void;
  const exit = new Promise<void>(resolve => { resolveExit = resolve; });
  const handle = await pool.spawnProcess({
    command: node,
    args: ['exits.cjs'],
    cwd: dir,
    onData() {},
    onExit() { exited = true; resolveExit(); },
  });
  let writes = 0;
  // Keep writing until the exit is reported, covering the window between the program's real
  // exit and the moment the pool learns about it. A short pause between writes keeps the queue
  // node-pty holds before the terminal is ready from growing without bound.
  while (!exited) {
    pool.write(handle.id, 'input after exit\r');
    writes++;
    await new Promise(resolve => setTimeout(resolve, 1));
  }
  await exit;
  if (pool.write(handle.id, 'late input\r') !== false) throw new Error('write to an exited worker must return false');
  process.stdout.write(`writes ${writes}\n`);
}

async function ioError(): Promise<void> {
  let resolveExit!: () => void;
  const exit = new Promise<void>(resolve => { resolveExit = resolve; });
  const handle = await pool.spawnProcess({
    command: node,
    args: ['lingers.cjs'],
    cwd: dir,
    onData() {},
    onExit() { resolveExit(); },
  });
  const record = (pool as unknown as { processes: Map<string, {
    ptyProcess?: unknown; childProcess?: { stdin?: EventEmitter | null };
  }> }).processes.get(handle.id);
  if (!record) throw new Error('worker not registered');
  if (mode === 'child-process') {
    const stdin = record.childProcess?.stdin;
    if (!stdin) throw new Error('worker has no input pipe');
    stdin.emit('error', epipe());
  } else {
    const terminal = record.ptyProcess as EventEmitter & { _agent?: { _inSocket?: EventEmitter } };
    // Windows: the ConPTY input pipe is a socket of its own inside node-pty.
    terminal._agent?._inSocket?.emit('error', epipe());
    // Both platforms: the terminal's output socket (node-pty rethrows anything but EIO).
    terminal.emit('error', Object.assign(new Error('read ECONNRESET'), { code: 'ECONNRESET' }));
  }
  // Input after a failed input pipe is refused instead of throwing.
  const accepted = pool.write(handle.id, 'input after the error\r');
  if (mode === 'child-process' && accepted) throw new Error('input after a failed input pipe must be refused');
  await exit;
}

if (scenario === 'exiting') await exiting();
else if (scenario === 'io-error') await ioError();
else throw new Error('unknown scenario ' + scenario);
// Give any late 'error' event a chance to fire before declaring success.
await new Promise(resolve => setTimeout(resolve, 300));
process.stdout.write('survived\n');
process.exit(0);
