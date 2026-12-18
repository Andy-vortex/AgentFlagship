import React, { useEffect, useState } from 'react';
import { KeyRound, ShieldCheck } from 'lucide-react';
import type { ExternalSourceId, ExternalSourceInfo } from '@agent-office/shared';
import { apiClient } from '../api/client';

/**
 * 读取其他工具配置前的逐项同意。默认全部不读取；勾选前先说明读哪个文件、取什么。
 */
export const ExternalSourcesPanel: React.FC<{ onChanged?: () => void }> = ({ onChanged }) => {
  const [sources, setSources] = useState<ExternalSourceInfo[] | null>(null);
  const [busy, setBusy] = useState<ExternalSourceId | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    apiClient.getExternalSources()
      .then((res) => setSources(res.sources))
      .catch((err: unknown) => setError(err instanceof Error ? err.message : String(err)));
  }, []);

  const toggle = async (source: ExternalSourceInfo, granted: boolean) => {
    setBusy(source.id);
    setError(null);
    try {
      const res = await apiClient.setExternalSourceConsent(source.id, granted);
      setSources(res.sources);
      onChanged?.();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(null);
    }
  };

  return (
    <div className="p-3.5 rounded-lg bg-ao-canvas border border-ao-hairline space-y-2.5" data-testid="external-sources-panel">
      <div className="text-ao-body font-medium text-ao-primary flex items-center gap-1.5">
        <ShieldCheck className="w-3.5 h-3.5 text-emerald-500" />
        <span>允许读取哪些工具的配置</span>
      </div>
      <p className="text-ao-caption text-ao-muted">
        默认一个都不读。勾选后，本应用才会打开下面列出的文件，只取写明的内容。取消勾选后不再读取；
        已经导入到服务商列表的条目会保留，因为它们已经是你在本应用里的设置，不需要可以在服务商列表里删除。
      </p>
      {error && <div className="text-ao-caption text-red-600 dark:text-red-400">{error}</div>}
      {!sources ? (
        <div className="text-ao-caption text-ao-muted">正在读取列表…</div>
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
                disabled={busy === source.id}
                onChange={(event) => void toggle(source, event.target.checked)}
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
          ))}
        </div>
      )}
    </div>
  );
};
