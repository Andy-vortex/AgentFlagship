import path from 'node:path';
import {
  getThinkingLevelMeta,
  type AgentInfo,
  type ModelRouteDecision,
  type ThinkingLevel,
  type ThreadNode,
} from '@agent-office/shared';
import { estimateTokenCount } from '../scanner/model-quota-tracker.js';
import { appendKernelLog } from '../utils/logger.js';
import {
  ClaudeStreamJsonParser,
  CodexLiveStreamParser,
  GenericStreamJsonParser,
  OpenCodeJsonStreamParser,
  StreamingThinkingFilter,
  stripAnsiAndControl,
} from './cli-output-cleaner.js';
import { measure, snapshotRate } from './accounting.js';
import { KILL_GRACE_MS, type ExitUnconfirmedInfo } from '../pty/pty-manager.js';
import { type ThreadRuntimeState, STREAM_JSON_CLI_IDS, buildPurifiedCliArgs } from './orchestration-support.js';

import type { OrchestrationPorts } from './orchestrator.js';

/** 请求停止后等待真实退出回报的上限：SIGKILL 宽限期之外再留出余量。 */
const STOP_CONFIRM_MS = KILL_GRACE_MS + 5000;

type Port = Pick<OrchestrationPorts,
  'appendThreadLog' |
  'broadcastAgentsUpdated' |
  'buildWorkerPromptWithRepoMap' |
  'deps' |
  'emit' |
  'flushThreadLog' |
  'pushRunStreamDelta' |
  'recordTelemetryMetric' |
  'recordWorkerDispatchTranscript' |
  'resetThreadStreamText' |
  'sessionLastThinking' |
  'threadSavedDiagChars' |
  'threadThinkingMap' |
  'threadUsageMap'
>;

export async function executeApiWorker(this: Port,
  runtime: ThreadRuntimeState,
  agent: AgentInfo,
  thread: ThreadNode,
  routeDecision?: ModelRouteDecision
): Promise<number> {
  const customAgent = this.deps.repo.getCustomAgentById(agent.id);
  const providerId = routeDecision?.providerId ?? customAgent?.providerId ?? agent.providerId;
  const provider = providerId ? this.deps.repo.getProviderRawById(providerId) : null;

  if (!provider || !provider.apiKey) {
    this.appendThreadLog(
      runtime.threadId,
      `\x1b[31m[配置缺失]\x1b[0m 未找到有效第三方服务商或 API Key，请在右上角 ⚙️ 设置中配置。\r\n`
    );
    return 1;
  }

  const modelId =
    (routeDecision?.modelId && routeDecision.modelId !== 'default-model'
      ? routeDecision.modelId
      : undefined) ??
    customAgent?.modelId ??
    agent.modelId ??
    provider.selectedModel ??
    'gpt-4o';
  const lockModelId = Boolean(
    routeDecision &&
      ['worker-free', 'worker-cheap', 'worker-fallback'].includes(routeDecision.stage)
  );
  const assessment =
    this.threadThinkingMap.get(thread.id) ??
    this.sessionLastThinking.get(thread.sessionId);
  const thinkingLevel: ThinkingLevel = assessment?.level ?? thread.thinkingLevel ?? 'medium';
  const thinkingMeta = getThinkingLevelMeta(thinkingLevel);
  const systemPrompt =
    customAgent?.systemPrompt ||
    `你是 ${agent.displayName}（${agent.roleTag ?? '工程师'}）。请严格按照任务规范输出高质量实现方案、代码补丁与验收总结。`;

  let effectiveModelId = modelId;
  const workerPromptBundle = await this.buildWorkerPromptWithRepoMap(thread, thinkingLevel);
  const workerPromptText = workerPromptBundle.prompt;
  const estPromptTokens =
    this.deps.quotaTracker?.recordPromptTokens(
      agent.id,
      `${systemPrompt}\n${workerPromptText}`,
      modelId
    ) ?? estimateTokenCount(`${systemPrompt}\n${workerPromptText}`);
  if(runtime.meter) Object.assign(runtime.meter,{input:estPromptTokens,source:'estimated',model:modelId,rate:snapshotRate(providerId,modelId)});
  let estCompletionTokens = 0;
  let lastStreamBroadcastAt = 0;
  let telemetryReconciled = false;
  const apiThinkingFilter = new StreamingThinkingFilter();

  const prevThreadUsage = this.threadUsageMap.get(thread.id) ?? {
    usedTokens: 0,
    promptTokens: 0,
    completionTokens: 0,
  };
  this.threadUsageMap.set(thread.id, {
    promptTokens: prevThreadUsage.promptTokens + estPromptTokens,
    completionTokens: prevThreadUsage.completionTokens,
    tokenSource: prevThreadUsage.usedTokens && prevThreadUsage.tokenSource !== 'estimated' ? 'mixed' : 'estimated',
    usedTokens: prevThreadUsage.usedTokens + estPromptTokens,
  });
  this.broadcastAgentsUpdated(thread.sessionId);

  try {
    this.recordWorkerDispatchTranscript({
      thread,
      workerAgent: agent,
      modelId,
      routeStage: routeDecision?.stage,
      dispatchedPrompt: workerPromptText,
      systemPrompt,
      thinkingLevel,
    });

    this.appendThreadLog(
      runtime.threadId,
      `\x1b[32m[API 推理]\x1b[0m 模型: ${modelId} (${provider.name})\r\n` +
        `\x1b[36m[思考调度]\x1b[0m ${thinkingMeta.label} (${thinkingLevel.toUpperCase()})${
          assessment ? ` · 评分 ${assessment.score}/100 · ${assessment.reasons.join('；')}` : ''
        }\r\n\r\n`
    );

    await this.deps.providerRouter.generateResponse({
      provider,
      modelId,
      thinkingLevel,
      lockModelId,
      systemPrompt,
      userPrompt: workerPromptText,
      attachments: thread.attachments,
      abortSignal: runtime.abortController.signal,
      onEffectiveModel: (resolution) => {
        effectiveModelId = resolution.modelId;
        if(runtime.meter) Object.assign(runtime.meter,{model:effectiveModelId,rate:snapshotRate(providerId,effectiveModelId)});
        this.deps.quotaTracker?.setAgentThinkingLevel(
          agent.id,
          thinkingLevel,
          resolution.modelId
        );
        if (resolution.switched && resolution.switchReason) {
          this.appendThreadLog(
            runtime.threadId,
            `\x1b[35m[模型自适应切换]\x1b[0m ${resolution.switchReason}\r\n\r\n`
          );
          const curThread = this.deps.repo.getThreadById(runtime.threadId);
          if (curThread) {
            this.emit({
              type: 'THREAD_UPDATED',
              thread: {
                ...curThread,
                modelId: resolution.modelId,
              },
            });
          }
        }
        this.broadcastAgentsUpdated(thread.sessionId);
      },
      onChunk: (delta) => {
        this.appendThreadLog(runtime.threadId, delta.replace(/\n/g, '\r\n'));
        const cleanDelta = apiThinkingFilter.feed(delta);
        if (cleanDelta) {
          runtime.assistantOutput = (runtime.assistantOutput + cleanDelta).slice(-32_000);
          this.pushRunStreamDelta(thread, cleanDelta);
        }
        const deltaTok =
          this.deps.quotaTracker?.recordStreamDeltaTokens(agent.id, delta, effectiveModelId) ??
          estimateTokenCount(delta);
        estCompletionTokens += deltaTok;
        if(runtime.meter && !telemetryReconciled) runtime.meter.output=estCompletionTokens;
        const curUsage = this.threadUsageMap.get(thread.id) ?? {
          usedTokens: 0,
          promptTokens: 0,
          completionTokens: 0,
        };
        this.threadUsageMap.set(thread.id, {
          promptTokens: curUsage.promptTokens,
          completionTokens: curUsage.completionTokens + deltaTok,
          tokenSource: curUsage.tokenSource,
          usedTokens: curUsage.usedTokens + deltaTok,
        });
        const now = Date.now();
        if (now - lastStreamBroadcastAt >= 500) {
          lastStreamBroadcastAt = now;
          this.broadcastAgentsUpdated(thread.sessionId);
          const curThread = this.deps.repo.getThreadById(runtime.threadId);
          if (curThread) {
            this.emit({ type: 'THREAD_UPDATED', thread: curThread });
          }
        }
      },
      onTelemetry: (telemetry) => {
        telemetryReconciled = true;
        if(runtime.meter) measure(runtime.meter,telemetry,'estimated');
        this.deps.quotaTracker?.reconcileApiTelemetry(
          agent.id,
          effectiveModelId,
          telemetry,
          estPromptTokens,
          estCompletionTokens
        );
        const reportedSource = telemetry.measurement ?? (telemetry.totalTokens != null || (telemetry.promptTokens != null && telemetry.completionTokens != null)
          ? 'api' : telemetry.promptTokens != null || telemetry.completionTokens != null ? 'mixed' : 'estimated');
        const actualPrompt = telemetry.promptTokens ?? estPromptTokens;
        const actualCompletion = telemetry.completionTokens ?? estCompletionTokens;
        const actualTotal = telemetry.totalTokens ?? actualPrompt + actualCompletion;
        const curUsage = this.threadUsageMap.get(thread.id) ?? {
          usedTokens: 0,
          promptTokens: 0,
          completionTokens: 0,
        };
        const calibratedPrompt = Math.max(
          0,
          curUsage.promptTokens + (actualPrompt - estPromptTokens)
        );
        const calibratedCompletion = Math.max(
          0,
          curUsage.completionTokens + (actualCompletion - estCompletionTokens)
        );
        const calibratedTotal = Math.max(
          0,
          curUsage.usedTokens + (actualTotal - (estPromptTokens + estCompletionTokens))
        );
        this.threadUsageMap.set(thread.id, {
          promptTokens: calibratedPrompt,
          completionTokens: calibratedCompletion,
          tokenSource: prevThreadUsage.usedTokens && prevThreadUsage.tokenSource !== reportedSource ? 'mixed' : reportedSource,
          usedTokens: calibratedTotal,
        });
        const consumedSavedDiag = this.threadSavedDiagChars.get(thread.id) ?? 0;
        if (consumedSavedDiag > 0) this.threadSavedDiagChars.delete(thread.id);
        this.recordTelemetryMetric({
          sessionId: thread.sessionId,
          threadId: thread.id,
          agentId: agent.id,
          agentName: agent.displayName,
          modelId: effectiveModelId,
          phase: thread.attempt > 1 ? 'rework' : 'worker',
          attempt: thread.attempt,
          promptTokens: actualPrompt,
          completionTokens: actualCompletion,
          cachedPromptTokens: telemetry.cachedPromptTokens ?? 0,
          staticPrefixTokens: workerPromptBundle.staticPrefixTokens,
          contextPackTokens: workerPromptBundle.contextPackTokens,
          prefixHash: workerPromptBundle.prefixHash,
          savedDiagChars: consumedSavedDiag,
        });
        this.broadcastAgentsUpdated(thread.sessionId);
        const curThread = this.deps.repo.getThreadById(runtime.threadId);
        if (curThread) {
          this.emit({ type: 'THREAD_UPDATED', thread: curThread });
        }
      },
    });

    const flushedApiTail = apiThinkingFilter.flush();
    if (flushedApiTail) {
      runtime.assistantOutput = (runtime.assistantOutput + flushedApiTail).slice(-32_000);
      this.pushRunStreamDelta(thread, flushedApiTail);
    }
    this.appendThreadLog(runtime.threadId, `\r\n\r\n\x1b[32m[AgentOffice 执行完成]\x1b[0m\r\n`);
    return 0;
  } catch (err) {
    // 请求在未产生任何输出 token 前即失败（如 404/429/500），回滚本轮预估 Prompt 用量避免污染累计统计
    if (!telemetryReconciled && estCompletionTokens === 0 && estPromptTokens > 0) {
      this.deps.quotaTracker?.reconcileApiTelemetry(
        agent.id,
        effectiveModelId,
        {
          promptTokens: 0,
          completionTokens: 0,
          totalTokens: 0,
        },
        estPromptTokens,
        0
      );
      const curUsage = this.threadUsageMap.get(thread.id);
      if (curUsage) {
        this.threadUsageMap.set(thread.id, {
          promptTokens: Math.max(0, curUsage.promptTokens - estPromptTokens),
          completionTokens: curUsage.completionTokens,
          tokenSource: prevThreadUsage.tokenSource,
          usedTokens: Math.max(0, curUsage.usedTokens - estPromptTokens),
        });
      }
      this.broadcastAgentsUpdated(thread.sessionId);
    }
    const msg = err instanceof Error ? err.message : String(err);
    this.appendThreadLog(runtime.threadId, `\r\n\x1b[31m[API 调用失败]\x1b[0m ${msg}\r\n`);
    return 1;
  }
}

export async function executeCliWorker(this: Port,
  runtime: ThreadRuntimeState,
  agent: AgentInfo,
  thread: ThreadNode,
  executionDir: string,
  routeDecision?: ModelRouteDecision
): Promise<number> {
  if (!agent.installed || !agent.executablePath) {
    this.appendThreadLog(
      runtime.threadId,
      `\x1b[33m[CLI 未安装]\x1b[0m 本机未检测到 ${agent.displayName} (${agent.name})，请在「⚙️ 设置 -> CLI 招聘商店」点击一键安装。\r\n`
    );
    return 1;
  }

  const assessment =
    this.threadThinkingMap.get(thread.id) ??
    this.sessionLastThinking.get(thread.sessionId);
  const thinkingLevel: ThinkingLevel = assessment?.level ?? thread.thinkingLevel ?? 'medium';
  const thinkingMeta = getThinkingLevelMeta(thinkingLevel);
  const explicitCliOverride = this.deps.repo.getCliModelOverrides()[agent.id]?.trim();
  const modelOverride =
    explicitCliOverride ||
    (routeDecision?.targetKind === 'cli' &&
    routeDecision.modelId &&
    routeDecision.modelId !== 'default-model' &&
    routeDecision.modelId !== agent.quota?.modelId
      ? routeDecision.modelId
      : routeDecision?.stage === 'worker-fallback'
        ? routeDecision.modelId
        : undefined);

  const cliPromptBundle = await this.buildWorkerPromptWithRepoMap(thread, thinkingLevel);
  const cliPrompt = cliPromptBundle.prompt;
  const cliEffectiveModel =
    modelOverride ?? agent.quota?.modelId ?? agent.modelId ?? undefined;
  this.recordWorkerDispatchTranscript({
    thread,
    workerAgent: agent,
    modelId: cliEffectiveModel ?? 'default-model',
    routeStage: routeDecision?.stage,
    dispatchedPrompt: cliPrompt,
    thinkingLevel,
  });
  const cliPromptTokens =
    this.deps.quotaTracker?.recordPromptTokens(agent.id, cliPrompt, cliEffectiveModel) ??
    estimateTokenCount(cliPrompt);
  if(runtime.meter) Object.assign(runtime.meter,{input:cliPromptTokens,source:'estimated',model:cliEffectiveModel ?? 'unknown'});
  const prevCliUsage = this.threadUsageMap.get(thread.id) ?? {
    usedTokens: 0,
    promptTokens: 0,
    completionTokens: 0,
  };
  this.threadUsageMap.set(thread.id, {
    promptTokens: prevCliUsage.promptTokens + cliPromptTokens,
    completionTokens: prevCliUsage.completionTokens,
    tokenSource: prevCliUsage.usedTokens && prevCliUsage.tokenSource !== 'estimated' ? 'mixed' : 'estimated',
    usedTokens: prevCliUsage.usedTokens + cliPromptTokens,
  });
  this.broadcastAgentsUpdated(thread.sessionId);

  const { args, envPatch } = buildPurifiedCliArgs(
    agent.id,
    cliPrompt,
    executionDir,
    thinkingLevel,
    modelOverride
  );
  const effortFlagPreview =
    agent.id === 'claude'
      ? `--effort ${thinkingLevel}${modelOverride ? ` --model ${modelOverride}` : ''}`
      : agent.id === 'codex'
        ? `-c model_reasoning_effort=${thinkingLevel}${modelOverride ? ` -m ${modelOverride}` : ''}`
        : agent.id === 'antigravity'
          ? `--effort ${thinkingLevel} --output-format stream-json${modelOverride ? ` --model ${modelOverride}` : ''}`
          : agent.id === 'grok'
            ? `--output-format streaming-json${modelOverride ? ` -m ${modelOverride}` : ''}`
            : agent.id === 'copilot'
              ? `--output-format json${modelOverride ? ` --model ${modelOverride}` : ''}`
              : STREAM_JSON_CLI_IDS.has(agent.id)
                ? `--output-format stream-json${modelOverride ? ` --model ${modelOverride}` : ''}`
                : modelOverride
                  ? `-m ${modelOverride}`
                  : '';

  this.appendThreadLog(
    runtime.threadId,
    `\x1b[36m[思考调度]\x1b[0m ${thinkingMeta.label} (${thinkingLevel.toUpperCase()})${
      assessment ? ` · 评分 ${assessment.score}/100 · ${assessment.reasons.join('；')}` : ''
    }\r\n` +
      `\x1b[90m$ ${path.basename(agent.executablePath)} ${effortFlagPreview ? `${effortFlagPreview} ` : ''}<prompt (${cliPrompt.length} chars)>\x1b[0m\r\n`
  );

  const opencodeParser = agent.id === 'opencode' ? new OpenCodeJsonStreamParser() : null;
  const claudeParser = agent.id === 'claude' ? new ClaudeStreamJsonParser() : null;
  const codexParser = agent.id === 'codex' ? new CodexLiveStreamParser() : null;
  const genericStreamJsonParser = STREAM_JSON_CLI_IDS.has(agent.id)
    ? new GenericStreamJsonParser()
    : null;
  const genericThinkingFilter =
    !opencodeParser && !claudeParser && !codexParser && !genericStreamJsonParser
      ? new StreamingThinkingFilter()
      : null;
  let genericLineBuffer = '';
  let cliEstCompletion = 0;

  let cliFinalAggTokens: { inputTokens?: number; outputTokens?: number } | null = null;
  const finalizeCliOutputs = () => {
    if (opencodeParser) {
      const flushed = opencodeParser.flush();
      if (flushed.terminalText) {
        this.appendThreadLog(runtime.threadId, flushed.terminalText);
      }
      if (flushed.resetAssistant) {
        this.resetThreadStreamText(thread.id);
      }
      if (flushed.assistantDelta) {
        this.pushRunStreamDelta(thread, flushed.assistantDelta);
      }
      const finalText = opencodeParser.getFinalAssistantText();
      if (finalText) {
        runtime.assistantOutput = finalText.slice(-32_000);
      }
      const agg = opencodeParser.getAggregatedTokens();
      if (agg) {
        cliFinalAggTokens = { inputTokens: agg.inputTokens, outputTokens: agg.outputTokens };
        this.deps.quotaTracker?.reconcileApiTelemetry(
          agent.id,
          cliEffectiveModel ?? agent.modelId ?? 'opencode-default',
          {
            promptTokens: agg.inputTokens,
            completionTokens: agg.outputTokens,
            totalTokens: agg.totalTokens,
          },
          cliPromptTokens,
          cliEstCompletion
        );
        this.broadcastAgentsUpdated(thread.sessionId);
      }
    } else if (claudeParser) {
      const flushed = claudeParser.flush();
      if (flushed.terminalText) {
        this.appendThreadLog(runtime.threadId, flushed.terminalText);
      }
      if (flushed.resetAssistant) {
        this.resetThreadStreamText(thread.id);
      }
      if (flushed.assistantDelta) {
        this.pushRunStreamDelta(thread, flushed.assistantDelta);
      }
      const finalText = claudeParser.getFinalAssistantText();
      if (finalText) {
        runtime.assistantOutput = finalText.slice(-32_000);
      }
      const agg = claudeParser.getAggregatedTokens();
      if (agg) {
        cliFinalAggTokens = { inputTokens: agg.inputTokens, outputTokens: agg.outputTokens };
        this.deps.quotaTracker?.reconcileApiTelemetry(
          agent.id,
          cliEffectiveModel ?? agent.modelId ?? 'claude-default',
          {
            promptTokens: agg.inputTokens,
            completionTokens: agg.outputTokens,
            totalTokens: agg.totalTokens,
          },
          cliPromptTokens,
          cliEstCompletion
        );
        this.broadcastAgentsUpdated(thread.sessionId);
      }
    } else if (codexParser) {
      const flushed = codexParser.flush();
      if (flushed.resetAssistant) {
        this.resetThreadStreamText(thread.id);
      }
      if (flushed.assistantDelta) {
        this.pushRunStreamDelta(thread, flushed.assistantDelta);
      }
      if (!runtime.assistantOutput) {
        const finalText = codexParser.getFinalAssistantText();
        if (finalText) {
          runtime.assistantOutput = finalText.slice(-32_000);
        }
      }
    } else if (genericStreamJsonParser) {
      const flushed = genericStreamJsonParser.flush();
      if (flushed.terminalText) {
        this.appendThreadLog(runtime.threadId, flushed.terminalText);
      }
      if (flushed.resetAssistant) {
        this.resetThreadStreamText(thread.id);
      }
      if (flushed.assistantDelta) {
        this.pushRunStreamDelta(thread, flushed.assistantDelta);
      }
      const finalText = genericStreamJsonParser.getFinalAssistantText();
      if (finalText) {
        runtime.assistantOutput = finalText.slice(-32_000);
      }
      const agg = genericStreamJsonParser.getAggregatedTokens();
      if (agg) {
        cliFinalAggTokens = { inputTokens: agg.inputTokens, outputTokens: agg.outputTokens };
        this.deps.quotaTracker?.reconcileApiTelemetry(
          agent.id,
          cliEffectiveModel ?? agent.modelId ?? `${agent.id}-default`,
          {
            promptTokens: agg.inputTokens,
            completionTokens: agg.outputTokens,
            totalTokens: agg.totalTokens,
          },
          cliPromptTokens,
          cliEstCompletion
        );
        this.broadcastAgentsUpdated(thread.sessionId);
      }
    } else if (genericThinkingFilter) {
      const tail = genericLineBuffer;
      genericLineBuffer = '';
      const cleanedTail = tail.trim();
      const piece = cleanedTail && !cleanedTail.startsWith('[') ? `${cleanedTail}` : '';
      const rest = `${piece}${genericThinkingFilter.flush()}`;
      if (rest.trim()) {
        runtime.assistantOutput = (runtime.assistantOutput + rest).slice(-32_000);
        this.pushRunStreamDelta(thread, rest);
      }
    }
    this.flushThreadLog(runtime.threadId);
  };

  if (runtime.abortController.signal.aborted) return 1;
  runtime.awaitingExit = true;
  const workerTimeoutSec = Math.max(
    0,
    this.deps.repo.getModelRoutingPolicy().workerTimeoutSeconds ?? 600
  );

  return new Promise<number>((resolve) => {
    let settled = false;
    let stopping = false;
    let stopGuard: ReturnType<typeof setTimeout> | null = null;
    let lastQuotaBroadcastAt = 0;
    let lastProgressPersistAt = 0;
    // 已请求停止：收尾当前输出，等系统回报真实退出后再结算，工位随之释放。
    // 有限等待仍未回报时，执行成员转入退出未确认状态，由进程池继续重试并结算；
    // 进程池不受理时按未确认退出结算，由上层保留现场。
    const requestStop = () => {
      stopping = true;
      if (timeoutTimer) clearTimeout(timeoutTimer);
      this.deps.ptyManager.kill(runtime.threadId);
      finalizeCliOutputs();
      stopGuard = setTimeout(() => {
        if (settled) return;
        if (this.deps.ptyManager.markExitUnconfirmed(runtime.threadId)) return;
        settled = true;
        runtime.abortController.signal.removeEventListener('abort', onAbort);
        resolve(1);
      }, STOP_CONFIRM_MS);
    };
    const timeoutTimer: ReturnType<typeof setTimeout> | null =
      workerTimeoutSec > 0
        ? setTimeout(() => {
            if (settled || stopping) return;
            runtime.timedOut = true;
            this.appendThreadLog(
              runtime.threadId,
              `\r\n\x1b[33m[超时保护]\x1b[0m 子 CLI 执行超过 ${workerTimeoutSec} 秒，安全收尾当前输出。\r\n`
            );
            requestStop();
          }, workerTimeoutSec * 1000)
        : null;

    const onAbort = () => {
      if (settled || stopping) return;
      requestStop();
    };
    runtime.abortController.signal.addEventListener('abort', onAbort, { once: true });

    // 退出未确认：通过线程状态事件把原因带给界面，并写入内核日志。
    const onExitUnconfirmed = (info: ExitUnconfirmedInfo) => {
      const line = `退出未确认：${info.reason}（PID ${info.pids.join(', ')}），` +
        `每 ${info.retryMs / 1000} 秒重试结束进程组，最长等待 ${info.timeoutMs / 1000} 秒`;
      appendKernelLog('WARN', 'DISPATCH', `线程 ${runtime.threadId} ${line}`);
      this.appendThreadLog(runtime.threadId, `\r\n\x1b[33m[退出未确认]\x1b[0m ${line}\r\n`);
      try {
        const updated = this.deps.repo.updateThread(runtime.threadId, { latestLine: line });
        if (updated) this.emit({ type: 'THREAD_UPDATED', thread: updated });
      } catch {
        // 内核关闭后数据库不可用时忽略
      }
    };
    const onExitAbandoned = (info: ExitUnconfirmedInfo) => {
      runtime.exitAbandoned = { reason: info.reason, pids: info.pids };
      appendKernelLog('ERROR', 'DISPATCH',
        `线程 ${runtime.threadId} 等待 ${info.timeoutMs / 1000} 秒仍无法确认进程结束，存活 PID：${info.pids.join(', ')}`);
    };

    void this.deps.ptyManager
      .spawnProcess({
        id: runtime.threadId,
        command: agent.executablePath as string,
        args,
        cwd: executionDir,
        closeStdin: true,
        env: {
          ...envPatch,
          // 显式清空主控标识，防止子进程递归获取指挥权
          AGENT_OFFICE_ROLE: 'worker',
        },
        onData: (chunk) => {
          let quotaChanged = false;
          const structuredParser = opencodeParser ?? claudeParser ?? genericStreamJsonParser;
          if (structuredParser) {
            const parsed = structuredParser.feed(chunk);
            if (parsed.terminalText) {
              this.appendThreadLog(runtime.threadId, parsed.terminalText);
              const estOut =
                this.deps.quotaTracker?.recordStreamDeltaTokens(
                  agent.id,
                  parsed.terminalText,
                  cliEffectiveModel
                ) ?? 0;
              if (estOut > 0) {
                cliEstCompletion += estOut;
                quotaChanged = true;
              }
            }
            if (parsed.resetAssistant) {
              this.resetThreadStreamText(thread.id);
            }
            if (parsed.assistantDelta) {
              this.pushRunStreamDelta(thread, parsed.assistantDelta);
            }
            if (parsed.tokens?.outputTokens) {
              const curUsage = this.threadUsageMap.get(thread.id) ?? {
                usedTokens: 0,
                promptTokens: 0,
                completionTokens: 0,
              };
              const outTok = parsed.tokens.outputTokens;
              if(runtime.meter) measure(runtime.meter,{promptTokens:parsed.tokens.inputTokens,completionTokens:outTok},
                parsed.tokens.inputTokens===undefined?'mixed':'cli');
              this.threadUsageMap.set(thread.id, {
                promptTokens: parsed.tokens.inputTokens ?? curUsage.promptTokens,
                completionTokens: outTok,
                tokenSource: parsed.tokens.totalTokens != null || parsed.tokens.inputTokens != null ? 'cli' : 'mixed',
                usedTokens: parsed.tokens.totalTokens ?? (parsed.tokens.inputTokens ?? curUsage.promptTokens) + outTok,
              });
              quotaChanged = true;
            }
          } else {
            this.appendThreadLog(runtime.threadId, chunk);
            if (codexParser) {
              const parsedCodex = codexParser.feed(chunk);
              if (parsedCodex.assistantDelta) {
                this.pushRunStreamDelta(thread, parsedCodex.assistantDelta);
              }
            } else if (genericThinkingFilter) {
              const cleanChunk = stripAnsiAndControl(chunk);
              genericLineBuffer += cleanChunk;
              const lines = genericLineBuffer.split('\n');
              genericLineBuffer = lines.pop() ?? '';
              const kept: string[] = [];
              for (const rawLine of lines) {
                const t = rawLine.trim();
                if (
                  t.startsWith('[AgentOffice]') ||
                  t.startsWith('[思考调度]') ||
                  t.startsWith('[成本路由]') ||
                  t.startsWith('$ ')
                ) {
                  continue;
                }
                const filtered = genericThinkingFilter.feed(`${rawLine}\n`);
                if (filtered) kept.push(filtered);
              }
              const delta = kept.join('');
              if (delta) {
                runtime.assistantOutput = (runtime.assistantOutput + delta).slice(-32_000);
                this.pushRunStreamDelta(thread, delta);
              }
            }
            quotaChanged = this.deps.quotaTracker?.ingestPtyChunk(agent.id, chunk) ?? false;
            const outDelta = estimateTokenCount(chunk);
            if (outDelta > 0) {
              cliEstCompletion+=outDelta;
              const curUsage = this.threadUsageMap.get(thread.id) ?? {
                usedTokens: 0,
                promptTokens: 0,
                completionTokens: 0,
              };
              this.threadUsageMap.set(thread.id, {
                promptTokens: curUsage.promptTokens,
                completionTokens: curUsage.completionTokens + outDelta,
                tokenSource: curUsage.tokenSource === 'estimated' ? 'estimated' : 'mixed',
                usedTokens: curUsage.usedTokens + outDelta,
              });
            }
          }
          const now = Date.now();
          if (quotaChanged && now - lastQuotaBroadcastAt >= 600) {
            lastQuotaBroadcastAt = now;
            this.broadcastAgentsUpdated(thread.sessionId);
          }
          if (now - lastProgressPersistAt >= 500) {
            lastProgressPersistAt = now;
            try {
              const current = this.deps.repo.getThreadById(runtime.threadId);
              if (current && current.status === 'RUNNING') {
                const nextProgress = Math.min(82, current.progress + 3);
                const updated = this.deps.repo.updateThread(runtime.threadId, {
                  progress: nextProgress,
                });
                if (updated) {
                  this.emit({ type: 'THREAD_UPDATED', thread: updated });
                }
              }
            } catch {
              // 忽略内核关闭后残留流触发的数据库关闭异常
            }
          }
        },
        signal: runtime.abortController.signal,
        confirmGroupExit: { onUnconfirmed: onExitUnconfirmed, onAbandoned: onExitAbandoned },
        onClosed: code => {
          try { runtime.onClosed?.(code); } catch (error) { appendKernelLog('WARN', 'DISPATCH', '退出回执未保存', error); }
        },
        onExit: (code) => {
          if (settled) return;
          settled = true;
          if (timeoutTimer) clearTimeout(timeoutTimer);
          if (stopGuard) clearTimeout(stopGuard);
          runtime.abortController.signal.removeEventListener('abort', onAbort);
          if (stopping) {
            resolve(code);
            return;
          }
          finalizeCliOutputs();
          if(runtime.meter) {
            if(cliFinalAggTokens) measure(runtime.meter,{promptTokens:cliFinalAggTokens.inputTokens,completionTokens:cliFinalAggTokens.outputTokens},
              cliFinalAggTokens.inputTokens!=null && cliFinalAggTokens.outputTokens!=null?'cli':'mixed');
            if(runtime.meter.output===undefined && cliEstCompletion) runtime.meter.output=cliEstCompletion;
          }
          const recPrompt = cliFinalAggTokens?.inputTokens ?? cliPromptTokens;
          const recComp =
            cliFinalAggTokens?.outputTokens ??
            (runtime.meter?.output ?? cliEstCompletion);
          const consumedSavedDiag = this.threadSavedDiagChars.get(thread.id) ?? 0;
          if (consumedSavedDiag > 0) this.threadSavedDiagChars.delete(thread.id);
          this.recordTelemetryMetric({
            sessionId: thread.sessionId,
            threadId: thread.id,
            agentId: agent.id,
            agentName: agent.displayName,
            modelId: cliEffectiveModel ?? agent.modelId ?? 'default-model',
            phase: thread.attempt > 1 ? 'rework' : 'worker',
            attempt: thread.attempt,
            promptTokens: recPrompt,
            completionTokens: recComp,
            staticPrefixTokens: cliPromptBundle.staticPrefixTokens,
            contextPackTokens: cliPromptBundle.contextPackTokens,
            prefixHash: cliPromptBundle.prefixHash,
            savedDiagChars: consumedSavedDiag,
          });
          this.appendThreadLog(
            runtime.threadId,
            `\r\n\x1b[90m[进程退出 code=${code}]\x1b[0m\r\n`
          );
          this.broadcastAgentsUpdated(thread.sessionId);
          resolve(code);
        },
      })
      .then(() => {
        // 进程登记前就已超时，此时补发停止请求。
        if (stopping && !settled) this.deps.ptyManager.kill(runtime.threadId);
      })
      .catch((err) => {
        if (settled) return;
        settled = true;
        if (timeoutTimer) clearTimeout(timeoutTimer);
        if (stopGuard) clearTimeout(stopGuard);
        finalizeCliOutputs();
        runtime.awaitingExit = false;
        const msg = err instanceof Error ? err.message : String(err);
        this.appendThreadLog(runtime.threadId, `\r\n\x1b[31m[启动失败]\x1b[0m ${msg}\r\n`);
        resolve(1);
      });
  });
}
