// Runs the kernel test files with tsx. Extra arguments replace the default file pattern.
// On Windows, processes and Git start far more slowly, so one test file runs at a time there:
// the timed tests (AF15 scheduler, recovery and delivery drills) then never share the machine
// with another test file. Assertions and time limits are the same on every platform.
import { spawnSync } from 'node:child_process';
import { createRequire } from 'node:module';

const cli = createRequire(import.meta.url).resolve('tsx/cli');
const files = process.argv.slice(2);
const args = [cli, '--test'];
if (process.platform === 'win32') args.push('--test-concurrency=1');
args.push(...(files.length ? files : ['test/*.test.ts']));
const result = spawnSync(process.execPath, args, { stdio: 'inherit' });
if (result.error) throw result.error;
process.exitCode = result.status ?? 1;
