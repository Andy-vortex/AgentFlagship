import { realpathSync } from 'node:fs';
import type { ProposedTask } from '@agent-office/shared';
import type { RunAttempt } from './run-evidence.js';
import type { RunReviewReason, VerifiedCheck } from './run-review.js';

// One budget per task, not per member, thread, or recovery.
export const MAX_DELIVERY_ATTEMPTS = 6;
export function attemptLimit(saved?:number) {
  return saved && Number.isSafeInteger(saved) && saved>0 ? Math.min(saved, MAX_DELIVERY_ATTEMPTS) : MAX_DELIVERY_ATTEMPTS;
}

/**
 * The checkout folder as a stack trace may spell it: as given and as the file system resolves it
 * (on Windows a temporary folder may be given in its short 8.3 form and printed in its long one).
 * Either separator is accepted on Windows, and the drive letter in either case.
 */
export function checkoutPrefix(cwd:string, platform:NodeJS.Platform=process.platform, resolve:(p:string)=>string=realpathSync.native):string {
  const spellings=new Set([cwd]);
  try { spellings.add(resolve(cwd)); } catch { /* The folder may be gone; keep the given spelling. */ }
  const windows=platform==='win32';
  const patterns=[...spellings].map(path=>{
    const parts=(windows?path.split(/[\\/]/):path.split('/')).map(part=>part.replace(/[.*+?^$()|[\]{}\\]/g,'\\$&'));
    const drive=windows ? /^([A-Za-z]):$/.exec(parts[0] ?? '') : null;
    if (drive) parts[0]='['+drive[1].toLowerCase()+drive[1].toUpperCase()+']:';
    return parts.join(windows?'[\\\\/]':'/');
  });
  return '(?:'+patterns.join('|')+')'+(windows?'[\\\\/]':'/');
}

// A check log is untrusted. Carry only a recognised failure class, numeric location
// and the relative name of a file in a single actual delivery. Never copy log text.
export function repairReasons(checks:VerifiedCheck[], sha:string, attempts:RunAttempt[], tasks:ProposedTask[], cwd:string):RunReviewReason[] {
  if (checks.some(c=>c.sha!==sha || c.environmentMissing || c.exitCode===null || c.outputTruncated)) return [];
  const latest=new Map(attempts.filter(a=>!a.invalidated && a.after && a.receipt==='PASSED').map(a=>[a.taskId,a]));
  const reasons:RunReviewReason[]=[];
  const prefix=checkoutPrefix(cwd);
  for (const check of checks.filter(c=>c.exitCode!==0)) {
    const log=check.output ?? '';
    if (/\b(?:TS2307|TS2688|TS7016|MODULE_NOT_FOUND|ERR_MODULE_NOT_FOUND)\b|Cannot find (?:module|package)|command not found/i.test(log)) return [];
    const kind=/\b(AssertionError|TypeError|SyntaxError|RangeError|ReferenceError|ERR_ASSERTION|TS\d{4,5})\b/.exec(log)?.[1];
    if (!kind || !['test','typecheck','build'].includes(check.name)) return [];
    const hits=new Map<string,string>();
    for (const [id,a] of latest) {
      for (const file of a.files ?? []) {
        if (!/^[\w./-]{1,240}$/.test(file)) continue;
        const escaped=file.split('/').map(part=>part.replaceAll('.', '\\.')).join(process.platform==='win32'?'[\\\\/]':'/');
        const pattern=new RegExp('(?:^|[\\s(])(?:'+prefix+')?'+escaped+'(?::|\\()(\\d{1,7})(?:[:,](\\d{1,6}))?','m');
        const found=pattern.exec(log);
        if(found) hits.set(id,file+':'+found[1]+(found[2]?':'+found[2]:''));
      }
    }
    if(hits.size!==1) return [];
    const [id,location]=[...hits][0];
    const task=tasks.find(t=>t.id===id);
    if(!task || task.role==='verify' || task.role==='design' || !task.writeScope?.length) return [];
    const count=task.acceptanceCriteria?.length || 1;
    reasons.push({message:check.name+' 退出码 '+check.exitCode+'；'+kind+'，位置 '+location+'。只修正相关错误，重新提交后重新执行全部已授权检查。',
      taskIds:[id],criterionIds:Array.from({length:count},(_,i)=>id+':'+(i+1)),evidenceIds:['diff','check:'+check.name]});
  }
  return reasons;
}

// Raising the automatic correction budget must not increase manual crash relays.
export const MAX_RELAY_ATTEMPTS = 3;
export function retriesLeft(attempts:RunAttempt[],saved?:number) {
  const exits=attempts.filter(a=>a.checkpoint?.kind==='cli-exit').length;
  return Math.max(0,Math.min(attemptLimit(saved)-attempts.length,
    exits ? MAX_RELAY_ATTEMPTS-exits : MAX_DELIVERY_ATTEMPTS));
}
