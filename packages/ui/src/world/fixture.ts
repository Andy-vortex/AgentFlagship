// A fake kernel for the world routes, so the world UI can be built and tested before the Rust
// kernel serves them. It answers the same twelve routes over a fake `fetch` (so the real client in
// api.ts, its URLs and its error mapping are exercised too) and emits the same five events. The layout
// routes follow crates/kernel/src/world/layout.rs, in the same order of checks.
// Rules follow stage2-3-world-data.md sections 3.3-3.6, 4.2 and 6.3; simplifications are listed
// next to the code that makes them.
import type {
  DecorSlot,
  EquipmentSlot,
  EquippedItem,
  FurniturePlacement,
  FurnitureRotation,
  LedgerEntry,
  LedgerPage,
  MemberStats,
  OwnedItem,
  PurchaseRequest,
  PurchaseResponse,
  UpdateMemberProfileRequest,
  WorldBalances,
  WorldCatalog,
  WorldCatalogItem,
  WorldErrorCode,
  WorldLayout,
  WorldMemberProfile,
  WorldMilestone,
  WorldMilestoneRef,
  WorldProfile,
  WorldServerEvent,
  WorldSnapshot,
} from '@agent-office/shared';
import { isInSeason, localDay, seasonDates, type LocalDay } from '@agent-office/shared/world-season';
// world.ts has no imports of its own, so node can load `@agent-office/shared/world` directly.
import { DECOR_SLOTS, EQUIPMENT_SLOTS as SLOTS, isMemberAid, MAX_FURNITURE_PLACEMENTS, MILESTONES, TONE_PRESETS as TONES, WORLD_ROUTES } from '@agent-office/shared/world';
import { cleanText, mergeSeen, milestoneKey } from './model.ts';

export const FIXTURE_CATALOG: WorldCatalog = {
  version: 'fixture.1',
  currency: { name: '金币' },
  items: [
    // assetKey as ruling 22 has it (`character.<name>.default`), the keys the 3D look registry draws.
    ...['male-a', 'male-b', 'male-c', 'male-d', 'female-a', 'female-b', 'female-c', 'female-d'].map(
      (v): WorldCatalogItem => ({
        id: 'character.' + v, category: 'character', name: '人物 ' + v.toUpperCase(), price: 0, payer: 'free',
        stackable: false, assetKey: 'character.' + v + '.default',
      }),
    ),
    { id: 'apparel.top.hoodie-blue', category: 'apparel', name: '蓝色卫衣', price: 200, payer: 'member', slot: 'top', stackable: false, assetKey: 'top.hoodie.blue' },
    { id: 'apparel.top.shirt-red', category: 'apparel', name: '红色衬衫', price: 120, payer: 'member', slot: 'top', stackable: false, assetKey: 'top.shirt.red' },
    { id: 'apparel.bottom.jeans', category: 'apparel', name: '牛仔裤', price: 100, payer: 'member', slot: 'bottom', stackable: false, assetKey: 'bottom.jeans.blue' },
    { id: 'apparel.head.cap-blue', category: 'apparel', name: '蓝色棒球帽', price: 60, payer: 'member', slot: 'head', stackable: false, assetKey: 'head.cap.blue' },
    { id: 'apparel.head.beanie', category: 'apparel', name: '毛线帽', price: 80, payer: 'member', slot: 'head', stackable: false, assetKey: 'head.beanie.grey', retired: true },
    { id: 'apparel.face.glasses-round', category: 'apparel', name: '圆框眼镜', price: 90, payer: 'member', slot: 'face', stackable: false, assetKey: 'face.glasses.round' },
    { id: 'apparel.desk.cactus', category: 'apparel', name: '仙人掌盆栽', price: 70, payer: 'member', slot: 'desk', stackable: false, assetKey: 'desk.cactus.green' },
    { id: 'apparel.hand.mug-white', category: 'apparel', name: '白色马克杯', price: 80, payer: 'member', slot: 'hand', stackable: false, assetKey: 'hand.mug.white' },
    { id: 'gear.chair.ergonomic', category: 'gear', name: '人体工学椅', price: 300, payer: 'member', slot: 'chair', stackable: false, assetKey: 'chair.ergonomic.default' },
    { id: 'gear.monitor.wide', category: 'gear', name: '带鱼屏', price: 300, payer: 'member', slot: 'monitor', stackable: false, assetKey: 'monitor.wide.default' },
    { id: 'gear.deskset.walnut', category: 'gear', name: '胡桃木桌面', price: 200, payer: 'member', slot: 'deskset', stackable: false, assetKey: 'deskset.walnut.default' },
    { id: 'furniture.sofa', category: 'furniture', name: '双人沙发', price: 600, payer: 'treasury', footprint: { w: 2, d: 1 }, stackable: true, maxOwned: 2, assetKey: 'furniture.sofa.grey' },
    { id: 'furniture.plant', category: 'furniture', name: '大盆栽', price: 100, payer: 'treasury', footprint: { w: 1, d: 1 }, stackable: true, assetKey: 'furniture.plant.green' },
    { id: 'decor.floor-wood', category: 'decor', name: '木地板', price: 300, payer: 'treasury', decorSlot: 'floor', stackable: false, assetKey: 'decor.floor.wood' },
    { id: 'room.expansion-1', category: 'room', name: '第一次扩建', price: 2000, payer: 'treasury', stackable: false, assetKey: 'room.expansion.1' },
    { id: 'room.expansion-2', category: 'room', name: '第二次扩建', price: 4000, payer: 'treasury', stackable: false, requires: ['room.expansion-1'], assetKey: 'room.expansion.2' },
  ],
};

export const FIXTURE_AGENTS: readonly string[] = ['claude', 'codex', 'gemini', 'qwen'];

export interface FixtureSalary {
  taskId: string;
  agentId: string;
  baseTier: 1 | 2 | 3;
  reworkCount?: number;
  taskTitle?: string;
  sessionId?: string;
}

export type FixtureRoute = keyof typeof WORLD_ROUTES;

export interface FixtureWorldOptions {
  /** Current member ids (the AgentInfo list). null: any well-formed id counts as a current member. */
  agents?: readonly string[] | null;
  /** Start with a few paid salaries so members and the treasury have money. Default true. */
  seed?: boolean;
  now?: () => number;
  /** The day the shop takes for today, as AGENTHUB_WORLD_TEST_DAY for the kernel; the local day of `now` without it. */
  today?: () => LocalDay | null;
  /**
   * 'sync' (default): events go out when the change commits, before the response resolves.
   * 'manual': events wait in a queue until flushEvents(), to test arrival orders.
   */
  eventDelivery?: 'sync' | 'manual';
  /** The catalog to sell from (default FIXTURE_CATALOG), e.g. a copy of the kernel's built-in one. */
  catalog?: WorldCatalog;
  /** Rows an upgrade set aside (WorldSnapshot.quarantined). Default 0. */
  quarantined?: number;
  /**
   * Reach milestones as the kernel does (their coins and items included). Off by default: a test that counts
   * coins says so itself; the offline page and the screenshots turn it on.
   */
  milestones?: boolean;
}

/**
 * The expansions the office's level is counted from, in their order (the kernel's ROOM_CHAIN, and the
 * interface's in office3d/logic/officeWorld.ts; a test compares the two).
 */
export const FIXTURE_ROOM_CHAIN = ['room.open-plan', 'room.lounge', 'room.meeting-room', 'room.rooftop', 'room.lobby', 'room.executive'] as const;

export interface FixtureWorld {
  /** Fake fetch for createHttpWorldAdapter. */
  fetch: (path: string, init?: RequestInit) => Promise<Response>;
  subscribe(listener: (event: WorldServerEvent) => void): () => void;
  /** Every event emitted so far, in order (whether or not delivered). */
  readonly emitted: WorldServerEvent[];
  /** Deliver queued events ('manual' delivery). Returns how many went out. */
  flushEvents(): number;
  /** One payroll for one merged run: every salary plus the treasury share in one LEDGER_APPENDED. */
  paySalaries(runId: string, salaries: FixtureSalary[]): LedgerEntry[];
  /** Make the next call to `route` fail at the network: before the change, or after it committed (the answer is lost). */
  failNext(route: FixtureRoute, when: 'before' | 'after'): void;
  /** Answer every route like a kernel without world routes (404 or 501); null restores. */
  setUnavailable(status: 404 | 501 | null): void;
  /** GET /api/world answers 503 WORLD_LEDGER_CORRUPT while true. */
  setCorrupt(corrupt: boolean): void;
  setAgents(agents: readonly string[] | null): void;
  /** The current snapshot, as GET /api/world would answer it (a copy). */
  snapshot(): WorldSnapshot;
  /** Requests received, newest last: method and path. */
  readonly requests: Array<{ method: string; path: string; body: unknown }>;
}

const AGENT_ID = /^[A-Za-z0-9._:@-]{1,128}$/;
const OWNED_ID = /^own_[0-9a-f]{16}$/;
const ITEM_ID = /^[a-z0-9]+(\.[a-z0-9-]+)+$/;
const REQUEST_ID = /^[A-Za-z0-9_-]{8,64}$/;

/** Path parameters when `path` fits an OpenAPI-style template such as /api/world/members/{agentId}. */
function matchTemplate(template: string, path: string): Record<string, string> | null {
  const names: string[] = [];
  // Templates hold only [a-z/] and {name}: no other regex metacharacters to escape.
  const pattern = template.replace(/\{(\w+)\}/g, (_, name: string) => {
    names.push(name);
    return '([^/]+)';
  });
  const m = path.match(new RegExp('^' + pattern + '$'));
  if (!m) return null;
  return Object.fromEntries(names.map((name, i) => [name, decodeURIComponent(m[i + 1])]));
}

function clone<T>(value: T): T {
  return JSON.parse(JSON.stringify(value)) as T;
}

interface Answer { status: number; body: unknown }

function fail(status: number, code: WorldErrorCode, error: string): Answer {
  return { status, body: { error, code } };
}

export function createFixtureWorld(options: FixtureWorldOptions = {}): FixtureWorld {
  const now = options.now ?? (() => Date.now());
  const delivery = options.eventDelivery ?? 'sync';
  let agents: readonly string[] | null = options.agents === undefined ? FIXTURE_AGENTS : options.agents;
  let unavailable: 404 | 501 | null = null;
  let corrupt = false;
  const failures: Array<{ route: FixtureRoute; when: 'before' | 'after' }> = [];
  const listeners = new Set<(event: WorldServerEvent) => void>();
  const queue: WorldServerEvent[] = [];
  const emitted: WorldServerEvent[] = [];
  const requests: Array<{ method: string; path: string; body: unknown }> = [];

  const started = now();
  const world: WorldProfile = { displayName: '我的办公室', revision: 1, updatedAt: started, economyStartedAt: started };
  const profiles = new Map<string, WorldMemberProfile>();
  const ledger: LedgerEntry[] = [];
  const owned: OwnedItem[] = [];
  const balances = new Map<string, number>(); // 'treasury' | 'member:<id>'
  const purchases = new Map<string, { request: string; response: PurchaseResponse }>();
  let ownedCounter = 0;
  let placements: FurniturePlacement[] = []; // in the order the pieces were put out
  const decor = new Map<DecorSlot, EquippedItem>();
  let layoutRevision = 0;
  const milestones: WorldMilestone[] = [];
  let milestonesSeen: WorldMilestoneRef[] | null = null;
  const joinedAt = new Map<string, number>(); // when a member's profile was first stored

  const catalog = options.catalog ?? FIXTURE_CATALOG;
  const catalogById = new Map(catalog.items.map((item) => [item.id, item]));

  function emit(event: WorldServerEvent) {
    emitted.push(clone(event));
    if (delivery === 'manual') {
      queue.push(clone(event));
      return;
    }
    for (const listener of [...listeners]) listener(clone(event));
  }

  function wallet(): WorldBalances {
    const members: Record<string, number> = {};
    for (const [account, value] of balances) {
      if (account.startsWith('member:')) members[account.slice('member:'.length)] = value;
    }
    return { treasury: balances.get('treasury') ?? 0, members };
  }

  function defaultProfile(agentId: string): WorldMemberProfile {
    return {
      agentId, displayName: null, characterKey: null, tonePreset: 'default', toneText: '', catchphrase: '', pinnedBadge: null, habit: '',
      equipment: {}, revision: 0, updatedAt: null, known: true,
    };
  }

  function isCurrent(agentId: string) {
    return agents === null ? AGENT_ID.test(agentId) : agents.includes(agentId);
  }

  /** Current members plus uninstalled ones that have a profile or a wallet (MEMBER_NOT_FOUND otherwise). */
  function memberExists(agentId: string) {
    return isCurrent(agentId) || profiles.has(agentId) || balances.has('member:' + agentId);
  }

  function profileOf(agentId: string): WorldMemberProfile {
    const stored = profiles.get(agentId) ?? defaultProfile(agentId);
    return { ...clone(stored), known: isCurrent(agentId) };
  }

  function officeLevel(): 0 | 1 | 2 | 3 | 4 | 5 | 6 {
    const missing = FIXTURE_ROOM_CHAIN.findIndex((id) => !owned.some((o) => o.owner === 'treasury' && o.itemId === id));
    return (missing < 0 ? FIXTURE_ROOM_CHAIN.length : missing) as ReturnType<typeof officeLevel>;
  }

  function layout(): WorldLayout {
    return { level: officeLevel(), placements: clone(placements), decor: Object.fromEntries(clone([...decor])), revision: layoutRevision };
  }

  function snapshot(): WorldSnapshot {
    const ids = new Set<string>(agents ?? []);
    for (const id of profiles.keys()) ids.add(id);
    for (const account of balances.keys()) if (account.startsWith('member:')) ids.add(account.slice(7));
    return {
      world: clone(world),
      members: [...ids].sort().map(profileOf),
      balances: wallet(),
      inventory: clone(owned),
      catalogVersion: catalog.version,
      ledgerHead: ledger.length ? ledger[ledger.length - 1].id : 0,
      layout: layout(),
      quarantined: options.quarantined ?? 0,
      milestones: clone(milestones), memberStats: memberStats(), milestonesSeen: clone(milestonesSeen),
    };
  }

  function post(entry: Omit<LedgerEntry, 'id'>): LedgerEntry {
    const full: LedgerEntry = { id: ledger.length + 1, ...entry };
    ledger.push(full);
    balances.set('treasury', (balances.get('treasury') ?? 0) + full.treasuryDelta);
    if (full.agentId !== null) {
      const key = 'member:' + full.agentId;
      balances.set(key, (balances.get(key) ?? 0) + full.memberDelta);
    }
    return full;
  }

  // ---- milestones (block K4): counted from the ledger, reached once, coins and items as ledger entries ----

  function statsOf(agentId: string): MemberStats {
    const paid = ledger.filter((e) => e.kind === 'salary' && e.agentId === agentId);
    return {
      deliveries: paid.length,
      cleanTier3: paid.filter((e) => e.salary?.baseTier === 3 && e.salary.reworkCount === 0).length,
      reworkedDelivered: paid.filter((e) => (e.salary?.reworkCount ?? 0) > 0).length,
      firstPaidAt: paid[0]?.createdAt ?? null,
      joinedAt: joinedAt.get(agentId) ?? null,
      badges: milestones.filter((m) => m.agentId === agentId).map((m) => m.id),
    };
  }

  function memberStats(): Record<string, MemberStats> {
    const ids = new Set([...joinedAt.keys(), ...ledger.flatMap((e) => (e.kind === 'salary' && e.agentId ? [e.agentId] : []))]);
    return Object.fromEntries([...ids].sort().map((id) => [id, statsOf(id)]));
  }

  /** Records every milestone reached by now that was not before; the entries it writes and the items it gives. */
  function reachMilestones(): { reached: WorldMilestone[]; entries: LedgerEntry[]; acquired: OwnedItem[] } {
    const reached: WorldMilestone[] = [];
    const entries: LedgerEntry[] = [];
    const acquired: OwnedItem[] = [];
    if (!options.milestones) return { reached, entries, acquired };
    const stats = memberStats();
    const sum = (key: 'deliveries' | 'cleanTier3' | 'reworkedDelivered') => Object.values(stats).reduce((n, m) => n + m[key], 0);
    const company: Record<string, number> = {
      deliveries: sum('deliveries'), cleanTier3: sum('cleanTier3'), reworkedDelivered: sum('reworkedDelivered'),
      purchases: ledger.filter((e) => e.kind === 'purchase').length, placements: placements.length, decor: decor.size,
      level: officeLevel(), team: agents?.length ?? 0, days: 0,
    };
    const give = (milestoneId: string, itemId: string, agentId: string | null) => {
      const item = catalogById.get(itemId);
      const owner: OwnedItem['owner'] = agentId === null ? 'treasury' : `member:${agentId}`;
      if (!item || ledger.some((e) => e.reward?.milestoneId === milestoneId && e.agentId === agentId)) return;
      ownedCounter += 1;
      const ownedId = 'own_' + ownedCounter.toString(16).padStart(16, '0');
      const entry = post({ kind: 'reward', createdAt: now(), agentId, gross: item.price, memberDelta: 0, treasuryDelta: 0, reward: { milestoneId, itemId, ownedId } });
      const piece: OwnedItem = { id: ownedId, itemId, owner, acquiredAt: entry.createdAt, ledgerId: entry.id };
      owned.push(piece);
      entries.push(entry);
      acquired.push(piece);
    };
    for (const m of MILESTONES) {
      for (const agentId of m.scope === 'company' ? [null] : Object.keys(stats)) {
        const mine = agentId === null ? company : { ...stats[agentId], days: Math.floor((now() - (stats[agentId].joinedAt ?? now())) / 86_400_000) } as unknown as Record<string, number>;
        if (mine[m.metric] < m.target || milestones.some((x) => x.id === m.id && x.agentId === agentId)) continue;
        const done: WorldMilestone = { id: m.id, agentId, achievedAt: now(), backfilled: false, bonus: m.bonus ?? 0 };
        milestones.push(done);
        reached.push(done);
        if (m.bonus) entries.push(post({ kind: 'bonus', createdAt: now(), agentId: null, gross: m.bonus, memberDelta: 0, treasuryDelta: m.bonus, bonus: { milestoneId: m.id } }));
      }
      // A member whose first delivery comes later still gets the item of a milestone reached before.
      if (m.reward && milestones.some((x) => x.id === m.id)) {
        for (const agentId of m.reward.to === 'company' ? [null] : Object.keys(stats).filter((id) => stats[id].deliveries > 0)) give(m.id, m.reward.itemId, agentId);
      }
    }
    return { reached, entries, acquired };
  }

  function emitMilestones(reached: WorldMilestone[]) {
    if (reached.length) emit({ type: 'WORLD_MILESTONE', milestones: clone(reached) });
  }

  /** After a change that is not a payroll: coins and items first, then what was reached. */
  function milestonesAfterChange() {
    const { reached, entries, acquired } = reachMilestones();
    if (entries.length) emit({ type: 'LEDGER_APPENDED', entries: clone(entries), balances: wallet(), ...(acquired.length ? { acquired: clone(acquired) } : {}) });
    emitMilestones(reached);
  }

  function paySalaries(runId: string, salaries: FixtureSalary[]): LedgerEntry[] {
    const entries: LedgerEntry[] = [];
    for (const s of salaries) {
      // Same key as the kernel (salary:<runId>:<taskId>): paying the same task twice records nothing.
      if (ledger.some((e) => e.salary && e.salary.runId === runId && e.salary.taskId === s.taskId)) continue;
      const reworkCount = s.reworkCount ?? 0;
      const finalTier = Math.max(1, s.baseTier - reworkCount) as 1 | 2 | 3;
      const gross = 100 * finalTier;
      const treasury = Math.floor((gross * 20) / 100);
      entries.push(post({
        kind: 'salary', createdAt: now(), agentId: s.agentId, gross, memberDelta: gross - treasury, treasuryDelta: treasury,
        salary: {
          runId, taskId: s.taskId, sessionId: s.sessionId ?? 'session-fixture',
          taskTitle: [...(s.taskTitle ?? '任务 ' + s.taskId)].slice(0, 120).join(''),
          baseTier: s.baseTier, reworkCount, finalTier,
        },
      }));
    }
    if (entries.length) {
      const extra = reachMilestones();
      const acquired = extra.acquired.length ? { acquired: clone(extra.acquired) } : {};
      emit({ type: 'LEDGER_APPENDED', entries: clone([...entries, ...extra.entries]), balances: wallet(), ...acquired });
      emitMilestones(extra.reached);
    }
    return clone(entries);
  }

  if (options.seed ?? true) {
    const seedAgents = (agents ?? FIXTURE_AGENTS).slice(0, 3);
    const tasks: FixtureSalary[] = seedAgents.flatMap((agentId, i) => [
      { taskId: 'seed-' + i + '-a', agentId, baseTier: 3 as const, taskTitle: '整理登录页' },
      { taskId: 'seed-' + i + '-b', agentId, baseTier: 2 as const, reworkCount: 1, taskTitle: '修复导出按钮' },
    ]);
    // Seeding happens before anyone listens; nothing is delivered.
    paySalaries('run-seed', tasks);
    emitted.length = 0;
    queue.length = 0;
  }

  // ---- routes -------------------------------------------------------------

  function updateWorld(body: Record<string, unknown>): Answer {
    const name = cleanText(body.displayName, 'worldDisplayName');
    if (name === null) return fail(400, 'INVALID_WORLD_PROFILE', '世界显示名要 1 到 24 个字，不能有控制字符');
    if (body.revision !== undefined && body.revision !== world.revision) {
      return fail(409, 'REVISION_CONFLICT', '世界资料已被修改');
    }
    world.displayName = name;
    world.revision += 1;
    world.updatedAt = now();
    emit({ type: 'WORLD_PROFILE_UPDATED', world: clone(world) });
    return { status: 200, body: { world: clone(world) } };
  }

  function updateMember(agentId: string, body: UpdateMemberProfileRequest & Record<string, unknown>): Answer {
    if (!AGENT_ID.test(agentId)) return fail(400, 'INVALID_MEMBER_PROFILE', '成员 id 不合法');
    const next = profileOf(agentId);
    if ('displayName' in body && body.displayName !== undefined) {
      if (body.displayName === null) next.displayName = null;
      else {
        const name = cleanText(body.displayName, 'memberDisplayName');
        if (name === null) return fail(400, 'INVALID_MEMBER_PROFILE', '显示名要 1 到 16 个字');
        next.displayName = name;
      }
    }
    if ('characterKey' in body && body.characterKey !== undefined) {
      const key = body.characterKey;
      if (key !== null && catalogById.get(key)?.category !== 'character') {
        return fail(400, 'INVALID_MEMBER_PROFILE', '人物不在目录里');
      }
      next.characterKey = key;
    }
    if (body.tonePreset !== undefined) {
      if (!TONES.includes(body.tonePreset)) return fail(400, 'INVALID_MEMBER_PROFILE', '语气预设不合法');
      next.tonePreset = body.tonePreset;
    }
    if (body.toneText !== undefined) {
      const text = cleanText(body.toneText, 'toneText');
      if (text === null) return fail(400, 'INVALID_MEMBER_PROFILE', '语气补充最多 60 字，单行');
      next.toneText = text;
    }
    if (body.catchphrase !== undefined) {
      const text = cleanText(body.catchphrase, 'catchphrase');
      if (text === null) return fail(400, 'INVALID_MEMBER_PROFILE', '口头禅最多 20 字，单行');
      next.catchphrase = text;
    }
    if (body.aid !== undefined) {
      if (body.aid !== null && !isMemberAid(body.aid)) return fail(400, 'INVALID_MEMBER_PROFILE', '辅具选项无效');
      if (body.aid) next.aid = body.aid;
      else delete next.aid;
    }
    if (body.pinnedBadge !== undefined) {
      const badge = body.pinnedBadge;
      if (badge !== null && !milestones.some((m) => m.id === badge && m.agentId === agentId)) {
        return fail(400, 'INVALID_MEMBER_PROFILE', '这枚徽章还没有拿到');
      }
      next.pinnedBadge = badge;
    }
    if (body.habit !== undefined) {
      const text = cleanText(body.habit, 'habit');
      if (text === null) return fail(400, 'INVALID_MEMBER_PROFILE', '小习惯最多 20 字，单行');
      next.habit = text;
    }
    if (!memberExists(agentId)) return fail(404, 'MEMBER_NOT_FOUND', '没有这个成员');
    const stored = profiles.get(agentId) ?? defaultProfile(agentId);
    if (body.revision !== undefined && body.revision !== stored.revision) {
      return fail(409, 'REVISION_CONFLICT', '成员资料已被修改');
    }
    next.revision = stored.revision + 1;
    next.updatedAt = now();
    if (!joinedAt.has(agentId)) joinedAt.set(agentId, next.updatedAt);
    profiles.set(agentId, clone(next));
    const member = profileOf(agentId);
    emit({ type: 'MEMBER_PROFILE_UPDATED', member: clone(member) });
    return { status: 200, body: { member } };
  }

  /** As the kernel (world/milestones.rs mark_seen): only what was reached, and never less than before. */
  function markSeen(body: Record<string, unknown>): Answer {
    if (!Array.isArray(body.milestones)) return fail(400, 'INVALID_MILESTONES_SEEN', '缺少看过的里程碑');
    const named = mergeSeen(milestonesSeen, body.milestones as WorldMilestoneRef[]).map(milestoneKey);
    milestonesSeen = milestones.filter((m) => named.includes(milestoneKey(m))).map(({ id, agentId }) => ({ id, agentId }));
    return { status: 200, body: { milestonesSeen: clone(milestonesSeen) } };
  }

  // Equipping or emptying a slot bumps the revision when the equipment really changes (world.ts);
  // equipping the item already there, or emptying an empty slot, changes nothing and sends no event.
  // updatedAt moves with the revision (an assumption: world.ts only says null while never edited).
  function equip(agentId: string, slot: string, body: Record<string, unknown>): Answer {
    if (!SLOTS.includes(slot as EquipmentSlot)) return fail(400, 'INVALID_EQUIPMENT', '槽位不合法');
    const ownedId = body.ownedId;
    if (typeof ownedId !== 'string' || !OWNED_ID.test(ownedId)) return fail(400, 'INVALID_EQUIPMENT', '物品 id 不合法');
    if (!AGENT_ID.test(agentId) || !memberExists(agentId)) return fail(404, 'MEMBER_NOT_FOUND', '没有这个成员');
    const item = owned.find((o) => o.id === ownedId);
    if (!item) return fail(404, 'OWNED_ITEM_NOT_FOUND', '没有这件物品');
    if (item.owner !== 'member:' + agentId) return fail(409, 'NOT_OWNER', '这件物品不属于这个成员');
    const entry = catalogById.get(item.itemId);
    if (!entry || entry.slot !== slot) return fail(409, 'SLOT_MISMATCH', '物品和槽位对不上');
    const stored = profiles.get(agentId) ?? defaultProfile(agentId);
    const current = stored.equipment[slot as EquipmentSlot];
    // An item sits in one slot of one member at a time (owned_id is UNIQUE in member_equipment).
    if (current?.ownedId !== ownedId) {
      stored.equipment[slot as EquipmentSlot] = { ownedId, itemId: item.itemId, assetKey: entry.assetKey };
      stored.revision += 1;
      stored.updatedAt = now();
      if (!joinedAt.has(agentId)) joinedAt.set(agentId, stored.updatedAt);
      profiles.set(agentId, stored);
      emit({ type: 'MEMBER_PROFILE_UPDATED', member: profileOf(agentId) });
    }
    return { status: 200, body: { member: profileOf(agentId) } };
  }

  function unequip(agentId: string, slot: string): Answer {
    if (!SLOTS.includes(slot as EquipmentSlot)) return fail(400, 'INVALID_EQUIPMENT', '槽位不合法');
    if (!AGENT_ID.test(agentId) || !memberExists(agentId)) return fail(404, 'MEMBER_NOT_FOUND', '没有这个成员');
    const stored = profiles.get(agentId);
    if (stored && stored.equipment[slot as EquipmentSlot]) {
      delete stored.equipment[slot as EquipmentSlot];
      stored.revision += 1;
      stored.updatedAt = now();
      emit({ type: 'MEMBER_PROFILE_UPDATED', member: profileOf(agentId) });
    }
    return { status: 200, body: { member: profileOf(agentId) } };
  }

  function getLedger(search: URLSearchParams): Answer {
    const bad = () => fail(400, 'INVALID_LEDGER_QUERY', '账本查询参数不合法');
    const agentId = search.get('agentId');
    const account = search.get('account');
    if (agentId !== null && account !== null) return bad();
    if (account !== null && account !== 'treasury') return bad();
    if (agentId !== null && !AGENT_ID.test(agentId)) return bad();
    const limitText = search.get('limit');
    const limit = limitText === null ? 50 : Number(limitText);
    if (!Number.isInteger(limit) || limit < 1 || limit > 200) return bad();
    const beforeText = search.get('before');
    const before = beforeText === null ? Infinity : Number(beforeText);
    if (beforeText !== null && (!Number.isInteger(before) || before < 1)) return bad();
    const matching = ledger
      .filter((e) => e.id < before)
      .filter((e) => (agentId !== null ? e.agentId === agentId : account !== null ? e.treasuryDelta !== 0 : true))
      .sort((a, b) => b.id - a.id);
    const entries = matching.slice(0, limit);
    const page: LedgerPage = {
      entries: clone(entries),
      nextBefore: matching.length > limit ? entries[entries.length - 1].id : null,
    };
    return { status: 200, body: page };
  }

  function purchase(body: Record<string, unknown>): Answer {
    const invalid = (why: string) => fail(400, 'INVALID_PURCHASE', why);
    const { itemId, payer, requestId } = body as Partial<PurchaseRequest>;
    if (typeof itemId !== 'string' || !ITEM_ID.test(itemId)) return invalid('商品 id 不合法');
    if (typeof requestId !== 'string' || !REQUEST_ID.test(requestId)) return invalid('requestId 不合法');
    if (!payer || (payer.kind !== 'treasury' && !(payer.kind === 'member' && typeof payer.agentId === 'string' && AGENT_ID.test(payer.agentId)))) {
      return invalid('付款方不合法');
    }
    const item = catalogById.get(itemId);
    if (!item) return fail(404, 'ITEM_NOT_FOUND', '目录里没有这件商品');
    if (item.retired) return fail(409, 'ITEM_RETIRED', '这件商品已下架');
    // As the kernel (world/purchase.rs): a milestone reward is handed out, never sold; checked after 已下架, before the payer.
    if (item.reward) return fail(409, 'ITEM_NOT_FOR_SALE', '这件是里程碑奖励，达成后自动发放，不能购买');
    if (item.payer === 'free') return invalid('免费商品不用买');
    if (item.payer !== payer.kind) return fail(409, 'PAYER_MISMATCH', '付款方和商品类别对不上');
    if (payer.kind === 'member' && !memberExists(payer.agentId)) return fail(404, 'MEMBER_NOT_FOUND', '没有这个成员');
    // Normalised request: the fields that matter, in a fixed order.
    const normalised = JSON.stringify({ itemId, payer: payer.kind === 'member' ? { kind: 'member', agentId: payer.agentId } : { kind: 'treasury' } });
    const previous = purchases.get(requestId);
    if (previous) {
      if (previous.request !== normalised) return fail(409, 'IDEMPOTENCY_KEY_REUSED', '这个 requestId 已用于另一笔购买');
      // "原样返回上次的结果": the stored response, balances as they were then.
      return { status: 200, body: { ...clone(previous.response), duplicate: true } };
    }
    const ownerKey: OwnedItem['owner'] = payer.kind === 'member' ? `member:${payer.agentId}` : 'treasury';
    if (!isInSeason(item, options.today?.() ?? localDay(new Date(now())))) return fail(409, 'ITEM_OUT_OF_SEASON', `这件只在 ${seasonDates(item)}出售`);
    if ((item.requires ?? []).some((id) => !owned.some((o) => o.owner === 'treasury' && o.itemId === id))) {
      return fail(409, 'ITEM_LOCKED', '还没解锁');
    }
    const count = owned.filter((o) => o.owner === ownerKey && o.itemId === itemId).length;
    if (!item.stackable && count > 0) return fail(409, 'ALREADY_OWNED', '已经有了');
    if (item.maxOwned !== undefined && count >= item.maxOwned) return fail(409, 'OWNED_LIMIT', '已到拥有上限');
    const balance = balances.get(ownerKey) ?? 0;
    if (balance < item.price) return fail(409, 'INSUFFICIENT_FUNDS', `余额 ${balance}，价格 ${item.price}`);
    ownedCounter += 1;
    const ownedId = 'own_' + ownedCounter.toString(16).padStart(16, '0');
    const entry = post({
      kind: 'purchase', createdAt: now(), agentId: payer.kind === 'member' ? payer.agentId : null, gross: item.price,
      memberDelta: payer.kind === 'member' ? -item.price : 0, treasuryDelta: payer.kind === 'member' ? 0 : -item.price,
      purchase: { itemId, ownedId, requestId },
    });
    const item2: OwnedItem = { id: ownedId, itemId, owner: ownerKey, acquiredAt: entry.createdAt, ledgerId: entry.id };
    owned.push(item2);
    const response: PurchaseResponse = { entry: clone(entry), owned: clone(item2), balances: wallet(), duplicate: false };
    purchases.set(requestId, { request: normalised, response: clone(response) });
    emit({ type: 'LEDGER_APPENDED', entries: [clone(entry)], balances: wallet(), acquired: [clone(item2)] });
    milestonesAfterChange();
    return { status: 200, body: response };
  }

  // ---- the office's layout (world/layout.rs): looks only, no money, one event per real change ----

  function layoutAnswer(changed: boolean): Answer {
    if (changed) {
      layoutRevision += 1;
      emit({ type: 'WORLD_LAYOUT_UPDATED', layout: layout() });
      milestonesAfterChange();
    }
    return { status: 200, body: { layout: layout() } };
  }

  function parseQueryRevision(search: URLSearchParams): number | null {
    const raw = search.get('revision');
    if (raw === null || !/^\d+$/.test(raw)) return null;
    const n = Number(raw);
    return Number.isSafeInteger(n) ? n : null;
  }

  function gateLayoutChange(alreadyThere: boolean, revision: number): Answer | null {
    if (alreadyThere) return layoutAnswer(false);
    if (revision !== layoutRevision) return fail(409, 'LAYOUT_CONFLICT', '办公室的布置刚在别处改过，请看过最新的样子再改');
    return null;
  }

  /** Takes: whether the room has free cells for the piece (fixtureGrid.ts roomTakes). */
  function place(ownedId: string, body: Record<string, unknown>, takes: typeof import('./fixtureGrid.ts')['roomTakes']): Answer {
    if (!OWNED_ID.test(ownedId)) return fail(400, 'INVALID_LAYOUT', '物品 id 不合法');
    const { col, row, rotation, revision } = body as Record<string, number>;
    if (![col, row, rotation, revision].every(Number.isInteger)) return fail(400, 'INVALID_LAYOUT', 'col、row、rotation、revision 应为整数');
    if (![0, 90, 180, 270].includes(rotation)) return fail(400, 'INVALID_LAYOUT', 'rotation 只能是 0、90、180、270');
    if (revision < 0) return fail(400, 'INVALID_LAYOUT', 'revision 不能是负数');
    const piece = owned.find((o) => o.id === ownedId);
    if (!piece) return fail(404, 'OWNED_ITEM_NOT_FOUND', '物品不存在');
    const item = catalogById.get(piece.itemId);
    if (piece.owner !== 'treasury' || item?.category !== 'furniture') return fail(400, 'NOT_PLACEABLE', '只有公司买下的家具能摆进办公室');
    const at = placements.findIndex((p) => p.ownedId === ownedId);
    const current = placements[at];
    const gated = gateLayoutChange(!!(current && current.col === col && current.row === row && current.rotation === rotation), revision);
    if (gated) return gated;
    const { w, d } = item.footprint ?? { w: 1, d: 1 };
    if (!(rotation % 180 === 0 ? takes(officeLevel(), col, row, w, d) : takes(officeLevel(), col, row, d, w))) {
      return fail(409, 'PLACEMENT_OUT_OF_ROOM', '这里放不下：超出房间，或者压到了固定的桌椅、墙和走道');
    }
    const next: FurniturePlacement = { ownedId, itemId: piece.itemId, col, row, rotation: rotation as FurnitureRotation };
    if (current) placements[at] = next;
    else if (placements.length >= MAX_FURNITURE_PLACEMENTS) return fail(409, 'PLACEMENT_LIMIT', `办公室最多摆 ${MAX_FURNITURE_PLACEMENTS} 件家具，先收起别的`);
    else placements.push(next);
    return layoutAnswer(true);
  }

  function putAway(ownedId: string, search: URLSearchParams): Answer {
    if (!OWNED_ID.test(ownedId)) return fail(400, 'INVALID_LAYOUT', '物品 id 不合法');
    const revision = parseQueryRevision(search);
    if (revision === null) return fail(400, 'INVALID_LAYOUT', 'revision 应为非负整数');
    const stands = placements.some((p) => p.ownedId === ownedId);
    const gated = gateLayoutChange(!stands, revision);
    if (gated) return gated;
    placements = placements.filter((p) => p.ownedId !== ownedId);
    return layoutAnswer(true);
  }

  function chooseDecor(slot: string, body: Record<string, unknown>): Answer {
    if (!DECOR_SLOTS.includes(slot as DecorSlot)) return fail(400, 'INVALID_LAYOUT', '装修位置只能是 floor、wall、light、window');
    const ownedId = body.ownedId;
    if (typeof ownedId !== 'string' || !OWNED_ID.test(ownedId)) return fail(400, 'INVALID_LAYOUT', '物品 id 不合法');
    const revision = body.revision as number;
    if (!Number.isInteger(revision) || revision < 0) return fail(400, 'INVALID_LAYOUT', 'revision 应为非负整数');
    const piece = owned.find((o) => o.id === ownedId);
    if (!piece) return fail(404, 'OWNED_ITEM_NOT_FOUND', '物品不存在');
    const item = catalogById.get(piece.itemId);
    if (piece.owner !== 'treasury' || item?.category !== 'decor' || item.decorSlot !== slot) {
      return fail(400, 'DECOR_SLOT_MISMATCH', '这件不是公司买下的、能用在这个位置的装修');
    }
    const gated = gateLayoutChange(decor.get(slot as DecorSlot)?.ownedId === ownedId, revision);
    if (gated) return gated;
    decor.set(slot as DecorSlot, { ownedId, itemId: item.id, assetKey: item.assetKey });
    return layoutAnswer(true);
  }

  function clearDecor(slot: string, search: URLSearchParams): Answer {
    if (!DECOR_SLOTS.includes(slot as DecorSlot)) return fail(400, 'INVALID_LAYOUT', '装修位置只能是 floor、wall、light、window');
    const revision = parseQueryRevision(search);
    if (revision === null) return fail(400, 'INVALID_LAYOUT', 'revision 应为非负整数');
    const gated = gateLayoutChange(!decor.has(slot as DecorSlot), revision);
    if (gated) return gated;
    decor.delete(slot as DecorSlot);
    return layoutAnswer(true);
  }

  /** Which world route a request is, read off WORLD_ROUTES (method and path template). */
  function route(method: string, url: URL, body: Record<string, unknown>): { name: FixtureRoute; run: () => Answer | Promise<Answer> } | null {
    for (const [name, spec] of Object.entries(WORLD_ROUTES) as Array<[FixtureRoute, { method: string; path: string }]>) {
      if (spec.method !== method) continue;
      const params = matchTemplate(spec.path, url.pathname);
      if (!params) continue;
      const run = (): Answer | Promise<Answer> => {
        switch (name) {
          case 'getWorld': return corrupt ? fail(503, 'WORLD_LEDGER_CORRUPT', '账本和余额对不上') : { status: 200, body: snapshot() };
          case 'updateWorldProfile': return updateWorld(body);
          case 'getCatalog': return { status: 200, body: clone(catalog) };
          case 'getLedger': return getLedger(url.searchParams);
          case 'purchase': return purchase(body);
          case 'equip': return equip(params.agentId, params.slot, body);
          case 'unequip': return unequip(params.agentId, params.slot);
          case 'updateMemberProfile': return updateMember(params.agentId, body);
          case 'placeFurniture': return import('./fixtureGrid.ts').then(({ roomTakes }) => place(params.ownedId, body, roomTakes));
          case 'putAwayFurniture': return putAway(params.ownedId, url.searchParams);
          case 'chooseDecor': return chooseDecor(params.slot, body);
          case 'clearDecor': return clearDecor(params.slot, url.searchParams);
          case 'markMilestonesSeen': return markSeen(body);
        }
      };
      return { name, run };
    }
    return null;
  }

  async function fetchImpl(path: string, init: RequestInit = {}): Promise<Response> {
    const method = (init.method ?? 'GET').toUpperCase();
    let body: Record<string, unknown> = {};
    if (typeof init.body === 'string' && init.body) {
      try {
        body = JSON.parse(init.body) as Record<string, unknown>;
      } catch {
        return json(400, { error: '请求体不是 JSON' });
      }
    }
    requests.push({ method, path, body });
    // Let callers observe their own "in flight" state, as with a real request.
    await Promise.resolve();
    if (unavailable === 404) return new Response('404 Not Found', { status: 404 });
    if (unavailable === 501) return json(501, { error: 'Not Implemented' });
    const url = new URL(path, 'http://127.0.0.1');
    const found = route(method, url, body);
    if (!found) return new Response('404 Not Found', { status: 404 });
    const index = failures.findIndex((f) => f.route === found.name);
    const failure = index >= 0 ? failures.splice(index, 1)[0] : null;
    if (failure?.when === 'before') throw new TypeError('Failed to fetch');
    const result = found.run();
    const answer = result instanceof Promise ? await result : result;
    if (failure?.when === 'after') throw new TypeError('Failed to fetch');
    return json(answer.status, answer.body);
  }

  function json(status: number, body: unknown) {
    return new Response(JSON.stringify(body), { status, headers: { 'Content-Type': 'application/json' } });
  }

  return {
    fetch: fetchImpl,
    subscribe(listener) {
      listeners.add(listener);
      return () => { listeners.delete(listener); };
    },
    emitted,
    flushEvents() {
      const out = queue.splice(0, queue.length);
      for (const event of out) for (const listener of [...listeners]) listener(clone(event));
      return out.length;
    },
    paySalaries,
    failNext(route, when) { failures.push({ route, when }); },
    setUnavailable(status) { unavailable = status; },
    setCorrupt(value) { corrupt = value; },
    setAgents(next) {
      agents = next;
      milestonesAfterChange();
    },
    snapshot,
    requests,
  };
}
