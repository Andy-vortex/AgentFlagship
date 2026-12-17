import { useEffect, useRef } from 'react';
import { ChevronRight, FolderGit2, LayoutGrid, X } from 'lucide-react';
import type { ProjectCard } from '@agent-office/shared';
import { useOfficeStore } from '../store/useOfficeStore';
import { useWorkbench, updateBoard } from '../store/workbench';

export async function openProject(path: string) {
  const store = useOfficeStore.getState();
  const project = useWorkbench.getState().board?.projects.find(p => p.path === path);
  const found = project?.lastSessionId ?? store.sessions.find(s => s.workspacePath === path)?.id;
  if (found) {
    if (found !== store.activeSession?.id) await store.switchSession(found);
  } else {
    await store.createSession({ workspacePath: path, title: (path.split(/[\/]/).filter(Boolean).pop() || path) + ' · 协同会话' });
  }
}

function Usage({ usage: u }: { usage: ProjectCard['usage'] }) {
  const amounts = Object.entries(u.amounts).map(([key,value]) => key + ' ' + value.toFixed(5));
  const notes = [u.estimated && u.estimated + ' 次含估算', u.missing && u.missing + ' 次缺数据',
    u.unpriced && u.unpriced + ' 次未定价', u.runsWithoutUsage && u.runsWithoutUsage + ' 轮未上报'].filter(Boolean);
  return <p className="text-ao-body text-ao-muted break-words" data-testid="project-usage">
    {u.calls ? u.calls + ' 次调用 · 已记录 ' + (u.input + u.output).toLocaleString() + ' tokens' : '暂无用量记录'}
    {amounts.length > 0 && ' · 已定价部分 ' + amounts.join(' / ')}{notes.length > 0 && ' · ' + notes.join(' · ')}
  </p>;
}
const name = (path: string) => path.split(/[\/]/).filter(Boolean).pop() || path;
const attention = (p: ProjectCard) => p.approvals.length + p.merges.length;
function label(path: string, paths: string[]) {
  const parts = path.split('/');
  for (let n = 1; n < parts.length; n++) {
    const suffix = parts.slice(-n).join('/');
    if (!paths.some(other => other !== path && other.split('/').slice(-n).join('/') === suffix)) return suffix;
  }
  return path;
}

export function ProjectWorkbench() {
  const dialog = useRef<HTMLDialogElement>(null);
  const current = useRef<HTMLButtonElement>(null);
  const { board, error } = useWorkbench();
  const active = useOfficeStore(s => s.activeSession);
  const sessions = useOfficeStore(s => s.sessions);
  const switchSession = useOfficeStore(s => s.switchSession);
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
  const title = (id: string) => sessions.find(s => s.id === id)?.title || '打开会话';
  const go = (sessionId: string, run?: string, plan?: string) => {
    dialog.current?.close();
    void switchSession(sessionId, run, plan);
  };
  if (!board && !error) return null;
  return <nav data-testid="project-workbench" aria-label="项目工作台" className="shrink-0 flex items-center gap-2 px-3 py-1 border-b border-ao-hairline bg-ao-surface text-ao-body">
    <button type="button" data-testid="project-overview" onClick={() => { dialog.current?.showModal(); void updateBoard(); }}
      className="inline-flex items-center gap-1.5 rounded-md px-2 py-1.5 bg-ao-hover text-ao-primary hover:text-sky-600 shrink-0">
      <LayoutGrid className="w-3.5 h-3.5"/>项目总览
      {(pending + merges > 0 || error) && <span className="font-mono-tabular text-amber-600 dark:text-amber-400">{error ? '!' : pending + merges}</span>}
    </button>
    <div className="min-w-0 flex-1 flex items-center gap-1 overflow-x-auto" aria-label="驻留项目">
      {tabs.map(path => {
        const p = projects.find(item => item.path === path);
        if (!p) return null;
        const selected = active?.workspacePath === path;
        return <div key={path} className={'flex items-center shrink-0 rounded-md ' + (selected ? 'bg-sky-500/10 text-sky-700 dark:text-sky-300' : 'text-ao-secondary hover:bg-ao-hover')}>
          <button type="button" title={path} aria-pressed={selected} ref={selected ? current : undefined} data-testid="project-tab"
            className="flex items-center gap-1.5 px-2 py-1.5" onClick={() => { if (!selected) go(p.lastSessionId); }}>
            {p.activeRuns > 0 ? <span className="text-emerald-600 dark:text-emerald-400">运行 {p.activeRuns}</span> : <FolderGit2 className="w-3.5 h-3.5"/>}
            <span className="max-w-48 truncate">{label(path, paths)}</span>
            {attention(p) > 0 && <span className="text-amber-600 dark:text-amber-400">{attention(p)}</span>}
          </button>
          {!selected && <button type="button" title="收起标签，任务继续运行" aria-label={'收起 ' + label(path, paths)} className="p-1 mr-1 rounded hover:bg-ao-hairline"
            onClick={() => void updateBoard({type:'close',path})}><X className="w-3.5 h-3.5"/></button>}
        </div>;
      })}
    </div>
    <dialog ref={dialog} data-testid="project-dialog" aria-label="跨项目总览" className="m-auto w-[660px] max-w-[94vw] max-h-[82vh] p-0 rounded-xl border border-ao-hairline bg-ao-surface text-ao-primary shadow-xl backdrop:bg-slate-950/35">
      <header className="sticky top-0 z-10 bg-ao-surface px-5 py-4 border-b border-ao-hairline flex items-center justify-between gap-3">
        <div><h2 className="font-semibold text-ao-heading">项目总览</h2>
          <p className="mt-1 text-ao-secondary">{tabs.length} 个驻留 · {pending} 待确认 · {merges} 待合入</p></div>
        <button type="button" onClick={() => dialog.current?.close()} className="p-2 rounded-md hover:bg-ao-hover" aria-label="关闭总览"><X className="w-4 h-4"/></button>
      </header>
      {error && <button type="button" className="text-amber-600 p-4" onClick={() => void updateBoard()}>总览可能已过期：{error} · 重试</button>}
      <div className="divide-y divide-ao-hairline">
        {[...projects].sort((a,b) => attention(b) - attention(a)).map(p => <article data-testid="project-card" key={p.path} className="p-5 space-y-2">
          <button type="button" className="flex w-full items-center gap-2 text-left hover:text-sky-600" onClick={() => go(p.lastSessionId)}>
            <FolderGit2 className="w-4 h-4 shrink-0"/><strong className="text-ao-title truncate">{name(p.path)}</strong>
            <span className="shrink-0 text-ao-muted">{p.path === active?.workspacePath ? '当前' : tabs.includes(p.path) ? '驻留' : '打开'} · {p.sessions} 会话</span>
            <ChevronRight className="ml-auto w-4 h-4 shrink-0"/>
          </button>
          <p className="text-ao-secondary break-all select-text">{p.path}</p>
          <p className="text-ao-secondary">{p.activeRuns} 轮运行中 · 已回传 {p.returned}/{p.tasks} 项任务</p>
          <Usage usage={p.usage}/>
          {p.pluginUsage && p.pluginUsage.calls + p.pluginUsage.denied > 0 &&
            <p className="text-ao-muted text-ao-body">插件 · 调用 {p.pluginUsage.calls} · 失败 {p.pluginUsage.failures} · 拒绝 {p.pluginUsage.denied} · {p.pluginUsage.elapsedMs} ms · 返回 {p.pluginUsage.outputBytes} B</p>}
          {p.approvals.map(item => <button key={item.messageId} type="button" data-testid="open-approval" onClick={() => go(item.sessionId,undefined,item.messageId)}
            className="block text-left truncate w-full p-2 rounded-md bg-amber-500/10 text-amber-700 dark:text-amber-300">待确认 → {title(item.sessionId)} · {item.planId.slice(-8)}</button>)}
          {p.merges.map(item => <button key={item.runId} type="button" data-testid="open-merge" onClick={() => go(item.sessionId,item.runId)}
            className="block text-left truncate w-full p-2 rounded-md bg-sky-500/10 text-sky-700 dark:text-sky-300">待合入 → {title(item.sessionId)} · {item.candidate?.slice(0,8)}</button>)}
        </article>)}
      </div>
      <footer className="px-5 py-3 text-ao-muted border-t border-ao-hairline">收起标签不会停止任务或删除记录。打开待办仅定位原会话，不会自动确认或合入。</footer>
    </dialog>
  </nav>;
}
