import { useCallback } from 'react';
import { apiClient } from '../api/client';
import { explainAny } from '../api/errors';
import { useComposerDraft } from '../store/composerDraft';

// Files that did not make it, kept in memory so 「重传」 does not ask for them again. Dropped on success or removal.
const failedFiles = new Map<string, File>();

/** 把文件传到当前对话的草稿里；输入框和整列的拖放共用这一份。 */
export function useAttachmentUpload(sessionId: string | undefined) {
  const draft = useComposerDraft(sessionId ?? '');
  const { ready, setPendingAttachments } = draft;

  const send = useCallback(
    async (localId: string, file: File) => {
      if (!sessionId) return;
      try {
        const { attachment } = await apiClient.uploadAttachment(sessionId, file);
        failedFiles.delete(localId);
        setPendingAttachments((prev) => prev.map((i) => (i.localId === localId ? { ...i, uploading: false, error: undefined, attachment } : i)));
      } catch (err) {
        failedFiles.set(localId, file);
        // A short reason in Chinese (e.g. 「单个文件不能超过 20MB」 or 「连不上本机内核」), never a bare HTTP status.
        const error = explainAny(err).reason;
        setPendingAttachments((prev) => prev.map((i) => (i.localId === localId ? { ...i, uploading: false, error } : i)));
      }
    },
    [sessionId, setPendingAttachments],
  );

  const upload = useCallback(
    async (files: FileList | File[]) => {
      const list = Array.from(files);
      if (list.length === 0 || !sessionId || !ready) return;
      for (const file of list) {
        const localId = `${Date.now()}-${Math.random().toString(36).slice(2, 8)}`;
        const previewObjectUrl = file.type.startsWith('image/') ? URL.createObjectURL(file) : undefined;
        setPendingAttachments((prev) => [...prev, { localId, fileName: file.name, size: file.size, uploading: true, previewObjectUrl }]);
        await send(localId, file);
      }
    },
    [sessionId, ready, send, setPendingAttachments],
  );

  /** Whether 「重传」 can work: the file is still in memory (not after a reload). */
  const canRetry = useCallback((localId: string) => failedFiles.has(localId), []);

  const retry = useCallback(
    async (localId: string) => {
      const file = failedFiles.get(localId);
      if (!file || !ready) return;
      setPendingAttachments((prev) => prev.map((i) => (i.localId === localId ? { ...i, uploading: true, error: undefined } : i)));
      await send(localId, file);
    },
    [ready, send, setPendingAttachments],
  );

  const remove = useCallback(
    (localId: string) => {
      failedFiles.delete(localId);
      setPendingAttachments((prev) => {
        const target = prev.find((i) => i.localId === localId);
        if (target?.previewObjectUrl) URL.revokeObjectURL(target.previewObjectUrl);
        return prev.filter((i) => i.localId !== localId);
      });
    },
    [setPendingAttachments],
  );

  return { draft, upload, retry, canRetry, remove };
}
