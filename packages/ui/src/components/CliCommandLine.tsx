import React, { useEffect, useState } from 'react';
import { Check, Copy } from 'lucide-react';

/**
 * The install command (or, once installed, the program's path) on a CLI tool card in the settings: shown
 * whole, wrapping where it must, with a button that copies it. Nothing is cut off with 「…」.
 */
export const CliCommandLine: React.FC<{ text: string; toolName: string; kind: 'command' | 'path' }> = ({ text, toolName, kind }) => {
  const [copied, setCopied] = useState<'ok' | 'failed' | null>(null);
  useEffect(() => {
    if (!copied) return;
    const id = window.setTimeout(() => setCopied(null), 2000);
    return () => window.clearTimeout(id);
  }, [copied]);
  if (!text) return null;
  const what = kind === 'command' ? '安装命令' : '安装位置';
  const copy = () => {
    const clip = typeof navigator !== 'undefined' ? navigator.clipboard : undefined;
    if (!clip) {
      setCopied('failed');
      return;
    }
    clip.writeText(text).then(() => setCopied('ok'), () => setCopied('failed'));
  };
  return (
    <div className="pt-2 border-t border-ao-hairline flex items-start gap-2">
      <code className="flex-1 min-w-0 text-ao-body text-ao-muted font-mono-tabular whitespace-nowrap overflow-x-auto pb-0.5">{text}</code>
      <button
        type="button"
        onClick={copy}
        aria-label={`复制 ${toolName} 的${what}`}
        title={`复制${what}`}
        className="shrink-0 h-6 px-1.5 rounded-md flex items-center gap-1 text-ao-caption text-ao-secondary hover:text-ao-primary whitespace-nowrap cursor-pointer ao-btn"
      >
        {copied === 'ok' ? <Check className="w-3 h-3" aria-hidden="true" /> : <Copy className="w-3 h-3" aria-hidden="true" />}
        <span>{copied === 'ok' ? '已复制' : copied === 'failed' ? '复制不了，请手动选中' : '复制'}</span>
      </button>
      <span className="sr-only" role="status">{copied === 'ok' ? `已复制${what}` : copied === 'failed' ? '复制不了，请手动选中文字复制' : ''}</span>
    </div>
  );
};
