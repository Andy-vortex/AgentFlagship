import React, { useEffect, useRef, useState } from 'react';
import { KeyRound, ShieldCheck } from 'lucide-react';
import type { ExternalSourceId } from '@agent-office/shared';
import { apiClient } from '../api/client';
import { ExternalSourceList, initialSourceListState, type SourceListApi, type SourceListState } from './consentPanelState';

const defaultApi: SourceListApi = {
  list: () => apiClient.getExternalSources(),
  set: (id, granted) => apiClient.setExternalSourceConsent(id, granted),
};

export interface ExternalSourcesViewProps {
  state: SourceListState;
  onToggle: (id: ExternalSourceId, granted: boolean) => void;
  onRetry: () => void;
}

export const ExternalSourcesView: React.FC<ExternalSourcesViewProps> = ({ state, onToggle, onRetry }) => {
  const { sources, loading, error, busy } = state;
  return (
    <div className="p-3.5 rounded-lg bg-ao-canvas border border-ao-hairline space-y-2.5" data-testid="external-sources-panel">
      <div className="text-[12px] font-medium text-ao-primary flex items-center gap-1.5">
        <ShieldCheck className="w-3.5 h-3.5 text-emerald-500" />
        <span>允许读取哪些工具的配置</span>
      </div>
      <p className="text-[11px] text-ao-muted">
        默认一个都不读。勾选后，本应用才会打开下面列出的文件：读入整个文件，只取用写明的内容，其他内容不保存、不发送。取消勾选后不再读取；
        已经导入到服务商列表的条目会保留，因为它们已经是你在本应用里的设置，不需要可以在服务商列表里删除。
      </p>
      {error && <div role="alert" className="text-[11px] text-red-600 dark:text-red-400">{error}</div>}
      {!sources ? (
        loading ? (
          <div className="text-[11px] text-ao-muted">正在读取列表…</div>
        ) : (
          <button
            type="button"
            onClick={onRetry}
            className="h-6 px-2.5 rounded-md border border-ao-hairline text-[11px] text-ao-secondary hover:text-ao-primary cursor-pointer"
          >
            重新读取
          </button>
        )
      ) : (
        <div className="grid grid-cols-1 gap-2">
          {sources.map((source) => (
            <label
              key={source.id}
              className="p-2.5 rounded-md border border-ao-hairline bg-ao-surface flex items-start gap-2.5 cursor-pointer"
            >
              <input
                type="checkbox"
                checked={source.granted}
                disabled={busy.includes(source.id)}
                onChange={(event) => onToggle(source.id, event.target.checked)}
                className="mt-0.5 w-3.5 h-3.5 rounded accent-emerald-500"
                data-testid={`external-source-${source.id}`}
              />
              <span className="min-w-0 space-y-0.5">
                <span className="flex flex-wrap items-center gap-1.5 text-[12px]">
                  <span className="font-medium text-ao-primary">{source.name}</span>
                  {source.includesSecrets && (
                    <span className="px-1.5 py-0.5 rounded text-[10px] border border-amber-500/25 bg-amber-500/10 text-amber-700 dark:text-amber-300 inline-flex items-center gap-1">
                      <KeyRound className="w-3 h-3" />
                      含密钥
                    </span>
                  )}
                </span>
                <span className="block text-[11px] text-ao-secondary">{source.reads}</span>
                {source.paths.map((p) => (
                  <span key={p} className="block text-[10.5px] font-mono text-ao-muted break-all">{p}</span>
                ))}
              </span>
            </label>
          ))}
        </div>
      )}
    </div>
  );
};

/**
 * 读取其他工具配置前的逐项同意。默认全部不读取；勾选前先说明读哪个文件、取什么。
 */
export const ExternalSourcesPanel: React.FC<{ onChanged?: () => void; api?: SourceListApi }> = ({ onChanged, api = defaultApi }) => {
  const [state, setState] = useState<SourceListState>(initialSourceListState);
  const list = useRef<ExternalSourceList | null>(null);
  const changed = useRef(onChanged);
  changed.current = onChanged;

  useEffect(() => {
    const current = new ExternalSourceList(api, setState);
    list.current = current;
    void current.load();
    return () => current.dispose();
  }, [api]);

  const toggle = async (id: ExternalSourceId, granted: boolean) => {
    const current = list.current;
    if (!current) return;
    await current.toggle(id, granted);
    if (!current.state.error) changed.current?.();
  };

  return <ExternalSourcesView state={state} onToggle={(id, granted) => void toggle(id, granted)} onRetry={() => void list.current?.load()} />;
};
