import { useEnabledSkills } from '../store/useEnabledSkills';
import { PluginPanel } from './PluginPanel';
import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { AnimatePresence, motion } from 'framer-motion';
import { Dialog } from './Dialog';
import { tabList } from './tabList.ts';
import { UI_TERMS } from './uiNames';
import {
  AlertTriangle,
  Bot,
  FlaskConical,
  BarChart3,
  CheckCircle2,
  Clock,
  Cpu,
  Download,
  FileUp,
  Folder,
  Building2,
  Layers,
  Loader2,
  MessageSquareText,
  Monitor,
  Moon,
  Network,
  Pencil,
  Plus,
  RefreshCw,
  Route,
  Save,
  Search,
  Sun,
  Trash2,
  Users,
  Wifi,
  X,
  XCircle,
} from 'lucide-react';
import type {
  PrerequisiteScope,
  ProviderType,
  SkillItem,
  TestProviderResult,
} from '@agent-office/shared';
import { apiClient } from '../api/client';
import { describeFailure, type UiError } from '../api/errors.ts';
import {
  type SettingsTab,
  type ThemeMode,
  useOfficeStore,
} from '../store/useOfficeStore';
import { useWorktreeLeftovers } from '../store/worktreeLeftovers';
import { CliBrandIcon, getCliTheme, getCliTileStyle } from '../utils/cliTheme';
import { CliInstallButton } from './CliInstallButton';
import { CliCommandLine } from './CliCommandLine';
import { keyLabel } from '../utils/shortcutLabel.ts';
import { FormFailure } from './FormFailure';
import { BalanceQuerySetting, useBalanceQuery } from './BalanceQuerySetting';
import { useRefusal } from './useRefusal';
import { DispatchLogsTab } from './DispatchLogsTab';
import { LocalRelaysTab } from './LocalRelaysTab';
import { RoutingPolicyTab } from './RoutingPolicyTab';
import { MOTION_FAST } from '../utils/motion';
import { keyNotice } from '../utils/balanceQuery.ts';
import { useWorldAvailable } from '../world/hooks';
import { WorldSettingsTab } from './world/WorldSettingsTab';
import { OrgSettingsTab } from './org/OrgSettingsTab';
import { UpdateTab } from './UpdateTab';
import { LeftoverCopies } from './LeftoverCopies';
import { LocalFoldersTab } from './LocalFoldersTab';
import { useLocalFolders } from '../localFolder';
import { WorktreeLeftoversPanel, worktreeLeftoversReminder } from './WorktreeLeftoversPanel';
import { GUARD_COOLING_CLASS, GuardLabel } from './GuardLabel';
import { oneClickPerBurst } from './oneClick.ts';
import { agreesTo, useGuardCooling, whyNot, type NotMeant } from './pressOrigin.ts';
import { useSecondPress } from './secondPress.ts';

// ============================================================================
// Tab 1: 模型与 API（大厂一键预设 + 渐进披露：卡片一览 + 按需展开表单）
// ============================================================================

interface ProviderPreset {
  id: string;
  label: string;
  name: string;
  type: ProviderType;
  baseUrl: string;
  models: string[];
  selectedModel: string;
  agentName: string;
  agentDisplayName: string;
  roleTag: string;
  iconHint: string;
}

const PROVIDER_PRESETS: readonly ProviderPreset[] = [
  {
    id: 'deepseek',
    label: 'DeepSeek 官方',
    name: 'DeepSeek',
    type: 'openai-compatible',
    baseUrl: 'https://api.deepseek.com/v1',
    models: ['deepseek-chat', 'deepseek-reasoner'],
    selectedModel: 'deepseek-chat',
    agentName: 'deepseek',
    agentDisplayName: 'DeepSeek',
    roleTag: '深度推理与编码',
    iconHint: 'deepseek',
  },
  {
    id: 'kimi',
    label: '月之暗面 Kimi',
    name: 'Kimi (Moonshot)',
    type: 'openai-compatible',
    baseUrl: 'https://api.moonshot.cn/v1',
    models: ['kimi-k2-0711-preview', 'moonshot-v1-128k'],
    selectedModel: 'kimi-k2-0711-preview',
    agentName: 'kimi-api',
    agentDisplayName: 'Kimi API',
    roleTag: '超长上下文',
    iconHint: 'kimi',
  },
  {
    id: 'qwen',
    label: '通义千问 Qwen',
    name: '通义千问 Qwen',
    type: 'openai-compatible',
    baseUrl: 'https://dashscope.aliyuncs.com/compatible-mode/v1',
    models: ['qwen3-coder-plus', 'qwen-max'],
    selectedModel: 'qwen3-coder-plus',
    agentName: 'qwen-api',
    agentDisplayName: 'Qwen API',
    roleTag: '编码全栈',
    iconHint: 'qwen',
  },
  {
    id: 'glm',
    label: '智谱 GLM',
    name: '智谱 GLM',
    type: 'openai-compatible',
    baseUrl: 'https://open.bigmodel.cn/api/paas/v4',
    models: ['glm-4.5', 'glm-4-plus'],
    selectedModel: 'glm-4.5',
    agentName: 'glm',
    agentDisplayName: '智谱 GLM',
    roleTag: '中文工程',
    iconHint: 'glm',
  },
  {
    id: 'openrouter',
    label: 'OpenRouter',
    name: 'OpenRouter',
    type: 'openai-compatible',
    baseUrl: 'https://openrouter.ai/api/v1',
    models: ['deepseek/deepseek-r1:free', 'anthropic/claude-sonnet-4'],
    selectedModel: 'deepseek/deepseek-r1:free',
    agentName: 'openrouter',
    agentDisplayName: 'OpenRouter',
    roleTag: '多模型聚合',
    iconHint: 'openrouter',
  },
];

const GuardedDeleteIconButton: React.FC<{
  guardName: string;
  showing: string;
  ariaLabel: string;
  stopPropagation?: boolean;
  isBusy?: () => boolean;
  onDelete: () => void;
  onNotMeant: (why: NotMeant) => void;
}> = ({ guardName, showing, ariaLabel, stopPropagation, isBusy, onDelete, onNotMeant }) => {
  const cooling = useGuardCooling(guardName);
  const onChanged = useCallback(() => {}, []);
  const second = useSecondPress<string>([showing], onChanged);
  const { onClick: onAgreeClick, ...agreeProps } = agreesTo(
    guardName,
    (waited) => {
      if (!waited || second.press(showing, guardName, false, waited) !== 'agree') {
        onNotMeant('just-changed');
        return false;
      }
      onDelete();
      return true;
    },
    onNotMeant,
  );
  return (
    <button
      type="button"
      aria-label={ariaLabel}
      aria-disabled={cooling || undefined}
      title={cooling ? `${ariaLabel}（请稍候）` : ariaLabel}
      {...agreeProps}
      onClick={(e) => {
        if (stopPropagation) e.stopPropagation();
        if (isBusy?.()) return;
        onAgreeClick(e);
      }}
      className={`w-6 h-6 rounded-md border flex items-center justify-center text-ao-muted hover:text-red-500 hover:bg-red-500/10 cursor-pointer shrink-0 ${
        cooling ? `border-ao-hairline ${GUARD_COOLING_CLASS}` : 'border-transparent'
      }`}
    >
      {cooling ? <Clock className="w-3 h-3" aria-hidden="true" /> : <Trash2 className="w-3 h-3" />}
    </button>
  );
};

const GuardedActionButton: React.FC<{
  guardName: string;
  showing: string;
  label: string;
  icon: React.ReactNode;
  title?: string;
  className: string;
  isBusy?: () => boolean;
  onAgree: () => void;
  onNotMeant: (why: NotMeant) => void;
}> = ({ guardName, showing, label, icon, title, className, isBusy, onAgree, onNotMeant }) => {
  const cooling = useGuardCooling(guardName);
  const onChanged = useCallback(() => {}, []);
  const second = useSecondPress<string>([showing], onChanged);
  const { onClick: onAgreeClick, ...agreeProps } = agreesTo(
    guardName,
    (waited) => {
      if (!waited || second.press(showing, guardName, false, waited) !== 'agree') {
        onNotMeant('just-changed');
        return false;
      }
      onAgree();
      return true;
    },
    onNotMeant,
  );
  return (
    <button
      type="button"
      aria-disabled={cooling || undefined}
      title={title}
      {...agreeProps}
      onClick={(e) => {
        if (isBusy?.()) return;
        onAgreeClick(e);
      }}
      className={`${className}${cooling ? ` ${GUARD_COOLING_CLASS}` : ''}`}
    >
      {icon}
      <GuardLabel label={label} cooling={cooling} />
    </button>
  );
};

const ProvidersTab: React.FC = () => {
  const providers = useOfficeStore((s) => s.providers);
  const customAgents = useOfficeStore((s) => s.customAgents);
  const upsertProvider = useOfficeStore((s) => s.upsertProvider);
  const deleteProvider = useOfficeStore((s) => s.deleteProvider);
  const upsertCustomAgent = useOfficeStore((s) => s.upsertCustomAgent);
  const deleteCustomAgent = useOfficeStore((s) => s.deleteCustomAgent);

  const [providerFormOpen, setProviderFormOpen] = useState(false);
  const [editingProviderId, setEditingProviderId] = useState<string | undefined>(undefined);
  const [activePreset, setActivePreset] = useState<ProviderPreset | null>(null);
  const [autoCreateMember, setAutoCreateMember] = useState(false);
  const [provName, setProvName] = useState('');
  const [provType, setProvType] = useState<ProviderType>('openai-compatible');
  const [provBaseUrl, setProvBaseUrl] = useState('https://api.openai.com/v1');
  const [provApiKey, setProvApiKey] = useState('');
  const [provModels, setProvModels] = useState<string[]>([]);
  const [provSelectedModel, setProvSelectedModel] = useState('');
  const [testResult, setTestResult] = useState<TestProviderResult | null>(null);
  const [testing, setTesting] = useState(false);
  const [savingProv, setSavingProv] = useState(false);
  const [provNotice, setProvNotice] = useState<string | null>(null);
  const [provFailure, setProvFailure] = useState<UiError | null>(null);

  const [agentFormOpen, setAgentFormOpen] = useState(false);
  const [agentName, setAgentName] = useState('');
  const [agentDisplayName, setAgentDisplayName] = useState('');
  const [agentProviderId, setAgentProviderId] = useState('');
  const [agentModelId, setAgentModelId] = useState('');
  const [agentRoleTag, setAgentRoleTag] = useState('');
  const [agentPrompt, setAgentPrompt] = useState('');
  const [savingAgent, setSavingAgent] = useState(false);
  const [agentNotice, setAgentNotice] = useState<string | null>(null);
  const [agentFailure, setAgentFailure] = useState<UiError | null>(null);

  useEffect(() => {
    if (!agentProviderId && providers.length > 0) {
      setAgentProviderId(providers[0].id);
      setAgentModelId(providers[0].selectedModel || providers[0].models[0] || '');
    }
  }, [providers, agentProviderId]);

  const resetProviderForm = () => {
    setEditingProviderId(undefined);
    setActivePreset(null);
    setAutoCreateMember(false);
    setProvName('');
    setProvType('openai-compatible');
    setProvBaseUrl('https://api.openai.com/v1');
    setProvApiKey('');
    setProvModels([]);
    setProvSelectedModel('');
    setTestResult(null);
  };

  const openNewProviderForm = () => {
    resetProviderForm();
    setProvNotice(null);
    setProvFailure(null);
    setProviderFormOpen(true);
  };

  const applyPreset = (preset: ProviderPreset) => {
    setEditingProviderId(undefined);
    setActivePreset(preset);
    setAutoCreateMember(true);
    setProvName(preset.name);
    setProvType(preset.type);
    setProvBaseUrl(preset.baseUrl);
    setProvApiKey('');
    setProvModels(preset.models);
    setProvSelectedModel(preset.selectedModel);
    setTestResult(null);
    setProvNotice(null);
    setProvFailure(null);
    setProviderFormOpen(true);
  };

  const selectProviderForEdit = (id: string) => {
    const found = providers.find((p) => p.id === id);
    if (!found) return;
    setEditingProviderId(found.id);
    setActivePreset(null);
    setAutoCreateMember(false);
    setProvName(found.name);
    setProvType(found.type);
    setProvBaseUrl(found.baseUrl);
    setProvApiKey('');
    setProvModels(found.models ?? []);
    setProvSelectedModel(found.selectedModel || found.models?.[0] || '');
    setTestResult(null);
    setProvNotice(null);
    setProvFailure(null);
    setProviderFormOpen(true);
  };

  const handleTestProvider = async () => {
    setTesting(true);
    setTestResult(null);
    try {
      const res = await apiClient.testProvider({
        providerId: editingProviderId,
        type: provType,
        baseUrl: provBaseUrl.trim(),
        apiKey: provApiKey.trim(),
        modelId: provSelectedModel || undefined,
      });
      setTestResult(res);
      if (res.ok && res.models && res.models.length > 0) {
        setProvModels(res.models);
        if (!provSelectedModel || !res.models.includes(provSelectedModel)) {
          setProvSelectedModel(res.models[0]);
        }
      }
    } catch (err) {
      setTestResult({
        ok: false,
        message: '连通性测试失败',
        error: err instanceof Error ? err.message : '网络请求异常',
      });
    } finally {
      setTesting(false);
    }
  };

  const handleSaveProvider = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!provName.trim() || !provBaseUrl.trim()) return;
    setSavingProv(true);
    setProvFailure(null);
    /** 服务商存好之后的 id：接着建成员没成时，再点保存是改它，不会存出第二个。 */
    let storedId: string | undefined;
    try {
      const targetName = provName.trim();
      const targetBaseUrl = provBaseUrl.trim();
      const chosenModel = provSelectedModel || provModels[0] || '';
      const wasEditing = Boolean(editingProviderId);
      const shouldCreateMember = !wasEditing && autoCreateMember;
      const presetSnapshot = activePreset;

      await upsertProvider({
        id: editingProviderId,
        name: targetName,
        type: provType,
        baseUrl: targetBaseUrl,
        apiKey: provApiKey.trim(),
        models: provModels,
        selectedModel: chosenModel || undefined,
      });

      let extraMemberMsg = '';
      if (shouldCreateMember && chosenModel) {
        const latestState = useOfficeStore.getState();
        const createdProv = [...latestState.providers]
          .reverse()
          .find((p) => p.name === targetName || p.baseUrl === targetBaseUrl);
        if (createdProv) {
          storedId = createdProv.id;
          const slug =
            presetSnapshot?.agentName ||
            targetName
              .toLowerCase()
              .replace(/[^a-z0-9]+/g, '-')
              .replace(/^-|-$/g, '') ||
            'api-agent';
          const alreadyExists = latestState.customAgents.some(
            (ca) => ca.name.toLowerCase() === slug.toLowerCase(),
          );
          if (!alreadyExists) {
            await upsertCustomAgent({
              name: slug,
              displayName: presetSnapshot?.agentDisplayName || targetName,
              providerId: createdProv.id,
              modelId: chosenModel,
              roleTag: presetSnapshot?.roleTag,
            });
            extraMemberMsg = `，已作为成员 @${slug} 加入左侧栏`;
          }
        }
      }

      setProvNotice(
        wasEditing
          ? `已更新服务商「${targetName}」`
          : `已添加服务商「${targetName}」${extraMemberMsg}`,
      );
      resetProviderForm();
      setProviderFormOpen(false);
    } catch (err) {
      if (storedId) {
        setEditingProviderId(storedId);
        const failure = describeFailure('createMember', err);
        setProvFailure({ ...failure, headline: `服务商已经保存，但${failure.headline}`, hint: '可以在下面「新建成员」里再建一次。' });
      } else {
        setProvFailure(describeFailure('saveProvider', err));
      }
    } finally {
      setSavingProv(false);
    }
  };

  const balanceQuery = useBalanceQuery();
  const balanceNotice = keyNotice(provBaseUrl, balanceQuery.state.enabled);

  const { attempt, refusal, isBusy } = useRefusal();
  const [guardNotTaken, setGuardNotTaken] = useState<{ key: string; text: string } | null>(null);
  const editingNow = useRef(editingProviderId);
  useEffect(() => { editingNow.current = editingProviderId; });

  const selectedProviderForAgent = useMemo(
    () => providers.find((p) => p.id === agentProviderId),
    [providers, agentProviderId],
  );

  const handleCreateCustomAgent = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!agentName.trim() || !agentDisplayName.trim() || !agentProviderId || !agentModelId.trim()) {
      return;
    }
    setSavingAgent(true);
    setAgentFailure(null);
    try {
      const display = agentDisplayName.trim();
      await upsertCustomAgent({
        name: agentName.trim(),
        displayName: display,
        providerId: agentProviderId,
        modelId: agentModelId.trim(),
        roleTag: agentRoleTag.trim() || undefined,
        systemPrompt: agentPrompt.trim() || undefined,
      });
      setAgentNotice(`已添加虚拟成员「${display}」`);
      setAgentName('');
      setAgentDisplayName('');
      setAgentRoleTag('');
      setAgentPrompt('');
      setAgentFormOpen(false);
    } catch (err) {
      setAgentFailure(describeFailure('createMember', err));
    } finally {
      setSavingAgent(false);
    }
  };

  const inputClass =
    'w-full h-7 px-2 rounded-md bg-ao-surface border border-ao-hairline focus:border-ao-strong outline-none text-ao-body text-ao-primary placeholder:text-ao-muted transition-colors';

  return (
    <div className="space-y-5">
      {/* 区块 1：第三方 API 服务商 */}
      <section className="space-y-3">
        <div className="flex items-center justify-between gap-2">
          <div>
            <h3 className="text-ao-title font-semibold text-ao-primary">第三方 API 服务商</h3>
            <p className="text-ao-body text-ao-muted mt-0.5">
              接入 OpenAI、Anthropic、DeepSeek 或任意兼容接口，供调度与虚拟成员使用
            </p>
          </div>
          {!providerFormOpen && (
            <button
              type="button"
              onClick={openNewProviderForm}
              className="h-6 px-2 rounded-md text-ao-body font-medium flex items-center gap-1 transition-colors shrink-0 cursor-pointer ao-btn-primary"
            >
              <Plus className="w-3 h-3" />
              <span>自定义添加</span>
            </button>
          )}
        </div>

        {/* 大厂模型一键预设条（DeepSeek / Kimi / 通义千问 / 智谱 / OpenRouter） */}
        <div className="flex flex-wrap items-center gap-1">
          <span className="text-ao-body text-ao-muted mr-0.5">大厂一键接入：</span>
          {PROVIDER_PRESETS.map((preset) => {
            const theme = getCliTheme(preset.iconHint, 'api');
            return (
              <button
                key={preset.id}
                type="button"
                onClick={() => applyPreset(preset)}
                className="h-6 pl-1 pr-2 rounded-md text-ao-body text-ao-primary flex items-center gap-1 transition-colors cursor-pointer ao-btn"
              >
                <span
                  className="w-3.5 h-3.5 rounded flex items-center justify-center shrink-0"
                  style={getCliTileStyle(theme)}
                >
                  <CliBrandIcon agentIdOrName={preset.iconHint} kind="api" size={10} onTile />
                </span>
                <span>{preset.label}</span>
              </button>
            );
          })}
        </div>

        {provNotice && (
          <div className="px-3 py-2 rounded-lg bg-emerald-500/10 border border-emerald-500/25 text-ao-body text-emerald-700 dark:text-emerald-300 flex items-center justify-between gap-2">
            <span className="flex items-center gap-1">
              <CheckCircle2 className="w-3 h-3 shrink-0" />
              <span>{provNotice}</span>
            </span>
            <button
              type="button"
              onClick={() => setProvNotice(null)}
              className="text-ao-muted hover:text-ao-primary cursor-pointer"
            >
              <X className="w-3 h-3" />
            </button>
          </div>
        )}

        {providers.length > 0 ? (
          <div className="grid grid-cols-1 md:grid-cols-2 gap-2">
            {providers.map((p) => {
              const hint = `${p.name} ${p.selectedModel || p.models[0] || ''} ${p.type}`;
              const cliTheme = getCliTheme(hint, 'api');
              const isEditing = providerFormOpen && editingProviderId === p.id;
              return (
                <React.Fragment key={p.id}>
                <div
                  data-focus-place
                  {...oneClickPerBurst}
                  onClick={() => selectProviderForEdit(p.id)}
                  className={`p-3 rounded-xl border cursor-pointer flex items-center justify-between gap-2 transition-all ${
                    isEditing
                      ? 'bg-ao-elevated border-ao-strong'
                      : 'bg-ao-canvas border-ao-hairline hover:border-ao-strong'
                  }`}
                >
                  <div className="flex items-center gap-2 min-w-0">
                    <span
                      className="w-7 h-7 rounded-lg flex items-center justify-center shrink-0"
                      style={getCliTileStyle(cliTheme)}
                    >
                      <CliBrandIcon agentIdOrName={hint} kind="api" size={17} onTile />
                    </span>
                    <div className="min-w-0">
                      <div className="flex items-center gap-1">
                        <span
                          className="w-1.5 h-1.5 rounded-full shrink-0"
                          style={{ backgroundColor: p.isVerified ? '#10B981' : '#71717A' }}
                        />
                        <span className="text-ao-title font-medium text-ao-primary truncate">
                          {p.name}
                        </span>
                        <span className="text-ao-caption px-1  rounded bg-ao-elevated border border-ao-hairline text-ao-muted font-mono-tabular shrink-0">
                          {p.type === 'anthropic' ? 'Anthropic' : 'OpenAI'}
                        </span>
                      </div>
                      <div className="mt-0.5 text-ao-body text-ao-muted font-mono-tabular truncate">
                        {p.selectedModel || p.models[0] || p.baseUrl}
                      </div>
                    </div>
                  </div>

                  <div className="flex items-center gap-0.5 shrink-0">
                    <button
                      type="button"
                      aria-label={`编辑服务商 ${p.name}`}
                      onClick={(e) => {
                        e.stopPropagation();
                        selectProviderForEdit(p.id);
                      }}
                      className="w-6 h-6 rounded-md flex items-center justify-center text-ao-muted hover:text-ao-primary cursor-pointer ao-btn-quiet"
                    >
                      <Pencil className="w-3 h-3" />
                    </button>
                    <GuardedDeleteIconButton
                      guardName={`delete-provider ${p.id}`}
                      showing={`${p.id}:${p.name}`}
                      ariaLabel={`删除服务商 ${p.name}`}
                      stopPropagation
                      isBusy={() => isBusy(`provider:${p.id}`)}
                      onDelete={() => {
                        setGuardNotTaken(null);
                        void attempt(`provider:${p.id}`, 'deleteProvider', () => deleteProvider(p.id)).then((done) => {
                          // As it is by now: the form may be about another one.
                          if (done && editingNow.current === p.id) {
                            resetProviderForm();
                            setProviderFormOpen(false);
                          }
                        });
                      }}
                      onNotMeant={(why) => setGuardNotTaken({ key: `provider:${p.id}`, text: whyNot(why, '没有删除', `服务商 ${p.name}`, `删除服务商 ${p.name}`, 'delete') })}
                    />
                  </div>
                </div>
                {guardNotTaken?.key === `provider:${p.id}` && (
                  <p role="alert" className="col-span-full text-ao-caption text-red-600 dark:text-red-400">{guardNotTaken.text}</p>
                )}
                {refusal(`provider:${p.id}`, '这个服务商还在。', 'col-span-full')}
                </React.Fragment>
              );
            })}
          </div>
        ) : (
          !providerFormOpen && (
            <div className="p-4 rounded-xl bg-ao-canvas border border-dashed border-ao-hairline flex flex-col items-center justify-center text-center gap-2">
              <div className="text-ao-title font-medium text-ao-primary">尚未添加第三方 API 服务商</div>
              <p className="text-ao-body text-ao-muted max-w-[380px]">
                如果仅使用本机已登录的 Claude / Codex / Antigravity 等本地工具，无需额外配置这里
              </p>
              <button
                type="button"
                onClick={openNewProviderForm}
                className="mt-1 h-6 px-3 rounded-md text-ao-body text-ao-primary flex items-center gap-1 cursor-pointer ao-btn"
              >
                <Plus className="w-3 h-3 text-ao-accent" />
                <span>添加第一个服务商</span>
              </button>
            </div>
          )
        )}

        {/* 按需展开：服务商编辑/新建表单 */}
        <AnimatePresence initial={false}>
          {providerFormOpen && (
            <motion.form
              initial={{ opacity: 0, y: -4 }}
              animate={{ opacity: 1, y: 0 }}
              exit={{ opacity: 0, y: -4 }}
              transition={MOTION_FAST}
              onSubmit={handleSaveProvider}
              className="p-4 rounded-xl bg-ao-canvas border border-ao-strong space-y-3"
            >
              <div className="flex items-center justify-between pb-2 border-b border-ao-hairline">
                <span className="text-ao-title font-semibold text-ao-primary">
                  {editingProviderId ? `编辑服务商：${provName}` : '新增 API 服务商'}
                </span>
                <button
                  type="button"
                  onClick={() => {
                    resetProviderForm();
                    setProviderFormOpen(false);
                  }}
                  className="text-ao-body text-ao-muted hover:text-ao-primary cursor-pointer"
                >
                  取消
                </button>
              </div>

              <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
                <div>
                  <label className="block text-ao-body text-ao-secondary mb-1">服务商名称</label>
                  <input
                    type="text"
                    required
                    value={provName}
                    onChange={(e) => setProvName(e.target.value)}
                    placeholder="例如：DeepSeek / OpenRouter"
                    className={inputClass}
                  />
                </div>

                <div>
                  <label className="block text-ao-body text-ao-secondary mb-1">协议类型</label>
                  <select
                    value={provType}
                    onChange={(e) => setProvType(e.target.value as ProviderType)}
                    className={inputClass}
                  >
                    <option value="openai-compatible">OpenAI Compatible</option>
                    <option value="anthropic">Anthropic Messages</option>
                  </select>
                </div>
              </div>

              <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
                <div>
                  <label className="block text-ao-body text-ao-secondary mb-1">Base URL</label>
                  <input
                    type="url"
                    required
                    value={provBaseUrl}
                    onChange={(e) => setProvBaseUrl(e.target.value)}
                    placeholder="https://api.openai.com/v1"
                    className={`${inputClass} font-mono-tabular`}
                  />
                </div>

                <div>
                  <label className="block text-ao-body text-ao-secondary mb-1">
                    API Key {editingProviderId ? '（留空保持原密钥）' : ''}
                  </label>
                  <input
                    type="password"
                    value={provApiKey}
                    onChange={(e) => setProvApiKey(e.target.value)}
                    placeholder="sk-..."
                    aria-describedby={balanceNotice ? 'provider-key-balance' : undefined}
                    className={`${inputClass} font-mono-tabular`}
                  />
                </div>
              </div>

              {balanceNotice && (
                <p id="provider-key-balance" data-testid="provider-key-balance" className="text-ao-caption text-ao-secondary">
                  {balanceNotice}
                </p>
              )}

              <div className="grid grid-cols-1 sm:grid-cols-2 gap-3 items-end">
                <div>
                  <label className="block text-ao-body text-ao-secondary mb-1">默认模型 ID</label>
                  {provModels.length > 0 ? (
                    <select
                      value={provSelectedModel}
                      onChange={(e) => setProvSelectedModel(e.target.value)}
                      className={`${inputClass} font-mono-tabular`}
                    >
                      {provModels.map((m) => (
                        <option key={m} value={m}>
                          {m}
                        </option>
                      ))}
                    </select>
                  ) : (
                    <input
                      type="text"
                      value={provSelectedModel}
                      onChange={(e) => setProvSelectedModel(e.target.value)}
                      placeholder="gpt-4o / claude-sonnet-4（可先测试拉取）"
                      className={`${inputClass} font-mono-tabular`}
                    />
                  )}
                </div>

                <div className="flex items-center justify-end gap-2">
                  <button
                    type="button"
                    disabled={testing || !provBaseUrl.trim()}
                    onClick={() => void handleTestProvider()}
                    className="h-7 px-2 rounded-md text-ao-body text-ao-primary flex items-center gap-1 disabled:opacity-50 cursor-pointer ao-btn"
                  >
                    <Wifi className={`w-3 h-3 ${testing ? 'animate-pulse text-amber-500' : ''}`} />
                    <span>{testing ? '测速中…' : '测试并拉取模型'}</span>
                  </button>

                  <button
                    type="submit"
                    disabled={savingProv}
                    className="h-7 px-3 rounded-md text-ao-body font-medium flex items-center gap-1 cursor-pointer ao-btn-primary"
                  >
                    <Save className="w-3 h-3" />
                    <span>{editingProviderId ? '保存修改' : '保存'}</span>
                  </button>
                </div>
              </div>

              {provFailure && <FormFailure testId="provider-save-error" detail={provFailure} headline={provFailure.headline} hint={`${provFailure.hint} 刚才填的内容还在。`} />}

              {!editingProviderId && (
                <label className="flex items-center gap-2 text-ao-body text-ao-secondary cursor-pointer select-none pt-0.5">
                  <input
                    type="checkbox"
                    checked={autoCreateMember}
                    onChange={(e) => setAutoCreateMember(e.target.checked)}
                    className="w-3 h-3 rounded accent-sky-500 cursor-pointer"
                  />
                  <span>保存后会作为成员出现在左侧栏，可以直接 @ 它协作</span>
                </label>
              )}

              {testResult && (
                <div
                  className={`px-3 py-2 rounded-lg border text-ao-body flex items-center justify-between gap-2 ${
                    testResult.ok
                      ? 'bg-emerald-500/10 border-emerald-500/30 text-emerald-700 dark:text-emerald-300'
                      : 'bg-red-500/10 border-red-500/30 text-red-700 dark:text-red-300'
                  }`}
                >
                  <div className="flex items-center gap-1 min-w-0">
                    {testResult.ok ? (
                      <CheckCircle2 className="w-3 h-3 shrink-0" />
                    ) : (
                      <XCircle className="w-3 h-3 shrink-0" />
                    )}
                    <span className="truncate">
                      {testResult.message}
                      {testResult.error ? ` (${testResult.error})` : ''}
                    </span>
                  </div>
                  {testResult.latencyMs !== undefined && (
                    <span className="font-mono-tabular text-ao-body shrink-0">
                      {testResult.latencyMs}ms · {testResult.models?.length ?? 0} 模型
                    </span>
                  )}
                </div>
              )}
            </motion.form>
          )}
        </AnimatePresence>

        <BalanceQuerySetting state={balanceQuery.state} onChange={balanceQuery.save} onRetry={balanceQuery.reload} />
      </section>

      {/* 区块 2：自定义 API 虚拟群成员 */}
      <section className="pt-4 border-t border-ao-hairline space-y-3">
        <div className="flex items-center justify-between gap-2">
          <div>
            <h3 className="text-ao-title font-semibold text-ao-primary flex items-center gap-1">
              <Bot className="w-3.5 h-3.5 text-ao-muted" />
              <span>自定义 API 虚拟成员</span>
            </h3>
            <p className="text-ao-body text-ao-muted mt-0.5">
              把第三方 API 模型添加为成员，可以设为主控，也可以在对话里 @ 它
            </p>
          </div>
          {!agentFormOpen && (
            <button
              type="button"
              disabled={providers.length === 0}
              onClick={() => {
                setAgentNotice(null);
                setAgentFailure(null);
                setAgentFormOpen(true);
              }}
              title={providers.length === 0 ? '请先添加上方 API 服务商' : '新建虚拟成员'}
              className="h-6 px-2 rounded-md text-ao-body text-ao-primary flex items-center gap-1 disabled:opacity-50 cursor-pointer shrink-0 ao-btn"
            >
              <Plus className="w-3 h-3 text-ao-accent" />
              <span>新建成员</span>
            </button>
          )}
        </div>

        {agentNotice && (
          <div className="px-3 py-2 rounded-lg bg-emerald-500/10 border border-emerald-500/25 text-ao-body text-emerald-700 dark:text-emerald-300 flex items-center justify-between gap-2">
            <span className="flex items-center gap-1">
              <CheckCircle2 className="w-3 h-3 shrink-0" />
              <span>{agentNotice}</span>
            </span>
            <button
              type="button"
              onClick={() => setAgentNotice(null)}
              className="text-ao-muted hover:text-ao-primary cursor-pointer"
            >
              <X className="w-3 h-3" />
            </button>
          </div>
        )}

        {customAgents.length > 0 ? (
          <div className="grid grid-cols-1 md:grid-cols-2 gap-2">
            {customAgents.map((ca) => {
              const prov = providers.find((p) => p.id === ca.providerId);
              const hint = `${ca.modelId} ${ca.name} ${prov?.name ?? ''}`;
              const cliTheme = getCliTheme(hint, 'api');
              return (
                <React.Fragment key={ca.id}>
                <div
                  data-focus-place
                  {...oneClickPerBurst}
                  className="p-3 rounded-xl bg-ao-canvas border border-ao-hairline flex items-center justify-between gap-2"
                >
                  <div className="flex items-center gap-2 min-w-0">
                    <span
                      className="w-7 h-7 rounded-lg flex items-center justify-center shrink-0"
                      style={getCliTileStyle(cliTheme)}
                    >
                      <CliBrandIcon agentIdOrName={hint} kind="api" size={17} onTile />
                    </span>
                    <div className="min-w-0">
                      <div className="flex items-center gap-1 text-ao-body">
                        <span className="font-medium text-ao-primary truncate">
                          {ca.displayName}
                        </span>
                        <span className="text-ao-muted font-mono-tabular text-ao-body">
                          @{ca.name}
                        </span>
                        {ca.roleTag && (
                          <span className="px-1  rounded bg-ao-elevated border border-ao-hairline text-ao-caption text-ao-secondary shrink-0">
                            {ca.roleTag}
                          </span>
                        )}
                      </div>
                      <div className="text-ao-body text-ao-muted font-mono-tabular mt-0.5 truncate">
                        {prov?.name ?? ca.providerId} · {ca.modelId}
                      </div>
                    </div>
                  </div>
                  <GuardedDeleteIconButton
                    guardName={`delete-custom-agent ${ca.id}`}
                    showing={`${ca.id}:${ca.displayName}`}
                    ariaLabel={`删除成员 ${ca.displayName}`}
                    isBusy={() => isBusy(`member:${ca.id}`)}
                    onDelete={() => {
                      setGuardNotTaken(null);
                      void attempt(`member:${ca.id}`, 'deleteMember', () => deleteCustomAgent(ca.id));
                    }}
                    onNotMeant={(why) => setGuardNotTaken({ key: `member:${ca.id}`, text: whyNot(why, '没有删除', `成员 ${ca.displayName}`, `删除成员 ${ca.displayName}`, 'delete') })}
                  />
                </div>
                {guardNotTaken?.key === `member:${ca.id}` && (
                  <p role="alert" className="col-span-full text-ao-caption text-red-600 dark:text-red-400">{guardNotTaken.text}</p>
                )}
                {refusal(`member:${ca.id}`, '这位成员还在。', 'col-span-full')}
                </React.Fragment>
              );
            })}
          </div>
        ) : (
          !agentFormOpen && (
            <div className="px-4 py-3 rounded-xl bg-ao-canvas border border-ao-hairline text-ao-body text-ao-muted">
              暂无自定义 API 虚拟成员{providers.length > 0 ? '，可点击右上角「新建成员」按需创建。' : '。'}
            </div>
          )
        )}

        {/* 按需展开：新建虚拟成员表单 */}
        <AnimatePresence initial={false}>
          {agentFormOpen && (
            <motion.form
              initial={{ opacity: 0, y: -4 }}
              animate={{ opacity: 1, y: 0 }}
              exit={{ opacity: 0, y: -4 }}
              transition={MOTION_FAST}
              onSubmit={handleCreateCustomAgent}
              className="p-4 rounded-xl bg-ao-canvas border border-ao-strong space-y-3"
            >
              <div className="flex items-center justify-between pb-2 border-b border-ao-hairline">
                <span className="text-ao-title font-semibold text-ao-primary">新建 API 虚拟成员</span>
                <button
                  type="button"
                  onClick={() => setAgentFormOpen(false)}
                  className="text-ao-body text-ao-muted hover:text-ao-primary cursor-pointer"
                >
                  取消
                </button>
              </div>

              <div className="grid grid-cols-1 sm:grid-cols-3 gap-2">
                <div>
                  <label className="block text-ao-body text-ao-secondary mb-1">成员展示名</label>
                  <input
                    type="text"
                    required
                    value={agentDisplayName}
                    onChange={(e) => setAgentDisplayName(e.target.value)}
                    placeholder="例如：架构审查官"
                    className={inputClass}
                  />
                </div>
                <div>
                  <label className="block text-ao-body text-ao-secondary mb-1">@内部代号</label>
                  <input
                    type="text"
                    required
                    value={agentName}
                    onChange={(e) => setAgentName(e.target.value)}
                    placeholder="architect"
                    className={`${inputClass} font-mono-tabular`}
                  />
                </div>
                <div>
                  <label className="block text-ao-body text-ao-secondary mb-1">职责标签（可选）</label>
                  <input
                    type="text"
                    value={agentRoleTag}
                    onChange={(e) => setAgentRoleTag(e.target.value)}
                    placeholder="系统架构师"
                    className={inputClass}
                  />
                </div>
              </div>

              <div className="grid grid-cols-1 sm:grid-cols-2 gap-2">
                <div>
                  <label className="block text-ao-body text-ao-secondary mb-1">绑定服务商</label>
                  <select
                    value={agentProviderId}
                    onChange={(e) => {
                      const pid = e.target.value;
                      setAgentProviderId(pid);
                      const found = providers.find((p) => p.id === pid);
                      if (found) {
                        setAgentModelId(found.selectedModel || found.models[0] || '');
                      }
                    }}
                    className={inputClass}
                  >
                    {providers.map((p) => (
                      <option key={p.id} value={p.id}>
                        {p.name}
                      </option>
                    ))}
                  </select>
                </div>
                <div>
                  <label className="block text-ao-body text-ao-secondary mb-1">绑定模型 ID</label>
                  {selectedProviderForAgent && selectedProviderForAgent.models.length > 0 ? (
                    <select
                      value={agentModelId}
                      onChange={(e) => setAgentModelId(e.target.value)}
                      className={`${inputClass} font-mono-tabular`}
                    >
                      {selectedProviderForAgent.models.map((m) => (
                        <option key={m} value={m}>
                          {m}
                        </option>
                      ))}
                    </select>
                  ) : (
                    <input
                      type="text"
                      required
                      value={agentModelId}
                      onChange={(e) => setAgentModelId(e.target.value)}
                      placeholder="输入模型 ID"
                      className={`${inputClass} font-mono-tabular`}
                    />
                  )}
                </div>
              </div>

              <div>
                <label className="block text-ao-body text-ao-secondary mb-1">
                  角色提示词（可选 System Prompt）
                </label>
                <textarea
                  rows={2}
                  value={agentPrompt}
                  onChange={(e) => setAgentPrompt(e.target.value)}
                  placeholder="定义该虚拟成员的专长领域、代码审查标准或输出偏好..."
                  className="w-full p-2 rounded-md bg-ao-surface border border-ao-hairline focus:border-ao-strong outline-none text-ao-body text-ao-primary resize-none"
                />
              </div>

              {agentFailure && <FormFailure testId="agent-save-error" detail={agentFailure} headline={agentFailure.headline} hint={`${agentFailure.hint} 刚才填的内容还在。`} />}
              <div className="flex justify-end">
                <button
                  type="submit"
                  disabled={savingAgent || providers.length === 0}
                  className="h-7 px-3 rounded-md text-ao-body font-medium flex items-center gap-1 cursor-pointer ao-btn-primary"
                >
                  <Plus className="w-3 h-3" />
                  <span>创建虚拟成员</span>
                </button>
              </div>
            </motion.form>
          )}
        </AnimatePresence>
      </section>
    </div>
  );
};

// ============================================================================
// Tab 2: 技能规范（Skills Studio）
// ============================================================================

const SkillsTab: React.FC = () => {
  const id=useOfficeStore(s=>s.activeSession?.id);
  const [library,setLibrary]=useState(false);
  return <div className="flex flex-col gap-3 h-full min-w-0">
    <div className="flex gap-2 text-ao-body shrink-0">
      <button type="button" className="rounded-md border border-ao-hairline px-3 py-2" aria-pressed={!library} onClick={()=>setLibrary(false)}>项目插件权限</button>
      <button type="button" className="rounded-md border border-ao-hairline px-3 py-2" aria-pressed={library} onClick={()=>setLibrary(true)}>编辑规范库</button>
    </div>
    <div className="min-h-0 flex-1 overflow-y-auto">{library?<SkillLibrary/>:id && <PluginPanel sessionId={id} key={id}/>}</div>
  </div>;
};
const SkillLibrary: React.FC = () => {
  const skills = useOfficeStore((s) => s.skills);
  const upsertSkill = useOfficeStore((s) => s.upsertSkill);
  const deleteSkill = useOfficeStore((s) => s.deleteSkill);
  const importSkill = useOfficeStore((s) => s.importSkill);

  const [selectedId, setSelectedId] = useState<string | null>(skills[0]?.id ?? null);
  const [skillQuery, setSkillQuery] = useState('');
  const [name, setName] = useState('');
  const [filename, setFilename] = useState('');
  const [description, setDescription] = useState('');
  const [triggersText, setTriggersText] = useState('');
  const [content, setContent] = useState('');
  const [enabled, setEnabled] = useState(true);
  const [isPrerequisite, setIsPrerequisite] = useState(false);
  const [prerequisiteScope, setPrerequisiteScope] = useState<PrerequisiteScope>('both');
  const [saving, setSaving] = useState(false);
  const [failure, setFailure] = useState<UiError | null>(null);

  const fileInputRef = useRef<HTMLInputElement | null>(null);
  const { attempt, refusal, isBusy } = useRefusal();
  const [importNotTaken, setImportNotTaken] = useState('');
  const [deleteNotTaken, setDeleteNotTaken] = useState('');
  const selectedNow = useRef(selectedId);
  useEffect(() => { selectedNow.current = selectedId; });

  const loadSkillIntoEditor = (sk: SkillItem | null) => {
    setFailure(null);
    if (!sk) {
      setSelectedId(null);
      setName('');
      setFilename('');
      setDescription('');
      setTriggersText('');
      setContent('# 技能执行规范 (SKILL.md)\n\n## 1. 目标与边界\n\n## 2. 验收清单\n- ');
      setEnabled(true);
      setIsPrerequisite(false);
      setPrerequisiteScope('both');
      return;
    }
    setSelectedId(sk.id);
    setName(sk.name);
    setFilename(sk.filename);
    setDescription(sk.description);
    setTriggersText(sk.triggers.join(', '));
    setContent(sk.content);
    setEnabled(sk.enabled);
    setIsPrerequisite(Boolean(sk.isPrerequisite));
    setPrerequisiteScope(sk.prerequisiteScope ?? 'both');
  };

  useEffect(() => {
    if (selectedId) {
      const found = skills.find((s) => s.id === selectedId);
      if (found) loadSkillIntoEditor(found);
    } else if (skills.length > 0 && !name && !content) {
      loadSkillIntoEditor(skills[0]);
    }
  }, [skills]);

  const filteredSkills = useMemo(() => {
    const q = skillQuery.trim().toLowerCase();
    if (!q) return skills;
    return skills.filter((sk) =>
      [sk.name, sk.description, sk.filename, ...sk.triggers].join(' ').toLowerCase().includes(q),
    );
  }, [skills, skillQuery]);

  const handleToggleEnabled = async (sk: SkillItem) => {
    const done = await attempt(`toggle:${sk.id}`, 'toggleSkill', () => upsertSkill({
      id: sk.id,
      filename: sk.filename,
      name: sk.name,
      description: sk.description,
      triggers: sk.triggers,
      content: sk.content,
      enabled: !sk.enabled,
      isPrerequisite: Boolean(sk.isPrerequisite),
      prerequisiteScope: sk.prerequisiteScope ?? 'both',
    }));
    if (done && selectedId === sk.id) {
      setEnabled(!sk.enabled);
    }
  };

  const handleSaveSkill = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!name.trim() || !content.trim()) return;
    setSaving(true);
    setFailure(null);
    try {
      const triggers = triggersText
        .split(/[,，]/)
        .map((s) => s.trim())
        .filter(Boolean);
      const saved = await upsertSkill({
        id: selectedId ?? undefined,
        filename: filename.trim() || undefined,
        name: name.trim(),
        description: description.trim(),
        triggers,
        content,
        enabled,
        isPrerequisite,
        prerequisiteScope: isPrerequisite ? prerequisiteScope : undefined,
      });
      loadSkillIntoEditor(saved);
    } catch (err) {
      setFailure(describeFailure('saveSkill', err));
    } finally {
      setSaving(false);
    }
  };

  const handleImportFile = async (file: File) => {
    await attempt('import', 'importSkill', async () => {
      const content = await file.text();
      loadSkillIntoEditor(await importSkill({ filename: file.name, content, enabled: true }));
    });
  };

  const inputClass =
    'w-full h-7 px-2 rounded-md bg-ao-surface border border-ao-hairline focus:border-ao-strong outline-none text-ao-body text-ao-primary transition-colors';

  return (
    <div className="h-full flex flex-col md:flex-row gap-3 min-h-[430px]">
      <div className="w-full md:w-[228px] shrink-0 flex flex-col border border-ao-hairline rounded-xl bg-ao-canvas overflow-hidden">
        <div className="p-2 border-b border-ao-hairline space-y-1" data-focus-place {...oneClickPerBurst}>
          <div className="flex items-center gap-1">
            <button
              type="button"
              onClick={() => loadSkillIntoEditor(null)}
              className="flex-1 h-6 px-2 rounded-md text-ao-body font-medium text-ao-primary flex items-center justify-center gap-1 cursor-pointer ao-btn"
            >
              <Plus className="w-2.5 h-2.5 text-ao-accent" />
              <span>新建技能</span>
            </button>

            <input
              ref={fileInputRef}
              type="file"
              accept=".md,.markdown,.txt"
              className="hidden"
              onChange={(e) => {
                const f = e.target.files?.[0];
                if (f) void handleImportFile(f);
                e.target.value = '';
              }}
            />
            <GuardedActionButton
              guardName="import-skill"
              showing={`import-skill:${skills.length}`}
              label="导入"
              icon={<FileUp className="w-2.5 h-2.5" aria-hidden="true" />}
              title="导入本地 .md 技能文件（同名会覆盖）"
              className="h-6 px-2 rounded-md text-ao-body text-ao-secondary flex items-center gap-1 cursor-pointer ao-btn"
              onAgree={() => {
                setImportNotTaken('');
                fileInputRef.current?.click();
              }}
              onNotMeant={(why) => setImportNotTaken(whyNot(why, '没有导入', '技能列表', '导入', 'import'))}
            />
          </div>
          {importNotTaken && <p role="alert" className="text-ao-caption text-red-600 dark:text-red-400">{importNotTaken}</p>}
          {refusal('import', '没有导入任何技能，你的文件没有动过。')}

          <div className="relative">
            <Search className="w-2.5 h-2.5 text-ao-muted absolute left-2 top-1/2 -translate-y-1/2 pointer-events-none" />
            <input
              type="text"
              value={skillQuery}
              onChange={(e) => setSkillQuery(e.target.value)}
              placeholder="筛选技能名称或关键词..."
              className="w-full h-6 pl-6 pr-2 rounded-md bg-ao-surface border border-ao-hairline focus:border-ao-strong outline-none text-ao-body text-ao-primary placeholder:text-ao-muted"
            />
          </div>
        </div>

        <div className="flex-1 overflow-y-auto p-1 space-y-1">
          {filteredSkills.length === 0 ? (
            <div className="text-ao-body text-ao-muted text-center py-5">
              {skills.length === 0 ? '暂无本地技能' : '无匹配技能'}
            </div>
          ) : (
            filteredSkills.map((sk) => {
              const active = sk.id === selectedId;
              return (
                <React.Fragment key={sk.id}>
                <div
                  onClick={() => loadSkillIntoEditor(sk)}
                  className={`px-2 py-2 rounded-lg border cursor-pointer flex items-center justify-between gap-2 transition-colors ${
                    active
                      ? 'bg-ao-surface border-ao-strong'
                      : 'border-transparent hover:bg-ao-hover'
                  }`}
                >
                  <div className="min-w-0">
                    <div className="flex items-center gap-1 min-w-0">
                      <span className="text-ao-title text-ao-primary font-medium truncate">
                        {sk.name}
                      </span>
                      {sk.isPrerequisite && (
                        <span className="shrink-0 px-1 py-0.5 rounded text-ao-caption font-medium bg-amber-500/15 text-amber-600 dark:text-amber-300 leading-none">
                          {sk.prerequisiteScope === 'supervisor'
                            ? '前置·主控'
                            : sk.prerequisiteScope === 'worker'
                              ? '前置·执行'
                              : '前置'}
                        </span>
                      )}
                    </div>
                    <div className="text-ao-caption text-ao-muted font-mono-tabular truncate mt-0.5">
                      {sk.filename}
                    </div>
                  </div>
                  <button
                    type="button"
                    aria-label={`${sk.enabled ? '禁用' : '启用'}技能 ${sk.name}`}
                    onClick={(e) => {
                      e.stopPropagation();
                      void handleToggleEnabled(sk);
                    }}
                    title={sk.enabled ? '点击禁用' : '点击启用'}
                    className={`w-8 h-5 rounded-full p-0.5 transition-colors shrink-0 cursor-pointer ${
                      sk.enabled ? 'bg-emerald-500' : 'bg-zinc-400/70 dark:bg-zinc-700'
                    }`}
                  >
                    <span
                      className={`block w-4 h-4 rounded-full bg-white shadow-sm transition-transform ${
                        sk.enabled ? 'translate-x-3' : 'translate-x-0'
                      }`}
                    />
                  </button>
                </div>
                {refusal(`toggle:${sk.id}`, `这个技能还是${sk.enabled ? '启用' : '禁用'}的。`)}
                </React.Fragment>
              );
            })
          )}
        </div>
      </div>

      <form
        onSubmit={handleSaveSkill}
        className="flex-1 flex flex-col border border-ao-hairline rounded-xl bg-ao-canvas p-4 gap-3 min-w-0"
      >
        <div className="grid grid-cols-1 sm:grid-cols-2 gap-2">
          <div>
            <label className="block text-ao-body text-ao-secondary mb-1">技能名称</label>
            <input
              type="text"
              required
              value={name}
              onChange={(e) => setName(e.target.value)}
              placeholder="例如：架构规范 / 单测验收"
              className={inputClass}
            />
          </div>
          <div>
            <label className="block text-ao-body text-ao-secondary mb-1">
              触发关键词（逗号分隔）
            </label>
            <input
              type="text"
              value={triggersText}
              onChange={(e) => setTriggersText(e.target.value)}
              placeholder="react, api, auth, test"
              className={`${inputClass} font-mono-tabular`}
            />
          </div>
        </div>

        <div>
          <label className="block text-ao-body text-ao-secondary mb-1">适用场景说明</label>
          <input
            type="text"
            value={description}
            onChange={(e) => setDescription(e.target.value)}
            placeholder="简述什么时候自动触发或使用该技能..."
            className={inputClass}
          />
        </div>

        <div className="flex flex-wrap items-center justify-between gap-2 px-3 py-2 rounded-lg border border-ao-hairline bg-ao-surface">
          <label className="flex items-center gap-2 cursor-pointer select-none">
            <input
              type="checkbox"
              checked={isPrerequisite}
              onChange={(e) => setIsPrerequisite(e.target.checked)}
              className="w-3 h-3 rounded accent-amber-500 cursor-pointer"
            />
            <span className="text-ao-body text-ao-primary font-medium">
              设为前置技能
              <span className="text-ao-muted font-normal ml-1">
                （每次执行工程任务自动注入）
              </span>
            </span>
          </label>

          {isPrerequisite && (
            <select
              aria-label="前置技能作用域"
              value={prerequisiteScope}
              onChange={(e) => setPrerequisiteScope(e.target.value as PrerequisiteScope)}
              className="h-6 px-2 rounded-md bg-ao-elevated border border-ao-hairline focus:border-ao-strong outline-none text-ao-body text-ao-primary cursor-pointer"
            >
              <option value="both">全链路（主控+执行）</option>
              <option value="supervisor">仅主控</option>
              <option value="worker">仅执行子任务</option>
            </select>
          )}
        </div>

        <div className="flex-1 flex flex-col min-h-[190px]">
          <div className="flex items-center justify-between mb-1">
            <label className="text-ao-body text-ao-secondary">SKILL.md 正文</label>
            <span className="text-ao-body text-ao-muted font-mono-tabular">
              {content.length} 字符
            </span>
          </div>
          <textarea
            required
            value={content}
            onChange={(e) => setContent(e.target.value)}
            className="flex-1 w-full p-3 rounded-md bg-ao-surface border border-ao-hairline focus:border-ao-strong outline-none text-ao-body leading-relaxed text-ao-primary font-mono-tabular resize-none"
          />
        </div>

        {failure && <FormFailure testId="skill-save-error" detail={failure} headline={failure.headline} hint={`${failure.hint} 刚才写的内容还在。`} />}
        {selectedId && refusal(`delete:${selectedId}`, '这个技能还在。')}
        <div className="space-y-1 pt-1" data-focus-place {...oneClickPerBurst}>
          {deleteNotTaken && <p role="alert" className="text-ao-caption text-red-600 dark:text-red-400">{deleteNotTaken}</p>}
          <div className="flex items-center justify-between">
          <div>
            {selectedId && (
              <GuardedActionButton
                guardName={`delete-skill ${selectedId}`}
                showing={`delete-skill:${selectedId}:${name}`}
                label="删除技能"
                icon={<Trash2 className="w-3 h-3" aria-hidden="true" />}
                className="h-6 px-2 rounded-md border border-red-500/30 bg-red-500/10 hover:bg-red-500/20 text-red-700 dark:text-red-300 text-ao-body flex items-center gap-1 cursor-pointer"
                isBusy={() => isBusy(`delete:${selectedId}`)}
                onAgree={() => {
                  setDeleteNotTaken('');
                  void attempt(`delete:${selectedId}`, 'deleteSkill', () => deleteSkill(selectedId)).then((done) => {
                    if (done && selectedNow.current === selectedId) loadSkillIntoEditor(null);
                  });
                }}
                onNotMeant={(why) => setDeleteNotTaken(whyNot(why, '没有删除', `技能「${name || selectedId}」`, '删除技能', 'delete'))}
              />
            )}
          </div>

          <button
            type="submit"
            disabled={saving}
            className="h-7 px-3 rounded-md text-ao-body font-medium flex items-center gap-1 cursor-pointer ao-btn-primary"
          >
            <Save className="w-3 h-3" />
            <span>{saving ? '保存中…' : '保存技能'}</span>
          </button>
          </div>
        </div>
      </form>
    </div>
  );
};

// ============================================================================
// Tab 3: 本机 CLI 工具（原生品牌图标卡片网格）
// ============================================================================

const CliStoreTab: React.FC = () => {
  const cliStore = useOfficeStore((s) => s.cliStore);
  const cliInstallLogs = useOfficeStore((s) => s.cliInstallLogs);
  const scanningAgents = useOfficeStore((s) => s.scanningAgents);
  const scanAgents = useOfficeStore((s) => s.scanAgents);
  const installCli = useOfficeStore((s) => s.installCli);

  const [cliFilter, setCliFilter] = useState<'all' | 'installed' | 'uninstalled'>('all');

  const installedCount = cliStore.filter((c) => c.installed).length;
  const uninstalledCount = cliStore.length - installedCount;

  const displayedCliItems = useMemo(() => {
    const filtered = cliStore.filter((item) => {
      if (cliFilter === 'installed') return item.installed;
      if (cliFilter === 'uninstalled') return !item.installed;
      return true;
    });
    return [...filtered].sort((a, b) => {
      if (a.installed !== b.installed) return Number(b.installed) - Number(a.installed);
      return a.displayName.localeCompare(b.displayName);
    });
  }, [cliFilter, cliStore]);

  return (
    <div className="space-y-4">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex flex-wrap items-center gap-2">
          <div className="inline-flex p-0.5 rounded-lg bg-ao-canvas border border-ao-hairline">
            {(
              [
                { key: 'all', label: `全部 (${cliStore.length})` },
                { key: 'installed', label: `${UI_TERMS.memberReady} (${installedCount})` },
                { key: 'uninstalled', label: `未安装 (${uninstalledCount})` },
              ] as const
            ).map((tab) => {
              const active = cliFilter === tab.key;
              return (
                <button
                  key={tab.key}
                  type="button"
                  onClick={() => setCliFilter(tab.key)}
                  className={`h-6 px-2 rounded-md text-ao-body transition-colors cursor-pointer ${
                    active
                      ? 'bg-ao-surface text-ao-primary font-medium shadow-sm'
                      : 'text-ao-muted hover:text-ao-primary'
                  }`}
                >
                  {tab.label}
                </button>
              );
            })}
          </div>
        </div>
        <button
          type="button"
          onClick={() => void scanAgents()}
          disabled={scanningAgents}
          className="h-6 px-2 rounded-md text-ao-body text-ao-primary flex items-center gap-1 cursor-pointer disabled:opacity-50 ao-btn"
        >
          <RefreshCw className={`w-3 h-3 ${scanningAgents ? 'animate-spin text-emerald-500' : ''}`} />
          <span>重新检测本机</span>
        </button>
      </div>

      <div className="grid grid-cols-1 md:grid-cols-2 gap-2">
        {displayedCliItems.map((item) => {
          const logLine = cliInstallLogs[item.id];
          const progress = item.installProgress ?? 0;
          const cliTheme = getCliTheme(item.id || item.displayName, 'cli');

          return (
            <div
              key={item.id}
              className="p-3 rounded-xl bg-ao-canvas border border-ao-hairline flex flex-col justify-between gap-2"
            >
              <div className="flex items-start justify-between gap-2">
                <div className="flex items-start gap-2 min-w-0 flex-1">
                  <span
                    className="w-8 h-8 rounded-lg flex items-center justify-center shrink-0 mt-0.5"
                    style={getCliTileStyle(cliTheme)}
                  >
                    <CliBrandIcon
                      agentIdOrName={item.id || item.displayName}
                      kind="cli"
                      size={20}
                      onTile
                    />
                  </span>

                  <div className="min-w-0 flex-1">
                    <div className="flex items-center gap-1 flex-wrap">
                      <span className="text-ao-title font-semibold text-ao-primary">
                        {item.displayName}
                      </span>
                      {item.version && (
                        <span className="text-ao-body text-emerald-600 dark:text-emerald-400 font-mono-tabular">
                          v{item.version.replace(/^v/, '')}
                        </span>
                      )}
                    </div>
                    <p className="text-ao-body text-ao-secondary mt-0.5">
                      {item.description}
                    </p>
                  </div>
                </div>

                <div className="shrink-0">
                  {item.installed ? (
                    <span className="h-5 px-2 rounded-full bg-emerald-500/12 border border-emerald-500/25 text-emerald-700 dark:text-emerald-300 text-ao-body font-medium inline-flex items-center gap-1">
                      <CheckCircle2 className="w-2.5 h-2.5" />
                      <span>{UI_TERMS.memberReady}</span>
                    </span>
                  ) : (
                    <CliInstallButton item={item} onInstall={(id) => void installCli(id)} />
                  )}
                </div>
              </div>

              <CliCommandLine
                text={(item.installed && item.executablePath ? item.executablePath : item.installCommand) ?? ''}
                kind={item.installed && item.executablePath ? 'path' : 'command'}
                toolName={item.displayName}
              />

              {(item.installing || logLine) && !item.installed && (
                <div className="space-y-1">
                  <div className="w-full h-1 bg-ao-active rounded-full overflow-hidden">
                    <div
                      className="h-full bg-amber-500 transition-all duration-ao-base"
                      style={{ width: `${Math.min(100, Math.max(4, progress))}%` }}
                    />
                  </div>
                  {logLine && (
                    <div className="text-ao-caption text-ao-muted font-mono-tabular truncate">
                      {logLine}
                    </div>
                  )}
                </div>
              )}
            </div>
          );
        })}
      </div>
    </div>
  );
};

// ============================================================================
// 主设置弹窗外壳（清晰分组导航 + 一眼看懂的页头 + 三态外观）
// ============================================================================

const InsightsTab = React.lazy(() => import('./InsightsTab'));
const BenchmarkTab = React.lazy(() => import('./BenchmarkTab').then(module => ({default:module.BenchmarkTab})));

interface NavGroup {
  groupLabel: string;
  items: { key: SettingsTab; label: string; icon: React.ReactNode }[];
  /** Shown only when the kernel has world routes (world store status is not 'unavailable'). */
  requiresWorld?: boolean;
}

const NAV_GROUPS: NavGroup[] = [
  {
    groupLabel: '常用配置',
    items: [
      { key: 'cli', label: UI_TERMS.settingsCli, icon: <Download className="w-3 h-3" /> },
      { key: 'providers', label: UI_TERMS.settingsProviders, icon: <Cpu className="w-3 h-3" /> },
      { key: 'routing', label: '模型调度', icon: <Route className="w-3 h-3" /> },
      { key: 'localFolders', label: '本地文件夹', icon: <Folder className="w-3 h-3" /> },
    ],
  },
  {
    groupLabel: '团队',
    items: [
      { key: 'org', label: '组织架构', icon: <Users className="w-3 h-3" /> },
    ],
  },
  {
    groupLabel: '扩展能力',
    items: [
      { key: 'skills', label: UI_TERMS.settingsSkills, icon: <Layers className="w-3 h-3" /> },
      { key: 'relays', label: '本地中转', icon: <Network className="w-3 h-3" /> },
    ],
  },
  {
    groupLabel: '运行洞察',
    items: [
      { key: 'insights', label: '项目实绩', icon: <BarChart3 className="w-3 h-3" /> },
      { key: 'bench', label: '评测工作台', icon: <FlaskConical className="w-3 h-3" /> },
      { key: 'dispatch', label: '派单与用量', icon: <MessageSquareText className="w-3 h-3" /> },
      { key: 'update', label: '关于与更新', icon: <RefreshCw className="w-3 h-3" /> },
    ],
  },
  {
    groupLabel: '小世界',
    requiresWorld: true,
    items: [
      { key: 'worldOffice', label: '办公室', icon: <Building2 className="w-3 h-3" /> },
    ],
  },
];

const TAB_HEADER_META: Record<SettingsTab, { title: string; subtitle: string }> = {
  cli: {
    title: UI_TERMS.settingsCli,
    subtitle: '本机检测到的 AI 编程工具（CLI），装好后就能加入团队',
  },
  providers: {
    title: '在线模型服务商',
    subtitle: '接入第三方模型接口（API），添加为可调度、可 @ 的成员',
  },
  routing: {
    title: '模型调度',
    subtitle: '主控用最强的模型拆解任务，子任务优先用免费或便宜的模型',
  },
  localFolders: {
    title: '本地文件夹',
    subtitle: '已登记的普通文件夹项目：查看同步状态、重新读取或移除内部副本（不碰你的原文件夹）',
  },
  skills: {
    title: '技能与扩展插件',
    subtitle: '按项目启用 Skill / MCP 插件、检查权限与回执；规范库中的文件开关不等于授权',
  },
  relays: {
    title: '本地中转网关',
    subtitle: '扫描并导入 Magpie / CC Switch 等本机代理通道，统一调配可用模型',
  },
  insights: {
    title: '项目实绩',
    subtitle: '当前工作区 · 自动汇总各会话的执行记录，不调用模型，不改变派工',
  },
  bench: {
    title: '评测工作台',
    subtitle: '离线核对三组试验 · 不上传记录，不启动模型，不改派成员',
  },
  dispatch: {
    title: '派单与用量',
    subtitle: '主控派过的任务、省下的用量和代码索引的效果',
  },
  update: {
    title: '关于与更新',
    subtitle: '当前版本、更新方式，以及留下的内部副本和成员工作目录',
  },
  org: {
    title: '组织架构',
    subtitle: '给成员安排职位，写清各自负责什么、能做什么',
  },
  worldOffice: {
    title: '办公室',
    subtitle: '给小世界起个名字，显示在顶栏和新对话的欢迎语里',
  },
};

const THEME_BUTTONS: { mode: ThemeMode; label: string; icon: React.ReactNode }[] = [
  { mode: 'system', label: '系统', icon: <Monitor className="w-2.5 h-2.5" /> },
  { mode: 'light', label: '浅色', icon: <Sun className="w-2.5 h-2.5" /> },
  { mode: 'dark', label: '深色', icon: <Moon className="w-2.5 h-2.5" /> },
];

/**
 * 极简桌面级系统设置中心模态框
 */
export const SettingsModal: React.FC = () => {
  const open = useOfficeStore((s) => s.settingsModalOpen);
  const activeTab = useOfficeStore((s) => s.settingsTab);
  const themeMode = useOfficeStore((s) => s.themeMode);
  const cliStore = useOfficeStore((s) => s.cliStore);
  const providers = useOfficeStore((s) => s.providers);
  const skills = useEnabledSkills();
  const localFolderCount = useLocalFolders((s) => Object.keys(s.projects).length);
  const closeSettings = useOfficeStore((s) => s.closeSettings);
  const setSettingsTab = useOfficeStore((s) => s.setSettingsTab);
  const setThemeMode = useOfficeStore((s) => s.setThemeMode);
  const worldAvailable = useWorldAvailable();
  const navGroups = NAV_GROUPS.filter((group) => worldAvailable || !group.requiresWorld);
  const worktreeLeftovers = useWorktreeLeftovers((s) => s.data);
  const refreshWorktreeLeftovers = useWorktreeLeftovers((s) => s.refresh);
  const setWorktreeLeftovers = useWorktreeLeftovers((s) => s.setData);

  useEffect(() => {
    if (!open) return;
    void refreshWorktreeLeftovers();
  }, [open, refreshWorktreeLeftovers]);

  const updateReminder = useMemo(() => worktreeLeftoversReminder(worktreeLeftovers), [worktreeLeftovers]);

  const tabCounts: Partial<Record<SettingsTab, string>> = useMemo(() => {
    const installedCli = cliStore.filter((c) => c.installed).length;
    const enabledSkills = skills.filter((s) => s.enabled).length;
    return {
      cli: cliStore.length > 0 ? `${installedCli}/${cliStore.length}` : undefined,
      providers: providers.length > 0 ? String(providers.length) : undefined,
      localFolders: localFolderCount > 0 ? String(localFolderCount) : undefined,
      skills: enabledSkills > 0 ? String(enabledSkills) : undefined,
    };
  }, [cliStore, localFolderCount, providers.length, skills]);

  const headerMeta = TAB_HEADER_META[activeTab];
  const tabKeys = navGroups.flatMap((group) => group.items.map((item) => item.key));
  // The categories are a vertical tab list (tabList.ts): only the chosen one is in the Tab order, the
  // arrow keys (and Home/End) move between them and switch at once, as the mouse does.
  const tabs = tabList({ keys: tabKeys, active: activeTab, onSelect: setSettingsTab, idPrefix: 'settings', label: '设置分类', orientation: 'vertical' });

  return (
    <Dialog
      open={open}
      onClose={closeSettings}
      title="设置中心"
      describedBy="settings-header-title"
      testId="settings-modal"
      // 窗口窄（或放大到 200%）时上下排，分类和标题已经占去大半：整个窗口一起滚，滚轮和方向键才到得了内容。
      className="w-full max-w-[920px] h-[82vh] max-h-[700px] bg-ao-surface rounded-2xl shadow-ao-modal flex flex-col sm:flex-row overflow-x-hidden overflow-y-auto scroll-pt-12 sm:scroll-pt-0 sm:overflow-hidden"
    >
            {/* 左侧分组导航栏 */}
            <nav aria-label="设置分类" className="w-full sm:w-[206px] shrink-0 border-b sm:border-b-0 sm:border-r border-ao-hairline p-3 flex sm:flex-col justify-between gap-3 bg-ao-rail">
              <div className="space-y-3 overflow-x-auto sm:overflow-y-auto flex sm:block gap-3 px-1.5 py-1.5">
                <div className="hidden sm:flex items-center justify-between px-2 pt-0.5">
                  <span className="text-ao-title font-semibold tracking-tight text-ao-primary">
                    设置中心
                  </span>
                  <span className="text-ao-caption text-ao-muted whitespace-nowrap">{keyLabel('Mod+,')}</span>
                </div>

                <div {...tabs.list} className="flex sm:block gap-3 sm:space-y-3">
                {navGroups.map((group) => (
                  <div key={group.groupLabel} className="space-y-0.5 shrink-0">
                    <div className="hidden sm:block px-2 pb-1 text-ao-caption font-medium text-ao-muted tracking-wide">
                      {group.groupLabel}
                    </div>
                    <div className="flex sm:flex-col gap-0.5">
                      {group.items.map((item) => {
                        const active = activeTab === item.key;
                        const countBadge = tabCounts[item.key];
                        return (
                          <button
                            key={item.key}
                            {...tabs.tab(item.key)}
                            type="button"
                            data-autofocus={active ? '' : undefined}
                            data-testid={`settings-tab-${item.key}`}
                            onClick={() => setSettingsTab(item.key)}
                            className={`px-2 py-1 rounded-md text-ao-title flex items-center justify-between gap-2 transition-colors text-left cursor-pointer whitespace-nowrap ${
                              active
                                ? 'bg-ao-surface text-ao-primary font-medium border border-ao-hairline'
                                : 'text-ao-secondary hover:text-ao-primary hover:bg-ao-hover border border-transparent'
                            }`}
                          >
                            <span className="flex items-center gap-2 min-w-0">
                              <span aria-hidden="true" className={active ? 'text-ao-accent' : 'text-ao-muted'}>
                                {item.icon}
                              </span>
                              <span className="truncate">{item.label}</span>
                            </span>
                            {countBadge && (
                              <span className="text-ao-caption font-mono-tabular text-ao-muted shrink-0">
                                {countBadge}
                              </span>
                            )}
                            {item.key === 'update' && updateReminder && (
                              <span
                                data-testid="settings-tab-update-reminder"
                                data-icon={updateReminder.icon === 'loader' ? 'Loader2' : 'AlertTriangle'}
                                className="inline-flex items-center gap-1 text-ao-caption text-ao-primary shrink-0"
                              >
                                {updateReminder.icon === 'loader' ? (
                                  <Loader2 className="w-3 h-3 shrink-0 animate-spin" aria-hidden="true" />
                                ) : (
                                  <AlertTriangle className="w-3 h-3 shrink-0" aria-hidden="true" />
                                )}
                                <span>{updateReminder.label}</span>
                              </span>
                            )}
                          </button>
                        );
                      })}
                    </div>
                  </div>
                ))}
                </div>
              </div>

              {/* 界面亮度模式（跟随系统 / 浅色 / 深色） */}
              <div className="hidden sm:block pt-2 border-t border-ao-hairline">
                <div id="settings-theme-label" className="px-1 mb-1 text-ao-body font-medium text-ao-muted">
                  外观主题
                </div>
                <div role="group" aria-labelledby="settings-theme-label" className="grid grid-cols-3 gap-1 p-0.5 rounded-lg bg-ao-canvas border border-ao-hairline">
                  {THEME_BUTTONS.map((tb) => {
                    const active = themeMode === tb.mode;
                    return (
                      <button
                        key={tb.mode}
                        type="button"
                        aria-pressed={active}
                        onClick={() => setThemeMode(tb.mode)}
                        className={`h-6 rounded-md flex items-center justify-center gap-1 text-ao-body font-medium transition-colors cursor-pointer ${
                          active
                            ? 'bg-ao-surface text-ao-primary shadow-sm'
                            : 'text-ao-muted hover:text-ao-primary'
                        }`}
                      >
                        {tb.icon}
                        <span>{tb.label}</span>
                      </button>
                    );
                  })}
                </div>
              </div>
            </nav>

            {/* 右侧主配置视图 */}
            <div
              {...tabs.panel()}
              className="flex-1 min-w-0 flex flex-col bg-ao-surface"
            >
              <div className="sticky top-0 z-10 bg-ao-surface sm:static shrink-0 px-5 py-2 sm:py-4 border-b border-ao-hairline flex items-start justify-between gap-4">
                <div className="min-w-0">
                  <h2 id="settings-header-title" className="text-ao-heading font-semibold tracking-tight text-ao-primary">
                    {headerMeta.title}
                  </h2>
                  <p className="hidden sm:block text-ao-body text-ao-muted mt-0.5">{headerMeta.subtitle}</p>
                </div>
                <button
                  type="button"
                  aria-label="关闭设置中心"
                  onClick={closeSettings}
                  className="w-6 h-6 rounded-md text-ao-muted hover:text-ao-primary flex items-center justify-center transition-colors shrink-0 cursor-pointer ao-btn-quiet"
                >
                  <X className="w-3.5 h-3.5" />
                </button>
              </div>

              <div className="flex-1 min-h-0 overflow-y-auto px-5 py-4">
                {(activeTab === 'insights' || activeTab === 'bench') && (
                  <p className="sm:hidden text-ao-body text-ao-muted mb-3">{headerMeta.subtitle}</p>
                )}
                {activeTab === 'providers' && <ProvidersTab />}
                {activeTab === 'relays' && <LocalRelaysTab />}
                {activeTab === 'routing' && <RoutingPolicyTab />}
                {activeTab === 'localFolders' && <LocalFoldersTab />}
                {activeTab === 'insights' && (
                  <React.Suspense fallback={<p role="status">正在打开项目实绩…</p>}>
                    <InsightsTab />
                  </React.Suspense>
                )}
                {activeTab === 'bench' && (
                  <React.Suspense fallback={<p role="status">载入本地评测协议…</p>}>
                    <BenchmarkTab />
                  </React.Suspense>
                )}
                {activeTab === 'dispatch' && <DispatchLogsTab />}
                {activeTab === 'skills' && <SkillsTab />}
                {activeTab === 'org' && <OrgSettingsTab />}
                {activeTab === 'worldOffice' && <WorldSettingsTab />}
                {activeTab === 'cli' && <CliStoreTab />}
                {activeTab === 'update' && (
                  <>
                    <UpdateTab />
                    <LeftoverCopies />
                    <WorktreeLeftoversPanel
                      initialData={worktreeLeftovers ?? undefined}
                      onData={setWorktreeLeftovers}
                    />
                  </>
                )}
              </div>
            </div>
    </Dialog>
  );
};
