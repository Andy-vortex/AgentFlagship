import { QualityMatrix, qualitySummary } from './QualityMatrix';
import { UsageCard } from './RunEconomics';
import { useCallback, useEffect, useRef, useState } from 'react';
import { ArrowUpRight, CircleHelp, Download, GitBranch, Inbox } from 'lucide-react';
import { usageBreakdown, type DeliveryReason, type DeliveryReceipt, type ThreadNode } from '@agent-office/shared';
import { apiClient } from '../api/client';
import { useOfficeStore } from '../store/useOfficeStore';
import { openRunWords } from '../utils/deliveryWords';
import { groupThreadsIntoRuns, pastRun } from '../utils/threadBatches';
import { GUARD_COOLING_CLASS, GuardLabel } from './GuardLabel';
import { oneClickPerBurst } from './oneClick.ts';
import { PastRound } from './PastRound';
import { agreesTo, useGuardCooling, whyNot } from './pressOrigin.ts';
import { useSecondPress } from './secondPress.ts';
import { BEFORE, preflightWords } from './uiNames';
import { WriteBackFileList } from './WriteBackFileList';

type Closed = DeliveryReceipt & { reason: Exclude<DeliveryReason,'ACTIVE'> };
const isClosed = (d: DeliveryReceipt): d is Closed => d.reason !== 'ACTIVE';
/** Of a run that is over, or stands until the user does something. While it goes on: openRunWords. */
const copy: Record<Closed['reason'], [string,string]> = {
  RETURNED: ['已回传，等待验收','正在核对同一提交的差异和检查。'],
  WORK_INCOMPLETE: ['还有任务未交付','回看任务回执，再决定是否调整方案。'],
  CHECK_PERMISSION: ['等待验证授权','只在可信项目上授权验证脚本。修改授权不会自动运行检查。'],
  REVIEW_UNAVAILABLE: ['复核成员不可用','检查主控配置与本工作区复核授权。'],
  REVIEW_NOT_PERMITTED: ['主控的职位不允许复核','候选已保留，没有合入。到“设置 → 团队 → 组织架构”里允许他当主控和复核后，可在恢复核对里只重新复核，不用重新派工；或换一位主控重新规划。'],
  REVIEW_RANK: ['主控的职级不够复核','候选已保留，没有合入。主控的职级要高过这一轮所有干活的人。到“设置 → 团队 → 组织架构”里改职级或这条规则后，可在恢复核对里只重新复核，不用重新派工；或换一位主控重新规划。'],
  MISSING_DEPENDENCY: ['隔离环境缺少依赖','工作成果已保留。请在独立环境准备依赖，不能据此判定代码有误。'],
  INCOMPLETE_DIFF: ['差异未完整覆盖','差异超限、包含二进制，或者 git 没有及时给出全部差异。项目不大时请稍后重新验收；否则请人工检查，或拆成更小阶段。'],
  INSUFFICIENT_EVIDENCE: ['验收证据不足','请核对原始提交和检查结果；不能仅凭成员回传判定通过。'],
  REVIEW_GIT_SILENT: ['复核时 Git 没有回应','这一轮没有验完，也没有合入。候选还在，这不说明成果有问题。可能是电脑正忙，过一会儿带回原指令重新发起。'],
  REVIEW_GIT_FAILED: ['复核时 Git 没能给出结果','这一轮没有验完，也没有合入。候选还在，这不说明成果有问题。原因写在对话里，处理好以后带回原指令重新发起。'],
  REWORK: ['验收要求返工','先看未通过的标准，再调整任务范围。'],
  TARGET_CHANGED: ['目标已变或无法核对','原候选已保留，请核对分支和提交后重新规划。'],
  TARGET_UNKNOWN: ['没能核对目标','git 没有给出结果，现在不知道这次的成果有没有合入、目标分支有没有变。候选还在，没有丢，请稍后刷新，或者再核对一次。'],
  AWAITING_MERGE: ['验收通过，待合入','先保存草稿。手动快进后可核对目标；只读 Git，不调模型，不运行脚本。'],
  PASSED_NOT_MERGED: ['复核通过，没有自动合入','这一轮是直接派给成员的，没有经过方案批准，程序不会把结果合入项目或写回你的文件夹。成果还在；在哪、怎么取，写在这一轮的收尾消息和恢复核对里。'],
  MERGED: ['已合入，未发布','合入记录不代表已推送、打包或发布。下一阶段仍需确认。'],
  NO_CODE: ['已回传，无代码变更','本次没有要合入的代码。'],
  INTERRUPTED: ['中断，等待核对','展开恢复核对确认哪些结果可以复用。'],
  CANCELLED: ['本轮已结束','保留原有记录，不再自动接续。'],
  TASK_ENDED: ['你中止了其中的任务','其他任务照常做完了，但这一轮不会合入。被中止的任务不会自己重做，需要的话请重新规划。'],
};

/** 上次合入可能停在一半时，不能再说“先保存草稿”：那些文件也许是只写了一半的成果。 */
const HALF_MERGED: [string,string] = ['上次合入没有做完','项目文件夹里可能留着只写了一半的内容，先不要提交，也不要当成草稿保存。点「只核对目标」或到恢复核对里看具体是哪些文件、怎么恢复。'];
const summaryOf = (d: Closed) => d.mergeLeft && ['AWAITING_MERGE','TARGET_UNKNOWN','TARGET_CHANGED'].includes(d.reason) ? HALF_MERGED : copy[d.reason];

export async function replanFromRun(runId?: string, fallback = '') {
  const state = useOfficeStore.getState();
  const plan = runId ? state.messages.find(m => m.planPayload?.runId === runId)?.planPayload : undefined;
  const original = plan?.originMessageId && state.messages.find(m =>
    m.type === 'USER_TEXT' && m.id === plan.originMessageId)?.content;
  let archived: string | null = null;
  if (!original && runId && state.history && state.activeSession) {
    try {
      archived = (await apiClient.originalInstruction(state.activeSession.id, runId)).text;
    } catch {
      if (useOfficeStore.getState().activeSession?.id === state.activeSession.id)
        useOfficeStore.setState({ errorBanner: '暂时无法读取原指令，请重试。' });
      return;
    }
    if (useOfficeStore.getState().activeSession?.id !== state.activeSession.id) return;
  }
  const text = original || archived || plan?.originalGoal || fallback || plan?.planMarkdown;
  state.closeStageFloat();
  state.setInspectorOpen(false);
  state.setHistoryDrawerOpen(false);
  // 使用已有草稿追加机制；不发送，不自动携带旧附件。
  requestAnimationFrame(() => {
    if (useOfficeStore.getState().activeSession?.id === state.activeSession?.id)
      window.dispatchEvent(new CustomEvent('ao:insert-composer-text', {detail:{text:text || '请重新规划：'}}));
  });
}

const wordsOf = (d: DeliveryReceipt, threads: ThreadNode[]): [string,string] => {
  if (isClosed(d)) return summaryOf(d);
  const {title,hint} = openRunWords(d,threads);
  return [title,hint];
};

function exportReceipt(d: DeliveryReceipt) {
  const {sessionId,runId,revision,reason,execution,review,integration,completed,total,baseline,candidate,
    branch,target,authorized,verified} = d;
  const data = {version:1,sessionId,runId,revision,reason,summary:wordsOf(d,useOfficeStore.getState().threads),execution,review,integration,
    completed,total,baseline,candidate,branch,target,authorized,verified,
    ...(d.unfinished?.length ? {unfinished:d.unfinished} : {}),
    ...(d.quality ? {quality:qualitySummary(d.quality)} : {}),
    ...(d.usage ? {usage:{...d.usage,...usageBreakdown(d.usage.rows),rows:d.usage.rows.map(({role,attempt,channel,source,status,input,output,rate,amount,elapsedMs})=>
      ({role,attempt,channel,source,status,input,output,rate,amount,elapsedMs}))}} : {})};
  const link = document.createElement('a');
  link.href = URL.createObjectURL(new Blob([JSON.stringify(data,null,2)],{type:'application/json'}));
  link.download = 'AgentFlagship-' + runId + '.json';
  link.click();
  setTimeout(() => URL.revokeObjectURL(link.href), 1000);
}

const button = 'ao-btn rounded-md text-ao-primary px-2 py-1 min-h-6 disabled:opacity-50';
const primary = 'ao-btn-primary rounded-md px-3 py-1 min-h-6 disabled:opacity-50';

function Evidence({item:d}:{item:DeliveryReceipt}) {
  const focus = useOfficeStore(s=>s.impactFocus);
  const p = d.preflight, c = d.coverage;
  const statuses = {passed:'通过',missing:'缺依赖',unknown:'未确认',failed:'失败'};
  return <>
    {p && <details className="break-words">
      <summary className="cursor-pointer text-ao-primary">验收环境 · {p.manager} · {preflightWords(p).locks}</summary>
      <p>基线脚本：{preflightWords(p).scripts} · {p.note}</p>
      {p.lockHash && <code className="select-text">锁 SHA256 · {p.lockHash.slice(0,16)}</code>}
      {p.results?.map(r=><p key={r.name}>{r.name} · {statuses[r.status]} · 退出码 {r.exitCode ?? '—'}</p>)}
    </details>}
    {c && <details>
      <summary className="cursor-pointer text-ao-primary">差异范围 · {c.files.length} 文件 · {c.bytes ?? '未知'} B · {c.readable?'可全文复核':'未完整覆盖'}</summary>
      {!c.inventoryComplete && <p>清单不完整，请人工对照 Git。</p>}
      {!c.readable && <p>旁路摘要 {c.blocks.length}/{c.expected || '?'}，不作为通过依据。请按依赖拆分阶段，二进制单独核对。</p>}
      {!!c.constraints.length && <p>跨任务依赖 · {c.constraints.join('、')}</p>}
      <ul className="max-h-36 overflow-auto select-text break-all">{c.files.map((f,i)=><li key={i}>
        {f.from && f.from+' → '}{f.name} · {f.removed?'删除':f.bytes === undefined ? '子模块' : f.bytes+' B'} {f.binary?'二进制':''}
      </li>)}</ul>
      {!!c.blocks.length && <details><summary className="cursor-pointer">只读块摘要 · {c.sha.slice(0,12)}</summary>
        <div className="max-h-28 overflow-auto select-text">{c.blocks.map(b=><p key={b.index}>#{b.index+1} · {b.bytes} B · {b.digest.slice(0,16)}
          {' · '}{b.files?.map(i=>c.files[i]?.name).join('、')}</p>)}</div>
      </details>}
    </details>}
    {d.impact?.map((row,i)=>{
      const key = [d.runId,row.sha,row.criterion,i].join('/');
      const active = focus?.key===key;
      return <div key={key} className="rounded-md bg-ao-subtle p-2">
        <button className={button} aria-pressed={active} onClick={()=>useOfficeStore.setState({
          impactFocus:active ? null : {key,threads:row.threads},selectedRunId:d.runId,
        })}>{active?'取消高亮':'定位影响'} · {row.criterion}</button>
        {row.label && <p>{row.label}</p>}
        <p>{row.sha===d.candidate?'本次未过':'历史未过'} {row.sha.slice(0,12)} · 责任 {row.direct.join('、')} · 后继 {row.downstream.join('、') || '无'}</p>
      </div>;
    })}
  </>;
}

/** What a write-back did to the user's folder, and the way back. */
export function WriteBackResult({item:d}:{item:DeliveryReceipt}) {
  const [asking,setAsking] = useState<''|'undo'|'leave'>('');
  // What the question that is open was asked about: with anything else there, a yes would be to something not read.
  const [about,setAbout] = useState('');
  const [busy,setBusy] = useState(false);
  const [note,setNote] = useState('');
  const [notTaken,setNotTaken] = useState('');
  const connected = useOfficeStore(s=>s.wsStatus === 'connected');
  const box = useRef<HTMLElement>(null);
  // The question that was open last: its buttons go away with it, and the focus with them.
  const closed = useRef<''|'undo'|'leave'>('');
  const w = d.writeBack;
  const now = JSON.stringify([d.runId,w?.id,w?.state,w?.message,w?.undoAvailable,w?.undo?.id,w?.undo?.state,w?.undo?.message,w?.undo?.mayLeave,w?.undo?.left]);
  // While the answer to a yes is awaited it is that one which changes it.
  const changed = !!asking && !busy && about !== now;
  const guardName = asking && !changed ? `write-back-${asking} ${d.runId} ${w?.id ?? ''} ${w?.undo?.id ?? ''}` : '';
  const cooling = useGuardCooling(guardName);
  const showing = JSON.stringify([asking, now]);
  const onChanged = useCallback(() => setNotTaken(''), []);
  const second = useSecondPress<string>(guardName ? [showing] : [], onChanged);
  useEffect(() => {
    const at = document.activeElement;
    // Not from wherever the user has gone meanwhile.
    const away = !box.current || (!!at && at !== document.body && !box.current.contains(at));
    if (asking) {
      closed.current = asking;
      if (!away) box.current?.querySelector<HTMLElement>('[data-cancel]')?.focus();
      return;
    }
    const was = closed.current;
    closed.current = '';
    if (!was || away || !box.current) return;
    // Closed while the answer is awaited: until it is there no button of it can be used.
    if (busy) { box.current.focus(); return; }
    // Back to a button that only asks; never to one that does something.
    (box.current.querySelector<HTMLElement>(`[data-asks="${was}"]`) ?? box.current.querySelector<HTMLElement>('[data-asks]') ?? box.current).focus();
  }, [asking,busy,changed]);
  const ask = (what:'undo'|'leave') => { setNote(''); setNotTaken(''); setAbout(now); setAsking(what); };
  if (!w?.message && !asking) return null;
  const act = async (leaveUndo?:string) => {
    if (busy || changed || !connected || !w?.id) return;
    setBusy(true);
    setNote('');
    setNotTaken('');
    try {
      await apiClient.undoWriteBack(d.sessionId, d.runId, {revision:d.revision, writeBackId:w.id, ...(leaveUndo ? {leaveUndo} : {})});
    } catch(e) { setNote(e instanceof Error ? e.message : leaveUndo ? '没有记下你的决定，请刷新后再试。' : '没有撤销，请刷新后再试。'); }
    const state = useOfficeStore.getState();
    if (state.activeSession?.id === d.sessionId) await state.refreshRecoveries();
    setBusy(false);
    setAsking('');
  };
  const confirmAct = (kind:'undo'|'leave', waited:boolean) => {
    if (busy || changed || !connected || !w?.id) return false;
    const label = kind === 'leave' ? '我看过了，就这样继续' : '确认撤销';
    const notDone = kind === 'leave' ? '没有继续' : '没有撤销';
    if (!waited || second.press(showing, showing, false, waited) !== 'agree') {
      setNotTaken(whyNot('just-changed', notDone, '写回结果', label));
      return false;
    }
    setNotTaken('');
    void act(kind === 'leave' ? w?.undo?.id : undefined);
    return true;
  };
  return <section ref={box} tabIndex={-1} aria-label="写回结果" data-focus-place {...oneClickPerBurst} className="rounded-md bg-ao-subtle p-2 space-y-1">
    <p className="whitespace-pre-line text-ao-primary">{w?.message}</p>
    {w?.undo?.message && <p className="select-text">{w.undo.message}</p>}
    {w && <WriteBackFileList writeBack={w}/>}
    {note && <p role="alert" className="text-amber-700 dark:text-amber-400">{note}</p>}
    {changed && <p role="alert">情况变了，请重新看上面写的，再决定要不要做。
      <button data-cancel className={button} onClick={()=>{ setNotTaken(''); setAsking(''); }}>好的</button></p>}
    {asking==='leave' && !changed && <p>上次撤销没有做完，上面写着每个文件现在的样子。确认以后，程序不改这些文件，新的任务就从现在的样子开始；以后仍然可以再撤销一次。
      <button data-cancel className={button} onClick={()=>{ setNotTaken(''); setAsking(''); }}>{busy?'关闭':'取消'}</button>
      <button
        className={`${primary} border border-transparent${cooling && !busy && connected ? ` ${GUARD_COOLING_CLASS}` : ''}`}
        disabled={busy || !connected}
        aria-disabled={busy || !connected || cooling || undefined}
        {...agreesTo(guardName, (waited)=>confirmAct('leave', waited), (why)=>setNotTaken(whyNot(why, '没有继续', '写回结果', '我看过了，就这样继续')))}
      >
        {busy ? '正在记下…' : <GuardLabel label="我看过了，就这样继续" cooling={cooling && connected} />}
      </button></p>}
    {asking==='undo' && !changed && <p>把这些文件恢复成写回之前的内容？你写回以后又改过的文件不会动。
          <button data-cancel className={button} onClick={()=>{ setNotTaken(''); setAsking(''); }}>{busy?'关闭':'取消'}</button>
          <button
            className={`${primary} border border-transparent${cooling && !busy && connected ? ` ${GUARD_COOLING_CLASS}` : ''}`}
            disabled={busy || !connected}
            aria-disabled={busy || !connected || cooling || undefined}
            {...agreesTo(guardName, (waited)=>confirmAct('undo', waited), (why)=>setNotTaken(whyNot(why, '没有撤销', '写回结果', '确认撤销')))}
          >
            {busy ? '正在撤销…' : <GuardLabel label="确认撤销" cooling={cooling && connected} />}
          </button></p>}
    {notTaken && <p role="alert" data-testid="write-back-not-meant" className="text-ao-caption text-red-600 dark:text-red-400">{notTaken}</p>}
    {w?.undoAvailable && !asking && <button data-asks="undo" className={button} disabled={busy || !connected} onClick={()=>ask('undo')}>{w.undo?.mayLeave || w.undo?.left ? '再撤销一次' : '撤销这次写回'}</button>}
    {w?.undo?.mayLeave && !asking && <button data-asks="leave" className={button} disabled={busy || !connected} onClick={()=>ask('leave')}>就按现在的样子继续</button>}
  </section>;
}

export function DeliveryCard({item:d}:{item:DeliveryReceipt}) {
  const [checking,setChecking] = useState(false);
  const [note,setNote] = useState('');
  const connected = useOfficeStore(s=>s.wsStatus === 'connected');
  const openSettings = useOfficeStore(s=>s.openSettings);
  const threads = useOfficeStore(s=>s.threads);
  const [title,hint] = d.quality?.state==='conflict' ? ['需要独立复核',''] : wordsOf(d,threads);
  const past = pastRun(groupThreadsIntoRuns(threads),d.runId);
  const chosen = useOfficeStore(s=>s.selectedRunId===d.runId);
  const goesOn = ['ACTIVE','RETURNED'].includes(d.reason);
  const configure = d.quality?.state!=='conflict' && ['CHECK_PERMISSION','REVIEW_UNAVAILABLE'].includes(d.reason);
  const organize = d.quality?.state!=='conflict' && ['REVIEW_NOT_PERMITTED','REVIEW_RANK'].includes(d.reason);
  const replan = d.quality?.state==='conflict' || ['WORK_INCOMPLETE','REWORK','INCOMPLETE_DIFF','INSUFFICIENT_EVIDENCE','REVIEW_GIT_SILENT','REVIEW_GIT_FAILED','TARGET_CHANGED','TASK_ENDED'].includes(d.reason) || organize;
  const unanswered = d.quality?.state!=='conflict' && ['REVIEW_GIT_SILENT','REVIEW_GIT_FAILED'].includes(d.reason);
  const check = async () => {
    if (checking || !connected) return;
    setChecking(true);
    setNote('');
    try {
      await apiClient.checkDelivery(d);
      const state = useOfficeStore.getState();
      if (state.activeSession?.id === d.sessionId) await state.refreshRecoveries();
    } catch(e) { setNote(e instanceof Error ? e.message : '请刷新后重新核对。'); }
    finally { setChecking(false); }
  };
  const values = [
    ['执行', {working:goesOn ? openRunWords(d,threads).word : '进行中',returned:'已回传',incomplete:'未全部交付',unknown:'待核对'}[d.execution]],
    ['验收', {waiting:'待验收',passed:'通过',rework:'需返工',blocked:'受阻',none:'不适用'}[d.review]],
    ['合入', {pending:'待合入',merged:'已合入',none:'未合入',unknown:'不确定'}[d.integration]],
  ];
  return (
    <article tabIndex={-1} data-delivery-run={d.runId} data-testid="delivery-card" data-reason={d.reason}
      className="rounded-xl border border-ao-hairline bg-ao-surface text-ao-secondary p-3 space-y-2 text-ao-body leading-5 [overflow-wrap:anywhere]">
      <header className="flex items-center flex-wrap gap-x-2">
        <GitBranch size={14} className={d.attention?'text-amber-600':'text-ao-secondary'}/>
        <h3 data-testid="delivery-title" className="font-semibold text-ao-body text-ao-primary">{!connected && goesOn && BEFORE}{title}</h3>
        <code className="ml-auto text-ao-caption select-text">{d.candidate?.slice(0,12) || d.runId}</code>
      </header>
      {past && <PastRound index={past.index} back={chosen}/>}
      <div className="grid grid-cols-3 rounded-lg bg-ao-subtle py-2 divide-x divide-ao-hairline">
        {values.map(([label,value],i)=>(
          <div key={label} className="px-2"><div className="text-ao-caption flex items-center gap-1">
            <span className="font-mono-tabular text-ao-secondary">0{i+1}</span>{label}</div>
            <span className="font-medium text-ao-primary">{value}</span>
            {label==='执行' && d.total>0 && <span> {d.completed}/{d.total}</span>}
          </div>
        ))}
      </div>
      {unanswered
        ? <p data-testid="delivery-git" className="flex items-start gap-1.5"><CircleHelp size={14} className="mt-[3px] shrink-0" aria-hidden="true"/><span>{hint}</span></p>
        : <p>{d.quality?.state==='conflict'?'主控参与过执行，未调用复核模型，也没有合入。':hint}</p>}
      {!!d.unfinished?.length && <p data-testid="unfinished" className="font-medium text-ao-primary">⚠️ 有成员因为账号的用量或付款问题停下了，这些任务可能没做完：{d.unfinished.join('、')}。{d.reason==='AWAITING_MERGE' && '要不要用这个结果，请看过改动再决定。'}</p>}
      <WriteBackResult item={d}/>
      {d.quality && <QualityMatrix key={d.quality.sha} report={d.quality} runId={d.runId} required={d.authorized}/>}
      {d.usage && <UsageCard usage={d.usage}/>}
      <Evidence item={d}/>
      <details>
        <summary className="cursor-pointer w-fit text-ao-primary">提交与检查 · {d.verified.join('、') || '暂无通过记录'}</summary>
        <div className="pt-1 select-text">
          <p>目标分支 · {d.target || '待核对'}</p>
          <p>基线 · <code>{d.baseline || '未知'}</code></p>
          <p>候选 · <code>{d.candidate || '尚无候选'}</code></p>
          {d.branch && d.integration !== 'merged' && <p>候选分支 · <code>{d.branch}</code></p>}
          <p>审批时允许 · {d.authorized.join('、') || '无记录'}</p>
          <p>同一 SHA 的本地检查通过 · {d.verified.join('、') || '无记录'}</p>
          {d.canCheck && <p>目标分支里有验收过的提交才补记，最多生成一张下一阶段待确认卡，不自动开工。</p>}
        </div>
      </details>
      {note && <p role="alert" className="text-amber-700 dark:text-amber-400">{note}</p>}
      <footer className="flex flex-wrap items-center gap-2">
        {d.canCheck && <button className={primary} disabled={checking || !connected} onClick={() => void check()}>
          {checking ? '正在核对…' : '只核对目标'}</button>}
        {configure && <button className={primary} onClick={()=>openSettings('routing')}>查看工作区授权</button>}
        {organize && <button className={primary} onClick={()=>openSettings('org')}>打开组织架构</button>}
        {replan && <button className={primary} onClick={()=>replanFromRun(d.runId)}>带回原指令 · 不发送</button>}
        <button className={button+' flex items-center gap-1'} onClick={()=>exportReceipt(d)}>
          <Download size={13}/>导出接班单</button>
      </footer>
    </article>
  );
}

export function DeliveryBoard({rows}:{rows:DeliveryReceipt[]}) {
  const focus = useOfficeStore(s=>s.deliveryFocus);
  const openHistory = useOfficeStore(s=>s.setHistoryDrawerOpen);
  if (!rows.length) return null;
  const waiting = rows.filter(d=>d.attention);
  const first = rows.find(row=>row.runId===focus && row.attention) ?? rows[0];
  const rest = rows.filter(row=>row!==first);
  return <section aria-label="交付回执" className="space-y-2">
    <div className="flex items-center gap-1 text-ao-body text-ao-secondary">
      <Inbox size={14}/>交付回执
      <button type="button" onClick={()=>openHistory(true)} className="ml-auto rounded-md px-2 py-0.5 hover:bg-ao-hover hover:underline">
        这一轮待你处理 · {waiting.length} ↗
      </button>
    </div>
    <DeliveryCard key={first.runId} item={first}/>
    {rest.length>0 && <details className="space-y-2">
      <summary className="cursor-pointer text-ao-body text-ao-secondary">其他批次 · {rest.length}</summary>
      {rest.map(item=><DeliveryCard key={item.runId} item={item}/>)}
    </details>}
  </section>;
}

export function PendingList() {
  const [pending,setPending] = useState<DeliveryReceipt[]>([]);
  const [failed,setFailed] = useState(false);
  const sessions = useOfficeStore(s=>s.sessions);
  const deliveries = useOfficeStore(s=>s.deliveries);
  const switchSession = useOfficeStore(s=>s.switchSession);
  useEffect(()=>{
    let current = true;
    apiClient.pendingDeliveries().then(rows=>{ if(current){setPending(rows);setFailed(false);} })
      .catch(()=>{if(current)setFailed(true);});
    return ()=>{current=false;};
  },[deliveries]);
  if (failed) return <p className="p-3 text-ao-body text-ao-muted">暂时无法读取待办，请重新打开历史。</p>;
  if (!pending.length) return null;
  return <section className="p-3 space-y-2 text-ao-body text-ao-secondary">
    <h3 className="font-semibold text-ao-primary">等你处理 · {pending.length}</h3>
    {pending.map(d=><div key={d.runId} className="border border-ao-hairline rounded-lg p-2">
      <button className="text-left w-full hover:underline" onClick={()=>void switchSession(d.sessionId,d.runId)}>
        <span className="block truncate">{sessions.find(s=>s.id===d.sessionId)?.title || '查看会话'}</span>
        <span className="text-ao-primary">{wordsOf(d,[])[0]} <ArrowUpRight className="inline" size={13}/></span>
      </button>
      <div className="flex items-center flex-wrap gap-1 mt-1">
        <code>{d.candidate?.slice(0,12)}</code>
        <button className="ml-auto hover:underline" onClick={()=>exportReceipt(d)}>导出接班单</button>
      </div>
      <p className="break-all">目标 {d.target || '未知'} · 授权 {d.authorized.join('、') || '未记录'}</p>
    </div>)}
  </section>;
}
