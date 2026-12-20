import { execFile } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { promisify } from 'node:util';
import type {
  AgentInfo,
  AgentStatus,
  CliStoreItem,
  CustomAgentConfig,
  ProviderConfig,
} from '@agent-office/shared';
import { classifyInstallCommand } from './install-policy.js';
import type { ModelQuotaTracker } from './model-quota-tracker.js';

const execFileAsync = promisify(execFile);

export interface BuiltinCliDefinition {
  id: string;
  name: string;
  displayName: string;
  packageName: string;
  installCommand: string;
  binaryName: string;
  binaryAliases?: readonly string[];
  description: string;
  roleTag: string;
}

/**
 * 内置 CLI 商店与探针清单
 */
export const BUILTIN_CLI_LIST: readonly BuiltinCliDefinition[] = [
  {
    id: 'claude',
    name: 'claude',
    displayName: 'Claude Code',
    packageName: '@anthropic-ai/claude-code',
    installCommand: 'npm install -g @anthropic-ai/claude-code',
    binaryName: 'claude',
    description: 'Anthropic 官方终端智能体，擅长架构规划、长上下文重构与多文件协同',
    roleTag: '全栈架构师',
  },
  {
    id: 'codex',
    name: 'codex',
    displayName: 'Codex CLI',
    packageName: '@openai/codex',
    installCommand: 'npm install -g @openai/codex',
    binaryName: 'codex',
    description: 'OpenAI 官方终端编码助手，擅长快速代码实现、单元测试与问题排查',
    roleTag: '核心编码工程师',
  },
  {
    id: 'opencode',
    name: 'opencode',
    displayName: 'OpenCode',
    packageName: 'opencode-ai',
    installCommand: 'npm install -g opencode-ai',
    binaryName: 'opencode',
    description: '开源多模型终端编码 CLI，支持灵活切换底层大模型供应商',
    roleTag: '系统重构专家',
  },
  {
    id: 'aider',
    name: 'aider',
    displayName: 'Aider',
    packageName: 'aider-chat',
    installCommand: 'pip install -U aider-chat',
    binaryName: 'aider',
    description: 'Git 深度集成结对编程 CLI，自动生成整洁提交与代码补丁',
    roleTag: '结对编程助手',
  },
  {
    id: 'antigravity',
    name: 'agy',
    displayName: 'Antigravity CLI',
    packageName: 'antigravity-cli',
    installCommand:
      process.platform === 'win32'
        ? 'powershell -NoProfile -Command "irm https://antigravity.google/cli/install.ps1 | iex"'
        : 'curl -fsSL https://antigravity.google/cli/install.sh | bash',
    binaryName: 'agy',
    description: 'Google Antigravity 官方终端智能体（agy），支持深度推理、多工具协同与流式输出',
    roleTag: '全栈智能体',
  },
  {
    id: 'grok',
    name: 'grok',
    displayName: 'Grok CLI',
    packageName: '@xai-official/grok',
    installCommand: 'npm install -g @xai-official/grok',
    binaryName: 'grok',
    description: 'xAI 官方 Grok 终端编码助手，擅长高速推理、实时代码生成与问题排查',
    roleTag: '高速推理工程师',
  },
  {
    id: 'cursor',
    name: 'cursor',
    displayName: 'Cursor CLI',
    packageName: 'cursor-cli',
    installCommand:
      process.platform === 'win32'
        ? 'powershell -NoProfile -Command "irm \'https://cursor.com/install?win32=true\' | iex"'
        : 'curl https://cursor.com/install -fsS | bash',
    binaryName: 'cursor-agent',
    binaryAliases: ['agent'],
    description: 'Cursor 官方终端智能体（cursor-agent / agent），深度契合工程检索与实时流式编辑',
    roleTag: '工程协同主程',
  },
  {
    id: 'codebuddy',
    name: 'codebuddy',
    displayName: 'CodeBuddy / WorkBuddy',
    packageName: '@tencent-ai/codebuddy-code',
    installCommand: 'npm install -g @tencent-ai/codebuddy-code',
    binaryName: 'codebuddy',
    binaryAliases: ['cbc'],
    description: '腾讯 CodeBuddy / WorkBuddy 官方终端编码引擎，支持中文工程规范与混元/DeepSeek 多模型',
    roleTag: '全栈协作工程师',
  },
  {
    id: 'gemini',
    name: 'gemini',
    displayName: 'Gemini CLI',
    packageName: '@google/gemini-cli',
    installCommand: 'npm install -g @google/gemini-cli',
    binaryName: 'gemini',
    description: 'Google 开源终端编码 Agent，支持 1M 超长上下文仓库理解与 stream-json 输出',
    roleTag: '长上下文分析专家',
  },
  {
    id: 'qwen',
    name: 'qwen',
    displayName: 'Qwen Code',
    packageName: '@qwen-code/qwen-code',
    installCommand: 'npm install -g @qwen-code/qwen-code',
    binaryName: 'qwen',
    description: '阿里通义开源终端编码 Agent，兼容通义千问及 DeepSeek 等多模型路由',
    roleTag: '多模型全栈工程师',
  },
  {
    id: 'kimi',
    name: 'kimi',
    displayName: 'Kimi Code CLI',
    packageName: '@moonshot-ai/kimi-code',
    installCommand: 'npm install -g @moonshot-ai/kimi-code',
    binaryName: 'kimi',
    description: '月之暗面 Kimi 官方终端编程智能体，擅长超长项目上下文分析与 Git 协同',
    roleTag: '深度上下文工程师',
  },
  {
    id: 'copilot',
    name: 'copilot',
    displayName: 'GitHub Copilot CLI',
    packageName: '@github/copilot',
    installCommand: 'npm install -g @github/copilot',
    binaryName: 'copilot',
    description: 'GitHub 官方独立终端编程 Agent，直接复用 GitHub Copilot 订阅与仓库协同流',
    roleTag: 'GitHub 协同工程师',
  },
  {
    id: 'goose',
    name: 'goose',
    displayName: 'Goose',
    packageName: 'block-goose-cli',
    installCommand:
      process.platform === 'win32'
        ? 'powershell -NoProfile -Command "irm https://github.com/aaif-goose/goose/releases/download/stable/download_cli.ps1 | iex"'
        : 'curl -fsSL https://github.com/aaif-goose/goose/releases/download/stable/download_cli.sh | bash',
    binaryName: 'goose',
    description: 'Block / Linux Foundation 开源可扩展终端 Agent，支持多模型与 MCP 工具生态',
    roleTag: '开源自动化工程师',
  },
  {
    id: 'amp',
    name: 'amp',
    displayName: 'Amp',
    packageName: '@ampcode/cli',
    installCommand:
      process.platform === 'win32'
        ? 'npm install -g @ampcode/cli'
        : 'curl -fsSL https://ampcode.com/install.sh | bash',
    binaryName: 'amp',
    description: 'Sourcegraph 官方编码智能体 CLI，擅长深度代码库检索、自主研究与复杂重构',
    roleTag: '深度检索工程师',
  },
  {
    id: 'droid',
    name: 'droid',
    displayName: 'Factory Droid',
    packageName: 'factory-droid-cli',
    installCommand:
      process.platform === 'win32'
        ? 'powershell -NoProfile -Command "irm https://app.factory.ai/cli/windows | iex"'
        : 'curl -fsSL https://app.factory.ai/cli | sh',
    binaryName: 'droid',
    description: 'Factory AI 自主终端研发智能体，专注从需求拆解到 PR 交付的端到端工程流',
    roleTag: '自主研发工程师',
  },
  {
    id: 'kiro',
    name: 'kiro',
    displayName: 'Kiro CLI',
    packageName: 'kiro-cli',
    installCommand:
      process.platform === 'win32'
        ? 'powershell -NoProfile -Command "irm \'https://cli.kiro.dev/install.ps1\' | iex"'
        : 'curl -fsSL https://cli.kiro.dev/install | bash',
    binaryName: 'kiro-cli',
    binaryAliases: ['kiro', 'q'],
    description: 'AWS Kiro 规范驱动终端智能体，擅长结构化 Spec 设计、任务追踪与多文件生成',
    roleTag: '规范架构工程师',
  },
  {
    id: 'cline',
    name: 'cline',
    displayName: 'Cline CLI',
    packageName: 'cline',
    installCommand: 'npm install -g cline',
    binaryName: 'cline',
    description: '高人气开源自主编码助手 Cline 官方终端版，支持多模型供应商与全自主文件编辑',
    roleTag: '自主编码工程师',
  },
  {
    id: 'kilo',
    name: 'kilo',
    displayName: 'Kilo Code CLI',
    packageName: '@kilocode/cli',
    installCommand: 'npm install -g @kilocode/cli',
    binaryName: 'kilo',
    binaryAliases: ['kilocode'],
    description: '开源多模型终端编码 Agent，支持架构/编码/调试多模式协同与灵活模型路由',
    roleTag: '多模式开发工程师',
  },
  {
    id: 'vibe',
    name: 'vibe',
    displayName: 'Mistral Vibe',
    packageName: 'mistral-vibe',
    installCommand:
      process.platform === 'win32'
        ? 'uv tool install mistral-vibe'
        : 'curl -LsSf https://mistral.ai/vibe/install.sh | bash',
    binaryName: 'vibe',
    description: 'Mistral AI 官方开源终端编程 Agent，由 Devstral 驱动，擅长代码库探索与快速迭代',
    roleTag: '敏捷编码工程师',
  },
  {
    id: 'auggie',
    name: 'auggie',
    displayName: 'Auggie CLI',
    packageName: '@augmentcode/auggie',
    installCommand: 'npm install -g @augmentcode/auggie',
    binaryName: 'auggie',
    description: 'Augment Code 官方终端智能体，搭载深层上下文引擎，擅长大型仓库审查与测试修复',
    roleTag: '仓库上下文专家',
  },
  {
    id: 'continue',
    name: 'continue',
    displayName: 'Continue CLI',
    packageName: '@continuedev/cli',
    installCommand: 'npm install -g @continuedev/cli',
    binaryName: 'cn',
    binaryAliases: ['continue'],
    description: 'Continue.dev 开源终端编码 Agent（cn），支持自定义模型规则、headless 流水线与协同',
    roleTag: '开源协同工程师',
  },
  {
    id: 'crush',
    name: 'crush',
    displayName: 'Crush',
    packageName: '@charmland/crush',
    installCommand: 'npm install -g @charmland/crush',
    binaryName: 'crush',
    description: 'Charmbracelet 出品的终端原生 AI 编码智能体，兼具极致 TUI 交互与多模型/LSP 支持',
    roleTag: '终端交互工程师',
  },
  {
    id: 'openhands',
    name: 'openhands',
    displayName: 'OpenHands CLI',
    packageName: 'openhands',
    installCommand: 'uv tool install openhands',
    binaryName: 'openhands',
    description: '原 OpenDevin 开源软件工程智能体 CLI，擅长端到端问题修复、命令执行与沙箱验证',
    roleTag: '软件工程智能体',
  },
  {
    id: 'rovodev',
    name: 'rovodev',
    displayName: 'Rovo Dev CLI',
    packageName: 'acli',
    installCommand:
      process.platform === 'darwin'
        ? 'brew install atlassian/tap/acli'
        : process.platform === 'win32'
          ? 'winget install Atlassian.ACLI'
          : 'curl -LO https://acli.atlassian.com/linux/latest/acli_linux_amd64/acli && chmod +x acli && sudo mv acli /usr/local/bin/',
    binaryName: 'acli',
    binaryAliases: ['rovodev'],
    description: 'Atlassian 官方终端研发智能体（acli rovodev），深度衔接 Jira/Bitbucket 研发工作流',
    roleTag: '研发效能工程师',
  },
];

function installModeOf(command: string): Pick<CliStoreItem, 'installMode' | 'installNote'> {
  const plan = classifyInstallCommand(command);
  return plan.mode === 'manual' ? { installMode: 'manual', installNote: plan.reason } : { installMode: 'in-app' };
}

export interface AgentRuntimeOverlay {
  status: AgentStatus;
  progress: number;
  currentTaskTitle?: string;
}

/**
 * 跨平台本地 CLI 探测与智能体状态聚合器
 */
export class CliScanner {
  private cachedCliItems: CliStoreItem[] = [];
  private readonly installingState = new Map<string, { installing: boolean; progress: number }>();
  private readonly runtimeOverlays = new Map<string, AgentRuntimeOverlay>();

  constructor(private readonly quotaTracker?: ModelQuotaTracker) {}

  setInstallingProgress(cliId: string, installing: boolean, progress: number): void {
    if (!installing) {
      this.installingState.delete(cliId);
    } else {
      this.installingState.set(cliId, { installing: true, progress });
    }
  }

  setAgentRuntimeOverlay(agentId: string, overlay: AgentRuntimeOverlay | null): void {
    if (!overlay) {
      this.runtimeOverlays.delete(agentId);
    } else {
      this.runtimeOverlays.set(agentId, overlay);
    }
  }

  getAgentRuntimeOverlay(agentId: string): AgentRuntimeOverlay | undefined {
    return this.runtimeOverlays.get(agentId);
  }

  clearAllRuntimeOverlays(): void {
    this.runtimeOverlays.clear();
  }

  /**
   * 构造跨平台候选可执行文件目录列表
   */
  private getUnixCandidateDirs(): string[] {
    const home = os.homedir();
    const dirs = new Set<string>();

    const envPath = process.env.PATH ?? '';
    for (const seg of envPath.split(path.delimiter)) {
      if (seg.trim()) dirs.add(seg.trim());
    }

    dirs.add('/opt/homebrew/bin');
    dirs.add('/usr/local/bin');
    dirs.add(path.join(home, '.local', 'bin'));
    dirs.add(path.join(home, '.npm-global', 'bin'));
    dirs.add(path.join(home, 'Library', 'pnpm'));
    dirs.add(path.join(home, '.local', 'share', 'pnpm'));
    dirs.add(path.join(home, '.antigravity', 'bin'));
    dirs.add(path.join(home, '.gemini', 'antigravity', 'bin'));
    dirs.add(path.join(home, '.gemini', 'antigravity-cli', 'bin'));
    dirs.add(path.join(home, '.cursor', 'bin'));
    dirs.add(path.join(home, '.codebuddy', 'bin'));
    dirs.add(path.join(home, '.kimi', 'bin'));
    dirs.add(path.join(home, '.amp', 'bin'));
    dirs.add(path.join(home, '.factory', 'bin'));
    dirs.add(path.join(home, '.kiro', 'bin'));
    dirs.add(path.join(home, '.cargo', 'bin'));

    // 探测 nvm 安装的各版本 node bin 目录
    const nvmDir = path.join(home, '.nvm', 'versions', 'node');
    if (fs.existsSync(nvmDir)) {
      try {
        const entries = fs.readdirSync(nvmDir, { withFileTypes: true });
        for (const entry of entries) {
          if (entry.isDirectory()) {
            dirs.add(path.join(nvmDir, entry.name, 'bin'));
          }
        }
      } catch {
        // 忽略权限错误
      }
    }

    return Array.from(dirs);
  }

  private isExecutableFile(filePath: string): boolean {
    try {
      const stat = fs.statSync(filePath);
      if (!stat.isFile()) return false;
      if (process.platform === 'win32') return true;
      fs.accessSync(filePath, fs.constants.X_OK);
      return true;
    } catch {
      return false;
    }
  }

  private async findBinaryWindows(binaryName: string): Promise<string | undefined> {
    const candidates = [`${binaryName}.exe`, `${binaryName}.cmd`, `${binaryName}.ps1`, binaryName];
    for (const candidate of candidates) {
      try {
        const { stdout } = await execFileAsync('where', [candidate], { timeout: 2500, windowsHide: true });
        const firstLine = stdout
          .split(/\r?\n/)
          .map((l) => l.trim())
          .find(Boolean);
        if (firstLine && fs.existsSync(firstLine)) {
          return firstLine;
        }
      } catch {
        // 继续尝试下一个后缀
      }
    }
    const appDataNpm = process.env.APPDATA ? path.join(process.env.APPDATA, 'npm') : '';
    if (appDataNpm) {
      for (const ext of ['.cmd', '.exe', '.ps1', '']) {
        const full = path.join(appDataNpm, `${binaryName}${ext}`);
        if (fs.existsSync(full)) return full;
      }
    }
    return undefined;
  }

  private async findBinaryUnix(binaryName: string): Promise<string | undefined> {
    const dirs = this.getUnixCandidateDirs();
    for (const dir of dirs) {
      const candidate = path.join(dir, binaryName);
      if (this.isExecutableFile(candidate)) {
        return candidate;
      }
    }

    // 兜底使用 which
    try {
      const { stdout } = await execFileAsync('which', [binaryName], { timeout: 2000, windowsHide: true });
      const found = stdout.trim().split(/\r?\n/)[0]?.trim();
      if (found && this.isExecutableFile(found)) {
        return found;
      }
    } catch {
      // 未找到
    }
    return undefined;
  }

  private async probeBinaryVersion(executablePath: string): Promise<string | undefined> {
    try {
      const { stdout, stderr } = await execFileAsync(executablePath, ['--version'], {
        timeout: 3000,
        windowsHide: true,
      });
      const text = (stdout || stderr || '').trim();
      const firstLine = text.split(/\r?\n/)[0]?.trim();
      if (!firstLine) return undefined;
      const versionMatch = firstLine.match(/v?\d+\.\d+\.\d+(?:[-+][\w.]+)?/);
      return versionMatch ? versionMatch[0] : firstLine.slice(0, 48);
    } catch {
      return undefined;
    }
  }

  /**
   * 扫描所有内置 CLI 工具状态（支持主命令及官方别名按序探测）
   */
  async scanCliTools(): Promise<CliStoreItem[]> {
    const results = await Promise.all(
      BUILTIN_CLI_LIST.map(async (def): Promise<CliStoreItem> => {
        const candidates = [def.binaryName, ...(def.binaryAliases ?? [])];
        let executablePath: string | undefined;
        for (const bin of candidates) {
          executablePath =
            process.platform === 'win32'
              ? await this.findBinaryWindows(bin)
              : await this.findBinaryUnix(bin);
          if (executablePath) break;
        }

        const installed = Boolean(executablePath);
        const version = executablePath ? await this.probeBinaryVersion(executablePath) : undefined;
        const installMeta = this.installingState.get(def.id);

        return {
          id: def.id,
          name: def.name,
          displayName: def.displayName,
          packageName: def.packageName,
          installCommand: def.installCommand,
          ...installModeOf(def.installCommand),
          binaryName: def.binaryName,
          description: def.description,
          installed,
          executablePath,
          version,
          scannedAt: Date.now(),
          installing: installMeta?.installing ?? false,
          installProgress: installMeta?.progress,
        };
      })
    );

    this.cachedCliItems = results;
    return results;
  }

  getCachedCliStore(): CliStoreItem[] {
    if (this.cachedCliItems.length > 0) {
      return this.cachedCliItems.map((item) => {
        const installMeta = this.installingState.get(item.id);
        return {
          ...item,
          installing: installMeta?.installing ?? false,
          installProgress: installMeta?.progress,
        };
      });
    }
    return BUILTIN_CLI_LIST.map((def) => ({
      id: def.id,
      name: def.name,
      displayName: def.displayName,
      packageName: def.packageName,
      installCommand: def.installCommand,
      ...installModeOf(def.installCommand),
      binaryName: def.binaryName,
      description: def.description,
      installed: false,
    }));
  }

  /**
   * 聚合生成包含 CLI 工具和自定义 API 成员的完整 AgentInfo[]
   */
  buildAgentsList(params: {
    cliStore: CliStoreItem[];
    customAgents: CustomAgentConfig[];
    providers: ProviderConfig[];
    supervisorAgentId: string;
  }): AgentInfo[] {
    const defById = new Map(BUILTIN_CLI_LIST.map((item) => [item.id, item]));
    const providerById = new Map(params.providers.map((p) => [p.id, p]));

    const cliAgents: AgentInfo[] = params.cliStore.map((cli) => {
      const def = defById.get(cli.id);
      const overlay = this.runtimeOverlays.get(cli.id);
      const defaultStatus: AgentStatus = cli.installed ? 'IDLE' : 'OFFLINE';

      const quota = this.quotaTracker?.getAgentQuota(cli.id);
      const modelId = quota?.modelId ?? this.quotaTracker?.getAgentModelId(cli.id);

      return {
        id: cli.id,
        name: cli.name,
        displayName: cli.displayName,
        kind: 'cli',
        installed: cli.installed,
        executablePath: cli.executablePath,
        version: cli.version,
        modelId,
        quota,
        status: overlay ? overlay.status : defaultStatus,
        isSupervisor: params.supervisorAgentId === cli.id,
        progress: overlay ? overlay.progress : 0,
        currentTaskTitle: overlay?.currentTaskTitle,
        roleTag: def?.roleTag ?? 'CLI 智能体',
        cliPackage: cli.packageName,
      };
    });

    const apiAgents: AgentInfo[] = params.customAgents.map((custom) => {
      const provider = providerById.get(custom.providerId);
      const ready = Boolean(provider && (provider.apiKey.length > 0 || provider.isVerified));
      const overlay = this.runtimeOverlays.get(custom.id);
      const defaultStatus: AgentStatus = ready ? 'IDLE' : 'OFFLINE';
      const resolvedModelId = custom.modelId || provider?.selectedModel;
      const quota = this.quotaTracker?.getAgentQuota(custom.id);

      return {
        id: custom.id,
        name: custom.name,
        displayName: custom.displayName,
        kind: 'api',
        installed: ready,
        providerId: custom.providerId,
        modelId: quota?.modelId ?? resolvedModelId,
        quota,
        status: overlay ? overlay.status : defaultStatus,
        isSupervisor: params.supervisorAgentId === custom.id,
        progress: overlay ? overlay.progress : 0,
        currentTaskTitle: overlay?.currentTaskTitle,
        roleTag: custom.roleTag ?? 'API 智能体',
      };
    });

    return [...cliAgents, ...apiAgents];
  }
}
