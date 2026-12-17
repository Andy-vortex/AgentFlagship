import { createHash, randomBytes } from 'node:crypto';
import http from 'node:http';
import type { Socket } from 'node:net';

/**
 * A small RFC 6455 client: text frames, ping/pong, close. The suite writes its own so it needs no
 * WebSocket library and can set the Origin and Sec-WebSocket-Protocol headers a browser would send.
 */
export interface UpgradeResult {
  status: number;
  protocol?: string;
  socket?: WsConnection;
}

export class WsConnection {
  private buffer = Buffer.alloc(0);
  private fragments: Buffer[] = [];
  private listeners = new Set<(text: string) => void>();
  readonly closed: Promise<void>;

  constructor(private readonly socket: Socket, head: Buffer) {
    this.closed = new Promise(resolve => socket.once('close', () => resolve()));
    socket.on('data', chunk => this.receive(chunk));
    socket.on('error', () => {});
    if (head.length) this.receive(head);
  }

  onText(listener: (text: string) => void): () => void {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  }

  sendText(text: string): void {
    this.frame(0x1, Buffer.from(text, 'utf8'));
  }

  sendRaw(opcode: number, payload: Buffer): void {
    this.frame(opcode, payload);
  }

  close(): Promise<void> {
    if (!this.socket.destroyed) {
      try { this.frame(0x8, Buffer.from([0x03, 0xe8])); } catch { /* already gone */ }
      setTimeout(() => this.socket.destroy(), 500).unref();
    }
    return this.closed;
  }

  private frame(opcode: number, payload: Buffer): void {
    const mask = randomBytes(4);
    const length = payload.length;
    const header = length < 126 ? Buffer.alloc(2) : length < 65536 ? Buffer.alloc(4) : Buffer.alloc(10);
    header[0] = 0x80 | opcode;
    if (length < 126) header[1] = 0x80 | length;
    else if (length < 65536) { header[1] = 0x80 | 126; header.writeUInt16BE(length, 2); }
    else { header[1] = 0x80 | 127; header.writeBigUInt64BE(BigInt(length), 2); }
    const masked = Buffer.from(payload);
    for (let i = 0; i < masked.length; i++) masked[i] ^= mask[i % 4];
    this.socket.write(Buffer.concat([header, mask, masked]));
  }

  private receive(chunk: Buffer): void {
    this.buffer = Buffer.concat([this.buffer, chunk]);
    for (;;) {
      if (this.buffer.length < 2) return;
      const fin = (this.buffer[0] & 0x80) !== 0;
      const opcode = this.buffer[0] & 0x0f;
      if (this.buffer[1] & 0x80) throw new Error('server frames must not be masked');
      let length = this.buffer[1] & 0x7f;
      let offset = 2;
      if (length === 126) {
        if (this.buffer.length < 4) return;
        length = this.buffer.readUInt16BE(2); offset = 4;
      } else if (length === 127) {
        if (this.buffer.length < 10) return;
        length = Number(this.buffer.readBigUInt64BE(2)); offset = 10;
      }
      if (this.buffer.length < offset + length) return;
      const payload = this.buffer.subarray(offset, offset + length);
      this.buffer = this.buffer.subarray(offset + length);
      if (opcode === 0x9) this.frame(0xa, Buffer.from(payload));
      else if (opcode === 0x8) { this.socket.end(); return; }
      else if (opcode === 0x1 || opcode === 0x0) {
        this.fragments.push(Buffer.from(payload));
        if (fin) {
          const text = Buffer.concat(this.fragments).toString('utf8');
          this.fragments = [];
          for (const listener of this.listeners) listener(text);
        }
      }
    }
  }
}

export function upgrade(port: number, options: { path?: string; origin?: string; protocols?: string[]; host?: string }): Promise<UpgradeResult> {
  const key = randomBytes(16).toString('base64');
  const headers: Record<string, string> = {
    Connection: 'Upgrade',
    Upgrade: 'websocket',
    'Sec-WebSocket-Version': '13',
    'Sec-WebSocket-Key': key,
    Host: options.host ?? '127.0.0.1:' + port,
  };
  if (options.origin) headers.Origin = options.origin;
  if (options.protocols) headers['Sec-WebSocket-Protocol'] = options.protocols.join(', ');
  return new Promise((resolve, reject) => {
    const request = http.request({ host: '127.0.0.1', port, path: options.path ?? '/ws', headers, setHost: false });
    request.once('upgrade', (response, socket, head) => {
      const accept = createHash('sha1').update(key + '258EAFA5-E914-47DA-95CA-C5AB0DC85B11').digest('base64');
      if (response.headers['sec-websocket-accept'] !== accept) {
        socket.destroy();
        reject(new Error('bad Sec-WebSocket-Accept: status ' + response.statusCode + ' ' + JSON.stringify(response.headers)));
        return;
      }
      resolve({ status: 101, protocol: response.headers['sec-websocket-protocol'], socket: new WsConnection(socket, head) });
    });
    request.once('response', response => {
      response.resume();
      resolve({ status: response.statusCode ?? 0 });
    });
    request.once('error', error => {
      // The kernel answers a refused upgrade with a bare status line and closes the socket.
      reject(error);
    });
    request.end();
  });
}
