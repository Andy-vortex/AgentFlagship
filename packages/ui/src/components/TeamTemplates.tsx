import { useRef, useState } from 'react';
import { AlertTriangle } from 'lucide-react';
import type { TeamCatalog, TeamPreview, TeamTemplate, WorkRole, CheckName } from '@agent-office/shared';
import { apiClient } from '../api/client';
import { describeFailure, unansweredHeadline, type ActionId } from '../api/errors';
import { useMemberRefText } from '../org/hooks';

const roles: Record<WorkRole,string> = { implement:'开发', design:'设计', docs:'文档', verify:'检查', other:'未标注' };
const checks: CheckName[] = ['test','typecheck','build'];
const button = 'ao-btn px-2 py-1 text-ao-body rounded-md disabled:opacity-50';

function download(template:TeamTemplate) {
  const url=URL.createObjectURL(new Blob([JSON.stringify(template,null,2)+'\n'],{type:'application/json'}));
  const a=document.createElement('a');
  a.download='agentflagship-team.json'; a.href=url; a.click();
  setTimeout(()=>URL.revokeObjectURL(url),2000);
}
export function TeamTemplates({ sessionId,planId,selected,onChange,disabled,onBusy,onEditing }: {
  sessionId:string;planId:string;selected?:TeamPreview;onChange:(choice?:TeamPreview)=>void;
  disabled:boolean;onEditing:(editing:boolean)=>void;onBusy:(busy:boolean)=>void;
}) {
  const refText=useMemberRefText();
  const [catalog,setCatalog]=useState<TeamCatalog>();
  const [draft,setDraft]=useState<TeamTemplate>();
  const [error,setError]=useState('');
  const [busy,setBusy]=useState(false);
  const sequence=useRef(0);
  function change(t?:TeamTemplate) {
    sequence.current++;
    onEditing(!!t); setDraft(t); setError(''); onChange();
  }
  async function run(action: ActionId, fn:()=>Promise<void>) {
    if (busy || disabled) return;
    setBusy(true); onBusy(true); setError('');
    try { await fn(); } catch (e) {
      const f = describeFailure(action, e);
      setError(f.unsure ? unansweredHeadline(f) : f.headline);
    }
    finally { setBusy(false); onBusy(false); }
  }
  const load=()=>run('loadTeamCatalog', async()=>{setCatalog(await apiClient.teamCatalog(sessionId,planId));});
  const apply=(value:unknown)=>run('previewTeamTemplate', async()=>{
    const id=++sequence.current;
    onEditing(true); onChange();
    const preview=await apiClient.teamPreview(sessionId,planId,value);
    if (id!==sequence.current) return;
    setDraft(preview.template); onChange(preview); onEditing(false);
  });
  const importFile=(file:File)=>run('importTeamTemplate', async()=>{
    change(); onEditing(true);
    if (file.size>16384) throw new Error('JSON 不能超过 16 KiB');
    let value:unknown;
    try { value=JSON.parse(await file.text()); } catch { throw new Error('不是有效的 JSON 文件'); }
    const preview=await apiClient.teamPreview(sessionId,planId,value);
    setDraft(preview.template); onChange(preview); onEditing(false);
  });
  return <details data-testid="team-templates" className="mt-2 border border-ao-hairline rounded-lg p-2 text-ao-body leading-5 text-ao-secondary"
    onToggle={e=>{if(e.currentTarget.open && !catalog && !busy)void load();}}>
    <summary className="cursor-pointer text-ao-primary font-medium">团队模板 · {selected?.template.name ?? '可选'}</summary>
    <fieldset disabled={busy || disabled} className="min-w-0 space-y-2 mt-2">
      <p>只套用到本轮方案，不改全局设置、不自动授权。单人指一名执行成员；所有模式均保留独立复核。</p>
      <p data-testid="team-no-positions">团队模板只管这一轮谁做哪类活，不带职位：导入或导出模板都不会改动组织架构。</p>
      {catalog && <>
        <p>当前主控：{refText(catalog.reviewer)} · 本项目已授权：{catalog.checks.join(' / ') || '无'}</p>
        <div className="flex flex-wrap gap-2">
          {catalog.builtins.map(b=><button key={b.name} type="button" disabled={!b.template} className={button}
            title={b.reason} onClick={()=>{if(b.template){setDraft(b.template);void apply(b.template);}}}>{b.name}</button>)}
        </div>
        {catalog.builtins.map(b=>b.reason && <p key={b.name}>{b.name}：{b.reason}</p>)}
      </>}
      <div className="flex flex-wrap gap-2">
        <label className={button+' cursor-pointer'}>导入 JSON<input hidden type="file" accept="application/json,.json" data-testid="team-import"
          onChange={e=>{const file=e.target.files?.[0];e.currentTarget.value='';if(file)void importFile(file);}}/></label>
        <button type="button" className={button} onClick={()=>void load()}>刷新成员</button>
        {(draft || error) && <button type="button" className={button} onClick={()=>change()}>清除模板</button>}
      </div>
      {draft && catalog && <div className="space-y-2 rounded-lg bg-ao-hover p-2">
        <div className="flex flex-wrap gap-2">
          <input aria-label="模板名称" className="min-w-0 w-36 rounded-md px-2 bg-ao-surface" value={draft.name} maxLength={48}
            onChange={e=>change({...draft,name:e.target.value})}/>
          <select aria-label="模板路由" className="bg-ao-surface rounded-md px-1" value={draft.routing}
            onChange={e=>change({...draft,routing:e.target.value==='balanced'?'balanced':'by-role'})}>
            <option value="by-role">按角色顺序</option><option value="balanced">同角色均衡分配</option>
          </select>
        </div>
        {draft.members.map((m,i)=><div key={i} className="flex flex-wrap items-center gap-2">
          <select aria-label={'成员 '+(i+1)} value={m.id} className="rounded-md bg-ao-surface px-1"
            onChange={e=>change({...draft,members:draft.members.map((v,j)=>i===j?{...v,id:e.target.value}:v)})}>
            {[...new Set([...catalog.candidates,m.id])].map(id=><option key={id} value={id}>{refText(id)}</option>)}
          </select>
          {(Object.keys(roles) as WorkRole[]).map(role=><label key={role} className="inline-flex items-center gap-1">
            <input type="checkbox" checked={m.roles.includes(role)} onChange={e=>change({...draft,members:draft.members.map((v,j)=>i===j?
              {...v,roles:e.target.checked?[...v.roles,role]:v.roles.filter(r=>r!==role)}:v)})}/>{roles[role]}</label>)}
        </div>)}
        <div className="flex flex-wrap gap-3">最低验收要求
          {checks.map(check=><label key={check} className="inline-flex items-center gap-1"><input type="checkbox" checked={draft.acceptance.checks.includes(check)}
            onChange={e=>change({...draft,acceptance:{independent:true,checks:e.target.checked?[...draft.acceptance.checks,check]:draft.acceptance.checks.filter(c=>c!==check)}})}/>{check}</label>)}
        </div>
        <button className={button} type="button" onClick={()=>void apply(draft)}>校验并套用</button>
        {!selected && <p>编辑尚未套用，校验成功后才能按模板派发。</p>}
      </div>}
      {error && <p role="alert" className="flex items-start gap-1.5 text-amber-700 dark:text-amber-300">
        <AlertTriangle className="mt-1 w-3.5 h-3.5 shrink-0" aria-hidden="true"/><span className="min-w-0 break-words">{error}</span></p>}
      {busy && <p role="status">正在校验团队与项目记录…</p>}
      {selected && <div data-testid="team-preview" className="space-y-1 text-ao-primary">
        <p>复核：{refText(selected.reviewer)} · 实际检查：{selected.required.join(' / ')}</p>
        {selected.assignments.map(a=><p key={a.taskId} className="break-words">{a.taskId} → {refText(a.member)} · {roles[a.role]} · 首次回传 {a.first}/{a.tasks} · {a.tasks<5?'样本不足，不推荐':a.recommended?'同角色实绩支持':'仅按模板分配，不推荐'}</p>)}
        {selected.warnings.map(w=><p key={w}>{w}</p>)}
        <button type="button" className={button} onClick={()=>download(selected.template)}>导出模板 JSON</button>
      </div>}
    </fieldset>
  </details>;
}
