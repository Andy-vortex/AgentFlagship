import assert from 'node:assert/strict';
import { existsSync, readdirSync, readFileSync, statSync } from 'node:fs';
import http from 'node:http';
import path from 'node:path';
import { before, describe, it } from 'node:test';
import { suiteKernel, type Kernel } from '../src/kernel.js';

// Upload limits, through HTTP only (moved from the TypeScript kernel's upload-limits unit tests):
// uploads keep their bytes and metadata in owner-only files, an oversized file, too many files, files
// over 50MB together (with 413, not a dropped connection), a declared length over the limit, a
// cut-short body and a body that is not a form are refused, and a
// refused upload leaves nothing in the session's upload folder.

// New black-box cases are required of the Rust kernel only. They run against the kernel AO_KERNEL_CMD
// names (pnpm test:kernel-rs) and are skipped when the suite falls back to this repository's
// TypeScript kernel.
const skip = process.env.AO_KERNEL_CMD ? false : 'new black-box case, required of the kernel named by AO_KERNEL_CMD only';

const MB = 1024 * 1024;
const MAX_FILE_BYTES = 25 * MB;
const MAX_FILES = 10;

describe('upload limits', { skip }, () => {
  const ref = suiteKernel();
  let kernel: Kernel;
  let sessionId: string;
  before(async () => {
    kernel = ref.kernel;
    sessionId = (await kernel.api<any>('GET /api/bootstrap')).body.activeSession.session.id;
  });

  const uploadDir = (id: string) => path.join(kernel.home, '.agenthub', 'uploads', id);
  /** Whatever a refused upload could have left in the session's folder: staged parts or stored files. */
  const leftovers = (id: string) => existsSync(uploadDir(id)) ? readdirSync(uploadDir(id)) : [];
  const upload = (id: string, form: FormData) => kernel.api<any>('POST /api/sessions/{id}/uploads', { params: { id }, rawBody: form });
  const raw = (id: string, body: string, contentType: string) => kernel.api<any>('POST /api/sessions/{id}/uploads', {
    params: { id }, rawBody: body, headers: { 'Content-Type': contentType } });
  const freshSession = async () => {
    const created = await kernel.api<any>('POST /api/sessions', { body: { workspacePath: kernel.workspace } });
    assert.equal(created.status, 201);
    return created.body.session.session.id as string;
  };

  it('files keep their bytes and metadata, and are stored owner-only', async () => {
    const text = 'hello\r\n--not-a-boundary\r\nworld';
    const png = [0x89, 0x50, 0x4e, 0x47, 0, 1, 2, 3];
    const form = new FormData();
    form.append('note', 'a plain field is ignored');
    form.append('file', new File([text], '说明 notes.md', { type: 'text/markdown' }));
    form.append('file', new File([new Uint8Array(png)], 'pic.png', { type: 'image/png' }));
    const res = await upload(sessionId, form);
    assert.equal(res.status, 201, JSON.stringify(res.body));
    const [doc, image] = res.body.attachments;
    assert.equal(res.body.attachments.length, 2, 'the plain field is not an attachment');
    assert.equal(doc.originalName, '说明 notes.md');
    assert.equal(doc.kind, 'document');
    assert.equal(doc.mimeType, 'text/markdown');
    assert.equal(doc.size, Buffer.byteLength(text));
    assert.equal(doc.previewText, text);
    assert.equal(readFileSync(doc.localPath, 'utf8'), text);
    assert.equal(image.kind, 'image');
    assert.deepEqual([...readFileSync(image.localPath)], png);
    const download = await kernel.api<any>('GET /api/uploads/{sessionId}/{filename}', { params: { sessionId, filename: doc.filename } });
    assert.equal(download.status, 200, 'the file belongs to the session it was uploaded to');
    assert.equal(Buffer.from(download.body as ArrayBuffer).toString('utf8'), text);
    if (process.platform !== 'win32') {
      assert.equal(statSync(doc.localPath).mode & 0o777, 0o600);
      assert.equal(statSync(path.dirname(doc.localPath)).mode & 0o777, 0o700);
    }
  });

  it('an oversized file, too many files and an empty form are refused and leave nothing behind', { timeout: 120_000 }, async () => {
    const id = await freshSession();
    const big = new FormData();
    big.append('file', new File([new Uint8Array(MAX_FILE_BYTES + 1)], 'big.bin'));
    const tooBig = await upload(id, big);
    assert.equal(tooBig.status, 413);
    assert.equal(tooBig.body.code, 'UPLOAD_FILE_TOO_LARGE');
    assert.match(tooBig.body.error, /单个文件不能超过/);

    const many = new FormData();
    for (let i = 0; i <= MAX_FILES; i++) many.append('file', new File(['x'], `f${i}.txt`));
    const tooMany = await upload(id, many);
    assert.equal(tooMany.status, 413);
    assert.equal(tooMany.body.code, 'UPLOAD_TOO_MANY_FILES');

    const none = await upload(id, new FormData());
    assert.equal(none.status, 400);
    assert.deepEqual(leftovers(id), []);
    const detail = await kernel.api<any>('GET /api/sessions/{id}', { params: { id } });
    assert.deepEqual(detail.body.session.messages, []);
  });

  it('a declared length over the limit, a cut-short body and a body that is not a form are refused and leave nothing behind', { timeout: 60_000 }, async () => {
    const id = await freshSession();
    // A Content-Length over the limit is refused before the body is read.
    const declared = await new Promise<{ status: number; body: any }>((resolve, reject) => {
      const req = http.request({
        host: '127.0.0.1', port: kernel.port, method: 'POST', path: `/api/sessions/${encodeURIComponent(id)}/uploads`,
        headers: { Authorization: 'Bearer ' + kernel.token, 'Content-Type': 'multipart/form-data; boundary=XyZ', 'Content-Length': String(52 * MB) },
      }, res => {
        let text = '';
        res.setEncoding('utf8');
        res.on('data', chunk => { text += chunk; });
        res.on('end', () => { req.destroy(); resolve({ status: res.statusCode ?? 0, body: text ? JSON.parse(text) : null }); });
      });
      req.on('error', reject);
      req.write('--XyZ\r\n');
    });
    assert.equal(declared.status, 413);
    assert.equal(declared.body.code, 'UPLOAD_TOO_LARGE');

    const part = 'Content-Disposition: form-data; name="file"; filename="a.txt"\r\nContent-Type: text/plain\r\n\r\ncut short';
    const cut = await raw(id, '--XyZ\r\n' + part, 'multipart/form-data; boundary=XyZ');
    assert.equal(cut.status, 400);
    const urlencoded = await raw(id, 'a=b', 'application/x-www-form-urlencoded');
    assert.equal(urlencoded.status, 400);
    assert.deepEqual(leftovers(id), [], 'staged parts are removed on every refusal');
  });

  it('files that together go over 50MB are refused with 413 UPLOAD_TOO_LARGE, not a dropped connection, and leave nothing behind', { timeout: 120_000 }, async () => {
    const id = await freshSession();
    // Each file is within its own limit and the declared length is within the body limit, so the
    // total is only found to be over while the body arrives.
    const form = new FormData();
    form.append('file', new File([new Uint8Array(MAX_FILE_BYTES)], 'a.bin'));
    form.append('file', new File([new Uint8Array(MAX_FILE_BYTES)], 'b.bin'));
    form.append('file', new File([new Uint8Array(64 * 1024)], 'c.bin'));
    const over = await upload(id, form);
    assert.equal(over.status, 413);
    assert.equal(over.body.code, 'UPLOAD_TOO_LARGE');
    assert.match(over.body.error, /合计不能超过 50MB/);
    assert.deepEqual(leftovers(id), []);

    // Three files of 20MB: the declared length is over the body limit, so the kernel answers before
    // it reads the files, and the client that sends them all still gets the 413.
    const sixty = new FormData();
    for (const name of ['a.bin', 'b.bin', 'c.bin']) sixty.append('file', new File([new Uint8Array(20 * MB)], name));
    const declared = await upload(id, sixty);
    assert.equal(declared.status, 413);
    assert.equal(declared.body.code, 'UPLOAD_TOO_LARGE');
    assert.deepEqual(leftovers(id), []);

    // The same without a declared length (chunked): the body is read only up to the limit.
    const boundary = 'XyZchunked';
    const head = (name: string) => `--${boundary}\r\nContent-Disposition: form-data; name="file"; filename="${name}"\r\nContent-Type: application/octet-stream\r\n\r\n`;
    const chunked = await new Promise<{ status: number; body: any }>((resolve, reject) => {
      const req = http.request({
        host: '127.0.0.1', port: kernel.port, method: 'POST', path: `/api/sessions/${encodeURIComponent(id)}/uploads`,
        headers: { Authorization: 'Bearer ' + kernel.token, 'Content-Type': 'multipart/form-data; boundary=' + boundary, 'Transfer-Encoding': 'chunked' },
      }, res => {
        let text = '';
        res.setEncoding('utf8');
        res.on('data', chunk => { text += chunk; });
        res.on('end', () => resolve({ status: res.statusCode ?? 0, body: text ? JSON.parse(text) : null }));
      });
      req.on('error', reject);
      const part = new Uint8Array(20 * MB);
      for (const name of ['a.bin', 'b.bin', 'c.bin']) {
        req.write(head(name));
        req.write(part);
        req.write('\r\n');
      }
      req.end(`--${boundary}--\r\n`);
    });
    assert.equal(chunked.status, 413);
    assert.equal(chunked.body.code, 'UPLOAD_TOO_LARGE');
    assert.deepEqual(leftovers(id), []);
    const detail = await kernel.api<any>('GET /api/sessions/{id}', { params: { id } });
    assert.deepEqual(detail.body.session.messages, []);
  });
});
