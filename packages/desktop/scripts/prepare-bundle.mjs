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
const bundleRustKernelDir = path.join(bundleDir, 'kernel-rs');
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
 * 构建 Rust 内核 release 二进制并拷贝到 bundle/kernel-rs/。
 * 构建失败或二进制缺失时直接抛错，不静默跳过。
 */
export function prepareRustKernelBundle(options = {}) {
  const root = options.repoRoot ?? repoRoot;
  const outDir = options.outDir ?? bundleRustKernelDir;
  const platform = options.platform ?? process.platform;
  const target = (options.target ?? process.env.CARGO_BUILD_TARGET ?? '').trim() || undefined;
  const runCmd = options.runCmd ?? run;

  const cargoArgs = ['build', '--release', '--locked', '-p', 'agentflagship-kernel'];
  if (target) {
    cargoArgs.push('--target', target);
  }
  runCmd('cargo', cargoArgs, root);

  const binName = rustKernelBinaryName(platform, target);
  const srcBin = target
    ? path.join(root, 'target', target, 'release', binName)
    : path.join(root, 'target', 'release', binName);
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

export function prepareBundle() {
  const { version, channel } = verifyVersion(repoRoot);

  // 1. 如尚未生成高清应用图标则自动生成
  if (!fs.existsSync(iconPath)) {
    run('node', [path.join(desktopDir, 'scripts', 'generate-icon.mjs')], desktopDir);
  }

  // 2. 全量构建 shared / kernel / ui / desktop
  run('pnpm', ['--filter', '@agent-office/shared', 'build']);
  run('pnpm', ['--filter', '@agent-office/kernel', 'build']);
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
  fs.mkdirSync(bundleRustKernelDir, { recursive: true });
  fs.mkdirSync(bundleUiDir, { recursive: true });

  // 5. 部署完全独立、无外部 pnpm 软链的生产态 @agent-office/kernel（过渡期保留）
  try {
    run('pnpm', ['--filter', '@agent-office/kernel', 'deploy', '--prod', '--legacy', bundleKernelDir]);
  } catch {
    // 兼容部分 pnpm 版本不支持 --legacy 参数的情况
    run('pnpm', ['--filter', '@agent-office/kernel', 'deploy', '--prod', bundleKernelDir]);
  }

  // 确保 dist 编译产物完整存在（避免 deploy 仅拷贝 src 或忽略未纳入 files 的 dist）
  const kernelDistSrc = path.join(repoRoot, 'packages', 'kernel', 'dist');
  const kernelDistDst = path.join(bundleKernelDir, 'dist');
  fs.cpSync(kernelDistSrc, kernelDistDst, { recursive: true, force: true });

  const sharedDistSrc = path.join(repoRoot, 'packages', 'shared', 'dist');
  const bundledSharedDir = path.join(bundleKernelDir, 'node_modules', '@agent-office', 'shared');
  if (fs.existsSync(bundledSharedDir) && fs.existsSync(sharedDistSrc)) {
    const realSharedDir = fs.realpathSync(bundledSharedDir);
    // 若仍是指向仓库外/内的软链，替换为实目录拷贝以便跨机器/App 迁移独立运行
    if (fs.lstatSync(bundledSharedDir).isSymbolicLink()) {
      fs.rmSync(bundledSharedDir, { recursive: true, force: true });
      fs.cpSync(realSharedDir, bundledSharedDir, { recursive: true, dereference: true });
    }
    fs.cpSync(sharedDistSrc, path.join(bundledSharedDir, 'dist'), {
      recursive: true,
      force: true,
    });

    // 打包态的 node_modules/@agent-office/shared 必须指向编译后的 ./dist/index.js，
    // 避免 Node 触发 ERR_UNSUPPORTED_NODE_MODULES_TYPE_STRIPPING
    const sharedPkgPath = path.join(bundledSharedDir, 'package.json');
    if (fs.existsSync(sharedPkgPath)) {
      const sharedPkg = JSON.parse(fs.readFileSync(sharedPkgPath, 'utf8'));
      sharedPkg.main = './dist/index.js';
      sharedPkg.types = './dist/index.d.ts';
      sharedPkg.exports = {
        '.': {
          types: './dist/index.d.ts',
          import: './dist/index.js',
          default: './dist/index.js',
        },
      };
      fs.writeFileSync(sharedPkgPath, `${JSON.stringify(sharedPkg, null, 2)}\n`, 'utf8');
    }
  }

  // 5b. 构建并拷贝 Rust 内核 release 二进制到 bundle/kernel-rs/
  const { dstBin: rustKernelCheck } = prepareRustKernelBundle();

  // 6. 拷贝前端静态构建产物至 bundle/ui
  const uiDistSrc = path.join(repoRoot, 'packages', 'ui', 'dist');
  fs.cpSync(uiDistSrc, bundleUiDir, { recursive: true, force: true });

  // 7. 校验独立打包资源完整性
  const entryCheck = path.join(bundleKernelDir, 'dist', 'index.js');
  const uiIndexCheck = path.join(bundleUiDir, 'index.html');
  if (!fs.existsSync(entryCheck)) {
    throw new Error(`bundle 校验失败：缺少 ${entryCheck}`);
  }
  if (!fs.existsSync(rustKernelCheck)) {
    throw new Error(`bundle 校验失败：缺少 ${rustKernelCheck}`);
  }
  if (!fs.existsSync(uiIndexCheck)) {
    throw new Error(`bundle 校验失败：缺少 ${uiIndexCheck}`);
  }

  console.log('[prepare-bundle] 独立桌面运行资源组装完成:');
  console.log(`  - kernel:    ${entryCheck}`);
  console.log(`  - kernel-rs: ${rustKernelCheck}`);
  console.log(`  - ui:        ${uiIndexCheck}`);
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
