import fs from 'node:fs';
import path from 'node:path';
import { stripAnsiAndControl } from './cli-output-cleaner.js';

export interface CompactDiagnosticItem {
  tool: string;
  file?: string;
  line?: number;
  column?: number;
  code?: string;
  message: string;
  snippet?: string;
}

export interface CompactedDiagnosticsResult {
  summary: string;
  compactText: string;
  errorCount: number;
  rawChars: number;
  compactChars: number;
  compressionRatio: number;
  diagnostics: CompactDiagnosticItem[];
}

function isSensitiveRelPath(relPath: string): boolean {
  const normalized = relPath.replace(/\\/g, '/').toLowerCase();
  const base = path.posix.basename(normalized);
  if (base === '.env' || base.startsWith('.env.')) return true;
  if (base.endsWith('.pem') || base.endsWith('.key') || base.endsWith('.p12')) return true;
  if (
    base.includes('credentials') ||
    base.includes('id_rsa') ||
    base.includes('id_ed25519') ||
    (base.includes('secret') && !base.endsWith('.md') && !base.endsWith('.ts'))
  ) {
    return true;
  }
  return false;
}

function normalizeCandidateFilePath(rawFile: string, workspaceRoot?: string): string {
  const cleaned = rawFile.trim().replace(/^['"`]|['"`]$/g, '').replace(/\\/g, '/');
  if (!workspaceRoot) return cleaned;
  const resolvedRoot = path.resolve(workspaceRoot);
  if (path.isAbsolute(cleaned)) {
    const abs = path.resolve(cleaned);
    if (abs.startsWith(`${resolvedRoot}${path.sep}`)) {
      return path.relative(resolvedRoot, abs).replace(/\\/g, '/');
    }
    return cleaned;
  }
  return cleaned.replace(/^\.\//, '');
}

function readErrorLineContextSnippet(
  workspaceRoot: string,
  fileRelOrAbs: string,
  targetLine: number,
  radius = 4
): string | undefined {
  if (!workspaceRoot || !fileRelOrAbs || !Number.isFinite(targetLine) || targetLine < 1) {
    return undefined;
  }
  const resolvedRoot = path.resolve(workspaceRoot);
  const absPath = path.isAbsolute(fileRelOrAbs)
    ? path.resolve(fileRelOrAbs)
    : path.resolve(resolvedRoot, fileRelOrAbs);

  if (absPath !== resolvedRoot && !absPath.startsWith(`${resolvedRoot}${path.sep}`)) {
    return undefined;
  }

  const relPath = path.relative(resolvedRoot, absPath).replace(/\\/g, '/');
  if (!relPath || isSensitiveRelPath(relPath)) {
    return undefined;
  }

  try {
    const stat = fs.statSync(absPath);
    if (!stat.isFile() || stat.size > 512 * 1024) return undefined;
    const lines = fs.readFileSync(absPath, 'utf8').split(/\r?\n/);
    if (targetLine > lines.length) return undefined;

    const start = Math.max(1, targetLine - radius);
    const end = Math.min(lines.length, targetLine + radius);
    const out: string[] = [];
    for (let ln = start; ln <= end; ln += 1) {
      const marker = ln === targetLine ? '>>' : '  ';
      const content = (lines[ln - 1] ?? '').slice(0, 180);
      out.push(`${marker} L${ln}: ${content}`);
    }
    return out.join('\n');
  } catch {
    return undefined;
  }
}

function isBuildNoiseLine(trimmed: string): boolean {
  if (!trimmed) return true;
  if (/^✓\s+\d+\s+modules\s+transformed/i.test(trimmed)) return true;
  if (/^(?:transforming|rendering chunks|computing gzip size)\b/i.test(trimmed)) return true;
  if (/^dist\/[^\s]+\s+[\d.,]+\s*(?:kB|MB|B)\b/i.test(trimmed)) return true;
  if (/^\([!]?\)\s*Some chunks are larger/i.test(trimmed)) return true;
  if (/^[└┌│─\s]+$/.test(trimmed)) return true;
  if (/^(?:Lockfile is up to date|Already up to date|Scope:\s+all \d+ workspace)/i.test(trimmed)) {
    return true;
  }
  return false;
}

/**
 * 构建/测试错误日志压缩器：清洗 ANSI 与打包噪音、按文件/行号/错误码去重，并附带出错行上下源码片段
 */
export function compactBuildOrTestDiagnostics(input: {
  rawLogs: string;
  workspacePath?: string;
  exitCode?: number;
  maxChars?: number;
  maxItems?: number;
}): CompactedDiagnosticsResult {
  const rawLogs = input.rawLogs ?? '';
  const rawChars = rawLogs.length;
  const maxChars = Math.max(400, Math.min(8000, Math.floor(input.maxChars ?? 1800)));
  const maxItems = Math.max(1, Math.min(20, Math.floor(input.maxItems ?? 8)));

  const clean = stripAnsiAndControl(rawLogs);
  const rawLines = clean.split('\n');

  const items: CompactDiagnosticItem[] = [];
  const seenKeys = new Set<string>();

  const pushUnique = (item: CompactDiagnosticItem) => {
    const normFile = item.file ? normalizeCandidateFilePath(item.file, input.workspacePath) : undefined;
    const key = `${item.tool}|${normFile ?? ''}|${item.line ?? ''}|${item.code ?? ''}|${item.message.toLowerCase()}`;
    if (seenKeys.has(key)) return;
    seenKeys.add(key);
    items.push({
      ...item,
      ...(normFile ? { file: normFile } : {}),
      message: item.message.trim().slice(0, 240),
    });
  };

  for (let i = 0; i < rawLines.length; i += 1) {
    const line = rawLines[i];
    const trimmed = line.trim();
    if (isBuildNoiseLine(trimmed)) continue;

    // 1. TypeScript tsc: file.ts(12,5): error TS2345: msg 或 file.ts:12:5 - error TS2345: msg
    const tscParen = trimmed.match(
      /^(.+?)\((\d+),(\d+)\):\s*(error|warning)\s+(TS\d+):\s*(.+)$/i
    );
    if (tscParen) {
      if (tscParen[4].toLowerCase() === 'error') {
        pushUnique({
          tool: 'tsc',
          file: tscParen[1],
          line: Number(tscParen[2]),
          column: Number(tscParen[3]),
          code: tscParen[5].toUpperCase(),
          message: tscParen[6],
        });
      }
      continue;
    }

    const tscColon = trimmed.match(
      /^(.+?):(\d+):(\d+)\s*-\s*(error|warning)\s+(TS\d+):\s*(.+)$/i
    );
    if (tscColon) {
      if (tscColon[4].toLowerCase() === 'error') {
        pushUnique({
          tool: 'tsc',
          file: tscColon[1],
          line: Number(tscColon[2]),
          column: Number(tscColon[3]),
          code: tscColon[5].toUpperCase(),
          message: tscColon[6],
        });
      }
      continue;
    }

    // 2. Python Traceback: File "path", line 42 ...
    const pyFile = trimmed.match(/^File\s+"([^"]+)",\s+line\s+(\d+)/);
    if (pyFile) {
      let pyMsg = 'Python execution error';
      for (let j = i + 1; j < Math.min(rawLines.length, i + 15); j += 1) {
        const nextTrim = rawLines[j].trim();
        if (/^[A-Za-z_]\w*(?:Error|Exception):\s+.+/.test(nextTrim)) {
          pyMsg = nextTrim;
          break;
        }
      }
      pushUnique({
        tool: 'python',
        file: pyFile[1],
        line: Number(pyFile[2]),
        message: pyMsg,
      });
      continue;
    }

    // 3. Rust: error[E0xxx]: msg + --> file.rs:line:col
    const rustErr = trimmed.match(/^error(?:\[(E\d+)\])?:\s+(.+)$/);
    if (rustErr && i + 1 < rawLines.length) {
      const nextArrow = rawLines[i + 1].trim().match(/^-->\s+(.+?):(\d+):(\d+)$/);
      if (nextArrow) {
        pushUnique({
          tool: 'rustc',
          file: nextArrow[1],
          line: Number(nextArrow[2]),
          column: Number(nextArrow[3]),
          code: rustErr[1],
          message: rustErr[2],
        });
        continue;
      }
    }

    // 4. Vitest / Jest / Node Test 失败行 + Expected/Received
    const testFail = trimmed.match(/^(?:FAIL|✖|not ok\s+\d+\s+-)\s+(.+)$/i);
    if (testFail) {
      let detailMsg = testFail[1];
      for (let j = i + 1; j < Math.min(rawLines.length, i + 10); j += 1) {
        const nt = rawLines[j].trim();
        if (/^(?:AssertionError|Error|Expected|Received):/i.test(nt)) {
          detailMsg = `${detailMsg} | ${nt}`;
        }
      }
      pushUnique({
        tool: 'test',
        message: detailMsg,
      });
      continue;
    }

    // 5. ESLint / Go / Vite / esbuild: path:line:col: error msg 或 SyntaxError/TypeError/ReferenceError/Cannot find module
    const fileLocErr = trimmed.match(
      /^([A-Za-z0-9_./\\-]+\.(?:ts|tsx|mts|cts|js|jsx|mjs|cjs|py|go|rs|java|vue|svelte|css)):(\d+):(\d+):?\s+(?:error\s+)?(.+)$/i
    );
    if (fileLocErr && !/^https?:/i.test(fileLocErr[1])) {
      pushUnique({
        tool: fileLocErr[1].endsWith('.go') ? 'go' : 'build',
        file: fileLocErr[1],
        line: Number(fileLocErr[2]),
        column: Number(fileLocErr[3]),
        message: fileLocErr[4],
      });
      continue;
    }

    // 6. JS/Node 运行时异常或模块缺失
    if (
      /^(?:SyntaxError|TypeError|ReferenceError|RangeError|Error):\s+/.test(trimmed) ||
      /Cannot find module\s+['"]/.test(trimmed) ||
      /^ERR_[A-Z_]+/.test(trimmed)
    ) {
      let stackFile: string | undefined;
      let stackLine: number | undefined;
      for (let j = i + 1; j < Math.min(rawLines.length, i + 5); j += 1) {
        const st = rawLines[j].trim().match(/at\s+(?:.+?\s+)?\(?([^():\s]+):(\d+):\d+\)?/);
        if (st && !st[1].includes('node_modules') && !st[1].startsWith('node:')) {
          stackFile = st[1];
          stackLine = Number(st[2]);
          break;
        }
      }
      pushUnique({
        tool: 'runtime',
        file: stackFile,
        line: stackLine,
        message: trimmed,
      });
    }
  }

  const chosen = items.slice(0, maxItems);

  // 为前 3 条带有效路径和行号的诊断附加 ±4 行源码上下文
  if (input.workspacePath) {
    let attached = 0;
    for (const d of chosen) {
      if (attached >= 3) break;
      if (d.file && d.line) {
        const snippet = readErrorLineContextSnippet(input.workspacePath, d.file, d.line, 4);
        if (snippet) {
          d.snippet = snippet;
          attached += 1;
        }
      }
    }
  }

  let compactBody: string;
  let summary: string;

  if (chosen.length > 0) {
    const first = chosen[0];
    const firstLoc = first.file
      ? `${first.file}${first.line ? `:${first.line}` : ''}`
      : first.tool;
    summary = `共去重提炼 ${items.length} 处错误：${firstLoc} ${first.code ? `[${first.code}] ` : ''}${first.message.slice(0, 90)}`;

    const blocks: string[] = [
      `[压缩错误诊断 · ${items.length} 处去重错误${input.exitCode !== undefined ? ` · exit=${input.exitCode}` : ''}]`,
    ];
    for (let idx = 0; idx < chosen.length; idx += 1) {
      const d = chosen[idx];
      const loc = d.file
        ? `${d.file}${d.line ? `:${d.line}${d.column ? `:${d.column}` : ''}` : ''}`
        : d.tool;
      blocks.push(`${idx + 1}. [${d.tool}${d.code ? ` ${d.code}` : ''}] ${loc}: ${d.message}`);
      if (d.snippet) {
        blocks.push(d.snippet);
      }
    }
    compactBody = blocks.join('\n');
  } else {
    // 兜底：保留清洗去噪后尾部关键错误行
    const meaningfulTail = rawLines
      .map((l) => l.trim())
      .filter((l) => !isBuildNoiseLine(l))
      .filter((l, idx, arr) => idx === 0 || l !== arr[idx - 1])
      .slice(-12);

    const errFocus = meaningfulTail.filter((l) =>
      /(error|failed|exception|fatal|enoent|eacces|denied|cannot|unexpected|exit)/i.test(l)
    );
    const selectedTail = errFocus.length > 0 ? errFocus.slice(-10) : meaningfulTail;
    summary =
      selectedTail[selectedTail.length - 1]?.slice(0, 110) ??
      `进程非正常退出 (exitCode=${input.exitCode ?? 1})`;
    compactBody =
      selectedTail.length > 0
        ? `[压缩错误诊断 · 尾部关键日志]\n${selectedTail.join('\n')}`
        : `[压缩错误诊断]\n${summary}`;
  }

  if (compactBody.length > maxChars) {
    compactBody = `${compactBody.slice(0, maxChars - 3).trimEnd()}...`;
  }

  const compactChars = compactBody.length;
  const compressionRatio =
    rawChars > 0 ? Math.max(0, Number((1 - compactChars / rawChars).toFixed(4))) : 0;

  return {
    summary,
    compactText: compactBody,
    errorCount: items.length,
    rawChars,
    compactChars,
    compressionRatio,
    diagnostics: chosen,
  };
}
