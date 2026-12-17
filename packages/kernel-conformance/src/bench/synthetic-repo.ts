import { createHash } from 'node:crypto';
import { mkdirSync, writeFileSync } from 'node:fs';
import path from 'node:path';

/**
 * A synthetic TypeScript project for timing the code index. Everything follows from the options:
 * the same seed and sizes give byte-identical files on every machine (no clock, no randomness
 * from the platform, "\n" line ends), so numbers from two kernels are taken on the same input.
 */
export interface SyntheticRepoOptions {
  seed: number;
  /** Number of .ts files. The TypeScript kernel indexes at most 1500 files per workspace. */
  files: number;
  /** Files per folder. */
  filesPerDir: number;
  /** Exported functions per file; each has a small body. */
  functionsPerFile: number;
  /** Relative imports per file (to other generated files). */
  importsPerFile: number;
}

export const DEFAULT_SYNTHETIC_REPO: SyntheticRepoOptions = {
  seed: 20261217,
  files: 1200,
  filesPerDir: 60,
  functionsPerFile: 12,
  importsPerFile: 4,
};

export interface SyntheticFile { relPath: string; text: string }

export interface SyntheticRepoSummary {
  options: SyntheticRepoOptions;
  files: number;
  totalBytes: number;
  totalLines: number;
  /** SHA-256 over every path and content in order; equal hashes mean equal input. */
  sha256: string;
}

/** mulberry32: a small, well-known 32-bit PRNG with a fixed sequence for a given seed. */
export function prng(seed: number): () => number {
  let a = seed >>> 0;
  return () => {
    a = (a + 0x6d2b79f5) >>> 0;
    let t = a;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

const WORDS = ['order', 'invoice', 'ledger', 'route', 'parcel', 'window', 'sensor', 'budget', 'member', 'report',
  'schedule', 'queue', 'buffer', 'record', 'policy', 'review', 'storage', 'channel', 'metric', 'profile'];

const pad = (n: number) => String(n).padStart(4, '0');
const dirOf = (i: number, o: SyntheticRepoOptions) => 'area' + String(Math.floor(i / o.filesPerDir)).padStart(2, '0');
const relPathOf = (i: number, o: SyntheticRepoOptions) => `src/${dirOf(i, o)}/mod${pad(i)}.ts`;

function importPath(from: number, to: number, o: SyntheticRepoOptions): string {
  const target = `mod${pad(to)}.js`;
  return dirOf(from, o) === dirOf(to, o) ? './' + target : `../${dirOf(to, o)}/${target}`;
}

function fileText(i: number, o: SyntheticRepoOptions, rand: () => number): string {
  const word = (k: number) => WORDS[(i * 7 + k * 3) % WORDS.length];
  const lines: string[] = [`// Generated benchmark input, file ${i}. Not real code.`];
  const imports = new Set<number>();
  while (i > 0 && imports.size < Math.min(o.importsPerFile, i)) imports.add(Math.floor(rand() * i));
  for (const j of [...imports].sort((a, b) => a - b)) {
    lines.push(`import { compute${pad(j)}_0, type Shape${pad(j)} } from '${importPath(i, j, o)}';`);
  }
  lines.push('');
  lines.push(`/** Shape of a ${word(0)} entry in area ${dirOf(i, o)}. */`);
  lines.push(`export interface Shape${pad(i)} {`, '  id: string;', '  amount: number;', `  ${word(1)}?: string;`, '  tags: string[];', '}', '');
  lines.push(`/** Keeps ${word(2)} entries and answers simple questions about them. */`);
  lines.push(`export class Store${pad(i)} {`, `  private readonly items = new Map<string, Shape${pad(i)}>();`, '');
  lines.push(`  add(item: Shape${pad(i)}): void {`, '    this.items.set(item.id, item);', '  }', '');
  lines.push('  total(): number {', '    let sum = 0;', '    for (const item of this.items.values()) sum += item.amount;', '    return sum;', '  }', '');
  lines.push('  tagged(tag: string): string[] {', '    return [...this.items.values()].filter(item => item.tags.includes(tag)).map(item => item.id);', '  }', '}', '');
  for (let f = 0; f < o.functionsPerFile; f++) {
    const a = 1 + Math.floor(rand() * 97);
    const b = 1 + Math.floor(rand() * 89);
    lines.push(`/** Step ${f} of the ${word(f)} pipeline. */`);
    lines.push(`export function compute${pad(i)}_${f}(input: number, label = '${word(f + 1)}'): number {`);
    lines.push(`  const scaled = (input * ${a}) % ${b + 101};`);
    lines.push(`  const text = label + ':' + scaled.toString(16);`);
    lines.push('  let acc = 0;');
    lines.push('  for (let k = 0; k < text.length; k++) acc = (acc * 31 + text.charCodeAt(k)) >>> 0;');
    if (f > 0) lines.push(`  return acc + compute${pad(i)}_${f - 1}(scaled);`);
    else if (imports.size) {
      const j = [...imports][0];
      lines.push(`  const other: Shape${pad(j)} = { id: label, amount: acc, tags: [] };`);
      lines.push(`  return other.amount + compute${pad(j)}_0(scaled % 7);`);
    } else lines.push('  return acc;');
    lines.push('}', '');
  }
  return lines.join('\n');
}

/** The files, in order, without touching the disk. */
export function syntheticFiles(options: SyntheticRepoOptions = DEFAULT_SYNTHETIC_REPO): SyntheticFile[] {
  if (!Number.isInteger(options.files) || options.files < 1) throw new Error('files must be a positive integer');
  if (!Number.isInteger(options.filesPerDir) || options.filesPerDir < 1) throw new Error('filesPerDir must be a positive integer');
  const rand = prng(options.seed);
  const out: SyntheticFile[] = [];
  for (let i = 0; i < options.files; i++) out.push({ relPath: relPathOf(i, options), text: fileText(i, options, rand) });
  return out;
}

export function summarizeFiles(files: readonly SyntheticFile[], options: SyntheticRepoOptions): SyntheticRepoSummary {
  const hash = createHash('sha256');
  let totalBytes = 0;
  let totalLines = 0;
  for (const file of files) {
    const bytes = Buffer.from(file.text, 'utf8');
    hash.update(file.relPath).update('\0').update(bytes).update('\0');
    totalBytes += bytes.length;
    totalLines += file.text.split('\n').length;
  }
  return { options, files: files.length, totalBytes, totalLines, sha256: hash.digest('hex') };
}

/** Writes the project under `root` (which must exist) and returns its summary. */
export function writeSyntheticRepo(root: string, options: SyntheticRepoOptions = DEFAULT_SYNTHETIC_REPO): SyntheticRepoSummary {
  const files = syntheticFiles(options);
  for (const file of files) {
    const target = path.join(root, ...file.relPath.split('/'));
    mkdirSync(path.dirname(target), { recursive: true });
    writeFileSync(target, file.text);
  }
  writeFileSync(path.join(root, 'package.json'), JSON.stringify({ name: 'synthetic-bench-repo', private: true, type: 'module' }, null, 2) + '\n');
  return summarizeFiles(files, options);
}
