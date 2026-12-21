import { describe, it } from 'node:test';
import assert from 'node:assert/strict';
import { readdirSync, readFileSync } from 'node:fs';
import {
  MAX_HIGHLIGHT_CHARS,
  MAX_HIGHLIGHT_LINES,
  planDiffView,
  shouldFallBack,
} from '../src/components/diff/diffHighlightPlan.ts';

describe('diffHighlightPlan', () => {
  it('U1: ordinary modification returns highlight with original hunk lines preserved', () => {
    const input = '@@ -1,2 +1,2 @@\n-const a = 1;\n+const a = 2;\n';
    const plan = planDiffView({ path: 'src/index.ts', status: 'modified', diff: input });
    assert.equal(plan.mode, 'highlight');
    assert.equal(plan.reason, null);
    assert.equal(
      plan.patch,
      '--- a/src/index.ts\n+++ b/src/index.ts\n@@ -1,2 +1,2 @@\n-const a = 1;\n+const a = 2;\n',
    );
  });

  it('U2: added file without headers synthesizes /dev/null as old path', () => {
    const input = '@@ -0,0 +1,1 @@\n+export const x = 42;\n';
    const plan = planDiffView({ path: 'src/new.ts', status: 'added', diff: input });
    assert.equal(plan.mode, 'highlight');
    assert.equal(plan.reason, null);
    assert.equal(
      plan.patch,
      '--- /dev/null\n+++ b/src/new.ts\n@@ -0,0 +1,1 @@\n+export const x = 42;\n',
    );
  });

  it('U3: deleted file without headers synthesizes /dev/null as new path', () => {
    const input = '@@ -1,1 +0,0 @@\n-export const old = true;\n';
    const plan = planDiffView({ path: 'src/old.ts', status: 'deleted', diff: input });
    assert.equal(plan.mode, 'highlight');
    assert.equal(plan.reason, null);
    assert.equal(
      plan.patch,
      '--- a/src/old.ts\n+++ /dev/null\n@@ -1,1 +0,0 @@\n-export const old = true;\n',
    );
  });

  it('U4: patch already having --- a/ and +++ b/ headers is returned verbatim', () => {
    const input =
      'diff --git a/src/app.ts b/src/app.ts\n' +
      '--- a/src/app.ts\n' +
      '+++ b/src/app.ts\n' +
      '@@ -1,1 +1,1 @@\n' +
      '-old();\n' +
      '+next();\n';
    const plan = planDiffView({ path: 'src/app.ts', status: 'modified', diff: input });
    assert.equal(plan.mode, 'highlight');
    assert.equal(plan.reason, null);
    assert.equal(plan.patch, input);
  });

  it('U5: empty and whitespace-only diffs fall back to plain with reason empty', () => {
    const emptyPlan = planDiffView({ path: 'src/a.ts', status: 'modified', diff: '' });
    assert.deepEqual(emptyPlan, { mode: 'plain', reason: 'empty', patch: '' });

    const blankPlan = planDiffView({ path: 'src/a.ts', status: 'modified', diff: '   \r\n\t \n' });
    assert.deepEqual(blankPlan, { mode: 'plain', reason: 'empty', patch: '' });
  });

  it('U6: binary patch markers fall back to plain with reason binary', () => {
    const bin1 = planDiffView({
      path: 'assets/logo.png',
      status: 'modified',
      diff: 'Binary files a/x and b/x differ',
    });
    assert.deepEqual(bin1, { mode: 'plain', reason: 'binary', patch: '' });

    const bin2 = planDiffView({
      path: 'assets/logo.png',
      status: 'added',
      diff: 'diff --git a/assets/logo.png b/assets/logo.png\nGIT binary patch\nliteral 0\n',
    });
    assert.deepEqual(bin2, { mode: 'plain', reason: 'binary', patch: '' });
  });

  it('U7: character threshold allows exactly MAX_HIGHLIGHT_CHARS and rejects +1', () => {
    assert.equal(MAX_HIGHLIGHT_CHARS, 200_000);
    const header = '--- a/a.ts\n+++ b/a.ts\n@@ -1,1 +1,1 @@\n+';
    const exactDiff = header + 'x'.repeat(200_000 - header.length);
    assert.equal(exactDiff.length, 200_000);
    const exactPlan = planDiffView({ path: 'a.ts', status: 'modified', diff: exactDiff });
    assert.equal(exactPlan.mode, 'highlight');
    assert.equal(exactPlan.reason, null);

    const overDiff = exactDiff + 'x';
    assert.equal(overDiff.length, 200_001);
    const overPlan = planDiffView({ path: 'a.ts', status: 'modified', diff: overDiff });
    assert.deepEqual(overPlan, { mode: 'plain', reason: 'too-large', patch: '' });
  });

  it('U8: line threshold allows exactly MAX_HIGHLIGHT_LINES and rejects +1', () => {
    assert.equal(MAX_HIGHLIGHT_LINES, 5_000);
    const exactLines = Array.from({ length: 5_000 }, (_, i) => (i === 0 ? '@@ -1,1 +1,1 @@' : '+a')).join('\n');
    const exactPlan = planDiffView({ path: 'lines.ts', status: 'modified', diff: exactLines });
    assert.equal(exactPlan.mode, 'highlight');
    assert.equal(exactPlan.reason, null);

    const overLines = exactLines + '\n+a';
    const overPlan = planDiffView({ path: 'lines.ts', status: 'modified', diff: overLines });
    assert.deepEqual(overPlan, { mode: 'plain', reason: 'too-large', patch: '' });
  });

  it('U9: shouldFallBack only allows highlight when highlighter is ready and plan mode is highlight', () => {
    const highlightPlan = { mode: 'highlight' as const, reason: null, patch: '--- a/x\n+++ b/x\n@@ -1 +1 @@\n+1' };
    const plainPlan = { mode: 'plain' as const, reason: 'too-large' as const, patch: '' };

    assert.equal(shouldFallBack('failed', highlightPlan), true);
    assert.equal(shouldFallBack('failed', plainPlan), true);
    assert.equal(shouldFallBack('loading', highlightPlan), true);
    assert.equal(shouldFallBack('loading', plainPlan), true);
    assert.equal(shouldFallBack('ready', plainPlan), true);
    assert.equal(shouldFallBack('ready', highlightPlan), false);
  });

  it('U10: preserves CRLF patches, Chinese paths, and paths with spaces without losing characters', () => {
    const crlfInput = '@@ -1,1 +1,1 @@\r\n-const a = 1;\r\n+const a = 2;\r\n';
    const crlfPlan = planDiffView({ path: 'src/crlf.ts', status: 'modified', diff: crlfInput });
    assert.equal(crlfPlan.mode, 'highlight');
    assert.equal(
      crlfPlan.patch,
      '--- a/src/crlf.ts\r\n+++ b/src/crlf.ts\r\n@@ -1,1 +1,1 @@\r\n-const a = 1;\r\n+const a = 2;\r\n',
    );

    const zhInput = '@@ -0,0 +1,1 @@\n+export const 标题 = "中文";\n';
    const zhPlan = planDiffView({ path: '文档/示例文件.ts', status: 'added', diff: zhInput });
    assert.equal(zhPlan.mode, 'highlight');
    assert.equal(
      zhPlan.patch,
      '--- /dev/null\n+++ b/文档/示例文件.ts\n@@ -0,0 +1,1 @@\n+export const 标题 = "中文";\n',
    );

    const spaceInput = '@@ -1,1 +1,1 @@\n-let v = 1;\n+let v = 2;\n';
    const spacePlan = planDiffView({ path: 'my folder/sub dir/file name.ts', status: 'modified', diff: spaceInput });
    assert.equal(spacePlan.mode, 'highlight');
    assert.equal(
      spacePlan.patch,
      '--- a/my folder/sub dir/file name.ts\n+++ b/my folder/sub dir/file name.ts\n@@ -1,1 +1,1 @@\n-let v = 1;\n+let v = 2;\n',
    );
  });

  it('source guard: diff components and InspectorPane never use raw HTML injection APIs', () => {
    const diffDir = new URL('../src/components/diff/', import.meta.url);
    const diffFiles = readdirSync(diffDir)
      .filter((name) => name.endsWith('.ts') || name.endsWith('.tsx'))
      .sort()
      .map((name) => ({
        label: `packages/ui/src/components/diff/${name}`,
        url: new URL(name, diffDir),
      }));
    assert.ok(diffFiles.length > 0, 'expected diff component source files');

    const targets = [
      ...diffFiles,
      {
        label: 'packages/ui/src/components/InspectorPane.tsx',
        url: new URL('../src/components/InspectorPane.tsx', import.meta.url),
      },
    ];
    const forbidden = [
      'dangerouslySetInnerHTML',
      'innerHTML',
      'outerHTML',
      'insertAdjacentHTML',
      'document.write',
    ];
    const hits: string[] = [];
    for (const target of targets) {
      const content = readFileSync(target.url, 'utf8');
      for (const api of forbidden) {
        if (content.includes(api)) {
          hits.push(`${target.label}: contains ${api}`);
        }
      }
    }
    assert.deepEqual(hits, [], 'diff viewer source must not inject raw HTML');
  });
});
