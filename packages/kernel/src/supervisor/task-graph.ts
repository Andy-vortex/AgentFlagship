import type { ProposedTask } from '@agent-office/shared';

const validId = (value: unknown) => typeof value === 'string' && /^[a-zA-Z0-9_-]{1,64}$/.test(value);
const roles = new Set(['design', 'implement', 'verify', 'docs']);
const validPath = (value: unknown) => typeof value === 'string' && value.length <= 400 && !/[\\:*?[\]\x00-\x1f]/.test(value) && value.split('/').every((part) => part && part !== '..' && part !== '.' && part.toLowerCase() !== '.git');
const overlaps = (a: string, b: string) => {
  const x = a.normalize().toLowerCase(), y = b.normalize().toLowerCase();
  return x === y || x.startsWith(`${y}/`) || y.startsWith(`${x}/`);
};

export function validateTaskGraph(tasks: ProposedTask[], options?: { strict?: boolean; fullPlan?: boolean }): ProposedTask[] {
  if (!Array.isArray(tasks) || tasks.length < 1 || tasks.length > (options?.fullPlan ? 120 : 12)) throw new Error('每轮方案必须包含 1–12 个子任务');
  const known = new Set<string>();
  const result = tasks.map((task) => {
    if (!task || !validId(task.id) || known.has(task.id)) throw new Error('任务 ID 无效或重复');
    known.add(task.id);
    if (typeof task.title !== 'string' || !task.title.trim() || typeof task.executionSpec !== 'string' || !task.executionSpec.trim()) throw new Error('任务缺少标题或执行规范');
    if (task.dependsOn !== undefined && (!Array.isArray(task.dependsOn) || !task.dependsOn.every(validId))) throw new Error('任务依赖格式无效');
    for (const scope of [task.targetFiles, task.writeScope]) {
      if (scope !== undefined && (!Array.isArray(scope) || scope.length > 64 || !scope.every(validPath))) throw new Error('任务文件范围无效');
    }
    if (task.role !== undefined && !roles.has(task.role)) throw new Error('任务角色无效');
    if ((task.role === 'verify' || task.role === 'design') && task.writeScope?.length) throw new Error('只读任务的写入范围必须为空');
    if (task.expectedArtifacts !== undefined && (!Array.isArray(task.expectedArtifacts) || task.expectedArtifacts.length > 24 || task.expectedArtifacts.some(value => typeof value !== 'string' || !value.trim() || value.length > 400))) throw new Error('预期产物无效');
    if (task.acceptanceCriteria !== undefined && (!Array.isArray(task.acceptanceCriteria) || task.acceptanceCriteria.length > 12 || task.acceptanceCriteria.some((c) => typeof c !== 'string' || !c.trim() || c.length > 1000))) throw new Error('任务验收标准无效');
    if (options?.strict && (!task.acceptanceCriteria?.length || !task.role || !Array.isArray(task.dependsOn) || !Array.isArray(task.writeScope) || ((task.role === 'implement' || task.role === 'docs') && !task.writeScope.length))) throw new Error('规划任务缺少角色、依赖、写入范围或验收标准');
    return { ...task, targetFiles: task.targetFiles ?? [], dependsOn: [...new Set(task.dependsOn ?? [])] };
  });
  const byId = new Map(result.map(t => [t.id, t]));
  const cache = new Map<string, Set<string>>();
  function closure(id: string, parents = new Set<string>()): Set<string> {
    const cached = cache.get(id);
    if (cached) return cached;
    if (parents.has(id)) throw new Error('任务依赖有循环');
    const task = byId.get(id);
    if (!task) throw new Error('任务依赖指向不存在的任务');
    const branch = new Set([...parents, id]);
    const all = new Set<string>();
    for (const dep of task.dependsOn) {
      all.add(dep);
      for (const ancestor of closure(dep, branch)) all.add(ancestor);
    }
    cache.set(id, all);
    return all;
  }
  result.forEach(t => closure(t.id));
  for (let i = 0; i < result.length; i++) {
    const t = result[i];
    for (const earlier of result.slice(0, i)) {
      const unsafe = t.writeScope === undefined || earlier.writeScope === undefined || t.writeScope.some(a => earlier.writeScope?.some(b => overlaps(a, b)));
      if (!unsafe || closure(t.id).has(earlier.id) || closure(earlier.id).has(t.id)) continue;
      if (options?.strict) throw new Error('无依赖的任务写入范围重叠');
      t.dependsOn.push(earlier.id);
      cache.clear();
    }
    const inherited = t.dependsOn.filter(dep => t.dependsOn.some(other => other !== dep && closure(other).has(dep)));
    t.dependsOn = t.dependsOn.filter(dep => !inherited.includes(dep));
  }
  return result;
}

export class ExecutionSlots {
  private readonly providers = new Set<string>();
  private readonly agents = new Set<string>();
  private readonly workspaces = new Map<string, number>();

  isBusy(agentId: string, providerId?: string): boolean {
    return this.agents.has(agentId) || (!!providerId && this.providers.has(providerId));
  }

  tryAcquire(workspace: string, agentId: string, limit = 3, providerId?: string): (() => void) | undefined {
    const count = this.workspaces.get(workspace) ?? 0;
    if (this.agents.size >= 6 || count >= Math.max(1, Math.min(6, Number.isFinite(limit) ? Math.trunc(limit) : 3)) || this.isBusy(agentId, providerId)) return undefined;
    this.agents.add(agentId);
    if (providerId) this.providers.add(providerId);
    this.workspaces.set(workspace, count + 1);
    let released = false;
    return () => {
      if (released) return;
      released = true;
      this.agents.delete(agentId);
      if (providerId) this.providers.delete(providerId);
      const remaining = (this.workspaces.get(workspace) ?? 1) - 1;
      if (remaining) this.workspaces.set(workspace, remaining);
      else this.workspaces.delete(workspace);
    };
  }
}

export type TaskRunState = 'pending' | 'running' | 'done' | 'failed';

export function waitForReadyTasks(tasks: readonly {id: string; dependsOn?: string[]}[], states: ReadonlyMap<string, string>): {ready: string[]; blocked: string[]} {
  const pending = tasks.filter(t => states.get(t.id) === 'pending');
  return {
    ready: pending.filter(t => (t.dependsOn ?? []).every(dep => states.get(dep) === 'done')).map(t => t.id),
    blocked: pending.filter(t => (t.dependsOn ?? []).some(dep => states.get(dep) === 'failed')).map(t => t.id),
  };
}
