// Process-level harness for the fatal-exit module: argv[2] selects how the close step behaves.
import { installFatalExitHandlers } from '../../src/fatal-exit.js';

const mode = process.argv[2];
// In 'second' mode the deadline is far away, so only the second-error path can end the process in time.
const fatal = installFatalExitHandlers({ timeoutMs: mode === 'second' ? 60_000 : 800 });
fatal.setCloser(async () => {
  process.stdout.write('closing\n');
  if (mode === 'clean') return;
  if (mode === 'second') setImmediate(() => { throw new Error('second fatal during close'); });
  await new Promise(() => {});
});
// Keep the process alive like a server would.
setInterval(() => {}, 1000);
setTimeout(() => { throw new Error('first fatal'); }, 50);
