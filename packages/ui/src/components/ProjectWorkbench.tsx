import { useEffect, useRef } from 'react';
import { ChevronRight, Folder, FolderGit2, LayoutGrid, TriangleAlert, X } from 'lucide-react';
import type { ProjectCard } from '@agent-office/shared';
import { useOfficeStore } from '../store/useOfficeStore';
import { useWorkbench, updateBoard } from '../store/workbench';
import { useLocalFolders } from '../localFolder';
import { folderName, projectAt, projectLabel, removalStoppedText } from '../localFolder/model.ts';
import { approvalLabel } from './uiNames.ts';
import { usePressGate } from './world/usePressGate.ts';

function Usage({ usage: u }: { usage: ProjectCard['usage'] }) {
  const amounts = Object.entries(u.amounts).map(([key,value]) => key + ' ' + value.toFixed(5));
  const notes = [u.estimated && u.estimated + ' 次含估算', u.missing && u.missing + ' 次缺数据',
    u.unpriced && u.unpriced + ' 次未定价', u.runsWithoutUsage && u.runsWithoutUsage + ' 轮未上报'].filter(Boolean);
  return <p className="text-ao-body text-ao-muted break-words" data-testid="project-usage">
    {u.calls ? u.calls + ' 次调用 · 已记录 ' + (u.input + u.output).toLocaleString() + ' tokens' : '暂无用量记录'}
    {amounts.length > 0 && ' · 已定价部分 ' + amounts.join(' / ')}{notes.length > 0 && ' · ' + notes.join(' · ')}
  </p>;
}
const attention = (p: ProjectCard) => p.approvals.length + p.merges.length;

/** A Git project, or an ordinary folder whose members work on a copy of it; the words are for the pointer and screen readers. */
function ProjectIcon({ local, className }: { local: boolean; className: string }) {
  const Icon = local ? Folder : FolderGit2;
  return <Icon className={className} data-project-kind={local ? 'local' : 'git'} aria-hidden="true"/>;
}
const LOCAL_HINT = '普通文件夹，成员在另存的一份上改';

export function ProjectWorkbench() {
  const dialog = useRef<HTMLDialogElement>(null);
  const current = useRef<HTMLButtonElement>(null);
  const overview = useRef<HTMLButtonElement>(null);
  // The focus comes back here from the overview, and from a report opened there: the same press does not open it again.
  usePressGate(overview);
  const { board, error } = useWorkbench();
  const active = useOfficeStore(s => s.activeSession);
  const sessions = useOfficeStore(s => s.sessions);
  const switchSession = useOfficeStore(s => s.switchSession);
  const localProjects = useLocalFolders(s => s.projects);
  const showReport = useLocalFolders(s => s.showReport);
  const localAt = (path: string) => projectAt(Object.values(localProjects), path);
  useEffect(() => {
    void updateBoard();
    const sync = () => { if (!document.hidden) void updateBoard(); };
    window.addEventListener('focus', sync);
    return () => window.removeEventListener('focus', sync);
  }, []);
  useEffect(() => { current.current?.scrollIntoView({ block: 'nearest', inline: 'nearest' }); }, [active?.workspacePath, board?.tabs.length]);
  const projects = board?.projects ?? [];
  const paths = projects.map(p => p.path);
  const tabs = board?.tabs ?? [];
  const pending = projects.reduce((n,p) => n + p.approvals.length, 0);
  const merges = projects.reduce((n,p) => n + p.merges.length, 0);
  const unsure = projects.reduce((n,p) => n + p.merges.filter(m => m.unknown).length, 0);
  const title = (id: string) => sessions.find(s => s.id === id)?.title || '打开会话';
  const go = (sessionId: string, run?: string, plan?: string) => {
    dialog.current?.close();
    void switchSession(sessionId, run, plan);
  };
  if (!board && !error) return null;
  return <nav data-testid="project-workbench" aria-label="项目" className="min-w-0 flex-1 flex items-center gap-1 text-ao-body">
    <button ref={overview} type="button" data-testid="project-overview" title="所有项目" aria-label={pending + merges > 0 ? `所有项目，${pending + merges} 件等你处理` : '所有项目'}
      onClick={() => { dialog.current?.showModal(); void updateBoard(); }}
      className="h-7 px-2 rounded-md inline-flex items-center gap-1 text-ao-muted hover:text-ao-primary ao-btn-quiet cursor-pointer shrink-0">
      <LayoutGrid className="w-3.5 h-3.5" aria-hidden="true"/>
      {(pending + merges > 0 || error) && <span className="font-mono-tabular text-amber-600 dark:text-amber-400">{error ? '!' : pending + merges}</span>}
    </button>
    <div className="min-w-0 flex-1 flex items-center gap-1 overflow-x-auto" aria-label="驻留项目">
      {tabs.map(path => {
        const p = projects.find(item => item.path === path);
        if (!p) return null;
        const selected = active?.workspacePath === path;
        const local = Boolean(localAt(path));
        return <div key={path} className={'group h-7 flex items-center shrink-0 rounded-md transition-colors duration-ao-fast ' + (selected ? 'bg-ao-active text-ao-primary' : 'text-ao-muted hover:bg-ao-hover hover:text-ao-primary')}>
          <button type="button" title={local ? path + '\n' + LOCAL_HINT : path} aria-pressed={selected} ref={selected ? current : undefined} data-testid="project-tab"
            className="h-7 flex items-center gap-2 px-2 cursor-pointer" onClick={() => { if (!selected) go(p.lastSessionId); }}>
            {p.activeRuns > 0
              ? <span className="w-1.5 h-1.5 rounded-full bg-ao-accent-dot ao-breathe" aria-label={`${p.activeRuns} 轮进行中`}/>
              : <ProjectIcon local={local} className="w-3.5 h-3.5 opacity-70"/>}
            <span className="max-w-44 truncate">{projectLabel(path, paths)}</span>
            {local && <span className="sr-only">{LOCAL_HINT}</span>}
            {attention(p) > 0 && <span className="text-amber-600 dark:text-amber-400">{attention(p)}</span>}
          </button>
          {!selected && <button type="button" title="收起标签，任务继续运行" aria-label={'收起 ' + projectLabel(path, paths)} className="h-5 w-5 mr-1 rounded flex items-center justify-center hover:bg-ao-hover cursor-pointer opacity-0 group-hover:opacity-100 focus-visible:opacity-100"
            onClick={() => void updateBoard({type:'close',path})}><X className="w-3 h-3"/></button>}
        </div>;
      })}
    </div>
    <dialog ref={dialog} data-testid="project-dialog" aria-label="跨项目总览" className="m-auto w-[660px] max-w-[94vw] max-h-[82vh] p-0 rounded-xl border border-ao-hairline bg-ao-surface text-ao-primary shadow-xl backdrop:bg-slate-950/35">
      <header className="sticky top-0 z-10 bg-ao-surface px-4 py-4 border-b border-ao-hairline flex items-center justify-between gap-3">
        <div><h2 className="font-semibold text-ao-heading">项目总览</h2>
          <p className="mt-1 text-ao-secondary">{tabs.length} 个驻留 · {pending} 待确认 · {merges - unsure} 待合入{unsure > 0 && ` · ${unsure} 没能核对`}</p></div>
        <button type="button" onClick={() => dialog.current?.close()} className="p-2 rounded-md hover:bg-ao-hover" aria-label="关闭总览"><X className="w-3.5 h-3.5"/></button>
      </header>
      {error && <button type="button" className="text-amber-600 p-4" onClick={() => void updateBoard()}>总览可能已过期：{error} · 重试</button>}
      <div className="divide-y divide-ao-hairline">
        {[...projects].sort((a,b) => attention(b) - attention(a)).map(p => { const local = localAt(p.path); return <article data-testid="project-card" key={p.path} className="p-4 space-y-2">
          <button type="button" className="flex w-full items-center gap-2 text-left hover:text-sky-600" onClick={() => go(p.lastSessionId)}>
            <ProjectIcon local={Boolean(local)} className="w-3.5 h-3.5 shrink-0"/><strong className="text-ao-title truncate">{folderName(p.path)}</strong>
            <span className="shrink-0 text-ao-muted">{p.path === active?.workspacePath ? '当前' : tabs.includes(p.path) ? '驻留' : '打开'} · {p.sessions} 会话</span>
            <ChevronRight className="ml-auto w-3.5 h-3.5 shrink-0"/>
          </button>
          <p className="text-ao-secondary break-all select-text">{p.path}</p>
          {local && <p className="text-ao-secondary">{LOCAL_HINT} · <button type="button" data-testid="open-local-report" className="underline underline-offset-2 hover:text-ao-primary cursor-pointer"
            onClick={() => { dialog.current?.close(); void showReport(local); }}>查看导入情况</button></p>}
          {local && removalStoppedText(local) && <p data-testid="project-removal-stopped" className="flex items-start gap-1.5 text-ao-primary">
            <TriangleAlert className="mt-0.5 w-3.5 h-3.5 shrink-0" aria-hidden="true"/><span>{removalStoppedText(local)}。点「查看导入情况」接着处理。</span></p>}
          <p className="text-ao-secondary">{p.activeRuns} 轮进行中 · 已回传 {p.returned}/{p.tasks} 项任务</p>
          <Usage usage={p.usage}/>
          {p.pluginUsage && p.pluginUsage.calls + p.pluginUsage.denied > 0 &&
            <p className="text-ao-muted text-ao-body">插件 · 调用 {p.pluginUsage.calls} · 失败 {p.pluginUsage.failures} · 拒绝 {p.pluginUsage.denied} · {p.pluginUsage.elapsedMs} ms · 返回 {p.pluginUsage.outputBytes} B</p>}
          {p.approvals.map(item => <button key={item.messageId} type="button" data-testid="open-approval" onClick={() => go(item.sessionId,undefined,item.messageId)}
            className="block text-left truncate w-full p-2 rounded-md bg-amber-500/10 text-amber-700 dark:text-amber-300">{approvalLabel(item, title(item.sessionId))}</button>)}
          {p.merges.map(item => <button key={item.runId} type="button" data-testid="open-merge" onClick={() => go(item.sessionId,item.runId)}
            className="block text-left truncate w-full p-2 rounded-md bg-sky-500/10 text-sky-700 dark:text-sky-300">{item.unknown ? '没能核对有没有合入' : '待合入'} → {title(item.sessionId)} · {item.candidate?.slice(0,8)}</button>)}
        </article>; })}
      </div>
      <footer className="px-4 py-3 text-ao-muted border-t border-ao-hairline">收起标签不会停止任务或删除记录。打开待办仅定位原会话，不会自动确认或合入。</footer>
    </dialog>
  </nav>;
}
