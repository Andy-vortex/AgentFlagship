import path from 'node:path';
import type { ExternalSourceId, ExternalSourceInfo } from '@agent-office/shared';

/** 判断某个来源是否已获用户同意。没有给出时一律视为未同意。 */
export type SourceGate = (id: ExternalSourceId) => boolean;

export const DENY_ALL_SOURCES: SourceGate = () => false;

type Entry = Omit<ExternalSourceInfo, 'paths' | 'granted' | 'grantedAt'> & { rel: string[][] };

// 实现会把整个文件读进来再挑字段，所以说明写“读入整个文件，只取用……”，不写“不读取其他内容”。
const MODEL_ONLY = '读入整个文件，只取用当前使用的模型名称；其他内容不保存、不发送';
const MODEL_AND_URL = '读入整个文件，只取用当前使用的模型名称和接口地址；其他内容不保存、不发送';

// 这里列出的每个文件都是别的程序的配置，里面可能存有它们的密钥，因此每个来源单独征得同意。
const CATALOG: Entry[] = [
  { id: 'claude', name: 'Claude Code', rel: [['.claude', 'settings.json']], includesSecrets: false,
    reads: '读入整个文件，只取用当前使用的模型名称、接口地址和上下文长度；其他内容不保存、不发送' },
  { id: 'codex', name: 'Codex CLI', rel: [['.codex', 'config.toml']], includesSecrets: false, reads: MODEL_AND_URL },
  { id: 'opencode', name: 'OpenCode', includesSecrets: true,
    rel: [['.config', 'opencode', 'opencode.json'], ['.config', 'opencode', 'config.json']],
    reads: '取当前使用的模型名称、接口地址，以及其中保存的 Magpie 访问密钥（用来连接本机的 Magpie）' },
  { id: 'aider', name: 'Aider', rel: [['.aider.conf.yml']], includesSecrets: false, reads: MODEL_AND_URL },
  { id: 'antigravity', name: 'Antigravity CLI', includesSecrets: false,
    rel: [['.gemini', 'antigravity-cli', 'settings.json'], ['.gemini', 'antigravity-cli', 'magpie-settings.json']],
    reads: MODEL_AND_URL },
  { id: 'grok', name: 'Grok CLI', rel: [['.grok', 'config.toml'], ['.grok', 'settings.json']], includesSecrets: false,
    reads: '读入整个文件，只取用当前使用的模型名称、接口地址和上下文长度；其他内容不保存、不发送' },
  { id: 'cursor', name: 'Cursor CLI', rel: [['.cursor', 'cli-config.json']], includesSecrets: false, reads: MODEL_ONLY },
  { id: 'codebuddy', name: 'CodeBuddy', rel: [['.codebuddy', 'settings.json']], includesSecrets: false, reads: MODEL_ONLY },
  { id: 'gemini', name: 'Gemini CLI', rel: [['.gemini', 'settings.json']], includesSecrets: false, reads: MODEL_ONLY },
  { id: 'qwen', name: 'Qwen Code', rel: [['.qwen', 'settings.json']], includesSecrets: false, reads: MODEL_ONLY },
  { id: 'copilot', name: 'Copilot CLI', rel: [['.copilot', 'config.json']], includesSecrets: false, reads: MODEL_ONLY },
  { id: 'kimi', name: 'Kimi CLI', rel: [['.kimi', 'config.toml']], includesSecrets: false, reads: MODEL_ONLY },
  { id: 'cc-switch', name: 'CC Switch', rel: [['.cc-switch', 'cc-switch.db']], includesSecrets: true,
    reads: '取各渠道的名称、接口地址和模型名；只有在你点“导入”时，才会取出该渠道保存的密钥，存进本应用' },
];

export const EXTERNAL_SOURCE_IDS: readonly ExternalSourceId[] = CATALOG.map((entry) => entry.id);

export function isExternalSourceId(value: unknown): value is ExternalSourceId {
  return typeof value === 'string' && (EXTERNAL_SOURCE_IDS as readonly string[]).includes(value);
}

/** 列出全部来源及其在本机上的实际路径，并附上同意状态。 */
export function describeExternalSources(
  homeDir: string,
  grants: ReadonlyMap<ExternalSourceId, number>,
): ExternalSourceInfo[] {
  return CATALOG.map(({ rel, ...entry }) => {
    const grantedAt = grants.get(entry.id);
    return {
      ...entry,
      paths: rel.map((parts) => path.join(homeDir, ...parts)),
      granted: grantedAt !== undefined,
      ...(grantedAt !== undefined ? { grantedAt } : {}),
    };
  });
}
