// A stand-in for GET/PUT /api/org and GET /api/org/presets, for tests and for screenshots of what the real
// kernel does not do yet (enforcing). It keeps the rules the UI depends on, in the kernel's order (crates/kernel/src/org/
// {store,routes}.rs): revision conflicts, what `enforced` needs (`mayEnforce`), salary multipliers, member views joined from positions, and the
// findings that follow from positions alone. Everything lives in memory.
import type { OrgDiagnostic, OrgDiagnosticCode, OrgGrants, OrgMember, OrgPosition, OrgSnapshot, OrgTaskRole, PutOrgRequest } from '@agent-office/shared';
import { assignBadgeShapes, ORG_DIAGNOSTIC_CODES, ORG_DIAGNOSTIC_SEVERITY, ORG_TASK_ROLES, ORG_UNRESTRICTED_GRANTS } from '@agent-office/shared/org';
import { contentsOf } from './contents.ts';
import { FIXTURE_ORG_DEMO, FIXTURE_ORG_PRESETS, createFixtureOrgSnapshot } from './fixture.ts';

/** fresh: as right after the upgrade (five preset positions, nobody assigned). demo: a staffed company, not enforced. */
export type FakeOrgMode = 'fresh' | 'demo';

export interface FakeOrg {
  fetch(path: string, init?: RequestInit): Promise<Response>;
  /** The stored organization, as GET would answer. */
  snapshot(): OrgSnapshot;
  /** Every request, "METHOD path". */
  calls: string[];
}

const ROLE_NAME: Record<OrgTaskRole, string> = { design: '设计', implement: '实现', verify: '验证', docs: '文档' };

const canon = (items: readonly string[]) => [...new Set(items)].sort();

/** Deterministic digest of an error-level finding (code + sorted involved object ids, no timestamps or display text). */
function findingDigest(code: OrgDiagnosticCode, agents: readonly string[], positions: readonly string[], sessions: readonly string[]): string {
  const text = JSON.stringify([code, canon(agents), canon(positions), canon(sessions)]);
  let h1 = 0x811c9dc5;
  let h2 = 0x9e3779b9;
  for (let i = 0; i < text.length; i++) {
    const c = text.charCodeAt(i);
    h1 = Math.imul(h1 ^ c, 0x01000193) >>> 0;
    h2 = Math.imul(h2 ^ (c + i), 0x85ebca6b) >>> 0;
  }
  return `${h1.toString(16).padStart(8, '0')}${h2.toString(16).padStart(8, '0')}`;
}

function diagnose(org: Pick<OrgSnapshot, 'positions' | 'members' | 'rules'>, agents: readonly string[], supervisors: readonly string[]): OrgDiagnostic[] {
  const positionIdOf = (id: string): string | null => org.members.find((m) => m.agentId === id)?.positionId ?? null;
  const position = (id: string): OrgPosition | undefined => {
    const held = positionIdOf(id);
    return held ? org.positions.find((p) => p.id === held) : undefined;
  };
  const positionsOf = (ids: readonly string[]) => ids.map(positionIdOf).filter((p): p is string => p !== null);
  const grantsOf = (id: string): OrgGrants => position(id)?.grants ?? ORG_UNRESTRICTED_GRANTS;
  const out: OrgDiagnostic[] = [];
  const add = (code: OrgDiagnostic['code'], message: string, extra: Partial<OrgDiagnostic> = {}) =>
    out.push({ code, severity: ORG_DIAGNOSTIC_SEVERITY[code], message, ...extra });
  const addError = (code: OrgDiagnostic['code'], message: string, involvedAgents: readonly string[], involvedSessions: readonly string[] = [], extra: Partial<OrgDiagnostic> = {}) =>
    add(code, message, { ...extra, digest: findingDigest(code, involvedAgents, positionsOf(involvedAgents), involvedSessions) });
  const leaders = agents.filter((id) => grantsOf(id).canSupervise);
  if (!leaders.length) addError('NO_SUPERVISOR_ELIGIBLE', '没有任何成员可以当主控，新需求会没人出方案。', agents);
  const barred = supervisors.map((id, i) => ({ id, sessionId: `fake-session-${i}` })).filter((s) => !grantsOf(s.id).canSupervise);
  if (barred.length) {
    const barredIds = canon(barred.map((s) => s.id));
    const sessionIds = barred.map((s) => s.sessionId);
    addError('CURRENT_SUPERVISOR_NOT_ELIGIBLE', `有 ${barred.length} 个对话的主控，职位不允许当主控。`, barredIds, sessionIds, { agentIds: barredIds, sessionIds });
  }
  const reviewers = leaders.filter((id) => grantsOf(id).canReview);
  if (!reviewers.length) addError('NO_REVIEWER_PATH', '没有成员能复核：所有任务都会停在“受阻，未合入”。', agents);
  for (const role of ORG_TASK_ROLES) {
    if (!agents.some((id) => grantsOf(id).roles.includes(role))) add('NO_EXECUTOR_FOR_ROLE', `没有成员能接“${ROLE_NAME[role]}”任务。`, { role });
  }
  if (org.rules.reviewerOutranks && reviewers.length) {
    const rank = (id: string) => position(id)?.rank ?? 9;
    const highest = Math.min(...reviewers.map(rank));
    const blocked = agents.filter((id) => !reviewers.includes(id) && rank(id) <= highest);
    if (blocked.length) {
      addError('REVIEWER_RANK_UNSATISFIABLE', '没有一位能复核的成员职级高过所有干活的人，复核会一直受阻。', [...reviewers, ...blocked]);
    }
  }
  return out;
}

/** Whether `finding` was there `before`, about the same members and sessions or more. */
const isKnown = (finding: OrgDiagnostic, before: readonly OrgDiagnostic[]) =>
  before.some((old) => old.code === finding.code
    && (finding.agentIds ?? []).every((id) => old.agentIds?.includes(id))
    && (finding.sessionIds ?? []).every((id) => old.sessionIds?.includes(id)));

function parseAcknowledge(raw: unknown): { ok: true; items: { code: OrgDiagnosticCode; digest: string | null }[] } | { ok: false; index: number; unknown?: boolean } {
  if (raw === undefined) return { ok: true, items: [] };
  if (!Array.isArray(raw)) return { ok: false, index: -1 };
  const items: { code: OrgDiagnosticCode; digest: string | null }[] = [];
  for (let i = 0; i < raw.length; i++) {
    const entry = raw[i];
    if (typeof entry === 'string') {
      if (!ORG_DIAGNOSTIC_CODES.includes(entry as OrgDiagnosticCode)) return { ok: false, index: i, unknown: true };
      items.push({ code: entry as OrgDiagnosticCode, digest: null });
    } else if (entry && typeof entry === 'object' && !Array.isArray(entry)) {
      const rec = entry as Record<string, unknown>;
      const keys = Object.keys(rec);
      if (typeof rec.code !== 'string' || keys.some((k) => k !== 'code' && k !== 'digest') || (rec.digest !== undefined && typeof rec.digest !== 'string')) {
        return { ok: false, index: i };
      }
      if (!ORG_DIAGNOSTIC_CODES.includes(rec.code as OrgDiagnosticCode)) return { ok: false, index: i, unknown: true };
      items.push({ code: rec.code as OrgDiagnosticCode, digest: rec.digest ? rec.digest : null });
    } else {
      return { ok: false, index: i };
    }
  }
  return { ok: true, items };
}

/** What `refusing` answers to every save, in the kernel's shape. */
export const FAKE_REFUSAL = { error: '应是项目里的文件夹，例如 src/ui/', code: 'INVALID_ORG', path: 'positions[1].grants.writeScope[0]' } as const;

export function createFakeOrg(options: { mode?: FakeOrgMode; refusing?: boolean; agents?: readonly string[]; now?: () => number;
  /** Whether positions are applied (ENFORCEABLE in the kernel); false: `enforced` never goes on and always reads false. Default true. */
  enforceable?: boolean;
  /** Who leads a session, one entry for each; read anew at every request. */
  supervisors?: readonly string[];
} = {}): FakeOrg {
  const agents = options.agents ?? ['claude', 'codex', 'gemini'];
  const now = options.now ?? (() => 2000);
  const enforceable = options.enforceable ?? true;
  const findings = (of: Pick<OrgSnapshot, 'positions' | 'members' | 'rules'>) => diagnose(of, agents, options.supervisors ?? []);
  const first = options.mode === 'demo' ? { ...structuredClone(FIXTURE_ORG_DEMO), enforced: false } : createFixtureOrgSnapshot();
  let org: OrgSnapshot = { ...first, diagnostics: findings(first) };
  const calls: string[] = [];
  const json = (status: number, body: unknown) =>
    new Response(JSON.stringify(body), { status, headers: { 'Content-Type': 'application/json' } });

  /** `may_enforce` in crates/kernel/src/org/routes.rs. */
  function mayEnforce(body: PutOrgRequest, acknowledge: readonly { code: OrgDiagnosticCode; digest: string | null }[], diagnostics: OrgDiagnostic[]): Response | null {
    if (!body.enforced) return null;
    const notReady = (error: string) => json(409, { error, code: 'ORG_NOT_READY', diagnostics });
    if (!enforceable) return notReady('这一版还不能让职位限制生效，没有保存');
    const accepted = (d: OrgDiagnostic) => !!d.digest && acknowledge.some((a) => a.code === d.code && a.digest === d.digest);
    const open = (list: readonly OrgDiagnostic[]) => list.some((d) => d.severity === 'error' && !accepted(d));
    if (org.enforced) {
      const before = findings(org);
      return open(diagnostics.filter((d) => !isKnown(d, before))) ? notReady('这样改会带来还没确认的严重问题，没有保存') : null;
    }
    if (contentsOf(org) !== contentsOf(body)) {
      return json(400, { error: '先保存其他改动，再单独让职位限制生效；套用模板或导入不会顺带打开它', code: 'INVALID_ORG', path: 'enforced' });
    }
    return open(diagnostics) ? notReady('体检还有没确认的问题') : null;
  }

  function put(body: PutOrgRequest): Response {
    if (options.refusing) return json(400, FAKE_REFUSAL);
    const parsedAck = parseAcknowledge(body.acknowledge);
    if (!parsedAck.ok) {
      const path = parsedAck.index < 0 ? 'acknowledge' : `acknowledge[${parsedAck.index}]`;
      return json(400, { error: parsedAck.unknown ? '没有这项体检' : '内容不完整、类型不对，或有不认识的项', code: 'INVALID_ORG', path });
    }
    if (!body.positions.length) return json(400, { error: '至少保留一个职位', code: 'INVALID_ORG', path: 'positions' });
    if (body.revision !== org.revision) return json(409, { error: '组织架构刚被改过', code: 'REVISION_CONFLICT' });
    const at = now();
    const shapes = assignBadgeShapes(new Map(org.positions.map((p) => [p.id, p.badgeShape])), body.positions.map((p) => p.id));
    const positions = body.positions.map((p): OrgPosition => {
      const old = org.positions.find((x) => x.id === p.id);
      return { ...p, isPreset: p.id.startsWith('pos.'), badgeShape: shapes.get(p.id)!, createdAt: old?.createdAt ?? at, updatedAt: at };
    });
    const departments = body.departments.map((d) => ({ ...d, createdAt: at, updatedAt: at }));
    const members = body.members.map((m): OrgMember => {
      const p = positions.find((x) => x.id === m.positionId) ?? null;
      return {
        ...m,
        positionName: p?.name ?? null, rank: p?.rank ?? null, badge: p?.badge ?? null, badgeShape: p?.badgeShape ?? null,
        departmentName: departments.find((d) => d.id === m.departmentId)?.name ?? null,
        known: agents.includes(m.agentId), createdAt: at, updatedAt: at,
      };
    });
    const diagnostics = findings({ positions, members, rules: body.rules });
    const refusal = mayEnforce(body, parsedAck.items, diagnostics);
    if (refusal) return refusal;
    // The kernel's guard (crates/kernel/src/org/pay.rs `confirmed`): the same position by id, or by name when its id is gone.
    const same = (p: { id: string; name: string }) => org.positions.find((x) => x.id === p.id)
      ?? org.positions.find((x) => x.name === p.name && !positions.some((n) => n.id === x.id));
    const payDifferences = positions.flatMap((p) => {
      const stored = same(p)?.payMultiplierPct ?? p.payMultiplierPct;
      return stored === p.payMultiplierPct ? [] : [{ positionId: p.id, name: p.name, stored, requested: p.payMultiplierPct }];
    });
    const said = body.payChanges ?? [];
    if (said.length !== payDifferences.length || !payDifferences.every((d) => said.some((c) => c.positionId === d.positionId && c.from === d.stored && c.to === d.requested))) {
      return json(409, { error: '有职位的工资系数会变，但没有逐行确认', code: 'ORG_PAY_NOT_CONFIRMED', payDifferences });
    }
    if (body.enforced === org.enforced && contentsOf(org) === contentsOf(body)) return json(200, org = { ...org, diagnostics });
    org = { enforced: body.enforced, rules: { ...body.rules }, revision: org.revision + 1, updatedAt: at, positions, departments, members, diagnostics };
    return json(200, org);
  }

  return {
    calls,
    snapshot: () => structuredClone(org),
    fetch(path, init) {
      const method = init?.method ?? 'GET';
      calls.push(`${method} ${path}`);
      if (path === '/api/org' && method === 'GET') return Promise.resolve(json(200, org = { ...org, diagnostics: findings(org) }));
      if (path === '/api/org' && method === 'PUT') return Promise.resolve(put(JSON.parse(String(init?.body)) as PutOrgRequest));
      if (path === '/api/org/presets' && method === 'GET') return Promise.resolve(json(200, FIXTURE_ORG_PRESETS));
      return Promise.resolve(json(404, { error: '接口不存在', code: 'NOT_FOUND' }));
    },
  };
}
