import { apiClient } from '../api/client';
import { openProject } from '../store/openProject';
import { createLocalFolderStore } from './store.ts';

/** The app's one store of local folder projects. */
export const useLocalFolders = createLocalFolderStore(apiClient.localProjects, path => openProject(path));
