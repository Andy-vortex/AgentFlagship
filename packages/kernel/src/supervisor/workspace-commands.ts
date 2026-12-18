import { execFile } from 'node:child_process';
import { promisify } from 'node:util';
import type { WorkspaceCommandRequest } from '@agent-office/shared';
import type { WorkspaceCommandSet } from '../db/consent-store.js';
import { packageScriptCommands } from './run-review.js';

const exec = promisify(execFile);

export const PACKAGE_SCRIPTS_SOURCE = 'package.json';
const PACKAGE_SCRIPTS_ORIGIN = 'package.json 里的 scripts';

/** 按可信基础提交里的 package.json 组成将要执行的命令集合；读不到时返回 null。 */
export async function trustedScriptCommandSet(
  cwd: string,
  baseSha: string,
  names: readonly string[],
  workspaceKey: string,
): Promise<WorkspaceCommandSet | null> {
  try {
    const { stdout } = await exec('git', ['-c', 'core.fsmonitor=false', 'cat-file', 'blob', `${baseSha}:package.json`], {
      cwd, timeout: 10_000, maxBuffer: 1024 * 1024,
    });
    const commands = packageScriptCommands(stdout, names);
    return commands.length
      ? { workspaceKey, source: PACKAGE_SCRIPTS_SOURCE, origin: PACKAGE_SCRIPTS_ORIGIN, commands }
      : null;
  } catch {
    return null;
  }
}

function oneLine(text: string, max: number): string {
  const flat = text.replace(/[\r\n]+/g, ' ').replace(/`/g, "'");
  return flat.length > max ? flat.slice(0, max) + '…' : flat;
}

/** “允许执行”实际允许了什么：只核对命令这一行文字，命令运行的是本轮候选代码。 */
export const COMMAND_APPROVAL_MEANING =
  '确认的只是这一行命令文字没变：允许后，每次验收都会用它运行执行成员这一轮改过的候选代码（命令调用的文件可能已被改写），运行时不断网。';

/** 运行停下时给用户看的说明：列出原文命令和出处。 */
export function describeBlockedCommands(request: WorkspaceCommandRequest): string {
  const lines = request.commands.map((c) => `- \`${oneLine(c.name, 40)}\`：\`${oneLine(c.command, 300)}\``);
  const head = request.status === 'refused'
    ? '候选已保留；你之前选择了不执行下面这些工作区命令，本轮没有执行，也没有合入。'
    : '候选已保留；下面这些工作区命令第一次出现或内容有变化，需要你确认后才会执行。本轮没有执行，也没有合入。';
  const meaning = request.status === 'refused' ? '' : `\n\n${COMMAND_APPROVAL_MEANING}`;
  return `${head}\n\n来自 ${request.origin}：\n${lines.join('\n')}${meaning}\n\n可在「调度策略」的“工作区命令”里查看、确认或撤销，确认后重新发起即可。`;
}
