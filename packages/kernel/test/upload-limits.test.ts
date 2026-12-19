import assert from 'node:assert/strict';
import { mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, statSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test, { type TestContext } from 'node:test';
import { startKernelServer } from '../src/server.js';
import { CliScanner } from '../src/scanner/cli-scanner.js';
import { receiveMultipartUploads, UPLOAD_MAX_FILE_BYTES, UPLOAD_MAX_FILES, UploadRejectedError } from '../src/uploads/multipart-stream.js';

async function fixture(t: TestContext) {
  const root = realpathSync.native(mkdtempSync(path.join(os.tmpdir(), 'af-uploads-')));
  const home = process.env.HOME, userProfile = process.env.USERPROFILE;
  process.env.HOME = process.env.USERPROFILE = root;
  t.after(() => {
    if (home === undefined) delete process.env.HOME; else process.env.HOME = home;
    if (userProfile === undefined) delete process.env.USERPROFILE; else process.env.USERPROFILE = userProfile;
    rmSync(root, { recursive: true, force: true });
  });
  t.mock.method(CliScanner.prototype, 'scanCliTools', async () => []);
  const workspace = path.join(root, 'project');
  mkdirSync(workspace);
  const kernel = await startKernelServer({ port: 0, workspacePath: workspace, dbPath: ':memory:' });
  t.after(async () => kernel.close());
  const base = 'http://127.0.0.1:' + kernel.port;
  const headers = { Authorization: 'Bearer ' + kernel.sessionToken, Origin: base };
  const session = kernel.repo.listSessions()[0];
  const uploadDir = path.join(root, '.agenthub', 'uploads', session.id);
  const upload = async (form: FormData) => {
    const res = await fetch(`${base}/api/sessions/${session.id}/uploads`, { method: 'POST', headers, body: form });
    return { status: res.status, body: await res.json() as Record<string, unknown> };
  };
  const leftovers = () => { try { return readdirSync(uploadDir).filter(name => name.startsWith('.incoming-')); } catch { return []; } };
  return { upload, uploadDir, leftovers, kernel, session };
}

test('uploads stream to owner-only files with the same attachment metadata as before', async t => {
  const { upload, kernel, session } = await fixture(t);
  const form = new FormData();
  form.append('note', 'a plain field is ignored');
  form.append('file', new File(['hello\r\n--not-a-boundary\r\nworld'], '说明 notes.md', { type: 'text/markdown' }));
  form.append('file', new File([new Uint8Array([0x89, 0x50, 0x4e, 0x47, 0, 1, 2, 3])], 'pic.png', { type: 'image/png' }));
  const res = await upload(form);
  assert.equal(res.status, 201);
  const [doc, image] = res.body.attachments as Array<{ id: string; originalName: string; size: number; kind: string; localPath: string; previewText?: string; mimeType: string }>;
  assert.equal(doc.originalName, '说明 notes.md');
  assert.equal(doc.kind, 'document');
  assert.equal(doc.mimeType, 'text/markdown');
  assert.equal(readFileSync(doc.localPath, 'utf8'), 'hello\r\n--not-a-boundary\r\nworld');
  assert.equal(doc.size, Buffer.byteLength('hello\r\n--not-a-boundary\r\nworld'));
  assert.equal(doc.previewText, 'hello\r\n--not-a-boundary\r\nworld');
  assert.equal(image.kind, 'image');
  assert.deepEqual([...readFileSync(image.localPath)], [0x89, 0x50, 0x4e, 0x47, 0, 1, 2, 3]);
  assert.equal(kernel.repo.getAttachmentsByIds([doc.id])[0]?.sessionId, session.id);
  if (process.platform !== 'win32') {
    assert.equal(statSync(doc.localPath).mode & 0o777, 0o600);
    assert.equal(statSync(path.dirname(doc.localPath)).mode & 0o777, 0o700);
  }
});

test('oversized files and too many files are refused with 413 and leave nothing behind', async t => {
  const { upload, leftovers, kernel } = await fixture(t);
  const big = new FormData();
  big.append('file', new File([new Uint8Array(UPLOAD_MAX_FILE_BYTES + 1)], 'big.bin'));
  const tooBig = await upload(big);
  assert.equal(tooBig.status, 413);
  assert.equal(tooBig.body.code, 'UPLOAD_FILE_TOO_LARGE');
  assert.match(String(tooBig.body.error), /单个文件不能超过/);

  const many = new FormData();
  for (let i = 0; i <= UPLOAD_MAX_FILES; i++) many.append('file', new File(['x'], `f${i}.txt`));
  const tooMany = await upload(many);
  assert.equal(tooMany.status, 413);
  assert.equal(tooMany.body.code, 'UPLOAD_TOO_MANY_FILES');

  const none = await upload(new FormData());
  assert.equal(none.status, 400);
  assert.deepEqual(leftovers(), []);
  assert.equal(kernel.repo.listSessions().length, 1);
});

function request(body: Uint8Array | string, contentType = 'multipart/form-data; boundary=XyZ', extra: Record<string, string> = {}) {
  return new Request('http://127.0.0.1/upload', { method: 'POST', headers: { 'content-type': contentType, ...extra }, body });
}

test('the stream reader enforces the total limit, declared length and body format', async t => {
  const dir = realpathSync(mkdtempSync(path.join(os.tmpdir(), 'af-multipart-')));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const part = (name: string, data: string) => `--XyZ\r\nContent-Disposition: form-data; name="file"; filename="${name}"\r\nContent-Type: text/plain\r\n\r\n${data}\r\n`;
  const limits = { maxFileBytes: 10, maxFiles: 5, maxTotalBytes: 15 };

  const ok = await receiveMultipartUploads(request(part('a.txt', '0123456789') + part('b.txt', '01234') + '--XyZ--\r\n'), dir, limits);
  assert.deepEqual(ok.map(f => [f.originalName, f.size, readFileSync(f.tempPath, 'utf8')]), [['a.txt', 10, '0123456789'], ['b.txt', 5, '01234']]);
  for (const f of ok) rmSync(f.tempPath);

  await assert.rejects(receiveMultipartUploads(request(part('a.txt', '0123456789') + part('b.txt', '012345') + '--XyZ--\r\n'), dir, limits),
    (e: unknown) => e instanceof UploadRejectedError && e.status === 413 && e.code === 'UPLOAD_TOO_LARGE');
  await assert.rejects(receiveMultipartUploads(request('x', undefined, { 'content-length': String(2 * 1024 * 1024) }), dir, limits),
    (e: unknown) => e instanceof UploadRejectedError && e.status === 413);
  await assert.rejects(receiveMultipartUploads(request(part('a.txt', 'cut short')), dir, limits),
    (e: unknown) => e instanceof UploadRejectedError && e.status === 400);
  await assert.rejects(receiveMultipartUploads(request('a=b', 'application/x-www-form-urlencoded'), dir, limits),
    (e: unknown) => e instanceof UploadRejectedError && e.status === 400);
  assert.deepEqual(readdirSync(dir), [], 'temporary files are removed on every refusal');
});

// The kernel exits on any unhandled error (fatal-exit.ts), so a temporary file that cannot be
// opened or written must fail this upload only, not surface as an 'error' event nobody hears.
test('a staging file that cannot be written fails the upload without an unhandled error', async t => {
  const dir = realpathSync(mkdtempSync(path.join(os.tmpdir(), 'af-multipart-')));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const unheard: unknown[] = [];
  const onUnheard = (error: unknown) => { unheard.push(error); };
  process.on('uncaughtException', onUnheard);
  t.after(() => { process.off('uncaughtException', onUnheard); });
  const missing = path.join(dir, 'missing');
  const body = '--XyZ\r\nContent-Disposition: form-data; name="file"; filename="a.txt"\r\nContent-Type: text/plain\r\n\r\nhello\r\n--XyZ--\r\n';
  await assert.rejects(receiveMultipartUploads(request(body), missing), (e: unknown) => (e as NodeJS.ErrnoException).code === 'ENOENT');
  await new Promise(resolve => setTimeout(resolve, 100));
  assert.deepEqual(unheard, []);
});
