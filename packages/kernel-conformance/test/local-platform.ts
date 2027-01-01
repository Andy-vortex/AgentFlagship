import { lstatSync, readdirSync, readFileSync, readlinkSync, rmSync } from 'node:fs';
import path from 'node:path';
import { until, type DeliveryReceipt } from '../src/flow.js';
import { deliver, recoveryOf, type Work } from './local.js';

// What the platform files on local folder projects share: a look at a folder down to its bytes, and the user's clicks.

/** The path as it is: without it Windows takes a dot or a space off the end of a name and finds devices in others. */
export const raw = (file: string): string => process.platform === 'win32' ? '\\\\?\\' + path.resolve(file) : file;

/**
 * Every entry of the folder by its name as the disk gives it: what it is, its bytes, and on Linux and macOS its
 * permission bits. No link is followed. The repository of a copy, which Git works in meanwhile, is left out.
 */
export function tree(folder: string, rel = ''): Record<string, string> {
  const out: Record<string, string> = {};
  for (const name of readdirSync(raw(path.join(folder, rel))).sort()) {
    if (name === '.git') continue;
    const at = rel ? rel + '/' + name : name;
    const file = raw(path.join(folder, at));
    const stat = lstatSync(file);
    const mode = process.platform === 'win32' ? '' : (stat.mode & 0o777).toString(8) + ' ';
    if (stat.isSymbolicLink()) out[at] = 'link to ' + readlinkSync(file);
    else if (stat.isDirectory()) Object.assign(out, { [at + '/']: 'folder' }, tree(folder, at));
    else out[at] = mode + bytes(readFileSync(file));
  }
  return out;
}

/** Bytes that a failed comparison can show: as text where that says all of them. */
export function bytes(data: Buffer | string): string {
  const all = Buffer.from(data);
  const text = all.toString('utf8');
  return Buffer.from(text).equals(all) ? JSON.stringify(text) : 'base64 ' + all.toString('base64');
}

/** The run is over, or waits for the user. */
export const ended = (d: DeliveryReceipt): boolean => !['ACTIVE', 'RETURNED'].includes(d.reason);
/** And its result was tried on the user's folder. */
export const tried = (d: DeliveryReceipt): boolean => ended(d) && !!(d as any).writeBack;

/** Where the last member works. */
export const memberIn = (p: Work): string => String(p.kernel.calls().filter(c => c.event === 'worker').at(-1)!.cwd);

/**
 * As `deliver`, any number of times in one session: `meanwhile` runs once this member has written its files, and the
 * member does not end before `meanwhile` has.
 */
export async function deliverWhile(p: Work, files: Record<string, string>, meanwhile: () => Promise<void> | void): Promise<string> {
  rmSync(path.join(p.kernel.root, 'go'), { force: true });
  const waiting = () => p.kernel.calls().filter(c => c.event === 'waiting-file').length;
  const before = waiting();
  return deliver(p, files, async () => {
    await until(() => waiting() > before, 'the member to have written its files');
    await meanwhile();
  });
}

export interface OverwriteDecision { path: string; choice: 'useMember' | 'keepMine'; seen?: string }

/** Reads both sides and the `seen` credential of one conflict file without writing anything. */
export async function conflictContent(p: Work, run: string, filePath: string): Promise<{ status: number; body: any; headers: Headers }> {
  return p.kernel.api<any>('POST /api/sessions/{id}/recoveries/{runId}/conflict-content',
    { params: { id: p.sessionId, runId: run }, body: { path: filePath } });
}

/** The user's click in the recovery list, on what it shows now. */
export async function click(p: Work, run: string, action: 'publish' | 'overwrite' | 'end', decisions?: OverwriteDecision[]): Promise<{ status: number; body: any }> {
  const now = await recoveryOf(p, run);
  return p.kernel.api<any>('POST /api/sessions/{id}/recoveries/{runId}', { params: { id: p.sessionId, runId: run },
    body: {
      action, revision: now.revision, expectedSha: now.expectedSha, idempotencyKey: `${action}-${now.revision}`,
      ...(action === 'end' ? {} : { shown: now.shown }),
      ...(decisions ? { decisions } : {}),
    } });
}

export const undo = (p: Work, run: string, receipt: any): Promise<{ status: number; body: any }> =>
  p.kernel.api<any>('POST /api/sessions/{id}/deliveries/{runId}/undo',
    { params: { id: p.sessionId, runId: run }, body: { revision: receipt.revision, writeBackId: receipt.writeBack.id } });

/** What the session shows the user, as text. */
export const told = async (p: Work): Promise<string> =>
  JSON.stringify((await p.kernel.api<any>('GET /api/sessions/{id}', { params: { id: p.sessionId } })).body);
