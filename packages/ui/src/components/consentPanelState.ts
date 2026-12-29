import type { ExternalSourceId, ExternalSourceInfo, WorkspaceCommandRequest } from '@agent-office/shared';
import { whyNot, type NotMeant } from './pressOrigin.ts';

function messageOf(err: unknown): string {
  return err instanceof Error ? err.message : String(err);
}

// ---------------------------------------------------------------------------
// 工作区命令列表
// ---------------------------------------------------------------------------

export interface CommandListState {
  /** 列表属于哪个工作区；切换后旧工作区的记录立刻清掉 */
  workspacePath: string;
  requests: WorkspaceCommandRequest[];
  loading: boolean;
  /** 读取列表失败；下一次读取成功即清掉 */
  loadError: string | null;
  /** 允许、不执行、撤销失败；下一次操作或切换工作区时清掉 */
  actionError: string | null;
  /** 上面这句话说的是哪一条记录 */
  actionOn: string | null;
  /** 正在处理的记录 */
  busy: string | null;
}

export interface CommandListApi {
  list(workspacePath: string): Promise<{ requests: WorkspaceCommandRequest[] }>;
  decide(id: string, decision: 'approve' | 'refuse', contentHash: string): Promise<unknown>;
  revoke(id: string): Promise<unknown>;
}

export function initialCommandListState(workspacePath: string): CommandListState {
  return { workspacePath, requests: [], loading: !!workspacePath, loadError: null, actionError: null, actionOn: null, busy: null };
}

/**
 * What the panel may show for `workspacePath`: the held state only if it belongs to that
 * workspace, otherwise an empty state for it. Deciding this while rendering means a workspace
 * switch never commits a frame with the previous workspace's commands and their buttons.
 */
export function visibleCommandListState(state: CommandListState, workspacePath: string): CommandListState {
  return state.workspacePath === workspacePath ? state : initialCommandListState(workspacePath);
}

/** 允许一组命令的按钮上写什么：几条一起批准时说清是全部，不只是眼前的几条。 */
export const approveWords = ({ commands }: WorkspaceCommandRequest): string => (commands.length > 1 ? `批准全部 ${commands.length} 条` : '允许执行');

/** 还有没看过的命令，按过一下以后，同一个按钮上写什么（secondPress.ts）：再按一下才算。 */
export const approveAnyway = ({ commands }: WorkspaceCommandRequest): string => (commands.length > 1 ? `仍然批准全部 ${commands.length} 条` : '没看完也允许执行');

/**
 * 读取和操作工作区命令列表。每次读取带序号，只采用最后一次发出的读取结果，
 * 所以切换工作区后迟到的旧结果不会把旧工作区的记录放回来。
 */
/** 已经显示着的各组留在原来的次序，新来的排在后面：新来的排到前面，会把别组的「允许执行」推到指针底下。 */
function inPlace(shown: WorkspaceCommandRequest[], read: WorkspaceCommandRequest[]): WorkspaceCommandRequest[] {
  const at = new Map(shown.map((request, index) => [request.id, index]));
  return [...read].sort((a, b) => (at.get(a.id) ?? shown.length) - (at.get(b.id) ?? shown.length));
}

export class WorkspaceCommandList {
  private readonly api: CommandListApi;
  private readonly onChange: (state: CommandListState) => void;
  private seq = 0;
  private current: CommandListState;

  constructor(api: CommandListApi, onChange: (state: CommandListState) => void, workspacePath: string) {
    this.api = api;
    this.onChange = onChange;
    this.current = initialCommandListState(workspacePath);
  }

  get state(): CommandListState {
    return this.current;
  }

  private disposed = false;
  /** actionError 说的是一下没有算数的按，不是一次失败：那一组没有了，这句话也就没有意义了。 */
  private notTaken = false;
  /** 上一次读到的列表里有哪几组 */
  private before: string[] = [];

  private set(next: Partial<CommandListState>): void {
    if (this.disposed) return;
    this.current = { ...this.current, ...next };
    this.onChange(this.current);
  }

  /** 不再采用任何进行中的结果（组件卸载或换了工作区时调用）。 */
  dispose(): void {
    this.disposed = true;
    this.seq++;
  }

  async load(workspacePath: string = this.current.workspacePath): Promise<void> {
    const seq = ++this.seq;
    if (workspacePath !== this.current.workspacePath) {
      this.set(initialCommandListState(workspacePath));
    } else {
      this.set({ loading: !!workspacePath });
    }
    if (!workspacePath) {
      this.set({ requests: [], loading: false, loadError: null });
      return;
    }
    try {
      const { requests } = await this.api.list(workspacePath);
      if (seq !== this.seq) return;
      const over = this.notTaken && !requests.some((request) => request.id === this.current.actionOn);
      this.before = this.current.requests.map((request) => request.id);
      this.set({ requests: inPlace(this.current.requests, requests), loading: false, loadError: null, ...(over && { actionError: null, actionOn: null }) });
    } catch (err) {
      if (seq === this.seq) this.set({ loading: false, loadError: messageOf(err) });
    }
  }

  /** 点到了「允许执行」或「撤销」，但不是冲着它去的（pressOrigin.ts）：什么都不做，说清为什么不算、怎么点才算。 */
  notMeant(request: WorkspaceCommandRequest, action: 'approve' | 'revoke', why: NotMeant, button = action === 'approve' ? approveWords(request) : '撤销'): void {
    this.notTaken = true;
    this.set({ actionOn: request.id, actionError: whyNot(why, action === 'approve' ? '没有允许' : '没有撤销', '命令', button) });
  }

  /** 按过一下、还在等第二下的那一组，已经不是当时的样子：回到第一步，说在顶替它的那一组下面。 */
  changed(was: WorkspaceCommandRequest): void {
    const { requests } = this.current, text = (request: WorkspaceCommandRequest) => JSON.stringify(request.commands);
    const now = requests.find((request) => request.id === was.id) ?? requests.find((request) => request.source === was.source && !this.before.includes(request.id));
    if (now && now.status !== 'approved' && text(now) !== text(was)) this.notMeant(now, 'approve', 'changed');
    else if (this.notTaken) this.set({ actionOn: null, actionError: null });
  }

  async act(request: WorkspaceCommandRequest, action: 'approve' | 'refuse' | 'revoke'): Promise<void> {
    if (this.current.busy !== null) return; // one at a time, also before the buttons are drawn as disabled
    const workspacePath = this.current.workspacePath;
    this.notTaken = false;
    this.set({ busy: request.id, actionOn: request.id, actionError: null });
    try {
      if (action === 'revoke') await this.api.revoke(request.id);
      else await this.api.decide(request.id, action, request.contentHash);
    } catch (err) {
      if (workspacePath === this.current.workspacePath) this.set({ actionError: messageOf(err) });
    } finally {
      if (this.current.busy === request.id) this.set({ busy: null });
    }
    if (workspacePath === this.current.workspacePath) await this.load();
  }
}

// ---------------------------------------------------------------------------
// 其他工具的配置来源
// ---------------------------------------------------------------------------

export interface SourceListState {
  /** 还没成功读到过列表时为 null */
  sources: ExternalSourceInfo[] | null;
  loading: boolean;
  error: string | null;
  busy: ExternalSourceId[];
  /** 点了某一项但没有算数，说在那一项下面；下一次勾选时清掉 */
  notTaken: { on: ExternalSourceId; text: string } | null;
}

export interface SourceListApi {
  list(): Promise<{ sources: ExternalSourceInfo[] }>;
  set(id: ExternalSourceId, granted: boolean): Promise<{ sources: ExternalSourceInfo[] }>;
}

export function initialSourceListState(): SourceListState {
  return { sources: null, loading: true, error: null, busy: [], notTaken: null };
}

/**
 * 读取和勾选来源。每个请求的回应都是整张表；几个请求交错时，先回来的回应可能比后回来的新，
 * 所以只有在没有别的请求还在进行时才采用回应；交错过就在全部结束后重新读一次。
 */
export class ExternalSourceList {
  private readonly api: SourceListApi;
  private readonly onChange: (state: SourceListState) => void;
  private current = initialSourceListState();
  private inFlight = 0;
  private overlapped = false;
  private disposed = false;

  constructor(api: SourceListApi, onChange: (state: SourceListState) => void) {
    this.api = api;
    this.onChange = onChange;
  }

  get state(): SourceListState {
    return this.current;
  }

  private set(next: Partial<SourceListState>): void {
    if (this.disposed) return;
    this.current = { ...this.current, ...next };
    this.onChange(this.current);
  }

  dispose(): void {
    this.disposed = true;
  }

  private begin(): void {
    if (this.inFlight > 0) this.overlapped = true;
    this.inFlight++;
  }

  /** 一个请求结束。返回 true 表示调用方可以采用它的回应。 */
  private end(): boolean {
    this.inFlight--;
    if (this.inFlight > 0) return false;
    if (this.overlapped) {
      this.overlapped = false;
      void this.load();
      return false;
    }
    return true;
  }

  async load(): Promise<void> {
    this.begin();
    this.set({ loading: true });
    let result: { sources: ExternalSourceInfo[] } | null = null;
    let error: string | null = null;
    try {
      result = await this.api.list();
    } catch (err) {
      error = messageOf(err);
    }
    if (this.end()) {
      this.set(result ? { sources: result.sources, loading: false, error: null } : { loading: false, error });
    } else if (error) {
      this.set({ error });
    }
  }

  /** 点到了某一项，但不是冲着它去的（pressOrigin.ts）：不勾选，说清怎么点才算。 */
  notMeant(source: ExternalSourceInfo, why: NotMeant): void {
    this.set({ notTaken: { on: source.id, text: whyNot(why, '没有勾选', '这一项', source.name) } });
  }

  async toggle(id: ExternalSourceId, granted: boolean): Promise<void> {
    this.begin();
    this.set({ busy: [...this.current.busy, id], error: null, notTaken: null });
    let result: { sources: ExternalSourceInfo[] } | null = null;
    let error: string | null = null;
    try {
      result = await this.api.set(id, granted);
    } catch (err) {
      error = messageOf(err);
    }
    const busy = this.current.busy.filter((b) => b !== id);
    if (this.end() && result) this.set({ sources: result.sources, busy, loading: false });
    else this.set({ busy });
    if (error) this.set({ error });
  }
}
