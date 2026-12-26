import { useOfficeStore } from './useOfficeStore';
import { useWorkbench } from './workbench';
import { folderName } from '../localFolder/model.ts';

/** Goes to the project's last conversation, or starts its first one. */
export async function openProject(path: string) {
  const store = useOfficeStore.getState();
  const project = useWorkbench.getState().board?.projects.find(p => p.path === path);
  const found = project?.lastSessionId ?? store.sessions.find(s => s.workspacePath === path)?.id;
  if (found) {
    if (found !== store.activeSession?.id) await store.switchSession(found);
  } else {
    await store.createSession({ workspacePath: path, title: folderName(path) + ' · 协同会话' });
  }
}
