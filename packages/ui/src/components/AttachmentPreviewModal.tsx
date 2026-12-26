import { kernelFetch } from '../api/session';
import { usePreviewImage } from './LocalPreview';
import React, { useEffect, useId, useRef, useState } from 'react';
import { Check, Copy, FileText, Image as ImageIcon, X } from 'lucide-react';
import { useOfficeStore } from '../store/useOfficeStore';
import { formatBytes } from '../utils/format';
import { Dialog } from './Dialog';
import { FormFailure } from './FormFailure';

/**
 * 多模态附件居中预览模态框
 * 支持图片高清预览与文档/代码片段文本内容预览
 */
export const AttachmentPreviewModal: React.FC = () => {
  const attachment = useOfficeStore((s) => s.previewAttachment);
  const image = usePreviewImage(attachment?.kind === 'image' ? attachment.url : null);
  const setPreviewAttachment = useOfficeStore((s) => s.setPreviewAttachment);

  const [fetchedText, setFetchedText] = useState<string | null>(null);
  const [loadingText, setLoadingText] = useState(false);
  // Of one attachment: the next one shown was not copied yet.
  const [copy, setCopy] = useState<{ of: string; went: 'ok' | 'failed' } | null>(null);
  const copied = copy?.of === attachment?.id ? copy?.went : undefined;
  const pathRef = useRef<HTMLDivElement>(null);
  const titleId = useId();

  useEffect(() => {
    if (copied === 'failed' && pathRef.current) window.getSelection?.()?.selectAllChildren(pathRef.current);
    if (copied !== 'ok') return;
    const id = window.setTimeout(() => setCopy(null), 1500);
    return () => window.clearTimeout(id);
  }, [copied]);

  useEffect(() => {
    if (!attachment) {
      setFetchedText(null);
      return;
    }

    if (attachment.kind !== 'image') {
      if (attachment.previewText) {
        setFetchedText(attachment.previewText);
      } else if (attachment.url) {
        setLoadingText(true);
        kernelFetch(attachment.url)
          .then((res) => (res.ok ? res.text() : Promise.reject(new Error('读取失败'))))
          .then((txt) => setFetchedText(txt))
          .catch(() => setFetchedText('无法读取该文档预览文本，但 CLI 主控可直接访问本机路径。'))
          .finally(() => setLoadingText(false));
      }
    }
  }, [attachment]);

  const handleCopyPath = async () => {
    if (!attachment?.localPath) return;
    const of = attachment.id;
    setCopy(null);
    try {
      await navigator.clipboard.writeText(attachment.localPath);
      setCopy({ of, went: 'ok' });
    } catch {
      // No clipboard, or no permission: the path below is shown whole and selected instead.
      setCopy({ of, went: 'failed' });
    }
  };

  return (
    <Dialog
      open={!!attachment}
      onClose={() => setPreviewAttachment(null)}
      labelledBy={titleId}
      testId="attachment-preview"
      className="w-full max-w-3xl max-h-[85vh] bg-ao-surface border border-ao-hairline rounded-lg shadow-ao-modal flex flex-col overflow-hidden"
    >
      {attachment && (
          <>
            {/* 标题栏 */}
            <div className="px-4 py-2 border-b border-ao-hairline flex items-center justify-between gap-3">
              <div className="flex items-center gap-2 min-w-0">
                {attachment.kind === 'image' ? (
                  <ImageIcon className="w-3.5 h-3.5 text-ao-muted shrink-0" />
                ) : (
                  <FileText className="w-3.5 h-3.5 text-ao-muted shrink-0" />
                )}
                <h2 id={titleId} className="text-ao-body font-medium text-ao-primary truncate">
                  <span className="sr-only">附件预览：</span>
                  {attachment.originalName}
                </h2>
                <span className="text-ao-caption text-ao-muted font-mono-tabular shrink-0">
                  {formatBytes(attachment.size)}
                </span>
              </div>

              <div className="flex items-center gap-2 shrink-0">
                {attachment.localPath && (
                  <button
                    type="button"
                    onClick={() => void handleCopyPath()}
                    className="h-6 px-2 rounded-md text-ao-caption text-ao-secondary hover:text-ao-primary flex items-center gap-1 font-mono-tabular cursor-pointer ao-btn"
                  >
                    {copied === 'ok' ? (
                      <>
                        <Check className="w-2.5 h-2.5 text-emerald-500" />
                        <span>已复制路径</span>
                      </>
                    ) : (
                      <>
                        <Copy className="w-2.5 h-2.5" />
                        <span>复制本机路径</span>
                      </>
                    )}
                  </button>
                )}
                <button
                  type="button"
                  aria-label="关闭附件预览"
                  onClick={() => setPreviewAttachment(null)}
                  className="p-1 rounded-md text-ao-muted hover:text-ao-primary hover:bg-ao-hover cursor-pointer"
                >
                  <X className="w-3.5 h-3.5" />
                </button>
              </div>
            </div>

            {/* 本机绝对路径展示条 */}
            {attachment.localPath && (
              <div className="px-4 py-1 bg-ao-canvas border-b border-ao-hairline text-ao-caption">
                <div
                  ref={pathRef}
                  data-testid="attachment-path"
                  title={attachment.localPath}
                  className={`font-mono-tabular select-text ${copied === 'failed' ? 'text-ao-primary break-all' : 'text-ao-muted truncate'}`}
                >
                  {attachment.localPath}
                </div>
                {/* The browser gives no reason worth unfolding: hence no detail. */}
                {copied === 'failed' && (
                  <FormFailure
                    detail={null}
                    testId="attachment-copy-failed"
                    headline="没有复制成功"
                    hint="上面是完整的路径，已经选中：按 Ctrl+C（Mac 上是 ⌘C）复制，或自己选中再复制。"
                    className="my-1"
                  />
                )}
                <span role="status" className="sr-only">{copied === 'ok' ? '已复制路径' : ''}</span>
              </div>
            )}

            {/* 内容区 */}
            <div className="flex-1 overflow-auto p-4 bg-ao-canvas flex items-center justify-center">
              {attachment.kind === 'image' ? (
                <img
                  src={image || undefined}
                  alt={attachment.originalName}
                  className="max-w-full max-h-[65vh] object-contain rounded border border-ao-hairline"
                />
              ) : loadingText ? (
                <div className="text-ao-body text-ao-muted font-mono-tabular py-11">
                  正在读取文档内容...
                </div>
              ) : (
                <pre className="w-full h-full max-h-[65vh] overflow-auto text-ao-body leading-relaxed text-ao-secondary font-mono-tabular whitespace-pre-wrap break-words bg-ao-surface p-4 rounded-md border border-ao-hairline">
                  {fetchedText || '无可用预览内容'}
                </pre>
              )}
            </div>
          </>
      )}
    </Dialog>
  );
};
