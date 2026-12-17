import React, { useState } from 'react';
import { Check, Copy, Download, Terminal } from 'lucide-react';
import type { CliStoreItem } from '@agent-office/shared';

/**
 * Install entry for one CLI card. Package-manager installs run only after the user confirms the exact
 * command; anything else (remote scripts, sudo) is shown for the user to run in their own terminal.
 * The kernel enforces the same rule.
 */
export const CliInstallButton: React.FC<{
  item: CliStoreItem;
  onInstall: (cliId: string) => void;
}> = ({ item, onInstall }) => {
  const [open, setOpen] = useState(false);
  const [copied, setCopied] = useState(false);
  const manual = item.installMode !== 'in-app';
  const progress = item.installProgress ?? 0;

  const handleCopy = () => {
    void navigator.clipboard?.writeText(item.installCommand).then(() => {
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1600);
    });
  };

  return (
    <div className="relative">
      <button
        type="button"
        data-testid={`cli-install-${item.id}`}
        aria-expanded={open}
        disabled={Boolean(item.installing)}
        onClick={() => setOpen((v) => !v)}
        className="h-6 px-2 rounded-md bg-ao-btn hover:bg-ao-btn-hover text-ao-btn-text text-ao-body font-medium inline-flex items-center gap-1 disabled:opacity-50 cursor-pointer"
      >
        {manual ? <Terminal className="w-2.5 h-2.5" /> : <Download className="w-2.5 h-2.5" />}
        <span>{item.installing ? `${progress}%` : manual ? '手动安装' : '安装'}</span>
      </button>

      {open && !item.installing && (
        <div
          data-testid="cli-install-panel"
          role="dialog"
          aria-label={`安装 ${item.displayName}`}
          onKeyDown={(e) => e.key === 'Escape' && setOpen(false)}
          className="absolute right-0 top-full mt-1 z-20 w-[300px] p-3 rounded-xl bg-ao-surface border border-ao-hairline shadow-ao-card space-y-2 text-ao-body text-ao-secondary"
        >
          <p className="leading-relaxed">
            {manual
              ? `${item.installNote ?? '这个工具需要手动安装'}，应用不会替你运行。请复制下面的命令，到你自己的终端里运行，装好后点「重新检测本机」。`
              : '确认后，应用会在本机运行下面这条命令来安装（最长等待 10 分钟）：'}
          </p>
          <div className="flex items-start gap-1 p-2 rounded-lg bg-ao-canvas border border-ao-hairline">
            <code className="flex-1 min-w-0 break-all text-ao-body font-mono-tabular text-ao-primary select-all">
              {item.installCommand}
            </code>
            <button
              type="button"
              data-testid="cli-install-copy"
              onClick={handleCopy}
              className="shrink-0 inline-flex items-center gap-1 text-ao-caption text-ao-secondary hover:text-ao-primary cursor-pointer"
            >
              {copied ? <Check className="w-2.5 h-2.5 text-emerald-500" /> : <Copy className="w-2.5 h-2.5" />}
              <span>{copied ? '已复制' : '复制'}</span>
            </button>
          </div>
          <div className="flex justify-end gap-1">
            <button
              type="button"
              data-testid="cli-install-cancel"
              onClick={() => setOpen(false)}
              className="h-6 px-2 rounded-md hover:bg-ao-hover text-ao-body text-ao-secondary hover:text-ao-primary cursor-pointer"
            >
              {manual ? '知道了' : '取消'}
            </button>
            {!manual && (
              <button
                type="button"
                data-testid="cli-install-confirm"
                onClick={() => {
                  setOpen(false);
                  onInstall(item.id);
                }}
                className="h-6 px-2 rounded-md bg-ao-btn hover:bg-ao-btn-hover text-ao-btn-text text-ao-body font-medium cursor-pointer"
              >
                确认安装
              </button>
            )}
          </div>
        </div>
      )}
    </div>
  );
};
