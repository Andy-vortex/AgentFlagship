// Loaded with --import before the kernel entry in fatal-exit.test.ts.
// Keeps the real entry off real CLIs and lets the test raise a process-level error on request.
import { CliScanner } from '../../src/scanner/cli-scanner.js';

CliScanner.prototype.scanCliTools = async () => [];

let token = '';
const send = process.send?.bind(process);
if (send) {
  process.send = ((message: unknown, ...rest: unknown[]) => {
    const m = message as { type?: string; token?: string };
    if (m?.type === 'kernel-ready' && typeof m.token === 'string') token = m.token;
    return (send as (...args: unknown[]) => boolean)(message, ...rest);
  }) as typeof process.send;
}

process.on('message', (message: { type?: string; kind?: string }) => {
  if (message?.type !== 'test-fatal') return;
  const error = new Error('test fatal Bearer ' + token + ' raw ' + token);
  if (message.kind === 'reject') void Promise.reject(error);
  else setImmediate(() => { throw error; });
});
