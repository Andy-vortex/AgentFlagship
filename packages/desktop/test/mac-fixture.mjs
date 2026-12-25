import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import { join, resolve } from 'node:path';
import { kernelBinaryName } from '../../../scripts/verify-packaged-kernel.mjs';

const repoRoot = resolve(import.meta.dirname, '../../..');

export function temporary(t) {
  const dir = fs.mkdtempSync(join(import.meta.dirname, 'mac 测试-'));
  t.after(() => {
    if (!fs.readdirSync(dir).some(name => name.startsWith('.verify-'))) {
      fs.rmSync(dir, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
    }
  });
  return dir;
}

export function put(path, content) {
  fs.mkdirSync(join(path, '..'), { recursive: true });
  fs.writeFileSync(path, content);
}

/**
 * 定位已编译的 Rust 内核 release 二进制（AF_KERNEL_BIN -> target/release，不回退到 target/debug）。
 * 缺失时直接报错，正向升级演练与镜像校验不再回退到替身脚本。
 */
export function requireLocalRustKernelBinary(platform = process.platform) {
  const binName = kernelBinaryName(platform);
  const override = process.env.AF_KERNEL_BIN?.trim();
  if (override) {
    const resolved = resolve(override);
    if (fs.existsSync(resolved) && fs.statSync(resolved).isFile()) {
      return resolved;
    }
    throw new Error(`AF_KERNEL_BIN 指向的 Rust 内核不存在: ${resolved}`);
  }
  const release = join(resolve(repoRoot, process.env.CARGO_TARGET_DIR || 'target'), 'release', binName);
  if (fs.existsSync(release) && fs.statSync(release).isFile()) {
    return release;
  }
  throw new Error(
    `未找到 Rust 内核 release 二进制: ${release}。请先运行 cargo build --release -p agentflagship-kernel，或用 AF_KERNEL_BIN 指定路径。`,
  );
}

export function writeStandinKernelScript(dir) {
  const scriptPath = join(dir, 'standin-kernel.mjs');
  put(
    scriptPath,
    `import { randomBytes } from 'node:crypto';
import fs from 'node:fs';
import http from 'node:http';
import path from 'node:path';
import { DatabaseSync } from 'node:sqlite';

const argv = process.argv.slice(2);
if (argv.includes('--version')) {
  const version = process.env.STANDIN_VERSION || '1.3.0';
  process.stdout.write(\`agentflagship-kernel \${version}\\n\`);
  process.exit(0);
}

const mode = process.env.STANDIN_MODE || 'ok';
if (mode === 'exit-early') {
  process.stderr.write('standin fatal error\\n');
  process.exit(2);
}

const readyIdx = argv.indexOf('--ready-file');
const readyFile = readyIdx >= 0 ? argv[readyIdx + 1] : null;
const home = process.env.HOME || process.env.USERPROFILE;
const dbPath = path.join(home, '.agenthub', 'history.db');
const db = new DatabaseSync(dbPath);
try {
  if (mode === 'drop-messages') {
    db.exec('DELETE FROM messages;');
  }
  db.exec('PRAGMA user_version = 11;');
} finally {
  db.close();
}

const token = randomBytes(32).toString('base64url');
const server = http.createServer((req, res) => {
  if (req.url === '/api/health' && req.headers.authorization === 'Bearer ' + token) {
    res.writeHead(200, { 'content-type': 'application/json' });
    res.end(JSON.stringify({ ok: true }));
    return;
  }
  res.writeHead(404);
  res.end();
});

server.listen(Number(process.env.PORT || 0), '127.0.0.1', () => {
  const addr = server.address();
  if (readyFile) {
    const payload = { type: 'kernel-ready', port: addr.port, token };
    fs.writeFileSync(readyFile + '.tmp', JSON.stringify(payload));
    fs.renameSync(readyFile + '.tmp', readyFile);
  }
});

process.stdin.on('data', () => {});
process.stdin.on('end', () => {
  server.close(() => {
    process.exit(mode === 'bad-exit' ? 5 : 0);
  });
});
process.stdin.resume();
`,
  );
  return scriptPath;
}

function compileMachOKernelFixture(outPath, { version }) {
  fs.mkdirSync(join(outPath, '..'), { recursive: true });
  const versionLiteral = JSON.stringify(version);
  const source = `#include <stdio.h>
#include <string.h>
int main(int argc, char **argv) {
  if (argc > 1 && strcmp(argv[1], "--version") == 0) {
    printf("agentflagship-kernel %s\\n", ${versionLiteral});
    return 0;
  }
  return 0;
}
`;
  execFileSync('clang', ['-x', 'c', '-o', outPath, '-'], { input: source });
  fs.chmodSync(outPath, 0o755);
}

export function tinyApp(app, options = {}) {
  const version = options.version ?? '1.3.0';
  const resources = join(app, 'Contents/Resources');
  const main = join(app, 'Contents/MacOS/Sample');
  const kernelBin = join(resources, 'kernel', kernelBinaryName('darwin'));
  put(join(app, 'Contents/Info.plist'), `<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>com.agentflagship.desktop</string>
<key>CFBundleExecutable</key><string>Sample</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>${version}</string>
</dict></plist>`);
  put(join(resources, 'ui/build-info.json'), JSON.stringify({ version }));
  put(join(resources, 'ui/index.html'), '<!doctype html><html><body>fixture</body></html>');
  fs.mkdirSync(join(main, '..'), { recursive: true });
  execFileSync('clang', ['-x', 'c', '-o', main, '-'], { input: 'int main(){return 0;}' });
  if (options.kernelBin) {
    fs.mkdirSync(join(kernelBin, '..'), { recursive: true });
    fs.copyFileSync(options.kernelBin, kernelBin);
    fs.chmodSync(kernelBin, 0o755);
  } else {
    compileMachOKernelFixture(kernelBin, { version });
  }
  return { resources, kernelBin };
}
