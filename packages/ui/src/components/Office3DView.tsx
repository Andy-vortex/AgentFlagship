import React, { Component, useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { Box, Clock, Crown, Lamp, Sparkles, Users } from 'lucide-react';
import {
  DEFAULT_OFFICE3D_DIY_CONFIG,
  type AgentInfo,
  type Office3DDiyConfig,
  type Office3DLightingMode,
  type PlanStatus,
  type ThreadNode,
} from '@agent-office/shared';
import { deskSignals, type DeskAction } from '../utils/deskSignals';
import { apiClient } from '../api/client';
import { useOfficeStore } from '../store/useOfficeStore';
import { SIGNAL_COLORS, getThreadStatusMeta } from '../utils/format';
import { getCliTheme } from '../utils/cliTheme';
import { groupThreadsIntoRuns } from '../utils/threadBatches';
import { Office3DDiyDrawer } from './Office3DDiyDrawer';
import {
  MAGPIE_SCENES,
  loadMagpieScene3D,
  type MagpieAnchor,
  type MagpieQuality,
  type MagpieScene3DInstance,
  type MagpieSceneAgent,
  type MagpieSceneId,
} from '../vendor/magpieScene3dBridge';

// ============================================================================
// WebGL ErrorBoundary：防止受限环境异常导致页面白屏
// ============================================================================

interface ErrorBoundaryState {
  hasError: boolean;
  errorMessage: string;
}

class Office3DErrorBoundary extends Component<
  { children: React.ReactNode; onFallbackTo2D: () => void },
  ErrorBoundaryState
> {
  state: ErrorBoundaryState = { hasError: false, errorMessage: '' };

  static getDerivedStateFromError(err: Error): ErrorBoundaryState {
    return {
      hasError: true,
      errorMessage: err.message || 'WebGL 3D 办公室渲染环境不可用',
    };
  }

  render() {
    if (this.state.hasError) {
      return (
        <div className="w-full h-full bg-ao-canvas flex flex-col items-center justify-center p-6 text-center">
          <div className="max-w-sm border border-ao-hairline bg-ao-surface rounded-lg p-5 shadow-ao-card">
            <div className="text-ao-body font-medium text-ao-primary mb-1.5">
              3D 办公室渲染受限
            </div>
            <p className="text-ao-caption text-ao-muted leading-relaxed mb-4">
              {this.state.errorMessage}
            </p>
            <button
              type="button"
              onClick={this.props.onFallbackTo2D}
              className="h-7 px-3 rounded-md bg-ao-btn text-ao-btn-text text-ao-body font-medium hover:bg-ao-btn-hover transition-colors cursor-pointer"
            >
              切换回 2D 拓扑流
            </button>
          </div>
        </div>
      );
    }
    return this.props.children;
  }
}

// ============================================================================
// 状态映射与品牌配色
// ============================================================================

function resolveAgentColor(agentId: string, name: string): string {
  return getCliTheme(`${agentId} ${name}`).brandColor;
}

function mapThreadToMagpieStatus(status: ThreadNode['status']): MagpieSceneAgent['status'] {
  switch (status) {
    case 'DISPATCHING':
    case 'RUNNING':
    case 'REVIEWING':
      return 'executing';
    case 'REWORKING':
    case 'FAILED':
      return 'error';
    case 'DONE':
      return 'done';
    case 'PENDING':
      return 'waiting';
    default:
      return 'idle';
  }
}

function mapSupervisorToMagpieStatus(planStatus: PlanStatus): MagpieSceneAgent['status'] {
  switch (planStatus) {
    case 'PLANNING':
      return 'thinking';
    case 'AWAITING_PLAN_APPROVAL':
      return 'waiting';
    case 'EXECUTING':
      return 'executing';
    case 'COMPLETED':
      return 'done';
    default:
      return 'idle';
  }
}

// Navigation only: never acknowledge, grant permission, merge or retry here.
async function openDeskAction(action: DeskAction) {
  let state = useOfficeStore.getState();
  if (state.activeSession?.id !== action.sessionId || state.wsStatus !== 'connected') return;
  if (action.type === 'receipt') {
    // External Git commits do not emit a kernel event or change the stored run revision.
    // Read the live projection before leaving the desk, never the old green receipt.
    if (state.recoveryPending) return;
    const { activeSession, viewMode } = state;
    await state.refreshRecoveries();
    state = useOfficeStore.getState();
    if (state.activeSession?.id !== action.sessionId || state.activeSession.workspacePath !== activeSession.workspacePath ||
        state.wsStatus !== 'connected' || !state.stageFloatOpen || state.viewMode !== viewMode ||
        state.recoveryLoading || state.recoveryPending || state.recoveryError) return;
  }
  const live = deskSignals(action.sessionId, state.messages, state.threads, state.deliveries, true);
  const target = live.actions.find(a => a.key === action.key);
  if (!target) return;
  state.closeStageFloat();
  if (target.type === 'thread') {
    state.selectThread(target.threadId, true, true, 'terminal');
  } else if (target.type === 'approval') {
    useOfficeStore.setState({ planFocus:target.messageId, historyDrawerOpen:false });
  } else {
    useOfficeStore.setState({ deliveryFocus:target.runId, selectedRunId:target.runId, historyDrawerOpen:false });
    requestAnimationFrame(() => {
      const current = useOfficeStore.getState();
      if (current.activeSession?.id !== target.sessionId || current.deliveryFocus !== target.runId) return;
      const card = Array.from(document.querySelectorAll<HTMLElement>('[data-delivery-run]'))
        .find(el => el.dataset.deliveryRun === target.runId && el.getClientRects().length > 0);
      card?.scrollIntoView({block:'center'});
      card?.focus({preventScroll:true});
    });
  }
}

interface WorkerTagMeta {
  action?: DeskAction;
  signal?: string;
  key: string;
  label: string;
  subLabel?: string;
  dotColor: string;
  isSupervisor: boolean;
  threadId?: string;
  agentName: string;
  progress?: number;
}

interface MappedSceneData {
  sceneAgents: MagpieSceneAgent[];
  metaByKey: Map<string, WorkerTagMeta>;
}

/**
 * 将 AgentOffice 的已安装智能体与当前会话线程映射为 Magpie 3D 办公室小人列表
 */
function buildMagpieSceneData(
  agents: AgentInfo[],
  threads: ThreadNode[],
  supervisorAgentId: string | undefined,
  planStatus: PlanStatus,
  workspacePath: string,
  signals: ReturnType<typeof deskSignals>,
  connected: boolean,
  routeOnly = false,
): MappedSceneData {
  const sceneAgents: MagpieSceneAgent[] = [];
  const metaByKey = new Map<string, WorkerTagMeta>();

  const approval = signals.actions.find(a=>a.type === 'approval');
  const agentsWithThreads = new Set(threads.map((t) => t.agentId));
  const agentLookup = new Map(agents.map((a) => [a.id, a]));

  // 1. 每个已派发子任务线程映射为一位独立工作小人
  for (const thread of threads) {
    const key = `thread:${thread.id}`;
    const agent = agentLookup.get(thread.agentId);
    const meta = getThreadStatusMeta(thread.status);
    const color = resolveAgentColor(thread.agentId, thread.agentName);
    const signal = signals.byThread.get(thread.id);
    const progress = thread.status === 'DONE' ? 100 : Math.round(thread.progress);

    sceneAgents.push({
      key,
      agent: thread.agentId,
      brand: {
        name: thread.agentName,
        color,
      },
      status: !connected ? 'idle' : signal?.action?.type === 'receipt' ? 'waiting' : mapThreadToMagpieStatus(thread.status),
      title: thread.title,
      project: workspacePath,
      step: thread.latestLine,
    });

    metaByKey.set(key, {
      key,
      label: thread.agentName,
      subLabel: thread.title,
      signal: signal?.label,
      action: signal?.action,
      dotColor: !connected ? SIGNAL_COLORS.idle : signal?.action?.type === 'receipt' ? '#d97706' : meta.color,
      isSupervisor: false,
      threadId: thread.id,
      agentName: agent?.name ?? thread.agentName,
      progress: connected && !signal?.action ? progress : undefined,
    });
  }

  // 2. 在岗成员（若开启「仅本次路由成员」，则只保留主控与有任务的成员）
  const installed = agents.filter((a) => a.installed);
  for (const agent of installed) {
    const isSup = supervisorAgentId ? agent.id === supervisorAgentId : agent.isSupervisor;
    if (routeOnly && !isSup && !agentsWithThreads.has(agent.id)) continue;
    // 主控始终显示在办公室指挥或休息；非主控若已在执行线程则避免重复占位
    if (!isSup && agentsWithThreads.has(agent.id)) continue;

    const key = `agent:${agent.id}`;
    const magpieStatus = !connected || !isSup ? 'idle' : approval ? 'waiting' : mapSupervisorToMagpieStatus(planStatus);
    const dotColor =
      magpieStatus === 'executing'
        ? SIGNAL_COLORS.running
        : magpieStatus === 'thinking' || magpieStatus === 'waiting'
          ? SIGNAL_COLORS.thinking
          : magpieStatus === 'done'
            ? SIGNAL_COLORS.running
            : SIGNAL_COLORS.idle;

    sceneAgents.push({
      key,
      agent: agent.id,
      brand: {
        name: agent.displayName,
        color: resolveAgentColor(agent.id, agent.name),
      },
      status: magpieStatus,
      isSupervisor: isSup,
      title: isSup ? '皇冠主控' : agent.roleTag || '待命工位',
      project: workspacePath,
      idle: magpieStatus === 'idle',
    });

    metaByKey.set(key, {
      key,
      label: agent.displayName,
      signal: !connected ? '离线快照' : isSup ? approval?.label : undefined,
      action: isSup ? approval : undefined,
      dotColor,
      isSupervisor: isSup,
      agentName: agent.name,
    });
  }

  return { sceneAgents, metaByKey };
}

// ============================================================================
// 主组件：Magpie 真 3D 办公室视图
// ============================================================================

const Office3DInner: React.FC = () => {
  const activeSession = useOfficeStore((s) => s.activeSession);
  const agents = useOfficeStore((s) => s.agents);
  const threads = useOfficeStore((s) => s.threads);
  const messages = useOfficeStore(s=>s.messages);
  const deliveries = useOfficeStore(s=>s.deliveries);
  const connected = useOfficeStore(s=>s.wsStatus === 'connected');
  const impact = useOfficeStore(s=>s.impactFocus);
  const selectedThreadId = useOfficeStore((s) => s.selectedThreadId);
  const selectedRunId = useOfficeStore((s) => s.selectedRunId);
  const workspacePath = useOfficeStore((s) => s.workspacePath);
  const stageHeightMode = useOfficeStore((s) => s.stageHeightMode);
  const stageCustomHeightPx = useOfficeStore((s) => s.stageCustomHeightPx);
  const inspectorOpen = useOfficeStore((s) => s.inspectorOpen);
  const stageDisplayMode = useOfficeStore((s) => s.stageDisplayMode);
  const stageDockedWidthPercent = useOfficeStore((s) => s.stageDockedWidthPercent);
  const stageFloatMaximized = useOfficeStore((s) => s.stageFloatMaximized);
  const resolvedTheme = useOfficeStore((s) => s.resolvedTheme);
  const officeSceneTheme = useOfficeStore((s) => s.officeSceneTheme);
  const officeSceneQuality = useOfficeStore((s) => s.officeSceneQuality);

  const selectThread = useOfficeStore((s) => s.selectThread);
  const requestInsertMention = useOfficeStore((s) => s.requestInsertMention);
  const setViewMode = useOfficeStore((s) => s.setViewMode);
  const setOfficeSceneTheme = useOfficeStore((s) => s.setOfficeSceneTheme);
  const setOfficeSceneQuality = useOfficeStore((s) => s.setOfficeSceneQuality);

  const containerRef = useRef<HTMLDivElement | null>(null);
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const sceneRef = useRef<MagpieScene3DInstance | null>(null);
  const labelRefs = useRef<Map<string, HTMLButtonElement>>(new Map());

  const DIY_STORAGE_KEY = 'ao.office3d.diy.v1';

  const readInitialDiyConfig = (): Office3DDiyConfig => {
    try {
      const raw = window.localStorage.getItem(DIY_STORAGE_KEY);
      if (raw) {
        const parsed = JSON.parse(raw) as Partial<Office3DDiyConfig>;
        return {
          lightingMode:
            parsed.lightingMode === 'on' || parsed.lightingMode === 'off'
              ? parsed.lightingMode
              : 'auto',
          items: Array.isArray(parsed.items) ? parsed.items : [],
          ...(typeof parsed.avatarGlbUrl === 'string' && parsed.avatarGlbUrl.trim()
            ? { avatarGlbUrl: parsed.avatarGlbUrl.trim() }
            : {}),
        };
      }
    } catch {
      // ignore
    }
    return { ...DEFAULT_OFFICE3D_DIY_CONFIG, items: [] };
  };

  const [initError, setInitError] = useState<string | null>(null);
  const [sceneReady, setSceneReady] = useState(false);
  const [routeOnly, setRouteOnly] = useState(false);
  const [diyOpen, setDiyOpen] = useState(false);
  const [diyConfig, setDiyConfig] = useState<Office3DDiyConfig>(readInitialDiyConfig);
  const [selectedDiyId, setSelectedDiyId] = useState<string | null>(null);
  const [pickMode, setPickMode] = useState(false);
  const [previewHour, setPreviewHour] = useState<number | null>(null);
  const [liveClock, setLiveClock] = useState(() => {
    const d = new Date();
    return {
      timeText: d.toTimeString().slice(0, 8),
      lampsOn: d.getHours() >= 18 || d.getHours() < 7,
    };
  });
  const diyConfigRef = useRef(diyConfig);
  diyConfigRef.current = diyConfig;
  const saveTimerRef = useRef<number | null>(null);

  const handleUpdateDiyConfig = useCallback((next: Office3DDiyConfig) => {
    setDiyConfig(next);
    try {
      window.localStorage.setItem(DIY_STORAGE_KEY, JSON.stringify(next));
    } catch {
      // ignore storage quota errors
    }
    if (saveTimerRef.current != null) {
      window.clearTimeout(saveTimerRef.current);
    }
    saveTimerRef.current = window.setTimeout(() => {
      void apiClient.saveOffice3DDiyConfig(next).catch(() => {
        // 离线或内核重启时保留本地副本即可
      });
    }, 350);
  }, []);

  useEffect(() => {
    let active = true;
    void apiClient
      .getOffice3DDiyConfig()
      .then((res) => {
        if (!active || !res?.config) return;
        setDiyConfig(res.config);
        setSelectedDiyId((prev) => prev ?? res.config.items[0]?.id ?? null);
        try {
          window.localStorage.setItem(DIY_STORAGE_KEY, JSON.stringify(res.config));
        } catch {
          // ignore
        }
      })
      .catch(() => {
        // ignore startup race
      });
    return () => {
      active = false;
      if (saveTimerRef.current != null) {
        window.clearTimeout(saveTimerRef.current);
      }
    };
  }, []);

  const sessionId = activeSession?.id;
  const signals = useMemo(() => deskSignals(sessionId, messages, threads, deliveries, connected),
    [sessionId, messages, threads, deliveries, connected]);
  const scopedThreads = useMemo(() => {
    const current = threads.filter(t => t.sessionId === sessionId);
    if (selectedRunId === 'all' || current.length === 0) return current;
    const batches = groupThreadsIntoRuns(current);
    if (selectedRunId === 'latest') return batches[0]?.threads ?? [];
    return batches.find((b) => b.runId === selectedRunId)?.threads ?? batches[0]?.threads ?? [];
  }, [selectedRunId, threads, sessionId]);

  const mappedData = useMemo(
    () =>
      buildMagpieSceneData(
        agents,
        scopedThreads,
        activeSession?.supervisorAgentId,
        activeSession?.planStatus ?? 'IDLE',
        activeSession?.workspacePath || workspacePath,
        signals, connected, routeOnly,
      ),
    [
      agents,
      scopedThreads,
      activeSession?.supervisorAgentId,
      activeSession?.planStatus,
      activeSession?.workspacePath,
      workspacePath, signals, connected,
      routeOnly,
    ],
  );

  const metaByKeyRef = useRef(mappedData.metaByKey);
  metaByKeyRef.current = mappedData.metaByKey;

  const workerTags = useMemo(
    () => Array.from(mappedData.metaByKey.values()),
    [mappedData.metaByKey],
  );

  const visibleKeysRef = useRef<Set<string>>(new Set());
  const lastAnchorStateRef = useRef<Map<string, string>>(new Map());

  // 复用 Set 并做坐标脏检查，避免无效 DOM style 写入
  const handleFrame = useCallback((anchors: MagpieAnchor[]) => {
    const visibleKeys = visibleKeysRef.current;
    const lastState = lastAnchorStateRef.current;
    // 仅高亮时为重叠工位错开名牌，避免挡住同一验收项的其他入口。
    const placed: {x:number; y:number}[] = [];
    const highlight = anchors.some(a => {
      const tag = labelRefs.current.get(a.key);
      return tag?.dataset.impacted || tag?.dataset.deskAction;
    });
    visibleKeys.clear();
    for (const anchor of anchors) {
      visibleKeys.add(anchor.key);
      const el = labelRefs.current.get(anchor.key);
      if (!el) continue;
      if (!anchor.visible) {
        if (lastState.get(anchor.key) !== 'hidden') {
          el.style.display = 'none';
          lastState.set(anchor.key, 'hidden');
        }
      } else {
        const rx = Math.round(anchor.x * 2) / 2;
        let ry = Math.round(anchor.y * 2) / 2;
        if (highlight) {
          const start = ry;
          let offset = 0;
          while (placed.some(p=>Math.abs(p.x-rx)<260 && Math.abs(p.y-ry)<28)) {
            offset++;
            const shift = Math.ceil(offset/2)*30;
            ry = start + (offset%2 && start-shift > 65 ? -shift : shift);
          }
          placed.push({x:rx,y:ry});
        }
        const nextKey = `${rx},${ry}`;
        if (lastState.get(anchor.key) !== nextKey) {
          if (lastState.get(anchor.key) === 'hidden' || !lastState.has(anchor.key)) {
            el.style.display = 'flex';
          }
          el.style.transform = `translate3d(${rx}px, ${ry}px, 0) translate(-50%, -100%)`;
          lastState.set(anchor.key, nextKey);
        }
      }
    }
    labelRefs.current.forEach((el, key) => {
      if (!visibleKeys.has(key) && lastState.get(key) !== 'hidden') {
        el.style.display = 'none';
        lastState.set(key, 'hidden');
      }
    });
  }, []);

  // 点击小人或名牌的统一响应
  const handleActivateKey = useCallback(
    (key: string) => {
      const meta = metaByKeyRef.current.get(key);
      if (!meta || useOfficeStore.getState().wsStatus !== 'connected') return;
      if (meta.action) return void openDeskAction(meta.action);
      sceneRef.current?.setSelected(key);
      if (meta.threadId) {
        selectThread(meta.threadId, true, true);
      } else {
        requestInsertMention(meta.agentName);
      }
    },
    [selectThread, requestInsertMention],
  );

  // 初始化 Magpie Three.js 3D 办公室引擎
  useEffect(() => {
    const canvas = canvasRef.current;
    const container = containerRef.current;
    if (!canvas || !container) return;

    let cancelled = false;
    let instance: MagpieScene3DInstance | null = null;
    let resizeObserver: ResizeObserver | null = null;

    const mountScene = async () => {
      try {
        const Scene3D = await loadMagpieScene3D();
        if (cancelled) return;

        if (!Scene3D.isSupported()) {
          setInitError('当前浏览器不支持 WebGL 3D 渲染');
          return;
        }

        const state = useOfficeStore.getState();
        instance = new Scene3D(canvas, {
          scene: state.officeSceneTheme,
          quality: state.officeSceneQuality,
          zoom: 1.05,
          now: new Date(),
          lightingMode: diyConfigRef.current.lightingMode,
          diyItems: diyConfigRef.current.items,
          avatarGlbUrl: diyConfigRef.current.avatarGlbUrl,
          onFrame: handleFrame,
        });

        if (cancelled) {
          instance.dispose();
          return;
        }

        if (!instance.available) {
          setInitError(instance.error?.message || 'WebGL 3D 上下文初始化失败');
          instance.dispose();
          return;
        }

        sceneRef.current = instance;
        setInitError(null);
        setSceneReady(true);

        instance.resize();
        instance.setAgents(mappedData.sceneAgents);
        if (state.selectedThreadId) {
          instance.setSelected(`thread:${state.selectedThreadId}`);
        }

        resizeObserver = new ResizeObserver(() => {
          instance?.resize();
        });
        resizeObserver.observe(container);
      } catch (err) {
        if (!cancelled) {
          setInitError(err instanceof Error ? err.message : '加载 3D 办公室引擎失败');
        }
      }
    };

    void mountScene();

    return () => {
      cancelled = true;
      resizeObserver?.disconnect();
      if (instance) {
        instance.dispose();
      }
      if (sceneRef.current === instance) {
        sceneRef.current = null;
      }
      setSceneReady(false);
    };
  }, [handleFrame]);

  // 实时同步 Agent 与线程状态至 3D 场景
  useEffect(() => {
    if (!sceneReady || !sceneRef.current) return;
    sceneRef.current.setAgents(mappedData.sceneAgents);
  }, [sceneReady, mappedData.sceneAgents]);

  // 同步选中光环
  useEffect(() => {
    if (!sceneReady || !sceneRef.current) return;
    sceneRef.current.setSelected(selectedThreadId ? `thread:${selectedThreadId}` : null);
  }, [sceneReady, selectedThreadId]);

  // 同步 11 种主题切换
  useEffect(() => {
    if (!sceneReady || !sceneRef.current) return;
    if (sceneRef.current.id !== officeSceneTheme) {
      sceneRef.current.setScene(officeSceneTheme);
    }
  }, [sceneReady, officeSceneTheme]);

  // 同步画质切换
  useEffect(() => {
    if (!sceneReady || !sceneRef.current) return;
    sceneRef.current.setQuality(officeSceneQuality);
  }, [sceneReady, officeSceneQuality]);

  // 实时同步本机时间（自动开关灯 + 3D 挂钟），主题高亮改变后不再硬编码锁定中午
  useEffect(() => {
    if (!sceneReady || !sceneRef.current) return;
    if (previewHour == null) {
      sceneRef.current.setTime(null);
    }
    const syncClock = () => {
      const ls = sceneRef.current?.getLightingState?.();
      if (ls) {
        setLiveClock({ timeText: ls.timeText, lampsOn: ls.lampsOn });
      }
    };
    syncClock();
    const timer = window.setInterval(syncClock, 1000);
    return () => window.clearInterval(timer);
  }, [sceneReady, resolvedTheme, previewHour, diyConfig.lightingMode]);

  // 同步 DIY 模型列表、灯光模式与自定义 3D 人物模型至 3D 引擎
  useEffect(() => {
    if (!sceneReady || !sceneRef.current) return;
    sceneRef.current.setLightingMode?.(diyConfig.lightingMode);
    sceneRef.current.setCustomProps?.(diyConfig.items);
    sceneRef.current.setAvatarGlbUrl?.(diyConfig.avatarGlbUrl ?? null);
  }, [sceneReady, diyConfig]);

  // 同步昼夜预览时间至 3D 引擎
  useEffect(() => {
    if (!sceneReady || !sceneRef.current) return;
    sceneRef.current.setPreviewHour?.(previewHour);
  }, [sceneReady, previewHour]);

  // 舞台高度、浮窗最大化或监视抽屉开闭后触发 resize 贴合容器
  useEffect(() => {
    const timer = window.setTimeout(() => {
      sceneRef.current?.resize();
    }, 220);
    return () => window.clearTimeout(timer);
  }, [
    stageHeightMode,
    stageCustomHeightPx,
    inspectorOpen,
    stageFloatMaximized,
    stageDisplayMode,
    stageDockedWidthPercent,
  ]);

  // Canvas 点击命中检测（区分拖拽与点击，支持 DIY 地面选点定位）
  const handleCanvasPointerUp = (e: React.PointerEvent<HTMLCanvasElement>) => {
    const scene = sceneRef.current;
    const canvas = canvasRef.current;
    if (!scene || !canvas || scene.dragged) return;
    const rect = canvas.getBoundingClientRect();
    const px = e.clientX - rect.left;
    const py = e.clientY - rect.top;
    if (diyOpen && pickMode && scene.pickFloorPoint) {
      const pt = scene.pickFloorPoint(px, py);
      if (pt) {
        const targetId = selectedDiyId ?? diyConfig.items[0]?.id ?? null;
        if (targetId) {
          handleUpdateDiyConfig({
            ...diyConfig,
            items: diyConfig.items.map((item) =>
              item.id === targetId ? { ...item, x: pt.x, z: pt.z } : item
            ),
          });
        } else {
          const created = {
            id: `diy_${Date.now().toString(36)}`,
            name: '自定义立方体 1',
            shape: 'box' as const,
            x: pt.x,
            y: 0,
            z: pt.z,
            sx: 1,
            sy: 1,
            sz: 1,
            rotationY: 0,
            color: '#38bdf8',
            material: 'matte' as const,
            animation: 'none' as const,
            visible: true,
          };
          handleUpdateDiyConfig({ ...diyConfig, items: [created] });
          setSelectedDiyId(created.id);
        }
        setPickMode(false);
        return;
      }
    }
    const hitKey = scene.hit(px, py);
    if (hitKey) {
      handleActivateKey(hitKey);
    }
  };

  const cycleLightingMode = () => {
    const order: Office3DLightingMode[] = ['auto', 'on', 'off'];
    const next = order[(order.indexOf(diyConfig.lightingMode) + 1) % order.length];
    handleUpdateDiyConfig({ ...diyConfig, lightingMode: next });
  };

  const lightingLabel =
    diyConfig.lightingMode === 'auto'
      ? liveClock.lampsOn
        ? '自动开灯'
        : '自动关灯'
      : diyConfig.lightingMode === 'on'
        ? '常亮开灯'
        : '已关灯';

  if (initError) {
    return (
      <div className="w-full h-full bg-ao-canvas flex flex-col items-center justify-center p-6 text-center">
        <div className="max-w-sm border border-ao-hairline bg-ao-surface rounded-lg p-5 shadow-ao-card">
          <div className="text-ao-body font-medium text-ao-primary mb-1.5">
            3D 办公室 WebGL 不可用
          </div>
          <p className="text-ao-caption text-ao-muted leading-relaxed mb-4">{initError}</p>
          <button
            type="button"
            onClick={() => setViewMode('2d')}
            className="h-7 px-3 rounded-md bg-ao-btn text-ao-btn-text text-ao-body font-medium hover:bg-ao-btn-hover transition-colors cursor-pointer"
          >
            切换回 2D 拓扑流
          </button>
        </div>
      </div>
    );
  }

  return (
    <div ref={containerRef} className="w-full h-full relative bg-ao-canvas overflow-hidden select-none">
      {/* Three.js 真 3D 办公室 Canvas */}
      <canvas
        ref={canvasRef}
        onPointerUp={handleCanvasPointerUp}
        className="w-full h-full block"
      />

      {/* 60fps 投影小人名牌层 */}
      <div className="pointer-events-none absolute inset-0 overflow-hidden z-[5]">
        {workerTags.map((tag) => {
          const impacted = tag.threadId && impact?.threads.includes(tag.threadId);
          const isSelected = Boolean(tag.threadId && tag.threadId === selectedThreadId);
          return (
            <button
              data-impacted={impacted || undefined}
              data-desk-action={tag.action?.type}
              data-testid="desk-tag"
              disabled={!connected}
              key={tag.key}
              ref={(node) => {
                if (node) labelRefs.current.set(tag.key, node);
                else labelRefs.current.delete(tag.key);
              }}
              type="button"
              onClick={() => handleActivateKey(tag.key)}
              style={{ display: 'none', left: 0, top: 0 }}
              title={tag.subLabel ? `${tag.label} · ${tag.subLabel}` : tag.label}
              className={`pointer-events-auto absolute items-center gap-1.5 px-2 py-0.5 rounded-full border text-ao-caption transition-colors cursor-pointer whitespace-nowrap shadow-ao-card ${
                impacted ? 'bg-ao-surface border-amber-500 text-ao-primary' : isSelected
                  ? 'bg-ao-surface border-ao-primary text-ao-primary'
                  : 'ao-glass hover:bg-ao-surface text-ao-primary'
              }`}
            >
              {impacted && <strong className="text-amber-600">受影响</strong>}
              {tag.isSupervisor && <Crown className="w-3 h-3 text-ao-muted shrink-0" />}
              <span
                className="w-1.5 h-1.5 rounded-full shrink-0"
                style={{ backgroundColor: tag.dotColor }}
              />
              <span className="font-medium max-w-[110px] truncate">{tag.label}</span>
              {tag.signal && <span className={tag.action ? 'font-semibold text-amber-700 dark:text-amber-300' : 'text-ao-secondary'}>
                {tag.signal}{tag.action && ' ↗'}
              </span>}
              {tag.subLabel && !tag.action && (
                <span className="text-ao-caption text-ao-muted max-w-[110px] truncate hidden sm:inline">
                  · {tag.subLabel}
                </span>
              )}
              {typeof tag.progress === 'number' && (
                <span className="text-ao-caption font-mono-tabular text-ao-muted">
                  {tag.progress}%
                </span>
              )}
            </button>
          );
        })}
      </div>

      {/* 左上角极简场景提示 + 全部/路由切换 + 打开完整列表快捷按钮 */}
      <div className="pointer-events-auto absolute top-2.5 left-3 z-10 flex flex-wrap items-center gap-1.5">
        <div className="px-2 py-1 rounded ao-glass text-ao-caption text-ao-secondary font-mono-tabular flex items-center gap-2">
          <span>MAGPIE 3D</span>
          <span>·</span>
          <span>{workerTags.length} 位成员</span>
        </div>

        <button
          type="button"
          data-testid="office3d-route-filter"
          onClick={() => setRouteOnly((v) => !v)}
          className={`h-6 px-2 rounded ao-glass text-ao-caption font-medium transition-colors cursor-pointer ${
            routeOnly
              ? 'text-ao-primary !bg-ao-surface'
              : 'text-ao-secondary hover:text-ao-primary'
          }`}
        >
          {routeOnly ? '仅本次路由成员' : '全部在岗成员'}
        </button>

        <button
          type="button"
          data-testid="office3d-open-list-btn"
          onClick={() => setViewMode('list')}
          className="h-6 px-2 rounded ao-glass hover:bg-ao-surface text-ao-caption text-ao-secondary hover:text-ao-primary flex items-center gap-1 transition-colors cursor-pointer"
        >
          <Users className="w-3 h-3" />
          <span>完整列表</span>
        </button>

        <button
          type="button"
          data-testid="office3d-clock-lamp-btn"
          onClick={cycleLightingMode}
          title="同步本机时间与自动开关灯，点击切换：自动 → 常亮 → 关灯"
          className="h-6 px-2 rounded ao-glass hover:bg-ao-surface text-ao-caption text-ao-secondary hover:text-ao-primary flex items-center gap-1.5 font-mono-tabular transition-colors cursor-pointer"
        >
          <Clock className="w-3 h-3 shrink-0" />
          <span>{liveClock.timeText.slice(0, 5)}</span>
          <Lamp
            className={`w-3 h-3 shrink-0 ${
              liveClock.lampsOn ? 'text-amber-500' : 'text-ao-muted'
            }`}
          />
          <span className="font-sans">{lightingLabel}</span>
        </button>
      </div>

      {/* 右上角极简 11 场景 + 画质 + DIY 建模按钮 */}
      <div className="pointer-events-auto absolute top-2.5 right-3 z-10 flex items-center gap-1.5">
        <button
          type="button"
          data-testid="office3d-diy-btn"
          onClick={() => setDiyOpen((v) => !v)}
          className={`h-7 px-2.5 rounded-md ao-glass text-ao-caption font-medium flex items-center gap-1.5 transition-colors cursor-pointer ${
            diyOpen ? 'text-ao-primary !bg-ao-surface' : 'hover:bg-ao-surface text-ao-primary'
          }`}
        >
          <Box className="w-3.5 h-3.5 text-ao-muted shrink-0" />
          <span>DIY 建模</span>
          {diyConfig.items.length > 0 && (
            <span className="text-ao-caption font-mono-tabular px-1 rounded bg-ao-hover text-ao-secondary">
              {diyConfig.items.length}
            </span>
          )}
        </button>
        <div className="h-7 px-2 rounded-md ao-glass flex items-center gap-1.5">
          <Sparkles className="w-3 h-3 text-ao-muted shrink-0" />
          <select
            aria-label="选择 3D 办公室场景"
            value={officeSceneTheme}
            onChange={(e) => setOfficeSceneTheme(e.target.value as MagpieSceneId)}
            className="bg-transparent text-ao-caption text-ao-primary outline-none cursor-pointer pr-1"
          >
            {MAGPIE_SCENES.map((sc) => (
              <option key={sc.id} value={sc.id} className="bg-ao-surface text-ao-primary">
                {sc.label}
              </option>
            ))}
          </select>
        </div>

        <div className="hidden sm:flex h-7 p-0.5 rounded-md ao-glass items-center">
          {(
            [
              { id: 'high', label: '高' },
              { id: 'medium', label: '中' },
              { id: 'low', label: '低' },
            ] as const
          ).map((q) => {
            const active = officeSceneQuality === q.id;
            return (
              <button
                key={q.id}
                type="button"
                onClick={() => setOfficeSceneQuality(q.id as MagpieQuality)}
                title={`3D 渲染画质：${q.label}`}
                className={`px-2 h-full rounded-[4px] text-ao-caption font-medium transition-colors cursor-pointer ${
                  active ? 'bg-ao-active text-ao-primary' : 'text-ao-muted hover:text-ao-primary'
                }`}
              >
                {q.label}
              </button>
            );
          })}
        </div>
      </div>

      {(!connected || signals.actions.length > 0) && (
        <div data-testid="desk-inbox" aria-label="本会话待处理"
          className="absolute z-10 bottom-2 left-3 right-3 flex items-center gap-2 overflow-x-auto rounded-lg ao-glass p-1.5 text-ao-caption text-ao-primary whitespace-nowrap">
          <span className="font-medium pl-1">{connected ? '本会话待处理 · ' + signals.actions.length : '离线快照 · 重连后可处理'}</span>
          {signals.actions.map(a => (
            <button key={a.key} type="button" data-desk-target={a.type} title={a.detail}
              className="shrink-0 flex items-center gap-1.5 rounded-md px-2 py-1 border border-ao-hairline bg-ao-surface hover:bg-ao-active"
              onClick={() => void openDeskAction(a)}>
              <strong className="text-amber-700 dark:text-amber-300">{a.label}</strong>
              <span className="truncate max-w-[140px]">{a.detail}</span> ↗
            </button>
          ))}
        </div>
      )}

      {/* 右侧 DIY 建模与灯光控制悬浮抽屉 */}
      <Office3DDiyDrawer
        open={diyOpen}
        onClose={() => {
          setDiyOpen(false);
          setPickMode(false);
        }}
        config={diyConfig}
        onChangeConfig={handleUpdateDiyConfig}
        selectedId={selectedDiyId}
        onSelectId={setSelectedDiyId}
        pickMode={pickMode}
        onTogglePickMode={() => setPickMode((v) => !v)}
        previewHour={previewHour}
        onChangePreviewHour={setPreviewHour}
        liveTimeText={liveClock.timeText}
        lampsOn={liveClock.lampsOn}
      />
    </div>
  );
};

export const Office3DView: React.FC = () => {
  const setViewMode = useOfficeStore((s) => s.setViewMode);
  return (
    <Office3DErrorBoundary onFallbackTo2D={() => setViewMode('2d')}>
      <Office3DInner />
    </Office3DErrorBoundary>
  );
};
