import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';

/**
 * 在 macOS / Linux GUI 应用启动时恢复完整登录 Shell 的 PATH 环境变量，
 * 彻底解决双击 .app 后找不到 Homebrew / nvm / fnm / Volta / 用户目录 CLI 的问题。
 */
export function resolveLoginShellEnv(): NodeJS.ProcessEnv {
  const env: NodeJS.ProcessEnv = { ...process.env };
  if (process.platform === 'win32') {
    return env;
  }

  const home = os.homedir();
  const shell = process.env.SHELL || (process.platform === 'darwin' ? '/bin/zsh' : '/bin/bash');
  let loginPath = '';

  try {
    const marker = '__AO_ENV_PATH__';
    const raw = execFileSync(shell, ['-lc', `printf "${marker}%s${marker}" "$PATH"`], {
      encoding: 'utf8',
      timeout: 3000,
      stdio: ['ignore', 'pipe', 'ignore'],
      env: { ...process.env, TERM: 'xterm-256color' },
    });
    const startIdx = raw.indexOf(marker);
    const endIdx = raw.lastIndexOf(marker);
    if (startIdx !== -1 && endIdx > startIdx) {
      loginPath = raw.slice(startIdx + marker.length, endIdx).trim();
    }
  } catch {
    // 若用户登录 Shell 初始化失败，下面由标准目录兜底补齐
  }

  const fallbackDirs: string[] = [
    '/opt/homebrew/bin',
    '/opt/homebrew/sbin',
    '/usr/local/bin',
    '/usr/local/sbin',
    path.join(home, 'Library', 'pnpm'),
    path.join(home, '.local', 'share', 'pnpm'),
    path.join(home, '.local', 'bin'),
    path.join(home, '.volta', 'bin'),
    path.join(home, '.bun', 'bin'),
    path.join(home, '.cargo', 'bin'),
    path.join(home, '.npm-global', 'bin'),
    '/usr/bin',
    '/bin',
    '/usr/sbin',
    '/sbin',
  ];

  // 自动探测 nvm 最新可用 Node 版本 bin 目录
  try {
    const nvmDir = path.join(home, '.nvm', 'versions', 'node');
    if (fs.existsSync(nvmDir)) {
      const versions = fs
        .readdirSync(nvmDir)
        .filter((v) => v.startsWith('v'))
        .sort((a, b) => b.localeCompare(a, undefined, { numeric: true }));
      for (const v of versions) {
        fallbackDirs.unshift(path.join(nvmDir, v, 'bin'));
      }
    }
  } catch {
    // 忽略目录不可读情况
  }

  // 自动探测 fnm 节点路径
  try {
    const fnmDir = path.join(home, 'Library', 'Application Support', 'fnm', 'node-versions');
    if (fs.existsSync(fnmDir)) {
      const versions = fs
        .readdirSync(fnmDir)
        .filter((v) => v.startsWith('v'))
        .sort((a, b) => b.localeCompare(a, undefined, { numeric: true }));
      for (const v of versions) {
        fallbackDirs.unshift(path.join(fnmDir, v, 'installation', 'bin'));
      }
    }
  } catch {
    // ignore
  }

  const merged: string[] = [];
  const seen = new Set<string>();
  const addSegments = (pathStr: string | undefined) => {
    if (!pathStr) return;
    for (const seg of pathStr.split(path.delimiter)) {
      const clean = seg.trim();
      if (!clean || seen.has(clean)) continue;
      seen.add(clean);
      merged.push(clean);
    }
  };

  addSegments(loginPath);
  addSegments(process.env.PATH);
  for (const dir of fallbackDirs) {
    if (seen.has(dir)) continue;
    try {
      if (fs.existsSync(dir)) {
        seen.add(dir);
        merged.push(dir);
      }
    } catch {
      // ignore
    }
  }

  env.PATH = merged.join(path.delimiter);
  if (!env.HOME) env.HOME = home;
  if (!env.LANG) env.LANG = 'en_US.UTF-8';
  return env;
}
