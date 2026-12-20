import type http from 'node:http';
import type { WebSocketServer } from 'ws';

/**
 * How long requests that are already being answered, and WebSockets that were asked to close, get
 * to finish once the kernel stops. Answers on loopback take milliseconds; 2 s leaves room for a slow
 * one while the whole close stays well inside the 5 s the fatal-exit path allows (fatal-exit.ts) and
 * the desktop app's stop grace.
 */
export const SHUTDOWN_GRACE_MS = 2000;

export interface RequestTracker {
  /** Resolves once no request is being answered. */
  idle(): Promise<void>;
}

/** Counts the requests the server is answering, so a stop can wait for exactly those. */
export function trackRequests(server: http.Server): RequestTracker {
  let active = 0;
  let waiters: Array<() => void> = [];
  server.on('request', (_request: http.IncomingMessage, response: http.ServerResponse) => {
    active++;
    // 'close' follows a finished response and a connection that went away alike.
    response.once('close', () => {
      active--;
      if (active === 0) {
        const done = waiters;
        waiters = [];
        for (const resolve of done) resolve();
      }
    });
  });
  return { idle: () => active === 0 ? Promise.resolve() : new Promise<void>(resolve => waiters.push(resolve)) };
}

/**
 * Closes the HTTP server and its WebSocket gateway in bounded time.
 *
 * `server.close()` stops accepting connections and ends idle keep-alive connections, but it waits
 * without limit for every other connection, and Node never counts a connection that has not sent
 * a request yet as idle (a browser keeps one in its pool after a page load). So: every WebSocket is
 * asked to close and the listener stops at once; requests being answered get up to `graceMs`;
 * then every connection still open, and every WebSocket that did not finish its close, is ended.
 */
export async function closeHttpServer(
  server: http.Server,
  wss: WebSocketServer,
  requests: RequestTracker,
  graceMs: number = SHUTDOWN_GRACE_MS,
): Promise<void> {
  const sockets = [...wss.clients];
  for (const socket of sockets) socket.close();
  const wssClosed = new Promise<void>(resolve => wss.close(() => resolve()));
  const serverClosed = new Promise<void>(resolve => server.close(() => resolve()));
  let timer: NodeJS.Timeout | undefined;
  const graceOver = new Promise<void>(resolve => { timer = setTimeout(resolve, graceMs); });
  await Promise.race([Promise.all([wssClosed, requests.idle()]), graceOver]);
  clearTimeout(timer);
  for (const socket of sockets) socket.terminate();
  server.closeAllConnections();
  await Promise.all([wssClosed, serverClosed]);
}
