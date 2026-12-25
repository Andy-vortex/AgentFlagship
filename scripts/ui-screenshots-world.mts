// The small world's routes for the screenshot run (scripts/ui-screenshots.py), on 127.0.0.1 only.
// No new data: it is the page's own fake world kernel (packages/ui/src/world/fixture.ts, createFixtureWorld,
// the same rules and error codes the UI tests use) selling the kernel's built-in catalog as the UI tests
// keep it (packages/ui/test/fixtures/world-catalog.json), behind plain HTTP. The browser never talks
// to this server: the screenshot script answers the page's /api/world requests to the fixture kernel from
// here (Playwright route.fetch), so the page sees one kernel, as with the real one.
//
//   node --experimental-strip-types scripts/ui-screenshots-world.mts claude,codex,gemini [sets]
//
// With `sets` (block SW-G, scene shop-find only) some of the built-in items belong to sets, two are in season today and
// three are not: on the day of packages/ui/test/fixtures/shop-counts.json (`today`), which the page is told is today.
//
// Prints `AF_WORLD_READY <port>`. Besides the world routes (any /api/world... path) it answers two test routes:
//   POST /__fixture/pay     {runId, salaries: FixtureSalary[]}  one payroll, as the kernel pays a merged run
//   POST /__fixture/today   {day}  the day (`MM-DD`) the shop takes for today from now on; AGENTHUB_WORLD_TEST_DAY sets
//                           the first one, as for the kernel; without either it is the computer's own, with `sets` that fixed day
//   GET  /__fixture/events  every world event emitted since start-up (the script hands them to the page's
//                           WebSocket, which is where the kernel's events arrive)
// Before it listens it pays 40 rounds of past salaries to the members, so the ledger has a few pages and the
// treasury can afford a piece of furniture and the first expansion (2400 + the fixture's own 120 coins).
import { createServer } from 'node:http';
import { createRequire } from 'node:module';
import { readFileSync } from 'node:fs';
import { pathToFileURL } from 'node:url';
import type { WorldCatalog, WorldCatalogItem } from '@agent-office/shared';
import type { LocalDay } from '@agent-office/shared/world-season';
import { createFixtureWorld, type FixtureSalary } from '../packages/ui/src/world/fixture.ts';

// Only the packages know the shared one by its name, so it is looked up from the page's (as in verify-office3d-perf.mjs).
const fromUi = createRequire(new URL('../packages/ui/package.json', import.meta.url));
const { localDay } = await import(pathToFileURL(fromUi.resolve('@agent-office/shared/world-season')).href) as typeof import('@agent-office/shared/world-season');

const agents = (process.argv[2] ?? 'claude,codex,gemini').split(',').filter(Boolean);
const builtIn = JSON.parse(readFileSync(new URL('../packages/ui/test/fixtures/world-catalog.json', import.meta.url), 'utf8')) as WorldCatalog;
const TODAY = new Date(JSON.parse(readFileSync(new URL('../packages/ui/test/fixtures/shop-counts.json', import.meta.url), 'utf8')).today + 'T12:00:00');
const day = (from: number, to: number) => {
  const text = (offset: number) => {
    const d = new Date(TODAY.getTime() + offset * 86_400_000);
    // A season never names 29 February.
    return `${String(d.getMonth() + 1).padStart(2, '0')}-${String(Math.min(d.getDate(), 28)).padStart(2, '0')}`;
  };
  return { from: text(from), to: text(to) };
};
const SAMPLE_SEASONS: Record<string, WorldCatalogItem['availability']> = {
  'apparel.head.santa-hat-red': day(-10, 40), 'decor.window.snow': day(-10, 40),
  'apparel.head.pumpkin-hat-orange': day(90, 130), 'apparel.head.flower-crown-spring': day(120, 160), 'decor.wall.sakura': day(120, 160),
};
const SAMPLE_SETS: Array<{ id: string; name: string; description: string; items: string[] }> = [
  { id: 'coder', name: '程序员', description: '耳机、卫衣和一杯咖啡，写到忘了时间。', items: ['apparel.head.headphones-black', 'apparel.top.hoodie-blue', 'apparel.bottom.pants-denim', 'apparel.hand.mug-coffee', 'apparel.desk.duck-yellow'] },
  { id: 'cafe', name: '咖啡馆', description: '把茶水间收拾成街角的小店。', items: ['furniture.coffee-machine', 'furniture.kitchen-bar', 'furniture.bar-stool', 'furniture.round-table', 'decor.wall.brick', 'decor.light.pendant', 'apparel.head.beret-wine', 'apparel.hand.mug-coffee'] },
  { id: 'night-owl', name: '夜猫子', description: '星空窗、串灯和一盏台灯。', items: ['decor.window.stars', 'decor.light.string', 'furniture.table-lamp'] },
  { id: 'winter', name: '冬日节庆', description: '下雪天才有的热闹。', items: ['apparel.head.santa-hat-red', 'decor.window.snow', 'apparel.top.shirt-red'] },
  { id: 'spring', name: '春日花园', description: '花环、樱花粉和一屋子绿。', items: ['apparel.head.flower-crown-spring', 'decor.wall.sakura', 'furniture.plant-sprout'] },
];
const withSets = (): WorldCatalog => ({
  ...builtIn,
  sets: SAMPLE_SETS.map(({ id, name, description }) => ({ id, name, description })),
  // Only the sample ones: the catalog's own sets and seasons are for the scenes without `sets`.
  items: builtIn.items.map(({ sets: _own, ...item }) => {
    const sets = SAMPLE_SETS.filter((s) => s.items.includes(item.id)).map((s) => s.id);
    return { ...item, availability: SAMPLE_SEASONS[item.id], ...(sets.length ? { sets } : {}) };
  }),
});
const catalog: WorldCatalog = process.argv[3] === 'sets' ? withSets() : builtIn;
const dayOf = (text: unknown): LocalDay | null => {
  const m = /^(\d\d)-(\d\d)$/.exec(String(text ?? ''));
  return m && { month: Number(m[1]), day: Number(m[2]) };
};
let today = dayOf(process.env.AGENTHUB_WORLD_TEST_DAY) ?? (process.argv[3] === 'sets' ? localDay(TODAY) : null);
const world = createFixtureWorld({ agents, catalog, milestones: true, today: () => today });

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
    if (url.pathname === '/__fixture/today' && req.method === 'POST') {
      const day = dayOf((JSON.parse(body) as { day?: unknown }).day);
      if (!day) return send(400, JSON.stringify({ error: 'day is MM-DD' }));
      today = day;
      return send(200, JSON.stringify({ day }));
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
