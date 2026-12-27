// Who sent a message that is not in the loaded part of the history, as far as a scheduled task did.
import { apiClient } from '../../api/client';

/** What the local service writes as the sender of such a message (crates/kernel/src/schedule/tick.rs). */
const PREFIX = '定时任务·';

const asked = new Set<string>();
const tasks = new Map<string, string>();
const listeners = new Set<() => void>();

export const senders = {
  subscribe(listener: () => void): () => void {
    listeners.add(listener);
    return () => { listeners.delete(listener); };
  },
  /** The name of the task that sent it; undefined: another sender, or not known. */
  taskOf: (id: string): string | undefined => tasks.get(id),
  ask(id: string): void {
    if (asked.has(id)) return;
    asked.add(id);
    apiClient.messageSender(id).then(({ messages }) => {
      const sender = messages?.find((m) => m.messageId === id)?.senderName;
      if (!sender?.startsWith(PREFIX)) return;
      tasks.set(id, sender.slice(PREFIX.length));
      listeners.forEach((listener) => listener());
    }, () => {
      // No answer: asked again when a card of it appears the next time.
      asked.delete(id);
    });
  },
};
