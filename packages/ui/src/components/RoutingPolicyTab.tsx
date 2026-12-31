import { useEnabledSkills } from '../store/useEnabledSkills';
import React, { useCallback, useEffect, useMemo, useState } from 'react';
import {
  CheckCircle2,
  ChevronDown,
  Coins,
  Crown,
  Leaf,
  MessageSquareText,
  Play,
  RefreshCw,
  RotateCcw,
  Save,
  ShieldAlert,
  SlidersHorizontal,
  Trash2,
  XCircle,
} from 'lucide-react';
import {
  cliRoles,
  DEFAULT_SUPERVISOR_SYSTEM_PROMPT,
  normalizePlanningTimeouts,
  DEFAULT_WORKER_DISPATCH_PREFACE,
  summarizeRoutingPool,
  type ManualFallbackModel,
  type RoutingSimulationReport,
  type UpdateModelRoutingPolicyRequest,
} from '@agent-office/shared';
import { useOfficeStore } from '../store/useOfficeStore';
import { formatUsedTokensLabel } from '../utils/modelQuota';
import { explainAny, type UiError } from '../api/errors';
import { WHERE_TO_CHANGE } from '../org/refusal';
import { FormFailure } from './FormFailure';
import { GUARD_COOLING_CLASS, GuardLabel } from './GuardLabel';
import { oneClickPerBurst } from './oneClick.ts';
import { agreesTo, labelAgreesTo, useGuardCooling, whyNot } from './pressOrigin.ts';
import { RouteStageBadge } from './ThinkingLevelBadge';
import { useSecondPress } from './secondPress.ts';
import { WorkspaceCommandsPanel } from './WorkspaceCommandsPanel';

interface SettingToggleRowProps {
  title: string;
  description: string;
  checked: boolean;
  onChange: (checked: boolean) => void;
  testId?: string;
}

/**
 * macOS 风格策略开关行：左侧直白标题与说明，右侧圆润 Toggle Switch（内置 sr-only checkbox）
 */
const SettingToggleRow: React.FC<SettingToggleRowProps> = ({
  title,
  description,
  checked,
  onChange,
  testId,
}) => (
  <label className="px-4 py-3 flex items-center justify-between gap-4 cursor-pointer hover:bg-ao-hover transition-colors">
    <div className="min-w-0">
      <div className="text-ao-body font-medium text-ao-primary">{title}</div>
      <div className="text-ao-caption text-ao-muted mt-0.5">{description}</div>
    </div>
    <span className="relative inline-flex items-center shrink-0">
      <input
        type="checkbox"
        data-testid={testId}
        checked={checked}
        onChange={(e) => onChange(e.target.checked)}
        className="sr-only"
      />
      <span
        aria-hidden="true"
        className={`w-8 h-5 rounded-full p-0.5 transition-colors flex items-center ${
          checked ? 'bg-emerald-500' : 'bg-zinc-300 dark:bg-zinc-700'
        }`}
      >
        <span
          className={`w-4 h-4 rounded-full bg-white shadow-sm transition-transform ${
            checked ? 'translate-x-3' : 'translate-x-0'
          }`}
        />
      </span>
    </span>
  </label>
);

const TIMEOUT_PRESETS = [
  { label: '5 分钟', value: 300 },
  { label: '10 分钟', value: 600 },
  { label: '30 分钟', value: 1800 },
  { label: '不限时', value: 0 },
];

const GuardedVerifyCheck: React.FC<{
  check: 'test' | 'typecheck' | 'build';
  workspacePath: string;
  checked: boolean;
  onChange: (checked: boolean) => void;
  onNotTaken: (text: string) => void;
}> = ({ check, workspacePath, checked, onChange, onNotTaken }) => {
  const guardName = !checked && workspacePath ? `routing-verify ${workspacePath} ${check}` : '';
  const cooling = useGuardCooling(guardName);
  return (
    <label
      className={`inline-flex items-center gap-2 text-ao-body text-ao-primary rounded px-1.5 py-0.5 border border-transparent${
        workspacePath ? ' cursor-pointer' : ''
      }${cooling ? ` ${GUARD_COOLING_CLASS}` : ''}`}
      {...(guardName
        ? labelAgreesTo(
            `routing-verify ${workspacePath} ${check}`,
            () => {
              onNotTaken('');
              onChange(true);
            },
            (why) => onNotTaken(whyNot(why, '没有勾选', '自动验证说明', check)),
          )
        : {})}
    >
      <input
        type="checkbox"
        checked={checked}
        disabled={!workspacePath}
        aria-disabled={!workspacePath || cooling || undefined}
        onChange={(event) => { onNotTaken(''); onChange(event.target.checked); }}
        className="w-3 h-3 rounded accent-emerald-500"
      />
      <GuardLabel label={check} cooling={cooling} />
    </label>
  );
};

const GuardedCliReviewCheck: React.FC<{
  workspacePath: string;
  checked: boolean;
  onChange: (checked: boolean) => void;
  onNotTaken: (text: string) => void;
}> = ({ workspacePath, checked, onChange, onNotTaken }) => {
  const guardName = !checked && workspacePath ? `routing-cli-review ${workspacePath}` : '';
  const cooling = useGuardCooling(guardName);
  return (
    <label
      className={`mt-3 flex items-start gap-2 text-ao-body text-ao-primary rounded p-1.5 border border-transparent${
        workspacePath ? ' cursor-pointer' : ''
      }${cooling ? ` ${GUARD_COOLING_CLASS}` : ''}`}
      {...(guardName
        ? labelAgreesTo(
            `routing-cli-review ${workspacePath}`,
            () => {
              onNotTaken('');
              onChange(true);
            },
            (why) => onNotTaken(whyNot(why, '没有勾选', '主控复核说明', '允许 Claude CLI 主控只读复核此工作区')),
          )
        : {})}
    >
      <input
        type="checkbox"
        checked={checked}
        disabled={!workspacePath}
        aria-disabled={!workspacePath || cooling || undefined}
        onChange={(event) => { onNotTaken(''); onChange(event.target.checked); }}
        className="mt-0.5 accent-emerald-500"
      />
      <span>
        <GuardLabel label="允许 Claude CLI 主控只读复核此工作区。" cooling={cooling} />
        {' '}候选 Diff、目标和验收证据会发送给 CLI 配置的模型服务，可能产生费用。复核与已授权检查通过后可自动合入。
      </span>
    </label>
  );
};

/**
 * 设置中心页签：智能调度与省流（macOS 分组开关 + 兜底模型 + 默认折叠高级定制）
 */
function CapabilityMatrix() {
  const tools = useOfficeStore(s=>s.cliStore);
  const threads = useOfficeStore(s=>s.threads);
  return <details className="rounded-xl border border-ao-hairline px-3 py-2 text-ao-body text-ao-secondary">
    <summary className="cursor-pointer font-medium text-ao-primary">成员能力 · {tools.length} 个 CLI</summary>
    <p className="my-2">扫描仅确认可执行文件和版本。已适配不等于实跑通过，规划与复核还需主控授权。</p>
    <div className="overflow-auto max-h-64"><table className="w-full text-left whitespace-nowrap text-ao-caption">
      <thead className="sticky top-0 bg-ao-surface"><tr>{['成员 / 版本','规划','写入','检查','复核','最近扫描 / 说明'].map(h=><th className="p-1" key={h}>{h}</th>)}</tr></thead>
      <tbody>{tools.map(tool=>{
        const caps=cliRoles(tool);
        const last = threads.reduce((time,t)=>t.agentId===tool.id && t.receipt?.status==='PASSED'
          ? Math.max(time,t.receipt.verifiedAt) : time,0);
        return <tr key={tool.id} className="border-t border-ao-hairline">
          <td className="p-1">{tool.displayName}<br/>{tool.version || '—'}</td>
          {[caps.plan,caps.write,caps.check,caps.review].map((value,i)=><td key={i} className="p-1">{value}</td>)}
          <td className="p-1">{tool.scannedAt ? new Date(tool.scannedAt).toLocaleString() : '—'}<br/>{caps.reason}<br/>
            本会话通过回执：{last ? new Date(last).toLocaleString() : '暂无'}</td>
        </tr>;
      })}</tbody>
    </table></div>
  </details>;
}

function describeSaveFailure(err: unknown): string {
  const reason = err instanceof Error && err.message ? err.message : '本地服务没有响应';
  return `未保存，仍按上次的设置运行：${reason}`;
}

/**
 * 「清空」备用模型：表单先清空（让用户立刻看到效果）再保存；保存失败时把原值放回去，
 * 让表单和“仍按上次的设置运行”的实际设置一致，避免再点保存时把清空存进去。
 */
export async function clearFallbackDraft(ctx: {
  draft: { modelId: string; label: string };
  setDraft: (draft: { modelId: string; label: string }) => void;
  save: () => Promise<unknown>;
  setSaving: (saving: boolean) => void;
  setSavedNotice: (notice: string | null) => void;
  setSaveError: (error: string | null) => void;
}): Promise<void> {
  const previous = ctx.draft;
  ctx.setDraft({ modelId: '', label: '' });
  ctx.setSaving(true);
  ctx.setSavedNotice(null);
  ctx.setSaveError(null);
  try {
    await ctx.save();
    ctx.setSavedNotice('已清除备用模型');
  } catch (err) {
    ctx.setDraft(previous);
    ctx.setSaveError(describeSaveFailure(err));
  } finally {
    ctx.setSaving(false);
  }
}

export const RoutingPolicyTab: React.FC = () => {
  const agents = useOfficeStore((s) => s.agents);
  const providers = useOfficeStore((s) => s.providers);
  const skills = useEnabledSkills();
  const activeSession = useOfficeStore((s) => s.activeSession);
  const routingPolicy = useOfficeStore((s) => s.routingPolicy);
  const refreshRoutingPolicy = useOfficeStore((s) => s.refreshRoutingPolicy);
  const updateRoutingPolicy = useOfficeStore((s) => s.updateRoutingPolicy);
  const simulateRoutingPolicy = useOfficeStore((s) => s.simulateRoutingPolicy);
  const setSettingsTab = useOfficeStore((s) => s.setSettingsTab);

  const [enabled, setEnabled] = useState(routingPolicy.enabled);
  const [supervisorUseBestThinking, setSupervisorUseBestThinking] = useState(
    routingPolicy.supervisorUseBestThinking,
  );
  const [preferFreeForWorkers, setPreferFreeForWorkers] = useState(
    routingPolicy.preferFreeForWorkers,
  );
  const [fallbackToCheapForWorkers, setFallbackToCheapForWorkers] = useState(
    routingPolicy.fallbackToCheapForWorkers,
  );
  const [maxTokensPerModel, setMaxTokensPerModel] = useState(
    routingPolicy.maxTokensPerModel ?? 0,
  );
  const [workerCliOnly, setWorkerCliOnly] = useState(routingPolicy.workerCliOnly ?? true);
  const [planningTimeoutSeconds, setPlanningTimeouts] = useState(() => normalizePlanningTimeouts(routingPolicy.planningTimeoutSeconds));
  const [workerTimeoutSeconds, setWorkerTimeoutSeconds] = useState(
    routingPolicy.workerTimeoutSeconds ?? 600,
  );
  const [workerConcurrency, setWorkerConcurrency] = useState(
    routingPolicy.workerConcurrency ?? 3,
  );
  const workspacePath = activeSession?.workspacePath ?? '';
  const [cliReview, setCliReview] = useState(routingPolicy.cliReviewByWorkspace?.[workspacePath] === true);
  const [approvedVerificationChecks, setApprovedVerificationChecks] = useState<
    Array<'test' | 'typecheck' | 'build'>
  >(routingPolicy.approvedVerificationChecksByWorkspace?.[workspacePath] ?? []);
  const [supervisorPreferredModel, setSupervisorPreferredModel] = useState(
    routingPolicy.supervisorPreferredModel ?? '',
  );
  const [supervisorSystemPrompt, setSupervisorSystemPrompt] = useState(
    routingPolicy.supervisorSystemPrompt ?? DEFAULT_SUPERVISOR_SYSTEM_PROMPT,
  );
  const [workerDispatchPreface, setWorkerDispatchPreface] = useState(
    routingPolicy.workerDispatchPreface ?? DEFAULT_WORKER_DISPATCH_PREFACE,
  );

  // 手工兜底模型配置草稿状态
  const [fbKind, setFbKind] = useState<'api' | 'cli'>(
    routingPolicy.manualFallback?.targetKind ?? (providers.length > 0 ? 'api' : 'cli'),
  );
  const [fbProviderId, setFbProviderId] = useState(
    routingPolicy.manualFallback?.providerId ?? providers[0]?.id ?? '',
  );
  const [fbAgentId, setFbAgentId] = useState(
    routingPolicy.manualFallback?.agentId ??
      agents.find((a) => a.kind === 'cli' && a.installed)?.id ??
      'claude',
  );
  const [fbModelId, setFbModelId] = useState(
    routingPolicy.manualFallback?.modelId ??
      (routingPolicy.manualFallback?.targetKind === 'api'
        ? providers[0]?.selectedModel || providers[0]?.models?.[0] || ''
        : 'claude-sonnet-4-20250514'),
  );
  const [fbLabel, setFbLabel] = useState(routingPolicy.manualFallback?.label ?? '');

  const [previewOpen, setPreviewOpen] = useState(false);
  const [saving, setSaving] = useState(false);
  const [savedNotice, setSavedNotice] = useState<string | null>(null);
  const [saveError, setSaveError] = useState<string | null>(null);
  const [authNotTaken, setAuthNotTaken] = useState('');
  const [clearNotTaken, setClearNotTaken] = useState('');
  const [resetNotTaken, setResetNotTaken] = useState('');
  const clearGuard = fbModelId ? `routing-clear-fallback ${fbKind} ${fbModelId}` : '';
  const clearCooling = useGuardCooling(clearGuard);
  const clearShowing = JSON.stringify([fbKind, fbProviderId, fbAgentId, fbModelId]);
  const onClearChanged = useCallback(() => setClearNotTaken(''), []);
  const clearSecond = useSecondPress<string>(clearGuard ? [clearShowing] : [], onClearChanged);
  const resetGuard = 'routing-reset-prompts';
  const resetCooling = useGuardCooling(resetGuard);
  const resetShowing = JSON.stringify([supervisorSystemPrompt, workerDispatchPreface]);
  const onResetChanged = useCallback(() => setResetNotTaken(''), []);
  const resetSecond = useSecondPress<string>([resetShowing], onResetChanged);
  const [simulating, setSimulating] = useState(false);
  const [simulationReport, setSimulationReport] = useState<RoutingSimulationReport | null>(null);
  const [simulationError, setSimulationError] = useState<Pick<UiError, 'headline' | 'hint' | 'raw' | 'known' | 'report'> | null>(null);
  const [poolError, setPoolError] = useState<UiError | null>(null);
  const [simulationEstimated, setSimulationEstimated] = useState<'unreachable' | 'unsupported' | false>(false);

  useEffect(() => {
    void refreshRoutingPolicy();
  }, [refreshRoutingPolicy]);

  useEffect(() => {
    setEnabled(routingPolicy.enabled);
    setSupervisorUseBestThinking(routingPolicy.supervisorUseBestThinking);
    setPreferFreeForWorkers(routingPolicy.preferFreeForWorkers);
    setFallbackToCheapForWorkers(routingPolicy.fallbackToCheapForWorkers);
    setMaxTokensPerModel(routingPolicy.maxTokensPerModel ?? 0);
    setWorkerCliOnly(routingPolicy.workerCliOnly ?? true);
    setPlanningTimeouts(normalizePlanningTimeouts(routingPolicy.planningTimeoutSeconds));
    setWorkerTimeoutSeconds(routingPolicy.workerTimeoutSeconds ?? 600);
    setWorkerConcurrency(routingPolicy.workerConcurrency ?? 3);
    setCliReview(routingPolicy.cliReviewByWorkspace?.[workspacePath] === true);
    setApprovedVerificationChecks(
      workspacePath
        ? routingPolicy.approvedVerificationChecksByWorkspace?.[workspacePath] ?? []
        : [],
    );
    setSupervisorPreferredModel(routingPolicy.supervisorPreferredModel ?? '');
    setSupervisorSystemPrompt(
      routingPolicy.supervisorSystemPrompt ?? DEFAULT_SUPERVISOR_SYSTEM_PROMPT,
    );
    setWorkerDispatchPreface(
      routingPolicy.workerDispatchPreface ?? DEFAULT_WORKER_DISPATCH_PREFACE,
    );
    if (routingPolicy.manualFallback) {
      setFbKind(routingPolicy.manualFallback.targetKind);
      if (routingPolicy.manualFallback.providerId) {
        setFbProviderId(routingPolicy.manualFallback.providerId);
      }
      if (routingPolicy.manualFallback.agentId) {
        setFbAgentId(routingPolicy.manualFallback.agentId);
      }
      setFbModelId(routingPolicy.manualFallback.modelId);
      setFbLabel(routingPolicy.manualFallback.label ?? '');
    }
  }, [routingPolicy, workspacePath]);

  const cliAgents = useMemo(() => agents.filter((a) => a.kind === 'cli'), [agents]);
  const selectedProvider = useMemo(
    () => providers.find((p) => p.id === fbProviderId),
    [providers, fbProviderId],
  );

  const buildDraftPatch = (clearFallback = false): UpdateModelRoutingPolicyRequest => {
    let manualFallback: ManualFallbackModel | null = null;
    if (!clearFallback && fbModelId.trim()) {
      manualFallback = {
        targetKind: fbKind,
        ...(fbKind === 'api' ? { providerId: fbProviderId } : { agentId: fbAgentId }),
        modelId: fbModelId.trim(),
        ...(fbLabel.trim() ? { label: fbLabel.trim() } : {}),
      };
    }
    return {
      enabled,
      supervisorUseBestThinking,
      preferFreeForWorkers,
      fallbackToCheapForWorkers,
      maxTokensPerModel,
      workerCliOnly,
      planningTimeoutSeconds,
      workerTimeoutSeconds,
      workerConcurrency,
      ...(workspacePath
        ? {
            cliReviewByWorkspace: { ...routingPolicy.cliReviewByWorkspace, [workspacePath]: cliReview },
            approvedVerificationChecksByWorkspace: {
              ...routingPolicy.approvedVerificationChecksByWorkspace,
              [workspacePath]: approvedVerificationChecks,
            },
          }
        : {}),
      supervisorPreferredModel: supervisorPreferredModel.trim() || undefined,
      supervisorSystemPrompt:
        supervisorSystemPrompt.trim() || DEFAULT_SUPERVISOR_SYSTEM_PROMPT,
      workerDispatchPreface:
        workerDispatchPreface.trim() || DEFAULT_WORKER_DISPATCH_PREFACE,
      manualFallback,
    };
  };

  // 即时本地四层候选池视图
  const livePool = useMemo(() => {
    const draftPatch = buildDraftPatch(false);
    const mergedPolicy = {
      ...routingPolicy,
      ...draftPatch,
      manualFallback:
        draftPatch.manualFallback !== undefined
          ? draftPatch.manualFallback
          : routingPolicy.manualFallback,
    };
    return summarizeRoutingPool({
      supervisorAgentId: activeSession?.supervisorAgentId ?? 'claude',
      agents,
      providers,
      policy: mergedPolicy,
    });
  }, [
    activeSession?.supervisorAgentId,
    agents,
    providers,
    routingPolicy,
    enabled,
    supervisorUseBestThinking,
    preferFreeForWorkers,
    fallbackToCheapForWorkers,
    maxTokensPerModel,
    workerCliOnly,
    planningTimeoutSeconds,
    workerTimeoutSeconds,
    workerConcurrency,
    workspacePath,
    approvedVerificationChecks,
    cliReview,
    supervisorPreferredModel,
    fbKind,
    fbProviderId,
    fbAgentId,
    fbModelId,
    fbLabel,
  ]);

  const handleSave = async (e: React.FormEvent) => {
    e.preventDefault();
    setSaving(true);
    setSavedNotice(null);
    setSaveError(null);
    try {
      await updateRoutingPolicy(buildDraftPatch(false));
      setSavedNotice('调度设置已保存');
    } catch (err) {
      setSaveError(describeSaveFailure(err));
    } finally {
      setSaving(false);
    }
  };

  const handleClearFallback = () =>
    clearFallbackDraft({
      draft: { modelId: fbModelId, label: fbLabel },
      setDraft: ({ modelId, label }) => {
        setFbModelId(modelId);
        setFbLabel(label);
      },
      save: () => updateRoutingPolicy(buildDraftPatch(true)),
      setSaving,
      setSavedNotice,
      setSaveError,
    });

  const handleRunSimulation = async () => {
    setSimulating(true);
    setSimulationError(null);
    try {
      const res = await simulateRoutingPolicy(buildDraftPatch(false));
      setSimulationReport(res.report);
      setSimulationEstimated(res.estimated ? (res.estimateReason ?? 'unreachable') : false);
    } catch (err) {
      setSimulationReport(null);
      setSimulationEstimated(false);
      const explained = explainAny(err);
      setSimulationError({
        headline: `没有演练：${explained.reason}`,
        hint: explained.hint || WHERE_TO_CHANGE,
        raw: explained.raw,
        known: explained.known,
        report: explained.report,
      });
    } finally {
      setSimulating(false);
    }
  };

  const inputClass =
    'w-full h-7 px-2 rounded-md bg-ao-surface border border-ao-hairline focus:border-ao-strong outline-none text-ao-body text-ao-primary placeholder:text-ao-muted transition-colors';

  const freeAvail = livePool.freeCandidates.filter((c) => c.available).length;
  const cheapAvail = livePool.cheapCandidates.filter((c) => c.available).length;

  return (
    <div className="space-y-4">
      <CapabilityMatrix />
      {/* 顶部 4 格精简状态一览 */}
      <div className="flex items-center justify-between gap-2">
        <span className="text-ao-caption font-medium text-ao-secondary">当前可用模型池概览</span>
        <button
          type="button"
          onClick={() => { setPoolError(null); void refreshRoutingPolicy().then(setPoolError); }}
          className="h-6 px-2 rounded-md text-ao-caption text-ao-muted hover:text-ao-primary flex items-center gap-1 transition-colors cursor-pointer ao-btn-quiet"
        >
          <RefreshCw className="w-2.5 h-2.5" />
          <span>刷新</span>
        </button>
      </div>

      {poolError && <FormFailure testId="routing-pool-stale" headline={poolError.headline} hint={`下面是这个页面按上次知道的情况算的。${poolError.hint}`} detail={poolError} />}
      <div className="grid grid-cols-2 sm:grid-cols-4 gap-2">
        <div className="p-2 rounded-xl bg-ao-canvas border border-ao-hairline">
          <div className="flex items-center gap-1 text-ao-caption text-ao-muted">
            <Crown className="w-3 h-3 text-ao-muted shrink-0" />
            <span>主控模型</span>
          </div>
          <div
            title={
              livePool.supervisorBest
                ? `${livePool.supervisorBest.agentName} · ${livePool.supervisorBest.modelId}`
                : '暂无可用模型'
            }
            className="mt-1 text-ao-caption font-medium font-mono-tabular text-ao-primary truncate"
          >
            {livePool.supervisorBest ? livePool.supervisorBest.modelId : '未就绪'}
          </div>
        </div>

        <div className="p-2 rounded-xl bg-ao-canvas border border-ao-hairline">
          <div className="flex items-center justify-between gap-1 text-ao-caption text-ao-muted">
            <span className="flex items-center gap-1">
              <Leaf className="w-3 h-3 text-ao-muted shrink-0" />
              <span>免费模型</span>
            </span>
            <span className="font-mono-tabular text-ao-secondary">
              {freeAvail}/{livePool.freeCandidates.length}
            </span>
          </div>
          <div className="mt-1 text-ao-caption font-mono-tabular text-ao-secondary truncate">
            {livePool.freeCandidates[0]
              ? `${livePool.freeCandidates[0].modelId}${
                  livePool.freeCandidates[0].usedTokens
                    ? ` (${formatUsedTokensLabel(livePool.freeCandidates[0].usedTokens)})`
                    : ''
                }`
              : '暂无 :free 模型'}
          </div>
        </div>

        <div className="p-2 rounded-xl bg-ao-canvas border border-ao-hairline">
          <div className="flex items-center justify-between gap-1 text-ao-caption text-ao-muted">
            <span className="flex items-center gap-1">
              <Coins className="w-3 h-3 text-ao-muted shrink-0" />
              <span>便宜模型</span>
            </span>
            <span className="font-mono-tabular text-ao-secondary">
              {cheapAvail}/{livePool.cheapCandidates.length}
            </span>
          </div>
          <div className="mt-1 text-ao-caption font-mono-tabular text-ao-secondary truncate">
            {livePool.cheapCandidates[0]
              ? livePool.cheapCandidates[0].modelId
              : '暂无 mini/flash'}
          </div>
        </div>

        <div className="p-2 rounded-xl bg-ao-canvas border border-ao-hairline">
          <div className="flex items-center justify-between gap-1 text-ao-caption text-ao-muted">
            <span className="flex items-center gap-1">
              <ShieldAlert className="w-3 h-3 text-ao-muted shrink-0" />
              <span>备用模型</span>
            </span>
            <span
              className={`text-ao-caption font-medium ${
                livePool.manualFallbackReady
                  ? 'text-emerald-600 dark:text-emerald-400'
                  : 'text-ao-muted'
              }`}
            >
              {livePool.manualFallbackReady ? '就绪' : '未设'}
            </span>
          </div>
          <div className="mt-1 text-ao-caption font-mono-tabular text-ao-secondary truncate">
            {livePool.manualFallbackSummary}
          </div>
        </div>
      </div>

      {/* 主策略表单 */}
      <form
        data-testid="manual-fallback-form"
        onSubmit={(e) => void handleSave(e)}
        className="space-y-4"
      >
        {/* 核心策略开关分组卡片 */}
        <div className="rounded-xl bg-ao-canvas border border-ao-hairline divide-y divide-ao-hairline overflow-hidden">
          <SettingToggleRow
            testId="routing-enabled-checkbox"
            title="按难度分配模型"
            description="难的交给最强模型规划，简单的交给便宜模型执行"
            checked={enabled}
            onChange={setEnabled}
          />

          <SettingToggleRow
            title="复杂任务先让主控规划"
            description="复杂任务先由主控用最强模型拆解，简单问题直接回答"
            checked={supervisorUseBestThinking}
            onChange={setSupervisorUseBestThinking}
          />

          {/* 合并关联省流选项为清晰子行 */}
          <div className="px-4 py-3 space-y-2">
            <div>
              <div className="text-ao-body font-medium text-ao-primary">子任务怎么选模型</div>
              <div className="text-ao-caption text-ao-muted mt-0.5">
                子 Agent 优先用便宜的模型，失败或被限流时自动换下一个
              </div>
            </div>
            <div className="flex flex-wrap items-center gap-4 pt-0.5">
              <label className="inline-flex items-center gap-2 text-ao-body text-ao-primary cursor-pointer select-none">
                <input
                  type="checkbox"
                  checked={preferFreeForWorkers}
                  onChange={(e) => setPreferFreeForWorkers(e.target.checked)}
                  className="w-3 h-3 rounded accent-emerald-500 cursor-pointer"
                />
                <span>优先选用免费模型</span>
              </label>

              <label className="inline-flex items-center gap-2 text-ao-body text-ao-primary cursor-pointer select-none">
                <input
                  type="checkbox"
                  checked={fallbackToCheapForWorkers}
                  onChange={(e) => setFallbackToCheapForWorkers(e.target.checked)}
                  className="w-3 h-3 rounded accent-sky-500 cursor-pointer"
                />
                <span>无免费或耗尽时自动切换便宜模型</span>
              </label>
            </div>
          </div>

          <SettingToggleRow
            testId="routing-worker-cli-only-checkbox"
            title="子任务仅使用本机 CLI"
            description="限制成员仅调用已安装的本地工具，不自动消耗第三方付费接口"
            checked={workerCliOnly}
            onChange={setWorkerCliOnly}
          />

          <div data-focus-place {...oneClickPerBurst} className="px-4 py-3 border-t border-ao-hairline">
            <div className="text-ao-body font-medium text-ao-primary">自动验证批准 · 当前工作区</div>
            <div className="mt-1 text-ao-caption text-ao-muted break-all">
              {workspacePath || '请先打开一个工作区'}
            </div>
            <p className="mt-2 text-ao-caption text-amber-700 dark:text-amber-300">
              启用的检查会在隔离 worktree 中对提议的候选代码运行项目脚本。未勾选任何检查时，不会自动合并代码。
            </p>
            <div className="mt-3 flex flex-wrap gap-x-4 gap-y-2">
              {(['test', 'typecheck', 'build'] as const).map((check) => (
                <GuardedVerifyCheck
                  key={check}
                  check={check}
                  workspacePath={workspacePath}
                  checked={approvedVerificationChecks.includes(check)}
                  onChange={(nextChecked) => {
                    setApprovedVerificationChecks((current) =>
                      nextChecked
                        ? [...current, check]
                        : current.filter((item) => item !== check),
                    );
                  }}
                  onNotTaken={setAuthNotTaken}
                />
              ))}
            </div>
            <GuardedCliReviewCheck
              workspacePath={workspacePath}
              checked={cliReview}
              onChange={setCliReview}
              onNotTaken={setAuthNotTaken}
            />
            {authNotTaken && <p role="alert" data-testid="routing-auth-not-meant" className="mt-2 text-ao-caption text-red-600 dark:text-red-400">{authNotTaken}</p>}
            <WorkspaceCommandsPanel workspacePath={workspacePath} />
          </div>

        </div>

        {/* 手工兜底模型简洁卡片 */}
        <div data-focus-place {...oneClickPerBurst} className="p-4 rounded-xl bg-ao-canvas border border-ao-hairline space-y-3">
          <div className="flex items-center justify-between gap-2">
            <div>
              <div className="text-ao-body font-medium text-ao-primary flex items-center gap-1">
                <ShieldAlert className="w-3 h-3 text-amber-500" />
                <span>备用模型（免费和便宜模型都用不了时接手）</span>
              </div>
            </div>
            {fbModelId && (
              <button
                type="button"
                aria-disabled={saving || clearCooling || undefined}
                {...agreesTo(
                  clearGuard,
                  (waited) => {
                    if (saving) return false;
                    if (!waited || clearSecond.press(clearShowing, clearShowing, false, waited) !== 'agree') {
                      setClearNotTaken(whyNot('just-changed', '没有清空', '备用模型设置', '清空', 'clear'));
                      return false;
                    }
                    setClearNotTaken('');
                    void handleClearFallback();
                    return true;
                  },
                  (why) => setClearNotTaken(whyNot(why, '没有清空', '备用模型设置', '清空', 'clear')),
                )}
                className={`text-ao-caption text-ao-muted hover:text-red-500 flex items-center gap-1 cursor-pointer rounded px-1.5 py-0.5 border border-transparent${
                  clearCooling && !saving ? ` ${GUARD_COOLING_CLASS}` : ''
                }`}
              >
                <Trash2 className="w-2.5 h-2.5" />
                <GuardLabel label="清空" cooling={clearCooling && !saving} />
              </button>
            )}
          </div>
          {clearNotTaken && <p role="alert" data-testid="routing-clear-not-meant" className="text-ao-caption text-red-600 dark:text-red-400">{clearNotTaken}</p>}

          <div className="grid grid-cols-1 sm:grid-cols-3 gap-2">
            <div>
              <label className="block text-ao-caption text-ao-secondary mb-1">备用方式</label>
              <select
                data-testid="fallback-target-kind"
                value={fbKind}
                onChange={(e) => {
                  const nextKind = e.target.value as 'api' | 'cli';
                  setFbKind(nextKind);
                  if (nextKind === 'api' && providers.length > 0) {
                    const pid = fbProviderId || providers[0].id;
                    setFbProviderId(pid);
                    const prov = providers.find((p) => p.id === pid);
                    if (prov) {
                      setFbModelId(prov.selectedModel || prov.models[0] || fbModelId);
                    }
                  }
                }}
                className={inputClass}
              >
                <option value="cli">本地工具</option>
                <option value="api">第三方 API 服务商</option>
              </select>
            </div>

            {fbKind === 'api' ? (
              <div>
                <label className="block text-ao-caption text-ao-secondary mb-1">绑定服务商</label>
                <select
                  data-testid="fallback-provider-select"
                  value={fbProviderId}
                  onChange={(e) => {
                    const pid = e.target.value;
                    setFbProviderId(pid);
                    const prov = providers.find((p) => p.id === pid);
                    if (prov) {
                      setFbModelId(prov.selectedModel || prov.models[0] || '');
                    }
                  }}
                  className={inputClass}
                >
                  {providers.length === 0 ? (
                    <option value="">请先在「在线模型」添加</option>
                  ) : (
                    providers.map((p) => (
                      <option key={p.id} value={p.id}>
                        {p.name}
                      </option>
                    ))
                  )}
                </select>
              </div>
            ) : (
              <div>
                <label className="block text-ao-caption text-ao-secondary mb-1">指定本地工具</label>
                <select
                  data-testid="fallback-cli-select"
                  value={fbAgentId}
                  onChange={(e) => setFbAgentId(e.target.value)}
                  className={inputClass}
                >
                  {cliAgents.map((cli) => (
                    <option key={cli.id} value={cli.id}>
                      {cli.displayName} {cli.installed ? '(可用)' : '(未安装)'}
                    </option>
                  ))}
                </select>
              </div>
            )}

            <div>
              <label className="block text-ao-caption text-ao-secondary mb-1">备用模型 ID</label>
              {fbKind === 'api' && selectedProvider && selectedProvider.models.length > 0 ? (
                <select
                  data-testid="fallback-model-input"
                  value={fbModelId}
                  onChange={(e) => setFbModelId(e.target.value)}
                  className={`${inputClass} font-mono-tabular`}
                >
                  {!selectedProvider.models.includes(fbModelId) && fbModelId && (
                    <option value={fbModelId}>{fbModelId}</option>
                  )}
                  {selectedProvider.models.map((m) => (
                    <option key={m} value={m}>
                      {m}
                    </option>
                  ))}
                </select>
              ) : (
                <input
                  type="text"
                  data-testid="fallback-model-input"
                  value={fbModelId}
                  onChange={(e) => setFbModelId(e.target.value)}
                  placeholder="例如：claude-sonnet-4 / deepseek-chat"
                  className={`${inputClass} font-mono-tabular`}
                />
              )}
            </div>
          </div>

          <input
            type="text"
            value={fbLabel}
            onChange={(e) => setFbLabel(e.target.value)}
            placeholder="可选备注（例如：个人备用主力）"
            className="w-full h-6 px-2 rounded-md bg-ao-surface border border-ao-hairline focus:border-ao-strong outline-none text-ao-caption text-ao-primary placeholder:text-ao-muted"
          />
        </div>

        {/* 不常用的设置统一收进默认折叠的「高级」，内容与默认值不变 */}
        <details data-ao-advanced className="group rounded-xl bg-ao-canvas border border-ao-hairline overflow-hidden">
          <summary className="list-none [&::-webkit-details-marker]:hidden w-full h-9 px-4 flex items-center justify-between gap-2 text-left hover:bg-ao-hover cursor-pointer">
            <span className="flex items-center gap-2 text-ao-body font-medium text-ao-secondary">
              <SlidersHorizontal className="w-3 h-3 text-ao-muted shrink-0" />
              <span>高级</span>
              <span className="text-ao-caption font-normal text-ao-muted">并行数、超时、指定主控模型、切换上限、人设与派单话术</span>
            </span>
            <ChevronDown className="w-3 h-3 text-ao-muted shrink-0 transition-transform group-open:rotate-180" />
          </summary>
          <div className="border-t border-ao-hairline divide-y divide-ao-hairline">
            {/* 子 Agent 并行数 */}
            <div className="px-4 py-3 flex flex-wrap items-center justify-between gap-3">
              <div className="min-w-0">
                <div className="text-ao-body font-medium text-ao-primary">子 Agent 并行数</div>
                <div className="text-ao-caption text-ao-muted mt-0.5">同时执行的子任务数量，范围 1–6</div>
              </div>
              <input
                aria-label="子 Agent 并行数"
                type="number"
                min={1}
                max={6}
                step={1}
                value={workerConcurrency}
                onChange={(event) => {
                  const value = Number(event.target.value);
                  if (Number.isFinite(value)) {
                    setWorkerConcurrency(Math.max(1, Math.min(6, Math.round(value))));
                  }
                }}
                className="w-16 h-7 px-2 rounded-md bg-ao-surface border border-ao-hairline text-ao-body text-ao-primary"
              />
            </div>

            {/* 单任务超时保护：直观分段按钮 */}
            <div className="px-4 py-3 flex flex-wrap items-center justify-between gap-3">
              <div className="min-w-0">
                <div className="text-ao-body font-medium text-ao-primary">单任务超时保护</div>
                <div className="text-ao-caption text-ao-muted mt-0.5">
                  防止子 Agent 长时间无响应卡死整体编排进度
                </div>
              </div>
              <div className="inline-flex p-0.5 rounded-lg bg-ao-surface border border-ao-hairline shrink-0">
                {TIMEOUT_PRESETS.map((preset) => {
                  const active = workerTimeoutSeconds === preset.value;
                  return (
                    <button
                      key={preset.value}
                      type="button"
                      onClick={() => setWorkerTimeoutSeconds(preset.value)}
                      className={`h-6 px-2 rounded-md text-ao-caption transition-colors cursor-pointer ${
                        active
                          ? 'bg-ao-elevated text-ao-primary font-medium shadow-sm'
                          : 'text-ao-muted hover:text-ao-primary'
                      }`}
                    >
                      {preset.label}
                    </button>
                  );
                })}
              </div>
            </div>
          </div>
            <div className="px-4 pb-4 pt-3 border-t border-ao-hairline space-y-3">
              <div className="grid grid-cols-1 sm:grid-cols-3 gap-2">
                <div>
                  <label className="block text-ao-caption text-ao-secondary mb-1">
                    主控指定模型（留空自动选最强）
                  </label>
                  <input
                    type="text"
                    value={supervisorPreferredModel}
                    onChange={(e) => setSupervisorPreferredModel(e.target.value)}
                    placeholder="claude-opus-4 / o3"
                    className={`${inputClass} font-mono-tabular`}
                  />
                </div>

                <div>
                  <label className="block text-ao-caption text-ao-secondary mb-1">
                    单模型用量切流上限（0 = 无限）
                  </label>
                  <input
                    type="number"
                    min={0}
                    step={1000}
                    data-testid="routing-max-tokens-input"
                    value={maxTokensPerModel}
                    onChange={(e) =>
                      setMaxTokensPerModel(Math.max(0, Math.round(Number(e.target.value) || 0)))
                    }
                    className={`${inputClass} font-mono-tabular`}
                  />
                </div>

                <fieldset className="col-span-full">
                  <legend className="text-ao-body mb-2">规划超时（秒）· 总时限包含上下文、切换模型和一次结构修复</legend>
                  <div className="grid grid-cols-2 sm:grid-cols-4 gap-2">
                    {(['low', 'medium', 'high', 'total'] as const).map(key => (
                      <label key={key} className="text-ao-body text-ao-secondary">
                        {{ low: '低', medium: '中', high: '高', total: '总时限' }[key]}
                        <input type="number" min={1} max={7200} className={inputClass}
                          value={planningTimeoutSeconds[key]} data-testid={`planning-timeout-${key}`}
                          onChange={event => setPlanningTimeouts(normalizePlanningTimeouts({ ...planningTimeoutSeconds, [key]: Number(event.target.value) }))} />
                      </label>
                    ))}
                  </div>
                </fieldset>
                <div>
                  <label className="block text-ao-caption text-ao-secondary mb-1">
                    精确超时秒数 (0=不限时)
                  </label>
                  <input
                    type="number"
                    min={0}
                    max={7200}
                    step={30}
                    data-testid="routing-worker-timeout-input"
                    value={workerTimeoutSeconds}
                    onChange={(e) => {
                      const raw = Math.round(Number(e.target.value) || 0);
                      setWorkerTimeoutSeconds(raw <= 0 ? 0 : Math.min(7200, raw));
                    }}
                    className={`${inputClass} font-mono-tabular`}
                  />
                </div>
              </div>

              <div data-focus-place {...oneClickPerBurst} className="pt-2 border-t border-ao-hairline space-y-2">
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <span className="text-ao-caption font-medium text-ao-primary flex items-center gap-1">
                    <Crown className="w-3 h-3 text-ao-muted" />
                    <span>主控人设与派单前置嘱托</span>
                  </span>
                  <div className="flex items-center gap-1">
                    <button
                      type="button"
                      onClick={() => setPreviewOpen((v) => !v)}
                      className="h-6 px-2 rounded-md text-ao-caption text-ao-secondary hover:text-ao-primary flex items-center gap-1 cursor-pointer ao-btn"
                    >
                      <span>{previewOpen ? '收起预览' : '预览派单结构'}</span>
                      <ChevronDown
                        className={`w-2.5 h-2.5 transition-transform ${previewOpen ? 'rotate-180' : ''}`}
                      />
                    </button>
                    <button
                      type="button"
                      aria-disabled={resetCooling || undefined}
                      {...agreesTo(
                        resetGuard,
                        (waited) => {
                          if (!waited || resetSecond.press(resetShowing, resetShowing, false, waited) !== 'agree') {
                            setResetNotTaken(whyNot('just-changed', '没有恢复', '提示词内容', '恢复默认'));
                            return false;
                          }
                          setResetNotTaken('');
                          setSupervisorSystemPrompt(DEFAULT_SUPERVISOR_SYSTEM_PROMPT);
                          setWorkerDispatchPreface(DEFAULT_WORKER_DISPATCH_PREFACE);
                          return true;
                        },
                        (why) => setResetNotTaken(whyNot(why, '没有恢复', '提示词内容', '恢复默认')),
                      )}
                      className={`h-6 px-2 rounded-md text-ao-caption text-ao-secondary hover:text-ao-primary flex items-center gap-1 cursor-pointer ao-btn${
                        resetCooling ? ` ${GUARD_COOLING_CLASS}` : ''
                      }`}
                    >
                      <RotateCcw className="w-2.5 h-2.5" />
                      <GuardLabel label="恢复默认" cooling={resetCooling} />
                    </button>
                  </div>
                </div>
                {resetNotTaken && <p role="alert" data-testid="routing-reset-not-meant" className="text-ao-caption text-red-600 dark:text-red-400">{resetNotTaken}</p>}

                <div className="grid grid-cols-1 sm:grid-cols-2 gap-2">
                  <div>
                    <label className="block text-ao-caption text-ao-secondary mb-1">
                      主控系统提示词（Supervisor Prompt）
                    </label>
                    <textarea
                      rows={3}
                      value={supervisorSystemPrompt}
                      onChange={(e) => setSupervisorSystemPrompt(e.target.value)}
                      placeholder="定义主控的架构统筹风格与任务拆解原则..."
                      className="w-full p-2 rounded-md bg-ao-surface border border-ao-hairline focus:border-ao-strong outline-none text-ao-caption leading-relaxed text-ao-primary resize-y"
                    />
                  </div>
                  <div>
                    <label className="block text-ao-caption text-ao-secondary mb-1">
                      子 Agent 派单前置嘱托（Dispatch Preface）
                    </label>
                    <textarea
                      rows={3}
                      value={workerDispatchPreface}
                      onChange={(e) => setWorkerDispatchPreface(e.target.value)}
                      placeholder="主控每次向子 Agent 派单时统一附在最前面的管理者嘱托..."
                      className="w-full p-2 rounded-md bg-ao-surface border border-ao-hairline focus:border-ao-strong outline-none text-ao-caption leading-relaxed text-ao-primary resize-y"
                    />
                  </div>
                </div>

                {previewOpen && (
                  <div className="p-2 rounded-lg bg-ao-surface border border-ao-hairline text-ao-caption text-ao-secondary font-mono-tabular whitespace-pre-wrap leading-relaxed">
                    {[
                      '[推理模式: 均衡思考 / 深度思考]',
                      workerDispatchPreface.trim() || DEFAULT_WORKER_DISPATCH_PREFACE,
                      `[前置工程纪律: ${
                        skills
                          .filter(
                            (s) =>
                              s.enabled &&
                              s.isPrerequisite &&
                              (s.prerequisiteScope ?? 'both') !== 'supervisor',
                          )
                          .map((s) => s.name)
                          .join('、') || '暂无启用中的执行前置技能'
                      }]`,
                      '任务标题: <主控拆解的子任务标题>',
                      '目标文件: <主控锁定的目标文件清单>',
                      '执行规范:\n<主控结合规划方案下发的详细任务要求>',
                    ].join('\n\n')}
                  </div>
                )}
              </div>
            </div>
        </details>

        {saveError && <FormFailure testId="routing-save-error" headline={saveError} />}
        {/* 清晰底部操作条 */}
        <div className="flex flex-wrap items-center justify-between gap-2 pt-1">
          <div className="flex items-center gap-2">
            <button
              type="button"
              onClick={() => setSettingsTab('dispatch')}
              className="h-7 px-2 rounded-md text-ao-caption text-ao-secondary hover:text-ao-primary flex items-center gap-1 transition-colors cursor-pointer ao-btn-quiet"
            >
              <MessageSquareText className="w-3 h-3 text-ao-muted" />
              <span>查看派单记录</span>
            </button>

            {savedNotice && (
              <span
                data-testid="routing-saved-notice"
                className="inline-flex items-center gap-1 text-ao-caption text-emerald-600 dark:text-emerald-400"
              >
                <CheckCircle2 className="w-3 h-3 shrink-0" />
                <span>{savedNotice}</span>
              </span>
            )}
          </div>

          <div className="flex items-center gap-2">
            <button
              type="button"
              data-testid="simulate-routing-btn"
              disabled={simulating}
              onClick={() => void handleRunSimulation()}
              className="h-7 px-3 rounded-md text-ao-body text-ao-primary flex items-center gap-1 cursor-pointer disabled:opacity-50 ao-btn"
            >
              <Play className={`w-3 h-3 text-emerald-500 ${simulating ? 'animate-pulse' : ''}`} />
              <span>{simulating ? '演练中…' : '演练测试'}</span>
            </button>

            <button
              type="submit"
              data-testid="save-routing-policy-btn"
              disabled={saving}
              className="h-7 px-3 rounded-md text-ao-body font-medium flex items-center gap-1 cursor-pointer disabled:opacity-50 ao-btn-primary"
            >
              <Save className="w-3 h-3" />
              <span>{saving ? '保存中…' : '保存设置'}</span>
            </button>
          </div>
        </div>
      </form>

      {/* 一键演练结果 */}
      {simulationError && (
        <FormFailure
          testId="routing-simulation-error"
          headline={simulationError.headline}
          hint={simulationError.hint}
          detail={simulationError}
        />
      )}
      {simulationReport && simulationEstimated && (
        <FormFailure
          testId="routing-simulation-estimated"
          kind="changed"
          headline={
            simulationEstimated === 'unsupported'
              ? '当前本地服务不支持演练接口，下面是这个页面自己估算的'
              : '没有问到本地服务，下面是这个页面自己估算的'
          }
          hint={
            simulationEstimated === 'unsupported'
              ? '真正派工时选谁、花不花钱，以本地服务的结果为准。'
              : '真正派工时选谁、花不花钱，以本地服务的结果为准。稍后再演练一次。'
          }
        />
      )}
      {simulationReport && (
        <div
          data-testid="routing-simulation-results"
          className="p-3 rounded-xl bg-ao-canvas border border-ao-strong space-y-2"
        >
          <div className="flex items-center justify-between border-b border-ao-hairline pb-2">
            <span className="text-ao-body font-medium text-ao-primary">
              三级备用演练结果
            </span>
            {simulationReport.supervisor && (
              <span className="text-ao-caption font-mono-tabular text-ao-secondary">
                主控模型：{simulationReport.supervisor.agentName} ·{' '}
                {simulationReport.supervisor.modelId}
              </span>
            )}
          </div>

          <div className="space-y-2">
            {simulationReport.scenarios.map((sc) => (
              <div
                key={sc.id}
                data-testid={`simulation-scenario-${sc.id}`}
                data-route-stage={sc.decision.stage}
                className="p-2 rounded-lg bg-ao-surface border border-ao-hairline space-y-1"
              >
                <div className="flex items-center justify-between gap-2">
                  <div className="flex items-center gap-2 min-w-0">
                    {sc.passed ? (
                      <CheckCircle2 className="w-3 h-3 text-emerald-500 shrink-0" />
                    ) : (
                      <XCircle className="w-3 h-3 text-red-500 shrink-0" />
                    )}
                    <span className="text-ao-body font-medium text-ao-primary truncate">
                      {sc.title}
                    </span>
                  </div>
                  <div className="flex items-center gap-1 shrink-0">
                    <RouteStageBadge
                      stage={sc.decision.stage}
                      modelId={sc.decision.modelId}
                      reason={sc.decision.reason}
                      fallbackTrail={sc.decision.fallbackTrail}
                    />
                    <span className="text-ao-caption font-mono-tabular text-ao-primary">
                      {sc.decision.agentName} · {sc.decision.modelId}
                    </span>
                  </div>
                </div>
                <div className="text-ao-caption text-ao-muted pl-4">
                  {sc.decision.fallbackTrail.join(' → ')}
                </div>
              </div>
            ))}
          </div>
        </div>
      )}
    </div>
  );
};
