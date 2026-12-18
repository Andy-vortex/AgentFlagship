/**
 * Decides whether a built-in install command may run inside the app. Only a plain package-manager
 * install, run without a shell, qualifies. Anything that downloads and executes a remote script,
 * needs sudo or goes through a shell is shown to the user to run in their own terminal.
 */
export type CliInstallPlan =
  | { mode: 'in-app'; command: string; args: string[] }
  | { mode: 'manual'; reason: string };

const PACKAGE_MANAGERS: Readonly<Record<string, readonly string[]>> = {
  npm: ['install'],
  pnpm: ['add', 'install'],
  brew: ['install'],
  pip: ['install'],
  pip3: ['install'],
  uv: ['tool install'],
  winget: ['install'],
};

export function classifyInstallCommand(command: string): CliInstallPlan {
  const trimmed = command.trim();
  const words = trimmed.split(/\s+/).filter(Boolean);
  if (words.includes('sudo')) {
    return { mode: 'manual', reason: '安装命令需要管理员权限（sudo）' };
  }
  if (/\b(?:curl|wget|irm|iwr|Invoke-WebRequest|Invoke-RestMethod)\b|\biex\b|:\/\//i.test(trimmed)) {
    return { mode: 'manual', reason: '安装命令会从网络下载脚本或文件并直接执行' };
  }
  if (!trimmed || /[|&;<>()`$"'\\\n\r]/.test(trimmed)) {
    return { mode: 'manual', reason: '安装命令需要通过 shell 执行' };
  }
  const verbs = PACKAGE_MANAGERS[words[0]];
  const verb = verbs?.find((v) => words.slice(1, 1 + v.split(' ').length).join(' ') === v);
  if (!verb || words.length <= 1 + verb.split(' ').length) {
    return { mode: 'manual', reason: '安装命令不是常见包管理器的安装命令' };
  }
  return { mode: 'in-app', command: words[0], args: words.slice(1) };
}
