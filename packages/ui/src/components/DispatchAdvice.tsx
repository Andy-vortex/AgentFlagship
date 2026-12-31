import {useEffect, useRef, useState} from 'react';
import type {DispatchChoice, DispatchPreview, DispatchSelection, PlanPayload} from '@agent-office/shared';
import {apiClient} from '../api/client';
import {useOfficeStore} from '../store/useOfficeStore';
import {useMemberRefText} from '../org/hooks';
import {PositionRefusals} from './PositionRefusals';

const button='ao-btn rounded-md px-2 py-1 text-ao-primary disabled:opacity-50';
export function DispatchAdvice({sessionId,plan,selection,onChange,onLapsed,disabled}:{
  sessionId:string; plan:PlanPayload; selection?:DispatchSelection;
  onChange:(s?:DispatchSelection)=>void; onLapsed:()=>void; disabled:boolean;
}) {
  const refText=useMemberRefText();
  const [stale,setStale]=useState(false);
  const [preview,setPreview]=useState<DispatchPreview>();
  const [status,setStatus]=useState<'idle'|'loading'|'error'>('idle');
  const current=useRef<AbortController>();
  useEffect(()=>()=>current.current?.abort(),[]);
  const memories=useOfficeStore(s=>s.memories);
  const path=useOfficeStore(s=>s.activeSession?.workspacePath);
  const notes=memories.filter(m=>m.workspacePath===path && (m.pinned || m.category==='experience' || m.category==='pitfall')).slice(0,3);
  async function load() {
    current.current?.abort();
    const controller = new AbortController();
    current.current=controller;
    setStatus('loading');
    try {
      const result = await apiClient.dispatchPreview(sessionId,plan.planId,controller.signal);
      if (controller.signal.aborted) return;
      setPreview(result);
      setStatus('idle');
      if (selection && result.stamp!==selection.stamp) {
        setStale(true);
        onChange();
        onLapsed();
      }
    } catch { if (!controller.signal.aborted) setStatus('error'); }
  }
  function select(taskId:string, value:string) {
    if (!preview) return;
    setStale(false);
    const choices:DispatchChoice[]=(selection?.choices ?? []).filter(c=>c.taskId!==taskId);
    if (value==='accept') choices.push({taskId,action:value,member:preview.hints.find(h=>h.taskId===taskId)?.suggested});
    else if (value==='decline') choices.push({taskId,action:value});
    else if (value) choices.push({taskId,action:'change',member:value});
    onChange(choices.length ? {stamp:preview.stamp,choices} : undefined);
  }
  return <details data-testid="dispatch-advice" className="mt-2 border border-ao-hairline rounded-lg p-2 text-ao-body leading-5 text-ao-secondary"
    onToggle={e=>{if(e.currentTarget.open && !preview && status==='idle') void load();}}>
    <summary className="cursor-pointer text-ao-primary font-medium">按项目实绩选人 · {selection ? '已选择 '+selection.choices.length+' 项' : '可选'}</summary>
    <div className="mt-2 flex flex-wrap items-center justify-between gap-2">
      <p>同角色至少 5 项，一次回传率 ≥ 80%。不是整批验收率。</p>
      <button type="button" className={button} disabled={disabled || status==='loading'} onClick={()=>void load()}>刷新建议</button>
    </div>
    {status==='loading' && <p role="status">正在核对本机记录…</p>}
    {stale && <p>建议依据已变化，原选择已清空。请重新选择或使用默认调度。</p>}
    {status==='error' && <p role="alert">读取失败。已选项未更改，确认时仍会复核。</p>}
    {preview?.hints.map((hint,i)=>{
      const row=selection?.choices.find(c=>c.taskId===hint.taskId);
      return <div key={hint.taskId} className="mt-2 rounded-md bg-ao-canvas p-2">
        <div className="flex flex-wrap justify-between items-center gap-2">
          <strong className="text-ao-primary break-all">#{i+1} {plan.proposedTasks[i]?.title} · {hint.suggested?'建议 '+refText(hint.suggested):'暂不推荐'}</strong>
          {hint.suggested && <select aria-label={'任务 '+hint.taskId+' 派工选择'} className={button}
            value={row?.action==='change' ? row.member : row?.action ?? ''} onChange={e=>select(hint.taskId,e.target.value)} disabled={disabled || status==='loading'}>
            <option value="">沿用默认调度</option><option value="accept">采纳并锁定 {refText(hint.suggested)}</option>
            <option value="decline">不采纳 · 默认调度</option>
            {hint.candidates.filter(id=>id!==hint.suggested).map(id=><option key={id} value={id}>改选并锁定 {refText(id)}</option>)}
          </select>}
        </div>
        <p>{hint.reason}</p>
        <PositionRefusals heading="被职位挡住，不能推荐给这个任务" reasons={hint.refused?.map(r=>r.message)}/>
        <div className="flex flex-wrap gap-2 mt-1">{hint.samples.map(s=><span key={s.member} className="rounded bg-ao-subtle px-2 py-0.5 tabular-nums">{refText(s.member)} · 一次回传 {s.first}/{s.tasks} · 重试 {s.retried}</span>)}</div>
      </div>;
    })}
    {notes.length>0 && <div className="mt-2"><strong>本项目经验 · 仅供核对</strong>{notes.map(m=><p key={m.id} className="break-words">· {m.ruleSummary.slice(0,200)}</p>)}</div>}
    <p className="mt-2">建议只看实绩；括号里的职位是头衔，不影响这里怎么选人。</p>
    <p className="mt-2">选择后仍需确认方案。不采纳只记录意向，不禁止默认调度选中该成员。刷新发现依据变化时清空选择。</p>
  </details>;
}
