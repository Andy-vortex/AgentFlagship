import { useMemo } from 'react';
import { useOfficeStore } from '../store/useOfficeStore';
import { deskSignals } from '../utils/deskSignals';

/**
 * What waits for the user in this conversation, for {@link threadNow} and {@link memberNow}. Without the kernel it is what
 * waited before that (`true`): whoever shows it then says so.
 */
export function useSignals(): ReturnType<typeof deskSignals> {
  const sessionId = useOfficeStore((s) => s.activeSession?.id);
  const messages = useOfficeStore((s) => s.messages);
  const threads = useOfficeStore((s) => s.threads);
  const deliveries = useOfficeStore((s) => s.deliveries);
  return useMemo(() => deskSignals(sessionId, messages, threads, deliveries, true), [sessionId, messages, threads, deliveries]);
}
