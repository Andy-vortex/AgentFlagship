import type {
  AnswerLocalProjectRequest, CreateLocalProjectRequest, LocalFolderInspection, LocalProjectDetail, LocalProjectResponse, LocalProjectsResponse,
  UpdateLocalProjectRequest,
} from '@agent-office/shared';

/** The nine routes of `LOCAL_PROJECT_ROUTES`; the real one is `apiClient.localProjects`. */
export interface LocalFolderApi {
  inspect(path: string): Promise<LocalFolderInspection>;
  list(): Promise<LocalProjectsResponse>;
  create(request: CreateLocalProjectRequest): Promise<LocalProjectResponse>;
  detail(id: string): Promise<LocalProjectDetail>;
  update(id: string, request: UpdateLocalProjectRequest): Promise<LocalProjectResponse>;
  /** `discardUnmerged`: the user was told which results are not in the folder yet, and gives them up. */
  remove(id: string, discardUnmerged?: boolean): Promise<{ ok: true }>;
  /** The user's own yes to the open question. Called only from the panel's 「仍然导入」 button. */
  answer(id: string, request: AnswerLocalProjectRequest): Promise<LocalProjectResponse>;
  cancel(id: string): Promise<LocalProjectResponse>;
  refresh(id: string): Promise<LocalProjectResponse>;
}
