import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { parseArgs } from 'node:util';
import { repoRoot } from '../contract.js';
import { kernelCommand, startKernel, type Kernel } from '../kernel.js';
import { anonymizeMachineInfo, gitCommit, machineInfo, residentBytes, residentMethod } from './process-info.js';
import { rounded, summarize, type Summary } from './stats.js';
import { DEFAULT_SYNTHETIC_REPO, writeSyntheticRepo, type SyntheticRepoSummary } from './synthetic-repo.js';

/**
 * Kernel benchmark. Starts any kernel the conformance suite can start (AO_KERNEL_CMD, see
 * docs/kernel-contract/README.md) and measures it only from outside: process start to ready file,
 * resident memory, code index build time through POST /api/repo/index, and request latency.
 *
 *   pnpm --filter @agent-office/kernel-conformance bench --out <path-without-extension>
 *   pnpm --filter @agent-office/kernel-conformance bench --render <file.json>   (rewrite the .md from a JSON result)
 *
 * Writes <out>.json and <out>.md. Not part of `pnpm test`.
 */

const { values: args } = parseArgs({
  options: {
    runs: { type: 'string', default: '3' },
    starts: { type: 'string', default: '10' },
    requests: { type: 'string', default: '200' },
    warmup: { type: 'string', default: '20' },
    'index-repeats': { type: 'string', default: '3' },
    // For a kernel without POST /api/repo/index: no index builds and no code-index latency.
    'no-index': { type: 'boolean', default: false },
    out: { type: 'string' },
    note: { type: 'string', default: '' },
    'anonymize-machine': { type: 'boolean', default: false },
    render: { type: 'string' },
  },
});

const count = (name: keyof typeof args) => {
  const value = Number(args[name]);
  if (!Number.isInteger(value) || value < 1) throw new Error(`--${name} must be a positive integer`);
  return value;
};
const runs = count('runs');
const starts = count('starts');
const requests = count('requests');
const warmup = count('warmup');
const noIndex = args['no-index'] === true;
const indexRepeats = noIndex ? 0 : count('index-repeats');
const out = path.resolve(args.out ?? path.join(process.cwd(), 'kernel-bench-' + new Date().toISOString().slice(0, 10)));

/** Collects clean-up steps the way node:test's `after` would. */
function cleanupScope() {
  const steps: Array<() => unknown> = [];
  return {
    after: (fn: () => unknown) => { steps.push(fn); },
    async run() { for (const fn of steps.splice(0).reverse()) await fn(); },
  };
}

async function timedFetch(kernel: Kernel, url: string, init: RequestInit = {}): Promise<{ ms: number; status: number; body: string }> {
  const headers = { Authorization: 'Bearer ' + kernel.token, ...(init.headers as Record<string, string> | undefined) };
  const started = performance.now();
  const response = await fetch(kernel.base + url, { ...init, headers });
  const body = await response.text();
  return { ms: performance.now() - started, status: response.status, body };
}

interface IndexSample { wallMs: number; kernelMs: number | null; totalFiles: number; totalSymbols: number; totalEdges: number }

interface RunResult {
  run: number;
  coldStartMs: number[];
  rssAfterReadyBytes: number[];
  index: IndexSample[];
  rssAfterIndexBytes: number | null;
  latencyMs: Record<string, number[]>;
}

const LATENCY_ROUTES = (kernel: Kernel): Record<string, string> => ({
  'GET /api/health (no database)': '/api/health',
  'GET /api/sessions (database)': '/api/sessions',
  ...(noIndex ? {} : { 'GET /api/repo/symbols/search (code index)': '/api/repo/symbols/search?' + new URLSearchParams({
    q: 'compute0600', workspacePath: kernel.workspace, limit: '15' }) }),
});

async function oneRun(run: number): Promise<{ result: RunResult; repo: SyntheticRepoSummary }> {
  const coldStartMs: number[] = [];
  const rssAfterReadyBytes: number[] = [];
  for (let i = 0; i < starts; i++) {
    const scope = cleanupScope();
    try {
      const kernel = await startKernel(scope, { readyPollMs: 2 });
      coldStartMs.push(kernel.readyAfterMs);
      rssAfterReadyBytes.push(residentBytes(kernel.pid));
      await kernel.stop();
    } finally {
      await scope.run();
    }
    process.stderr.write(`run ${run}: start ${i + 1}/${starts}\r`);
  }

  const scope = cleanupScope();
  try {
    const kernel = await startKernel(scope, { readyPollMs: 2 });
    const repo = writeSyntheticRepo(kernel.workspace, DEFAULT_SYNTHETIC_REPO);
    const index: IndexSample[] = [];
    let rssAfterIndexBytes: number | null = null;
    for (let i = 0; i < indexRepeats; i++) {
      const res = await timedFetch(kernel, '/api/repo/index', {
        method: 'POST', headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ workspacePath: kernel.workspace, force: true }),
      });
      if (res.status !== 200) throw new Error('index failed: ' + res.status + ' ' + res.body.slice(0, 500));
      const body = JSON.parse(res.body) as { durationMs?: number; totalFiles: number; totalSymbols: number; totalEdges: number };
      index.push({ wallMs: res.ms, kernelMs: typeof body.durationMs === 'number' ? body.durationMs : null,
        totalFiles: body.totalFiles, totalSymbols: body.totalSymbols, totalEdges: body.totalEdges });
      if (i === 0) rssAfterIndexBytes = residentBytes(kernel.pid);
      process.stderr.write(`run ${run}: index ${i + 1}/${indexRepeats}         \r`);
    }

    const latencyMs: Record<string, number[]> = {};
    for (const [name, url] of Object.entries(LATENCY_ROUTES(kernel))) {
      for (let i = 0; i < warmup; i++) await timedFetch(kernel, url);
      const samples: number[] = [];
      for (let i = 0; i < requests; i++) {
        const res = await timedFetch(kernel, url);
        if (res.status !== 200) throw new Error(name + ' answered ' + res.status);
        samples.push(res.ms);
      }
      latencyMs[name] = samples;
    }
    await kernel.stop();
    return { result: { run, coldStartMs, rssAfterReadyBytes, index, rssAfterIndexBytes, latencyMs }, repo };
  } finally {
    await scope.run();
  }
}

/** The kernel command as shown in the report, without this machine's paths. */
function displayCommand(): string[] {
  const rootSlash = repoRoot.replace(/\\/g, '/').replace(/\/$/, '');
  const rootKey = process.platform === 'win32' ? rootSlash.toLowerCase() : rootSlash;
  return kernelCommand().argv.map(a => {
    if (a === process.execPath) return 'node';
    const normalized = a.replace(/\\/g, '/');
    const key = process.platform === 'win32' ? normalized.toLowerCase() : normalized;
    if (key === rootKey || key.startsWith(rootKey + '/')) return '<repo>' + normalized.slice(rootSlash.length);
    return a;
  });
}

const mib = (bytes: number) => bytes / (1024 * 1024);

function markdown(report: Report): string {
  const m = report.machine;
  const s = report.summary;
  const row = (label: string, x: Summary, unit: string) =>
    `| ${label} | ${x.median} | ${x.p95} | ${x.min} – ${x.max} | ${x.stdev} | ${x.count} | ${unit} |`;
  const machineLine = m.cpuModel
    ? `- Machine: ${m.cpuModel}, ${m.logicalCores} logical cores, ${(m.totalMemoryBytes / 1024 ** 3).toFixed(1)} GiB RAM, ${m.os} (${m.platform}/${m.arch})`
    : `- Machine: local machine (model omitted), ${m.logicalCores} logical cores, ~${Math.round(m.totalMemoryBytes / 1024 ** 3)} GiB RAM, ${m.os} (${m.platform}/${m.arch})`;
  const lines = [
    `# Kernel benchmark: ${report.kernel.command.join(' ')}`,
    '',
    ...(report.note ? [report.note, ''] : []),
    `- Date: ${m.date}`,
    machineLine,
    `- Node: ${m.node}; load average at start: ${m.loadAverage?.join(' / ') ?? 'n/a'}, at end: ${report.loadAverageAtEnd?.join(' / ') ?? 'n/a'}`,
    `- Kernel command: \`${report.kernel.command.join(' ')}\`; git commit ${report.kernel.gitCommit ?? 'unknown'}${report.kernel.gitDirty ? ' (with local changes)' : ''}`,
    `- Settings: ${report.settings.runs} run(s) × ${report.settings.starts} cold starts; ${report.settings.indexRepeats ? report.settings.indexRepeats + ' forced index builds per run' : 'no index builds (--no-index)'}; ${report.settings.requests} requests per route after ${report.settings.warmup} warm-up requests, one at a time`,
    `- Synthetic repository: ${report.syntheticRepo.files} TypeScript files, ${(report.syntheticRepo.totalBytes / 1024 ** 2).toFixed(2)} MiB, ${report.syntheticRepo.totalLines} lines, seed ${report.syntheticRepo.options.seed}, sha256 ${report.syntheticRepo.sha256.slice(0, 16)}…`,
    `- Memory: resident set of the started process (${report.memoryMethod})`,
    '',
    'All runs pooled. Times in milliseconds, memory in MiB.',
    '',
    '| measure | median | p95 | min – max | stdev | samples | unit |',
    '|---|---|---|---|---|---|---|',
    row('Cold start: spawn to ready file', s.coldStartMs, 'ms'),
    row('Resident memory right after ready', s.rssAfterReadyMiB, 'MiB'),
    ...(s.firstIndexWallMs ? [row('Code index, first build of the synthetic project (wall)', s.firstIndexWallMs, 'ms')] : []),
    ...(s.reindexWallMs ? [row('Code index, forced rebuild of the same, already indexed project (wall)', s.reindexWallMs, 'ms')] : []),
    ...(s.rssAfterIndexMiB ? [row('Resident memory after the first index build', s.rssAfterIndexMiB, 'MiB')] : []),
    ...Object.entries(s.latencyMs).map(([name, x]) => row('Latency ' + name, x, 'ms')),
    '',
    ...(report.runs[0].index.length ? [`Index result: ${report.runs[0].index[0].totalFiles} files, ${report.runs[0].index[0].totalSymbols} symbols, ${report.runs[0].index[0].totalEdges} edges.`, ''] : []),
    'Per run (medians):',
    '',
    '| run | cold start ms | RSS after ready MiB | first index ms | RSS after index MiB | ' + Object.keys(s.latencyMs).map(n => n.split(' (')[0] + ' ms').join(' | ') + ' |',
    '|---|---|---|---|---|' + Object.keys(s.latencyMs).map(() => '---|').join(''),
    ...report.runs.map(r => `| ${r.run} | ${rounded(summarize(r.coldStartMs)).median} | ${rounded(summarize(r.rssAfterReadyBytes.map(mib))).median} | ${r.index.length ? Math.round(r.index[0].wallMs) : 'n/a'} | ${r.rssAfterIndexBytes === null ? 'n/a' : mib(r.rssAfterIndexBytes).toFixed(1)} | ` +
      Object.values(r.latencyMs).map(x => rounded(summarize(x)).median).join(' | ') + ' |'),
    '',
    `Produced by \`pnpm --filter @agent-office/kernel-conformance bench\` (packages/kernel-conformance/src/bench/main.ts). Raw samples are in the JSON file next to this one.`,
    '',
  ];
  return lines.join('\n');
}

interface Report {
  note: string;
  machine: ReturnType<typeof machineInfo>;
  loadAverageAtEnd: number[] | null;
  kernel: { command: string[]; gitCommit: string | null; gitDirty: boolean | null };
  settings: { runs: number; starts: number; requests: number; warmup: number; indexRepeats: number };
  memoryMethod: string;
  syntheticRepo: SyntheticRepoSummary;
  summary: {
    coldStartMs: Summary; rssAfterReadyMiB: Summary; firstIndexWallMs: Summary | null; reindexWallMs: Summary | null;
    rssAfterIndexMiB: Summary | null; latencyMs: Record<string, Summary>;
  };
  runs: RunResult[];
}

function summaryOf(results: RunResult[]): Report['summary'] {
  const names = Object.keys(results[0].latencyMs);
  const rebuilds = results.flatMap(r => r.index.slice(1).map(i => i.wallMs));
  return {
    coldStartMs: rounded(summarize(results.flatMap(r => r.coldStartMs))),
    rssAfterReadyMiB: rounded(summarize(results.flatMap(r => r.rssAfterReadyBytes.map(mib))), 1),
    firstIndexWallMs: results.every(r => r.index.length) ? rounded(summarize(results.map(r => r.index[0].wallMs)), 0) : null,
    reindexWallMs: rebuilds.length ? rounded(summarize(rebuilds), 0) : null,
    rssAfterIndexMiB: results.every(r => r.rssAfterIndexBytes !== null)
      ? rounded(summarize(results.map(r => mib(r.rssAfterIndexBytes as number))), 1) : null,
    latencyMs: Object.fromEntries(names.map(n => [n, rounded(summarize(results.flatMap(r => r.latencyMs[n])), 3)])),
  };
}

async function main() {
  if (args.render) {
    const file = path.resolve(args.render);
    const report = JSON.parse(readFileSync(file, 'utf8')) as Report;
    report.summary = summaryOf(report.runs);
    writeFileSync(file, JSON.stringify(report, null, 2) + '\n');
    writeFileSync(file.replace(/\.json$/, '') + '.md', markdown(report));
    console.log(markdown(report));
    return;
  }
  const machine = args['anonymize-machine'] ? anonymizeMachineInfo(machineInfo()) : machineInfo();
  const git = gitCommit(repoRoot);
  const results: RunResult[] = [];
  let repo: SyntheticRepoSummary | undefined;
  for (let run = 1; run <= runs; run++) {
    const one = await oneRun(run);
    results.push(one.result);
    repo = one.repo;
  }
  // Stored samples are rounded; the summary is computed from what is stored, so --render gives the same table.
  const stored = results.map(r => ({ ...r,
    coldStartMs: r.coldStartMs.map(x => Math.round(x * 100) / 100),
    index: r.index.map(i => ({ ...i, wallMs: Math.round(i.wallMs * 100) / 100 })),
    latencyMs: Object.fromEntries(Object.entries(r.latencyMs).map(([k, v]) => [k, v.map(x => Math.round(x * 1000) / 1000)])) }));
  const report: Report = {
    note: args.note ?? '',
    machine,
    loadAverageAtEnd: machineInfo().loadAverage,
    kernel: { command: displayCommand(), gitCommit: git.commit, gitDirty: git.dirty },
    settings: { runs, starts, requests, warmup, indexRepeats },
    memoryMethod: residentMethod(),
    syntheticRepo: repo!,
    summary: summaryOf(stored),
    runs: stored,
  };
  mkdirSync(path.dirname(out), { recursive: true });
  writeFileSync(out + '.json', JSON.stringify(report, null, 2) + '\n');
  writeFileSync(out + '.md', markdown(report));
  process.stderr.write('\n');
  console.log(markdown(report));
  console.log('written: ' + out + '.json, ' + out + '.md');
}

await main();
