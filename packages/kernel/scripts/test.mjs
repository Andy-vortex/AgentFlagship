// Runs the kernel test files with tsx. Extra arguments replace the default file pattern.
// On Windows, processes and Git start far more slowly, so fewer test files run at once there:
// the timed scheduler tests (AF15) then do not have to share the machine with as many others.
// Assertions and time limits are the same on every platform.
import { spawnSync } from 'node:child_process';
import { createRequire } from 'node:module';

const cli = createRequire(import.meta.url).resolve('tsx/cli');
const files = process.argv.slice(2);
const args = [cli, '--test'];
if (process.platform === 'win32') args.push('--test-concurrency=2');
args.push(...(files.length ? files : ['test/*.test.ts']));
const result = spawnSync(process.execPath, args, { stdio: 'inherit' });
if (result.error) throw result.error;
process.exitCode = result.status ?? 1;
