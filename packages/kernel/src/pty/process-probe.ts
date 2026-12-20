import { execFile } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { promisify } from 'node:util';

const execFileAsync = promisify(execFile);

/**
 * 读取命令输出；命令自行退出但返回非零时（如 lsof 部分条目无权读取）仍使用其标准输出。
 * 超时被杀、被信号结束、输出超限、命令不存在等情况下输出可能不完整，一律返回 null（无法检查）。
 */
export async function readCommand(command: string, args: string[], timeoutMs = 10_000, maxBuffer = 16 * 1024 * 1024): Promise<string | null> {
  try {
    const { stdout } = await execFileAsync(command, args, { encoding: 'utf8', maxBuffer, timeout: timeoutMs, windowsHide: true });
    return stdout;
  } catch (err) {
    const error = err as { code?: unknown; killed?: unknown; signal?: unknown; stdout?: unknown };
    const exitedOnItsOwn = typeof error.code === 'number' && error.killed !== true && !error.signal;
    return exitedOnItsOwn && typeof error.stdout === 'string' ? error.stdout : null;
  }
}

async function procIds(): Promise<string[] | null> {
  try {
    return (await fs.promises.readdir('/proc')).filter((name) => /^\d+$/.test(name));
  } catch {
    return null;
  }
}

/**
 * 列出进程组中仍存活（非僵尸）的成员 PID。
 * 返回 null 表示本平台或当前环境无法枚举。
 */
export async function groupMembers(pgid: number): Promise<number[] | null> {
  if (process.platform === 'win32') return null;
  if (process.platform === 'linux') {
    const ids = await procIds();
    if (!ids) return null;
    const members: number[] = [];
    for (const id of ids) {
      let stat: string;
      try {
        stat = await fs.promises.readFile(`/proc/${id}/stat`, 'utf8');
      } catch {
        continue; // 进程已消失
      }
      // 第二列为括号内的命令名，可能含空格；其后依次为 state、ppid、pgrp。
      const fields = stat.slice(stat.lastIndexOf(')') + 2).split(' ');
      if (fields[0] === 'Z' || fields[0] === 'X') continue;
      if (Number(fields[2]) === pgid) members.push(Number(id));
    }
    return members;
  }
  const out = await readCommand('ps', ['-A', '-o', 'pid=,pgid=,stat=']);
  if (out === null) return null;
  const members: number[] = [];
  for (const line of out.split('\n')) {
    const [pid, group, state] = line.trim().split(/\s+/);
    if (!pid || Number(group) !== pgid || !state || state.startsWith('Z')) continue;
    members.push(Number(pid));
  }
  return members;
}

const inside = (root: string, candidate: string) =>
  candidate === root || candidate.startsWith(root.endsWith(path.sep) ? root : `${root}${path.sep}`);

/**
 * 列出工作目录位于 dir 内的进程（不含内核自身），只用于报告，从不结束这些进程。
 * Linux 读取 /proc/<pid>/cwd，macOS 等使用 lsof；Windows 不做额外检查，返回空列表。
 * 返回 null 表示无法检查（例如没有 lsof）。
 */
export async function processesInside(dir: string): Promise<number[] | null> {
  if (process.platform === 'win32') return [];
  let root: string;
  try {
    root = await fs.promises.realpath(dir);
  } catch {
    return []; // 目录不存在，不可能有进程停留其中
  }
  const found = new Set<number>();
  if (process.platform === 'linux') {
    const ids = await procIds();
    if (!ids) return null;
    for (const id of ids) {
      let cwd: string;
      try {
        cwd = (await fs.promises.readlink(`/proc/${id}/cwd`)).replace(/ \(deleted\)$/, '');
      } catch {
        continue; // 进程已消失、僵尸或无权读取
      }
      if (inside(root, cwd)) found.add(Number(id));
    }
  } else {
    const out = await readCommand('lsof', ['-n', '-P', '-w', '-d', 'cwd', '-F', 'pn']);
    if (out === null) return null;
    let pid = 0;
    for (const line of out.split('\n')) {
      if (line.startsWith('p')) pid = Number(line.slice(1));
      else if (line.startsWith('n') && pid && inside(root, line.slice(1))) found.add(pid);
    }
  }
  found.delete(process.pid);
  return [...found].sort((a, b) => a - b);
}
