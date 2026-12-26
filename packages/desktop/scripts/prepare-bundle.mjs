import { LICENSES_DIR, NOTICES_COPY, writeNpmLicenses } from '../../../scripts/npm-licenses.mjs';
import { writeCrateLicenses } from '../../../scripts/crate-licenses.mjs';
import { verifyVersion } from '../../../scripts/verify-version.mjs';
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const desktopDir = path.resolve(__dirname, '..');
const repoRoot = path.resolve(desktopDir, '..', '..');
const bundleDir = path.join(desktopDir, 'bundle');
const bundleKernelDir = path.join(bundleDir, 'kernel');
const bundleUiDir = path.join(bundleDir, 'ui');
const iconPath = path.join(desktopDir, 'build', 'icon.png');

function run(cmd, args, cwd = repoRoot) {
  console.log(`[prepare-bundle] > ${cmd} ${args.join(' ')}`);
  execFileSync(cmd, args, {
    cwd,
    stdio: 'inherit',
    windowsHide: true,
    shell: process.platform === 'win32' && cmd === 'pnpm',
  });
}

export function rustKernelBinaryName(platform = process.platform, target) {
  const isWinTarget = typeof target === 'string' && target.trim() !== ''
    ? target.includes('windows')
    : platform === 'win32';
  return isWinTarget ? 'agentflagship-kernel.exe' : 'agentflagship-kernel';
}

/**
 * 构建 Rust 内核 release 二进制并拷贝到 bundle/kernel/。
 * 构建失败或二进制缺失时直接抛错，不静默跳过。
 */
export function prepareRustKernelBundle(options = {}) {
  const root = options.repoRoot ?? repoRoot;
  const outDir = options.outDir ?? bundleKernelDir;
  const platform = options.platform ?? process.platform;
  const target = (options.target ?? process.env.CARGO_BUILD_TARGET ?? '').trim() || undefined;
  const runCmd = options.runCmd ?? run;

  const cargoArgs = ['build', '--release', '--locked', '-p', 'agentflagship-kernel'];
  if (target) {
    cargoArgs.push('--target', target);
  }
  runCmd('cargo', cargoArgs, root);

  const binName = rustKernelBinaryName(platform, target);
  // cargo 自己也认 CARGO_TARGET_DIR；没设就是 <root>/target。
  const targetDir = path.resolve(root, (options.env ?? process.env).CARGO_TARGET_DIR || 'target');
  const srcBin = target
    ? path.join(targetDir, target, 'release', binName)
    : path.join(targetDir, 'release', binName);
  if (!fs.existsSync(srcBin)) {
    throw new Error(`Rust 内核构建产物缺失：${srcBin}`);
  }

  fs.mkdirSync(outDir, { recursive: true });
  const dstBin = path.join(outDir, binName);
  fs.copyFileSync(srcBin, dstBin);
  if (platform !== 'win32') {
    fs.chmodSync(dstBin, 0o755);
  }
  return { srcBin, dstBin, binName };
}

/**
 * 把随应用分发的 npm 依赖的许可汇总、NOTICE 汇总和 THIRD-PARTY-NOTICES.md 写进 bundle/licenses/（N1）。
 * 有没登记的依赖、许可不在白名单里等问题时直接抛错，不静默跳过。
 */
export function prepareLicenseBundle(options = {}) {
  const root = options.repoRoot ?? repoRoot;
  const outDir = options.outDir ?? path.join(bundleDir, LICENSES_DIR);
  fs.mkdirSync(outDir, { recursive: true });
  const { count, files } = writeNpmLicenses(root, outDir);
  fs.copyFileSync(path.join(root, NOTICES_COPY), path.join(outDir, NOTICES_COPY));
  return { outDir, count, files: [...files, NOTICES_COPY] };
}

/**
 * 先取齐各平台的 crate（cargo fetch --locked），再把 Rust 内核编进去的 crate 的许可汇总和
 * Rust 标准库的版权说明写进 bundle/licenses/（N2）。登记表对不上时直接抛错，不静默跳过。
 */
export function prepareCrateLicenseBundle(options = {}) {
  const root = options.repoRoot ?? repoRoot;
  const outDir = options.outDir ?? path.join(bundleDir, LICENSES_DIR);
  const runCmd = options.runCmd ?? run;
  runCmd('cargo', ['fetch', '--locked'], root);
  fs.mkdirSync(outDir, { recursive: true });
  const { count, files } = writeCrateLicenses(root, outDir);
  return { outDir, count, files };
}

export function prepareBundle() {
  const { version, channel } = verifyVersion(repoRoot);

  // 1. 如尚未生成高清应用图标则自动生成
  if (!fs.existsSync(iconPath)) {
    run('node', [path.join(desktopDir, 'scripts', 'generate-icon.mjs')], desktopDir);
  }

  // 2. 全量构建 shared / ui / desktop
  run('pnpm', ['--filter', '@agent-office/shared', 'build']);
  run('pnpm', ['--filter', '@agent-office/ui', 'build']);
  run('pnpm', ['--filter', '@agent-office/desktop', 'build']);

  // 3. 写入可追溯的构建信息（版本、构建时间、Git commit、更新通道）

  let gitCommit = 'unknown';
  try {
    gitCommit = execFileSync('git', ['rev-parse', '--short', 'HEAD'], {
      cwd: repoRoot,
      encoding: 'utf8',
      stdio: ['ignore', 'pipe', 'ignore'],
      windowsHide: true,
    }).trim();
  } catch {
    // 非 Git 导出目录也能完成打包
  }
  const buildInfo = {
    version,
    buildTime: new Date().toISOString(),
    gitCommit,
    channel,
  };
  fs.writeFileSync(
    path.join(repoRoot, 'packages', 'ui', 'dist', 'build-info.json'),
    `${JSON.stringify(buildInfo, null, 2)}\n`,
    'utf8',
  );

  // 4. 清理旧 bundle 目录
  fs.rmSync(bundleDir, { recursive: true, force: true });
  fs.mkdirSync(bundleKernelDir, { recursive: true });
  fs.mkdirSync(bundleUiDir, { recursive: true });

  // 4b. npm 依赖的许可与 NOTICE 汇总、THIRD-PARTY-NOTICES.md（在编内核之前，登记表对不上就早点失败）
  const licenses = prepareLicenseBundle();

  // 4c. Rust 内核编进去的 crate 的许可汇总、Rust 标准库版权说明（同样在编内核之前）
  const crateLicenses = prepareCrateLicenseBundle();

  // 5. 构建并拷贝 Rust 内核 release 二进制到 bundle/kernel/
  const { dstBin: rustKernelCheck } = prepareRustKernelBundle();

  // 6. 拷贝前端静态构建产物至 bundle/ui
  const uiDistSrc = path.join(repoRoot, 'packages', 'ui', 'dist');
  fs.cpSync(uiDistSrc, bundleUiDir, { recursive: true, force: true });

  // 7. 校验独立打包资源完整性
  const uiIndexCheck = path.join(bundleUiDir, 'index.html');
  if (!fs.existsSync(rustKernelCheck)) {
    throw new Error(`bundle 校验失败：缺少 ${rustKernelCheck}`);
  }
  if (!fs.existsSync(uiIndexCheck)) {
    throw new Error(`bundle 校验失败：缺少 ${uiIndexCheck}`);
  }

  console.log('[prepare-bundle] 独立桌面运行资源组装完成:');
  console.log(`  - kernel: ${rustKernelCheck}`);
  console.log(`  - ui:     ${uiIndexCheck}`);
  console.log(`  - licenses: ${licenses.outDir} (${licenses.count} npm packages)`);
  console.log(`  - crate licenses: ${crateLicenses.outDir} (${crateLicenses.count} crates)`);
}

const isMain = process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url);
if (isMain) {
  if (process.argv.includes('--rust-only')) {
    const { dstBin } = prepareRustKernelBundle();
    console.log(`[prepare-bundle] Rust 内核二进制已就绪: ${dstBin}`);
  } else {
    prepareBundle();
  }
}
