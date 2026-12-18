import { isUtf8 } from 'node:buffer';
import { execFile } from 'node:child_process';
import { createHash } from 'node:crypto';
import { promisify } from 'node:util';
import type { DiffBlock, DiffCoverage } from '@agent-office/shared';
import { MAX_REVIEW_DIFF_BYTES } from './run-review.js';

const exec = promisify(execFile);
const CHUNK = 32 * 1024;
const LIMIT = 4 * 1024 * 1024;

// Integrity only. Complete chunks never substitute for a full review.
export function splitDiff(sha: string, data: Buffer): DiffBlock[] {
  const blocks: DiffBlock[] = [];
  // Latin-1 preserves byte offsets even for UTF-8 names and split code points.
  const starts = [...data.toString('latin1').matchAll(/^diff --git /gm)].map(m=>m.index);
  let first = 0;
  for (let i = 0; i < data.length; i += CHUNK) {
    const part = data.subarray(i, i + CHUNK);
    const index = blocks.length;
    const digest = createHash('sha256').update(JSON.stringify([sha,index])).update(part).digest('hex');
    while (first+1 < starts.length && starts[first+1] <= i) first++;
    const files: number[] = [];
    for (let j=first; j<starts.length && starts[j]<i+part.length; j++) files.push(j);
    blocks.push({ sha, index, bytes: part.length, digest, files });
  }
  return blocks;
}

export function matchesDiff(sha: string, data: Buffer, blocks: DiffBlock[]) {
  const expected = splitDiff(sha, data);
  return expected.length > 0 && expected.length === blocks.length && expected.every((b,i) =>
    blocks[i]?.sha === sha && blocks[i].index === i && blocks[i].bytes === b.bytes && blocks[i].digest === b.digest &&
    JSON.stringify(blocks[i].files) === JSON.stringify(b.files));
}

export function readableDiff(data: Buffer) {
  return data.length > 0 && data.length <= MAX_REVIEW_DIFF_BYTES && isUtf8(data) &&
    !/^(?:Binary files .* differ|Submodule |[+-]Subproject commit |[ +]version https:\/\/git-lfs.github.com\/spec\/v1)/m.test(data.toString());
}

export async function collectDiff(cwd: string, base: string, sha: string, constraints: string[], signal?: AbortSignal) {
  const coverage: DiffCoverage = {sha, files:[], inventoryComplete:false, readable:false, blocks:[], expected:0, constraints};
  const git = async (...args: string[]) => (await exec('git', args, {
    cwd, signal, encoding:'buffer', timeout:15000, maxBuffer:LIMIT, windowsHide:true,
  })).stdout;
  const args = ['diff','--src-prefix=a/','--dst-prefix=b/','--no-ext-diff','--no-textconv','--no-color','--submodule=short','--find-renames'];
  let text = '';
  try {
    const raw = await git(...args,'--numstat','-z',base,sha,'--');
    const tree = await git('ls-tree','-rlz',sha);
    const sizes = new Map<string, number | undefined>();
    for (const line of tree.toString().split('\0')) {
      const entry = /^\d+ blob \w+ +(\d+)\t([\s\S]+)$/.exec(line);
      if (entry) sizes.set(entry[2], Number(entry[1]));
      else if (line.includes(' commit ')) sizes.set(line.slice(line.indexOf('\t')+1),undefined);
    }
    const records = raw.toString().split('\0');
    let pos = 0;
    while (pos < records.length - 1) {
      const row = /^([\d-]+)\t([\d-]+)\t([\s\S]*)$/.exec(records[pos++]);
      if (!row || coverage.files.length >= 2000) throw new Error('Incomplete inventory');
      const from = row[3] ? undefined : records[pos++];
      const name = row[3] || records[pos++];
      if (!name) throw new Error('Incomplete filename');
      coverage.files.push({name, from, bytes:sizes.get(name), removed:!sizes.has(name), binary:row[1] === '-'});
    }
    coverage.inventoryComplete = coverage.files.length > 0 && isUtf8(raw);
    const data = await git(...args,base,sha,'--');
    coverage.bytes = data.length;
    coverage.expected = Math.ceil(data.length / CHUNK);
    coverage.readable = coverage.inventoryComplete && !coverage.files.some(f=>f.binary) && readableDiff(data);
    if (coverage.readable) text = data.toString();
    else if (process.env.AF_SHADOW_DIFF !== '0') {
      const blocks = splitDiff(sha, data);
      const lastFile = blocks.at(-1)?.files?.at(-1);
      if (lastFile === coverage.files.length-1 && matchesDiff(sha, data, blocks)) coverage.blocks = blocks;
    }
  } catch { /* Partial inventory remains useful, but cannot authorize review. */ }
  return {coverage, diff:{text, truncated:!coverage.readable}};
}
