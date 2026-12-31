import type { MemberProfile } from './insights.js';

export interface DispatchHint {
  taskId: string;
  candidates: string[];
  samples: MemberProfile[];
  suggested?: string;
  reason: string;
  /** 有空、但职位不让推荐给这个任务的成员，和要给用户看的原因。只在职位限制生效、而且真有这样的成员时才有 */
  refused?: {member: string; message: string}[];
}
export interface DispatchPreview { stamp: string; hints: DispatchHint[] }
export interface DispatchChoice {
  taskId: string;
  action: 'accept' | 'decline' | 'change';
  member?: string;
}
export interface DispatchSelection { stamp: string; choices: DispatchChoice[] }
export interface DispatchDecision extends DispatchChoice {
  suggested: string;
  first: number;
  tasks: number;
}
