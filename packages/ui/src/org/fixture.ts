// Organization data for building and testing the organization UI. The kernel serves the same templates
// (crates/kernel/assets/org-presets.json, compared by test/org-migration.test.ts).
// The three templates follow ext-roles.md 3.2; grants a template does not mention are unrestricted.
import type {
  OrgDuties,
  OrgExportDocument,
  OrgGrants,
  OrgMember,
  OrgPosition,
  OrgPositionInput,
  OrgPresetCatalog,
  OrgSnapshot,
} from '@agent-office/shared';
import { ORG_EXPORT_FORMAT, ORG_PRESET_POSITION_IDS, ORG_UNRESTRICTED_GRANTS, ORG_USER_NODE } from '@agent-office/shared/org';

type PresetRoleKey = 'chairman' | 'gm' | 'director' | 'manager' | 'staff';

export function grants(patch: Partial<OrgGrants>): OrgGrants {
  return {
    ...ORG_UNRESTRICTED_GRANTS,
    roles: [...ORG_UNRESTRICTED_GRANTS.roles],
    writeScope: [],
    ...patch,
    ...(patch.roles ? { roles: [...patch.roles] } : {}),
    ...(patch.writeScope ? { writeScope: [...patch.writeScope] } : {}),
  };
}

export const PRESET_DUTIES: Record<PresetRoleKey, OrgDuties> = {
  chairman: {
    summary: '公司的最终决定人（默认就是你）',
    items: ['批准方案、授权命令和插件只能由你本人操作'],
    focusRoles: [],
    tags: ['决策'],
  },
  gm: {
    summary: '统筹全局，出方案并复核交付',
    items: ['把需求拆成任务并派给合适的成员', '复核每一轮交付，不通过就要求返工'],
    focusRoles: ['design', 'verify'],
    tags: ['统筹', '复核'],
  },
  director: {
    summary: '把关某一方向的设计与验证',
    items: ['负责方案设计和验收把关', '可以替总经理当主控'],
    focusRoles: ['design', 'verify'],
    tags: ['设计', '把关'],
  },
  manager: {
    summary: '接手本部门的具体任务',
    items: ['接手本部门的设计、实现、验证和文档任务'],
    focusRoles: ['implement', 'verify'],
    tags: ['骨干'],
  },
  staff: {
    summary: '按任务要求完成实现和文档',
    items: ['只改任务写明的文件', '完成后说明改了什么'],
    focusRoles: ['implement', 'docs'],
    tags: ['实现', '文档'],
  },
};

const PRESET_META: Record<PresetRoleKey, Pick<OrgPositionInput, 'id' | 'name' | 'rank' | 'badge' | 'payMultiplierPct' | 'sortOrder'>> = {
  chairman: { id: 'pos.chairman', name: '董事长', rank: 1, badge: 'gold', payMultiplierPct: 100, sortOrder: 0 },
  gm: { id: 'pos.gm', name: '总经理', rank: 2, badge: 'purple', payMultiplierPct: 100, sortOrder: 1 },
  director: { id: 'pos.director', name: '总监', rank: 3, badge: 'blue', payMultiplierPct: 100, sortOrder: 2 },
  manager: { id: 'pos.manager', name: '部门经理', rank: 4, badge: 'teal', payMultiplierPct: 100, sortOrder: 3 },
  staff: { id: 'pos.staff', name: '员工', rank: 5, badge: 'gray', payMultiplierPct: 100, sortOrder: 4 },
};

function cloneDuties(d: OrgDuties): OrgDuties {
  return {
    summary: d.summary,
    items: [...d.items],
    focusRoles: [...d.focusRoles],
    tags: [...d.tags],
  };
}

function presetPosition(key: PresetRoleKey, patch: Partial<OrgGrants>): OrgPositionInput {
  return {
    ...PRESET_META[key],
    grants: grants(patch),
    duties: cloneDuties(PRESET_DUTIES[key]),
  };
}

function makePresetDocument(doc: Omit<OrgExportDocument, 'format'>): OrgExportDocument {
  return {
    format: ORG_EXPORT_FORMAT,
    ...doc,
  };
}

const STANDARD_DEPARTMENTS = [
  { id: 'dept_0000000000000001', name: '前端部', sortOrder: 0 },
  { id: 'dept_0000000000000002', name: '后端部', sortOrder: 1 },
] as const;

const STANDARD_DOCUMENT: OrgExportDocument = makePresetDocument({
  rules: { subtreeDispatch: true, reviewerOutranks: false },
  positions: [
    presetPosition('chairman', {}),
    presetPosition('gm', { canWrite: false }),
    presetPosition('director', { roles: ['design', 'verify'] }),
    presetPosition('manager', { canSupervise: false, canReview: false, maxTasksPerRun: 4 }),
    presetPosition('staff', { canSupervise: false, canReview: false, roles: ['implement', 'docs'], maxAttempts: 4 }),
  ],
  departments: STANDARD_DEPARTMENTS.map((d) => ({ ...d })),
});

export const FIXTURE_ORG_PRESETS: OrgPresetCatalog = {
  presets: [
    {
      key: 'small',
      name: '小团队',
      summary: '适合 2–4 名成员：一位总经理当主控，其余都是员工',
      document: makePresetDocument({
        rules: { subtreeDispatch: false, reviewerOutranks: false },
        positions: [
          presetPosition('chairman', {}),
          presetPosition('gm', {}),
          presetPosition('staff', { canSupervise: false, canReview: false }),
        ],
        departments: [],
      }),
    },
    {
      key: 'standard',
      name: '标准公司',
      summary: '总经理统筹，总监把关，部门经理和员工分头干活',
      document: STANDARD_DOCUMENT,
    },
    {
      key: 'strict',
      name: '严格评审',
      summary: '员工只改白名单路径，复核人职级必须更高',
      document: makePresetDocument({
        rules: { subtreeDispatch: true, reviewerOutranks: true },
        positions: [
          presetPosition('chairman', {}),
          presetPosition('gm', { canWrite: false }),
          presetPosition('director', { roles: ['verify'] }),
          presetPosition('staff', {
            canSupervise: false,
            canReview: false,
            roles: ['implement', 'docs'],
            writeScope: ['src/', 'docs/', 'tests/'],
            mentionable: false,
            maxAttempts: 3,
            timeLimitSecs: 900,
          }),
        ],
        departments: [],
      }),
    },
  ],
};

function toPresetPosition(input: OrgPositionInput, now: number): OrgPosition {
  return {
    ...input,
    grants: grants(input.grants),
    duties: cloneDuties(input.duties),
    isPreset: true,
    badgeShape: (ORG_PRESET_POSITION_IDS as readonly string[]).indexOf(input.id),
    createdAt: now,
    updatedAt: now,
  };
}

export function createFixtureOrgSnapshot(options?: { enforced?: boolean; now?: number }): OrgSnapshot {
  const enforced = options?.enforced ?? false;
  const now = options?.now ?? 0;
  return {
    enforced,
    rules: { subtreeDispatch: false, reviewerOutranks: false },
    revision: 1,
    updatedAt: now,
    positions: STANDARD_DOCUMENT.positions.map((p) => toPresetPosition(p, now)),
    departments: [],
    members: [],
    diagnostics: [],
  };
}

const DEMO_NOW = 1000;
const DEMO_POSITIONS: OrgPosition[] = STANDARD_DOCUMENT.positions.map((p) => toPresetPosition(p, DEMO_NOW));
const DEMO_DEPARTMENTS = STANDARD_DEPARTMENTS.map((d) => ({
  ...d,
  createdAt: DEMO_NOW,
  updatedAt: DEMO_NOW,
}));

function buildDemoMember(spec: {
  agentId: string;
  positionId: string | null;
  departmentId: string | null;
  reportsTo: string | null;
  personalDuty?: string;
  limits?: OrgMember['limits'];
  known?: boolean;
}): OrgMember {
  const pos = spec.positionId ? DEMO_POSITIONS.find((p) => p.id === spec.positionId) ?? null : null;
  const dept = spec.departmentId ? DEMO_DEPARTMENTS.find((d) => d.id === spec.departmentId) ?? null : null;
  return {
    agentId: spec.agentId,
    positionId: spec.positionId,
    positionName: pos ? pos.name : null,
    rank: pos ? pos.rank : null,
    badge: pos ? pos.badge : null,
    badgeShape: pos ? pos.badgeShape : null,
    departmentId: spec.departmentId,
    departmentName: dept ? dept.name : null,
    reportsTo: spec.reportsTo,
    personalDuty: spec.personalDuty ?? '',
    limits: spec.limits ? { ...spec.limits } : {},
    known: spec.known ?? true,
    createdAt: DEMO_NOW,
    updatedAt: DEMO_NOW,
  };
}

export const FIXTURE_ORG_DEMO: OrgSnapshot = {
  enforced: true,
  rules: { ...STANDARD_DOCUMENT.rules },
  revision: 7,
  updatedAt: DEMO_NOW,
  positions: DEMO_POSITIONS,
  departments: DEMO_DEPARTMENTS,
  members: [
    buildDemoMember({ agentId: 'claude', positionId: 'pos.gm', departmentId: null, reportsTo: ORG_USER_NODE }),
    buildDemoMember({
      agentId: 'codex',
      positionId: 'pos.manager',
      departmentId: 'dept_0000000000000001',
      reportsTo: 'claude',
      personalDuty: '前端组件优先',
    }),
    buildDemoMember({
      agentId: 'gemini',
      positionId: 'pos.staff',
      departmentId: 'dept_0000000000000001',
      reportsTo: 'codex',
      limits: { maxTasksPerRun: 2 },
    }),
    buildDemoMember({
      agentId: 'opencode',
      positionId: 'pos.manager',
      departmentId: 'dept_0000000000000002',
      reportsTo: 'claude',
    }),
    buildDemoMember({
      agentId: 'aider',
      positionId: 'pos.staff',
      departmentId: 'dept_0000000000000002',
      reportsTo: 'opencode',
      known: false,
    }),
  ],
  diagnostics: [
    {
      code: 'NO_EXECUTOR_FOR_ROLE',
      severity: 'warn',
      message: '没有成员能接“设计”任务',
      role: 'design',
    },
  ],
};
