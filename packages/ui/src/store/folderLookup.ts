import { apiClient } from '../api/client';
import { createFolderLookup } from '../utils/localFolderProject';

/** The one lookup of the app: the plan cards read it, the office WebSocket (useOfficeStore) tells it of changes. */
export const folderLookup = createFolderLookup((path, signal) => apiClient.inspectLocalFolder(path, signal));
