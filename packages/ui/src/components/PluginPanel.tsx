import { useCallback, useEffect, useState } from 'react';
import type { PluginCatalog, PluginInfo } from '@agent-office/shared';
import { apiClient } from '../api/client';
import { useOfficeStore } from '../store/useOfficeStore';

import { pluginEvent } from '../store/useEnabledSkills';
export function PluginPanel({sessionId}:{sessionId:string}) {
  const [catalog,setCatalog]=useState<PluginCatalog>();
  const [error,setError]=useState('');
  const [query,setQuery]=useState('');
  const [pending,setPending]=useState<PluginInfo>();
  const [busy,setBusy]=useState(false);
  const [kind,setKind]=useState<'skill'|'mcp'|'log'>('mcp');
  const refresh=useCallback(async()=>{
    setBusy(true);setError('');setPending(undefined);
    try {setCatalog(await apiClient.plugins(sessionId));}
    catch(e){setError(e instanceof Error?e.message:'读取插件失败');}
    finally {setBusy(false);}
  },[sessionId]);
  useEffect(()=>{void refresh();},[refresh]);
  async function toggle(p:PluginInfo) {
    if (busy || useOfficeStore.getState().activeSession?.id!==sessionId) return;
    if (!p.enabled && pending!==p) {setPending(p);return;}
    setBusy(true);setError('');
    try {
      const next=await apiClient.changePlugin(sessionId,{id:p.id,enabled:!p.enabled,revision:p.revision,confirmed:!p.enabled});
      setCatalog(next);window.dispatchEvent(new Event(pluginEvent));
    } catch (e) {setError(e instanceof Error?e.message:'未更新权限，请刷新后核对');}
    finally {setBusy(false);setPending(undefined);}
  }
  const rows=(catalog?.items??[]).filter(i=>i.kind===kind && (i.label+' '+i.permission).toLowerCase().includes(query.trim().toLowerCase()));
  const btn='rounded-md px-2 py-1 border border-ao-hairline hover:bg-ao-hover disabled:opacity-50 text-ao-body';
  return <section data-testid="plugin-panel" className="min-w-0 space-y-3 text-ao-body text-ao-secondary">
    <p className="break-all text-ao-primary">当前项目：{catalog?.workspace ?? '读取中…'}</p>
    <p>默认关闭。权限只对这个项目生效。关闭后拒绝新的调用，不会终止已启动的任务。修改规范正文或作用范围后须重新确认。</p>
    <div className="flex flex-wrap gap-2 items-center">
      {(['mcp','skill','log'] as const).map((k,i)=><button key={k} type="button" aria-pressed={kind===k} onClick={()=>{setKind(k);setPending(undefined);setQuery('');}}
        className={btn+(kind===k?' bg-sky-500/10 text-sky-700 dark:text-sky-300':'')}>{['MCP 工具','Skill 授权','调用回执'][i]}</button>)}
      <button className={btn+' ml-auto'} disabled={busy} type="button" onClick={()=>void refresh()}>刷新清单</button>
    </div>
    {error && <p role="alert" className="text-amber-700 dark:text-amber-300">{error}</p>}
    {kind==='log' ? <>
      <p>本项目最近 100 条 · 只记录调用结果、耗时、返回字节数，不保存参数或输出。不是模型账单。</p>
      {!catalog?.receipts.length && <p>暂无调用记录</p>}
      {catalog?.receipts.map(r=><div className="rounded-md border border-ao-hairline p-2 break-words" key={r.id}>
        {new Date(r.at).toLocaleString()} · {catalog.items.find(i=>i.id===r.pluginId)?.label??r.pluginId} · {{ok:'成功',denied:'拒绝',failed:'失败'}[r.status]} · {r.elapsedMs} ms · {r.outputBytes} B · {r.sessionId}
      </div>)}
    </> : <>
      <input aria-label="搜索插件" placeholder="按名称或权限搜索" className="w-full rounded-md border border-ao-hairline bg-ao-surface px-2 py-2" value={query} onChange={e=>{setPending(undefined);setQuery(e.target.value);}}/>
      {kind==='skill' && <p>规范库管理文件；此处决定本项目能否调用。项目同名文件优先，不能沿用全局授权。</p>}
      {!rows.length && !busy && <p>没有匹配的插件</p>}
      {rows.map(p=><article data-testid="plugin-item" key={p.id} className="space-y-2 rounded-lg border border-ao-hairline bg-ao-surface px-3 py-2">
        <div className="flex items-center gap-2"><strong className="break-all text-ao-primary">{p.label}</strong>
          <span className="shrink-0 text-ao-muted">{p.source==='global'?'规范库':p.source==='workspace'?'项目文件':'内置'}</span>
          <button className={btn+' ml-auto shrink-0'} type="button" disabled={busy || !!p.blocked?.startsWith('源文件')}
            onClick={()=>void toggle(p)}>{p.enabled?'禁用':'启用'}</button>
        </div>
        <p>{p.permission}</p>
        {p.blocked && <p className="text-amber-700 dark:text-amber-300">{p.blocked}</p>}
        <p className="text-ao-muted">调用 {p.calls} · 失败 {p.failures} · 拒绝 {p.denied} · {p.elapsedMs} ms · {p.outputBytes} B</p>
        {pending===p && <div className="p-2 bg-amber-500/10 rounded-md space-y-2" role="alert">
          <p>确认新增权限？{p.permission}。只授权当前项目，不会立即执行。</p>
          <button className={btn} type="button" disabled={busy} onClick={()=>void toggle(p)}>确认授权</button>
          <button className={btn+' ml-2'} type="button" disabled={busy} onClick={()=>setPending(undefined)}>取消</button>
        </div>}
      </article>)}
    </>}
  </section>;
}
