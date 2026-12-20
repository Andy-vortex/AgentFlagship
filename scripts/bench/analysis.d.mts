export type Arm='single'|'fixed'|'advice';
export type Stage='pilot'|'full';
export type Group='ABC'|'A'|'B'|'C'|'D';
export type Manifest={protocolVersion:number;protocolHash:string;cases:{id:string;name:string;taskHash:string}[]};
type Limits={currency:string;calls:number;seconds:number;cost:number};
type Budget={currency:string|null;attempted:number;limit:Limits|null;calls:number|null;cost:number|null;seconds:number|null};
type Metrics={expected:number;attempted:number;pass:number;failed:number;firstPass:number;
  rate:number|null;minutes:number|null;currency:string|null;costPerPass:number|null};
type Issue={row:number;id:string;arm:Arm;repeat:number;reasons:string[]};
export type Outcome='aborted'|'passed'|'failed'|'unknown'|'pending';
export type Inspection={matrix:{id:string;name:string;arms:Record<Arm,Outcome[]>}[];stage:Stage;protocolVersion:number;protocolHash:string;attempted:number;expected:number;legacy:boolean;
  decision:'hold'|'stop'|'manual-review';reason:string;issues:string[];flagged:Issue[];
  autoRouting:false;next:{hold:true;reason:string}|{hold:false;manualOnly:true;arm:Arm;id:string;repeat:number};
  budgets:Record<Arm,Budget>;groups:Record<Group,Record<Arm,Metrics>>};
export type Sheet={stage:Stage;protocolVersion:number;protocolHash:string;approved:boolean;limits:Record<Arm,Limits>|null;
  records:{id:string;arm:Arm;repeat:number;status:string;finalPass:boolean|null}[]};
export function createProtocol(manifest:Manifest):{
  schedule(stage:Stage):Sheet;inspect(doc:unknown):Inspection;report(doc:unknown):Inspection;nextTrial(doc:unknown):Inspection['next'];
};
