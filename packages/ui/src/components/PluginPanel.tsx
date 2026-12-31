import { useCallback, useEffect, useState } from 'react';
import type { PluginCatalog, PluginInfo } from '@agent-office/shared';
import { apiClient } from '../api/client';
import { describeFailure } from '../api/errors';
import { useOfficeStore } from '../store/useOfficeStore';
import { pluginEvent } from '../store/useEnabledSkills';
import { GUARD_COOLING_CLASS, GuardLabel } from './GuardLabel';
import { oneClickPerBurst } from './oneClick.ts';
import { agreesTo, useGuardCooling, whyNot } from './pressOrigin.ts';
import { useSecondPress } from './secondPress.ts';

const pluginShowing = (p: PluginInfo) => JSON.stringify([p.id, p.revision, p.permission]);

export function PluginPanel({sessionId}:{sessionId:string}) {
  const [catalog,setCatalog]=useState<PluginCatalog>();
  const [error,setError]=useState('');
  const [query,setQuery]=useState('');
  const [pending,setPending]=useState<PluginInfo>();
  const [notTaken,setNotTaken]=useState<{id:string;text:string}|null>(null);
  const [busy,setBusy]=useState(false);
  const [kind,setKind]=useState<'skill'|'mcp'|'log'>('mcp');
  const refresh=useCallback(async()=>{
    setBusy(true);setError('');setPending(undefined);setNotTaken(null);
    try {setCatalog(await apiClient.plugins(sessionId));}
    catch(e){
      const f = describeFailure('loadPlugins', e);
      setError(f.unsure ? f.headline.replace('失败：', '没有等到结果：') : f.headline);
    }
    finally {setBusy(false);}
  },[sessionId]);
  useEffect(()=>{void refresh();},[refresh]);
  const rows=(catalog?.items??[]).filter(i=>i.kind===kind && (i.label+' '+i.permission).toLowerCase().includes(query.trim().toLowerCase()));
  const onChanged=useCallback((p:PluginInfo)=>setNotTaken({id:p.id,text:whyNot('changed','没有授权','权限说明','确认授权')}),[]);
  const second=useSecondPress<PluginInfo>(rows.map(pluginShowing),onChanged);
  const confirmName=pending ? `plugin ${pending.id} ${pending.revision}` : '';
  const confirmCooling=useGuardCooling(confirmName);
  async function toggle(p:PluginInfo) {
    if (busy || useOfficeStore.getState().activeSession?.id!==sessionId) return;
    if (!p.enabled && pending!==p) {setPending(p);setNotTaken(null);return;}
    setBusy(true);setError('');setNotTaken(null);
    try {
      const next=await apiClient.changePlugin(sessionId,{id:p.id,enabled:!p.enabled,revision:p.revision,confirmed:!p.enabled});
      setCatalog(next);window.dispatchEvent(new Event(pluginEvent));
    } catch (e) {
      const f = describeFailure('updatePlugin', e);
      setError(f.unsure ? `${f.headline.replace('失败：', '没有等到结果：')}（不确定有没有生效，请刷新后核对）` : f.headline);
    }
    finally {setBusy(false);setPending(undefined);}
  }
  const confirmGrant=(p:PluginInfo,waited:boolean)=>{
    if (busy) return false;
    if (!waited || second.press(pluginShowing(p),p,false,waited)!=='agree') {
      setNotTaken({id:p.id,text:whyNot('just-changed','没有授权','权限说明','确认授权')});
      return false;
    }
    void toggle(p);
    return true;
  };
  const btn='ao-btn rounded-md px-2 py-1 disabled:opacity-50 text-ao-body';
  return <section data-testid="plugin-panel" className="min-w-0 space-y-3 text-ao-body text-ao-secondary">
    <p className="break-all text-ao-primary">当前项目：{catalog?.workspace ?? '读取中…'}</p>
    <p>默认关闭。权限只对这个项目生效。关闭后拒绝新的调用，不会终止已启动的任务。修改规范正文或作用范围后须重新确认。</p>
    <div className="flex flex-wrap gap-2 items-center">
      {(['mcp','skill','log'] as const).map((k,i)=><button key={k} type="button" aria-pressed={kind===k} onClick={()=>{setKind(k);setPending(undefined);setNotTaken(null);setQuery('');}}
        className={btn+(kind===k?' !bg-ao-active text-ao-primary':'')}>{['MCP 工具','Skill 授权','调用回执'][i]}</button>)}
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
      <input aria-label="搜索插件" placeholder="按名称或权限搜索" className="w-full rounded-md border border-ao-hairline bg-ao-surface px-2 py-2" value={query} onChange={e=>{setPending(undefined);setNotTaken(null);setQuery(e.target.value);}}/>
      {kind==='skill' && <p>规范库管理文件；此处决定本项目能否调用。项目同名文件优先，不能沿用全局授权。</p>}
      {!rows.length && !busy && <p>没有匹配的插件</p>}
      {rows.map(p=><article data-testid="plugin-item" data-focus-place {...oneClickPerBurst} key={p.id} className="space-y-2 rounded-lg border border-ao-hairline bg-ao-surface px-3 py-2">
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
          <button
            className={`ao-btn rounded-md px-2 py-1 text-ao-body${confirmCooling ? ` ${GUARD_COOLING_CLASS}` : ''}${busy ? ' opacity-50' : ''}`}
            type="button"
            aria-disabled={busy || confirmCooling || undefined}
            {...agreesTo(
              confirmName,
              (waited)=>confirmGrant(p,waited),
              (why)=>setNotTaken({id:p.id,text:whyNot(why,'没有授权','权限说明','确认授权')}),
            )}
          >
            <GuardLabel label="确认授权" cooling={confirmCooling} />
          </button>
          <button className={btn+' ml-2'} type="button" disabled={busy} onClick={()=>{setPending(undefined);setNotTaken(null);}}>取消</button>
          {notTaken?.id===p.id && <p role="alert" className="text-ao-caption text-red-600 dark:text-red-400">{notTaken.text}</p>}
        </div>}
      </article>)}
    </>}
  </section>;
}
