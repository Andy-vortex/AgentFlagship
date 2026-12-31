import React, { useEffect, useRef, useState } from 'react';
import { apiClient } from '../api/client';
import {
  BalanceQuerySwitch,
  INITIAL_BALANCE_QUERY,
  type BalanceQueryApi,
  type BalanceQueryState,
} from '../utils/balanceQuery.ts';

const kernelApi: BalanceQueryApi = {
  read: () => apiClient.getBalanceQuery(),
  save: (enabled) => apiClient.setBalanceQuery(enabled),
};

/** 开关的状态和操作；ProvidersTab 用一份，填 Key 处的说明和开关说的才一致。 */
export function useBalanceQuery(): { state: BalanceQueryState; save: (enabled: boolean) => void; reload: () => void } {
  const [state, setState] = useState(INITIAL_BALANCE_QUERY);
  const control = useRef<BalanceQuerySwitch | null>(null);
  useEffect(() => {
    const current = new BalanceQuerySwitch(kernelApi, setState);
    control.current = current;
    void current.load();
    return () => current.dispose();
  }, []);
  return {
    state,
    save: (enabled) => void control.current?.save(enabled),
    reload: () => void control.current?.load(),
  };
}

/** 「自动查询 OpenRouter 余额」：说明发给谁、什么时候发，并能关掉。 */
export const BalanceQuerySetting: React.FC<{
  state: BalanceQueryState;
  onChange: (enabled: boolean) => void;
  onRetry: () => void;
}> = ({ state, onChange, onRetry }) => {
  const { enabled, busy, error } = state;
  return (
    <div className="p-3 rounded-xl bg-ao-canvas border border-ao-hairline space-y-1.5" data-testid="balance-query">
      {enabled === null ? (
        <div className="flex items-center justify-between gap-2">
          <span className="text-ao-body font-medium text-ao-primary">自动查询 OpenRouter 余额</span>
          {busy ? (
            <span className="text-ao-caption text-ao-muted">正在读取…</span>
          ) : (
            <button type="button" onClick={onRetry} className="h-6 px-2 rounded-md text-ao-body text-ao-primary cursor-pointer ao-btn">
              重新读取
            </button>
          )}
        </div>
      ) : (
        <label className="flex items-center gap-2 cursor-pointer">
          <input
            type="checkbox"
            checked={enabled}
            aria-disabled={busy}
            aria-describedby="balance-query-about"
            onChange={(e) => onChange(e.target.checked)}
            className="w-3 h-3 rounded accent-sky-500 cursor-pointer"
          />
          <span className="text-ao-body font-medium text-ao-primary">自动查询 OpenRouter 余额</span>
          <span className="ml-auto text-ao-caption text-ao-secondary">{busy ? '正在保存…' : enabled ? '开着' : '已关掉'}</span>
        </label>
      )}
      <p id="balance-query-about" className="text-ao-caption text-ao-muted">
        开着时，会用你填的 OpenRouter Key 向 openrouter.ai 查询这个 Key 还剩多少额度，用来判断成员的额度是不是用完了。
        只查有成员使用的服务商，不定时查：启动应用、保存或删除服务商、添加或修改成员、导入中转、重新检测本机工具、刷新额度、打开这个开关时，各查一次。
        关掉后不再查询，已经查到的余额也会清掉。其他服务商不查余额。
      </p>
      {error && <div role="alert" className="text-ao-caption text-red-600 dark:text-red-400">{error}</div>}
    </div>
  );
};
