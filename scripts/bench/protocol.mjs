import { createHash } from 'node:crypto';
import { existsSync, readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { createProtocol } from './analysis.mjs';
import { join, dirname, resolve } from 'node:path';

const hash=data=>createHash('sha256').update(data).digest('hex');
const dir=dirname(fileURLToPath(import.meta.url));
const root=resolve(dir,'../..');
export const protocolVersion=3;
export const cases=JSON.parse(readFileSync(join(dir,'cases.json')));
const judges=['judge.mjs','protocol.mjs','analysis.mjs','run.mjs'];
const rustFiles=[...new Set(cases.map(c=>c.rustFile).filter(Boolean))];
const digestRust=rel=>{
  const full=join(root,rel);
  return existsSync(full)?hash(readFileSync(full)):hash('pending:'+rel);
};
export const protocolHash=hash(
  'v'+protocolVersion+':'+JSON.stringify(cases)
  +judges.map(file=>hash(readFileSync(join(dir,file)))).join('')
  +rustFiles.map(digestRust).join('')
);

// Send only public problem titles and fingerprints to the browser. No judges or solutions.
export const manifest={protocolVersion,protocolHash,cases:cases.map(c=>({id:c.id,name:c.name,taskHash:hash(JSON.stringify(c))}))};
export const {schedule,report,nextTrial,inspect}=createProtocol(manifest);
