import { createHash, randomUUID } from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import ts from 'typescript';
import type {
  KernelRepository,
  RepoEdgeRecord,
  RepoFileRecord,
  RepoIndexStats,
  RepoSymbolRecord,
} from '../db/repository.js';
import { resolvesOutsideSync } from '../utils/workspace-boundary.js';

const IGNORED_DIRS = new Set([
  '.git',
  'node_modules',
  'dist',
  'build',
  '.next',
  '.nuxt',
  '.turbo',
  '.cache',
  '.venv',
  'venv',
  '__pycache__',
  'target',
  'coverage',
  'out',
  '.agenthub',
  '.DS_Store',
]);

const TS_EXT_MAP: Record<string, { lang: string; scriptKind: ts.ScriptKind }> = {
  '.ts': { lang: 'typescript', scriptKind: ts.ScriptKind.TS },
  '.tsx': { lang: 'tsx', scriptKind: ts.ScriptKind.TSX },
  '.mts': { lang: 'typescript', scriptKind: ts.ScriptKind.TS },
  '.cts': { lang: 'typescript', scriptKind: ts.ScriptKind.TS },
  '.js': { lang: 'javascript', scriptKind: ts.ScriptKind.JS },
  '.jsx': { lang: 'jsx', scriptKind: ts.ScriptKind.JSX },
  '.mjs': { lang: 'javascript', scriptKind: ts.ScriptKind.JS },
  '.cjs': { lang: 'javascript', scriptKind: ts.ScriptKind.JS },
};

const OTHER_LANG_EXT_MAP: Record<string, string> = {
  '.py': 'python',
  '.go': 'go',
  '.rs': 'rust',
  '.java': 'java',
};

const MAX_INDEXABLE_FILE_BYTES = 512 * 1024;
const MAX_INDEXED_FILES = 1500;
const INDEX_COOLDOWN_MS = 15_000;
const MAX_SIGNATURE_CHARS = 150;
const MAX_BODY_LINES = 260;

export interface RepoIndexResult {
  workspacePath: string;
  indexedFiles: number;
  touchedFiles: number;
  skippedFiles: number;
  removedFiles: number;
  totalFiles: number;
  totalSymbols: number;
  totalEdges: number;
  durationMs: number;
  cached?: boolean;
}

export interface RepoMapResult {
  text: string;
  stats: RepoIndexStats;
  shownFiles: number;
}

export interface ReadSymbolBodyResult {
  found: boolean;
  workspacePath: string;
  relPath: string;
  symbolName?: string;
  matchedSymbol?: RepoSymbolRecord | null;
  startLine: number;
  endLine: number;
  totalLines: number;
  truncated: boolean;
  content: string;
  error?: string;
}

export interface SymbolReferenceItem {
  relPath: string;
  line: number;
  snippet: string;
  matchType: 'import' | 'usage';
}

export interface FindReferencesResult {
  symbolName: string;
  definitions: RepoSymbolRecord[];
  importEdges: RepoEdgeRecord[];
  references: SymbolReferenceItem[];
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

function normalizeCompactText(text: string, maxLen = MAX_SIGNATURE_CHARS): string {
  const collapsed = text.replace(/\s+/g, ' ').trim();
  return collapsed.length > maxLen ? `${collapsed.slice(0, maxLen - 3)}...` : collapsed;
}

function isMinifiedOrGenerated(content: string): boolean {
  const lines = content.split(/\r?\n/, 6);
  const sample = lines.slice(0, 5);
  if (sample.length === 0) return false;
  const totalLen = sample.reduce((sum, l) => sum + l.length, 0);
  return totalLen / sample.length > 500;
}

function sha256(text: string): string {
  return createHash('sha256').update(text).digest('hex');
}

function hasExportModifier(node: ts.Node): boolean {
  if (!ts.canHaveModifiers(node)) return false;
  const mods = ts.getModifiers(node);
  return Boolean(mods?.some((m) => m.kind === ts.SyntaxKind.ExportKeyword));
}

function extractLeadingDocSummary(sourceText: string, node: ts.Node): string {
  const fullStart = node.getFullStart();
  const start = node.getStart();
  const trivia = sourceText.slice(fullStart, start);
  const jsdocMatch = trivia.match(/\/\*\*([\s\S]*?)\*\//);
  if (jsdocMatch) {
    const cleaned = jsdocMatch[1]
      .split(/\r?\n/)
      .map((line) => line.replace(/^\s*\*\s?/, '').trim())
      .filter((line) => line && !line.startsWith('@'));
    if (cleaned[0]) return normalizeCompactText(cleaned[0], 120);
  }
  const lineComments = trivia
    .split(/\r?\n/)
    .map((l) => l.trim())
    .filter((l) => l.startsWith('//'));
  if (lineComments.length > 0) {
    const last = lineComments[lineComments.length - 1].replace(/^\/\/\s*/, '').trim();
    if (last && !last.startsWith('eslint-') && !last.startsWith('@ts-')) {
      return normalizeCompactText(last, 120);
    }
  }
  return '';
}

function formatParamsSignature(
  params: ts.NodeArray<ts.ParameterDeclaration>,
  sf: ts.SourceFile
): string {
  return params
    .map((p) => {
      const name = p.name.getText(sf);
      const q = p.questionToken ? '?' : '';
      const dots = p.dotDotDotToken ? '...' : '';
      const typeStr = p.type ? `: ${p.type.getText(sf)}` : '';
      return `${dots}${name}${q}${typeStr}`;
    })
    .join(', ');
}

function estimateBlockEndLine(lines: string[], startIdx: number): number {
  let depth = 0;
  let seenBrace = false;
  const limit = Math.min(lines.length, startIdx + 250);
  for (let i = startIdx; i < limit; i += 1) {
    const line = lines[i];
    for (const ch of line) {
      if (ch === '{') {
        depth += 1;
        seenBrace = true;
      } else if (ch === '}') {
        depth -= 1;
      }
    }
    if (seenBrace && depth <= 0) {
      return i + 1;
    }
  }
  return Math.min(lines.length, startIdx + 1);
}

function estimatePythonEndLine(lines: string[], startIdx: number): number {
  const baseLine = lines[startIdx] ?? '';
  const baseIndent = baseLine.match(/^(\s*)/)?.[1].length ?? 0;
  let endIdx = startIdx;
  const limit = Math.min(lines.length, startIdx + 250);
  for (let i = startIdx + 1; i < limit; i += 1) {
    const raw = lines[i];
    const trimmed = raw.trim();
    if (!trimmed || trimmed.startsWith('#')) continue;
    const indent = raw.match(/^(\s*)/)?.[1].length ?? 0;
    if (indent <= baseIndent) {
      break;
    }
    endIdx = i;
  }
  return endIdx + 1;
}

/**
 * 增量 AST 代码骨架索引器：提取符号、行号范围与模块依赖边，并生成紧凑 Repo Map 与精准代码切片
 */
export class RepoIndexer {
  private readonly lastIndexedAtByWorkspace = new Map<string, number>();

  constructor(private readonly repo: KernelRepository) {}

  private normalizeWorkspace(workspacePath: string): string {
    return path.resolve(workspacePath);
  }

  private collectCandidateFiles(workspaceRoot: string): Array<{ relPath: string; absPath: string; language: string; sizeBytes: number; mtimeMs: number }> {
    const results: Array<{ relPath: string; absPath: string; language: string; sizeBytes: number; mtimeMs: number }> = [];
    const stack: string[] = [workspaceRoot];

    while (stack.length > 0 && results.length < MAX_INDEXED_FILES) {
      const currentDir = stack.pop()!;
      let entries: fs.Dirent[];
      try {
        entries = fs.readdirSync(currentDir, { withFileTypes: true });
      } catch {
        continue;
      }
      entries.sort((a, b) => a.name.localeCompare(b.name));
      for (const entry of entries) {
        if (results.length >= MAX_INDEXED_FILES) break;
        if (IGNORED_DIRS.has(entry.name)) continue;
        const absPath = path.join(currentDir, entry.name);
        if (entry.isSymbolicLink()) continue;
        if (entry.isDirectory()) {
          stack.push(absPath);
          continue;
        }
        if (!entry.isFile()) continue;
        const ext = path.extname(entry.name).toLowerCase();
        const language = TS_EXT_MAP[ext]?.lang ?? OTHER_LANG_EXT_MAP[ext];
        if (!language) continue;

        const relPath = path.relative(workspaceRoot, absPath).replace(/\\/g, '/');
        if (!relPath || isSensitiveRelPath(relPath)) continue;

        try {
          const stat = fs.statSync(absPath);
          if (!stat.isFile() || stat.size > MAX_INDEXABLE_FILE_BYTES) continue;
          results.push({
            relPath,
            absPath,
            language,
            sizeBytes: stat.size,
            mtimeMs: Math.floor(stat.mtimeMs),
          });
        } catch {
          continue;
        }
      }
    }

    return results;
  }

  private parseTypeScriptOrJsFile(
    workspacePath: string,
    relPath: string,
    content: string,
    scriptKind: ts.ScriptKind
  ): {
    symbols: RepoSymbolRecord[];
    edges: RepoEdgeRecord[];
  } {
    const sf = ts.createSourceFile(relPath, content, ts.ScriptTarget.Latest, true, scriptKind);
    const symbols: RepoSymbolRecord[] = [];
    const edges: RepoEdgeRecord[] = [];

    const getLine = (pos: number): number =>
      sf.getLineAndCharacterOfPosition(pos).line + 1;

    const pushSymbol = (item: Omit<RepoSymbolRecord, 'id' | 'workspacePath' | 'relPath'>) => {
      if (!item.name.trim()) return;
      symbols.push({
        id: `sym_${randomUUID().slice(0, 12)}`,
        workspacePath,
        relPath,
        ...item,
      });
    };

    const addEdge = (specifier: string, importedNames: string[], kind: string) => {
      const cleanSpec = specifier.trim();
      if (!cleanSpec) return;
      edges.push({
        id: `edge_${randomUUID().slice(0, 12)}`,
        workspacePath,
        sourceRelPath: relPath,
        targetSpecifier: cleanSpec,
        resolvedRelPath: null,
        importedNames,
        kind,
      });
    };

    const visitTopLevel = (stmt: ts.Statement, inheritedExport = false) => {
      const isExported = inheritedExport || hasExportModifier(stmt);

      // ImportDeclaration
      if (ts.isImportDeclaration(stmt) && ts.isStringLiteral(stmt.moduleSpecifier)) {
        const names: string[] = [];
        const clause = stmt.importClause;
        if (clause?.name) names.push(clause.name.text);
        if (clause?.namedBindings) {
          if (ts.isNamespaceImport(clause.namedBindings)) {
            names.push('*');
          } else if (ts.isNamedImports(clause.namedBindings)) {
            for (const el of clause.namedBindings.elements) {
              names.push(el.name.text);
            }
          }
        }
        addEdge(stmt.moduleSpecifier.text, names, 'import');
        return;
      }

      // ExportDeclaration with from '...'
      if (ts.isExportDeclaration(stmt) && stmt.moduleSpecifier && ts.isStringLiteral(stmt.moduleSpecifier)) {
        const names: string[] = [];
        if (stmt.exportClause && ts.isNamedExports(stmt.exportClause)) {
          for (const el of stmt.exportClause.elements) {
            names.push(el.name.text);
          }
        } else {
          names.push('*');
        }
        addEdge(stmt.moduleSpecifier.text, names, 'reexport');
        return;
      }

      // FunctionDeclaration
      if (ts.isFunctionDeclaration(stmt) && stmt.name) {
        const name = stmt.name.text;
        const prefix = `${isExported ? 'export ' : ''}${stmt.modifiers?.some((m) => m.kind === ts.SyntaxKind.AsyncKeyword) ? 'async ' : ''}function `;
        const typeParams = stmt.typeParameters
          ? `<${stmt.typeParameters.map((tp) => tp.getText(sf)).join(', ')}>`
          : '';
        const params = formatParamsSignature(stmt.parameters, sf);
        const ret = stmt.type ? `: ${stmt.type.getText(sf)}` : '';
        pushSymbol({
          name,
          qualifiedName: name,
          kind: 'function',
          signature: normalizeCompactText(`${prefix}${name}${typeParams}(${params})${ret}`),
          startLine: getLine(stmt.getStart(sf)),
          endLine: getLine(stmt.getEnd()),
          exported: isExported,
          docSummary: extractLeadingDocSummary(content, stmt),
        });
        return;
      }

      // ClassDeclaration
      if (ts.isClassDeclaration(stmt) && stmt.name) {
        const className = stmt.name.text;
        const heritage = stmt.heritageClauses
          ? ` ${stmt.heritageClauses.map((h) => h.getText(sf)).join(' ')}`
          : '';
        pushSymbol({
          name: className,
          qualifiedName: className,
          kind: 'class',
          signature: normalizeCompactText(
            `${isExported ? 'export ' : ''}class ${className}${heritage}`
          ),
          startLine: getLine(stmt.getStart(sf)),
          endLine: getLine(stmt.getEnd()),
          exported: isExported,
          docSummary: extractLeadingDocSummary(content, stmt),
        });

        for (const member of stmt.members) {
          if (ts.isMethodDeclaration(member) && member.name) {
            const mName = member.name.getText(sf);
            const params = formatParamsSignature(member.parameters, sf);
            const ret = member.type ? `: ${member.type.getText(sf)}` : '';
            const isAsync = member.modifiers?.some((m) => m.kind === ts.SyntaxKind.AsyncKeyword)
              ? 'async '
              : '';
            const isStatic = member.modifiers?.some((m) => m.kind === ts.SyntaxKind.StaticKeyword)
              ? 'static '
              : '';
            const isPrivate = member.modifiers?.some((m) => m.kind === ts.SyntaxKind.PrivateKeyword)
              ? 'private '
              : '';
            pushSymbol({
              name: mName,
              qualifiedName: `${className}.${mName}`,
              kind: 'method',
              signature: normalizeCompactText(
                `${isPrivate}${isStatic}${isAsync}${className}.${mName}(${params})${ret}`
              ),
              startLine: getLine(member.getStart(sf)),
              endLine: getLine(member.getEnd()),
              exported: isExported && !isPrivate,
              docSummary: extractLeadingDocSummary(content, member),
            });
          } else if (ts.isConstructorDeclaration(member)) {
            const params = formatParamsSignature(member.parameters, sf);
            pushSymbol({
              name: 'constructor',
              qualifiedName: `${className}.constructor`,
              kind: 'method',
              signature: normalizeCompactText(`${className}.constructor(${params})`),
              startLine: getLine(member.getStart(sf)),
              endLine: getLine(member.getEnd()),
              exported: isExported,
              docSummary: '',
            });
          } else if (ts.isGetAccessorDeclaration(member) || ts.isSetAccessorDeclaration(member)) {
            const mName = member.name.getText(sf);
            const kindLabel = ts.isGetAccessorDeclaration(member) ? 'get ' : 'set ';
            const ret = member.type ? `: ${member.type.getText(sf)}` : '';
            pushSymbol({
              name: mName,
              qualifiedName: `${className}.${mName}`,
              kind: 'method',
              signature: normalizeCompactText(`${kindLabel}${className}.${mName}()${ret}`),
              startLine: getLine(member.getStart(sf)),
              endLine: getLine(member.getEnd()),
              exported: isExported,
              docSummary: extractLeadingDocSummary(content, member),
            });
          }
        }
        return;
      }

      // InterfaceDeclaration
      if (ts.isInterfaceDeclaration(stmt)) {
        const name = stmt.name.text;
        const memberNames = stmt.members
          .slice(0, 6)
          .map((m) => (m.name ? m.name.getText(sf) : ''))
          .filter(Boolean);
        const suffix =
          memberNames.length > 0
            ? ` { ${memberNames.join(', ')}${stmt.members.length > 6 ? ', ...' : ''} }`
            : '';
        pushSymbol({
          name,
          qualifiedName: name,
          kind: 'interface',
          signature: normalizeCompactText(`${isExported ? 'export ' : ''}interface ${name}${suffix}`),
          startLine: getLine(stmt.getStart(sf)),
          endLine: getLine(stmt.getEnd()),
          exported: isExported,
          docSummary: extractLeadingDocSummary(content, stmt),
        });
        return;
      }

      // TypeAliasDeclaration
      if (ts.isTypeAliasDeclaration(stmt)) {
        const name = stmt.name.text;
        pushSymbol({
          name,
          qualifiedName: name,
          kind: 'type',
          signature: normalizeCompactText(
            `${isExported ? 'export ' : ''}type ${name} = ${stmt.type.getText(sf)}`
          ),
          startLine: getLine(stmt.getStart(sf)),
          endLine: getLine(stmt.getEnd()),
          exported: isExported,
          docSummary: extractLeadingDocSummary(content, stmt),
        });
        return;
      }

      // EnumDeclaration
      if (ts.isEnumDeclaration(stmt)) {
        const name = stmt.name.text;
        const members = stmt.members.slice(0, 6).map((m) => m.name.getText(sf)).join(', ');
        pushSymbol({
          name,
          qualifiedName: name,
          kind: 'enum',
          signature: normalizeCompactText(
            `${isExported ? 'export ' : ''}enum ${name} { ${members}${stmt.members.length > 6 ? ', ...' : ''} }`
          ),
          startLine: getLine(stmt.getStart(sf)),
          endLine: getLine(stmt.getEnd()),
          exported: isExported,
          docSummary: extractLeadingDocSummary(content, stmt),
        });
        return;
      }

      // VariableStatement (含 require() 依赖及导出常量/函数式组件/箭头函数)
      if (ts.isVariableStatement(stmt)) {
        for (const decl of stmt.declarationList.declarations) {
          if (decl.initializer) {
            if (
              ts.isCallExpression(decl.initializer) &&
              ts.isIdentifier(decl.initializer.expression) &&
              decl.initializer.expression.text === 'require' &&
              decl.initializer.arguments.length === 1 &&
              ts.isStringLiteral(decl.initializer.arguments[0])
            ) {
              const reqNames = ts.isIdentifier(decl.name) ? [decl.name.text] : [];
              addEdge(decl.initializer.arguments[0].text, reqNames, 'require');
            }
          }

          if (!ts.isIdentifier(decl.name)) continue;
          const varName = decl.name.text;
          const init = decl.initializer;
          const isFnLike = Boolean(
            init && (ts.isArrowFunction(init) || ts.isFunctionExpression(init))
          );

          // 非导出普通局部常量略过以保持骨架紧凑，但导出常量、函数表达或大写组件一律收入
          if (!isExported && !isFnLike && !/^[A-Z][A-Z0-9_]{2,}$/.test(varName)) {
            continue;
          }

          let sig: string;
          const kind = isFnLike ? 'function' : 'const';
          if (init && (ts.isArrowFunction(init) || ts.isFunctionExpression(init))) {
            const params = formatParamsSignature(init.parameters, sf);
            const ret = init.type ? `: ${init.type.getText(sf)}` : '';
            const asyncKw = init.modifiers?.some((m) => m.kind === ts.SyntaxKind.AsyncKeyword)
              ? 'async '
              : '';
            sig = `${isExported ? 'export ' : ''}const ${varName} = ${asyncKw}(${params})${ret} => ...`;
          } else {
            const typePart = decl.type ? `: ${decl.type.getText(sf)}` : '';
            const initPreview = init ? ` = ${normalizeCompactText(init.getText(sf), 50)}` : '';
            sig = `${isExported ? 'export ' : ''}const ${varName}${typePart}${initPreview}`;
          }

          pushSymbol({
            name: varName,
            qualifiedName: varName,
            kind,
            signature: normalizeCompactText(sig),
            startLine: getLine(stmt.getStart(sf)),
            endLine: getLine(stmt.getEnd()),
            exported: isExported,
            docSummary: extractLeadingDocSummary(content, stmt),
          });
        }
        return;
      }

      // JS 原型/对象方法赋值: Foo.prototype.bar = function(...) 或 Foo.bar = function(...)
      if (ts.isExpressionStatement(stmt) && ts.isBinaryExpression(stmt.expression)) {
        const bin = stmt.expression;
        if (
          bin.operatorToken.kind === ts.SyntaxKind.EqualsToken &&
          (ts.isFunctionExpression(bin.right) || ts.isArrowFunction(bin.right))
        ) {
          const lhsText = bin.left.getText(sf).trim();
          const protoMatch = lhsText.match(/^([A-Za-z0-9_$]+)\.prototype\.(.+)$/);
          const shortName = lhsText.split('.').pop() || lhsText;
          const qualName = protoMatch
            ? `${protoMatch[1]}.${protoMatch[2]}`
            : lhsText;
          const params = formatParamsSignature(bin.right.parameters, sf);
          pushSymbol({
            name: shortName,
            qualifiedName: qualName,
            kind: 'method',
            signature: normalizeCompactText(`${qualName}(${params})`),
            startLine: getLine(stmt.getStart(sf)),
            endLine: getLine(stmt.getEnd()),
            exported: false,
            docSummary: extractLeadingDocSummary(content, stmt),
          });
        }
      }

      // Module / Namespace
      if (ts.isModuleDeclaration(stmt) && ts.isIdentifier(stmt.name)) {
        pushSymbol({
          name: stmt.name.text,
          qualifiedName: stmt.name.text,
          kind: 'namespace',
          signature: normalizeCompactText(`${isExported ? 'export ' : ''}namespace ${stmt.name.text}`),
          startLine: getLine(stmt.getStart(sf)),
          endLine: getLine(stmt.getEnd()),
          exported: isExported,
          docSummary: extractLeadingDocSummary(content, stmt),
        });
      }
    };

    for (const stmt of sf.statements) {
      visitTopLevel(stmt);

      // 额外识别 IIFE 内部原型挂接（如 magpie-scene3d.js 的 `(function (global) { Foo.prototype.bar = ... })(...)`）
      if (
        ts.isExpressionStatement(stmt) &&
        ts.isCallExpression(stmt.expression) &&
        ts.isParenthesizedExpression(stmt.expression.expression)
      ) {
        const inner = stmt.expression.expression.expression;
        if (
          (ts.isFunctionExpression(inner) || ts.isArrowFunction(inner)) &&
          ts.isBlock(inner.body)
        ) {
          for (const innerStmt of inner.body.statements) {
            if (
              ts.isFunctionDeclaration(innerStmt) ||
              ts.isClassDeclaration(innerStmt) ||
              ts.isExpressionStatement(innerStmt)
            ) {
              visitTopLevel(innerStmt, false);
            }
          }
        }
      }
    }

    return { symbols, edges };
  }

  private parseGenericLanguageFile(
    workspacePath: string,
    relPath: string,
    content: string,
    language: string
  ): {
    symbols: RepoSymbolRecord[];
    edges: RepoEdgeRecord[];
  } {
    const lines = content.split(/\r?\n/);
    const symbols: RepoSymbolRecord[] = [];
    const edges: RepoEdgeRecord[] = [];

    const pushSymbol = (
      name: string,
      kind: string,
      signature: string,
      startIdx: number,
      endLine: number,
      exported = true
    ) => {
      symbols.push({
        id: `sym_${randomUUID().slice(0, 12)}`,
        workspacePath,
        relPath,
        name,
        qualifiedName: name,
        kind,
        signature: normalizeCompactText(signature),
        startLine: startIdx + 1,
        endLine,
        exported,
        docSummary: '',
      });
    };

    for (let i = 0; i < lines.length; i += 1) {
      const line = lines[i];
      const trimmed = line.trim();
      if (!trimmed) continue;

      if (language === 'python') {
        const impMatch = trimmed.match(/^(?:from\s+([\w.]+)\s+import\s+(.+)|import\s+([\w.,\s]+))/);
        if (impMatch) {
          const spec = (impMatch[1] || impMatch[3] || '').split(',')[0].trim();
          const names = impMatch[2]
            ? impMatch[2].split(',').map((s) => s.trim().split(/\s+as\s+/)[0]).filter(Boolean)
            : [];
          edges.push({
            id: `edge_${randomUUID().slice(0, 12)}`,
            workspacePath,
            sourceRelPath: relPath,
            targetSpecifier: spec,
            resolvedRelPath: null,
            importedNames: names,
            kind: 'import',
          });
          continue;
        }
        const clsMatch = line.match(/^class\s+([A-Za-z_]\w*)/);
        if (clsMatch) {
          pushSymbol(clsMatch[1], 'class', trimmed.replace(/:$/, ''), i, estimatePythonEndLine(lines, i));
          continue;
        }
        const defMatch = line.match(/^(\s*)(?:async\s+)?def\s+([A-Za-z_]\w*)\s*\(([^)]*)\)/);
        if (defMatch && defMatch[1].length <= 4) {
          const name = defMatch[2];
          pushSymbol(
            name,
            defMatch[1].length === 0 ? 'function' : 'method',
            trimmed.replace(/:$/, ''),
            i,
            estimatePythonEndLine(lines, i),
            !name.startsWith('_')
          );
        }
      } else if (language === 'go') {
        const goFunc = line.match(/^func\s+(?:\(([^)]+)\)\s*)?([A-Za-z_]\w*)\s*\(/);
        if (goFunc) {
          const name = goFunc[2];
          pushSymbol(
            name,
            goFunc[1] ? 'method' : 'function',
            trimmed.replace(/\{$/, '').trim(),
            i,
            estimateBlockEndLine(lines, i),
            /^[A-Z]/.test(name)
          );
          continue;
        }
        const goType = line.match(/^type\s+([A-Za-z_]\w*)\s+(struct|interface)/);
        if (goType) {
          pushSymbol(
            goType[1],
            goType[2],
            trimmed.replace(/\{$/, '').trim(),
            i,
            estimateBlockEndLine(lines, i),
            /^[A-Z]/.test(goType[1])
          );
        }
      } else if (language === 'rust') {
        const rsFn = trimmed.match(/^(?:pub(?:\([^)]*\))?\s+)?(?:async\s+)?fn\s+([A-Za-z_]\w*)/);
        if (rsFn) {
          pushSymbol(
            rsFn[1],
            'function',
            trimmed.replace(/\{$/, '').trim(),
            i,
            estimateBlockEndLine(lines, i),
            trimmed.startsWith('pub')
          );
          continue;
        }
        const rsType = trimmed.match(/^(?:pub(?:\([^)]*\))?\s+)?(struct|enum|trait)\s+([A-Za-z_]\w*)/);
        if (rsType) {
          pushSymbol(
            rsType[2],
            rsType[1],
            trimmed.replace(/\{$/, '').trim(),
            i,
            estimateBlockEndLine(lines, i),
            trimmed.startsWith('pub')
          );
        }
      } else if (language === 'java') {
        const javaType = trimmed.match(/^(?:public\s+|protected\s+|private\s+)?(?:abstract\s+|final\s+)?(class|interface|enum)\s+([A-Za-z_]\w*)/);
        if (javaType) {
          pushSymbol(
            javaType[2],
            javaType[1],
            trimmed.replace(/\{$/, '').trim(),
            i,
            estimateBlockEndLine(lines, i),
            trimmed.includes('public ')
          );
        }
      }
    }

    return { symbols, edges };
  }

  private resolveRelativeImport(
    sourceRelPath: string,
    specifier: string,
    knownFiles: Set<string>
  ): string | null {
    if (!specifier.startsWith('.')) return null;
    const sourceDir = path.posix.dirname(sourceRelPath);
    const rawTarget = path.posix.normalize(path.posix.join(sourceDir, specifier));

    const candidates: string[] = [rawTarget];
    const ext = path.posix.extname(rawTarget).toLowerCase();
    const stem = ext ? rawTarget.slice(0, -ext.length) : rawTarget;

    // 兼容 ESM TypeScript 写法：import './foo.js' -> './foo.ts' / './foo.tsx'
    if (ext === '.js' || ext === '.jsx' || ext === '.mjs' || ext === '.cjs') {
      candidates.push(`${stem}.ts`, `${stem}.tsx`, `${stem}.mts`, `${stem}.cts`, `${stem}.js`, `${stem}.jsx`);
    } else if (!ext) {
      candidates.push(
        `${rawTarget}.ts`,
        `${rawTarget}.tsx`,
        `${rawTarget}.mts`,
        `${rawTarget}.js`,
        `${rawTarget}.jsx`,
        `${rawTarget}.py`,
        `${rawTarget}.go`,
        `${rawTarget}/index.ts`,
        `${rawTarget}/index.tsx`,
        `${rawTarget}/index.js`
      );
    }

    for (const cand of candidates) {
      if (knownFiles.has(cand)) return cand;
    }
    return null;
  }

  async indexWorkspace(
    workspacePath: string,
    options?: { force?: boolean }
  ): Promise<RepoIndexResult> {
    const normalizedRoot = this.normalizeWorkspace(workspacePath);
    const startedAt = Date.now();
    const force = Boolean(options?.force);

    if (!force) {
      const lastIndexed = this.lastIndexedAtByWorkspace.get(normalizedRoot) ?? 0;
      if (startedAt - lastIndexed < INDEX_COOLDOWN_MS) {
        const stats = this.repo.getRepoIndexStats(normalizedRoot);
        if (stats.fileCount > 0) {
          return {
            workspacePath: normalizedRoot,
            indexedFiles: 0,
            touchedFiles: 0,
            skippedFiles: stats.fileCount,
            removedFiles: 0,
            totalFiles: stats.fileCount,
            totalSymbols: stats.symbolCount,
            totalEdges: stats.edgeCount,
            durationMs: Date.now() - startedAt,
            cached: true,
          };
        }
      }
    }

    if (!fs.existsSync(normalizedRoot)) {
      return {
        workspacePath: normalizedRoot,
        indexedFiles: 0,
        touchedFiles: 0,
        skippedFiles: 0,
        removedFiles: 0,
        totalFiles: 0,
        totalSymbols: 0,
        totalEdges: 0,
        durationMs: Date.now() - startedAt,
      };
    }

    const candidates = this.collectCandidateFiles(normalizedRoot);
    const candidatePathSet = new Set(candidates.map((c) => c.relPath));
    const existingFiles = this.repo.listRepoFiles(normalizedRoot);
    const existingByPath = new Map(existingFiles.map((f) => [f.relPath, f]));

    let indexedFiles = 0;
    let touchedFiles = 0;
    let skippedFiles = 0;
    const now = Date.now();

    for (const item of candidates) {
      const prev = existingByPath.get(item.relPath);
      if (!force && prev && prev.mtimeMs === item.mtimeMs) {
        skippedFiles += 1;
        continue;
      }

      let content: string;
      try {
        content = fs.readFileSync(item.absPath, 'utf8');
      } catch {
        continue;
      }

      if (isMinifiedOrGenerated(content)) {
        continue;
      }

      const contentHash = sha256(content);
      if (!force && prev && prev.contentHash === contentHash) {
        this.repo.touchRepoFileMtime(normalizedRoot, item.relPath, item.mtimeMs, now);
        touchedFiles += 1;
        continue;
      }

      const tsSpec = TS_EXT_MAP[path.extname(item.relPath).toLowerCase()];
      const parsed = tsSpec
        ? this.parseTypeScriptOrJsFile(normalizedRoot, item.relPath, content, tsSpec.scriptKind)
        : this.parseGenericLanguageFile(normalizedRoot, item.relPath, content, item.language);

      const lineCount = content.split(/\r?\n/).length;
      const exportsCount = parsed.symbols.filter((s) => s.exported).length;
      const topDoc = parsed.symbols.find((s) => s.docSummary)?.docSummary ?? '';

      const fileRecord: RepoFileRecord = {
        id: prev?.id ?? `rf_${randomUUID().slice(0, 12)}`,
        workspacePath: normalizedRoot,
        relPath: item.relPath,
        language: item.language,
        sizeBytes: item.sizeBytes,
        lineCount,
        mtimeMs: item.mtimeMs,
        contentHash,
        importsCount: parsed.edges.length,
        exportsCount,
        summary: topDoc,
        indexedAt: now,
      };

      this.repo.replaceRepoFileIndex(fileRecord, parsed.symbols, parsed.edges);
      indexedFiles += 1;
    }

    const removedFiles = this.repo.deleteStaleRepoFiles(normalizedRoot, candidatePathSet);

    // 若有文件变更/增删，刷新相对导入边的 resolved_rel_path
    if (indexedFiles > 0 || removedFiles > 0 || force) {
      const allKnownPaths = new Set(
        this.repo.listRepoFiles(normalizedRoot).map((f) => f.relPath)
      );
      const edges = this.repo.listRepoEdgesByWorkspace(normalizedRoot);
      const updates: Array<{ id: string; resolvedRelPath: string | null }> = [];
      for (const edge of edges) {
        const nextResolved = this.resolveRelativeImport(
          edge.sourceRelPath,
          edge.targetSpecifier,
          allKnownPaths
        );
        if (nextResolved !== edge.resolvedRelPath) {
          updates.push({ id: edge.id, resolvedRelPath: nextResolved });
        }
      }
      this.repo.updateRepoEdgesResolvedPaths(normalizedRoot, updates);
    }

    this.lastIndexedAtByWorkspace.set(normalizedRoot, Date.now());
    if (this.lastIndexedAtByWorkspace.size > 40) {
      const oldestKey = this.lastIndexedAtByWorkspace.keys().next().value;
      if (oldestKey) this.lastIndexedAtByWorkspace.delete(oldestKey);
    }
    const stats = this.repo.getRepoIndexStats(normalizedRoot);
    return {
      workspacePath: normalizedRoot,
      indexedFiles,
      touchedFiles,
      skippedFiles,
      removedFiles,
      totalFiles: stats.fileCount,
      totalSymbols: stats.symbolCount,
      totalEdges: stats.edgeCount,
      durationMs: Date.now() - startedAt,
    };
  }

  async ensureFreshIndex(workspacePath: string): Promise<void> {
    await this.indexWorkspace(workspacePath, { force: false });
  }

  getStats(workspacePath: string): RepoIndexStats {
    return this.repo.getRepoIndexStats(this.normalizeWorkspace(workspacePath));
  }

  async buildRepoMap(
    workspacePath: string,
    opts?: {
      focusDir?: string;
      query?: string;
      targetFiles?: string[];
      maxChars?: number;
      maxFiles?: number;
    }
  ): Promise<RepoMapResult> {
    const normalizedRoot = this.normalizeWorkspace(workspacePath);
    await this.ensureFreshIndex(normalizedRoot);

    const stats = this.repo.getRepoIndexStats(normalizedRoot);
    const files = this.repo.listRepoFiles(normalizedRoot);
    if (files.length === 0) {
      return { text: '', stats, shownFiles: 0 };
    }

    const inDegrees = this.repo.getRepoFileInDegrees(normalizedRoot);
    const maxChars = Math.max(800, Math.min(20_000, Math.floor(opts?.maxChars ?? 6000)));
    const maxFiles = Math.max(5, Math.min(120, Math.floor(opts?.maxFiles ?? 45)));
    const focusDir = (opts?.focusDir ?? '').replace(/\\/g, '/').replace(/^\/+|\/+$/g, '');
    const targetSet = new Set(
      (opts?.targetFiles ?? []).map((f) => f.replace(/\\/g, '/').replace(/^\.\//, ''))
    );
    const queryTokens = Array.from(
      new Set(
        (opts?.query ?? '')
          .toLowerCase()
          .split(/[\s/.,:;()[\]{}'"`]+/)
          .map((t) => t.trim())
          .filter((t) => t.length >= 2)
      )
    ).slice(0, 16);

    const rankedFiles = files
      .map((f) => {
        const lowerPath = f.relPath.toLowerCase();
        let score = 0;
        score += Math.min(60, (inDegrees.get(f.relPath) ?? 0) * 6);
        score += Math.min(30, f.exportsCount * 2);
        if (targetSet.has(f.relPath)) score += 200;
        if (focusDir && (f.relPath === focusDir || f.relPath.startsWith(`${focusDir}/`))) {
          score += 90;
        }
        if (/(index|main|server|app|orchestrator|repository|database)\.[tj]sx?$/.test(lowerPath)) {
          score += 18;
        }
        for (const tok of queryTokens) {
          if (lowerPath.includes(tok)) score += 28;
          if (f.summary && f.summary.toLowerCase().includes(tok)) score += 10;
        }
        return { file: f, score, inDeg: inDegrees.get(f.relPath) ?? 0 };
      })
      .sort((a, b) => b.score - a.score || a.file.relPath.localeCompare(b.file.relPath));

    const selected = rankedFiles.slice(0, maxFiles);
    const symbols = this.repo.listRepoSymbolsByFiles(
      normalizedRoot,
      selected.map((s) => s.file.relPath)
    );
    const symbolsByFile = new Map<string, RepoSymbolRecord[]>();
    for (const sym of symbols) {
      const arr = symbolsByFile.get(sym.relPath) ?? [];
      arr.push(sym);
      symbolsByFile.set(sym.relPath, arr);
    }

    const header = `工作区代码骨架 (共 ${stats.fileCount} 文件 / ${stats.symbolCount} 符号${focusDir ? `，聚焦: ${focusDir}` : ''})`;
    const blocks: string[] = [header];
    let usedChars = header.length;
    let shownFiles = 0;

    for (const entry of selected) {
      const f = entry.file;
      const fileSyms = symbolsByFile.get(f.relPath) ?? [];
      const exportedFirst = [
        ...fileSyms.filter((s) => s.exported),
        ...fileSyms.filter((s) => !s.exported),
      ];
      const maxSymsPerFile = targetSet.has(f.relPath) ? 16 : 8;
      const chosenSyms = exportedFirst.slice(0, maxSymsPerFile);

      const fileLines: string[] = [
        `\n## ${f.relPath} (${f.lineCount}L${entry.inDeg > 0 ? `, refs:${entry.inDeg}` : ''})`,
      ];
      for (const s of chosenSyms) {
        fileLines.push(`  - L${s.startLine}-${s.endLine} ${s.signature}`);
      }
      if (fileSyms.length > chosenSyms.length) {
        fileLines.push(`  - ... (+${fileSyms.length - chosenSyms.length} 个内部符号，可用 read_symbol_body 查看)`);
      }

      const blockText = fileLines.join('\n');
      if (usedChars + blockText.length + 1 > maxChars) {
        if (shownFiles === 0) {
          blocks.push(blockText.slice(0, Math.max(200, maxChars - usedChars - 4)) + '...');
          shownFiles += 1;
        }
        break;
      }
      blocks.push(blockText);
      usedChars += blockText.length + 1;
      shownFiles += 1;
    }

    return {
      text: blocks.join('\n'),
      stats,
      shownFiles,
    };
  }

  async findSymbol(
    workspacePath: string,
    opts: { query: string; kind?: string; filePrefix?: string; limit?: number }
  ): Promise<RepoSymbolRecord[]> {
    const normalizedRoot = this.normalizeWorkspace(workspacePath);
    await this.ensureFreshIndex(normalizedRoot);
    return this.repo.searchRepoSymbols(normalizedRoot, opts);
  }

  async readSymbolBody(
    workspacePath: string,
    opts: {
      filePath: string;
      symbolName?: string;
      startLine?: number;
      endLine?: number;
      contextLines?: number;
    }
  ): Promise<ReadSymbolBodyResult> {
    const normalizedRoot = this.normalizeWorkspace(workspacePath);
    const cleanInputPath = opts.filePath.replace(/\\/g, '/').replace(/^\.\//, '').trim();
    const absPath = path.resolve(normalizedRoot, cleanInputPath);

    if ((absPath !== normalizedRoot && !absPath.startsWith(`${normalizedRoot}${path.sep}`)) || resolvesOutsideSync(normalizedRoot, absPath)) {
      return {
        found: false,
        workspacePath: normalizedRoot,
        relPath: cleanInputPath,
        startLine: 0,
        endLine: 0,
        totalLines: 0,
        truncated: false,
        content: '',
        error: '禁止访问工作区目录之外的文件路径',
      };
    }

    const relPath = path.relative(normalizedRoot, absPath).replace(/\\/g, '/');
    if (isSensitiveRelPath(relPath)) {
      return {
        found: false,
        workspacePath: normalizedRoot,
        relPath,
        startLine: 0,
        endLine: 0,
        totalLines: 0,
        truncated: false,
        content: '',
        error: '禁止读取敏感凭证文件',
      };
    }

    if (!fs.existsSync(absPath) || !fs.statSync(absPath).isFile()) {
      return {
        found: false,
        workspacePath: normalizedRoot,
        relPath,
        startLine: 0,
        endLine: 0,
        totalLines: 0,
        truncated: false,
        content: '',
        error: `文件不存在: ${relPath}`,
      };
    }

    const rawText = fs.readFileSync(absPath, 'utf8');
    const lines = rawText.split(/\r?\n/);
    const totalLines = lines.length;
    const contextLines = Math.max(0, Math.min(30, Math.floor(opts.contextLines ?? 2)));

    let matchedSymbol: RepoSymbolRecord | null = null;
    let sliceStart = 1;
    let sliceEnd = Math.min(totalLines, MAX_BODY_LINES);

    if (opts.symbolName?.trim()) {
      await this.ensureFreshIndex(normalizedRoot);
      matchedSymbol = this.repo.findRepoSymbolInFile(
        normalizedRoot,
        relPath,
        opts.symbolName.trim()
      );
      if (matchedSymbol) {
        sliceStart = Math.max(1, matchedSymbol.startLine - contextLines);
        sliceEnd = Math.min(totalLines, matchedSymbol.endLine + contextLines);
      } else {
        // 兜底在该文件按行号搜索符号名
        const needle = opts.symbolName.trim();
        const foundLineIdx = lines.findIndex((l) => l.includes(needle));
        if (foundLineIdx === -1) {
          return {
            found: false,
            workspacePath: normalizedRoot,
            relPath,
            symbolName: needle,
            matchedSymbol: null,
            startLine: 0,
            endLine: 0,
            totalLines,
            truncated: false,
            content: '',
            error: `未在 ${relPath} 中找到符号 ${needle}`,
          };
        }
        sliceStart = Math.max(1, foundLineIdx + 1 - Math.max(contextLines, 3));
        sliceEnd = Math.min(totalLines, foundLineIdx + 1 + 60);
      }
    } else if (opts.startLine !== undefined) {
      sliceStart = Math.max(1, Math.floor(opts.startLine));
      const reqEnd =
        opts.endLine !== undefined
          ? Math.max(sliceStart, Math.floor(opts.endLine))
          : Math.min(totalLines, sliceStart + 119);
      sliceEnd = Math.min(totalLines, reqEnd);
    }

    let truncated = false;
    if (sliceEnd - sliceStart + 1 > MAX_BODY_LINES) {
      sliceEnd = sliceStart + MAX_BODY_LINES - 1;
      truncated = true;
    }

    const renderedLines: string[] = [];
    for (let ln = sliceStart; ln <= sliceEnd; ln += 1) {
      renderedLines.push(`L${ln}: ${lines[ln - 1] ?? ''}`);
    }

    return {
      found: true,
      workspacePath: normalizedRoot,
      relPath,
      symbolName: opts.symbolName?.trim() || undefined,
      matchedSymbol,
      startLine: sliceStart,
      endLine: sliceEnd,
      totalLines,
      truncated,
      content: renderedLines.join('\n'),
    };
  }

  async findReferences(
    workspacePath: string,
    opts: { symbolName: string; limit?: number }
  ): Promise<FindReferencesResult> {
    const normalizedRoot = this.normalizeWorkspace(workspacePath);
    const symbolName = opts.symbolName.trim();
    const limit = Math.max(1, Math.min(80, Math.floor(opts.limit ?? 30)));
    if (!symbolName) {
      return { symbolName: '', definitions: [], importEdges: [], references: [] };
    }

    await this.ensureFreshIndex(normalizedRoot);

    const candidateDefs = this.repo.searchRepoSymbols(normalizedRoot, {
      query: symbolName,
      limit: 15,
    });
    const definitions = candidateDefs.filter(
      (s) =>
        s.name === symbolName ||
        s.qualifiedName === symbolName ||
        s.qualifiedName.endsWith(`.${symbolName}`)
    );
    const defFiles = Array.from(new Set(definitions.map((d) => d.relPath)));
    const defLineKeys = new Set(definitions.map((d) => `${d.relPath}:${d.startLine}`));

    const importEdges = this.repo.findRepoEdgesForReferences(normalizedRoot, defFiles, symbolName);
    const prioritizedSourceSet = new Set<string>([
      ...importEdges.map((e) => e.sourceRelPath),
      ...defFiles,
    ]);

    const allFiles = this.repo.listRepoFiles(normalizedRoot);
    const scanOrder = [
      ...allFiles.filter((f) => prioritizedSourceSet.has(f.relPath)),
      ...allFiles.filter((f) => !prioritizedSourceSet.has(f.relPath)),
    ];

    const escaped = symbolName.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
    const wordRe = new RegExp(`(^|[^A-Za-z0-9_$])${escaped}(?=$|[^A-Za-z0-9_$])`);

    const references: SymbolReferenceItem[] = [];
    for (const file of scanOrder) {
      if (references.length >= limit) break;
      const absPath = path.join(normalizedRoot, file.relPath);
      let content: string;
      try {
        content = fs.readFileSync(absPath, 'utf8');
      } catch {
        continue;
      }
      if (!content.includes(symbolName)) continue;

      const lines = content.split(/\r?\n/);
      for (let i = 0; i < lines.length; i += 1) {
        if (references.length >= limit) break;
        const lineNum = i + 1;
        if (defLineKeys.has(`${file.relPath}:${lineNum}`)) continue;
        const rawLine = lines[i];
        if (!wordRe.test(rawLine)) continue;
        const isImportLine = /^\s*(?:import|export\s+.*from|from\s+.*import)\b/.test(rawLine);
        references.push({
          relPath: file.relPath,
          line: lineNum,
          snippet: normalizeCompactText(rawLine, 160),
          matchType: isImportLine ? 'import' : 'usage',
        });
      }
    }

    return {
      symbolName,
      definitions,
      importEdges,
      references,
    };
  }
}
