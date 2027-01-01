import { useEffect, useSyncExternalStore, type SetStateAction } from 'react';
import { apiClient } from '../api/client';
import { describeFailure, unansweredHeadline } from '../api/errors';
import type { PendingAttachmentItem } from '../components/ChatStreaming';

interface State {
  inputText: string;
  pendingAttachments: PendingAttachmentItem[];
  sending: boolean;
  ready: boolean;
  status: 'loading' | 'saved' | 'saving' | 'failed';
  error?: string;
}

function resolve<T>(update: SetStateAction<T>, before: T): T {
  return typeof update === 'function' ? (update as (x: T) => T)(before) : update;
}

// Each async upload, edit and send closes over one session, including when the composer unmounts.
class Slot {
  private state: State = { inputText: '', pendingAttachments: [], sending: false, ready: false, status: 'loading' };
  private listeners = new Set<() => void>();
  private reading = false;
  private revision = 0;
  private dirty = false;
  private writing = false;
  private timer?: ReturnType<typeof setTimeout>;
  readonly id: string;
  constructor(id: string) { this.id = id; }
  read = () => this.state;
  subscribe = (fn: () => void) => { this.listeners.add(fn); return () => { this.listeners.delete(fn); }; };
  private patch(change: Partial<State>) {
    this.state = { ...this.state, ...change };
    for (const fn of this.listeners) fn();
  }
  load = async () => {
    if (!this.id || this.reading || this.state.ready) return;
    this.reading = true;
    try {
      const draft = await apiClient.draft(this.id);
      this.revision = draft.revision;
      const restored = draft.attachments.filter(a => a.sessionId === this.id).map(attachment => ({
        localId: attachment.id, uploading: false, attachment, fileName: attachment.originalName, size: attachment.size,
      }));
      this.patch({ ready: true, status: 'saved', error: undefined, inputText: draft.text, pendingAttachments: restored });
    } catch (err) { this.fail('loadDraft', err); } finally { this.reading = false; }
  };
  private fail(action: 'loadDraft' | 'saveDraft', err: unknown) {
    const f = describeFailure(action, err);
    const error = f.unsure
      ? `${unansweredHeadline(f)}${action === 'saveDraft' ? '（不确定有没有存好）' : ''}`
      : f.headline;
    this.patch({ status: 'failed', error });
  }
  private edit(change: Partial<State>) {
    if (!this.state.ready) return;
    this.dirty = true;
    this.patch({ ...change, status: 'saving' });
    clearTimeout(this.timer);
    this.timer = setTimeout(this.flush, 180);
  }
  flush = async () => {
    clearTimeout(this.timer);
    if (!this.dirty || this.writing) return;
    this.writing = true;
    try {
      while (this.dirty) {
        this.dirty = false;
        const result = await apiClient.saveDraft(this.id, { text: this.state.inputText, revision: this.revision,
          attachmentIds: this.state.pendingAttachments.flatMap(i => i.attachment ? [i.attachment.id] : []) });
        this.revision = result.revision;
      }
      this.patch({ status: 'saved', error: undefined });
    } catch (err) { this.dirty = true; this.fail('saveDraft', err); } finally { this.writing = false; }
  };
  setInputText = (value: SetStateAction<string>) => this.edit({ inputText: resolve(value, this.state.inputText) });
  setPendingAttachments = (value: SetStateAction<PendingAttachmentItem[]>) =>
    this.edit({ pendingAttachments: resolve(value, this.state.pendingAttachments) });
  setSending = (sending: boolean) => this.patch({ sending });
  retry = () => { if (this.state.ready) void this.flush(); else void this.load(); };
  clearSent = (text: string, items: PendingAttachmentItem[]) => {
    // Edits made during an in-flight send belong to the next instruction.
    this.edit({ inputText: this.state.inputText === text ? '' : this.state.inputText,
      pendingAttachments: this.state.pendingAttachments.filter(i => !items.includes(i)) });
    void this.flush();
  };
  discard() {
    clearTimeout(this.timer);
    this.dirty = false;
    this.state.pendingAttachments.forEach(i => { if (i.previewObjectUrl) URL.revokeObjectURL(i.previewObjectUrl); });
  }
}
const slots = new Map<string,Slot>();
export function forgetDraft(id: string) { slots.get(id)?.discard(); slots.delete(id); }
export function useComposerDraft(id: string) {
  if (!slots.has(id)) slots.set(id, new Slot(id));
  const slot = slots.get(id)!;
  const state = useSyncExternalStore(slot.subscribe, slot.read);
  useEffect(() => {
    void slot.load();
    const flush = () => { void slot.flush(); };
    window.addEventListener('pagehide', flush);
    return () => { window.removeEventListener('pagehide', flush); flush(); };
  }, [slot]);
  return { ...state, setInputText: slot.setInputText, setPendingAttachments: slot.setPendingAttachments,
    setSending: slot.setSending, retry: slot.retry, clearSent: slot.clearSent };
}
