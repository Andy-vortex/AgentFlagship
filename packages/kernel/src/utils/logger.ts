import fs from 'node:fs';
import path from 'node:path';
import { getAgentHubRootDir } from '../db/database.js';
import { PRIVATE_FILE_MODE, ensurePrivateDir, tightenDataDir } from './private-files.js';

export type KernelLogLevel = 'INFO' | 'WARN' | 'ERROR';

const MAX_LOG_SIZE_BYTES = 5 * 1024 * 1024;
// Permissions are checked once per log directory per process, not on every line.
let tightenedLogDir: string | undefined;

/** 获取持久化日志目录（~/.agenthub/logs） */
export function getKernelLogDir(): string {
  return path.join(getAgentHubRootDir(), 'logs');
}

/** 获取内核主日志文件路径（~/.agenthub/logs/kernel.log） */
export function getKernelLogFilePath(): string {
  return path.join(getKernelLogDir(), 'kernel.log');
}

function serializeDetail(detail: unknown): string {
  if (detail === undefined || detail === null) return '';
  if (detail instanceof Error) {
    return detail.stack || detail.message || String(detail);
  }
  if (typeof detail === 'string') {
    return detail;
  }
  try {
    return JSON.stringify(detail);
  } catch {
    return String(detail);
  }
}

function rotateIfOversized(filePath: string): void {
  if (!fs.existsSync(filePath)) return;
  const stat = fs.statSync(filePath);
  if (stat.size < MAX_LOG_SIZE_BYTES) return;
  const prevPath = path.join(path.dirname(filePath), 'kernel.prev.log');
  if (fs.existsSync(prevPath)) {
    fs.rmSync(prevPath, { force: true });
  }
  fs.renameSync(filePath, prevPath);
}

/**
 * 向 ~/.agenthub/logs/kernel.log 追加一条结构化诊断日志。
 * 全程静默 try/catch 保护，避免日志写入异常影响业务调度。
 */
export function appendKernelLog(
  level: KernelLogLevel,
  scope: string,
  message: string,
  detail?: unknown
): void {
  try {
    const logDir = getKernelLogDir();
    if (tightenedLogDir !== logDir) {
      ensurePrivateDir(logDir);
      tightenDataDir(logDir);
      tightenedLogDir = logDir;
    }
    const logFile = getKernelLogFilePath();
    rotateIfOversized(logFile);

    const ts = new Date().toISOString();
    const detailText = serializeDetail(detail);
    const header = `[${ts}] [pid:${process.pid}] [${level}] [${scope}] ${message}`;
    const line = detailText ? `${header}\n${detailText}\n` : `${header}\n`;
    fs.appendFileSync(logFile, line, { encoding: 'utf8', mode: PRIVATE_FILE_MODE });
  } catch {
    // 静默兜底，绝不向业务调用方抛错
  }
}

/**
 * 安全读取 ~/.agenthub/logs/kernel.log 尾部最多 maxLines 行。
 */
export function readRecentKernelLogs(maxLines = 200): {
  logFile: string;
  lines: string[];
} {
  const logFile = getKernelLogFilePath();
  try {
    if (!fs.existsSync(logFile)) {
      return { logFile, lines: [] };
    }
    const clamped = Math.min(1000, Math.max(1, Math.floor(maxLines || 200)));
    const content = fs.readFileSync(logFile, 'utf8');
    const allLines = content.split(/\r?\n/);
    if (allLines.length > 0 && allLines[allLines.length - 1] === '') {
      allLines.pop();
    }
    return {
      logFile,
      lines: allLines.slice(-clamped),
    };
  } catch {
    return { logFile, lines: [] };
  }
}
