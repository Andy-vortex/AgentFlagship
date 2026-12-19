import test from 'node:test';
import assert from 'node:assert/strict';
import { mkdtempSync, rmSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import type { IPty } from 'node-pty';
import { closeExitedConpty } from '../src/pty/conpty-close.js';

// A stand-in with the node-pty 1.1.0 internals closeExitedConpty uses. Every call is recorded in
// order; `terminate` returns a promise the test settles itself.
function fakePty(options: { terminate?: 'missing'; killThrows?: boolean } = {}) {
  const calls: string[] = [];
  let settle!: { resolve: (code: number) => void; reject: (err: Error) => void };
  const terminated = new Promise<number>((resolve, reject) => { settle = { resolve, reject }; });
  const record = (name: string) => function (this: unknown) { calls.push(name); };
  const agent = {
    _useConpty: true,
    _useConptyDll: false,
    _pty: 7,
    _ptyNative: { kill(pty: number, useDll: boolean) {
      calls.push(`nativeKill(${pty},${useDll})`);
      if (options.killThrows) throw new Error('ClosePseudoConsole failed');
    } },
    _inSocket: { destroy: record('destroyIn') },
    _outSocket: { destroy: record('destroyOut') },
    _conoutSocketWorker: {
      dispose: record('dispose'),
      _worker: options.terminate === 'missing' ? {} : {
        terminate() { calls.push('terminate'); return terminated.then((code) => { calls.push('terminated'); return code; }); },
      },
    },
  };
  const pty = { _close: record('_close'), _agent: agent } as unknown as IPty;
  return { pty, calls, settle };
}

// Lets every promise callback that is already due run.
const drain = () => new Promise<void>((resolve) => setImmediate(resolve));

const CLOSE_STEPS = ['_close', 'destroyIn', 'destroyOut', 'nativeKill(7,false)', 'dispose'];

test('closeExitedConpty: the output worker has ended before any other close step runs', async () => {
  const { pty, calls, settle } = fakePty();
  assert.equal(closeExitedConpty(pty), true);
  await drain();
  assert.deepEqual(calls, ['terminate'], 'nothing else may run while the worker is still ending');
  settle.resolve(1);
  await drain();
  assert.deepEqual(calls, ['terminate', 'terminated', ...CLOSE_STEPS]);
});

test('closeExitedConpty: the close steps still run when ending the worker fails', async () => {
  const { pty, calls, settle } = fakePty();
  assert.equal(closeExitedConpty(pty), true);
  await drain();
  assert.deepEqual(calls, ['terminate']);
  settle.reject(new Error('terminate failed'));
  await drain();
  assert.deepEqual(calls, ['terminate', ...CLOSE_STEPS]);
});

test('closeExitedConpty: without the worker terminate() it changes nothing and leaves kill() to the caller', async () => {
  const { pty, calls } = fakePty({ terminate: 'missing' });
  const warnings: unknown[][] = [];
  const originalWarn = console.warn;
  console.warn = (...args: unknown[]) => { warnings.push(args); };
  try {
    assert.equal(closeExitedConpty(pty), false);
    await drain();
  } finally {
    console.warn = originalWarn;
  }
  assert.deepEqual(calls, []);
  assert.equal(warnings.length, 1);
  assert.match(String(warnings[0][0]), /internals for closing an exited ConPTY session were not found; using kill\(\) instead/);
});

// Nothing awaits the close steps and the kernel exits on an unhandled rejection (fatal-exit.ts):
// a step that throws is logged, and the steps after it still run.
test('closeExitedConpty: a close step that throws is logged, the rest still run, nothing is left unhandled', async (t) => {
  const home = mkdtempSync(path.join(os.tmpdir(), 'conpty-close-log-'));
  const saved = { HOME: process.env.HOME, USERPROFILE: process.env.USERPROFILE };
  process.env.HOME = process.env.USERPROFILE = home;
  const unhandled: unknown[] = [];
  const onUnhandled = (reason: unknown) => { unhandled.push(reason); };
  process.on('unhandledRejection', onUnhandled);
  t.after(() => {
    process.off('unhandledRejection', onUnhandled);
    for (const [key, value] of Object.entries(saved)) { if (value === undefined) delete process.env[key]; else process.env[key] = value; }
    rmSync(home, { recursive: true, force: true });
  });
  const { pty, calls, settle } = fakePty({ killThrows: true });
  assert.equal(closeExitedConpty(pty), true);
  settle.resolve(1);
  await drain();
  await new Promise((resolve) => setTimeout(resolve, 20));
  assert.deepEqual(calls, ['terminate', 'terminated', ...CLOSE_STEPS]);
  assert.deepEqual(unhandled, []);
});
