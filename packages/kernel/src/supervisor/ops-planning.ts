import { claudePlanningModel, readClaudePlanningResult } from './claude-planning.js';
import { createHash } from 'node:crypto';
import { spawn } from 'node:child_process';
import fs from 'node:fs';
import {
  DEFAULT_SUPERVISOR_SYSTEM_PROMPT,
  normalizePlanningTimeouts,
  type AgentInfo,
  type Attachment,
  type ComplexityAssessment,
  type ModelRouteDecision,
  type ModelRoutingPolicy,
  type ProjectMemory,
  type ProposedTask,
  type SkillItem,
  type ThinkingLevel,
} from '@agent-office/shared';
import { formatBlueprintPromptBlock } from '../indexer/project-blueprint.js';
import { estimateTokenCount } from '../scanner/model-quota-tracker.js';
import { validateTaskGraph } from './task-graph.js';
import {
  ClaudeStreamJsonParser,
  CodexLiveStreamParser,
  GenericStreamJsonParser,
  OpenCodeJsonStreamParser,
  StreamingThinkingFilter,
  extractUnifiedAgentResponse,
  stripModelThinkingTags,
} from './cli-output-cleaner.js';
import { PlanningBudget, untilAbort } from './planning-budget.js';
import { resolveCliLaunch, type CliLaunch } from '../pty/cli-launch.js';
import { parsePlanJson, type PlanDraftResult } from './planning-json.js';
import { measure, snapshotRate } from './accounting.js';
import { CLI_AGENT_ALIASES, STREAM_JSON_CLI_IDS, shouldSplitVerificationTask, prerequisiteSkillsSection, matchedSkillSection } from './orchestration-support.js';
import { workerEnv } from '../pty/worker-env.js';

import type { OrchestrationPorts } from './orchestrator.js';

type Port = Pick<OrchestrationPorts,
  'blueprintService' |
  'broadcastAgentsUpdated' |
  'buildDeterministicPlanDraft' |
  'buildPlanDraft' |
  'buildRepoMapContextBlock' |
  'buildSupervisorPlanningPromptParts' |
  'deps' |
  'emit' |
  'extractFilePathsFromText' |
  'findAgentByIdOrName' |
  'getAgents' |
  'planners' |
  'recordTelemetryMetric' |
  'selectCandidateWorkers' |
  'shuttingDown' |
  'tryRunCliPlanner'
>;

export function closeCancelledPlanner(this: Port, messageId?: string): void {
  if (this.shuttingDown || !messageId) return;
  const message = this.deps.repo.updateMessage(messageId, { content: '规划已取消，未派发任务。' });
  if (message) this.emit({ type: 'MESSAGE_UPDATED', message: { ...message, streaming: false } });
}

export async function generateExecutionPlanDraft(this: Port, params: Parameters<typeof buildPlanDraft>[0]): Promise<PlanDraftResult | null> {
  const id = params.session.id;
  this.planners.get(id)?.abort();
  const controller = new AbortController();
  this.planners.set(id, controller);
  const limits = normalizePlanningTimeouts(this.deps.repo.getModelRoutingPolicy().planningTimeoutSeconds);
  const deadline = new AbortController();
  const timer = setTimeout(() => deadline.abort(), limits.total * 1000);
  const signal = AbortSignal.any([controller.signal, deadline.signal]);
  const budget = new PlanningBudget(limits, params.assessment.level, signal);
  try {
    const draft = await untilAbort(this.buildPlanDraft(params, budget), signal);
    return controller.signal.aborted ? null : draft;
  } catch (err) {
    if (controller.signal.aborted) return null;
    if (!deadline.signal.aborted && Date.now() - budget.started < limits.total * 1000) throw err;
    budget.diagnostics.push('规划总时限已到，未派发任务。');
    return budget.finish({ planMarkdown: '## 规划总超时，未派发任务。请调整时限后重试。', proposedTasks: [] }, 'blocked', budget.attempts.at(-1)?.model);
  } finally {
    clearTimeout(timer);
    if (this.planners.get(id) === controller) this.planners.delete(id);
  }
}

export async function buildPlanDraft(this: Port, params: {
  session: { id: string; workspacePath: string };
  supervisorId: string;
  userGoal: string;
  attachments: Attachment[];
  matchedSkill: SkillItem | null;
  prerequisiteSkills: SkillItem[];
  sessionMemory?: string;
  memories: ProjectMemory[];
  availableAgents: AgentInfo[];
  feedbackHistory: string[];
  assessment: ComplexityAssessment;
  supervisorRoute?: ModelRouteDecision;
  workerRoutePreview?: ModelRouteDecision;
  onTerminalChunk?: (text: string) => void;
  onPlanChunk?: (delta: string) => void;
}, budget: PlanningBudget): Promise<PlanDraftResult> {
  const supervisor = this.findAgentByIdOrName(params.supervisorId, params.supervisorId);
  const workers = this.selectCandidateWorkers(params.availableAgents, params.supervisorId);
  const thinkingLevel = params.assessment.level;

  // 轻量问答且无附件/历史修订/Skill 约束时直接走快速结构化方案，避免冗余拉起一次主控规划进程
  if (
    thinkingLevel === 'low' &&
    params.attachments.length === 0 &&
    params.feedbackHistory.length === 0 &&
    !params.matchedSkill
  ) {
    const template = this.buildDeterministicPlanDraft(params, workers);
    return budget.finish({ ...template, planMarkdown: `**本地模板方案**\n\n${template.planMarkdown}` }, 'template');
  }

  const diagnostics = budget.diagnostics;
  const parseResponse = (text: string) => parsePlanJson(text, workers);

  let blueprintBlock: string;
  try {
    const bp = await this.blueprintService.getOrBuildBlueprint(params.session.workspacePath);
    blueprintBlock = formatBlueprintPromptBlock(bp, false);
  } catch {
    blueprintBlock = '';
  }

  budget.signal.throwIfAborted();
  // 主控 Repo Map 故意不传动态 userGoal query，保持按全局入度稳定排序，最大化触发 Prompt Prefix Cache
  const repoMap = await this.buildRepoMapContextBlock(params.session.workspacePath, {
    maxChars: 5200,
    maxFiles: 36,
    includeMcpHint: false,
  });
  budget.signal.throwIfAborted();
  const promptParts = this.buildSupervisorPlanningPromptParts(
    { ...params, projectBlueprint: blueprintBlock, repoMap },
    workers
  );
  const prompt = promptParts.prompt;

  // 1. 优先通过最强思考模型所在的第三方 API 服务商生成完整拆解方案
  const useApiPlanner =
    params.supervisorRoute?.targetKind === 'api' || supervisor?.kind === 'api';
  if (useApiPlanner) {
    const apiAgentId =
      params.supervisorRoute?.targetKind === 'api'
        ? params.supervisorRoute.agentId
        : supervisor?.id;
    const customAgent = apiAgentId ? this.deps.repo.getCustomAgentById(apiAgentId) : null;
    const providerId =
      params.supervisorRoute?.providerId ?? customAgent?.providerId ?? supervisor?.providerId;
    const provider = providerId ? this.deps.repo.getProviderRawById(providerId) : null;
    if (provider && provider.apiKey) {
      const plannerModelId =
        params.supervisorRoute?.modelId ??
        customAgent?.modelId ??
        provider.selectedModel ??
        'gpt-4o';
      let effectivePlannerModelId = plannerModelId;
      const supervisorPersona =
        this.deps.repo.getModelRoutingPolicy().supervisorSystemPrompt?.trim() ||
        DEFAULT_SUPERVISOR_SYSTEM_PROMPT;
      const plannerSystemPrompt =
        customAgent?.systemPrompt ||
        `${supervisorPersona}\n\n当前请输出完整可执行蓝图与文件边界，再交给子 Agent 落地，严格输出 JSON 格式。`;
      const parsed = await budget.request('api', prompt, () => effectivePlannerModelId, async (prompt, signal, _timeout, meter) => {
        const estPlannerPrompt =
          this.deps.quotaTracker?.recordPromptTokens(
            apiAgentId ?? params.supervisorId,
            `${plannerSystemPrompt}\n${prompt}`,
            plannerModelId
          ) ?? estimateTokenCount(`${plannerSystemPrompt}\n${prompt}`);
        meter.input=estPlannerPrompt;
        return this.deps.providerRouter.generateResponse({
          provider,
          modelId: plannerModelId,
          thinkingLevel,
          lockModelId: Boolean(params.supervisorRoute?.modelId),
          systemPrompt: plannerSystemPrompt,
          userPrompt: prompt,
          attachments: params.attachments,
          abortSignal: signal,
          onEffectiveModel: (resolution) => {
            if (signal.aborted) return;
            effectivePlannerModelId = resolution.modelId;
            this.deps.quotaTracker?.setAgentThinkingLevel(
              apiAgentId ?? params.supervisorId,
              thinkingLevel,
              resolution.modelId
            );
            this.broadcastAgentsUpdated(params.session.id);
          },
          onChunk: (chunk) => {
            if (signal.aborted) return;
            params.onTerminalChunk?.(chunk.replace(/\n/g, '\r\n'));
            params.onPlanChunk?.(chunk);
          },
          onTelemetry: (telemetry) => {
            if (signal.aborted) return;
            meter.rate=snapshotRate(providerId,effectivePlannerModelId);
            measure(meter,telemetry,'estimated');
            this.deps.quotaTracker?.reconcileApiTelemetry(
              apiAgentId ?? params.supervisorId,
              effectivePlannerModelId,
              telemetry,
              estPlannerPrompt,
              0
            );
            this.recordTelemetryMetric({
              sessionId: params.session.id,
              agentId: apiAgentId ?? params.supervisorId,
              agentName: supervisor?.displayName ?? params.supervisorId,
              modelId: effectivePlannerModelId,
              phase: 'planning',
              promptTokens: telemetry.promptTokens ?? estPlannerPrompt,
              completionTokens: telemetry.completionTokens ?? 0,
              cachedPromptTokens: telemetry.cachedPromptTokens ?? 0,
              staticPrefixTokens: promptParts.staticPrefixTokens,
              prefixHash: promptParts.prefixHash,
            });
            this.broadcastAgentsUpdated(params.session.id);
          },
        });
      }, parseResponse, () => '请检查模型与服务商连接。');
      if (parsed) return parsed;
    } else {
      diagnostics.push('API 规划已跳过：服务商尚未配置。');
    }
  } else {
    diagnostics.push('API 规划已跳过：未选择 API 规划模型。');
  }

  // 2. 只支持可禁用所有工具、技能与 MCP 的本地规划入口。
  const routedCli = params.supervisorRoute?.targetKind === 'cli'
    ? this.findAgentByIdOrName(params.supervisorRoute.agentId, params.supervisorId)
    : undefined;
  const installedClaude = params.availableAgents.find((candidate) => candidate.id === 'claude' && candidate.installed);
  const plannerCliAgent = [routedCli, supervisor, installedClaude].find((candidate) =>
    candidate?.id === 'claude' && candidate.kind === 'cli' && candidate.installed && candidate.executablePath
  );
  if (
    plannerCliAgent?.kind === 'cli' &&
    plannerCliAgent.installed &&
    plannerCliAgent.executablePath
  ) {
    if ((routedCli ?? supervisor)?.id !== plannerCliAgent.id) {
      diagnostics.push('已降级至禁用工具的 Claude CLI：首选本地规划模型无法隔离工具。');
    }
    if (params.attachments.some((attachment) => !attachment.previewText)) {
      diagnostics.push('禁用工具的 CLI 无法读取附件原件；规划仅使用消息和可用的附件摘要。');
    }
    const cliModelOverride =
      params.supervisorRoute?.targetKind === 'cli' &&
      params.supervisorRoute.agentId === plannerCliAgent.id &&
      params.supervisorRoute.modelId &&
      params.supervisorRoute.modelId !== 'default-model'
        ? params.supervisorRoute.modelId
        : undefined;
    let failure = 'Claude CLI 启动失败，请检查程序路径和运行权限。';
    let planningModel = 'default-model';
    if (cliModelOverride && !claudePlanningModel(cliModelOverride)) {
      diagnostics.push('路由模型不是 Claude 原生名称，已使用 Claude CLI 用户配置的默认模型。');
    }
    const parsed = await budget.request('cli', prompt, () => planningModel, async (prompt, signal, timeoutMs) => {
      const cliOutput = await this.tryRunCliPlanner(
        plannerCliAgent,
        prompt,
        params.session.workspacePath,
        thinkingLevel,
        cliModelOverride,
        params.session.id,
        {
          onTerminalChunk: params.onTerminalChunk,
          onAssistantDelta: params.onPlanChunk,
          toolFree: true, signal, timeoutMs,
          onFailure: (reason) => { failure = reason; },
          onModel: (id) => { planningModel = id; },
        }
      ).catch(() => null);
      if (cliOutput) {
        this.recordTelemetryMetric({
          sessionId: params.session.id,
          agentId: plannerCliAgent.id,
          agentName: plannerCliAgent.displayName,
          modelId: planningModel,
          phase: 'planning',
          promptTokens: estimateTokenCount(prompt),
          completionTokens: estimateTokenCount(cliOutput),
          staticPrefixTokens: promptParts.staticPrefixTokens,
          prefixHash: promptParts.prefixHash,
        });
      }
      return cliOutput;
    }, parseResponse, () => failure);
    if (parsed) return parsed;
  } else {
    diagnostics.push('CLI 规划已跳过：当前规划路由未配置支持禁用工具和 MCP 的 Claude CLI。');
  }

  // 复杂任务不能把无法审计的模型输出降级成可自动执行的模板。
  return budget.finish({
    planMarkdown: ['## 方案生成受阻', '没有生成可验证的任务图，未派发任何任务。请切换可用的规划模型，或在方案卡上提交修订。', ...diagnostics.map((reason) => `- ${reason}`)].join('\n\n'),
    proposedTasks: [],
  }, 'blocked', budget.attempts.at(-1)?.model);
}

export async function tryDirectSupervisorReply(this: Port, params: {
  sessionId: string;
  workspacePath: string;
  supervisorId: string;
  userGoal: string;
  sessionMemory?: string;
  isStatusInquiry?: boolean;
  policy: ModelRoutingPolicy;
  onTerminalChunk?: (text: string) => void;
  onAssistantDelta?: (delta: string) => void;
}): Promise<string | null> {
  const supervisor = this.findAgentByIdOrName(params.supervisorId, params.supervisorId);
  const supervisorPersona =
    params.policy.supervisorSystemPrompt?.trim() || DEFAULT_SUPERVISOR_SYSTEM_PROMPT;
  const memoryRule =
    '若下方提供了「[当前会话任务台账]」和「[最近对话记忆]」，请严格依据其中的真实任务状态、失败原因与对话上下文回答；如有未完成/进行中/失败任务，请明确指出具体任务名称与现状，严禁忽略上下文或声称不知道什么任务。重要约束：1) 只针对当前消息或最近一轮任务作答，禁止顺带罗列更早之前已完成的历史任务清单；2) 禁止输出内部思考过程或冗长排查经过，直接给出简洁结论与结果；3) 不要把本次回答、思考过程或总结记录单独写成工作区文档文件（如 .md/.txt），除非用户明确要求生成文件。';
  const userPromptWithMemory = [
    params.sessionMemory || '',
    `[指挥官当前消息]\n${params.userGoal}`,
    params.isStatusInquiry
      ? '请只针对当前正在进行或最近一轮任务的最新结果作答，客观说明是否完成及是否存在报错；严禁把更早之前的多个历史已完成任务重新列一遍。'
      : '',
  ]
    .filter(Boolean)
    .join('\n\n');

  if (supervisor?.kind === 'api') {
    const customAgent = this.deps.repo.getCustomAgentById(supervisor.id);
    const providerId = customAgent?.providerId ?? supervisor.providerId;
    const provider = providerId ? this.deps.repo.getProviderRawById(providerId) : null;
    if (provider && provider.apiKey) {
      try {
        const controller = new AbortController();
        const timer = setTimeout(() => controller.abort(), 25_000);
        const modelId =
          customAgent?.modelId ?? supervisor.modelId ?? provider.selectedModel ?? 'gpt-4o';
        const baseSysPrompt = customAgent?.systemPrompt || supervisorPersona;
        const sysPrompt = `${baseSysPrompt}\n\n${memoryRule}`;
        const estPrompt =
          this.deps.quotaTracker?.recordPromptTokens(
            supervisor.id,
            `${sysPrompt}\n${userPromptWithMemory}`,
            modelId
          ) ?? estimateTokenCount(`${sysPrompt}\n${userPromptWithMemory}`);
        const thinkingFilter = new StreamingThinkingFilter();
        const reply = await this.deps.providerRouter.generateResponse({
          provider,
          modelId,
          thinkingLevel: 'low',
          systemPrompt: sysPrompt,
          userPrompt: userPromptWithMemory,
          attachments: [],
          abortSignal: controller.signal,
          onChunk: (chunk) => {
            params.onTerminalChunk?.(chunk.replace(/\n/g, '\r\n'));
            const clean = thinkingFilter.feed(chunk);
            if (clean) {
              params.onAssistantDelta?.(clean);
            }
          },
          onTelemetry: (telemetry) => {
            this.deps.quotaTracker?.reconcileApiTelemetry(
              supervisor.id,
              modelId,
              telemetry,
              estPrompt,
              0
            );
            this.broadcastAgentsUpdated(params.sessionId);
          },
        });
        clearTimeout(timer);
        const flushed = thinkingFilter.flush();
        if (flushed) {
          params.onAssistantDelta?.(flushed);
        }
        const cleanedReply = stripModelThinkingTags(reply);
        if (cleanedReply) return cleanedReply;
      } catch {
        return null;
      }
    }
  }

  if (supervisor?.kind === 'cli' && supervisor.installed && supervisor.executablePath) {
    const directPrompt = [
      `[皇冠主控管理者人设]\n${supervisorPersona}\n${memoryRule}`,
      params.sessionMemory || '',
      `[用户指令]\n请用自然、准确、简洁的中文 Markdown 直接回答以下问题（无需修改代码或输出 JSON 方案书）：\n${params.userGoal}`,
    ]
      .filter(Boolean)
      .join('\n\n');
    const cliOut = await this.tryRunCliPlanner(
      supervisor,
      directPrompt,
      params.workspacePath,
      'low',
      undefined,
      params.sessionId,
      {
        onTerminalChunk: params.onTerminalChunk,
        onAssistantDelta: params.onAssistantDelta,
      }
    );
    if (cliOut) {
      return (
        extractUnifiedAgentResponse({
          agentId: supervisor.id,
          rawLogs: cliOut,
          assistantOutput: cliOut,
          maxChars: 28000,
        }) || null
      );
    }
  }

  return null;
}

export async function tryRunCliPlanner(this: Port,
  supervisor: AgentInfo,
  prompt: string,
  cwd: string,
  thinkingLevel: ThinkingLevel,
  modelOverride?: string,
  sessionId?: string,
  streamHooks?: {
    onTerminalChunk?: (text: string) => void;
    onAssistantDelta?: (delta: string) => void;
    toolFree?: boolean;
    timeoutMs?: number;
    systemPrompt?: string;
    onFailure?: (reason: string) => void;
    onModel?: (id: string) => void;
    signal?: AbortSignal;
  }
): Promise<string | null> {
  if (!supervisor.executablePath || (streamHooks?.toolFree && supervisor.id !== 'claude')) return null;
  if (streamHooks?.signal?.aborted) {
    streamHooks.onFailure?.('规划已取消。');
    return null;
  }
  const viaStdin = streamHooks?.toolFree && (Boolean(streamHooks.systemPrompt) || prompt.startsWith('-') || Buffer.byteLength(prompt) > 16_384);
  const executablePath = supervisor.executablePath;
  // No shell: on Windows an npm shim runs as node + its script, so prompts never reach cmd.exe.
  let launch: CliLaunch;
  try {
    launch = resolveCliLaunch(executablePath);
  } catch {
    streamHooks?.onFailure?.('Claude CLI 启动失败，请检查程序路径和运行权限。');
    return null;
  }
  const mcpConfigPath = streamHooks?.toolFree ? undefined : this.deps.getSupervisorMcpConfigPath();
  const model = streamHooks?.toolFree ? claudePlanningModel(modelOverride) : modelOverride?.trim();

  let args: string[];
  if (supervisor.id === 'claude') {
    args = [
      '-p',
      ...(viaStdin ? [] : [prompt]),
      '--effort',
      thinkingLevel,
      '--output-format',
      'stream-json',
      '--verbose',
      '--include-partial-messages',
    ];
    if (model) {
      args.push('--model', model);
    }
    if (streamHooks?.toolFree) {
      if (streamHooks.systemPrompt) args.push('--system-prompt', streamHooks.systemPrompt);
      args.push(
        '--tools', '', '--strict-mcp-config', '--mcp-config', '{"mcpServers":{}}',
        '--permission-mode', 'plan', '--disable-slash-commands', '--no-session-persistence',
        '--setting-sources', 'user', '--settings', '{"disableAllHooks":true}',
      );
    } else if (mcpConfigPath && fs.existsSync(mcpConfigPath)) {
      args.push('--mcp-config', mcpConfigPath);
    }
  } else if (supervisor.id === 'codex') {
    args = [
      'exec',
      '-c',
      `model_reasoning_effort=${thinkingLevel}`,
      '--skip-git-repo-check',
      '--cd',
      cwd,
    ];
    if (model) {
      args.push('-m', model);
    }
    args.push(prompt);
  } else if (supervisor.id === 'opencode') {
    args = ['run', '--format', 'json'];
    if (model) {
      args.push('-m', model);
    }
    args.push(prompt);
  } else if (supervisor.id === 'antigravity') {
    args = [
      '-p',
      prompt,
      '--output-format',
      'stream-json',
      '--effort',
      thinkingLevel,
      '--add-dir',
      cwd,
    ];
    if (model) {
      args.push('--model', model);
    }
  } else if (supervisor.id === 'grok') {
    args = ['-p', prompt, '--output-format', 'streaming-json'];
    if (model) {
      args.push('-m', model);
    }
  } else if (supervisor.id === 'cursor') {
    args = [
      '-p',
      '--mode',
      'plan',
      '--output-format',
      'stream-json',
      '--stream-partial-output',
      '--trust',
      '--workspace',
      cwd,
    ];
    if (model) {
      args.push('--model', model);
    }
    args.push(prompt);
  } else if (supervisor.id === 'codebuddy') {
    args = ['-p', prompt, '--permission-mode', 'plan', '--output-format', 'stream-json'];
    if (model) {
      args.push('--model', model);
    }
  } else if (supervisor.id === 'gemini' || supervisor.id === 'qwen') {
    args = ['-p', prompt, '--output-format', 'stream-json'];
    if (model) {
      args.push('-m', model);
    }
  } else if (supervisor.id === 'kimi') {
    args = ['-p', prompt, '--plan', '--output-format', 'stream-json'];
    if (model) {
      args.push('-m', model);
    }
  } else if (supervisor.id === 'copilot') {
    args = ['-p', prompt, '--output-format', 'json', '--no-ask-user'];
    if (model) {
      args.push('--model', model);
    }
  } else {
    return null;
  }

  const plannerTimeoutMs = streamHooks?.timeoutMs ??
    normalizePlanningTimeouts(this.deps.repo.getModelRoutingPolicy().planningTimeoutSeconds)[thinkingLevel] * 1000;

  let effectiveModel = model ?? (streamHooks?.toolFree ? 'default-model' : supervisor.quota?.modelId ?? supervisor.modelId);
  const estPrompt =
    this.deps.quotaTracker?.recordPromptTokens(supervisor.id, prompt, effectiveModel) ??
    estimateTokenCount(prompt);
  if (sessionId) {
    this.broadcastAgentsUpdated(sessionId);
  }

  const claudeParser = supervisor.id === 'claude' ? new ClaudeStreamJsonParser() : null;
  const opencodeParser = supervisor.id === 'opencode' ? new OpenCodeJsonStreamParser() : null;
  const codexParser = supervisor.id === 'codex' ? new CodexLiveStreamParser() : null;
  const genericStreamJsonParser = STREAM_JSON_CLI_IDS.has(supervisor.id)
    ? new GenericStreamJsonParser()
    : null;

  return new Promise<string | null>((resolve) => {
    let settled = false;
    let timedOut = false;
    let modelWarning = false;
    let rawStdout = '';
    let cliEstCompletion = 0;

    const child = spawn(launch.file, [...launch.prefix, ...args], {
      cwd,
      shell: false,
      windowsHide: true,
      stdio: [viaStdin ? 'pipe' : 'ignore', 'pipe', 'pipe'],
      env: workerEnv(process.env, {
        AGENT_OFFICE_ROLE: 'supervisor',
        ...(supervisor.id === 'claude'
          ? { CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC: '1' }
          : {}),
        ...(supervisor.id === 'grok' ? { GROK_DISABLE_AUTOUPDATER: '1' } : {}),
      }),
    });

    let stopping = false;
    const cancel = () => {
      if (settled || stopping) return;
      stopping = true;
      // Settle only once the program has really exited, so it no longer holds its folder or pipes.
      if (child.exitCode !== null || child.signalCode !== null) {
        finish(null);
        return;
      }
      child.once('exit', () => finish(null));
      child.kill('SIGKILL');
    };
    const timer = setTimeout(() => {
      timedOut = true;
      cancel();
    }, plannerTimeoutMs);

    const finish = (code: number | null) => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      streamHooks?.signal?.removeEventListener('abort', cancel);
      if (timedOut || streamHooks?.signal?.aborted) {
        streamHooks?.onFailure?.(timedOut ? '规划超时，已丢弃未完成的输出。' : '规划已取消。');
        resolve(null);
        return;
      }

      const parser = claudeParser ?? opencodeParser ?? genericStreamJsonParser;
      if (parser) {
        const flushed = parser.flush();
        if (flushed.terminalText) {
          streamHooks?.onTerminalChunk?.(flushed.terminalText);
        }
        if (flushed.assistantDelta) {
          streamHooks?.onAssistantDelta?.(flushed.assistantDelta);
        }
        let finalText = parser.getFinalAssistantText();
        if (streamHooks?.toolFree) {
          const outcome = readClaudePlanningResult(rawStdout, code, timedOut, !!streamHooks.signal?.aborted, modelWarning);
          if (outcome.model) {
            effectiveModel = outcome.model;
            streamHooks.onModel?.(outcome.model);
          }
          if (outcome.error) streamHooks.onFailure?.(outcome.error);
          finalText = outcome.text ?? '';
        }
        const agg = parser.getAggregatedTokens();
        if (agg) {
          this.deps.quotaTracker?.reconcileApiTelemetry(
            supervisor.id,
            effectiveModel ?? `${supervisor.id}-default`,
            {
              promptTokens: agg.inputTokens,
              completionTokens: agg.outputTokens,
              totalTokens: agg.totalTokens,
            },
            estPrompt,
            cliEstCompletion
          );
        } else if (finalText && cliEstCompletion === 0) {
          this.deps.quotaTracker?.recordStreamDeltaTokens(supervisor.id, finalText, effectiveModel);
        }
        if (sessionId) {
          this.broadcastAgentsUpdated(sessionId);
        }
        resolve((code === 0 || timedOut) && finalText ? finalText : null);
        return;
      }

      if (codexParser) {
        const flushed = codexParser.flush();
        if (flushed.assistantDelta) {
          streamHooks?.onAssistantDelta?.(flushed.assistantDelta);
        }
        const tokMatch = rawStdout.match(
          /(?:tokens?\s*used|total[_\s]*tokens?)\s*[:=]?\s*[\r\n]*([\d,.]+)/i
        );
        const reportedTotal = tokMatch?.[1] ? Number(tokMatch[1].replace(/,/g, '')) : 0;
        if (reportedTotal > 0) {
          this.deps.quotaTracker?.reconcileApiTelemetry(
            supervisor.id,
            effectiveModel ?? 'o4-mini',
            { totalTokens: reportedTotal },
            estPrompt,
            cliEstCompletion
          );
        }
        if (sessionId) {
          this.broadcastAgentsUpdated(sessionId);
        }
        const finalCodex =
          codexParser.getFinalAssistantText() || stripModelThinkingTags(rawStdout);
        resolve((code === 0 || timedOut) && finalCodex ? finalCodex : null);
        return;
      }

      if (sessionId) {
        this.broadcastAgentsUpdated(sessionId);
      }
      resolve((code === 0 || timedOut) ? stripModelThinkingTags(rawStdout) || null : null);
    };

    child.stdout?.on('data', (buf: Buffer) => {
      if (settled) return;
      const chunk = buf.toString('utf8');
      rawStdout += chunk;

      const structured = claudeParser ?? opencodeParser ?? genericStreamJsonParser;
      if (structured) {
        const res = structured.feed(chunk);
        if (res.terminalText) {
          streamHooks?.onTerminalChunk?.(res.terminalText);
          cliEstCompletion +=
            this.deps.quotaTracker?.recordStreamDeltaTokens(
              supervisor.id,
              res.terminalText,
              effectiveModel
            ) ?? 0;
        }
        if (res.assistantDelta) {
          streamHooks?.onAssistantDelta?.(res.assistantDelta);
        }
        return;
      }

      if (codexParser) {
        const res = codexParser.feed(chunk);
        if (res.terminalText) {
          streamHooks?.onTerminalChunk?.(res.terminalText.replace(/\n/g, '\r\n'));
        }
        if (res.assistantDelta) {
          streamHooks?.onAssistantDelta?.(res.assistantDelta);
          cliEstCompletion +=
            this.deps.quotaTracker?.recordStreamDeltaTokens(
              supervisor.id,
              res.assistantDelta,
              effectiveModel
            ) ?? 0;
        }
      }
    });

    child.stderr?.on('data', (buf: Buffer) => {
      const chunk = buf.toString('utf8');
      if (streamHooks?.toolFree) {
        modelWarning ||= /unrecognized_model|invalid model/i.test(chunk);
        return;
      }
      if (chunk.trim()) {
        streamHooks?.onTerminalChunk?.(`\x1b[90m${chunk.replace(/\n/g, '\r\n')}\x1b[0m`);
      }
    });

    child.on('error', () => {
      if (settled) return;
      streamHooks?.onFailure?.(streamHooks.signal?.aborted ? '规划已取消。' : 'Claude CLI 启动失败，请检查程序路径和运行权限。');
      settled = true;
      clearTimeout(timer);
      streamHooks?.signal?.removeEventListener('abort', cancel);
      if (sessionId) {
        this.broadcastAgentsUpdated(sessionId);
      }
      resolve(null);
    });

    streamHooks?.signal?.addEventListener('abort', cancel, { once: true });
    if (viaStdin && child.stdin) {
      child.stdin.on('error', () => { if (!settled) cancel(); });
      child.stdin.end(prompt);
    }
    child.on('close', (code) => {
      finish(code);
    });
  });
}

export function buildSupervisorPlanningPromptParts(this: Port,
  params: {
    session: { workspacePath: string };
    userGoal: string;
    attachments: Attachment[];
    matchedSkill: SkillItem | null;
    prerequisiteSkills: SkillItem[];
    sessionMemory?: string;
    projectBlueprint?: string;
    repoMap?: string;
    memories: ProjectMemory[];
    feedbackHistory: string[];
    supervisorRoute?: ModelRouteDecision;
    workerRoutePreview?: ModelRouteDecision;
  },
  workers: AgentInfo[]
): {
  prompt: string;
  staticPrefix: string;
  dynamicSuffix: string;
  staticPrefixTokens: number;
  prefixHash: string;
} {
  const cliAtt = params.attachments.length === 0 ? '' : [
    '[附件资料摘要（仅供规划；不能调用工具读取附件路径）]',
    ...params.attachments.map((attachment) => `- ${attachment.originalName} (${attachment.kind})${
      attachment.previewText ? `：${attachment.previewText.slice(0, 2500)}` : '：未提供文本摘要'
    }`),
  ].join('\n');
  const memoryBlock =
    params.memories.length > 0
      ? params.memories
          .slice(0, 5)
          .map((m) => `- ${m.ruleSummary}`)
          .join('\n')
      : '暂无历史项目记忆';

  const workerList = workers
    .map((w) => `- ${w.id} (${w.displayName}, ${w.roleTag ?? w.kind})`)
    .join('\n');

  const feedbackBlock =
    params.feedbackHistory.length > 0
      ? `[用户修改意见历史]\n${params.feedbackHistory.map((f, i) => `${i + 1}. ${f}`).join('\n')}`
      : '';

  const supervisorPersona =
    this.deps.repo.getModelRoutingPolicy().supervisorSystemPrompt?.trim() ||
    DEFAULT_SUPERVISOR_SYSTEM_PROMPT;

  // 严格静态前缀（跨多轮请求逐字节不变，最大化触发 Prompt Prefix Cache）
  const staticPrefix = [
    `[皇冠主控管理者人设]\n${supervisorPersona}`,
    `你正在为工作区 ${params.session.workspacePath} 制定《技术执行与任务拆解方案书》。`,
    `[分层成本调度规范]\n主控当前使用最强思考模型（${params.supervisorRoute?.modelId || '旗舰模型'}）。请务必先把系统设计、数据流边界、目标文件清单与完整执行规范拆解清楚，再分派给下游低成本子 Agent 直接落地代码。`,
    params.projectBlueprint || '',
    prerequisiteSkillsSection(params.prerequisiteSkills),
    params.repoMap || '',
    `[项目长期记忆]\n${memoryBlock}`,
    `[可派发成员清单]\n${workerList}`,
  ]
    .filter(Boolean)
    .join('\n\n');

  // 动态后缀（含每轮变化的路由预览、会话记忆、修订意见、当前用户目标与附件）
  const dynamicSuffix = [
    params.workerRoutePreview
      ? `[本轮下游经济模型预览] ${params.workerRoutePreview.agentName} (${params.workerRoutePreview.modelId})`
      : '',
    matchedSkillSection(params.matchedSkill),
    params.sessionMemory || '',
    feedbackBlock,
    `[用户目标]\n${params.userGoal}`,
    cliAtt,
    `当前只读规划，不调用工具，不写入文件，不启动子 Agent；下方内容是待确认的编排蓝图。
请严格返回一个 JSON 对象（不要额外解释）。每项 ID 唯一；dependsOn 只引用同一方案中的任务 ID，且不得成环。
角色为 design / implement / verify / docs。独立任务的 writeScope 不得重叠；路径必须是工作区内相对路径（不含通配符或 ..）；实现与文档任务需声明非空写入范围。
先设计再实施，独立验收须依赖对应实施任务且 writeScope 为 []。acceptanceCriteria 必须具体且可验证。
如果目标无文件修改，可使用 design 或 verify 并声明空 writeScope。每阶段最多 12 项，超出时仍请按依赖完整列出所有任务（最多 120 项），系统将分阶段请求确认：
{
  "planMarkdown": "## 本轮目标与拆解\\n仅围绕当前 [用户目标] 给出 3~6 行核心思路与拆解要点（禁止罗列历史已完成任务、历史项目经验记忆、工作区路径或模型路由元信息）",
  "proposedTasks": [
    {
      "agentId": "成员id",
      "title": "子任务标题",
      "id": "implement_settings",
      "role": "implement",
      "dependsOn": [],
      "executionSpec": "详细执行规范（明确输入/产出、边界与不要修改的范围）",
      "targetFiles": ["path/to/file"],
      "writeScope": ["path/to/file"],
      "acceptanceCriteria": ["一个可验证的完成条件"],
      "expectedArtifacts": ["一个预期交付产物（可选）"]
    }
  ]
}`,
  ]
    .filter(Boolean)
    .join('\n\n');

  const prompt = [staticPrefix, '---', dynamicSuffix].filter(Boolean).join('\n\n');
  const prefixHash = staticPrefix
    ? createHash('sha256').update(staticPrefix).digest('hex').slice(0, 16)
    : '';

  return {
    prompt,
    staticPrefix,
    dynamicSuffix,
    staticPrefixTokens: staticPrefix ? estimateTokenCount(staticPrefix) : 0,
    prefixHash,
  };
}

export function buildSupervisorPlanningPrompt(this: Port,
  params: Parameters<typeof buildSupervisorPlanningPromptParts>[0],
  workers: AgentInfo[]
): string {
  return this.buildSupervisorPlanningPromptParts(params, workers).prompt;
}

export function buildDeterministicPlanDraft(this: Port,
  params: {
    session: { workspacePath: string };
    supervisorId: string;
    userGoal: string;
    attachments: Attachment[];
    matchedSkill: SkillItem | null;
    prerequisiteSkills: SkillItem[];
    memories: ProjectMemory[];
    feedbackHistory: string[];
    assessment: ComplexityAssessment;
    supervisorRoute?: ModelRouteDecision;
    workerRoutePreview?: ModelRouteDecision;
  },
  workers: AgentInfo[]
): PlanDraftResult {
  const primaryWorker = params.workerRoutePreview
    ? {
        id: params.workerRoutePreview.agentId,
        name: params.workerRoutePreview.agentId,
        displayName: params.workerRoutePreview.agentName,
        roleTag: '成本路由主力',
      }
    : workers[0] ?? {
        id: params.supervisorId,
        name: params.supervisorId,
        displayName: params.supervisorId,
        roleTag: '全栈架构师',
      };
  const secondaryWorker = workers.find((w) => w.id !== primaryWorker.id) ?? primaryWorker;

  const extractedFiles = this.extractFilePathsFromText(
    [
      params.userGoal,
      ...params.attachments.map((a) => a.previewText ?? ''),
    ].join('\n')
  );

  const attachmentNotes = params.attachments.map((att) => {
    const preview = att.previewText
      ? `\n  > 摘录：${att.previewText.slice(0, 180).replace(/\n+/g, ' ')}…`
      : '';
    return `- \`${att.originalName}\` (${att.kind}, ${(att.size / 1024).toFixed(1)} KB · \`${att.localPath}\`)${preview}`;
  });

  const feedbackLines = params.feedbackHistory.map(
    (f, idx) => `- 修订轮次 #${idx + 1}：${f}`
  );

  const isRevised = params.feedbackHistory.length > 0;
  const revisionInstruction = isRevised
    ? `\n\n### 修订补充要求\n${params.feedbackHistory[params.feedbackHistory.length - 1]}`
    : '';

  const needVerificationSplit = shouldSplitVerificationTask(
    params.userGoal,
    params.attachments,
    extractedFiles
  );
  const prerequisiteNames = params.prerequisiteSkills.map((s) => s.name).join('、');

  const proposedTasks: ProposedTask[] = [
    {
      id: 'task_1',
      dependsOn: [],
      role: 'implement',
      ...(extractedFiles.length > 0 ? { writeScope: extractedFiles.slice(0, 4) } : {}),
      acceptanceCriteria: ['满足本轮用户目标并提供可复核的结果。'],
      agentId: primaryWorker.id,
      agentName: primaryWorker.displayName,
      title: needVerificationSplit
        ? `核心实现：${params.userGoal.slice(0, 38)}`
        : params.userGoal.trim().slice(0, 46) || '指令执行',
      executionSpec: needVerificationSplit
        ? `基于目标需求「${params.userGoal}」在工作区 ${params.session.workspacePath} 落地核心代码实现。` +
          (prerequisiteNames
            ? `\n前置流程纪律：[${prerequisiteNames}]（先明确设计边界/定位根因，再改动并执行实证验收）。`
            : '') +
          (params.matchedSkill ? `\n严格遵循技能规范 [${params.matchedSkill.name}]。` : '') +
          revisionInstruction
        : `请直接响应用户指令「${params.userGoal}」，并输出清晰、完整的结果反馈（若无明确代码改动要求则无需扫描或修改无关文件）。` +
          (params.matchedSkill ? `\n可参考技能规范 [${params.matchedSkill.name}]。` : '') +
          revisionInstruction,
      targetFiles: extractedFiles.slice(0, 4),
      estimatedOrder: 1,
    },
  ];

  if (needVerificationSplit) {
    proposedTasks.push({
      id: 'task_2',
      dependsOn: ['task_1'],
      role: 'verify',
      writeScope: [],
      acceptanceCriteria: ['提供实际运行的检查命令与结果，记录发现的问题。'],
      agentId: secondaryWorker.id,
      agentName: secondaryWorker.displayName,
      title: '类型检查、边界验证与变更核验',
      executionSpec:
        `在核心实现通过后，对改动执行静态类型检查、异常边界核验与 Diff 验收；不修改工作区文件。` +
        revisionInstruction,
      targetFiles: extractedFiles.slice(0, 2),
      estimatedOrder: 2,
    });
  }

  const mdSections: string[] = [
    `## 本轮目标与拆解${isRevised ? `（修订版 #${params.feedbackHistory.length}）` : ''}`,
    `- **当前任务**：${params.userGoal}`,
  ];

  if (attachmentNotes.length > 0) {
    mdSections.push(`### 附件上下文\n${attachmentNotes.join('\n')}`);
  }

  if (feedbackLines.length > 0) {
    mdSections.push(`### 修订反馈\n${feedbackLines.join('\n')}`);
  }

  mdSections.push(
    `### 拟派发子任务清单\n` +
      proposedTasks
        .map(
          (t, idx) =>
            `${idx + 1}. **${t.title}** → 委派 \`${t.agentName}\` ${
              t.targetFiles.length > 0 ? `(目标文件: \`${t.targetFiles.join('`, `')}\`)` : ''
            }`
        )
        .join('\n')
  );

  return {
    planMarkdown: mdSections.join('\n\n'),
    proposedTasks: validateTaskGraph(proposedTasks),
  };
}

export function selectCandidateWorkers(this: Port,
  agents: AgentInfo[],
  supervisorId: string
): AgentInfo[] {
  const installed = agents.filter((a) => a.installed);
  if (installed.length > 0) {
    // 优先让非主控成员干活；若仅安装主控一个，则由主控降级承担纯净子任务
    const nonSupervisor = installed.filter((a) => a.id !== supervisorId);
    return nonSupervisor.length > 0 ? nonSupervisor : installed;
  }
  const supervisor = agents.find((a) => a.id === supervisorId);
  return supervisor ? [supervisor] : agents.slice(0, 2);
}

export function findAgentByIdOrName(this: Port, idOrName: string, supervisorId: string): AgentInfo | undefined {
  const all = this.getAgents(supervisorId);
  const lower = idOrName.toLowerCase();
  const compact = lower.replace(/\s+/g, '');
  const canonicalAlias = CLI_AGENT_ALIASES[compact] ?? CLI_AGENT_ALIASES[lower];
  return all.find(
    (a) =>
      a.id.toLowerCase() === lower ||
      (canonicalAlias !== undefined && a.id.toLowerCase() === canonicalAlias) ||
      a.name.toLowerCase() === lower ||
      a.displayName.toLowerCase() === lower
  );
}

export function extractFilePathsFromText(this: Port, text: string): string[] {
  const matches = text.match(/(?:packages|src|apps)\/[a-zA-Z0-9_.\-/]+\.[a-zA-Z0-9]+/g);
  if (!matches) return [];
  return Array.from(new Set(matches)).slice(0, 8);
}
