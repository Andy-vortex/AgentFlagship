// The small world's routes for the screenshot run (scripts/ui-screenshots.py), on 127.0.0.1 only.
// No new data: it is the page's own fake world kernel (packages/ui/src/world/fixture.ts, createFixtureWorld,
// the same rules and error codes the UI tests use) selling the kernel's built-in catalog as the UI tests
// keep it (packages/ui/test/fixtures/world-catalog-2027.1.json), behind plain HTTP. The browser never talks
// to this server: the screenshot script answers the page's /api/world requests to the fixture kernel from
// here (Playwright route.fetch), so the page sees one kernel, as with the real one.
//
//   node --import ./packages/kernel/node_modules/tsx/dist/loader.mjs scripts/ui-screenshots-world.mts claude,codex,gemini
//
// Prints `AF_WORLD_READY <port>`. Besides the world routes (any /api/world... path) it answers two test routes:
//   POST /__fixture/pay     {runId, salaries: FixtureSalary[]}  one payroll, as the kernel pays a merged run
//   GET  /__fixture/events  every world event emitted since start-up (the script hands them to the page's
//                           WebSocket, which is where the kernel's events arrive)
// Before it listens it pays 40 rounds of past salaries to the members, so the ledger has a few pages and the
// treasury can afford a piece of furniture and the first expansion (2400 + the fixture's own 120 coins).
import { createServer } from 'node:http';
import { readFileSync } from 'node:fs';
import type { WorldCatalog } from '@agent-office/shared';
import { createFixtureWorld, type FixtureSalary } from '../packages/ui/src/world/fixture.ts';

const agents = (process.argv[2] ?? 'claude,codex,gemini').split(',').filter(Boolean);
const catalog = JSON.parse(readFileSync(new URL('../packages/ui/test/fixtures/world-catalog-2027.1.json', import.meta.url), 'utf8')) as WorldCatalog;
const world = createFixtureWorld({ agents, catalog });

const TITLES = ['整理登录页', '修复导出按钮', '补充接口测试', '同步按钮状态', '检查重复预约', '编写帮助文档', '优化列表滚动', '处理并发写入'];
for (let round = 0; round < 40; round++) {
  world.paySalaries('run-history-' + round, agents.map((agentId, j): FixtureSalary => ({
    taskId: `history-${round}-${j}`, agentId, baseTier: (1 + ((round + j) % 3)) as 1 | 2 | 3,
    taskTitle: TITLES[(round * agents.length + j) % TITLES.length], sessionId: 'session-history',
  })));
}
// Events from before the page opened are in the snapshot already; only later ones are handed over.
const firstEvent = world.emitted.length;

function readBody(req: import('node:http').IncomingMessage): Promise<string> {
  return new Promise((resolve, reject) => {
    const chunks: Buffer[] = [];
    req.on('data', (c: Buffer) => chunks.push(c));
    req.on('end', () => resolve(Buffer.concat(chunks).toString('utf8')));
    req.on('error', reject);
  });
}

const server = createServer((req, res) => {
  void (async () => {
    const url = new URL(req.url ?? '/', 'http://127.0.0.1');
    const body = await readBody(req);
    const send = (status: number, text: string, type = 'application/json') => {
      res.writeHead(status, { 'Content-Type': type, 'Cache-Control': 'no-store' });
      res.end(text);
    };
    if (url.pathname === '/__fixture/pay' && req.method === 'POST') {
      const { runId, salaries } = JSON.parse(body) as { runId: string; salaries: FixtureSalary[] };
      return send(200, JSON.stringify({ entries: world.paySalaries(runId, salaries) }));
    }
    if (url.pathname === '/__fixture/events' && req.method === 'GET') {
      return send(200, JSON.stringify({ events: world.emitted.slice(firstEvent) }));
    }
    if (url.pathname === '/api/world' || url.pathname.startsWith('/api/world/')) {
      const answer = await world.fetch(url.pathname + url.search, { method: req.method, body: body || undefined });
      return send(answer.status, await answer.text(), answer.headers.get('Content-Type') ?? 'text/plain');
    }
    send(404, JSON.stringify({ error: 'not a world route' }));
  })().catch((error: unknown) => {
    res.writeHead(500, { 'Content-Type': 'text/plain' });
    res.end(String(error));
  });
});

server.listen(0, '127.0.0.1', () => {
  const address = server.address();
  console.log('AF_WORLD_READY ' + (typeof address === 'object' && address ? address.port : ''));
});
process.on('SIGTERM', () => server.close(() => process.exit(0)));
