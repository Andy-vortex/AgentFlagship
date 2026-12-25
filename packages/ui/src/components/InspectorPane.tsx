import { previewAsset } from './LocalPreview';
import { replanFromRun } from './DeliveryBoard';
import React, { Component, Suspense, useEffect, useMemo, useRef, useState } from 'react';
import { Terminal, type ITheme } from '@xterm/xterm';
import { FitAddon } from '@xterm/addon-fit';
import { AnimatePresence, motion } from 'framer-motion';
import {
  AlertTriangle,
  Check,
  ChevronDown,
  ChevronRight,
  Copy,
  Cpu,
  Crown,
  ExternalLink,
  FileCode2,
  FileText,
  Folder,
  FolderOpen,
  GitBranch,
  Image as ImageIcon,
  MessageSquarePlus,
  PanelRightClose,
  Pause,
  Play,
  RefreshCw,
  RotateCcw,
  ShieldAlert,
  ShieldCheck,
  Square,
  Terminal as TerminalIcon,
} from 'lucide-react';
import {
  SUPERVISOR_STREAM_THREAD_ID,
  type ExecutionReceipt,
  type FileDiffEntry,
  type ThreadNode,
} from '@agent-office/shared';
import { apiClient } from '../api/client';
import { getPtyBuffer, useOfficeStore, type InspectorTab } from '../store/useOfficeStore';
import { tabList, type TabList } from './tabList.ts';
import { UI_TERMS } from './uiNames';
import { planDiffView } from './diff/diffHighlightPlan';
import {
  formatDuration,
  getThreadStatusMeta,
} from '../utils/format';
import {
  describeExitConfirmation,
  describeReceiptQuarantine,
} from '../utils/exitConfirmation';
import { useSharedSecondClock } from '../utils/useSharedClock';
import { CliBrandIcon, getCliTheme } from '../utils/cliTheme';
import {
  type WorktreeFileNode,
  buildChangedFilesTree,
  directoryHasChanges,
  mergeDiffIntoTree,
} from '../utils/codeWorktree';
import { RouteStageBadge, ThinkingLevelBadge } from './ThinkingLevelBadge';
import {
  formatShortModelName,
  formatTokenCount,
  formatUsedTokensLabel,
  getUsageVisualTone,
  resolveAgentQuota,
} from '../utils/modelQuota';
import { MOTION_BASE } from '../utils/motion';
import { endedByUser } from '../utils/deskSignals';

const DARK_XTERM_THEME: ITheme = {
  background: '#06070A',
  foreground: '#E2E8F0',
  cursor: '#38BDF8',
  selectionBackground: 'rgba(56, 189, 248, 0.22)',
  black: '#0F172A',
  red: '#EF4444',
  green: '#10B981',
  yellow: '#F59E0B',
  blue: '#38BDF8',
  magenta: '#C084FC',
  cyan: '#22D3EE',
  white: '#F1F5F9',
};

const LIGHT_XTERM_THEME: ITheme = {
  background: '#0F172A',
  foreground: '#E2E8F0',
  cursor: '#38BDF8',
  selectionBackground: 'rgba(56, 189, 248, 0.24)',
  black: '#0F172A',
  red: '#F87171',
  green: '#34D399',
  yellow: '#FBBF24',
  blue: '#60A5FA',
  magenta: '#C084FC',
  cyan: '#22D3EE',
  white: '#F8FAFC',
};

const HighlightedDiff = React.lazy(() => import('./diff/HighlightedDiff'));

class DiffChunkErrorBoundary extends Component<
  { fallback: React.ReactNode; children: React.ReactNode },
  { failed: boolean }
> {
  state = { failed: false };

  static getDerivedStateFromError(): { failed: boolean } {
    return { failed: true };
  }

  render() {
    if (this.state.failed) return this.props.fallback;
    return this.props.children;
  }
}

const PlainDiffLines: React.FC<{ diffLines: string[] }> = ({ diffLines }) =>
  diffLines.length === 0 ? (
    <div className="px-3 py-2 text-ao-caption text-ao-muted font-mono-tabular">
      （无 Unified Diff 补丁文本）
    </div>
  ) : (
    <div className="py-1 font-mono-tabular text-ao-caption leading-[1.6]">
      {diffLines.map((line, idx) => {
        let lineCls = 'text-ao-secondary';
        if (line.startsWith('+') && !line.startsWith('+++')) {
          lineCls = 'bg-emerald-500/12 text-emerald-800 dark:text-emerald-300';
        } else if (line.startsWith('-') && !line.startsWith('---')) {
          lineCls = 'bg-red-500/12 text-red-800 dark:text-red-300';
        } else if (line.startsWith('@@')) {
          lineCls = 'bg-ao-elevated text-ao-muted';
        }
        return (
          <div key={idx} className={`px-3 whitespace-pre ${lineCls}`}>
            {line || ' '}
          </div>
        );
      })}
    </div>
  );

/** 单文件代码 Diff 折叠对比视图 */
const FileDiffViewer: React.FC<{ file: FileDiffEntry; defaultOpen?: boolean }> = ({
  file,
  defaultOpen = false,
}) => {
  const [expanded, setExpanded] = useState(defaultOpen);

  const badge =
    file.status === 'added'
      ? {
          text: 'A',
          cls: 'text-emerald-700 dark:text-emerald-400 border-emerald-500/30 bg-emerald-500/10',
        }
      : file.status === 'deleted'
        ? {
            text: 'D',
            cls: 'text-red-700 dark:text-red-400 border-red-500/30 bg-red-500/10',
          }
        : {
            text: 'M',
            cls: 'text-amber-700 dark:text-amber-400 border-amber-500/30 bg-amber-500/10',
          };

  const diffLines = useMemo(() => (file.diff ? file.diff.split(/\r?\n/) : []), [file.diff]);
  const diffPlan = useMemo(
    () => planDiffView({ path: file.path, status: file.status, diff: file.diff }),
    [file.path, file.status, file.diff],
  );
  const plainFallback = <PlainDiffLines diffLines={diffLines} />;

  return (
    <div className="border border-ao-hairline rounded-md bg-ao-canvas overflow-hidden">
      <button
        type="button"
        onClick={() => setExpanded((v) => !v)}
        className="w-full px-3 py-2 flex items-center justify-between gap-2 text-left hover:bg-ao-hover transition-colors cursor-pointer"
      >
        <div className="flex items-center gap-2 min-w-0">
          {expanded ? (
            <ChevronDown className="w-3 h-3 text-ao-muted shrink-0" />
          ) : (
            <ChevronRight className="w-3 h-3 text-ao-muted shrink-0" />
          )}
          <span
            className={`text-ao-caption px-1 rounded border font-mono-tabular shrink-0 ${badge.cls}`}
          >
            {badge.text}
          </span>
          <span className="text-ao-body text-ao-primary font-mono-tabular truncate">
            {file.path}
          </span>
        </div>

        <div className="flex items-center gap-1 text-ao-caption font-mono-tabular shrink-0">
          <span className="text-emerald-600 dark:text-emerald-400">+{file.additions}</span>
          <span className="text-red-600 dark:text-red-400">-{file.deletions}</span>
        </div>
      </button>

      <AnimatePresence initial={false}>
        {expanded && (
          <motion.div
            initial={{ height: 0, opacity: 0 }}
            animate={{ height: 'auto', opacity: 1 }}
            exit={{ height: 0, opacity: 0 }}
            transition={MOTION_BASE}
            className="border-t border-ao-hairline overflow-x-auto max-h-[280px] overflow-y-auto bg-ao-canvas"
          >
            {diffPlan.mode === 'plain' ? (
              <>
                {diffPlan.reason === 'too-large' && (
                  <div className="px-3 pt-2 text-ao-caption text-ao-muted">
                    文件较大，未着色显示
                  </div>
                )}
                {plainFallback}
              </>
            ) : (
              <DiffChunkErrorBoundary fallback={plainFallback}>
                <Suspense fallback={plainFallback}>
                  <HighlightedDiff path={file.path} plan={diffPlan} fallback={plainFallback} />
                </Suspense>
              </DiffChunkErrorBoundary>
            )}
          </motion.div>
        )}
      </AnimatePresence>
    </div>
  );
};

/** 递归渲染可展开折叠的层级代码工作树节点 */
const WorktreeTreeBranch: React.FC<{
  nodes: WorktreeFileNode[];
  depth: number;
  expandedDirs: Set<string>;
  selectedPath: string | null;
  onToggleDir: (dirPath: string) => void;
  onSelectFile: (node: WorktreeFileNode) => void;
}> = ({ nodes, depth, expandedDirs, selectedPath, onToggleDir, onSelectFile }) => {
  return (
    <div className="space-y-0.5">
      {nodes.map((node) => {
        if (node.type === 'dir') {
          const isOpen = expandedDirs.has(node.path);
          const hasChanges = directoryHasChanges(node);
          return (
            <div key={node.path}>
              <button
                type="button"
                onClick={() => onToggleDir(node.path)}
                style={{ paddingLeft: `${8 + depth * 14}px` }}
                className="w-full py-1 pr-2 rounded-md hover:bg-ao-hover flex items-center gap-1 text-left text-ao-caption transition-colors cursor-pointer"
              >
                {isOpen ? (
                  <ChevronDown className="w-2.5 h-2.5 text-ao-muted shrink-0" />
                ) : (
                  <ChevronRight className="w-2.5 h-2.5 text-ao-muted shrink-0" />
                )}
                {isOpen ? (
                  <FolderOpen className="w-3 h-3 text-ao-muted shrink-0" />
                ) : (
                  <Folder className="w-3 h-3 text-ao-muted shrink-0" />
                )}
                <span className="font-mono-tabular text-ao-primary truncate flex-1">
                  {node.name}
                </span>
                {hasChanges && (
                  <span className="w-1.5 h-1.5 rounded-full bg-emerald-500 shrink-0" />
                )}
              </button>
              {isOpen && node.children && node.children.length > 0 && (
                <WorktreeTreeBranch
                  nodes={node.children}
                  depth={depth + 1}
                  expandedDirs={expandedDirs}
                  selectedPath={selectedPath}
                  onToggleDir={onToggleDir}
                  onSelectFile={onSelectFile}
                />
              )}
            </div>
          );
        }

        const isSelected = selectedPath === node.path;
        const diff = node.diffEntry;
        const statusLetter = diff
          ? diff.status === 'added'
            ? 'A'
            : diff.status === 'deleted'
              ? 'D'
              : 'M'
          : node.isTarget
            ? 'T'
            : null;
        const statusCls =
          statusLetter === 'A'
            ? 'text-emerald-600 dark:text-emerald-400 border-emerald-500/35 bg-emerald-500/10'
            : statusLetter === 'D'
              ? 'text-red-600 dark:text-red-400 border-red-500/35 bg-red-500/10'
              : statusLetter === 'M'
                ? 'text-amber-600 dark:text-amber-400 border-amber-500/35 bg-amber-500/10'
                : 'text-ao-accent border-ao-accent bg-ao-active';

        return (
          <button
            key={node.path}
            type="button"
            data-testid={`worktree-file-${node.path}`}
            onClick={() => onSelectFile(node)}
            style={{ paddingLeft: `${22 + depth * 14}px` }}
            className={`w-full py-1 pr-2 rounded-md flex items-center justify-between gap-2 text-left text-ao-caption transition-colors cursor-pointer ${
              isSelected ? 'bg-ao-active text-ao-primary' : 'hover:bg-ao-hover text-ao-secondary'
            }`}
          >
            <div className="flex items-center gap-1 min-w-0 flex-1">
              <FileCode2 className="w-3 h-3 text-ao-muted shrink-0" />
              <span className="font-mono-tabular truncate">{node.name}</span>
            </div>
            <div className="flex items-center gap-1 shrink-0 font-mono-tabular text-ao-caption">
              {diff && (
                <>
                  <span className="text-emerald-600 dark:text-emerald-400">+{diff.additions}</span>
                  <span className="text-red-600 dark:text-red-400">-{diff.deletions}</span>
                </>
              )}
              {statusLetter && (
                <span className={`px-1 rounded border text-ao-caption leading-tight ${statusCls}`}>
                  {statusLetter}
                </span>
              )}
            </div>
          </button>
        );
      })}
    </div>
  );
};

// Stable fallbacks: a fresh [] per render would change the memo below on every render.
const NO_DIFF_FILES: FileDiffEntry[] = [];
const NO_TARGET_FILES: string[] = [];

function collectAllDirPaths(nodes: WorktreeFileNode[]): string[] {
  const dirs: string[] = [];
  for (const n of nodes) {
    if (n.type === 'dir') {
      dirs.push(n.path);
      if (n.children) dirs.push(...collectAllDirPaths(n.children));
    }
  }
  return dirs;
}

/**
 * 右侧边栏「代码工作树」完整视图：
 * - 支持切换「任务变更树」与「完整工作区树」
 * - 展示任务 Worktree 路径、层级目录文件树、A/M/D 状态与 +X/-Y 统计
 * - 点击任意文件实时预览 Unified Diff 或只读源码
 */
const CodeWorktreeView: React.FC<{
  thread?: ThreadNode | null;
  receipt?: ExecutionReceipt;
  sessionId?: string;
  workspacePath?: string;
}> = ({ thread, receipt, sessionId, workspacePath }) => {
  const diffFiles = receipt?.files ?? NO_DIFF_FILES;
  const targetFiles = thread?.targetFiles ?? NO_TARGET_FILES;
  const hasChangedOrTarget = diffFiles.length > 0 || targetFiles.length > 0;

  const [treeScope, setTreeScope] = useState<'changed' | 'full'>(
    hasChangedOrTarget ? 'changed' : 'full',
  );
  const [fullTreeNodes, setFullTreeNodes] = useState<WorktreeFileNode[]>([]);
  const [fullTreeRoot, setFullTreeRoot] = useState<string>(
    thread?.worktreePath || workspacePath || '',
  );
  const [loadingTree, setLoadingTree] = useState(false);
  const [treeHint, setTreeHint] = useState<string | null>(null);
  const [expandedDirs, setExpandedDirs] = useState<Set<string>>(new Set());
  const [selectedPath, setSelectedPath] = useState<string | null>(null);
  const [previewContent, setPreviewContent] = useState<{
    path: string;
    content: string;
    truncated?: boolean;
  } | null>(null);
  const [loadingFile, setLoadingFile] = useState(false);
  const [fileHint, setFileHint] = useState<string | null>(null);
  const [testOutputOpen, setTestOutputOpen] = useState(false);
  const [copiedQuarantinePath, setCopiedQuarantinePath] = useState(false);
  const receiptQuarantine = describeReceiptQuarantine(receipt?.quarantine);

  const changedTreeNodes = useMemo(
    () => buildChangedFilesTree(diffFiles, targetFiles),
    [diffFiles, targetFiles],
  );

  // 切换线程时重置默认选中文件与展开全部变更目录
  useEffect(() => {
    const nextHasChanged =
      (thread?.receipt?.files.length ?? 0) > 0 || (thread?.targetFiles.length ?? 0) > 0;
    setTreeScope(nextHasChanged ? 'changed' : 'full');
    const firstFile =
      thread?.receipt?.files[0]?.path || thread?.targetFiles[0] || null;
    setSelectedPath(firstFile);
    setPreviewContent(null);
    setFileHint(null);
    setTestOutputOpen(false);
  }, [thread?.id]);

  // 变更树变化时自动展开其全部父级目录
  useEffect(() => {
    if (changedTreeNodes.length > 0) {
      setExpandedDirs((prev) => {
        const missing = collectAllDirPaths(changedTreeNodes).filter((d) => !prev.has(d));
        return missing.length > 0 ? new Set([...prev, ...missing]) : prev;
      });
    }
  }, [changedTreeNodes]);

  const loadFullTree = async () => {
    setLoadingTree(true);
    setTreeHint(null);
    try {
      const res = await apiClient.getWorkspaceTree({
        sessionId: thread?.sessionId ?? sessionId,
        threadId: thread?.id,
      });
      setFullTreeRoot(res.rootPath || thread?.worktreePath || workspacePath || '');
      const merged = mergeDiffIntoTree(res.nodes ?? [], diffFiles, targetFiles);
      setFullTreeNodes(merged);
      setExpandedDirs((prev) => {
        const next = new Set(prev);
        merged.filter((n) => n.type === 'dir').forEach((d) => next.add(d.path));
        return next;
      });
    } catch {
      // 兼容旧版未重启内核：优雅降级到变更/目标文件树，不显示红色错误
      setFullTreeNodes(changedTreeNodes);
      setTreeHint('当前本地服务未启用完整目录树接口（重启本地服务后可浏览全仓库文件），已显示任务代码树。');
    } finally {
      setLoadingTree(false);
    }
  };

  useEffect(() => {
    if (treeScope === 'full') {
      void loadFullTree();
    }
  }, [treeScope, thread?.id, sessionId]);

  const activeTreeNodes = treeScope === 'changed' ? changedTreeNodes : fullTreeNodes;

  const selectedDiff = useMemo(() => {
    if (!selectedPath) return undefined;
    const norm = selectedPath.replace(/\\/g, '/').replace(/^\/+/, '');
    return diffFiles.find(
      (f) => f.path.replace(/\\/g, '/').replace(/^\/+/, '') === norm,
    );
  }, [diffFiles, selectedPath]);

  const handleToggleDir = (dirPath: string) => {
    setExpandedDirs((prev) => {
      const next = new Set(prev);
      if (next.has(dirPath)) next.delete(dirPath);
      else next.add(dirPath);
      return next;
    });
  };

  const handleSelectFile = async (node: WorktreeFileNode) => {
    setSelectedPath(node.path);
    setFileHint(null);
    if (node.diffEntry) {
      setPreviewContent(null);
      return;
    }
    setLoadingFile(true);
    try {
      const res = await apiClient.getWorkspaceFile({
        sessionId: thread?.sessionId ?? sessionId,
        threadId: thread?.id,
        path: node.path,
      });
      setPreviewContent(res);
    } catch {
      setPreviewContent(null);
      setFileHint('暂无该文件的变更 Diff，或文件暂不可读预览。');
    } finally {
      setLoadingFile(false);
    }
  };

  const displayRootPath = fullTreeRoot || thread?.worktreePath || workspacePath || '当前工作区';

  return (
    <div
      data-testid="inspector-code-worktree"
      className="flex-1 min-h-0 flex flex-col overflow-hidden"
    >
      {/* 顶部 Worktree 状态与汇总 */}
      <div className="shrink-0 p-3 border-b border-ao-hairline bg-ao-rail space-y-2">
        <div className="flex items-center justify-between gap-2 text-ao-caption font-mono-tabular">
          <div className="flex items-center gap-1 min-w-0 text-ao-secondary">
            <GitBranch className="w-3 h-3 text-ao-accent shrink-0" />
            <span className="truncate" title={displayRootPath}>
              {displayRootPath}
            </span>
          </div>
          <button
            type="button"
            onClick={() => void loadFullTree()}
            title="刷新代码改动"
            className="h-6 w-6 rounded-md text-ao-muted hover:text-ao-primary flex items-center justify-center shrink-0 cursor-pointer ao-btn-quiet"
          >
            <RefreshCw className={`w-2.5 h-2.5 ${loadingTree ? 'animate-spin' : ''}`} />
          </button>
        </div>

        {receipt && (
          <div className="p-2 rounded bg-ao-surface border border-ao-hairline space-y-1">
            <div className="text-ao-caption font-mono-tabular flex flex-wrap items-center gap-2 text-ao-secondary">
              <span
                className={
                  receipt.status === 'PASSED'
                    ? 'text-emerald-600 dark:text-emerald-400 font-medium'
                    : receipt.status === 'NEEDS_REWORK'
                      ? 'text-amber-600 dark:text-amber-400 font-medium'
                      : 'text-red-600 dark:text-red-400 font-medium'
                }
              >
                {receipt.status === 'PASSED'
                  ? '● 验收通过'
                  : receipt.status === 'NEEDS_REWORK'
                    ? '● 需返工'
                    : '● 执行未通过'}
              </span>
              <span className="text-ao-muted">|</span>
              <span>耗时 {formatDuration(receipt.durationMs)}</span>
              <span className="text-ao-muted">|</span>
              <span>
                {receipt.filesChanged} 文件 (
                <span className="text-emerald-600 dark:text-emerald-400">
                  +{receipt.additions}
                </span>
                /
                <span className="text-red-600 dark:text-red-400">-{receipt.deletions}</span>)
              </span>
            </div>
            {receipt.summary && (
              <p className="text-ao-caption text-ao-primary leading-snug">{receipt.summary}</p>
            )}
            {receiptQuarantine && (
              <div
                data-testid="inspector-receipt-quarantine"
                role="alert"
                className="pt-1.5 mt-1 border-t border-ao-hairline rounded-md bg-red-500/10 border border-red-500/35 px-2.5 py-2 space-y-1 text-ao-caption text-red-800 dark:text-red-200"
              >
                <div className="flex items-center gap-1 font-medium">
                  <ShieldAlert className="w-3 h-3 shrink-0" aria-hidden="true" />
                  <span>{receiptQuarantine.title}</span>
                </div>
                <p className="text-ao-primary break-words">原因：{receiptQuarantine.reason}</p>
                {receiptQuarantine.path ? (
                  <div className="flex items-start justify-between gap-2 min-w-0">
                    <span
                      title={receiptQuarantine.path}
                      className="font-mono-tabular text-ao-primary break-all min-w-0 flex-1 select-text"
                    >
                      隔离路径：{receiptQuarantine.path}
                    </span>
                    <button
                      type="button"
                      aria-label="复制隔离路径"
                      onClick={() => {
                        if (!receiptQuarantine.path) return;
                        void navigator.clipboard?.writeText(receiptQuarantine.path).then(() => {
                          setCopiedQuarantinePath(true);
                          window.setTimeout(() => setCopiedQuarantinePath(false), 1600);
                        });
                      }}
                      className="shrink-0 h-5 px-1.5 rounded bg-ao-surface border border-ao-hairline text-ao-secondary hover:text-ao-primary inline-flex items-center gap-0.5 cursor-pointer"
                    >
                      {copiedQuarantinePath ? (
                        <Check className="w-2.5 h-2.5 text-emerald-600 dark:text-emerald-400" aria-hidden="true" />
                      ) : (
                        <Copy className="w-2.5 h-2.5" aria-hidden="true" />
                      )}
                      <span>{copiedQuarantinePath ? '已复制' : '复制路径'}</span>
                    </button>
                    <span className="sr-only" role="status">
                      {copiedQuarantinePath ? '已复制隔离路径' : ''}
                    </span>
                  </div>
                ) : (
                  <p className="text-ao-secondary">{receiptQuarantine.missingPathNotice}</p>
                )}
                {receiptQuarantine.pidsLine && (
                  <p className="text-ao-secondary font-mono-tabular break-words">
                    {receiptQuarantine.pidsLine}
                  </p>
                )}
              </div>
            )}
            {receipt.deliveryCheck && (
              <div
                data-testid="inspector-delivery-check"
                className="pt-1 mt-1 border-t border-ao-hairline space-y-1"
              >
                <div className="flex items-center justify-between gap-2 text-ao-caption">
                  <span
                    className={`inline-flex items-center gap-1 font-medium ${
                      receipt.deliveryCheck.passed
                        ? 'text-emerald-600 dark:text-emerald-400'
                        : 'text-amber-600 dark:text-amber-400'
                    }`}
                  >
                    {receipt.deliveryCheck.passed ? (
                      <ShieldCheck className="w-3 h-3 shrink-0" />
                    ) : (
                      <AlertTriangle className="w-3 h-3 shrink-0" />
                    )}
                    <span>
                      {receipt.deliveryCheck.passed ? '交付落地核验通过' : '交付落地存在缺失'}
                    </span>
                  </span>
                </div>
                <div className="space-y-1">
                  {receipt.deliveryCheck.checks
                    .filter((c) => c.required || c.ok)
                    .map((c) => (
                      <div
                        key={c.kind}
                        className="flex items-start gap-1 text-ao-caption leading-snug"
                      >
                        {c.ok ? (
                          <Check className="w-3 h-3 text-emerald-500 shrink-0 mt-0.5" />
                        ) : (
                          <AlertTriangle className="w-3 h-3 text-amber-500 shrink-0 mt-0.5" />
                        )}
                        <div className="min-w-0">
                          <span className="font-medium text-ao-primary">{c.label}</span>
                          {typeof c.count === 'number' && c.count > 0 && (
                            <span className="text-ao-muted font-mono-tabular ml-1">
                              ({c.count})
                            </span>
                          )}
                          <span className="text-ao-secondary ml-1">{c.detail}</span>
                        </div>
                      </div>
                    ))}
                </div>
                {receipt.deliveryCheck.landedAssets.some((a) => a.kind !== 'file') && (
                  <div className="flex flex-wrap items-center gap-1 pt-0.5">
                    {receipt.deliveryCheck.landedAssets
                      .filter((a) => a.kind !== 'file')
                      .map((asset) => {
                        const params = new URLSearchParams({ path: asset.path });
                        if (thread?.sessionId || sessionId) {
                          params.set('sessionId', thread?.sessionId ?? sessionId ?? '');
                        }
                        if (thread?.id) params.set('threadId', thread.id);
                        return (
                          <a
                            key={asset.path}
                            onClick={previewAsset}
                            href={`/api/workspace/asset?${params.toString()}`}
                            target="_blank"
                            rel="noopener noreferrer"
                            className="inline-flex items-center gap-1 px-1 py-0.5 rounded border border-sky-500/30 bg-sky-500/10 text-sky-700 dark:text-sky-300 hover:bg-sky-500/20 text-ao-caption font-mono-tabular"
                          >
                            <span className="truncate max-w-[160px]">{asset.path}</span>
                            <ExternalLink className="w-2 h-2 shrink-0" />
                          </a>
                        );
                      })}
                  </div>
                )}
              </div>
            )}
          </div>
        )}

        {/* 切换：任务变更代码树 vs 完整工作区树 */}
        <div className="flex items-center justify-between gap-2">
          <div className="flex items-center gap-1 p-0.5 rounded bg-ao-surface border border-ao-hairline text-ao-caption">
            <button
              type="button"
              data-testid="worktree-scope-changed"
              onClick={() => setTreeScope('changed')}
              className={`px-2 py-0.5 rounded-md transition-colors cursor-pointer ${
                treeScope === 'changed'
                  ? 'bg-ao-active text-ao-primary font-medium'
                  : 'text-ao-muted hover:text-ao-primary'
              }`}
            >
              变更代码树 ({diffFiles.length || targetFiles.length})
            </button>
            <button
              type="button"
              data-testid="worktree-scope-full"
              onClick={() => setTreeScope('full')}
              className={`px-2 py-0.5 rounded-md transition-colors cursor-pointer ${
                treeScope === 'full'
                  ? 'bg-ao-active text-ao-primary font-medium'
                  : 'text-ao-muted hover:text-ao-primary'
              }`}
            >
              完整工作树
            </button>
          </div>
        </div>
      </div>

      {/* 中间树形目录区 + 底部文件详情区 */}
      <div className="flex-1 min-h-0 flex flex-col overflow-hidden">
        {/* 目录树列表 */}
        <div className="max-h-[44%] min-h-[110px] overflow-y-auto p-2 border-b border-ao-hairline bg-ao-canvas">
          {treeHint && (
            <div className="mb-2 px-2 py-1 rounded bg-ao-elevated border border-ao-hairline text-ao-caption text-ao-muted">
              {treeHint}
            </div>
          )}

          {loadingTree ? (
            <div className="py-5 text-center text-ao-caption text-ao-muted font-mono-tabular">
              正在读取工作区代码树...
            </div>
          ) : activeTreeNodes.length === 0 ? (
            <div className="py-5 text-center text-ao-caption text-ao-muted">
              {treeScope === 'changed'
                ? '本轮任务暂无文件变更，可点击上方「完整工作树」浏览项目目录。'
                : '当前工作区目录为空。'}
            </div>
          ) : (
            <WorktreeTreeBranch
              nodes={activeTreeNodes}
              depth={0}
              expandedDirs={expandedDirs}
              selectedPath={selectedPath}
              onToggleDir={handleToggleDir}
              onSelectFile={(n) => void handleSelectFile(n)}
            />
          )}
        </div>

        {/* 所选文件的 Diff / 源码预览 */}
        <div className="flex-1 min-h-0 overflow-y-auto p-3 space-y-3 bg-ao-surface">
          {selectedDiff ? (
            <div data-testid="worktree-selected-diff" className="space-y-2">
              <FileDiffViewer key={selectedDiff.path} file={selectedDiff} defaultOpen />
            </div>
          ) : loadingFile ? (
            <div className="py-7 text-center text-ao-caption text-ao-muted font-mono-tabular">
              正在加载 {selectedPath}...
            </div>
          ) : previewContent ? (
            <div
              data-testid="worktree-file-preview"
              className="border border-ao-hairline rounded-md bg-ao-canvas overflow-hidden"
            >
              <div className="px-3 py-1 border-b border-ao-hairline flex items-center justify-between text-ao-caption font-mono-tabular text-ao-secondary">
                <span className="truncate">{previewContent.path}</span>
                {previewContent.truncated && (
                  <span className="text-amber-500 shrink-0">已截断前 40KB</span>
                )}
              </div>
              <pre className="p-3 text-ao-caption leading-[1.55] font-mono-tabular text-ao-primary overflow-x-auto whitespace-pre">
                {previewContent.content}
              </pre>
            </div>
          ) : (
            <div className="py-5 text-center text-ao-caption text-ao-muted">
              {fileHint || '点击上方代码改动中的任意文件，查看改动对比或源码。'}
            </div>
          )}

          {receipt?.testOutput && (
            <div>
              <button
                type="button"
                onClick={() => setTestOutputOpen((v) => !v)}
                className="text-ao-caption text-ao-muted hover:text-ao-primary font-mono-tabular flex items-center gap-1 cursor-pointer"
              >
                {testOutputOpen ? (
                  <ChevronDown className="w-3 h-3" />
                ) : (
                  <ChevronRight className="w-3 h-3" />
                )}
                <span>查看自动验收测试输出</span>
              </button>
              {testOutputOpen && (
                <pre className="mt-2 p-3 rounded-md bg-ao-canvas border border-ao-hairline text-ao-caption text-ao-secondary font-mono-tabular whitespace-pre-wrap max-h-[180px] overflow-y-auto">
                  {receipt.testOutput}
                </pre>
              )}
            </div>
          )}
        </div>
      </div>
    </div>
  );
};

/**
 * 在流式切片时避免切断 ANSI CSI / OSC 控制序列或 UTF-16 代理对
 */
function findAnsiSafeCutEnd(text: string, desiredLen: number): number {
  if (desiredLen >= text.length) return text.length;
  let cut = desiredLen;
  // 避免把 UTF-16 代理对劈成两半
  const code = text.charCodeAt(cut - 1);
  if (code >= 0xd800 && code <= 0xdbff && cut < text.length) {
    cut += 1;
  }
  const searchStart = Math.max(0, cut - 32);
  const escIdx = text.lastIndexOf('\x1b', cut - 1);
  if (escIdx >= searchStart) {
    const tail = text.slice(escIdx);
    const csiDone = /^\x1b\[[0-9;?]*[a-zA-Z]/.exec(tail);
    const oscDone = /^\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)/.exec(tail);
    const seqLen = csiDone ? csiDone[0].length : oscDone ? oscDone[0].length : -1;
    if (seqLen > 0 && escIdx + seqLen > cut) {
      return escIdx + seqLen;
    }
    if (seqLen < 0) {
      // 序列还没收尾，安全切在 ESC 之前（若 escIdx === 0 则等下一次）
      return escIdx > 0 ? escIdx : cut;
    }
  }
  return cut;
}

/** 实时终端流子组件（@xterm/xterm + FitAddon，支持平滑 rAF 流式逐字刷新与主控虚拟终端流） */
const LiveTerminalView: React.FC<{
  threadId: string;
  agentName: string;
  logSnapshot?: string;
}> = ({ threadId, agentName, logSnapshot }) => {
  const containerRef = useRef<HTMLDivElement | null>(null);
  const terminalRef = useRef<Terminal | null>(null);
  const subscribePty = useOfficeStore((s) => s.subscribePty);
  const sendWsEvent = useOfficeStore((s) => s.sendWsEvent);
  const resolvedTheme = useOfficeStore((s) => s.resolvedTheme);

  // 主题变化时实时切换 xterm 配色方案，无需销毁重连终端
  useEffect(() => {
    if (terminalRef.current) {
      terminalRef.current.options.theme =
        resolvedTheme === 'light' ? LIGHT_XTERM_THEME : DARK_XTERM_THEME;
    }
  }, [resolvedTheme]);

  useEffect(() => {
    const el = containerRef.current;
    if (!el) return;

    let disposed = false;
    let opened = false;
    let pendingResetBeforeOpen = false;
    let openRafId: number | null = null;
    let fitRafId: number | null = null;
    let streamRafId: number | null = null;
    let settledFitTimer: number | null = null;
    let resizeObserver: ResizeObserver | null = null;
    let dataDisposable: { dispose: () => void } | null = null;
    let unsubscribe: (() => void) | null = null;
    let queuedStream = '';

    const initialTheme =
      useOfficeStore.getState().resolvedTheme === 'light'
        ? LIGHT_XTERM_THEME
        : DARK_XTERM_THEME;

    const term = new Terminal({
      cursorBlink: true,
      fontSize: 12,
      lineHeight: 1.4,
      fontFamily: "'JetBrains Mono', 'SF Mono', ui-monospace, Menlo, monospace",
      theme: initialTheme,
      scrollback: 1000,
      convertEol: true,
    });

    const fitAddon = new FitAddon();
    term.loadAddon(fitAddon);

    const isTermAtBottom = (): boolean => {
      try {
        const buf = term.buffer.active;
        return buf.viewportY >= Math.max(0, buf.baseY - 2);
      } catch {
        return true;
      }
    };

    const scheduleStreamFlush = () => {
      if (disposed || !opened || streamRafId !== null || queuedStream.length === 0) return;
      streamRafId = requestAnimationFrame(() => {
        streamRafId = null;
        if (disposed || !opened || queuedStream.length === 0) return;
        const stickBottom = isTermAtBottom();

        let sliceEnd: number;
        if (queuedStream.length > 6000) {
          sliceEnd = queuedStream.length;
        } else if (queuedStream.length <= 20) {
          sliceEnd = queuedStream.length;
        } else {
          const adaptive = Math.max(12, Math.ceil(queuedStream.length / 8));
          sliceEnd = findAnsiSafeCutEnd(queuedStream, adaptive);
        }

        const chunk = queuedStream.slice(0, sliceEnd);
        queuedStream = queuedStream.slice(sliceEnd);
        if (chunk) {
          term.write(chunk);
          if (stickBottom) {
            term.scrollToBottom();
          }
        }
        if (queuedStream.length > 0) {
          scheduleStreamFlush();
        }
      });
    };

    // 同步订阅实时 PTY 流，确保在 rAF 打开 xterm 之前的过渡窗口期内不丢失任何增量块
    unsubscribe = subscribePty(threadId, (chunk, opts) => {
      if (disposed) return;
      if (opts?.reset) {
        queuedStream = chunk || '';
        if (opened) {
          term.reset();
          if (queuedStream.length > 0) {
            scheduleStreamFlush();
          }
        } else {
          pendingResetBeforeOpen = true;
        }
        return;
      }
      if (!chunk) return;
      queuedStream += chunk;
      if (opened) {
        scheduleStreamFlush();
      }
    });

    const performFit = () => {
      if (disposed || !opened || !el.isConnected) return;
      if (el.clientWidth === 0 || el.clientHeight === 0) return;
      try {
        fitAddon.fit();
        if (threadId !== SUPERVISOR_STREAM_THREAD_ID) {
          sendWsEvent({
            type: 'PTY_RESIZE',
            threadId,
            cols: term.cols,
            rows: term.rows,
          });
        }
      } catch {
        // 容器尚未完成布局或已销毁时忽略
      }
    };

    // 延迟至下一帧再调用 term.open，避免 React StrictMode 同步卸载导致 xterm Viewport rAF 空指针
    openRafId = requestAnimationFrame(() => {
      openRafId = null;
      if (disposed || !el.isConnected) return;

      el.replaceChildren();
      term.open(el);
      opened = true;
      terminalRef.current = term;

      const initialLog = pendingResetBeforeOpen
        ? ''
        : getPtyBuffer(threadId) || logSnapshot || '';
      const queuedTail = queuedStream;
      queuedStream = '';

      if (initialLog) {
        term.write(initialLog);
        if (queuedTail && !initialLog.endsWith(queuedTail)) {
          queuedStream = queuedTail;
        }
      } else if (queuedTail) {
        queuedStream = queuedTail;
      } else {
        term.writeln(`\x1b[90m[${agentName}] 等待实时输出…\x1b[0m`);
      }

      if (queuedStream.length > 0) {
        scheduleStreamFlush();
      }

      fitRafId = requestAnimationFrame(() => {
        fitRafId = null;
        performFit();
        term.scrollToBottom();
      });

      // 右侧停靠栏展开过渡动画完成后再次精准适应宽高
      settledFitTimer = window.setTimeout(() => {
        performFit();
        term.scrollToBottom();
      }, 240);

      resizeObserver = new ResizeObserver(() => {
        performFit();
      });
      resizeObserver.observe(el);

      dataDisposable = term.onData((input) => {
        if (!disposed && threadId !== SUPERVISOR_STREAM_THREAD_ID) {
          sendWsEvent({
            type: 'PTY_INPUT',
            threadId,
            data: input,
          });
        }
      });
    });

    return () => {
      disposed = true;
      if (openRafId !== null) cancelAnimationFrame(openRafId);
      if (fitRafId !== null) cancelAnimationFrame(fitRafId);
      if (streamRafId !== null) cancelAnimationFrame(streamRafId);
      if (settledFitTimer !== null) window.clearTimeout(settledFitTimer);
      unsubscribe?.();
      dataDisposable?.dispose();
      resizeObserver?.disconnect();
      terminalRef.current = null;

      if (!opened) {
        try {
          term.dispose();
        } catch {
          // 忽略未挂载终端的销毁异常
        }
      } else {
        el.replaceChildren();
        window.setTimeout(() => {
          try {
            term.dispose();
          } catch {
            // 忽略重复销毁异常
          }
        }, 60);
      }
    };
  }, [threadId, subscribePty, sendWsEvent]);

  return (
    <div
      ref={containerRef}
      className="w-full h-full min-h-[200px]"
      style={{ backgroundColor: 'var(--ao-xterm-bg)' }}
    />
  );
};

/**
 * 右侧按需滑出监视抽屉：
 * 顶部线程控制栏 + 三段式 Tab（实时终端流 / 调用指令 / 落地回执）
 */
const INSPECTOR_TAB_LABELS: Record<InspectorTab, string> = {
  terminal: UI_TERMS.processTabTerminal,
  receipt: UI_TERMS.processTabFiles,
  spec: UI_TERMS.processTabSpec,
};
const TWO_TABS: readonly InspectorTab[] = ['terminal', 'receipt'];
const THREE_TABS: readonly InspectorTab[] = ['terminal', 'receipt', 'spec'];

/** The inspector's view tabs: a real tab list (tabList.ts), the chosen one underlined and aria-selected. */
const InspectorTabStrip: React.FC<{
  tabs: TabList<InspectorTab>;
  keys: readonly InspectorTab[];
  active: InspectorTab;
  badge?: (id: InspectorTab) => React.ReactNode;
}> = ({ tabs, keys, active, badge }) => (
  <div {...tabs.list} className="shrink-0 px-4 border-b border-ao-hairline flex items-center gap-4 bg-ao-surface">
    {keys.map((id) => {
      const selected = active === id;
      return (
        <button
          key={id}
          {...tabs.tab(id)}
          type="button"
          data-testid={`inspector-tab-${id}`}
          data-active={selected ? 'true' : 'false'}
          onClick={() => tabs.select(id)}
          className={`relative py-2 text-ao-body font-medium transition-colors flex items-center gap-1 cursor-pointer ${
            selected ? 'text-ao-primary' : 'text-ao-muted hover:text-ao-secondary'
          }`}
        >
          <span>{INSPECTOR_TAB_LABELS[id]}</span>
          {badge?.(id)}
          {selected && <span aria-hidden="true" className="absolute left-0 right-0 bottom-0 h-[2px] bg-ao-primary" />}
        </button>
      );
    })}
  </div>
);

export const InspectorPane: React.FC = () => {
  const activeSession = useOfficeStore((s) => s.activeSession);
  const workspacePath = useOfficeStore((s) => s.workspacePath);
  const threads = useOfficeStore((s) => s.threads);
  const agents = useOfficeStore((s) => s.agents);
  const providers = useOfficeStore((s) => s.providers);
  const customAgents = useOfficeStore((s) => s.customAgents);
  const supervisorBuffer = useOfficeStore((s) => s.ptyBuffers[SUPERVISOR_STREAM_THREAD_ID] || '');
  const supervisorStreaming = useOfficeStore((s) => s.supervisorStreaming);
  const selectedThreadId = useOfficeStore((s) => s.selectedThreadId);
  const inspectorTab = useOfficeStore((s) => s.inspectorTab);
  const selectThread = useOfficeStore((s) => s.selectThread);
  const setInspectorOpen = useOfficeStore((s) => s.setInspectorOpen);
  const setInspectorTab = useOfficeStore((s) => s.setInspectorTab);
  const interveneThread = useOfficeStore((s) => s.interveneThread);
  const setPreviewAttachment = useOfficeStore((s) => s.setPreviewAttachment);

  const activeTab = inspectorTab;
  // Tabs (tabList.ts): the supervisor stream and the empty state have two, a selected thread has three.
  const twoTabActive: InspectorTab = activeTab === 'receipt' ? 'receipt' : 'terminal';
  const twoTabs = tabList({ keys: TWO_TABS, active: twoTabActive, onSelect: setInspectorTab, idPrefix: 'inspector', label: '过程栏视图' });
  const threeTabs = tabList({ keys: THREE_TABS, active: activeTab, onSelect: setInspectorTab, idPrefix: 'inspector', label: '过程栏视图' });
  const [interveneOpen, setInterveneOpen] = useState(false);
  const [interveneText, setInterveneText] = useState('');
  const [quickInjectText, setQuickInjectText] = useState('');

  const hasSupervisorStream = Boolean(supervisorBuffer || supervisorStreaming);
  const supervisorAgent = useMemo(() => {
    const supId = activeSession?.supervisorAgentId;
    return agents.find((a) => a.id === supId) ?? agents.find((a) => a.isSupervisor) ?? agents[0];
  }, [agents, activeSession?.supervisorAgentId]);

  const activeThread = useMemo(() => {
    if (threads.length === 0) return null;
    if (selectedThreadId === SUPERVISOR_STREAM_THREAD_ID) return null;
    if (selectedThreadId) {
      const found = threads.find((t) => t.id === selectedThreadId);
      if (found) return found;
    }
    return threads[0];
  }, [threads, selectedThreadId]);

  const activeThreadBuffer = useOfficeStore((s) =>
    activeThread ? s.ptyBuffers[activeThread.id] || '' : '',
  );
  const exitNowMs = useSharedSecondClock(
    activeThread?.exitConfirmation?.state === 'unconfirmed',
  );
  const [copiedExitPath, setCopiedExitPath] = useState(false);

  const isSupervisorStreamSelected =
    (selectedThreadId === SUPERVISOR_STREAM_THREAD_ID && (hasSupervisorStream || threads.length === 0)) ||
    (!activeThread && hasSupervisorStream);

  useEffect(() => {
    setInterveneOpen(false);
    setInterveneText('');
    setQuickInjectText('');
  }, [activeThread?.id, isSupervisorStreamSelected]);

  if (isSupervisorStreamSelected) {
    const supLines = supervisorBuffer ? supervisorBuffer.split(/\r?\n/).filter(Boolean).length : 0;
    const supName = supervisorAgent?.displayName || '主控';
    return (
      <div className="h-full flex flex-col overflow-hidden">
        <div className="shrink-0 border-b border-ao-hairline px-4 py-2">
          <div className="flex items-center justify-between gap-2">
            <div className="flex items-center gap-2 min-w-0 flex-1">
              <span
                className={`w-2 h-2 rounded-full shrink-0 ${
                  supervisorStreaming ? 'bg-amber-500 animate-pulse' : 'bg-emerald-500'
                }`}
              />
              {threads.length > 0 ? (
                <select
                  aria-label="切换监视线程"
                  value={SUPERVISOR_STREAM_THREAD_ID}
                  onChange={(e) => selectThread(e.target.value, true, false)}
                  className="min-w-0 max-w-[260px] bg-transparent text-ao-body font-medium text-ao-primary outline-none cursor-pointer truncate"
                >
                  <option value={SUPERVISOR_STREAM_THREAD_ID} className="bg-ao-surface text-ao-primary">
                    👑 {supName} · 实时输出流
                  </option>
                  {threads.map((t) => (
                    <option key={t.id} value={t.id} className="bg-ao-surface text-ao-primary">
                      {t.title} ({t.agentName})
                    </option>
                  ))}
                </select>
              ) : (
                <div className="flex items-center gap-1 min-w-0">
                  <Crown className="w-3 h-3 text-ao-muted shrink-0" />
                  <span className="text-ao-body font-medium text-ao-primary truncate">
                    {supName} · 实时输出流
                  </span>
                </div>
              )}
            </div>

            <button
              type="button"
              aria-label="折叠监视停靠栏"
              onClick={() => setInspectorOpen(false)}
              title="折叠监视停靠栏 (Esc)"
              className="h-6 w-6 flex items-center justify-center rounded-md text-ao-muted hover:text-ao-primary shrink-0 cursor-pointer ao-btn-quiet"
            >
              <PanelRightClose className="w-3.5 h-3.5" />
            </button>
          </div>
        </div>

        <InspectorTabStrip tabs={twoTabs} keys={TWO_TABS} active={twoTabActive} />

        <div {...twoTabs.panel()} className="flex-1 min-h-0 flex flex-col">
        {activeTab === 'receipt' ? (
          <CodeWorktreeView
            sessionId={activeSession?.id}
            workspacePath={activeSession?.workspacePath || workspacePath}
          />
        ) : (
          <div className="flex-1 min-h-0 flex flex-col">
            <div
              data-testid="terminal-live-status"
              className="shrink-0 px-4 py-1 bg-ao-rail border-b border-ao-hairline flex items-center justify-between gap-2 text-ao-caption text-ao-muted font-mono-tabular"
            >
              <div className="flex items-center gap-2 min-w-0">
                <span
                  className={`w-1.5 h-1.5 rounded-full shrink-0 ${
                    supervisorStreaming ? 'bg-emerald-500 animate-pulse' : 'bg-emerald-500'
                  }`}
                />
                <span className={supervisorStreaming ? 'text-emerald-500 font-medium shrink-0' : 'shrink-0'}>
                  {supervisorStreaming ? '主控流式输出传输中' : '主控流式输出完成'}
                </span>
                <span className="text-ao-muted shrink-0">· {supLines} 行</span>
              </div>
            </div>
            <div className="flex-1 min-h-0">
              <LiveTerminalView
                threadId={SUPERVISOR_STREAM_THREAD_ID}
                agentName={supName}
                logSnapshot={supervisorBuffer}
              />
            </div>
          </div>
        )}
        </div>
      </div>
    );
  }

  if (!activeThread) {
    return (
      <div className="h-full flex flex-col select-none">
        <div className="h-[46px] px-4 border-b border-ao-hairline flex items-center justify-between">
          <span className="text-ao-body font-medium text-ao-primary">{UI_TERMS.processDrawerTitle}</span>
          <button
            type="button"
            aria-label="折叠监视停靠栏"
            onClick={() => setInspectorOpen(false)}
            className="h-6 w-6 flex items-center justify-center rounded-md text-ao-muted hover:text-ao-primary cursor-pointer ao-btn-quiet"
          >
            <PanelRightClose className="w-3.5 h-3.5" />
          </button>
        </div>

        <InspectorTabStrip tabs={twoTabs} keys={TWO_TABS} active={twoTabActive} />

        <div {...twoTabs.panel()} className="flex-1 min-h-0 flex flex-col">
        {activeTab === 'receipt' ? (
          <CodeWorktreeView
            sessionId={activeSession?.id}
            workspacePath={activeSession?.workspacePath || workspacePath}
          />
        ) : (
          <div className="flex-1 flex flex-col items-center justify-center p-5 text-center">
            <TerminalIcon className="w-5 h-5 text-ao-muted mb-2" />
            <p className="text-ao-body text-ao-primary font-medium">暂无正在运行的输出</p>
            <p className="text-ao-body text-ao-muted mt-1 max-w-[260px]">
              在{UI_TERMS.conversationArea}下达任务后，这里会实时显示执行输出；也可切到上方「{UI_TERMS.processTabFiles}」浏览当前项目代码。
            </p>
          </div>
        )}
        </div>
      </div>
    );
  }

  const meta = getThreadStatusMeta(activeThread.status);
  const exitView = describeExitConfirmation(activeThread.exitConfirmation, exitNowMs);
  const activeAgentObj = agents.find((a) => a.id === activeThread.agentId);
  const activeQuota = resolveAgentQuota({
    agent: activeAgentObj,
    thread: activeThread,
    providers,
    customAgents,
    threads,
    ptyBuffers: activeThreadBuffer ? { [activeThread.id]: activeThreadBuffer } : {},
  });
  const isRunning =
    activeThread.status === 'RUNNING' ||
    activeThread.status === 'DISPATCHING' ||
    activeThread.status === 'REVIEWING' ||
    activeThread.status === 'REWORKING';
  const activeUsedTokens = activeThread.usedTokens ?? activeQuota.usedTokens ?? 0;
  const activeUsageTone = getUsageVisualTone(activeUsedTokens, isRunning);
  const activeUsedText = formatUsedTokensLabel(activeUsedTokens);
  const cliTheme = getCliTheme(
    activeThread.agentId || activeThread.agentName,
    activeAgentObj?.kind,
  );
  const receipt = activeThread.receipt;

  const handleInterveneSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!interveneText.trim()) return;
    await interveneThread(activeThread.id, {
      action: 'input',
      input: interveneText.trim(),
    });
    setInterveneText('');
    setInterveneOpen(false);
  };

  return (
    <div className="h-full flex flex-col overflow-hidden">
      {/* 抽屉顶栏：线程标题/切换 + 控制微按钮 + 关闭 */}
      <div className="shrink-0 border-b border-ao-hairline px-4 py-2">
        <div className="flex items-center justify-between gap-2">
          <div className="flex items-center gap-2 min-w-0 flex-1">
            <span
              className="w-2 h-2 rounded-full shrink-0"
              style={{ backgroundColor: meta.color }}
            />
            {threads.length > 1 || hasSupervisorStream ? (
              <select
                aria-label="切换监视线程"
                value={activeThread.id}
                onChange={(e) => selectThread(e.target.value, true, false)}
                className="min-w-0 max-w-[240px] bg-transparent text-ao-body font-medium text-ao-primary outline-none cursor-pointer truncate"
              >
                {hasSupervisorStream && (
                  <option value={SUPERVISOR_STREAM_THREAD_ID} className="bg-ao-surface text-ao-primary">
                    👑 {supervisorAgent?.displayName || '主控'} · 实时输出流
                  </option>
                )}
                {threads.map((t) => (
                  <option key={t.id} value={t.id} className="bg-ao-surface text-ao-primary">
                    {t.title} ({t.agentName})
                  </option>
                ))}
              </select>
            ) : (
              <span className="text-ao-body font-medium text-ao-primary truncate">
                {activeThread.title}
              </span>
            )}
          </div>

          <button
            type="button"
            aria-label="折叠监视停靠栏"
            onClick={() => setInspectorOpen(false)}
            title="折叠监视停靠栏 (Esc)"
            className="h-6 w-6 flex items-center justify-center rounded-md text-ao-muted hover:text-ao-primary shrink-0 cursor-pointer ao-btn-quiet"
          >
            <PanelRightClose className="w-3.5 h-3.5" />
          </button>
        </div>

        {/* 次行：Agent 状态信息 + 思考强度 + 人工干预按钮组 */}
        <div className="mt-2 flex flex-wrap items-center justify-between gap-x-2 gap-y-1">
          <div className="flex flex-wrap items-center gap-1 text-ao-caption min-w-0">
            <span
              className="inline-flex items-center gap-1 px-1 py-0.5 rounded border font-mono-tabular whitespace-nowrap shrink-0"
              style={{
                color: cliTheme.brandColor,
                backgroundColor: cliTheme.softBg,
                borderColor: cliTheme.borderTint,
              }}
            >
              <CliBrandIcon
                agentIdOrName={activeThread.agentId || activeThread.agentName}
                kind={activeAgentObj?.kind}
                size={11}
              />
              <span>{activeThread.agentName}</span>
            </span>
            <span className="font-medium whitespace-nowrap shrink-0" style={{ color: meta.color }}>
              {meta.label}
            </span>
            <span className="text-ao-muted font-mono-tabular whitespace-nowrap shrink-0">
              #{activeThread.attempt}/{activeThread.maxAttempts}
            </span>
            <span
              data-testid="inspector-model-quota"
              title={`当前模型：${activeQuota.modelId} · 已用 ${activeUsedText} · 输入 ${formatTokenCount(
                activeThread.promptTokens ?? activeQuota.promptTokens ?? 0,
              )} / 输出 ${formatTokenCount(
                activeThread.completionTokens ?? activeQuota.completionTokens ?? 0,
              )}`}
              className="inline-flex items-center gap-1 px-1 py-0.5 rounded bg-ao-elevated border border-ao-hairline text-ao-caption font-mono-tabular min-w-0 max-w-[196px]"
            >
              <Cpu className="w-2 h-2 text-ao-accent shrink-0" />
              <span className="text-ao-primary truncate">
                {formatShortModelName(activeQuota.modelId)}
              </span>
              <span className="text-ao-muted shrink-0">·</span>
              <span className="shrink-0 font-medium whitespace-nowrap" style={{ color: activeUsageTone.color }}>
                已用 {activeUsedText}
              </span>
            </span>
            {(activeThread.thinkingLevel ?? activeQuota.thinkingLevel) && (
              <ThinkingLevelBadge
                level={(activeThread.thinkingLevel ?? activeQuota.thinkingLevel)!}
                compact
                reason={activeThread.thinkingReason}
                testId="inspector-thinking-badge"
              />
            )}
            {activeThread.routeStage && (
              <RouteStageBadge
                stage={activeThread.routeStage}
                modelId={activeThread.modelId}
                reason={activeThread.routeReason}
                fallbackTrail={activeThread.fallbackTrail}
                compact
                testId="inspector-route-badge"
              />
            )}
          </div>

          <div className="flex items-center gap-1 shrink-0">
            {isRunning ? (
              <button
                type="button"
                onClick={() => void interveneThread(activeThread.id, { action: 'pause' })}
                className="h-6 px-2 rounded-md text-ao-caption text-ao-secondary hover:text-ao-primary flex items-center gap-1 cursor-pointer ao-btn"
              >
                <Pause className="w-2.5 h-2.5" />
                <span>暂停</span>
              </button>
            ) : (
              <button
                type="button"
                onClick={() =>
                  activeThread.status === 'PENDING'
                    ? void interveneThread(activeThread.id, {action:'resume'})
                    : replanFromRun(activeThread.runId, activeThread.title)
                }
                className="h-6 px-2 rounded-md text-ao-caption text-ao-secondary hover:text-ao-primary flex items-center gap-1 cursor-pointer ao-btn"
              >
                {activeThread.status === 'PENDING' ? (
                  <>
                    <Play className="w-2.5 h-2.5" />
                    <span>恢复</span>
                  </>
                ) : (
                  <>
                    <RotateCcw className="w-2.5 h-2.5" />
                    <span>重新规划</span>
                  </>
                )}
              </button>
            )}

            <button
              type="button"
              onClick={() => setInterveneOpen((v) => !v)}
              className={`h-6 px-2 rounded-md border text-ao-caption flex items-center gap-1 transition-colors cursor-pointer ${
                interveneOpen
                  ? 'bg-amber-500/15 border-amber-500/40 text-amber-700 dark:text-amber-300'
                  : 'bg-ao-elevated hover:bg-ao-active border-ao-hairline text-ao-secondary hover:text-ao-primary'
              }`}
            >
              <MessageSquarePlus className="w-2.5 h-2.5" />
              <span>纠偏</span>
            </button>

            {isRunning && (
              <button
                type="button"
                aria-label="中止当前线程"
                onClick={() => void interveneThread(activeThread.id, { action: 'abort' })}
                title="中止当前线程"
                className="h-6 px-1 rounded-md bg-red-500/10 hover:bg-red-500/20 border border-red-500/30 text-red-600 dark:text-red-400 flex items-center cursor-pointer"
              >
                <Square className="w-2 h-2 fill-current" />
              </button>
            )}
          </div>
        </div>

        {/* 退出确认 / 工作区已隔离提示 */}
        {exitView && (
          <div
            data-testid="inspector-exit-confirmation"
            data-exit-state={exitView.state}
            className={`mt-2 rounded-lg border px-2.5 py-2 space-y-1 text-ao-caption leading-snug ${
              exitView.tone === 'warning'
                ? 'bg-amber-500/10 border-amber-500/35 text-amber-800 dark:text-amber-200'
                : 'bg-red-500/10 border-red-500/35 text-red-800 dark:text-red-200'
            }`}
          >
            <div className="flex items-start gap-1.5 min-w-0">
              {exitView.tone === 'warning' ? (
                <AlertTriangle className="w-3.5 h-3.5 shrink-0 mt-0.5" aria-hidden="true" />
              ) : (
                <ShieldAlert className="w-3.5 h-3.5 shrink-0 mt-0.5" aria-hidden="true" />
              )}
              <span className="font-medium break-words min-w-0">
                <span role={exitView.liveRole} aria-live={exitView.ariaLive}>
                  {exitView.announcement}
                </span>
                {exitView.countdownText && (
                  <span
                    aria-hidden="true"
                    className="ml-1.5 font-mono-tabular whitespace-nowrap opacity-90"
                  >
                    （{exitView.countdownText}）
                  </span>
                )}
              </span>
            </div>
            {exitView.pidsLine && (
              <p className="text-ao-secondary font-mono-tabular break-words">{exitView.pidsLine}</p>
            )}
            {exitView.outsidersLine && (
              <p className="text-ao-secondary break-words">{exitView.outsidersLine}</p>
            )}
            {exitView.quarantinedPath && (
              <div className="flex items-start justify-between gap-2 pt-1 border-t border-ao-hairline min-w-0">
                <span
                  title={exitView.quarantinedPath}
                  className="font-mono-tabular text-ao-primary break-all min-w-0 flex-1 select-text"
                >
                  隔离路径：{exitView.quarantinedPath}
                </span>
                <button
                  type="button"
                  aria-label="复制隔离路径"
                  onClick={() => {
                    if (!exitView.quarantinedPath) return;
                    void navigator.clipboard?.writeText(exitView.quarantinedPath).then(() => {
                      setCopiedExitPath(true);
                      window.setTimeout(() => setCopiedExitPath(false), 1600);
                    });
                  }}
                  className="shrink-0 h-5 px-1.5 rounded bg-ao-surface border border-ao-hairline text-ao-secondary hover:text-ao-primary inline-flex items-center gap-0.5 cursor-pointer"
                >
                  {copiedExitPath ? (
                    <Check className="w-2.5 h-2.5 text-emerald-600 dark:text-emerald-400" aria-hidden="true" />
                  ) : (
                    <Copy className="w-2.5 h-2.5" aria-hidden="true" />
                  )}
                  <span>{copiedExitPath ? '已复制' : '复制路径'}</span>
                </button>
                <span className="sr-only" role="status">
                  {copiedExitPath ? '已复制隔离路径' : ''}
                </span>
              </div>
            )}
          </div>
        )}

        {/* 行内纠偏插话输入框 */}
        <AnimatePresence>
          {interveneOpen && (
            <motion.form
              initial={{ height: 0, opacity: 0 }}
              animate={{ height: 'auto', opacity: 1 }}
              exit={{ height: 0, opacity: 0 }}
              transition={MOTION_BASE}
              onSubmit={handleInterveneSubmit}
              className="mt-2 pt-2 border-t border-ao-hairline flex items-center gap-1 overflow-hidden"
            >
              <input
                type="text"
                value={interveneText}
                onChange={(e) => setInterveneText(e.target.value)}
                placeholder="输入纠偏说明，直接发给这位成员…"
                className="flex-1 h-6 px-2 rounded-md bg-ao-canvas border border-ao-strong focus:border-amber-500/60 outline-none text-ao-body text-ao-primary"
                autoFocus
              />
              <button
                type="submit"
                disabled={!interveneText.trim()}
                className="h-6 px-2 rounded-md bg-amber-500/20 border border-amber-500/40 text-amber-700 dark:text-amber-300 text-ao-caption font-medium disabled:opacity-40 cursor-pointer"
              >
                注入
              </button>
            </motion.form>
          )}
        </AnimatePresence>
      </div>

      {/* 三段式清爽 Tab 导航：实时终端 | 代码工作树 | 任务指令 */}
      <InspectorTabStrip
        tabs={threeTabs}
        keys={THREE_TABS}
        active={activeTab}
        badge={(id) => id === 'receipt' && receipt && (
                <span
                  className="px-1  rounded text-ao-caption font-mono-tabular bg-ao-elevated border border-ao-hairline"
                  style={{
                    color: receipt.status === 'PASSED' ? '#10B981' : '#F59E0B',
                  }}
                >
                  {receipt.filesChanged}
                </span>
              )}
      />

      {/* Tab 内容区 */}
      <div {...threeTabs.panel()} className="flex-1 min-h-0 overflow-hidden flex flex-col">
        {activeTab === 'terminal' && (() => {
          const liveBuffer = activeThreadBuffer || activeThread.logSnapshot || '';
          const lineCount = liveBuffer ? liveBuffer.split(/\r?\n/).filter(Boolean).length : 0;
          return (
            <div className="flex-1 min-h-0 flex flex-col">
              <div
                data-testid="terminal-live-status"
                className="shrink-0 px-4 py-1 bg-ao-rail border-b border-ao-hairline flex items-center justify-between gap-2 text-ao-caption text-ao-muted font-mono-tabular"
              >
                <div className="flex items-center gap-2 min-w-0">
                  <span
                    className={`w-1.5 h-1.5 rounded-full shrink-0 ${
                      isRunning
                        ? 'bg-emerald-500 animate-pulse'
                        : activeThread.status === 'FAILED'
                          ? 'bg-red-500'
                          : 'bg-emerald-500'
                    }`}
                  />
                  <span className={isRunning ? 'text-emerald-500 font-medium shrink-0' : 'shrink-0'}>
                    {isRunning
                      ? '实时输出传输中'
                      : activeThread.status === 'FAILED'
                        ? '执行异常结束'
                        : '执行完成'}
                  </span>
                  <span className="text-ao-muted shrink-0">· {lineCount} 行</span>
                  <span className="truncate hidden sm:inline">
                    {activeThread.worktreePath || 'worktree: default'}
                  </span>
                </div>
                {receipt && (
                  <button
                    type="button"
                    onClick={() => setInspectorTab('receipt')}
                    className="text-emerald-600 dark:text-emerald-400 hover:underline shrink-0 ml-2 cursor-pointer"
                  >
                    查看代码改动 →
                  </button>
                )}
              </div>
              <div className="flex-1 min-h-0">
                <LiveTerminalView
                  threadId={activeThread.id}
                  agentName={activeThread.agentName}
                  logSnapshot={activeThread.logSnapshot}
                />
              </div>

            {/* 常驻精密 PTY 快捷纠偏注入栏 */}
            <form
              data-testid="terminal-quick-inject-form"
              onSubmit={async (e) => {
                e.preventDefault();
                if (!quickInjectText.trim()) return;
                await interveneThread(activeThread.id, {
                  action: 'input',
                  input: quickInjectText.trim(),
                });
                setQuickInjectText('');
              }}
              className="shrink-0 px-3 py-2 bg-ao-surface border-t border-ao-hairline flex items-center gap-2"
            >
              <input
                type="text"
                data-testid="terminal-quick-inject-input"
                value={quickInjectText}
                onChange={(e) => setQuickInjectText(e.target.value)}
                placeholder={`输入纠偏指令，直接注入 ${activeThread.agentName} PTY 上下文...`}
                className="flex-1 h-7 px-2 rounded-md bg-ao-canvas border border-ao-hairline focus:border-ao-accent outline-none text-ao-caption text-ao-primary placeholder:text-ao-muted"
              />
              <button
                type="submit"
                data-testid="terminal-quick-inject-submit"
                disabled={!quickInjectText.trim()}
                className="h-7 px-3 rounded-md bg-ao-elevated hover:bg-ao-active border border-ao-accent text-ao-accent text-ao-caption font-medium transition-colors disabled:opacity-40 cursor-pointer shrink-0"
              >
                注入
              </button>
            </form>
          </div>
          );
        })()}

        {activeTab === 'spec' && (
          <div className="flex-1 overflow-y-auto p-4 space-y-4">
            {activeThread.reworkReason && (
              <div className="px-3 py-2 rounded-md bg-red-500/10 border border-red-500/25 text-ao-body text-red-700 dark:text-red-300 flex items-start gap-2">
                <AlertTriangle className="w-3.5 h-3.5 shrink-0 mt-0.5" />
                <span>{endedByUser(activeThread) ? '你中止了这个任务。' : `返工原因：${activeThread.reworkReason}`}</span>
              </div>
            )}

            <div>
              <div className="text-ao-caption font-mono-tabular uppercase tracking-wider text-ao-muted mb-2">
                Execution Spec
              </div>
              <div className="p-3 rounded-lg bg-ao-canvas border border-ao-hairline text-ao-body text-ao-primary leading-relaxed whitespace-pre-wrap break-words">
                {activeThread.executionSpec || '（无附加规范文本）'}
              </div>
            </div>

            {activeThread.targetFiles.length > 0 && (
              <div>
                <div className="text-ao-caption font-mono-tabular uppercase tracking-wider text-ao-muted mb-2">
                  Target Files
                </div>
                <div className="flex flex-wrap gap-1">
                  {activeThread.targetFiles.map((file) => (
                    <span
                      key={file}
                      className="inline-flex items-center gap-1 px-2 py-1 rounded bg-ao-canvas border border-ao-hairline text-ao-caption text-ao-secondary font-mono-tabular"
                    >
                      <FileCode2 className="w-3 h-3 text-ao-muted" />
                      {file}
                    </span>
                  ))}
                </div>
              </div>
            )}

            {activeThread.attachments.length > 0 && (
              <div>
                <div className="text-ao-caption font-mono-tabular uppercase tracking-wider text-ao-muted mb-2">
                  Attachments
                </div>
                <div className="flex flex-wrap gap-1">
                  {activeThread.attachments.map((att) => (
                    <button
                      key={att.id}
                      type="button"
                      onClick={() => setPreviewAttachment(att)}
                      className="inline-flex items-center gap-1 px-2 py-1 rounded-md text-ao-caption text-ao-primary cursor-pointer ao-btn"
                    >
                      {att.kind === 'image' ? (
                        <ImageIcon className="w-3 h-3 text-ao-muted" />
                      ) : (
                        <FileText className="w-3 h-3 text-ao-muted" />
                      )}
                      <span>{att.originalName}</span>
                    </button>
                  ))}
                </div>
              </div>
            )}
          </div>
        )}

        {activeTab === 'receipt' && (
          <CodeWorktreeView
            thread={activeThread}
            receipt={receipt}
            sessionId={activeThread.sessionId}
            workspacePath={activeSession?.workspacePath || workspacePath}
          />
        )}
      </div>
    </div>
  );
};
