// TEMPORARY (ui/w-errors-teardown probe): for each iteration, find the fixture connections that never carried a
// request at httpServer.close, and print what Chrome's netlog says about the socket on that client port.
// Usage: node scripts/teardown-probe-netlog.mjs DIR_WITH_errors-N
import { readFileSync, readdirSync, existsSync } from 'node:fs';
import path from 'node:path';

const dir = process.argv[2];
for (const name of readdirSync(dir).filter(n => /^errors-\d+$/.test(n)).sort((a, b) => a.split('-')[1] - b.split('-')[1])) {
  const base = path.join(dir, name);
  const log = existsSync(base + '.log') ? readFileSync(base + '.log', 'utf8') : '';
  const at = log.split('\n').find(l => l.includes('at httpServer.close')) ?? '';
  const ports = [...at.matchAll(/#\d+:(\d+) age=(\d+)ms reqs=0/g)].map(m => [m[1], m[2]]);
  const exit = log.split('\n').find(l => l.startsWith('PROBE fixture')) ?? '?';
  console.log(`\n##### ${name}: ${exit}; unused fixture connections at close: ${ports.map(p => p.join(' age ') + 'ms').join(', ') || 'none'}`);
  // all connections the fixture saw, with open time
  for (const l of log.split('\n').filter(l => l.includes('from client port'))) console.log('  ' + l.trim());
  const file = path.join(base, 'netlog.json');
  if (!ports.length || !existsSync(file)) continue;
  let text = readFileSync(file, 'utf8').trim();
  if (!text.endsWith('}')) text = text.replace(/,\s*$/, '') + ']}';
  let netlog;
  try { netlog = JSON.parse(text); } catch (e) { console.log('  netlog parse failed: ' + e.message); continue; }
  const types = Object.fromEntries(Object.entries(netlog.constants.logEventTypes).map(([k, v]) => [v, k]));
  const srcTypes = Object.fromEntries(Object.entries(netlog.constants.logSourceType).map(([k, v]) => [v, k]));
  const timeBase = Number(netlog.constants.timeTickOffset ?? 0);
  const bySource = new Map();
  for (const e of netlog.events) {
    if (!bySource.has(e.source.id)) bySource.set(e.source.id, []);
    bySource.get(e.source.id).push(e);
  }
  const fmt = e => {
    const wall = new Date(timeBase + Number(e.time)).toISOString();
    return `${wall} src=${e.source.id}(${srcTypes[e.source.type]}) ${types[e.type]} ${['', 'BEGIN', 'END'][e.phase] ?? e.phase} ${e.params ? JSON.stringify(e.params).slice(0, 300) : ''}`;
  };
  for (const [port] of ports) {
    const hits = new Set(netlog.events.filter(e => e.params && JSON.stringify(e.params).includes(':' + port + '"')).map(e => e.source.id));
    console.log(`  --- client port ${port}: sources ${[...hits].join(', ')}`);
    const related = new Set(hits);
    for (const id of hits) for (const e of bySource.get(id) ?? []) {
      const dep = e.params?.source_dependency?.id; if (dep != null) related.add(dep);
    }
    // sources that point at these (one level up)
    for (const e of netlog.events) if (related.has(e.params?.source_dependency?.id)) related.add(e.source.id);
    for (const id of [...related].sort((a, b) => a - b)) {
      console.log(`  source ${id}:`);
      const evs = (bySource.get(id) ?? []).filter(e => srcTypes[e.source.type] !== 'URL_REQUEST' || /REQUEST_ALIVE|BOUND_TO_JOB|URL_REQUEST_START_JOB/.test(types[e.type]));
      for (const e of evs.slice(0, 40)) console.log('    ' + fmt(e).slice(0, 400));
    }
  }
}
