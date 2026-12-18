import { randomUUID } from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import { PRIVATE_FILE_MODE } from '../utils/private-files.js';

/** Chat attachments: one file per request from the UI, a few at most from other callers. */
export const UPLOAD_MAX_FILE_BYTES = 25 * 1024 * 1024;
export const UPLOAD_MAX_FILES = 10;
export const UPLOAD_MAX_TOTAL_BYTES = 50 * 1024 * 1024;
/** Room for part headers and non-file fields on top of the file bytes. */
const UPLOAD_MAX_OVERHEAD_BYTES = 1024 * 1024;
const MAX_PART_HEADER_BYTES = 16 * 1024;

export interface UploadLimits {
  maxFileBytes: number;
  maxFiles: number;
  maxTotalBytes: number;
}

export const DEFAULT_UPLOAD_LIMITS: UploadLimits = {
  maxFileBytes: UPLOAD_MAX_FILE_BYTES,
  maxFiles: UPLOAD_MAX_FILES,
  maxTotalBytes: UPLOAD_MAX_TOTAL_BYTES,
};

export class UploadRejectedError extends Error {
  constructor(readonly status: 400 | 413, readonly code: string, message: string) {
    super(message);
    this.name = 'UploadRejectedError';
  }
}

export interface StagedUpload {
  originalName: string;
  mimeType: string;
  tempPath: string;
  size: number;
}

const mb = (bytes: number) => Math.round(bytes / 1024 / 1024) + 'MB';

function boundaryOf(contentType: string | null): string | null {
  if (!contentType || !/^multipart\/form-data\s*;/i.test(contentType)) return null;
  const match = /;\s*boundary=(?:"([^"]+)"|([^\s;]+))/i.exec(contentType);
  const value = match?.[1] ?? match?.[2];
  return value && value.length <= 200 ? value : null;
}

function parsePartHeaders(raw: string): { filename?: string; mimeType: string } {
  let disposition = '';
  let mimeType = '';
  for (const line of raw.split('\r\n')) {
    const colon = line.indexOf(':');
    if (colon < 0) continue;
    const name = line.slice(0, colon).trim().toLowerCase();
    const value = line.slice(colon + 1).trim();
    if (name === 'content-disposition') disposition = value;
    else if (name === 'content-type') mimeType = value;
  }
  const extended = /;\s*filename\*\s*=\s*utf-8''([^;]*)/i.exec(disposition);
  if (extended) {
    try { return { filename: decodeURIComponent(extended[1]), mimeType }; } catch { /* fall through */ }
  }
  const quoted = /;\s*filename\s*=\s*"((?:[^"\\]|\\.)*)"/i.exec(disposition);
  if (quoted) return { filename: quoted[1].replace(/\\(.)/g, '$1'), mimeType };
  const bare = /;\s*filename\s*=\s*([^;\s]*)/i.exec(disposition);
  return { filename: bare ? bare[1] : undefined, mimeType };
}

/**
 * Read a multipart/form-data body and write each file part straight to a temporary
 * file in `stagingDir`, enforcing the limits while the body arrives. Only a small
 * window of the body is held in memory. Non-file fields are ignored. On any error
 * every temporary file is removed before the error is thrown.
 */
export async function receiveMultipartUploads(
  request: Request,
  stagingDir: string,
  limits: UploadLimits = DEFAULT_UPLOAD_LIMITS
): Promise<StagedUpload[]> {
  const boundary = boundaryOf(request.headers.get('content-type'));
  if (!boundary || !request.body) {
    throw new UploadRejectedError(400, 'INVALID_FORM_DATA', '无效的 multipart/form-data 请求');
  }
  const maxBody = limits.maxTotalBytes + UPLOAD_MAX_OVERHEAD_BYTES;
  const declared = Number(request.headers.get('content-length'));
  if (Number.isFinite(declared) && declared > maxBody) {
    throw new UploadRejectedError(413, 'UPLOAD_TOO_LARGE', `上传内容超过 ${mb(limits.maxTotalBytes)} 上限`);
  }

  const delimiter = Buffer.from('--' + boundary);
  const bodyDelimiter = Buffer.from('\r\n--' + boundary);
  const staged: StagedUpload[] = [];
  let current: (StagedUpload & { stream: fs.WriteStream }) | null = null;
  let skipping = false;
  let totalFileBytes = 0;
  let bodyBytes = 0;
  // Kept on an object: the state changes inside step(), which the compiler cannot follow.
  const parser: { state: 'preamble' | 'after-delimiter' | 'headers' | 'body' | 'done' } = { state: 'preamble' };
  let buf = Buffer.alloc(0);
  const reader = request.body.getReader();

  const write = async (chunk: Buffer) => {
    if (!chunk.length) return;
    if (skipping || !current) return;
    current.size += chunk.length;
    totalFileBytes += chunk.length;
    if (current.size > limits.maxFileBytes) {
      throw new UploadRejectedError(413, 'UPLOAD_FILE_TOO_LARGE', `单个文件不能超过 ${mb(limits.maxFileBytes)}`);
    }
    if (totalFileBytes > limits.maxTotalBytes) {
      throw new UploadRejectedError(413, 'UPLOAD_TOO_LARGE', `本次上传的文件合计不能超过 ${mb(limits.maxTotalBytes)}`);
    }
    const stream = current.stream;
    // A stream that has already failed never emits 'drain' or 'error' again.
    if (stream.errored) throw stream.errored;
    if (!stream.write(chunk)) {
      if (stream.errored) throw stream.errored;
      await new Promise<void>((resolve, reject) => {
        const onDrain = () => { stream.off('error', onError); resolve(); };
        const onError = (error: Error) => { stream.off('drain', onDrain); reject(error); };
        stream.once('drain', onDrain);
        stream.once('error', onError);
      });
    }
  };

  const closeCurrent = async () => {
    if (!current) return;
    const { stream, ...file } = current;
    current = null;
    await new Promise<void>((resolve, reject) => stream.end((error?: Error | null) => error ? reject(error) : resolve()));
    staged.push(file);
  };

  const step = async (): Promise<boolean> => {
    if (parser.state === 'preamble') {
      const at = buf.indexOf(delimiter);
      if (at < 0) {
        buf = buf.subarray(Math.max(0, buf.length - delimiter.length));
        return false;
      }
      buf = buf.subarray(at + delimiter.length);
      parser.state = 'after-delimiter';
      return true;
    }
    if (parser.state === 'after-delimiter') {
      if (buf.length < 2) return false;
      if (buf[0] === 0x2d && buf[1] === 0x2d) { parser.state = 'done'; return false; }
      if (buf[0] !== 0x0d || buf[1] !== 0x0a) throw new UploadRejectedError(400, 'INVALID_FORM_DATA', '无效的 multipart/form-data 请求');
      buf = buf.subarray(2);
      parser.state = 'headers';
      return true;
    }
    if (parser.state === 'headers') {
      const end = buf.indexOf('\r\n\r\n');
      if (end < 0) {
        if (buf.length > MAX_PART_HEADER_BYTES) throw new UploadRejectedError(400, 'INVALID_FORM_DATA', '无效的 multipart/form-data 请求');
        return false;
      }
      const headers = parsePartHeaders(buf.subarray(0, end).toString('utf8'));
      buf = buf.subarray(end + 4);
      if (headers.filename === undefined) {
        skipping = true;
      } else {
        if (staged.length + 1 > limits.maxFiles) {
          throw new UploadRejectedError(413, 'UPLOAD_TOO_MANY_FILES', `一次最多上传 ${limits.maxFiles} 个文件`);
        }
        skipping = false;
        const tempPath = path.join(stagingDir, '.incoming-' + randomUUID());
        const stream = fs.createWriteStream(tempPath, { flags: 'wx', mode: PRIVATE_FILE_MODE });
        // Open and write failures arrive as 'error' events, often while no write is waiting on
        // the stream. They also reach the end() callback in closeCurrent() (or a pending drain
        // wait), which fails this upload; this listener only keeps them from going unheard,
        // which would end the whole kernel.
        stream.on('error', () => {});
        current = { originalName: headers.filename, mimeType: headers.mimeType, tempPath, size: 0, stream };
      }
      parser.state = 'body';
      return true;
    }
    if (parser.state === 'body') {
      const at = buf.indexOf(bodyDelimiter);
      if (at < 0) {
        const keep = bodyDelimiter.length;
        if (buf.length > keep) {
          await write(buf.subarray(0, buf.length - keep));
          buf = buf.subarray(buf.length - keep);
        }
        return false;
      }
      await write(buf.subarray(0, at));
      await closeCurrent();
      skipping = false;
      buf = buf.subarray(at + bodyDelimiter.length);
      parser.state = 'after-delimiter';
      return true;
    }
    return false;
  };

  try {
    for (;;) {
      const { done, value } = await reader.read();
      if (done) break;
      bodyBytes += value.length;
      if (bodyBytes > maxBody) {
        throw new UploadRejectedError(413, 'UPLOAD_TOO_LARGE', `上传内容超过 ${mb(limits.maxTotalBytes)} 上限`);
      }
      if (parser.state === 'done') continue; // epilogue: read and drop, still bounded by maxBody
      buf = buf.length ? Buffer.concat([buf, value]) : Buffer.from(value);
      while (await step()) { /* consume what is buffered */ }
    }
    if (parser.state !== 'done') throw new UploadRejectedError(400, 'INVALID_FORM_DATA', '上传内容不完整');
    return staged;
  } catch (error) {
    const open = current as (StagedUpload & { stream: fs.WriteStream }) | null;
    if (open) {
      // Wait for the descriptor to close, or a late open could recreate the file after removal.
      if (!open.stream.closed) await new Promise<void>(resolve => { open.stream.once('close', () => resolve()); open.stream.destroy(); });
      staged.push(open);
    }
    await Promise.all(staged.map(file => fs.promises.rm(file.tempPath, { force: true })));
    await reader.cancel().catch(() => {});
    throw error;
  } finally {
    reader.releaseLock();
  }
}
