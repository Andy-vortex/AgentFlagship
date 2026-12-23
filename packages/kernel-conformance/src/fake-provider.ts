import http from 'node:http';
import type { AddressInfo } from 'node:net';

/**
 * How the fake provider answers `POST …/chat/completions`, opt-in: without `chat` that route is a
 * 404 as before. JSON for `"stream": false` (or none), Server-Sent Events for `"stream": true`; both
 * report usage with OpenAI's field names (`prompt_tokens`, `completion_tokens`, `total_tokens`,
 * `prompt_tokens_details.cached_tokens`), the SSE one in its last chunk before `[DONE]`.
 */
export interface FakeChat {
  /** The answer; default 'stub provider answer'. */
  text?: string;
  /** Model name in the response; default the request's `model`. */
  model?: string;
  promptTokens?: number;
  completionTokens?: number;
  /** Reported as `prompt_tokens_details.cached_tokens` when set. */
  cachedTokens?: number;
  /** Answer with this status and an OpenAI-style error body instead (for example 401, 500). */
  status?: number;
  /** Take the request and never answer it; the client ends it (see FakeChatRequest.dropped). */
  hang?: boolean;
  /** Pieces the SSE answer is split into; default 4. */
  pieces?: number;
}

/** One chat request the fake provider received. */
export interface FakeChatRequest {
  stream: boolean;
  authorization?: string;
  body: { model?: string; messages?: Array<{ role: string; content: unknown }>; stream?: boolean; [key: string]: unknown };
  /** The connection closed before the answer was complete. */
  dropped: boolean;
}

export interface FakeProvider {
  baseUrl: string;
  /** `METHOD url` of every request. */
  requests: string[];
  /** Body of every `POST …/chat/completions` (only with `chat`). */
  chatRequests: FakeChatRequest[];
  /** Replaces the chat answer for later requests (turns the route on if it was off). */
  setChat(chat: FakeChat): void;
}

function chatAnswer(chat: FakeChat, request: FakeChatRequest['body']) {
  const text = chat.text ?? 'stub provider answer';
  const promptTokens = chat.promptTokens ?? 17;
  const completionTokens = chat.completionTokens ?? 5;
  const usage = {
    prompt_tokens: promptTokens, completion_tokens: completionTokens, total_tokens: promptTokens + completionTokens,
    ...(chat.cachedTokens !== undefined ? { prompt_tokens_details: { cached_tokens: chat.cachedTokens } } : {}),
  };
  return { text, usage, model: chat.model ?? (typeof request.model === 'string' ? request.model : 'stub-model') };
}

/**
 * A loopback OpenAI-compatible endpoint with one model, for provider tests. Answers GET /models,
 * and POST /chat/completions when given `chat` (see FakeChat).
 */
export async function startFakeProvider(t: { after(fn: () => unknown): void }, options: { chat?: FakeChat } = {}): Promise<FakeProvider> {
  const requests: string[] = [];
  const chatRequests: FakeChatRequest[] = [];
  let chat = options.chat;
  const server = http.createServer((req, res) => {
    requests.push(req.method + ' ' + req.url);
    if (req.method === 'GET' && req.url?.endsWith('/models')) {
      res.writeHead(200, { 'Content-Type': 'application/json' });
      res.end(JSON.stringify({ object: 'list', data: [{ id: 'stub-model', object: 'model' }] }));
      return;
    }
    if (chat && req.method === 'POST' && req.url?.split('?')[0].endsWith('/chat/completions')) {
      const current = chat;
      let raw = '';
      req.setEncoding('utf8');
      req.on('data', chunk => { raw += chunk; });
      req.on('end', () => answerChat(current, raw, req.headers.authorization, res));
      return;
    }
    res.writeHead(404, { 'Content-Type': 'application/json' });
    res.end('{"error":"not found"}');
  });

  function answerChat(current: FakeChat, raw: string, authorization: string | undefined, res: http.ServerResponse) {
    let body: FakeChatRequest['body'] = {};
    try {
      const parsed: unknown = JSON.parse(raw);
      if (parsed && typeof parsed === 'object' && !Array.isArray(parsed)) body = parsed as FakeChatRequest['body'];
    } catch { /* answered as a bad request below */ }
    const stream = body.stream === true;
    const received: FakeChatRequest = { stream, authorization, body, dropped: false };
    chatRequests.push(received);
    res.on('close', () => { received.dropped = !res.writableFinished; });
    if (current.hang) return;
    if (current.status !== undefined && current.status !== 200) {
      res.writeHead(current.status, { 'Content-Type': 'application/json' });
      res.end(JSON.stringify({ error: { message: 'stub provider error ' + current.status, type: 'stub_error', code: String(current.status) } }));
      return;
    }
    if (!Array.isArray(body.messages)) {
      res.writeHead(400, { 'Content-Type': 'application/json' });
      res.end(JSON.stringify({ error: { message: 'messages is required', type: 'invalid_request_error' } }));
      return;
    }
    const { text, usage, model } = chatAnswer(current, body);
    const id = 'chatcmpl-stub';
    const created = Math.floor(Date.now() / 1000);
    if (!stream) {
      res.writeHead(200, { 'Content-Type': 'application/json' });
      res.end(JSON.stringify({
        id, object: 'chat.completion', created, model,
        choices: [{ index: 0, message: { role: 'assistant', content: text }, finish_reason: 'stop' }],
        usage,
      }));
      return;
    }
    res.writeHead(200, { 'Content-Type': 'text/event-stream', 'Cache-Control': 'no-cache', Connection: 'keep-alive' });
    const send = (data: unknown) => res.write('data: ' + (typeof data === 'string' ? data : JSON.stringify(data)) + '\n\n');
    const chunk = (delta: Record<string, unknown>, finish: string | null) =>
      ({ id, object: 'chat.completion.chunk', created, model, choices: [{ index: 0, delta, finish_reason: finish }] });
    send(chunk({ role: 'assistant', content: '' }, null));
    const size = Math.max(1, Math.ceil(text.length / (current.pieces ?? 4)));
    for (let i = 0; i < text.length; i += size) send(chunk({ content: text.slice(i, i + size) }, null));
    send(chunk({}, 'stop'));
    send({ id, object: 'chat.completion.chunk', created, model, choices: [], usage });
    send('[DONE]');
    res.end();
  }

  server.listen(0, '127.0.0.1');
  await new Promise(resolve => server.once('listening', resolve));
  t.after(() => new Promise<void>(resolve => { server.closeAllConnections(); server.close(() => resolve()); }));
  return {
    baseUrl: 'http://127.0.0.1:' + (server.address() as AddressInfo).port + '/v1', requests, chatRequests,
    setChat(next: FakeChat) { chat = next; },
  };
}
