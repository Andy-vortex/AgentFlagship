import { useEffect, useState } from 'react';
import { Download, RefreshCw } from 'lucide-react';
import type { Cohort, ProjectInsights, WorkRole } from '@agent-office/shared';
import { apiClient } from '../api/client';
import { useOfficeStore } from '../store/useOfficeStore';

const roles: Record<WorkRole,string> = { design:'设计', implement:'实现', verify:'验证', docs:'文档', other:'未分类' };
const outcomes = { merged:'已合入', passed:'待合入', blocked:'受阻', rework:'待返工' };
const card = 'rounded-xl border border-ao-hairline p-3 bg-ao-surface';
const action = 'inline-flex items-center gap-1 rounded-md border border-ao-hairline px-2 py-1 text-ao-primary hover:bg-ao-hover disabled:opacity-50';
const heading = 'text-ao-title font-semibold text-ao-primary';
const table = 'w-full text-right whitespace-nowrap tabular-nums [&_th]:font-medium [&_tr]:border-b [&_tr]:border-ao-hairline [&_td]:py-1.5 [&_th]:py-1';
function time(r: {medianMs:number|null; timed:number}, n:number) {
  const t = r.medianMs;
  if (t === null) return '—';
  const text = t < 1000 ? t+' ms' : t < 60000 ? (t/1000).toFixed(1)+' 秒' : (t/60000).toFixed(1)+' 分';
  return text + (r.timed === n ? '' : ' ('+r.timed+'/'+n+')');
}
function save(data:ProjectInsights) {
  const url = URL.createObjectURL(new Blob([JSON.stringify(data,null,2)],{type:'application/json'}));
  const link = document.createElement('a');
  link.href=url;
  link.download='AgentFlagship-project-observations.json';
  link.click();
  setTimeout(() => URL.revokeObjectURL(url),1000);
}
function Comparison({single,team}:{single:Cohort;team:Cohort}) {
  return <div className="overflow-auto"><table className={table}>
    <thead><tr><th className="text-left">执行方式</th><th>批次</th><th>验收通过</th><th>已合入</th><th>含重试</th><th>执行中位时长</th></tr></thead>
    <tbody>{[single,team].map((row,i) => <tr key={i}>
      <td className="text-left text-ao-primary">{i ? '多人' : '单人'}</td><td>{row.runs}</td>
      {[row.passed,row.merged,row.retried].map((value,j) => <td key={j}>{row.runs ? value+' / '+row.runs : '—'}</td>)}
      <td>{time(row,row.runs)}</td>
    </tr>)}</tbody>
  </table></div>;
}
function ProjectLesson({workspace}:{workspace:string}) {
  const upsert = useOfficeStore(s=>s.upsertMemory);
  const [note,setNote] = useState('');
  const [status,setStatus] = useState<'idle'|'saving'|'saved'|'error'>('idle');
  async function submit() {
    if (!note.trim() || status==='saving' || workspace!==useOfficeStore.getState().activeSession?.workspacePath) return;
    setStatus('saving');
    try {
      await upsert({workspacePath:workspace,ruleSummary:note.trim(),category:'experience',pinned:false});
      setNote(''); setStatus('saved');
    } catch { setStatus('error'); }
  }
  return <details className={card} data-testid="project-lesson">
    <summary className="cursor-pointer font-medium text-ao-primary">记录项目经验</summary>
    <p>只保存你确认的经验。后续规划可能引用到模型上下文，请勿填写敏感内容。</p>
    <textarea aria-label="本次交付经验" className="w-full bg-ao-canvas rounded border border-ao-hairline p-2 my-2" rows={2}
      placeholder="例如：预约接口修改后，先验证幂等和最后一席并发，再提交验收。" maxLength={400}
      value={note} disabled={status==='saving'} onChange={e=>{setNote(e.target.value);setStatus('idle');}}/>
    <button className={action} disabled={!note.trim() || status==='saving'} onClick={()=>void submit()}>保存到当前项目</button>
    {status==='saved' && <span role="status"> 已保存，下次派工可参考</span>}
    {status==='error' && <span role="alert"> 保存失败，草稿已保留</span>}
  </details>;
}
function Report({data}:{data:ProjectInsights}) {
  const [role,setRole] = useState('all');
  const [index,setIndex] = useState(0);
  const {single,team,excluded,matched,profiles,recent} = data;
  const n = single.runs+team.runs;
  const pair = matched[index];
  const visible = profiles.filter(m => role === 'all' || role === m.role);
  return <>
    <div className="grid grid-cols-3 gap-2">{[
      ['纳入批次',n],['验收通过',single.passed+team.passed],['已合入',single.merged+team.merged],
    ].map(([name,value]) => <div key={name} className={card}>{name}
      <div className="text-ao-heading font-semibold tabular-nums text-ao-primary">{n ? value : '—'}</div></div>)}</div>
    {data.decisions && <div className={card} data-testid="decision-totals">
      <h3 className={heading}>派工选择 · 按已确认任务</h3>
      <p>采纳 {data.decisions.accepted} · 改选 {data.decisions.changed} · 不采纳 {data.decisions.declined}</p>
      <p>明确锁定后：执行人一致 {data.decisions.followed} · 不一致 {data.decisions.diverged} · 待核对 {data.decisions.pending}</p>
      <p>含尚未结算的批次。按最近一次有效执行人核对，不代表验收通过。</p>
    </div>}
    <p>未纳入：未结算或不适用 {excluded.unfinished} · 证据不全 {excluded.incomplete} · 中途换人 {excluded.handoff}</p>
    {!n ? <div className={card}><h3 className={heading}>还没有可统计的交付</h3>
      <p>完成一次有执行回执的代码交付后，重新打开此页或刷新。不需要导入评测表。</p></div> : <>
      <div className={card}>
        <div className="flex items-center justify-between gap-2 flex-wrap mb-2"><h3 className={heading}>成员画像 · 按实际执行人</h3>
          <select className={action+' bg-ao-surface'} aria-label="筛选任务角色" value={role} onChange={e=>setRole(e.target.value)}>
            <option value="all">全部角色</option>{[...new Set(profiles.map(m=>m.role))].map(k=><option key={k} value={k}>{roles[k]}</option>)}
          </select></div>
        <div className="overflow-auto max-h-52"><table className={table} data-testid="member-profiles">
          <thead><tr><th className="text-left">成员 / 角色</th><th>任务</th><th>一次回传</th><th>有效回传</th><th>重试</th><th>中位时长</th><th>随批通过</th><th>直接返工</th><th>依赖重验</th><th>可核算费用</th></tr></thead>
          <tbody>{visible.map(m => <tr key={m.member+':'+m.role}>
            <td className="text-left"><strong className="text-ao-primary">{m.member==='other'?'其他成员合计':m.member}</strong> · {roles[m.role]}</td>
            <td>{m.tasks}</td><td>{m.first}</td><td>{m.returned}</td><td>{m.retried}</td><td>{time(m,m.tasks)}</td>
            <td>{m.quality?.accepted??'—'}</td><td>{m.quality?.reworked??'—'}</td><td>{m.quality?.downstream??'—'}</td>
            <td>{m.quality?.priced ? Object.entries(m.quality.amounts).map(([name,value])=>name+' '+value.toFixed(5)).join(' / ')+`（${m.quality.priced}/${m.tasks}）`:'未知'}</td>
          </tr>)}</tbody>
        </table></div>
        <p className="mt-2">一次回传指无需重试且回执有效。成员回传不等于整批验收通过。质量项仅统计有逐条验收记录的任务；依赖重验不算直接返工。费用仅加总有完整计量的工作成员调用，括号内为可核算任务数 / 全部任务。</p>
      </div>
      <div className={card}>
        <div className="flex gap-2 flex-wrap justify-between items-center mb-2"><h3 className={heading}>单人和多人 · 同类任务对照</h3>
          {pair && <select aria-label="选择任务组合" value={index} onChange={e=>setIndex(Number(e.target.value))} className={action+' max-w-full bg-ao-surface'}>
            {matched.map((m,i)=><option key={i} value={i}>{m.roles.map(k=>roles[k]).join(' + ')}</option>)}
          </select>}</div>
        {pair ? <><Comparison {...pair}/><p className="mt-2 text-emerald-700 dark:text-emerald-300">{Math.min(pair.single.runs,pair.team.runs)<5 ? '样本不足：至少一组少于 5 批。' : '角色及数量相同，任务难度仍可能不同。'}仅作观察，不推断收益。</p></> :
          <p>尚无相同角色和任务数量的两组记录，暂不比较。</p>}
        <details className="mt-2"><summary className="cursor-pointer">全部批次 · 不区分任务难度</summary><Comparison {...data}/></details>
      </div>
      <div className={card}><h3 className={heading}>最近执行 · 按末次退出时间</h3>
        <div className="mt-2 flex flex-wrap gap-1.5">{recent.map((r,i) => <span key={i} className={'rounded px-2 py-1 '+(r.outcome==='merged'?'bg-emerald-500/10 text-emerald-700 dark:text-emerald-300':'bg-ao-subtle')}>
          {r.mode==='team'?'多人':'单人'} · {r.tasks} 任务 · {outcomes[r.outcome]}{r.retried?' · 重试':''}</span>)}{!recent.length && '暂无完整计时'}</div></div>
    </>}
    <p>执行时长从首次启动到最后退出，含重试和间隔，不累加并行时间。括号表示有效计时数 / 总数。这里不统计费用，也不代替受控评测。</p>
  </>;
}
function SessionReport({id,workspace}:{id:string;workspace:string}) {
  const [data,setData] = useState<ProjectInsights>();
  const [error,setError] = useState(false);
  const [cycle,refresh] = useState(0);
  useEffect(() => {
    const controller = new AbortController();
    apiClient.projectInsights(id,controller.signal).then(value => {
      if (controller.signal.aborted) return;
      if (value?.schema !== 'project-observations-v1') throw new Error('Unexpected schema');
      setData(value);
    }).catch(() => { if (!controller.signal.aborted) setError(true); });
    return () => controller.abort();
  },[id,cycle]);
  return <section data-testid="project-insights" className="space-y-3 text-ao-body leading-5 text-ao-secondary">
    <div className="flex justify-between items-center gap-2 flex-wrap"><strong>本机历史 · 只读</strong><div className="flex gap-2">
      <button className={action} disabled={!data && !error} onClick={()=>{setData(undefined);setError(false);refresh(c=>c+1);}}><RefreshCw size={13}/>刷新</button>
      <button className={action} disabled={!data || !data.profiles.length} onClick={()=>data && save(data)}><Download size={13}/>导出实绩摘要</button>
    </div></div>
    <ProjectLesson workspace={workspace}/>
    {error ? <p role="alert">无法读取当前项目，请确认内核已更新并刷新。</p> : data ? <Report data={data}/> : <p role="status">正在汇总交付回执…</p>}
  </section>;
}
export default function InsightsTab() {
  const session = useOfficeStore(s=>s.activeSession);
  return session?.workspacePath ? <SessionReport key={JSON.stringify([session.id,session.workspacePath])} id={session.id} workspace={session.workspacePath}/> : <p>请先选择项目会话。</p>;
}
