import fs from 'node:fs';
import path from 'node:path';

/**
 * How to start an installed CLI with an argv array and no shell, the way the Rust kernel's
 * process layer does it (crates/kernel/src/process/resolve.rs):
 *
 * - POSIX: the file itself.
 * - Windows `.exe`/`.com`: the file itself. A path without one of the `PATHEXT` extensions is
 *   tried with each of them, in order.
 * - Windows `.cmd`/`.bat` written by npm's cmd-shim (`"%_prog%" "%dp0%\<script>" %*`, or the
 *   older `"%~dp0\node.exe" "%~dp0\<script>" %*`): node, with the script as the first argument.
 *   node is the shim folder's own node.exe, else the first node.exe on PATH (never the current
 *   folder).
 * - Any other batch file, PowerShell script or file kind is refused: cmd.exe would expand,
 *   split or cut the prompts these CLIs take as arguments.
 */
export interface CliLaunch {
  file: string;
  /** Arguments that come before the CLI's own arguments (the shim's script). */
  prefix: string[];
}

export interface LaunchFiles {
  isFile(file: string): boolean;
  readText(file: string): string | undefined;
}

const realFiles: LaunchFiles = {
  isFile(file) {
    try { return fs.statSync(file).isFile(); } catch { return false; }
  },
  readText(file) {
    try {
      // A shim is a few hundred bytes; anything large is not one.
      if (fs.statSync(file).size > 64 * 1024) return undefined;
      return fs.readFileSync(file, 'utf8');
    } catch { return undefined; }
  },
};

export function parsePathext(value: string | undefined): string[] {
  const text = value?.trim() ? value : '.COM;.EXE;.BAT;.CMD';
  const out: string[] = [];
  for (const ext of text.split(';').map((e) => e.trim().toLowerCase())) {
    if (ext.startsWith('.') && ext.length > 1 && !out.includes(ext)) out.push(ext);
  }
  return out;
}

/** The script an npm `.cmd` shim runs with node, relative to the shim's folder, or undefined. */
export function npmShimScript(text: string): string | undefined {
  const lines = text.split(/\r?\n/).map((l) => l.trim());
  const line = [...lines].reverse().find((l) => l !== '');
  if (!line) return undefined;
  let runsNode: boolean;
  if (line.includes('"%_prog%"')) {
    // The `_prog` form must set the program to node and nothing else.
    const sets = lines.filter((l) => l.toUpperCase().startsWith('SET "_PROG='));
    runsNode = sets.length > 0 && sets.every((l) => {
      const lower = l.toLowerCase();
      return lower === 'set "_prog=node"' || lower === 'set "_prog=%dp0%\\node.exe"';
    });
  } else {
    const lower = line.toLowerCase();
    runsNode = lower.startsWith('"%~dp0\\node.exe"') || lower.startsWith('@"%~dp0\\node.exe"');
  }
  if (!runsNode || !line.endsWith('%*')) return undefined;
  const rest = line.slice(0, -2).trimEnd();
  if (!rest.endsWith('"')) return undefined;
  const quoted = rest.slice(0, -1);
  const start = quoted.lastIndexOf('"');
  if (start < 0) return undefined;
  const inner = quoted.slice(start + 1);
  const prefix = ['%dp0%\\', '%~dp0\\'].find((p) => inner.startsWith(p));
  if (!prefix) return undefined;
  const relative = inner.slice(prefix.length);
  if (!relative || /["%!]/.test(relative)) return undefined;
  // The part between the program and the script must be blank: no extra arguments.
  const before = quoted.slice(0, start);
  const programEnd = before.lastIndexOf('"');
  if (programEnd < 0 || before.slice(programEnd + 1).trim() !== '') return undefined;
  return relative;
}

export function resolveCliLaunch(
  executablePath: string,
  platform: NodeJS.Platform = process.platform,
  env: NodeJS.ProcessEnv = process.env,
  files: LaunchFiles = realFiles,
): CliLaunch {
  if (platform !== 'win32') return { file: executablePath, prefix: [] };
  const p = path.win32;
  const extensions = parsePathext(env.PATHEXT);
  const own = p.extname(executablePath).toLowerCase();
  const candidates = [
    ...(extensions.includes(own) ? [executablePath] : []),
    ...extensions.map((ext) => executablePath + ext),
  ];
  const found = candidates.find((c) => files.isFile(c));
  if (!found) throw new Error(`找不到程序 ${executablePath}`);
  const ext = p.extname(found).toLowerCase();
  if (ext === '.exe' || ext === '.com') return { file: found, prefix: [] };
  if (ext === '.cmd' || ext === '.bat') {
    const text = files.readText(found);
    const relative = text === undefined ? undefined : npmShimScript(text);
    if (relative) {
      const folder = p.dirname(found);
      const script = p.join(folder, ...relative.split('\\').filter(Boolean));
      if (files.isFile(script)) {
        const ownNode = p.join(folder, 'node.exe');
        const node = files.isFile(ownNode) ? ownNode : findNode(env, files);
        if (node) return { file: node, prefix: [script] };
      }
    }
  }
  throw new Error(`无法不经 cmd.exe 直接启动这个程序: ${found}`);
}

function findNode(env: NodeJS.ProcessEnv, files: LaunchFiles): string | undefined {
  const pathValue = env.Path ?? env.PATH ?? Object.entries(env).find(([k]) => k.toUpperCase() === 'PATH')?.[1] ?? '';
  for (const dir of pathValue.split(';').map((d) => d.trim()).filter(Boolean)) {
    for (const name of ['node.exe', 'node.com']) {
      const candidate = path.win32.join(dir, name);
      if (files.isFile(candidate)) return candidate;
    }
  }
  return undefined;
}

function envValue(env: NodeJS.ProcessEnv, key: string): string | undefined {
  return env[key] ?? Object.entries(env).find(([k]) => k.toUpperCase() === key)?.[1];
}

/**
 * The file a program name stands for on Windows, as the Rust kernel's `process::resolve::find`:
 * a name with a folder is tried as is (with each `PATHEXT` extension); a bare name is looked up in
 * the `PATH` folders only, in order, never in the current folder (a file in the workspace must
 * not shadow a real tool).
 */
export function findWindowsProgram(program: string, env: NodeJS.ProcessEnv = process.env, files: LaunchFiles = realFiles): string {
  const p = path.win32;
  if (!program || program.includes('\0')) throw new Error(`找不到程序 ${program}`);
  const extensions = parsePathext(envValue(env, 'PATHEXT'));
  const candidates = (base: string) => [
    ...(extensions.includes(p.extname(base).toLowerCase()) ? [base] : []),
    ...extensions.map((ext) => base + ext),
  ];
  const hasFolder = /[\\/:]/.test(program);
  const bases = hasFolder ? [program] : (envValue(env, 'PATH') ?? '').split(';').map((d) => d.trim()).filter(Boolean).map((d) => p.join(d, program));
  for (const base of bases) {
    const found = candidates(base).find((c) => files.isFile(c));
    if (found) return found;
  }
  throw new Error(`找不到程序 ${program}`);
}

/**
 * One argument as the C runtime (and node, and every CLI built on it) splits a Windows command
 * line: quoted when it is empty or has white space (line breaks included) or a quote; a quote
 * becomes `\"`, and backslashes are doubled only where they come before a quote. NUL cannot be
 * carried on a command line and is refused.
 */
export function quoteWindowsArg(arg: string): string {
  if (arg.includes('\0')) throw new Error('参数含有 NUL 字符，无法放进 Windows 命令行');
  if (arg !== '' && !/[\s"]/.test(arg)) return arg;
  let out = '"';
  let backslashes = 0;
  for (const ch of arg) {
    if (ch === '\\') {
      backslashes++;
      continue;
    }
    out += ch === '"' ? '\\'.repeat(backslashes * 2 + 1) + '"' : '\\'.repeat(backslashes) + ch;
    backslashes = 0;
  }
  return out + '\\'.repeat(backslashes * 2) + '"';
}

/** The arguments after the program, as one Windows command line (see quoteWindowsArg). */
export function windowsCommandLine(args: readonly string[]): string {
  return args.map(quoteWindowsArg).join(' ');
}

/**
 * One argument in double quotes for a batch file started through cmd.exe, as the Rust kernel's
 * `process::windows_cmd::quote`. Inside quotes cmd treats `& | < > ^ ( )` as text; trailing
 * backslashes are doubled. What cmd.exe cannot carry safely is refused instead of guessed: `"`
 * (no escape inside quotes), `%` (expanded even inside quotes), `!` (expanded if the batch file
 * turns delayed expansion on), line breaks and other control characters (they end the command).
 */
export function quoteForCmd(text: string): string {
  for (const ch of text) {
    const code = ch.codePointAt(0)!;
    let reason: string | undefined;
    if (ch === '"') reason = '含有双引号';
    else if (ch === '%') reason = '含有 %';
    else if (ch === '!') reason = '含有 !';
    else if (ch === '\r' || ch === '\n') reason = '含有换行';
    else if (code < 0x20 && ch !== '\t') reason = '含有控制字符';
    if (reason) throw new Error(`参数无法安全地交给 cmd.exe（${reason}）: ${text.slice(0, 80)}`);
  }
  const trailing = text.length - text.replace(/\\+$/, '').length;
  return '"' + text + '\\'.repeat(trailing) + '"';
}

/** `cmd.exe` from `%SystemRoot%\System32` (not `%ComSpec%`, which the environment can point anywhere). */
export function windowsCmdExe(env: NodeJS.ProcessEnv = process.env): string {
  const root = envValue(env, 'SYSTEMROOT')?.trim() || 'C:\\Windows';
  return path.win32.join(root, 'System32', 'cmd.exe');
}

/** The text after cmd.exe that runs a batch file with these arguments (every part through quoteForCmd). */
export function cmdBatchCommandLine(batchFile: string, args: readonly string[]): string {
  return `/d /v:off /s /c "${[batchFile, ...args].map(quoteForCmd).join(' ')}"`;
}

/** How to start a program with an argv array and no shell. */
export interface ProgramLaunch {
  file: string;
  /** The arguments as an array; on Windows also as one command line, already quoted. */
  args: string[];
  /** Windows: the command line to pass as is (node-pty string form, or windowsVerbatimArguments). */
  commandLine?: string;
  /** Windows: `file` is cmd.exe and `args` is `[commandLine]`, to be passed without further quoting. */
  viaCmd?: boolean;
}

/**
 * How the kernel starts a program: POSIX starts the file itself. On Windows nothing reaches
 * cmd.exe that it could change: `.exe`/`.com` start directly; an npm `.cmd` shim starts as
 * `node <script>`; any other `.cmd`/`.bat` goes through `cmd.exe /d /v:off /s /c` only when every
 * argument survives quoteForCmd (otherwise this throws, and the program is not started); other
 * file kinds are refused. The same rules as the Rust kernel (crates/kernel/src/process/resolve.rs,
 * windows_cmd.rs).
 */
export function resolveProgramLaunch(
  program: string,
  args: readonly string[],
  platform: NodeJS.Platform = process.platform,
  env: NodeJS.ProcessEnv = process.env,
  files: LaunchFiles = realFiles,
): ProgramLaunch {
  if (platform !== 'win32') return { file: program, args: [...args] };
  const p = path.win32;
  const found = findWindowsProgram(program, env, files);
  const ext = p.extname(found).toLowerCase();
  if (ext === '.exe' || ext === '.com') return { file: found, args: [...args], commandLine: windowsCommandLine(args) };
  if (ext === '.cmd' || ext === '.bat') {
    try {
      const launch = resolveCliLaunch(found, platform, env, files);
      const all = [...launch.prefix, ...args];
      return { file: launch.file, args: all, commandLine: windowsCommandLine(all) };
    } catch {
      // Not an npm shim: the narrow cmd.exe path below.
    }
    const commandLine = cmdBatchCommandLine(found, args);
    return { file: windowsCmdExe(env), args: [commandLine], commandLine, viaCmd: true };
  }
  throw new Error(`无法直接启动这类文件: ${found}`);
}
