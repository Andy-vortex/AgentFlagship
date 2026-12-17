import { kernelFetch } from '../api/session';
import { usePreviewImage } from './LocalPreview';
import React, { useEffect, useState } from 'react';
import { AnimatePresence, motion } from 'framer-motion';
import { Check, Copy, FileText, Image as ImageIcon, X } from 'lucide-react';
import { useOfficeStore } from '../store/useOfficeStore';
import { SPRING_CONFIG, formatBytes } from '../utils/format';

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
  const [copied, setCopied] = useState(false);

  useEffect(() => {
    if (!attachment) {
      setFetchedText(null);
      return;
    }

    const handleEsc = (e: KeyboardEvent) => {
      if (e.key === 'Escape') setPreviewAttachment(null);
    };
    window.addEventListener('keydown', handleEsc);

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

    return () => window.removeEventListener('keydown', handleEsc);
  }, [attachment, setPreviewAttachment]);

  const handleCopyPath = async () => {
    if (!attachment?.localPath) return;
    await navigator.clipboard.writeText(attachment.localPath).catch(() => {});
    setCopied(true);
    window.setTimeout(() => setCopied(false), 1500);
  };

  return (
    <AnimatePresence>
      {attachment && (
        <motion.div
          initial={{ opacity: 0 }}
          animate={{ opacity: 1 }}
          exit={{ opacity: 0 }}
          onClick={() => setPreviewAttachment(null)}
          className="fixed inset-0 z-50 ao-frost-scrim flex items-center justify-center p-5"
        >
          <motion.div
            initial={{ scale: 0.96, opacity: 0 }}
            animate={{ scale: 1, opacity: 1 }}
            exit={{ scale: 0.96, opacity: 0 }}
            transition={SPRING_CONFIG}
            onClick={(e) => e.stopPropagation()}
            className="w-full max-w-3xl max-h-[85vh] bg-ao-surface border border-ao-hairline rounded-lg shadow-ao-modal flex flex-col overflow-hidden"
          >
            {/* 标题栏 */}
            <div className="px-4 py-2 border-b border-ao-hairline flex items-center justify-between gap-3">
              <div className="flex items-center gap-2 min-w-0">
                {attachment.kind === 'image' ? (
                  <ImageIcon className="w-3.5 h-3.5 text-ao-muted shrink-0" />
                ) : (
                  <FileText className="w-3.5 h-3.5 text-ao-muted shrink-0" />
                )}
                <span className="text-ao-body font-medium text-ao-primary truncate">
                  {attachment.originalName}
                </span>
                <span className="text-ao-caption text-ao-muted font-mono-tabular shrink-0">
                  {formatBytes(attachment.size)}
                </span>
              </div>

              <div className="flex items-center gap-2 shrink-0">
                {attachment.localPath && (
                  <button
                    type="button"
                    onClick={() => void handleCopyPath()}
                    className="h-6 px-2 rounded-md bg-ao-elevated border border-ao-hairline hover:border-ao-strong text-ao-caption text-ao-secondary hover:text-ao-primary flex items-center gap-1 font-mono-tabular cursor-pointer"
                  >
                    {copied ? (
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
              <div className="px-4 py-1 bg-ao-canvas border-b border-ao-hairline text-ao-caption text-ao-muted font-mono-tabular truncate">
                {attachment.localPath}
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
          </motion.div>
        </motion.div>
      )}
    </AnimatePresence>
  );
};
