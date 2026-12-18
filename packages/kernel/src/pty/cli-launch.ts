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
