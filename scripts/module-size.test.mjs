import { test } from 'node:test';
import assert from 'node:assert/strict';
import { existsSync, readFileSync, readdirSync } from 'node:fs';
import path from 'node:path';

const RUST_MODULE_LINE_LIMIT = 1500;

function collectRustSources(dir, out = []) {
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const fullPath = path.join(dir, entry.name);
    if (entry.isDirectory()) {
      collectRustSources(fullPath, out);
    } else if (entry.name.endsWith('.rs')) {
      out.push(fullPath);
    }
  }
  return out;
}

// The guard covers the three previously oversized entry points and their domains.
// TS kernel entries stay enforced until D1 removes packages/kernel, then skip with a note.
const domains = [
  ['kernel/src/supervisor', /^(orchestrator|orchestration-support|ops-.+)\.ts$/, 'orchestrator.ts', true],
  ['kernel/src/db', /^(repository|repository-records|queries-.+)\.ts$/, 'repository.ts', true],
  ['ui/src/components', /^(GroupChat|ChatFormatting|ChatMarkdown|ChatStreaming|PlanCards|ExecutionFeedbackCard)\.tsx$/, 'GroupChat.tsx', false],
];
for (const [dir, pattern, entry, optionalAfterTsRemoval] of domains) {
  test('module budget: ' + entry, (t) => {
    const base = new URL('../packages/' + dir + '/', import.meta.url);
    if (optionalAfterTsRemoval && !existsSync(base)) {
      t.diagnostic(`packages/${dir} 不存在（TS 内核已移除），跳过旧版 TS 模块大小检查`);
      return;
    }
    const modules = readdirSync(base).filter(name => pattern.test(name));
    assert.ok(modules.includes(entry) && modules.length > 1, 'expected an entry point and extracted modules');
    for (const name of modules) {
      const text = readFileSync(new URL(name, base), 'utf8');
      const lines = text.replace(/\n$/, '').split('\n').length;
      assert.ok(lines <= 1500, name + ': ' + lines + ' lines; split by responsibility before adding more');
    }
  });
}

test('module budget: crates/kernel/src/**/*.rs', () => {
  const rustRoot = path.resolve(import.meta.dirname, '../crates/kernel/src');
  const files = collectRustSources(rustRoot);
  assert.ok(files.length > 0, 'expected Rust kernel source files under crates/kernel/src');
  for (const file of files) {
    const text = readFileSync(file, 'utf8');
    const lines = text.replace(/\n$/, '').split('\n').length;
    const rel = path.relative(rustRoot, file).replaceAll('\\', '/');
    assert.ok(
      lines <= RUST_MODULE_LINE_LIMIT,
      `${rel}: ${lines} lines (limit ${RUST_MODULE_LINE_LIMIT}); split by responsibility before adding more`,
    );
  }
});
