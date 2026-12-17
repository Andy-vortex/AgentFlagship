import assert from 'node:assert/strict';
import { mkdtempSync, readdirSync, readFileSync, rmSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { describe, it } from 'node:test';
import { parseLinuxStatus, parsePsRss, parseTasklistCsv } from '../src/bench/process-info.js';
import { percentile, summarize } from '../src/bench/stats.js';
import { DEFAULT_SYNTHETIC_REPO, prng, summarizeFiles, syntheticFiles, writeSyntheticRepo } from '../src/bench/synthetic-repo.js';

// Only the pure parts of the benchmark; it measures time and memory and is not run by `pnpm test`.
describe('benchmark helpers', () => {
  it('percentile interpolates between closest ranks; the median of an even sample is the middle mean', () => {
    assert.equal(percentile([5], 95), 5);
    assert.equal(percentile([3, 1, 2], 50), 2);
    assert.equal(percentile([1, 2, 3, 4], 50), 2.5);
    assert.equal(percentile([10, 20, 30, 40, 50], 0), 10);
    assert.equal(percentile([10, 20, 30, 40, 50], 100), 50);
    assert.equal(percentile([10, 20, 30, 40, 50], 95), 48);
    assert.equal(percentile(Array.from({ length: 101 }, (_, i) => i), 95), 95);
    assert.throws(() => percentile([], 50));
    assert.throws(() => percentile([1], 101));
  });

  it('summarize reports count, extremes, median, p95, mean and sample stdev', () => {
    const s = summarize([2, 4, 4, 4, 5, 5, 7, 9]);
    assert.equal(s.count, 8);
    assert.equal(s.min, 2);
    assert.equal(s.max, 9);
    assert.equal(s.median, 4.5);
    assert.equal(s.mean, 5);
    assert.ok(Math.abs(s.stdev - Math.sqrt(32 / 7)) < 1e-12);
    assert.equal(summarize([3]).stdev, 0);
  });

  it('the PRNG has a fixed sequence for a seed', () => {
    const a = prng(42);
    const b = prng(42);
    const first = Array.from({ length: 5 }, () => a());
    assert.deepEqual(first, Array.from({ length: 5 }, () => b()));
    assert.ok(first.every(x => x >= 0 && x < 1));
    assert.notDeepEqual(first, Array.from({ length: 5 }, prng(43)));
  });

  it('the synthetic repository is identical for the same options and differs for another seed', () => {
    const small = { ...DEFAULT_SYNTHETIC_REPO, files: 40, filesPerDir: 7 };
    const one = summarizeFiles(syntheticFiles(small), small);
    const two = summarizeFiles(syntheticFiles(small), small);
    assert.deepEqual(one, two);
    assert.equal(one.files, 40);
    assert.notEqual(summarizeFiles(syntheticFiles({ ...small, seed: small.seed + 1 }), small).sha256, one.sha256);
    const files = syntheticFiles(small);
    assert.ok(files.every(f => !f.text.includes('\r')), 'LF only, the same bytes on every platform');
    assert.equal(new Set(files.map(f => f.relPath)).size, files.length);
    // Every relative import names a generated file.
    const paths = new Set(files.map(f => f.relPath));
    for (const file of files) {
      for (const [, spec] of file.text.matchAll(/from '(\.[^']+)'/g)) {
        const target = path.posix.normalize(path.posix.join(path.posix.dirname(file.relPath), spec.replace(/\.js$/, '.ts')));
        assert.ok(paths.has(target), file.relPath + ' imports ' + spec);
      }
    }
  });

  it('the default synthetic repository stays under the 1500-file index cap and is written as summarized', t => {
    assert.ok(DEFAULT_SYNTHETIC_REPO.files <= 1500);
    const dir = mkdtempSync(path.join(os.tmpdir(), 'af-bench-repo-'));
    t.after(() => rmSync(dir, { recursive: true, force: true }));
    const small = { ...DEFAULT_SYNTHETIC_REPO, files: 25, filesPerDir: 10 };
    const summary = writeSyntheticRepo(dir, small);
    const written = syntheticFiles(small).map(f => readFileSync(path.join(dir, ...f.relPath.split('/')), 'utf8'));
    assert.deepEqual(written, syntheticFiles(small).map(f => f.text));
    assert.equal(summary.files, 25);
    assert.deepEqual(readdirSync(path.join(dir, 'src')).sort(), ['area00', 'area01', 'area02']);
  });

  it('memory readers parse each platform\'s output', () => {
    assert.equal(parseLinuxStatus('Name:\tnode\nVmPeak:\t  999 kB\nVmRSS:\t   51200 kB\nThreads: 11\n'), 51200 * 1024);
    assert.equal(parsePsRss('  83456\n'), 83456 * 1024);
    assert.equal(parseTasklistCsv('"node.exe","4321","Console","1","123,456 K"\r\n'), 123456 * 1024);
    assert.equal(parseTasklistCsv('"node.exe","4321","Console","1","123.456 K"\r\n'), 123456 * 1024);
    assert.throws(() => parseLinuxStatus('Name: node\n'));
    assert.throws(() => parseTasklistCsv('INFO: No tasks are running which match the specified criteria.'));
  });
});
