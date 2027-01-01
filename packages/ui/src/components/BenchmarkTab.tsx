import { useRef, useState } from 'react';
import { Download, FileUp, LockKeyhole, RotateCcw } from 'lucide-react';
import { createProtocol, type Arm, type Group, type Manifest, type Outcome, type Sheet, type Stage } from '../../../../scripts/bench/analysis.mjs';
import { describeFailure, unansweredHeadline } from '../api/errors';

declare const __AF_BENCH_MANIFEST__: Manifest;
const manifest=__AF_BENCH_MANIFEST__;
const protocol=createProtocol(manifest);
const arms:Arm[]=['single','fixed','advice'];
const label={single:'单 CLI',fixed:'固定组合',advice:'人工采纳建议'};
const groups:Record<Group,string>={ABC:'实现合计',A:'基础',B:'跨层',C:'并发与故障',D:'宿主接续'};
const stages:Stage[]=['pilot','full'];
const stageName={pilot:'试跑 · 15 次',full:'正式 · 180 次'};
const fmt=(n:number|null)=>n===null?'—':n.toLocaleString('zh-CN',{maximumFractionDigits:8});
const btn='ao-btn inline-flex items-center justify-center gap-1 rounded-md px-2 py-1 text-ao-body text-ao-primary disabled:opacity-50';
const box='border border-ao-hairline rounded-xl bg-ao-surface p-3';
const metrics=['calls','seconds','cost'] as const;
const outcome:Record<Outcome,string>={pending:'—',passed:'通过',failed:'失败',aborted:'中止',unknown:'待核对'};
const shade:Record<Outcome,string>={pending:'text-ao-muted',passed:'text-emerald-700 dark:text-emerald-300',
  failed:'text-red-700 dark:text-red-300',aborted:'text-amber-700 dark:text-amber-300',unknown:'text-ao-secondary'};
const metricName={calls:'调用次数',seconds:'耗时（秒）',cost:'金额'};
const blank=()=>({calls:'',seconds:'',cost:''});

function download(name:string,obj:unknown){
  const url=URL.createObjectURL(new Blob([JSON.stringify(obj,null,2)],{type:'application/json'}));
  const a=document.createElement('a');
  a.href=url;
  a.download='AgentFlagship-'+name+'.json';
  a.click();
  setTimeout(()=>URL.revokeObjectURL(url),1000);
}

// Editing limits only generates a fresh, unapproved template. Never rewrite imported evidence.
function Template({stage}:{stage:Stage}){
  const [currency,setCurrency]=useState('CNY');
  const [limits,setLimits]=useState({single:blank(),fixed:blank(),advice:blank()});
  const valid=arms.every(a=>metrics.every(k=>{
    const n=Number(limits[a][k]);
    return n>0 && n<=1e12 && (k!=='calls'||Number.isSafeInteger(n));
  }));
  const save=()=>{
    if(!valid)return;
    const sheet=protocol.schedule(stage);
    const caps={} as NonNullable<Sheet['limits']>;
    for(const a of arms){
      const v=limits[a];
      caps[a]={currency,calls:Number(v.calls),seconds:Number(v.seconds),cost:Number(v.cost)};
    }
    sheet.limits=caps;
    download('budget-'+stage,sheet);
  };
  return <details className={box}>
    <summary className="cursor-pointer font-medium text-ao-primary">为新模板填写三组预算</summary>
    <div className="flex flex-wrap items-center justify-between gap-2 my-2">
      <span>仅写入未批准模板，不设置真实扣费上限。</span>
      <select className={btn} aria-label="预算币种" value={currency} onChange={e=>setCurrency(e.target.value)}>
        <option>CNY</option><option>USD</option>
      </select>
    </div>
    <div className="grid grid-cols-4 gap-2 items-center">
      <span>试验组</span>{metrics.map(k=><span key={k}>{metricName[k]}</span>)}
      {arms.map(a=><div key={a} className="contents">
        <span>{label[a]}</span>
        {metrics.map(k=><input key={k} aria-label={label[a]+metricName[k]} type="number" min="0" step={k==='calls'?1:'any'}
          placeholder="未填" className="w-full min-w-0 border border-ao-hairline bg-ao-canvas rounded-md p-1"
          value={limits[a][k]} onChange={e=>setLimits({...limits,[a]:{...limits[a],[k]:e.target.value}})}/>)}
      </div>)}
    </div>
    <div className="mt-3 flex gap-2 items-center flex-wrap"><button className={btn} disabled={!valid} onClick={save}>
      <Download size={13}/>导出预算模板</button>
      {!valid && <span>各项需大于 0，调用次数为整数。</span>}</div>
  </details>;
}

function openSheet(input:unknown){
  const result=protocol.inspect(input);
  // Retain only the safe projection, not the file, paths, free-text notes or reviewer identity.
  return result;
}

export function BenchmarkTab(){
  const [state,setState]=useState(()=>({view:openSheet(protocol.schedule('pilot')),imported:false}));
  const [group,setGroup]=useState<Group>('ABC');
  const [error,setError]=useState('');
  const [reading,setReading]=useState(false);
  const file=useRef<HTMLInputElement>(null);
  const {view:v,imported}=state;
  const clear=(stage:Stage)=>{
    setGroup('ABC');setError('');
    setState({view:openSheet(protocol.schedule(stage)),imported:false});
  };
  async function load(f:File){
    setReading(true);
    try{
      if(f.size>2*1024*1024)throw Error('文件超过 2 MiB，请改用精简的试验记录。');
      let data:unknown;
      try{data=JSON.parse(await f.text());}catch{throw Error('无法读取 JSON，请检查文件格式。');}
      const view=openSheet(data);
      setGroup('ABC');setError('');setState({view,imported:true});
    }catch(e){
      const f = describeFailure('importBenchmark', e);
      const line = f.unsure ? unansweredHeadline(f) : f.headline;
      setError((line.endsWith('。') ? line : line + '。') + '下方仍是上一次的视图。');
    }finally{setReading(false);}
  }
  const choice=(active:boolean)=>'px-2 py-1 rounded-md '+(active?'bg-ao-surface shadow-sm text-ao-primary font-semibold':'hover:bg-ao-hover');
  const progress=100*v.attempted/v.expected;
  const stopped=v.decision==='stop';
  const hold=v.next.hold;
  const title=error?'导入失败 · 请重新选择文件':!imported?'先选择试跑或正式模板':stopped?'停止试验':v.decision==='manual-review'?'可提交人工评审':!hold?'待人工执行':v.attempted===v.expected?'已收齐，暂不切换':'暂停 · 待核对';
  const next=v.next;
  const reason=next.hold ? v.issues.join('；')||v.reason :
    '下一条：'+next.id+' · '+label[next.arm]+' · 第 '+next.repeat+' 轮。仅提示顺序，实际执行须另行授权。';
  return <section className="space-y-3 text-ao-body leading-5 text-ao-secondary" data-testid="bench-desk">
    <div className="flex gap-2 flex-wrap justify-between items-center">
      <div className="rounded-lg p-0.5 bg-ao-subtle">
        {stages.map(stage=><button key={stage} className={choice(v.stage===stage)} disabled={reading||imported}
          aria-pressed={v.stage===stage} onClick={()=>clear(stage)}>{stageName[stage]}</button>)}
      </div>
      <div className="flex flex-wrap gap-2">
        {imported?<button className={btn} disabled={reading} onClick={()=>clear(v.stage)}><RotateCcw size={13}/>清空视图</button>:
          <button className={btn} onClick={()=>download('template-'+v.stage,protocol.schedule(v.stage))}><Download size={13}/>空白模板</button>}
        <input hidden type="file" ref={file} accept=".json,application/json" aria-label="选择试验记录" onChange={e=>{
          const f=e.target.files?.[0];e.target.value='';if(f)void load(f);
        }}/>
        <button className={btn.replace('ao-btn ','ao-btn-primary ').replace(' text-ao-primary','')} disabled={reading} onClick={()=>file.current?.click()}>
          <FileUp size={13}/>{reading?'读取中…':'导入记录'}</button>
      </div>
    </div>
    {error && <p role="alert" className="text-red-700 dark:text-red-300">{error}</p>}
    <div className={box}>
      <div className="flex justify-between items-center gap-2">
        <strong className="text-ao-primary text-ao-title">{imported?(v.legacy?'Beta 1 · 只读归档':'已导入 · 本机视图'):'未启动 · 空白计划'}</strong>
        <span className="font-mono-tabular">{v.attempted} / {v.expected} 已记录</span>
      </div>
      <div role="progressbar" aria-label="记录进度" aria-valuenow={v.attempted} aria-valuemax={v.expected} className="my-3 h-1.5 rounded-full bg-ao-subtle overflow-hidden">
        <div className="h-full bg-emerald-500" style={{width:progress+'%'}}/>
      </div>
      <div className={'flex items-start gap-2 '+(stopped?'rounded-md p-2 bg-red-500/10':'')}>
        <LockKeyhole size={15} className="mt-0.5 shrink-0"/>
        <div><strong className={stopped||error?'text-red-600 dark:text-red-300':'text-ao-primary'}>{title}</strong>
          <p>{error?'已暂停显示下一条建议。':imported?reason:'下载模板，在外部记录每轮结果后导入。没有真实记录时，不计算胜率或节费。'}</p>
        </div>
      </div>
      {!!v.flagged.length && <details className="mt-2"><summary className="cursor-pointer">需核对 {v.flagged.length} 条记录</summary>
        <ol className="max-h-32 overflow-y-auto mt-1">{v.flagged.map(r=><li key={r.row} className="py-1 border-t border-ao-hairline">
          #{r.row} · {r.id} · {label[r.arm]} · 第 {r.repeat} 轮：{r.reasons.join('，')}</li>)}</ol>
      </details>}
    </div>
    {!imported && <Template key={v.stage} stage={v.stage}/>}
    <div className={box}>
      <h3 className="font-semibold text-ao-primary">预算核对 <span className="font-normal text-ao-muted">· 已用 / 上限</span></h3>
      <div className="overflow-x-auto"><table className="w-full text-right whitespace-nowrap">
        <thead><tr><th className="py-2 text-left">试验组</th>{metrics.map(k=><th className="pl-2" key={k}>{metricName[k]}</th>)}</tr></thead>
        <tbody>{arms.map(a=>{
          const b=v.budgets[a];
          return <tr key={a} className="border-t border-ao-hairline"><td className="py-1 text-left">{label[a]}</td>
            {metrics.map(k=><td key={k} className={'pl-2 font-mono-tabular '+(b.limit && b[k]!==null && b[k]>=b.limit[k]?'text-amber-700 dark:text-amber-300 font-semibold':'')}>{k==='cost'&&b.currency?b.currency+' ':''}
              {b[k]===null?'未知':k==='cost'&&!b.attempted?'—':fmt(b[k])} / {b.limit?fmt(b.limit[k]):'未设'}</td>)}</tr>;
        })}</tbody>
      </table></div>
    </div>
    <div className={box}>
      <div className="flex flex-wrap items-center justify-between gap-1">
        <h3 className="font-semibold text-ao-primary">配对结果</h3>
        <select value={group} aria-label="比较题型" className={btn} onChange={e=>setGroup(e.target.value as Group)}>
          {Object.entries(groups).map(([k,v])=><option key={k} value={k}>{k} · {v}</option>)}
        </select>
      </div>
      <div className="overflow-x-auto"><table className="w-full text-right whitespace-nowrap">
        <thead><tr><th className="text-left py-2">组别</th>{['记录 / 计划','首次通过','最终通过','人工分钟¹','每次成功²'].map(k=><th key={k} className="pl-2">{k}</th>)}</tr></thead>
        <tbody>{arms.map(a=>{
          const stats=v.groups[group][a];
          return <tr key={a} className="border-t border-ao-hairline font-mono-tabular">
            <td className="py-1 text-left">{label[a]}</td><td>{stats.attempted} / {stats.expected}</td>
            <td>{stats.attempted?stats.firstPass:'—'}</td><td>{stats.attempted?stats.pass:'—'}</td>
            <td>{fmt(stats.minutes)}</td><td>{stats.costPerPass===null?'—':stats.currency+' '+fmt(stats.costPerPass)}</td></tr>;
        })}</tbody>
      </table></div>
      <p className="text-ao-muted mt-1">¹ 中位数　² 同币种总费用（含失败）÷ 通过数。未配齐或数据未知显示 —。D 组不计入实现合计。</p>
    </div>
    <details className={box}>
      <summary className="cursor-pointer text-ao-primary font-medium">逐题对照 · {v.matrix.length} 题</summary>
      <p className="text-ao-muted my-1">每组按轮次排列，— 表示尚未执行。通过列是文件自报结果，不代表已复核。</p>
      <div className="overflow-x-auto"><table data-testid="bench-matrix" className="w-full whitespace-nowrap text-left">
        <thead><tr><th className="py-2">题目</th>{arms.map(a=><th className="pl-2" key={a}>{label[a]}</th>)}</tr></thead>
        <tbody>{v.matrix.map(c=><tr key={c.id} className="border-t border-ao-hairline">
          <td className="py-1"><code>{c.id}</code> · {c.name}</td>
          {arms.map(a=><td key={a} className="pl-2">{c.arms[a].map((s,i)=>
            <span className={'mr-1 '+shade[s]} key={i} title={'第 '+(i+1)+' 轮'}>{outcome[s]}</span>)}</td>)}
        </tr>)}</tbody>
      </table></div>
    </details>
    <div className="flex gap-3 justify-between items-center flex-wrap">
      <span>协议 <code className="select-text">{v.protocolHash.slice(0,12)}</code> · 离开页面后清空</span>
      <button className={btn} disabled={!imported||reading||!!error} onClick={()=>download('summary-'+v.stage,v)}>
        <Download size={13}/>导出脱敏汇总</button>
    </div>
  </section>;
}
