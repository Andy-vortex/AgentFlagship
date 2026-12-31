import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import {
  Check,
  ChevronDown,
  Copy,
  Database,
  MessageSquareText,
  RefreshCw,
  Search,
  Trash2,
} from 'lucide-react';
import type { DispatchTranscriptItem } from '@agent-office/shared';
import { apiClient, type TokenEfficiencySummaryDto } from '../api/client';
import { useOfficeStore } from '../store/useOfficeStore';
import { formatTimeHms } from '../utils/format';
import { RouteStageBadge } from './ThinkingLevelBadge';
import { GUARD_COOLING_CLASS, GuardLabel } from './GuardLabel';
import { oneClickPerBurst } from './oneClick.ts';
import { agreesTo, useGuardCooling, whyNot } from './pressOrigin.ts';
import { useSecondPress } from './secondPress.ts';
import { useRefusal } from './useRefusal';

type ScopeFilter = 'all' | 'session';
type DispatchTypeFilter = 'all' | 'supervisor' | 'direct';

/**
 * 设置中心一级页签：主控派单对话记录（SQLite 持久化 + 历史派单兼容回填）
 */
export const DispatchLogsTab: React.FC = () => {
  const activeSession = useOfficeStore((s) => s.activeSession);
  const [logs, setLogs] = useState<DispatchTranscriptItem[]>([]);
  const [loading, setLoading] = useState(false);
  const [clearing, setClearing] = useState(false);
  const [notTaken, setNotTaken] = useState('');
  const { attempt, refusal } = useRefusal();
  const [scopeFilter, setScopeFilter] = useState<ScopeFilter>('all');
  const clearShowing = `${scopeFilter}:${logs.length}`;
  const clearGuardName = logs.length > 0 ? `clear-dispatch-logs ${clearShowing}` : '';
  const clearCooling = useGuardCooling(clearGuardName);
  const onClearChanged = useCallback(() => setNotTaken(''), []);
  const second = useSecondPress<string>(logs.length > 0 ? [clearShowing] : [], onClearChanged);
  const [typeFilter, setTypeFilter] = useState<DispatchTypeFilter>('all');
  const [searchQuery, setSearchQuery] = useState('');
  const [expandedLogId, setExpandedLogId] = useState<string | null>(null);
  const [copiedId, setCopiedId] = useState<string | null>(null);
  const [efficiency, setEfficiency] = useState<TokenEfficiencySummaryDto | null>(null);
  const [reloadTick, setReloadTick] = useState(0);
  const hasAutoExpandedRef = useRef(false);

  const loadLogs = useCallback(async () => {
    setLoading(true);
    try {
      const targetSessionId =
        scopeFilter === 'session' && activeSession?.id ? activeSession.id : undefined;
      const [res, effRes] = await Promise.all([
        apiClient.listDispatchTranscripts(50, targetSessionId),
        apiClient.getTokenEfficiency(targetSessionId).catch(() => null),
      ]);
      const nextLogs = res.logs ?? [];
      setLogs(nextLogs);
      if (effRes) setEfficiency(effRes);

      if (nextLogs.length === 0) {
        setExpandedLogId(null);
      } else if (!hasAutoExpandedRef.current) {
        setExpandedLogId(nextLogs[0].id);
        hasAutoExpandedRef.current = true;
      } else {
        setExpandedLogId((prev) =>
          prev && nextLogs.some((item) => item.id === prev) ? prev : nextLogs[0].id
        );
      }
    } catch {
      // 忽略瞬时轮询/网络错误
    } finally {
      setLoading(false);
    }
  }, [scopeFilter, activeSession?.id]);

  useEffect(() => {
    void loadLogs();
  }, [loadLogs, reloadTick]);

  const handleClear = async () => {
    if (clearing) return;
    setClearing(true);
    const targetSessionId =
      scopeFilter === 'session' && activeSession?.id ? activeSession.id : undefined;
    if (await attempt('clear', 'clearLogs', () => apiClient.clearDispatchTranscripts(targetSessionId))) {
      setReloadTick((n) => n + 1);
    }
    setClearing(false);
  };

  const handleCopyPrompt = async (id: string, prompt: string) => {
    try {
      await navigator.clipboard.writeText(prompt);
      setCopiedId(id);
      window.setTimeout(() => {
        setCopiedId((cur) => (cur === id ? null : cur));
      }, 1500);
    } catch {
      // 忽略剪贴板权限受限
    }
  };

  const filteredLogs = useMemo(() => {
    const q = searchQuery.trim().toLowerCase();
    return logs.filter((item) => {
      if (typeFilter === 'supervisor' && item.isDirectMention) return false;
      if (typeFilter === 'direct' && !item.isDirectMention) return false;
      if (!q) return true;
      const haystack = [
        item.taskTitle,
        item.workerAgentName,
        item.supervisorName,
        item.modelId,
        item.dispatchedPrompt,
      ]
        .join('\n')
        .toLowerCase();
      return haystack.includes(q);
    });
  }, [logs, typeFilter, searchQuery]);

  const { onClick: onClearAgree, ...clearAgreeProps } = agreesTo(
    clearGuardName,
    (waited) => {
      if (clearing) return false;
      if (!waited || second.press(clearShowing, clearShowing, false, waited) !== 'agree') {
        setNotTaken(whyNot('just-changed', '没有清空', '派单记录', '清空记录', 'clear'));
        return false;
      }
      setNotTaken('');
      void handleClear();
      return true;
    },
    (why) => setNotTaken(whyNot(why, '没有清空', '派单记录', '清空记录', 'clear')),
  );

  return (
    <div data-testid="routing-dispatch-transcripts" className="space-y-3">
      {/* 标题与持久化说明 */}
      <div data-focus-place {...oneClickPerBurst} className="flex flex-wrap items-start justify-between gap-2 pb-2 border-b border-ao-hairline">
        <div className="space-y-1">
          <h3 className="text-ao-body font-medium text-ao-primary flex items-center gap-1">
            <MessageSquareText className="w-3.5 h-3.5 text-ao-muted shrink-0" />
            <span>主控派单对话记录</span>
            <span className="text-ao-caption font-mono-tabular px-1  rounded-full bg-ao-elevated border border-ao-hairline text-ao-secondary">
              {filteredLogs.length}
              {filteredLogs.length !== logs.length ? ` / ${logs.length}` : ''} 条
            </span>
          </h3>
          <p className="text-ao-caption text-ao-muted flex items-center gap-1">
            <Database className="w-2.5 h-2.5 text-ao-muted shrink-0" />
            <span>已持久化至本地 SQLite，服务重启不丢失，并自动兼容回填历史派单任务。</span>
          </p>
        </div>

        <div className="flex items-center gap-1 shrink-0">
          <button
            type="button"
            disabled={loading}
            onClick={() => void loadLogs()}
            className="h-6 px-2 rounded-md text-ao-caption text-ao-secondary hover:text-ao-primary flex items-center gap-1 cursor-pointer disabled:opacity-50 ao-btn"
          >
            <RefreshCw className={`w-2.5 h-2.5 ${loading ? 'animate-spin' : ''}`} />
            <span>刷新</span>
          </button>
          <button
            type="button"
            disabled={logs.length === 0}
            aria-disabled={clearing || clearCooling || undefined}
            aria-busy={clearing || undefined}
            {...clearAgreeProps}
            onClick={clearing ? undefined : onClearAgree}
            title="清空已持久化的派单记录（不包含历史任务台账回填）"
            className={`h-6 px-2 rounded-md hover:bg-red-500/10 hover:border-red-500/30 text-ao-caption text-ao-secondary hover:text-red-500 flex items-center gap-1 cursor-pointer disabled:opacity-50 aria-disabled:opacity-50 ao-btn ${
              clearCooling && logs.length > 0 ? GUARD_COOLING_CLASS : ''
            }`}
          >
            <Trash2 className="w-2.5 h-2.5" />
            {clearing ? <span>清空中…</span> : <GuardLabel label="清空记录" cooling={clearCooling && logs.length > 0} />}
          </button>
        </div>
      </div>

      {notTaken && <p role="alert" className="text-ao-caption text-red-600 dark:text-red-400">{notTaken}</p>}
      {refusal('clear', '记录都还在。')}

      {/* Token 效率与省流归因看板 */}
      {efficiency && (
        <div
          data-testid="token-efficiency-strip"
          className="grid grid-cols-2 sm:grid-cols-4 gap-2"
        >
          <div className="p-2 rounded-lg bg-ao-canvas border border-ao-hairline">
            <div className="text-ao-caption text-ao-muted">总消耗 ({efficiency.totalCalls} 次)</div>
            <div className="text-ao-body font-semibold font-mono-tabular text-ao-primary mt-0.5">
              {efficiency.totalTokens.toLocaleString()} 词元
            </div>
            <div className="text-ao-caption text-ao-muted mt-0.5 truncate">
              规划 {efficiency.planningTokens.toLocaleString()} · 执行 {efficiency.workerTokens.toLocaleString()}
            </div>
          </div>

          <div className="p-2 rounded-lg bg-ao-canvas border border-ao-hairline">
            <div className="text-ao-caption text-ao-muted">静态前缀 & 缓存复用</div>
            <div className="text-ao-body font-semibold font-mono-tabular text-emerald-500 mt-0.5">
              {Math.round(efficiency.cacheablePrefixRatio * 100)}% 前缀
            </div>
            <div className="text-ao-caption text-ao-muted mt-0.5 truncate">
              命中 {efficiency.cachedPromptTokens.toLocaleString()} 词元 · 复用 {efficiency.prefixRepeatHits} 次
            </div>
          </div>

          <div className="p-2 rounded-lg bg-ao-canvas border border-ao-hairline">
            <div className="text-ao-caption text-ao-muted">精准 Context Pack 均值</div>
            <div className="text-ao-body font-semibold font-mono-tabular text-sky-500 mt-0.5">
              {efficiency.avgContextPackTokens.toLocaleString()} 词元
            </div>
            <div className="text-ao-caption text-ao-muted mt-0.5 truncate">
              仅注入目标骨架 + 1-Hop 契约
            </div>
          </div>

          <div className="p-2 rounded-lg bg-ao-canvas border border-ao-hairline">
            <div className="text-ao-caption text-ao-muted">返工占比与诊断节省</div>
            <div
              className={`text-ao-body font-semibold font-mono-tabular mt-0.5 ${
                efficiency.reworkWasteRatio > 0.25 ? 'text-amber-500' : 'text-ao-primary'
              }`}
            >
              {Math.round(efficiency.reworkWasteRatio * 100)}% 返工
            </div>
            <div className="text-ao-caption text-ao-muted mt-0.5 truncate">
              日志压缩省 {efficiency.totalSavedDiagChars.toLocaleString()} 字符
            </div>
          </div>
        </div>
      )}

      {/* 筛选与搜索栏 */}
      <div className="flex flex-wrap items-center gap-2">
        {/* 会话范围 */}
        <div className="inline-flex p-0.5 rounded-md bg-ao-canvas border border-ao-hairline">
          <button
            type="button"
            onClick={() => setScopeFilter('all')}
            className={`h-6 px-2 rounded-md text-ao-caption transition-colors cursor-pointer ${
              scopeFilter === 'all'
                ? 'bg-ao-surface text-ao-primary shadow-sm'
                : 'text-ao-muted hover:text-ao-primary'
            }`}
          >
            全部会话
          </button>
          <button
            type="button"
            disabled={!activeSession?.id}
            onClick={() => setScopeFilter('session')}
            className={`h-6 px-2 rounded-md text-ao-caption transition-colors cursor-pointer disabled:opacity-40 ${
              scopeFilter === 'session'
                ? 'bg-ao-surface text-ao-primary shadow-sm'
                : 'text-ao-muted hover:text-ao-primary'
            }`}
          >
            当前会话
          </button>
        </div>

        {/* 派单类型 */}
        <div className="inline-flex p-0.5 rounded-md bg-ao-canvas border border-ao-hairline">
          {(
            [
              { key: 'all', label: '全部' },
              { key: 'supervisor', label: '主控派单' },
              { key: 'direct', label: '@直通派单' },
            ] as const
          ).map((tab) => (
            <button
              key={tab.key}
              type="button"
              onClick={() => setTypeFilter(tab.key)}
              className={`h-6 px-2 rounded-md text-ao-caption transition-colors cursor-pointer ${
                typeFilter === tab.key
                  ? 'bg-ao-surface text-ao-primary shadow-sm'
                  : 'text-ao-muted hover:text-ao-primary'
              }`}
            >
              {tab.label}
            </button>
          ))}
        </div>

        {/* 关键词搜索 */}
        <div className="relative flex-1 min-w-[180px]">
          <Search className="w-3 h-3 text-ao-muted absolute left-2 top-1/2 -translate-y-1/2 pointer-events-none" />
          <input
            type="text"
            value={searchQuery}
            onChange={(e) => setSearchQuery(e.target.value)}
            placeholder="搜索任务标题、执行成员、模型或 Prompt 内容…"
            className="w-full h-6 pl-6 pr-2 rounded-md bg-ao-surface border border-ao-hairline focus:border-ao-strong outline-none text-ao-caption text-ao-primary placeholder:text-ao-muted"
          />
        </div>
      </div>

      {/* 派单记录列表 */}
      {filteredLogs.length === 0 ? (
        <div className="p-5 rounded-lg bg-ao-canvas border border-ao-hairline text-center space-y-1">
          <div className="text-ao-body text-ao-secondary">
            {logs.length === 0
              ? '暂无派单对话记录'
              : '当前筛选条件下没有匹配的派单记录'}
          </div>
          <div className="text-ao-caption text-ao-muted">
            {logs.length === 0
              ? '在群聊中由主控拆解派发任务或 @指定成员执行后，这里将持久化记录每次下发的完整 Prompt。'
              : '可尝试切换「全部会话 / 全部类型」或清空搜索关键词。'}
          </div>
        </div>
      ) : (
        <div className="space-y-2">
          {filteredLogs.map((log) => {
            const isOpen = expandedLogId === log.id;
            const isLegacy = log.id.startsWith('legacy_');
            return (
              <div
                key={log.id}
                className="rounded-lg bg-ao-canvas border border-ao-hairline overflow-hidden"
              >
                <button
                  type="button"
                  onClick={() => setExpandedLogId(isOpen ? null : log.id)}
                  className="w-full px-3 py-2 flex flex-wrap items-center justify-between gap-2 text-left hover:bg-ao-hover transition-colors cursor-pointer"
                >
                  <div className="flex items-center gap-1 min-w-0 flex-1 text-ao-caption">
                    <span className="font-medium text-ao-primary shrink-0">
                      {log.isDirectMention ? '@直通派单' : log.supervisorName} →{' '}
                      {log.workerAgentName}
                    </span>
                    <span className="text-ao-caption font-mono-tabular px-1  rounded bg-ao-elevated border border-ao-hairline text-ao-secondary shrink-0">
                      {log.modelId}
                    </span>
                    {log.routeStage && <RouteStageBadge stage={log.routeStage} compact />}
                    <span className="text-ao-secondary truncate">「{log.taskTitle}」</span>
                  </div>

                  <div className="flex items-center gap-1 shrink-0">
                    {isLegacy && (
                      <span className="text-ao-caption px-1  rounded bg-ao-elevated border border-ao-hairline text-ao-muted">
                        历史回填
                      </span>
                    )}
                    {log.prerequisiteSkills.length > 0 && (
                      <span className="text-ao-caption px-1  rounded bg-amber-500/12 border border-amber-500/30 text-amber-700 dark:text-amber-300">
                        前置 {log.prerequisiteSkills.length}
                      </span>
                    )}
                    <span className="text-ao-caption text-ao-muted font-mono-tabular">
                      {formatTimeHms(log.timestamp)}
                    </span>
                    <ChevronDown
                      className={`w-3 h-3 text-ao-muted transition-transform ${
                        isOpen ? 'rotate-180' : ''
                      }`}
                    />
                  </div>
                </button>

                {isOpen && (
                  <div className="px-3 py-2 border-t border-ao-hairline  space-y-2 text-ao-caption">
                    {log.prerequisiteSkills.length > 0 && (
                      <div className="flex flex-wrap items-center gap-1 text-ao-caption text-ao-muted">
                        <span>注入前置技能：</span>
                        {log.prerequisiteSkills.map((skill) => (
                          <span
                            key={skill}
                            className="px-1  rounded bg-amber-500/10 border border-amber-500/25 text-amber-700 dark:text-amber-300"
                          >
                            {skill}
                          </span>
                        ))}
                      </div>
                    )}

                    {log.systemPrompt && (
                      <div>
                        <div className="text-ao-caption text-ao-muted mb-1">System Prompt</div>
                        <pre className="p-2 rounded-md bg-ao-canvas border border-ao-hairline font-mono-tabular text-ao-secondary whitespace-pre-wrap break-words max-h-[160px] overflow-y-auto">
                          {log.systemPrompt}
                        </pre>
                      </div>
                    )}

                    <div>
                      <div className="flex items-center justify-between gap-2 mb-1">
                        <span className="text-ao-caption text-ao-muted">
                          实际下发给 {log.workerAgentName} 的完整 Prompt
                        </span>
                        <button
                          type="button"
                          onClick={() => void handleCopyPrompt(log.id, log.dispatchedPrompt)}
                          className="h-6 px-2 rounded-md text-ao-caption text-ao-secondary hover:text-ao-primary flex items-center gap-1 cursor-pointer ao-btn"
                        >
                          {copiedId === log.id ? (
                            <>
                              <Check className="w-2.5 h-2.5 text-emerald-500" />
                              <span>已复制</span>
                            </>
                          ) : (
                            <>
                              <Copy className="w-2.5 h-2.5" />
                              <span>复制 Prompt</span>
                            </>
                          )}
                        </button>
                      </div>
                      <pre className="p-2 rounded-md bg-ao-canvas border border-ao-hairline font-mono-tabular text-ao-primary whitespace-pre-wrap break-words max-h-[280px] overflow-y-auto">
                        {log.dispatchedPrompt}
                      </pre>
                    </div>
                  </div>
                )}
              </div>
            );
          })}
        </div>
      )}
    </div>
  );
};
