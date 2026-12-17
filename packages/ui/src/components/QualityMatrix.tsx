import { useState } from 'react';
import { CheckCircle2, CircleDashed, GitPullRequestArrow, ListChecks } from 'lucide-react';
import type { QualityReport } from '@agent-office/shared';
import { useOfficeStore } from '../store/useOfficeStore';

const stateLabel = {passed:'独立验收通过',conflict:'不能自审',rework:'需要返工',incomplete:'证据不足',unchecked:'尚未验收'};
const statusLabel = {passed:'通过',cited:'有据待定',missing:'未验证',rework:'需返工'};
const muted = 'text-ao-secondary';
const positive = 'text-emerald-700 dark:text-emerald-400';
const warning = 'text-amber-700 dark:text-amber-400';

/** 始终从白名单重建离线摘要，原文、成员、路径、线程 ID 留在当前会话。 */
export function qualitySummary(q:QualityReport) {
  return {sha:q.sha,round:q.round,state:q.state,rows:q.rows.map(({owner,status,diff,checks},i)=>({
    index:i+1,task:q.tasks.findIndex(t=>t.id===owner)+1,status,diff,
    checks:checks.filter(c=>['test','typecheck','build'].includes(c)),
  })), tasks:q.tasks.map((t,i)=>({index:i+1,fileCount:t.fileCount,attempts:t.attempts,
    downstream:t.downstream.map(id=>q.tasks.findIndex(a=>a.id===id)+1),
    directRework:t.directRework,repeatedForDependency:t.repeatedForDependency}))};
}

export function QualityMatrix({report:q,runId,required}:{report:QualityReport;runId:string;required:string[]}) {
  const [gaps,setGaps]=useState(false);
  const focus = useOfficeStore(s=>s.impactFocus);
  const passed=q.rows.filter(row=>row.status==='passed').length;
  const missing=q.rows.filter(row=>row.status==='missing'||row.status==='rework').length;
  const visible=q.rows.filter(row=>!gaps || row.status==='missing'||row.status==='rework');
  const conflict=q.state==='conflict';
  return <details data-testid="quality-matrix" className="rounded-lg border border-ao-hairline bg-ao-subtle p-2.5">
    <summary className="cursor-pointer text-ao-primary font-medium">
      <ListChecks className="inline mr-1.5" size={15}/>逐条验收 · {passed}/{q.rows.length} 通过
      <span className={`ml-2 ${q.state==='passed'?positive:warning}`}>{stateLabel[q.state]}</span>
    </summary>
    <div className="pt-2 space-y-2">
      <div className="flex flex-wrap items-center gap-2">
        <span>候选 <code>{q.sha.slice(0,12)}</code> · 主控 {q.reviewer}{!conflict && q.state!=='unchecked' && ` · 第 ${q.round} 轮`}</span>
        {missing>0 && <button type="button" aria-pressed={gaps} className="ml-auto min-h-7 px-2 rounded border border-ao-hairline text-ao-primary bg-ao-surface hover:bg-ao-hover" onClick={()=>setGaps(!gaps)}>
          {gaps?'显示全部':`只看缺口 (${missing})`}
        </button>}
      </div>
      {conflict && <p className={warning}>主控参与过本批执行。请保留候选，重新规划时换用其他执行成员。</p>}
      <div className="max-h-80 overflow-y-auto space-y-2">
        {q.tasks.map(task=>{
          const rows=visible.filter(r=>r.owner===task.id);
          if (!rows.length) return null;
          const key=[runId,q.sha,'quality',task.id].join('/');
          const active=focus?.key===key;
          return <section key={task.id} className="rounded-md border border-ao-hairline bg-ao-surface px-2.5 py-2">
            <div className="flex flex-wrap items-center gap-x-2">
              <strong className="text-ao-primary">{task.id} · {task.member}</strong>
              <code>{task.commit.slice(0,10)}</code>
              <span>{task.attempts} 次尝试{task.directRework?' · 直接返工':''}{task.repeatedForDependency?' · 依赖重验':''}</span>
              {task.downstream.length>0 && <button type="button" aria-pressed={active} className="ml-auto text-ao-primary hover:underline min-h-7"
                onClick={()=>useOfficeStore.setState({impactFocus:active?null:{key,threads:task.threads},selectedRunId:runId})}>
                <GitPullRequestArrow className="inline mr-1" size={13}/>{active?'取消高亮':'定位下游'} · {task.downstream.join('、')}
              </button>}
            </div>
            {task.fileCount===null ? <p>无文件记录</p> : task.fileCount===0 ? <p>本次未新增文件差异</p> :
              <details><summary className="cursor-pointer">任务交付差异 · {task.fileCount} 个路径</summary>
                <div className="select-text">{task.files.map((file,i)=><code key={i} className="block">{file}</code>)}
                {task.fileCount>task.files.length && <p>仅显示前 {task.files.length} 项</p>}</div>
              </details>}
            <ul className="divide-y divide-ao-hairline">
              {rows.map(r=>{
                const ok=r.status==='passed';const Icon=ok?CheckCircle2:CircleDashed;
                const absent=required.filter(name=>!r.checks.includes(name));
                return <li key={r.id} className="py-1.5 flex items-start gap-2">
                  <span className={`flex items-center gap-1 shrink-0 ${ok?positive:r.status==='cited'?muted:warning}`}><Icon size={13}/>{statusLabel[r.status]}</span>
                  <div className="min-w-0"><p className="text-ao-primary">{r.label}</p>
                    <p className="text-ao-caption">{r.id} · {r.diff?'已引差异':'未引差异'}{r.checks.length?' · 已引 '+r.checks.join('、'):''}
                      {absent.length>0 && ' · 缺 '+absent.join('、')}</p>
                  </div>
                </li>;
              })}
            </ul>
          </section>;
        })}
      </div>
      <p className="text-ao-caption">下游按任务依赖推算。检查在整个候选上执行，引用不代表单条测试覆盖。</p>
    </div>
  </details>;
}
