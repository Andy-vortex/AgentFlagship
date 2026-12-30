/**
 * 余额查询：哪些服务商会被查、怎么告诉用户，以及设置页上那个开关的读写。
 * 真正的查询在内核（crates/kernel/src/providers/balance.rs、quota.rs 的 refresh_providers）。
 */

/** 内核会不会向这个地址的服务商查余额：只有 openrouter.ai 和它的子域名（与内核 balance::asks 同一规则）。 */
export function asksBalance(baseUrl: string): boolean {
  try {
    const host = new URL(baseUrl.trim()).hostname;
    return host === 'openrouter.ai' || host.endsWith('.openrouter.ai');
  } catch {
    return false;
  }
}

/** 填 Key 的地方的说明；这个地址不会被查时没有。开关还没读到时按开着说。 */
export function keyNotice(baseUrl: string, enabled: boolean | null): string | null {
  if (!asksBalance(baseUrl)) return null;
  return enabled === false
    ? '余额查询已关掉，不会用这个 Key 查询余额。'
    : '会用这个 Key 向该服务商（openrouter.ai）查询余额。有成员使用它时才查，不定时查；什么时候会查、怎么关掉，见下面的「自动查询 OpenRouter 余额」。';
}

export interface BalanceQueryApi {
  read(): Promise<{ enabled: boolean }>;
  save(enabled: boolean): Promise<{ enabled: boolean }>;
}

export interface BalanceQueryState {
  /** 还没读到，或保存没有结果又读不回来时为 null */
  enabled: boolean | null;
  busy: boolean;
  error: string | null;
}

export const INITIAL_BALANCE_QUERY: BalanceQueryState = { enabled: null, busy: true, error: null };

/** 读取和保存开关。只显示内核回答的值；保存失败时重新读一次，不猜它有没有生效。 */
export class BalanceQuerySwitch {
  private readonly api: BalanceQueryApi;
  private readonly onChange: (state: BalanceQueryState) => void;
  private current = INITIAL_BALANCE_QUERY;
  private disposed = false;

  constructor(api: BalanceQueryApi, onChange: (state: BalanceQueryState) => void) {
    this.api = api;
    this.onChange = onChange;
  }

  get state(): BalanceQueryState {
    return this.current;
  }

  dispose(): void {
    this.disposed = true;
  }

  private set(next: BalanceQueryState): void {
    if (this.disposed) return;
    this.current = next;
    this.onChange(next);
  }

  async load(): Promise<void> {
    this.set({ ...this.current, busy: true, error: null });
    await this.read();
  }

  /** `failed`：刚才要存成什么、为什么没有结果。读回来的正是要存的值，就是存上了，只是回答丢了。 */
  private async read(failed?: { wanted: boolean; why: string }): Promise<void> {
    try {
      const { enabled } = await this.api.read();
      this.set({ enabled, busy: false, error: failed && enabled !== failed.wanted ? `没有保存成功：${failed.why}` : null });
    } catch (err) {
      const why = err instanceof Error ? err.message : String(err);
      this.set({ enabled: null, busy: false, error: `读不到这个开关现在是开还是关：${why}` });
    }
  }

  async save(enabled: boolean): Promise<void> {
    if (this.current.busy) return;
    this.set({ ...this.current, busy: true, error: null });
    try {
      const saved = await this.api.save(enabled);
      this.set({ enabled: saved.enabled, busy: false, error: null });
    } catch (err) {
      await this.read({ wanted: enabled, why: err instanceof Error ? err.message : String(err) });
    }
  }
}
