import type { Attachment } from './store-types.js';
import type { CallSummary } from './accounting.js';

export interface ProjectCard {
  path: string;
  lastSessionId: string;
  sessions: number;
  activeRuns: number;
  tasks: number;
  returned: number;
  /** What waits for the user; `held`: no plan, but a due sentence to be started (planPayload.heldTurn). */
  approvals: { sessionId: string; planId: string; messageId: string; held?: true }[];
  merges: { sessionId: string; runId: string; candidate?: string }[];
  pluginUsage?: { calls:number; denied:number; failures:number; elapsedMs:number; outputBytes:number };
  usage: Omit<CallSummary, 'rows'> & { calls: number; runsWithoutUsage: number };
}
export interface Workbench {
  activeSessionId: string;
  tabs: string[];
  projects: ProjectCard[];
}
export type WorkbenchAction = { type: 'focus'; sessionId: string } | { type: 'close'; path: string };
export interface ComposerDraft {
  revision: number;
  text: string;
  attachments: Attachment[];
}
