// TEMPORARY timing probe for the verify-errors-browser teardown hang (branch ui/w-errors-teardown). Removed before
// the final commit. Writes to stderr only; the Python scripts read the fixture's stdout.
import http from 'node:http';
import type net from 'node:net';
import { createRequire } from 'node:module';
import { resolve } from 'node:path';

const require = createRequire(resolve('packages/kernel/package.json'));
const { WebSocketServer } = require('ws');
let term = 0;
const out = (s: string) => process.stderr.write(`[probe ${term ? '+' + (Date.now() - term) + 'ms' : new Date().toISOString()}] ${s}\n`);
type Info = { id: number; port?: number; opened: number; active?: string; requests: number; upgraded: boolean; lastReq?: string };
const sockets = new Map<net.Socket, Info>();
let wss: any;
const dump = (why: string) => {
  const list = [...sockets.values()].map(i => `#${i.id}:${i.port} age=${Date.now() - i.opened}ms${i.upgraded ? '(ws)' : ''} reqs=${i.requests} active=${i.active ?? '-'} last=${i.lastReq ?? '-'}`);
  const ws = wss ? [...wss.clients].map((c: any) => `ws readyState=${c.readyState}`) : [];
  out(`${why}: open sockets=${sockets.size} [${list.join('; ')}] wss.clients=${wss?.clients?.size} [${ws.join('; ')}]`);
};
const origWssClose = WebSocketServer.prototype.close;
WebSocketServer.prototype.close = function (cb?: () => void) {
  wss = this;
  out(`wss.close called; tracked clients=${this.clients?.size}`);
  return origWssClose.call(this, () => { out('wss closed'); cb?.(); });
};
const origHandleUpgrade = WebSocketServer.prototype.handleUpgrade;
WebSocketServer.prototype.handleUpgrade = function (...args: unknown[]) { wss = this; return origHandleUpgrade.apply(this, args); };
const origHttpClose = http.Server.prototype.close;
http.Server.prototype.close = function (cb?: (e?: Error) => void) {
  out('httpServer.close called');
  dump('at httpServer.close');
  return origHttpClose.call(this, (e?: Error) => { out('httpServer closed'); cb?.(e); });
};
const origListen = http.Server.prototype.listen;
http.Server.prototype.listen = function (...args: unknown[]) {
  let n = 0;
  this.on('connection', (s: net.Socket) => {
    const info: Info = { id: ++n, port: s.remotePort, opened: Date.now(), requests: 0, upgraded: false };
    out(`connection #${info.id} from client port ${s.remotePort} at ${new Date().toISOString()}`);
    sockets.set(s, info);
    if (term) out(`new connection #${info.id}`);
    s.on('close', () => { sockets.delete(s); if (term) out(`connection #${info.id} closed (reqs=${info.requests})`); });
  });
  this.on('request', (req: http.IncomingMessage, res: http.ServerResponse) => {
    const info = sockets.get(req.socket);
    const name = `${req.method} ${req.url?.split('?')[0]}`;
    if (info) { info.requests++; info.active = name; info.lastReq = name; }
    out(`request on #${info?.id}: ${name}`);
    res.on('finish', () => { if (info) info.active = undefined; if (term) out(`response done on #${info?.id}: ${name} ${res.statusCode} connection=${String(res.getHeader('connection') ?? '')}`); });
  });
  this.on('upgrade', (req: http.IncomingMessage) => {
    const info = sockets.get(req.socket);
    if (info) info.upgraded = true;
    if (term) out(`upgrade on #${info?.id}`);
  });
  return origListen.apply(this, args as never);
};
process.prependListener('SIGTERM', () => {
  term = Date.now();
  out('SIGTERM received');
  dump('at SIGTERM');
  const timer = setInterval(() => dump('still running'), 1000);
  timer.unref();
});
process.on('exit', () => out('process exit'));
