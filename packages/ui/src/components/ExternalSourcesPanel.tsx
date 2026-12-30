import React, { useEffect, useRef, useState } from 'react';
import { KeyRound, ShieldCheck } from 'lucide-react';
import type { ExternalSourceId, ExternalSourceInfo } from '@agent-office/shared';
import { apiClient } from '../api/client';
import { ExternalSourceList, initialSourceListState, type SourceListApi, type SourceListState } from './consentPanelState';
import { labelAgreesTo, type NotMeant } from './pressOrigin.ts';

const defaultApi: SourceListApi = {
  list: () => apiClient.getExternalSources(),
  set: (id, granted) => apiClient.setExternalSourceConsent(id, granted),
};

export interface ExternalSourcesViewProps {
  state: SourceListState;
  onToggle: (id: ExternalSourceId, granted: boolean) => void;
  onRetry: () => void;
  /** 点在一项上，但那一下不是冲着它去的（pressOrigin.ts） */
  onNotMeant: (source: ExternalSourceInfo, why: NotMeant) => void;
}

export const ExternalSourcesView: React.FC<ExternalSourcesViewProps> = ({ state, onToggle, onRetry, onNotMeant }) => {
  const { sources, loading, error, busy, notTaken } = state;
  return (
    <div className="p-3.5 rounded-lg bg-ao-canvas border border-ao-hairline space-y-2.5" data-testid="external-sources-panel">
      <div className="text-ao-body font-medium text-ao-primary flex items-center gap-1.5">
        <ShieldCheck className="w-3.5 h-3.5 text-emerald-500" />
        <span>允许读取哪些工具的配置</span>
      </div>
      <p className="text-ao-caption text-ao-muted">
        默认一个都不读。勾选后，本应用才会打开下面列出的文件：读入整个文件，只取用写明的内容，其他内容不保存、不发送。取消勾选后不再读取；
        已经导入到服务商列表的条目会保留，因为它们已经是你在本应用里的设置，不需要可以在服务商列表里删除。
      </p>
      {error && <div role="alert" className="text-ao-caption text-red-600 dark:text-red-400">{error}</div>}
      {!sources ? (
        loading ? (
          <div className="text-ao-caption text-ao-muted">正在读取列表…</div>
        ) : (
          <button
            type="button"
            onClick={onRetry}
            className="h-6 px-2.5 rounded-md border border-ao-hairline text-ao-caption text-ao-secondary hover:text-ao-primary cursor-pointer"
          >
            重新读取
          </button>
        )
      ) : (
        <div className="grid grid-cols-1 gap-2">
          {sources.map((source) => (
            <div key={source.id} role="group" aria-label={source.name} data-focus-place>
              <label
                className="p-2.5 rounded-md border border-ao-hairline bg-ao-surface flex items-start gap-2.5 cursor-pointer"
                // 勾选就是同意读那个文件；取消勾选只是不再读，随时能勾回来，不必守。
                {...(!source.granted && !busy.includes(source.id)
                  ? labelAgreesTo(`source ${source.id}`, () => onToggle(source.id, true), (why) => onNotMeant(source, why))
                  : {})}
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
                  <span className="flex flex-wrap items-center gap-1.5 text-ao-body">
                    <span className="font-medium text-ao-primary">{source.name}</span>
                    {source.includesSecrets && (
                      <span className="px-1.5 py-0.5 rounded text-ao-caption border border-amber-500/25 bg-amber-500/10 text-amber-700 dark:text-amber-300 inline-flex items-center gap-1">
                        <KeyRound className="w-3 h-3" />
                        含密钥
                      </span>
                    )}
                  </span>
                  <span className="block text-ao-caption text-ao-secondary">{source.reads}</span>
                  {source.paths.map((p) => (
                    <span key={p} className="block text-ao-caption font-mono text-ao-muted break-all">{p}</span>
                  ))}
                </span>
              </label>
              {notTaken?.on === source.id && <div role="alert" className="mt-1 text-ao-caption text-red-600 dark:text-red-400">{notTaken.text}</div>}
            </div>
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
    if (!current.state.error) onChanged?.();
  };

  return (
    <ExternalSourcesView
      state={state}
      onToggle={(id, granted) => void toggle(id, granted)}
      onRetry={() => void list.current?.load()}
      onNotMeant={(source, why) => list.current?.notMeant(source, why)}
    />
  );
};
