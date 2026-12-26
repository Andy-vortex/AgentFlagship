import { usageBreakdown, usageStage, advisePlan, type CallSummary, type PlanPayload } from '@agent-office/shared';
import { useOfficeStore } from '../store/useOfficeStore';
import { UI_TERMS } from './uiNames';

const status={completed:'返回',pending:'进行中',interrupted:'中断',failed:'失败'};
const source={api:'API 回报',cli:'CLI 回报',mixed:'混合',unknown:'未知',estimated:'估算'};
const role={planning:'规划',worker:'工作',rework:'返工',review:'复核'};
const fmt=(n:number)=>n.toLocaleString('zh-CN',{maximumFractionDigits:10});

export function UsageCard({usage:u}:{usage:CallSummary}) {
  const {stages,sources,input,output}=usageBreakdown(u.rows);
  const known=input===null && output===null ? '用量未知' : `${fmt((input??0)+(output??0))} 已记录${UI_TERMS.usageUnit}`;
  const amount=Object.entries(u.amounts).map(([c,v])=>c+' '+fmt(v)).join(' · ');
  return <details className="rounded-lg border border-ao-hairline px-2 py-1" data-testid="run-cost">
    <summary className="cursor-pointer text-ao-primary">本轮用量 · {u.rows.length} 次尝试 · {known}</summary>
    <div className="mt-2 grid grid-cols-4 gap-1" data-testid="usage-stages">
      {(Object.keys(stages) as Array<keyof typeof stages>).map(k=><div key={k} className="rounded bg-ao-subtle text-center py-1">
        {role[k]} <strong>{stages[k]}</strong>
      </div>)}
    </div>
    <p>实报 {sources.reported} · 估算 {sources.estimated} · 混合 {sources.mixed} · 未知 {sources.unknown}</p>
    <div className="my-2 grid grid-cols-2 rounded-lg bg-ao-subtle p-2 gap-x-3">
      <div>输入 <strong className="font-mono-tabular text-ao-primary">{input===null?'未知':fmt(input)}</strong></div>
      <div>输出 <strong className="font-mono-tabular text-ao-primary">{output===null?'未知':fmt(output)}</strong></div>
      <div>含估算 {u.estimated} 次</div><div>计量不全 {u.missing} 次</div>
    </div>
    <p>{amount?'已知单价折算 '+amount:'金额未知'} · {u.unpriced} 次无法计价</p>
    <div className="max-h-44 overflow-y-auto divide-y divide-ao-hairline">
      {u.rows.map(r=><div key={r.id} className="py-1">
        <div className="flex flex-wrap gap-x-2 font-medium text-ao-primary">
          <span>{role[usageStage(r)]} {r.task} #{r.attempt}</span>
          <span className={r.status==='failed'?'text-amber-700 dark:text-amber-300':'text-ao-secondary'}>{status[r.status]}</span><span>{source[r.source]}</span>
        </div>
        <div className="break-all">{r.model} · 输入 {r.input??'—'} / 输出 {r.output??'—'} · {r.amount===null?'金额未知':r.rate?.currency+' '+fmt(r.amount)}</div>
        {r.rate && <p>{r.rate.asOf} · 每百万输入 / 输出 {r.rate.currency} {r.rate.inputPerMillion} / {r.rate.outputPerMillion}</p>}
      </div>)}
    </div>
    <p>返工含同一任务的再次尝试。按调度尝试记录，返回不等于通过；不含供应商内部重试明细。估算及订阅不折算为账单。</p>
  </details>;
}

/** `concurrency`: as the kernel's answer for this card has it, which the approval is about; until then the policy this page knows. */
export function RoutePreview({plan,budget,setBudget,locks,concurrency}:{concurrency?:number;locks:Record<string,string>;plan:PlanPayload;budget:string;setBudget:(v:string)=>void}) {
  const agents=useOfficeStore(s=>s.agents);
  const known=useOfficeStore(s=>s.routingPolicy.workerConcurrency ?? 3);
  const limit=concurrency ?? known;
  const advice=advisePlan(plan.proposedTasks,agents,limit,locks,budget===''?undefined:Number(budget));
  const label={ask:'需人工决定',pair:'可双成员并行',single:'建议单成员'};
  const names=advice.ids.map(id=>agents.find(a=>a.id===id)?.displayName ?? id);
  return <details className="mt-2 px-2 py-2 text-ao-body leading-5 text-ao-secondary rounded-lg border border-ao-hairline space-y-1" data-testid="route-preview">
    <summary className="cursor-pointer font-medium text-ao-primary">派工预览 · {label[advice.mode]}</summary>
    {names.length>0 && <div className="flex flex-wrap gap-1 py-1">{names.map(n=>
      <span className="bg-ao-subtle rounded-md text-ao-primary font-medium py-1 px-2" key={n}>{n}</span>)}</div>}
    {advice.reasons.map(r=><p key={r}>{r}</p>)}
    <label className="flex items-center justify-between gap-2 py-1">首次派工预算（次）<input className="bg-ao-canvas border border-ao-hairline rounded-md px-2 py-1 w-16" type="number" min="0" step="1" value={budget}
      placeholder="未设" onChange={e=>setBudget(e.target.value)}/></label>
    <p>只在此卡片试算，不含返工、规划或复核。预览不改派、不调用模型，不是扣费上限。</p>
    {!!advice.declined.length && <details><summary className="cursor-pointer">未选成员 · {advice.declined.length}</summary>
      {advice.declined.map((r,i)=><p key={i}>{r}</p>)}</details>}
  </details>;
}
