import { useCallback } from 'react';
import { apiClient } from '../api/client';
import { useComposerDraft } from '../store/composerDraft';

/** 把文件传到当前对话的草稿里；输入框和整列的拖放共用这一份。 */
export function useAttachmentUpload(sessionId: string | undefined) {
  const draft = useComposerDraft(sessionId ?? '');
  const { ready, setPendingAttachments } = draft;

  const upload = useCallback(
    async (files: FileList | File[]) => {
      const list = Array.from(files);
      if (list.length === 0 || !sessionId || !ready) return;
      for (const file of list) {
        const localId = `${Date.now()}-${Math.random().toString(36).slice(2, 8)}`;
        const previewObjectUrl = file.type.startsWith('image/') ? URL.createObjectURL(file) : undefined;
        setPendingAttachments((prev) => [...prev, { localId, fileName: file.name, size: file.size, uploading: true, previewObjectUrl }]);
        try {
          const { attachment } = await apiClient.uploadAttachment(sessionId, file);
          setPendingAttachments((prev) => prev.map((i) => (i.localId === localId ? { ...i, uploading: false, attachment } : i)));
        } catch (err) {
          const error = err instanceof Error ? err.message : '上传失败';
          setPendingAttachments((prev) => prev.map((i) => (i.localId === localId ? { ...i, uploading: false, error } : i)));
        }
      }
    },
    [sessionId, ready, setPendingAttachments],
  );

  const remove = useCallback(
    (localId: string) => {
      setPendingAttachments((prev) => {
        const target = prev.find((i) => i.localId === localId);
        if (target?.previewObjectUrl) URL.revokeObjectURL(target.previewObjectUrl);
        return prev.filter((i) => i.localId !== localId);
      });
    },
    [setPendingAttachments],
  );

  return { draft, upload, remove };
}
