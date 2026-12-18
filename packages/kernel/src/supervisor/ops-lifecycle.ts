import { attemptLimit } from './repair.js';
import { assertPolicy } from './run-recovery.js';
import type { RunAttempt } from './run-evidence.js';
import { randomUUID } from 'node:crypto';
import {
  SUPERVISOR_STREAM_THREAD_ID,
  getRouteStageMeta,
  type AgentInfo,
  type InterveneThreadRequest,
  type ModelRouteDecision,
  type ProposedTask,
  type ThreadNode,
} from '@agent-office/shared';
import type { CallEntry } from '@agent-office/shared';
import { type ThreadRuntimeState, type ManagedRun } from './orchestration-support.js';

import type { OrchestrationPorts } from './orchestrator.js';

type Port = Pick<OrchestrationPorts,
  'activeThreads' |
  'appendThreadLog' |
  'broadcastAgentsUpdated' |
  'collectExecutionReceipt' |
  'deps' |
  'directMentionThreadIds' |
  'emit' |
  'endUnstarted' |
  'executeApiWorker' |
  'executeCliWorker' |
  'findAgentByIdOrName' |
  'flushThreadLog' |
  'inFlight' |
  'lastThreadLogPersistAt' |
  'persistManagedRun' |
  'planThinkingMap' |
  'planners' |
  'pruneMapHead' |
  'pruneSetHead' |
  'recomputeSessionCompletion' |
  'resetThreadStreamText' |
  'runBatches' |
  'runThreadLifecycle' |
  'scheduleManagedRuns' |
  'sessionAttachmentsCache' |
  'sessionLastGoal' |
  'sessionLastThinking' |
  'sessionPrerequisitesDisabled' |
  'shuttingDown' |
  'summarizingSessions' |
  'threadRouteMap' |
  'threadRunIdMap' |
  'threadSavedDiagChars' |
  'threadThinkingMap' |
  'threadUsageMap'
>;

// ============================================================================
// 终止全部与单线程干预
// ============================================================================

export async function stopAll(this: Port, sessionId: string): Promise<void> {
  this.planners.get(sessionId)?.abort();
  const session = this.deps.repo.getSessionById(sessionId);
  if (!session) return;

  for (const batch of this.runBatches.values()) {
    if (batch.sessionId === sessionId && batch.managed && !batch.feedbackEmitted) {
      const snapshot = this.deps.repo.getManagedRun(batch.runId);
      if (snapshot) this.deps.repo.saveManagedRun(batch.runId, {...snapshot, cancelled:true});
      batch.managed.cancelled = true;
      batch.managed.controller.abort();
    }
  }
  this.scheduleManagedRuns();
  for (const [threadId, runtime] of this.activeThreads.entries()) {
    if (runtime.sessionId !== sessionId) continue;
    runtime.abortedByUser = true;
    runtime.abortController.abort();
    this.deps.ptyManager.kill(threadId);
  }

  // Other resident projects still own their workers. The per-thread finally block
  // releases each overlay along with its execution slot; never clear the entire pool.

  const sysMsg = this.deps.repo.addMessage({
    sessionId,
    senderId: 'system',
    senderName: '系统',
    type: 'SYSTEM_EVENT',
    content: '已紧急终止当前会话全部活跃执行线程。',
    attachments: [],
  });
  this.emit({ type: 'MESSAGE_ADDED', message: sysMsg });

  const updated = this.deps.repo.updateSession(sessionId, {
    planStatus: 'IDLE',
  });
  if (updated) {
    this.emit({ type: 'SESSION_UPDATED', session: updated });
  }
  this.broadcastAgentsUpdated(sessionId);
}

/**
 * 服务关闭前中止全部活跃 PTY/API 线程，避免数据库关闭后尾流触发异常
 */
export async function shutdown(this: Port): Promise<void> {
  this.shuttingDown = true;
  for (const planner of this.planners.values()) planner.abort();
  const exits = [...this.activeThreads.values()].flatMap(r => r.closed ? [r.closed] : []);
  for (const batch of this.runBatches.values()) batch.managed?.controller.abort();
  for (const [threadId, runtime] of this.activeThreads.entries()) {
    runtime.abortedByUser = true;
    runtime.abortController.abort();
    try {
      this.deps.ptyManager.kill(threadId);
    } catch {
      // ignore
    }
  }
  // 对正常关闭给出有限的回执窗口。未收到退出事件的实例继续视为未知。
  await settleWithin(exits, 2000);
  // 已在运行的收尾（回读、集成、检查）在下一个检查点停止；等它们结束，调用方才可关闭数据库或删除目录。
  // 这些收尾可能仍在等执行成员的退出确认，所以先等它们，再取消退出确认。
  await settleWithin([...this.inFlight], 10_000);
  // 数据库随后关闭：仍处于退出确认中的执行成员不再重试或回调，迟到的退出一律忽略。
  try {
    this.deps.ptyManager.cancelExitConfirmations();
  } catch {
    // 未接入进程池（仅 API 执行成员的测试装配）时无需处理
  }
  this.activeThreads.clear();
}

async function settleWithin(work: readonly Promise<unknown>[], ms: number): Promise<void> {
  if (!work.length) return;
  let deadline: ReturnType<typeof setTimeout> | undefined;
  await Promise.race([Promise.all(work), new Promise<void>(resolve => { deadline = setTimeout(resolve, ms); })]);
  clearTimeout(deadline);
}

export async function interveneThread(this: Port,
  threadId: string,
  req: InterveneThreadRequest
): Promise<ThreadNode> {
  const thread = this.deps.repo.getThreadById(threadId);
  if (!thread) {
    throw new Error(`Thread not found: ${threadId}`);
  }

  const runtime = this.activeThreads.get(threadId);

  if (req.action === 'pause') {
    if (runtime) {
      runtime.paused = true;
      this.deps.ptyManager.pause(threadId);
      this.appendThreadLog(threadId, '\r\n[指挥官干预] 线程已暂停\r\n');
      this.flushThreadLog(threadId);
    }
    return this.deps.repo.getThreadById(threadId) ?? thread;
  }

  if (req.action === 'resume') {
    if (!runtime && thread.status === 'PENDING') this.scheduleManagedRuns();
    if (runtime) {
      runtime.paused = false;
      this.deps.ptyManager.resume(threadId);
      this.appendThreadLog(threadId, '\r\n[指挥官干预] 线程已恢复运行\r\n');
    }
    return this.deps.repo.getThreadById(threadId) ?? thread;
  }

  if (req.action === 'input' && req.input !== undefined) {
    const text = req.input;
    this.appendThreadLog(threadId, `\r\n[指挥官纠偏输入] ${text}\r\n`);
    this.deps.ptyManager.write(threadId, `${text}\n`);
    return this.deps.repo.getThreadById(threadId) ?? thread;
  }

  if (req.action === 'abort') {
    const batch = this.runBatches.get(this.threadRunIdMap.get(threadId) ?? '');
    const run = batch?.managed;
    const queuedId = run && [...run.threads].find(([, tid]) => tid === threadId)?.[0];
    if (batch && run && (runtime || (queuedId && run.states.get(queuedId) === 'pending'))) {
      const snapshot = this.deps.repo.getManagedRun(batch.runId);
      if (snapshot) this.deps.repo.saveManagedRun(batch.runId, {...snapshot, cancelled:true});
    }
    if (run && queuedId && run.states.get(queuedId) === 'pending') {
      this.endUnstarted(run, queuedId, '已由用户取消（未开始）');
      this.scheduleManagedRuns();
      return this.deps.repo.getThreadById(threadId) ?? thread;
    }
    if (!runtime) return thread;
    if (runtime) {
      runtime.abortedByUser = true;
      runtime.abortController.abort();
      this.deps.ptyManager.kill(threadId);
      this.flushThreadLog(threadId);
    }
    const updated = this.deps.repo.updateThread(threadId, {
      status: 'FAILED',
      latestLine: '已由指挥官手动终止',
      reworkReason: '用户手动终止',
    });
    if (updated) {
      this.emit({ type: 'THREAD_UPDATED', thread: updated });
      return updated;
    }
    return thread;
  }

  if (req.action === 'retry') {
    throw new Error('请重新提交方案：旧任务可能已被依赖或纳入候选，不能单独重跑');
  }

  return thread;
}

export function handlePtyInput(this: Port, threadId: string, data: string): void {
  this.deps.ptyManager.write(threadId, data);
}

export function handlePtyResize(this: Port, threadId: string, cols: number, rows: number): void {
  this.deps.ptyManager.resize(threadId, cols, rows);
}

// ============================================================================
// 预算以该任务持久化的尝试次数为准。
// ============================================================================

export async function runThreadLifecycle(this: Port,
  threadId: string,
  agent: AgentInfo,
  workspacePath: string,
  routeDecision: ModelRouteDecision | undefined,
  managed: { run: ManagedRun; task: ProposedTask; base: string },
): Promise<void> {
  const thread = this.deps.repo.getThreadById(threadId);
  if (!thread) return;

  const activeRoute = routeDecision ?? this.threadRouteMap.get(threadId);
  const abortController = new AbortController();
  const runtime: ThreadRuntimeState = {
    threadId,
    sessionId: thread.sessionId,
    agentId: agent.id,
    abortController,
    abortedByUser: false,
    paused: false,
    startedAt: Date.now(),
    exitCode: null,
    logBuffer: thread.logSnapshot || '',
    assistantOutput: '',
  };
  this.activeThreads.set(threadId, runtime);
  const cancel = () => { runtime.abortedByUser = true; abortController.abort(); };
  if (managed.run.controller.signal.aborted) cancel();
  else managed.run.controller.signal.addEventListener('abort', cancel, { once: true });

  try {
    if (managed.run.evidence.resumed) {
      await managed.run.integration!.assertReady();
      assertPolicy(this.deps.repo,this.deps.repo.getManagedRun(this.threadRunIdMap.get(threadId)!)!);
    }
    // 1. 准备 Git Worktree 隔离目录
    const worktreeCtx = await this.deps.worktreeManager.prepareWorktree(
      workspacePath,
      thread.sessionId,
      threadId,
      managed.base,
    );
    runtime.worktreeCtx = worktreeCtx;
    if (runtime.abortedByUser) throw new Error('任务已取消，未启动执行器');

    const runningThread = this.deps.repo.updateThread(threadId, {
      status: 'RUNNING',
      progress: 20,
      worktreePath: worktreeCtx.executionPath,
      latestLine: activeRoute
        ? `${agent.displayName} [${getRouteStageMeta(activeRoute.stage).label} · ${activeRoute.modelId}] 执行中`
        : `${agent.displayName} 已进入隔离工作区执行任务`,
    });
    if (runningThread) {
      this.emit({ type: 'THREAD_UPDATED', thread: runningThread });
    }

    this.deps.scanner.setAgentRuntimeOverlay(agent.id, {
      status: thread.attempt > 1 ? 'REWORKING' : 'RUNNING',
      progress: 25,
      currentTaskTitle: thread.title,
    });
    this.broadcastAgentsUpdated(thread.sessionId);

    const routeMeta = activeRoute ? getRouteStageMeta(activeRoute.stage) : null;
    this.appendThreadLog(
      threadId,
      `\x1b[36m[AgentOffice]\x1b[0m 启动执行成员: ${agent.displayName} (${agent.kind.toUpperCase()})\r\n` +
        (activeRoute && routeMeta
          ? `\x1b[36m[成本路由]\x1b[0m ${routeMeta.label} · 模型: ${activeRoute.modelId} · ${activeRoute.reason}\r\n`
          : '') +
        `\x1b[90m工作目录: ${worktreeCtx.executionPath}\x1b[0m\r\n` +
        `\x1b[90m尝试轮次: ${thread.attempt}/${thread.maxAttempts}\x1b[0m\r\n\r\n`
    );

    const batch = this.runBatches.get(this.threadRunIdMap.get(threadId) ?? '');
    if (!batch || !worktreeCtx.branchName) throw new Error('缺少执行批次或工作树');
    const {run, task, base} = managed;
    if (run.evidence.attempts.filter(a => a.taskId === task.id).length >= attemptLimit(thread.maxAttempts)) throw new Error('已达尝试上限');
    const attempt: RunAttempt = {
      id: randomUUID(), threadId, taskId:task.id, agentId:agent.id, input:base,
      dependencies:Object.fromEntries((task.dependsOn ?? []).map(id => [id, run.commits.get(id)!])),
      path:worktreeCtx.executionPath, branch:worktreeCtx.branchName, startedAt:Date.now(),
    };
    const meter:CallEntry = {id:attempt.id,role:'worker',attempt:thread.attempt,task:task.id,channel:agent.kind,
      model:activeRoute?.modelId ?? agent.modelId ?? 'unknown',source:'unknown',status:'pending'};
    runtime.meter=meter;
    (run.evidence.calls ??= []).push(meter);
    run.evidence.attempts.push(attempt);
    this.persistManagedRun(batch, 'RUNNING');
    let notify!: () => void;
    runtime.closed = new Promise<void>(resolve => { notify = resolve; });
    runtime.onClosed = code => {
      notify();
      if (attempt.exitedAt) return;
      attempt.exitedAt = Date.now();
      attempt.exitCode = code;
      meter.elapsedMs=attempt.exitedAt-attempt.startedAt;
      meter.status=runtime.abortedByUser?'interrupted':code===0?'completed':'failed';
      if (!batch.feedbackEmitted && !run.finalizing) this.persistManagedRun(batch, 'RUNNING');
    };
    // 2. 纯净模式执行（严禁挂载主控 MCP 工具）
    if (agent.kind === 'api') {
      runtime.exitCode = await this.executeApiWorker(
        runtime,
        agent,
        runningThread ?? thread,
        activeRoute
      );
    } else {
      runtime.exitCode = await this.executeCliWorker(
        runtime,
        agent,
        runningThread ?? thread,
        worktreeCtx.executionPath,
        activeRoute
      );
    }

    if (!runtime.awaitingExit) runtime.onClosed(runtime.exitCode);
    if (runtime.exitAbandoned) {
      // 超过确认时限仍有进程存活：判定失败、隔离工作树（不清理不复用），工位随 finally 释放。
      const { pids } = runtime.exitAbandoned;
      this.deps.worktreeManager.quarantineWorktree(worktreeCtx, '执行器退出后进程组仍有进程存活', pids);
      throw new Error(`执行器退出后仍有进程存活（PID ${pids.join(', ')}），工作树已隔离，不会清理或复用：${worktreeCtx.executionPath}`);
    }
    if (this.shuttingDown) return;
    if (runtime.awaitingExit && !attempt.exitedAt) throw new Error('执行器未确认退出，已保留现场');
    // 3. 进入验收审查
    this.flushThreadLog(threadId);
    const reviewingThread = this.deps.repo.updateThread(threadId, {
      status: 'REVIEWING',
      progress: 88,
      latestLine: '正在抓取 Diff 并进行质量验收...',
      logSnapshot: runtime.logBuffer,
    });
    if (reviewingThread) {
      this.emit({ type: 'THREAD_UPDATED', thread: reviewingThread });
    }

    // 不把启动失败时的合成状态、未知退出、用户终止或 API 返回当作 CLI 断点。
    if (runtime.awaitingExit && !runtime.abortedByUser && attempt.exitCode !== runtime.exitCode) {
      throw new Error('执行器退出码不一致，已保留现场');
    }
    const crashed = agent.kind === 'cli' && runtime.awaitingExit === true && !!attempt.exitedAt &&
      Number.isSafeInteger(runtime.exitCode) && runtime.exitCode !== 0 && !runtime.abortedByUser && !runtime.timedOut &&
      !runtime.abortController.signal.aborted && !run.cancelled;
    const checkpoint = crashed && !!this.deps.repo.getManagedRun(batch.runId)?.planId;
    const receipt = await this.collectExecutionReceipt({ threadId }, crashed);
    if (this.shuttingDown) return;
    attempt.receipt = receipt.status;
    if (checkpoint && receipt.status === 'FAILED' && !runtime.abortedByUser && !run.cancelled) {
      attempt.checkpoint = {kind:'cli-exit', model:meter.model};
      run.locks.set(task.id, agent.id);
      run.evidence.dismissed = false;
    }
    if (receipt.status === 'NEEDS_REWORK' && !runtime.abortedByUser && thread.attempt < thread.maxAttempts) {
      const retry = this.deps.repo.updateThread(threadId, {
        attempt: thread.attempt + 1, status: 'REWORKING', progress: 20,
        logSnapshot: '', receipt, reworkReason: receipt.summary, latestLine: receipt.summary,
      });
      if (retry) this.emit({ type: 'THREAD_UPDATED', thread: retry });
      await this.deps.worktreeManager.cleanupWorktree(worktreeCtx);
      this.resetThreadStreamText(threadId);
      await this.runThreadLifecycle(threadId, agent, workspacePath, activeRoute, managed);
      return;
    }
    if (receipt.status === 'PASSED' && !runtime.abortedByUser) {
      const integration = managed.run.integration;
      if (!integration) throw new Error('候选工作树不存在');
      await integration.stage(worktreeCtx, base, {writeScope:task.writeScope, readbackBlobs:runtime.readbackBlobs, onIntegrated:(before,after,files) => {
        attempt.fileCount = files.length;
        attempt.files = files.slice(0,64).map(name=>name.slice(0,400));
        attempt.before = before;
        attempt.after = after;
        run.commits.set(task.id, after);
        this.deps.repo.atomicRun(() => {
          this.deps.repo.updateThread(threadId, {receipt, status:'DONE', progress:100, latestLine:receipt.summary});
          this.persistManagedRun(batch, 'RUNNING');
        });
      }});
      await this.deps.worktreeManager.cleanupWorktree(worktreeCtx);
    } else {
      // 终态失败保留工作树便于检查，不能当作交付。
      receipt.status = 'FAILED';
    }
    this.threadSavedDiagChars.delete(threadId);
    this.flushThreadLog(threadId);
    const finalStatus = receipt.status === 'PASSED' ? 'DONE' : 'FAILED';
    const finalThread = this.deps.repo.updateThread(threadId, {
      status: finalStatus,
      progress: finalStatus === 'DONE' ? 100 : thread.progress,
      latestLine: receipt.summary,
      logSnapshot: runtime.logBuffer,
      receipt,
    });
    if (finalThread) {
      this.emit({ type: 'THREAD_UPDATED', thread: finalThread });
    }

    const doneText = `${agent.displayName} · ${thread.title} · ${(receipt.durationMs / 1000).toFixed(1)}s · [${
      finalStatus === 'DONE' ? '已回传 · 待批次验收' : '未通过 ✕'
    }]`;
    const existingCard = this.deps.repo
      .listMessagesBySession(thread.sessionId)
      .find((m) => m.type === 'THREAD_CARD' && m.linkedThreadId === threadId);

    if (existingCard) {
      const updatedCard = this.deps.repo.updateMessage(existingCard.id, {
        content: doneText,
      });
      if (updatedCard) {
        this.emit({ type: 'MESSAGE_UPDATED', message: updatedCard });
      }
    } else {
      const doneMsg = this.deps.repo.addMessage({
        sessionId: thread.sessionId,
        senderId: agent.id,
        senderName: agent.displayName,
        type: 'THREAD_CARD',
        content: doneText,
        attachments: [],
        linkedThreadId: threadId,
      });
      this.emit({ type: 'MESSAGE_ADDED', message: doneMsg });
    }
  } catch (err) {
    if(runtime.meter?.status==='pending') runtime.meter.status=runtime.abortedByUser?'interrupted':'failed';
    const msg = err instanceof Error ? err.message : String(err);
    this.appendThreadLog(threadId, `\r\n\x1b[31m[执行异常]\x1b[0m ${msg}\r\n`);
    this.flushThreadLog(threadId);
    const failed = this.deps.repo.updateThread(threadId, {
      status: 'FAILED',
      latestLine: msg,
      logSnapshot: runtime.logBuffer,
    });
    if (failed) {
      this.emit({ type: 'THREAD_UPDATED', thread: failed });
    }
  } finally {
    managed.run.controller.signal.removeEventListener('abort', cancel);
    if (this.activeThreads.get(threadId) === runtime) this.activeThreads.delete(threadId);
    this.lastThreadLogPersistAt.delete(threadId);
    try {
      this.deps.scanner.setAgentRuntimeOverlay(agent.id, null);
      this.recomputeSessionCompletion(thread.sessionId);
      this.broadcastAgentsUpdated(thread.sessionId);

    } catch {
      // 忽略服务关闭后异步收尾触发的数据库已关闭异常
    }
  }
}

/** 按 FIFO 淘汰历史运行期缓存，避免长期驻留导致 Node 堆内存增长 */
export function pruneRuntimeCaches(this: Port): void {
  while (this.runBatches.size > 30) {
    const older = [...this.runBatches.values()].find(b => b.feedbackEmitted);
    if (!older) break;
    for (const id of older.threadIds) this.threadRunIdMap.delete(id);
    this.runBatches.delete(older.runId);
  }
  this.pruneMapHead(this.threadThinkingMap, 80);
  this.pruneMapHead(this.threadRouteMap, 80);
  this.pruneMapHead(this.threadUsageMap, 80);
  this.pruneMapHead(this.lastThreadLogPersistAt, 80);
  this.pruneMapHead(this.threadSavedDiagChars, 80);
  this.pruneSetHead(this.directMentionThreadIds, 80);
  this.pruneMapHead(this.planThinkingMap, 40);
  this.pruneMapHead(this.sessionLastGoal, 30);
  this.pruneMapHead(this.sessionLastThinking, 30);
  this.pruneMapHead(this.sessionPrerequisitesDisabled, 30);
  this.pruneMapHead(this.sessionAttachmentsCache, 30);
}

/** 删除会话时同步释放其在编排引擎中的全部内存缓存 */
export function cleanupSessionState(this: Port, sessionId: string): void {
  this.sessionLastGoal.delete(sessionId);
  this.sessionLastThinking.delete(sessionId);
  this.sessionPrerequisitesDisabled.delete(sessionId);
  this.sessionAttachmentsCache.delete(sessionId);
  this.summarizingSessions.delete(sessionId);

  for (const [runId, batch] of this.runBatches.entries()) {
    if (batch.sessionId !== sessionId) continue;
    if (batch.managed && !batch.feedbackEmitted) {
      batch.managed.cancelled = true;
      batch.managed.controller.abort();
      const integration = batch.managed.integration;
      if (integration) void integration.close(integration.sourceRef !== integration.originalHead, t => this.deps.worktreeManager.guardCandidateRemoval(t)).catch(() => {});
    }
    for (const tid of batch.threadIds) {
      this.threadRunIdMap.delete(tid);
      this.threadThinkingMap.delete(tid);
      this.threadRouteMap.delete(tid);
      this.threadUsageMap.delete(tid);
      this.directMentionThreadIds.delete(tid);
      this.lastThreadLogPersistAt.delete(tid);
      this.threadSavedDiagChars.delete(tid);
    }
    batch.streamTextByThread.clear();
    this.runBatches.delete(runId);
  }

  for (const [tid, runtime] of this.activeThreads.entries()) {
    if (runtime.sessionId === sessionId) {
      runtime.abortController.abort();
      this.activeThreads.delete(tid);
      this.lastThreadLogPersistAt.delete(tid);
      this.threadSavedDiagChars.delete(tid);
    }
  }
}

/** 向右侧实时终端发送皇冠主控的流式终端输出 */
export function emitSupervisorTerminal(this: Port, sessionId: string, data: string, reset: boolean): void {
  if (!data && !reset) return;
  this.emit({
    type: 'PTY_DATA',
    threadId: SUPERVISOR_STREAM_THREAD_ID,
    sessionId,
    data,
    ...(reset ? { reset: true } : {}),
    timestamp: Date.now(),
  });
}

/** 重试/自动降级前重置该子线程的群聊流式片段缓存 */
export function resetThreadStreamText(this: Port, threadId: string): void {
  const runId = this.threadRunIdMap.get(threadId);
  if (!runId) return;
  const batch = this.runBatches.get(runId);
  if (!batch) return;
  batch.streamTextByThread.delete(threadId);
}

/** 将任意子 Agent（API / CLI）的纯文本增量实时推送到主群聊汇报卡片 */
export function pushRunStreamDelta(this: Port, thread: ThreadNode, delta: string): void {
  if (!delta) return;
  const runId = this.threadRunIdMap.get(thread.id);
  if (!runId) return;
  const batch = this.runBatches.get(runId);
  if (!batch || batch.feedbackEmitted || batch.managed) return;

  const prevText = batch.streamTextByThread.get(thread.id) ?? '';
  const nextText = prevText + delta;
  batch.streamTextByThread.set(thread.id, nextText);

  if (!batch.streamMessageId) {
    const session = this.deps.repo.getSessionById(batch.sessionId);
    const supervisorId = session?.supervisorAgentId ?? 'claude';
    const supervisor = this.findAgentByIdOrName(supervisorId, supervisorId);
    const placeholder = this.deps.repo.addMessage({
      sessionId: batch.sessionId,
      senderId: supervisorId,
      senderName: supervisor?.displayName ?? '执行汇报',
      type: 'EXECUTION_FEEDBACK',
      content: '',
      attachments: [],
      linkedThreadId: batch.threadIds[0] ?? thread.id,
    });
    batch.streamMessageId = placeholder.id;
    this.emit({
      type: 'MESSAGE_ADDED',
      message: { ...placeholder, streaming: true },
    });
  }

  let fullContent = nextText;
  if (batch.threadIds.length > 1) {
    const sections: string[] = [];
    for (const tid of batch.threadIds) {
      const text = batch.streamTextByThread.get(tid);
      if (!text || !text.trim()) continue;
      const thr = this.deps.repo.getThreadById(tid);
      sections.push(`#### 💬 ${thr?.agentName ?? tid} · 实时输出\n\n${text.trimEnd()}`);
    }
    fullContent = sections.join('\n\n---\n\n');
  }

  this.emit({
    type: 'MESSAGE_STREAM_DELTA',
    sessionId: batch.sessionId,
    messageId: batch.streamMessageId,
    delta,
    content: fullContent,
    timestamp: Date.now(),
  });

  const now = Date.now();
  if (now - batch.lastStreamPersistAt >= 600) {
    batch.lastStreamPersistAt = now;
    this.deps.repo.updateMessage(batch.streamMessageId, { content: fullContent });
  }
}
