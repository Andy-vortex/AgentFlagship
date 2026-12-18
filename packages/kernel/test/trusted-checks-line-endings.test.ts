import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdtempSync, readFileSync, rmSync, utimesSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { checkoutLineEndings, runTrustedChecks } from '../src/supervisor/run-review.js';

function repo(t: test.TestContext): { dir: string; git: (...args: string[]) => string } {
  const dir = mkdtempSync(join(tmpdir(), 'check-eol-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const git = (...args: string[]) => execFileSync('git', args, { cwd: dir, encoding: 'utf8' });
  git('init', '-q');
  return { dir, git };
}

test('the checks take only known line-ending values from the checkout', async (t) => {
  const { dir, git } = repo(t);
  git('config', 'core.autocrlf', 'true');
  git('config', 'core.eol', 'bogus');
  assert.deepEqual(await checkoutLineEndings(dir, 10_000), ['-c', 'core.autocrlf=true']);
  git('config', 'core.autocrlf', 'Input');
  git('config', 'core.eol', 'crlf');
  assert.deepEqual(await checkoutLineEndings(dir, 10_000), ['-c', 'core.autocrlf=input', '-c', 'core.eol=crlf']);
  git('config', 'core.autocrlf', '!calc');
  git('config', 'core.eol', 'lf;x');
  assert.deepEqual(await checkoutLineEndings(dir, 10_000), []);
});

// Git for Windows keeps core.autocrlf=true in its system configuration, which the checks' own git
// does not read. A candidate checked out with CRLF files must still count as clean.
test('a CRLF checkout made with system settings is judged clean by the checks', async (t) => {
  const { dir, git } = repo(t);
  const system = join(dir, '..', `${dir.split(/[\\/]/).pop()}-system.gitconfig`);
  writeFileSync(system, '[core]\n\tautocrlf = true\n');
  t.after(() => rmSync(system, { force: true }));
  // No global configuration either, so a user's own core.autocrlf cannot override the system one.
  const global = system.replace(/-system\.gitconfig$/, '-global.gitconfig');
  writeFileSync(global, '');
  t.after(() => rmSync(global, { force: true }));
  for (const [key, value] of [['GIT_CONFIG_SYSTEM', system], ['GIT_CONFIG_GLOBAL', global]] as const) {
    const previous = process.env[key];
    process.env[key] = value;
    t.after(() => { if (previous === undefined) delete process.env[key]; else process.env[key] = previous; });
  }
  const id = ['-c', 'user.name=Test', '-c', 'user.email=test@example.invalid'];
  writeFileSync(join(dir, 'package.json'), '{\n  "scripts": {\n    "test": "node -e 0"\n  }\n}\n');
  writeFileSync(join(dir, 'notes.txt'), 'one\ntwo\n');
  git('add', '.');
  git(...id, 'commit', '-q', '-m', 'base');
  const sha = git('rev-parse', 'HEAD').trim();
  rmSync(join(dir, 'notes.txt'));
  git('checkout', '--', 'notes.txt');
  assert.equal(readFileSync(join(dir, 'notes.txt'), 'utf8'), 'one\r\ntwo\r\n');
  // A changed timestamp makes git compare contents instead of trusting the index.
  utimesSync(join(dir, 'notes.txt'), new Date(Date.now() + 5_000), new Date(Date.now() + 5_000));
  // The user has confirmed the check's command; the confirmation itself is covered in
  // workspace-command-consent.test.ts.
  const [check] = await runTrustedChecks({ cwd: dir, candidateSha: sha, trustedBaseSha: sha, checks: ['test'], approvedChecks: ['test'],
    commandsApproved: () => true });
  assert.equal(check?.exitCode, 0, check?.output);
});
