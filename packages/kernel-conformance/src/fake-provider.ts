import http from 'node:http';
import type { AddressInfo } from 'node:net';

/** A loopback OpenAI-compatible endpoint with one model, for provider tests. Answers only GET /models. */
export async function startFakeProvider(t: { after(fn: () => unknown): void }): Promise<{ baseUrl: string; requests: string[] }> {
  const requests: string[] = [];
  const server = http.createServer((req, res) => {
    requests.push(req.method + ' ' + req.url);
    if (req.method === 'GET' && req.url?.endsWith('/models')) {
      res.writeHead(200, { 'Content-Type': 'application/json' });
      res.end(JSON.stringify({ object: 'list', data: [{ id: 'stub-model', object: 'model' }] }));
      return;
    }
    res.writeHead(404, { 'Content-Type': 'application/json' });
    res.end('{"error":"not found"}');
  });
  server.listen(0, '127.0.0.1');
  await new Promise(resolve => server.once('listening', resolve));
  t.after(() => new Promise<void>(resolve => { server.closeAllConnections(); server.close(() => resolve()); }));
  return { baseUrl: 'http://127.0.0.1:' + (server.address() as AddressInfo).port + '/v1', requests };
}
