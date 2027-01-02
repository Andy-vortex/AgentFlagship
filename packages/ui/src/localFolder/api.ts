import type {
  AnswerLocalProjectRequest, CancelLocalProjectResponse, CreateLocalProjectRequest, LocalFolderInspection, LocalLeftovers, LocalProjectDetail, LocalProjectResponse, LocalProjectsResponse,
  RecognizeLocalProjectRequest, UpdateLocalProjectRequest,
} from '@agent-office/shared';

/** The routes of `LOCAL_PROJECT_ROUTES`; the real one is `apiClient.localProjects`. */
export interface LocalFolderApi {
  inspect(path: string): Promise<LocalFolderInspection>;
  list(): Promise<LocalProjectsResponse>;
  create(request: CreateLocalProjectRequest): Promise<LocalProjectResponse>;
  detail(id: string): Promise<LocalProjectDetail>;
  update(id: string, request: UpdateLocalProjectRequest): Promise<LocalProjectResponse>;
  /** `seen`: the digest of the `LocalCopyCheck` the user agreed to. Without it nothing is deleted: the refusal has one. */
  remove(id: string, seen?: string): Promise<{ ok: true }>;
  /** The user's own yes to the open question. Called only from the panel's 「仍然导入」 button. */
  answer(id: string, request: AnswerLocalProjectRequest): Promise<LocalProjectResponse>;
  cancel(id: string): Promise<CancelLocalProjectResponse>;
  refresh(id: string): Promise<LocalProjectResponse>;
}

/** A folder that is not known to be the registered one. */
export interface RecognizeApi {
  detail(id: string): Promise<LocalProjectDetail>;
  /** The user's word that the folder there is theirs. Called only from the button of `RecognizeFolder`. */
  recognize(id: string, request: RecognizeLocalProjectRequest): Promise<LocalProjectResponse>;
}

/** The copies no project uses any more: the two other routes. */
export interface LeftoversApi {
  list(): Promise<LocalLeftovers>;
  /** As for a project. One whose deletion stopped in the middle is asked about again. */
  remove(name: string, seen?: string): Promise<{ ok: true }>;
  /** Stops the look into the copy `id`; a deletion that has begun goes on. */
  cancel(id: string): Promise<unknown>;
}
