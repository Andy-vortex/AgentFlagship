// Runs the kernel test files with tsx. Arguments, if given, replace the default file list.
// On Windows, processes and Git start far more slowly, and the timed AF15 scheduler tests in
// managed-run.test.ts ran out of time while other test files shared the machine. There, the
// other files run together first and managed-run.test.ts then runs with no other test file
// beside it. Assertions and time limits are the same on every platform.
import { spawnSync } from 'node:child_process';
import { readdirSync } from 'node:fs';
import { createRequire } from 'node:module';

const cli = createRequire(import.meta.url).resolve('tsx/cli');
const run = (files) => {
  const result = spawnSync(process.execPath, [cli, '--test', ...files], { stdio: 'inherit' });
  if (result.error) throw result.error;
  return result.status ?? 1;
};

const given = process.argv.slice(2);
let status;
if (given.length || process.platform !== 'win32') {
  status = run(given.length ? given : ['test/*.test.ts']);
} else {
  const timed = 'test/managed-run.test.ts';
  const others = readdirSync('test').filter((name) => name.endsWith('.test.ts')).map((name) => 'test/' + name)
    .filter((file) => file !== timed).sort();
  const first = run(others);
  status = run([timed]) || first;
}
process.exitCode = status;
