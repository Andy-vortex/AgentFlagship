// Summarises the diagnostic data (debug/windows-ci-diag only). Usage: node analyze.mjs <dir>
import { readFileSync, readdirSync, existsSync } from 'node:fs';
import { join } from 'node:path';

const dir = process.argv[2];
const recs = [];
for (const f of readdirSync(dir).filter((f) => /^p-\d+\.jsonl$/.test(f))) {
  for (const line of readFileSync(join(dir, f), 'utf8').split('\n')) if (line) { try { recs.push(JSON.parse(line)); } catch {} }
}
recs.sort((a, b) => a.t - b.t);
const starts = new Map(recs.filter((r) => r.ev === 'start').map((r) => [r.i ?? r.pid, r]));
const exits = new Map(recs.filter((r) => r.ev === 'exit').map((r) => [r.i ?? r.pid, r]));
const startList = [...starts.values()];
const instanceOf = (pid, t) => startList.find((s) => s.pid === pid && s.t >= t - 50 && s.t <= t + 15000);
const runners = [...starts.values()].filter((s) => s.execArgv.includes('--test') && !s.testCtx).sort((a, b) => a.t - b.t);
const runner = runners[0];
const runnerPids = new Set(runners.map((r) => r.i ?? r.pid));
const runnerOsPids = new Set(runners.map((r) => r.pid));
const T0 = runner ? runner.t : recs[0]?.t ?? 0;
const runnerHandles = '';
const sec = (t) => ((t - T0) / 1000).toFixed(1);
const pct = (a, p) => { const s = [...a].sort((x, y) => x - y); return s.length ? s[Math.min(s.length - 1, Math.floor((s.length - 1) * p))] : NaN; };
const out = (s = '') => console.log(s);

// Every spawn with its lifetime, to name the owner of a PID at a given time.
const spawns = recs.filter((r) => r.ev === 'spawn');
const cexit = new Map();
for (const r of recs.filter((r) => r.ev === 'cexit')) { const k = (r.i ?? r.pid) + ':' + r.child; if (!cexit.has(k)) cexit.set(k, []); cexit.get(k).push(r); }
const lives = spawns.map((s) => {
  const e = (cexit.get((s.i ?? s.pid) + ':' + s.child) || []).find((r) => r.t >= s.t);
  const tf = s.args.find((a) => /\.test\.ts$/.test(a));
  return { pid: s.child, parent: s.i ?? s.pid, inst: instanceOf(s.child, s.t)?.i, from: s.t, to: e ? e.t : Infinity, what: tf ? tf.split('/').pop() : s.file.split('/').pop() + ' ' + s.args.join(' ').slice(0, 110), code: e?.code, signal: e?.signal, args: s.args };
});
const ptys = recs.filter((r) => r.ev === 'pty').map((p) => ({ ...p, exitAt: recs.find((r) => r.ev === 'ptyexit' && r.i === p.i && r.ptyPid === p.ptyPid && r.t >= p.t)?.t }));
const owner = (pid, t) => [
  ...lives.filter((l) => l.pid === pid && l.from <= t + 50 && l.to >= t - 50).map((l) => `${l.what} (parent ${l.parent}, exit ${l.code ?? '-'}${l.signal ? '/' + l.signal : ''} at +${sec(l.to)}s)`),
  ...ptys.filter((p) => p.ptyPid === pid && p.t <= t + 50 && (p.exitAt ?? Infinity) >= t - 50).map((p) => `pty ${p.file} (parent ${p.pid}, exited +${p.exitAt ? sec(p.exitAt) : '-'}s)`),
];

const csvPath = join(dir, 'samples.csv');
const sampleRows = existsSync(csvPath) ? readFileSync(csvPath, 'utf8').replace(/^\uFEFF/, '').split(/\r?\n/).slice(1).filter(Boolean).map((l) => l.split(',')) : [];
const byT = new Map();
for (const r of sampleRows) { if (!byT.has(r[0])) byT.set(r[0], []); byT.get(r[0]).push(r); }
const sampleTimes = [...byT.keys()].map(Number);
const at = (t) => {
  let best = null; for (const st of sampleTimes) if (st >= t) { best = st; break; }
  if (best === null) return '';
  const rs = byT.get(String(best));
  const n = (name) => rs.filter((r) => r[1] === name).length;
  const rh = rs.filter((r) => runnerOsPids.has(Number(r[2]))).map((r) => r[4]).join('/') || '-';
  return `node=${n('node.exe')} conhost=${n('conhost.exe')} OpenConsole=${n('OpenConsole.exe')} git=${n('git.exe')} cmd=${n('cmd.exe')} runnerHandles=${rh}`;
};

out('## 1. Test files (spawned by the runner); process counts from the first sample after the file ended');
const fileRuns = lives.filter((l) => runnerPids.has(l.parent) && /\.test\.ts$/.test(l.what));
out('start(s)  wall(s)  code  graceful-exit  file');
for (const l of fileRuns) out(`${sec(l.from).padStart(7)} ${((l.to - l.from) / 1000).toFixed(1).padStart(8)} ${String(l.code).padStart(5)}  ${exits.has(l.inst) ? 'yes (' + exits.get(l.inst).code + ')' : 'NO'}  ${l.what.padEnd(36)} ${at(l.to)}`);

out('\n## 2. node-pty');
const ptyKills = recs.filter((r) => r.ev === 'ptykill');
const afterExit = ptyKills.filter((k) => { const p = ptys.find((p) => p.ptyPid === k.ptyPid && p.i === k.i); return p?.exitAt && p.exitAt <= k.t; });
const agents = lives.filter((l) => l.args.some((a) => /conpty_console_list_agent/.test(a)));
const attach = recs.filter((r) => r.ev === 'uncaught' && /AttachConsole/.test(r.message));
out(`pty spawns: ${ptys.length}; pty.kill() calls: ${ptyKills.length} (after the program had exited: ${afterExit.length})`);
out(`console-list agents forked: ${agents.length}; exit codes: ${JSON.stringify(agents.reduce((m, a) => (m[a.code] = (m[a.code] || 0) + 1, m), {}))}; run time median ${pct(agents.map((a) => a.to - a.from), 0.5)} ms, p90 ${pct(agents.map((a) => a.to - a.from), 0.9)} ms`);
out(`agents that died with AttachConsole failed: ${attach.length}`);
out('kill() call sites (top frames):');
const sites = {};
for (const k of ptyKills) { const key = k.stack.filter((s) => !/node:internal|diag[\\/]hook/.test(s)).slice(0, 2).join(' <- '); sites[key] = (sites[key] || 0) + 1; }
for (const [k, n] of Object.entries(sites).sort((a, b) => b[1] - a[1]).slice(0, 8)) out(`  ${n}x ${k}`);

out('\n## 3. process.kill() from node-pty (stale console-list fallback included)');
const kills = recs.filter((r) => r.ev === 'kill' && r.stack.some((s) => /windowsPtyAgent/.test(s)));
out(`count: ${kills.length}; ok: ${kills.filter((k) => k.ok).length}; ESRCH/failed: ${kills.filter((k) => !k.ok).length}`);
for (const k of kills.filter((k) => k.ok)) {
  const p = ptys.find((p) => p.ptyPid === k.target);
  out(`  +${sec(k.t)}s by ${k.pid}: target ${k.target} image=${k.image}; pty with that pid exited ${p?.exitAt ? ((k.t - p.exitAt) / 1000).toFixed(1) + 's earlier' : 'n/a'}; owner now: ${owner(k.target, k.t).join(' | ') || 'unknown'}`);
}

out('\n## 4. git');
const gits = lives.filter((l) => /^git(\.exe)? /.test(l.what));
out(`git spawns: ${gits.length}; exit codes: ${JSON.stringify(gits.reduce((m, g) => (m[g.signal ? g.signal : g.code] = (m[g.signal ? g.signal : g.code] || 0) + 1, m), {}))}`);
out('per 60 s of the run: count, median/p90/max ms of all git calls, and of "worktree add"');
const end = recs.at(-1)?.t ?? T0;
for (let b = T0; b < end; b += 60000) {
  const g = gits.filter((x) => x.from >= b && x.from < b + 60000 && x.to !== Infinity).map((x) => x.to - x.from);
  const wa = gits.filter((x) => x.from >= b && x.from < b + 60000 && x.to !== Infinity && /worktree add/.test(x.what)).map((x) => x.to - x.from);
  if (g.length) out(`  ${sec(b).padStart(6)}s n=${String(g.length).padStart(4)} med=${String(pct(g, 0.5)).padStart(5)} p90=${String(pct(g, 0.9)).padStart(5)} max=${String(pct(g, 1)).padStart(6)} | worktree add n=${wa.length} med=${pct(wa, 0.5)} max=${pct(wa, 1)}`);
}
out('non-zero git exits (code/signal, ms, args):');
for (const g of gits.filter((g) => g.code !== 0 && g.to !== Infinity)) out(`  +${sec(g.from)}s pid ${g.pid} ${g.code}${g.signal ? '/' + g.signal : ''} ${g.to - g.from} ms ${g.what}`);

out('\n## 5. Test failures (reporter)');
const evf = join(dir, 'events.jsonl');
if (existsSync(evf)) for (const line of readFileSync(evf, 'utf8').split('\n')) {
  if (!line) continue; const e = JSON.parse(line);
  if (e.type === 'test:fail') out(`  +${sec(e.t)}s ${e.name} (${e.file?.split(/[\\/]/).pop()}) ${JSON.stringify(e.error).slice(0, 1500)}`);
}

out('\n## 6. Uncaught errors / unhandled rejections in any node process');
for (const r of recs.filter((r) => (r.ev === 'uncaught' && !/AttachConsole/.test(r.message)) || r.ev === 'unhandledRejection')) out(`  +${sec(r.t)}s pid ${r.pid} ${r.ev} ${r.message} ${(r.stack || []).slice(1, 3).join(' ')}`);

out('\n## 7. Active resources in test-file processes, last sample of each');
for (const l of fileRuns) {
  const last = recs.filter((r) => r.ev === 'res' && r.i === l.inst).at(-1);
  if (last) out(`  ${l.what} at +${sec(last.t)}s (exit +${sec(l.to)}s): ${JSON.stringify(last.counts)} rss=${last.rssMiB}MiB`);
}

if (sampleRows.length) {
  out('\n## 8. Process counts over time (sampled every 3 s; one row per 30 s)');
  const rows = sampleRows;
  const names = ['node.exe', 'conhost.exe', 'OpenConsole.exe', 'git.exe', 'cmd.exe', 'bash.exe', 'sh.exe'];
  out('   t(s)  ' + names.map((n) => n.replace('.exe', '').padStart(8)).join('') + '  runnerHandles  maxNodeHandles  allProcs  allHandles');
  let next = -Infinity;
  for (const [t, rs] of byT) {
    const tt = Number(t); if (tt < next) continue; next = tt + 30000;
    const c = names.map((n) => String(rs.filter((r) => r[1] === n).length).padStart(8)).join('');
    const rh = rs.filter((r) => runnerOsPids.has(Number(r[2]))).map((r) => r[4]).join('/') || '-';
    const mh = Math.max(0, ...rs.filter((r) => r[1] === 'node.exe').map((r) => Number(r[4])));
    const tot = rs.find((r) => r[1] === '_total');
    out(`${sec(tt).padStart(7)} ${c}  ${String(rh).padStart(13)}  ${String(mh).padStart(14)}  ${String(tot?.[2] ?? '-').padStart(8)}  ${String(tot?.[4] ?? '-').padStart(10)}`);
  }
  const conhostPids = new Map();
  for (const r of rows.filter((r) => r[1] === 'conhost.exe')) { const v = conhostPids.get(r[2]) || { first: Number(r[0]), last: 0, ppid: r[3] }; v.last = Number(r[0]); conhostPids.set(r[2], v); }
  const life = [...conhostPids.values()].map((v) => (v.last - v.first) / 1000);
  out(`conhost.exe seen: ${conhostPids.size} distinct; lifetime median ${pct(life, 0.5)} s, p90 ${pct(life, 0.9)} s, max ${pct(life, 1)} s`);
}
