// How far the looks into internal copies and their deletions are (LOCAL_COPY_PROGRESS), by the id of the copy. Only of those
// somebody waits for: whoever asks for one begins with `forget`, since what was told of an earlier one says nothing any more.
import { create } from 'zustand';
import type { LocalCopyProgressEvent } from '@agent-office/shared';

export type CopyStep = Omit<LocalCopyProgressEvent, 'type' | 'id'>;

interface CopyProgressState {
  steps: Record<string, CopyStep>;
  receive(event: LocalCopyProgressEvent): void;
  forget(id: string): void;
}

export const useCopyProgress = create<CopyProgressState>(set => ({
  steps: {},
  receive: ({ id, step, files, total }) => set(s => ({ steps: { ...s.steps, [id]: { step, files, total } } })),
  forget: id => set(s => {
    const steps = { ...s.steps };
    delete steps[id];
    return { steps };
  }),
}));

/** The id of a copy by the name of its folder, which may be the one it has during a deletion. */
export const copyId = (name: string) => name.replace(/\.deleting$/, '');
