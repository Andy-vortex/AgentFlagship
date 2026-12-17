import { randomUUID } from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import type { Attachment, AttachmentKind } from '@agent-office/shared';
import { getAgentHubRootDir } from '../db/database.js';
import type { KernelRepository } from '../db/repository.js';
import { PRIVATE_FILE_MODE, ensurePrivateDir } from '../utils/private-files.js';

const IMAGE_EXTENSIONS = new Set(['.png', '.jpg', '.jpeg', '.webp']);
const DOCUMENT_EXTENSIONS = new Set(['.md', '.markdown', '.txt', '.pdf', '.rst', '.csv', '.log']);
const CODE_EXTENSIONS = new Set([
  '.ts', '.tsx', '.js', '.jsx', '.mjs', '.cjs',
  '.py', '.go', '.rs', '.java', '.kt', '.swift',
  '.c', '.cpp', '.h', '.hpp', '.cs', '.rb', '.php',
  '.json', '.yaml', '.yml', '.toml', '.xml', '.sql',
  '.sh', '.zsh', '.bash', '.css', '.scss', '.html',
]);

const MIME_BY_EXT: Record<string, string> = {
  '.png': 'image/png',
  '.jpg': 'image/jpeg',
  '.jpeg': 'image/jpeg',
  '.webp': 'image/webp',
  '.md': 'text/markdown',
  '.markdown': 'text/markdown',
  '.txt': 'text/plain',
  '.pdf': 'application/pdf',
  '.json': 'application/json',
  '.ts': 'text/typescript',
  '.tsx': 'text/tsx',
  '.js': 'text/javascript',
  '.jsx': 'text/jsx',
  '.py': 'text/x-python',
  '.css': 'text/css',
  '.html': 'text/html',
  '.yaml': 'text/yaml',
  '.yml': 'text/yaml',
};

const MAX_PREVIEW_CHARS = 2000;
/** Bytes read from the start of a stored upload to build its preview. */
const PREVIEW_READ_BYTES = 1024 * 1024;
const MAX_API_TEXT_CHARS = 32000;

export interface ApiFormattedImage {
  filename: string;
  mimeType: string;
  base64DataUrl: string;
}

export interface ApiFormattedAttachments {
  textContext: string;
  images: ApiFormattedImage[];
}

/**
 * 多模态附件管理器：负责持久化本地文件并为 CLI/API 提供适配器
 */
export class UploadManager {
  constructor(private readonly repo: KernelRepository) {}

  getUploadsRootDir(): string {
    return path.join(getAgentHubRootDir(), 'uploads');
  }

  getSessionUploadDir(sessionId: string): string {
    const safeSessionId = this.sanitizeSegment(sessionId);
    return path.join(this.getUploadsRootDir(), safeSessionId);
  }

  private sanitizeSegment(input: string): string {
    return input.replace(/[^a-zA-Z0-9._-]/g, '_');
  }

  private detectAttachmentKind(ext: string, mimeType: string): AttachmentKind {
    if (IMAGE_EXTENSIONS.has(ext) || mimeType.startsWith('image/')) {
      return 'image';
    }
    if (CODE_EXTENSIONS.has(ext)) {
      return 'code';
    }
    return 'document';
  }

  private resolveMimeType(ext: string, providedMime?: string): string {
    if (providedMime && providedMime !== 'application/octet-stream') {
      return providedMime;
    }
    return MIME_BY_EXT[ext] ?? 'text/plain';
  }

  private extractPreviewText(buffer: Buffer, ext: string, kind: AttachmentKind, totalSize = buffer.length): string | undefined {
    if (kind === 'image') {
      return undefined;
    }
    if (ext === '.pdf') {
      // 从 PDF 二进制流中安全提取可见文本片段作为轻量摘要
      const rawLatin = buffer.toString('latin1');
      const matches = rawLatin.match(/\(([^()\\]{3,120})\)/g);
      if (matches && matches.length > 0) {
        const text = matches
          .map((item) => item.slice(1, -1))
          .join(' ')
          .replace(/\s+/g, ' ')
          .trim();
        if (text.length > 0) {
          return text.slice(0, MAX_PREVIEW_CHARS);
        }
      }
      return `[PDF 文档 · ${(totalSize / 1024).toFixed(1)} KB]`;
    }

    if (DOCUMENT_EXTENSIONS.has(ext) || CODE_EXTENSIONS.has(ext) || this.isLikelyUtf8Text(buffer)) {
      return buffer.toString('utf8').slice(0, MAX_PREVIEW_CHARS);
    }
    return undefined;
  }

  private isLikelyUtf8Text(buffer: Buffer): boolean {
    const sample = buffer.subarray(0, Math.min(buffer.length, 512));
    for (const byte of sample) {
      if (byte === 0) return false;
    }
    return true;
  }

  /**
   * 保存上传的二进制文件内容到本地磁盘并持久化至 SQLite
   */
  async saveUploadedFile(params: {
    sessionId: string;
    originalName: string;
    mimeType?: string;
    buffer: Buffer;
  }): Promise<Attachment> {
    const sessionDir = this.ensureSessionUploadDir(params.sessionId);

    const originalName = path.basename(params.originalName || 'upload.bin');
    const ext = path.extname(originalName).toLowerCase();
    const baseName = this.sanitizeSegment(path.basename(originalName, ext)).slice(0, 64) || 'file';
    const id = `att_${randomUUID().slice(0, 8)}`;
    const storedFilename = `${id}_${baseName}${ext}`;
    const localPath = path.join(sessionDir, storedFilename);

    await fs.promises.writeFile(localPath, params.buffer, { mode: PRIVATE_FILE_MODE });

    const mimeType = this.resolveMimeType(ext, params.mimeType);
    const kind = this.detectAttachmentKind(ext, mimeType);
    const previewText = this.extractPreviewText(params.buffer, ext, kind);

    const attachment: Attachment = {
      id,
      sessionId: params.sessionId,
      filename: storedFilename,
      originalName,
      mimeType,
      size: params.buffer.length,
      kind,
      localPath,
      url: `/api/uploads/${encodeURIComponent(params.sessionId)}/${encodeURIComponent(storedFilename)}`,
      previewText,
      createdAt: Date.now(),
    };

    return this.repo.saveAttachment(attachment);
  }

  /** Owner-only upload directory for a session, created if needed. Staged uploads are written here first. */
  ensureSessionUploadDir(sessionId: string): string {
    const dir = this.getSessionUploadDir(sessionId);
    ensurePrivateDir(this.getUploadsRootDir());
    ensurePrivateDir(dir);
    return dir;
  }

  /**
   * 将已流式写入磁盘的临时文件改名为正式附件并持久化至 SQLite。
   * 预览只读取文件开头，不把整个文件读进内存。
   */
  async saveStagedUpload(params: {
    sessionId: string;
    originalName: string;
    mimeType?: string;
    tempPath: string;
    size: number;
  }): Promise<Attachment> {
    const sessionDir = this.ensureSessionUploadDir(params.sessionId);
    const originalName = path.basename(params.originalName || 'upload.bin');
    const ext = path.extname(originalName).toLowerCase();
    const baseName = this.sanitizeSegment(path.basename(originalName, ext)).slice(0, 64) || 'file';
    const id = `att_${randomUUID().slice(0, 8)}`;
    const storedFilename = `${id}_${baseName}${ext}`;
    const localPath = path.join(sessionDir, storedFilename);
    await fs.promises.rename(params.tempPath, localPath);

    const mimeType = this.resolveMimeType(ext, params.mimeType);
    const kind = this.detectAttachmentKind(ext, mimeType);
    let previewText: string | undefined;
    if (kind !== 'image') {
      const handle = await fs.promises.open(localPath, 'r');
      try {
        const head = Buffer.alloc(Math.min(params.size, PREVIEW_READ_BYTES));
        const { bytesRead } = await handle.read(head, 0, head.length, 0);
        previewText = this.extractPreviewText(head.subarray(0, bytesRead), ext, kind, params.size);
      } finally {
        await handle.close();
      }
    }

    return this.repo.saveAttachment({
      id,
      sessionId: params.sessionId,
      filename: storedFilename,
      originalName,
      mimeType,
      size: params.size,
      kind,
      localPath,
      url: `/api/uploads/${encodeURIComponent(params.sessionId)}/${encodeURIComponent(storedFilename)}`,
      previewText,
      createdAt: Date.now(),
    });
  }

  /**
   * 安全解析下载路径，严防目录穿越攻击
   */
  resolveUploadFilePath(sessionId: string, filename: string): { filePath: string; mimeType: string } | null {
    const sessionDir = path.resolve(this.getSessionUploadDir(sessionId));
    const safeFilename = path.basename(filename);
    if (!safeFilename || safeFilename !== filename || filename.includes('..')) {
      return null;
    }
    const targetPath = path.resolve(sessionDir, safeFilename);
    if (!targetPath.startsWith(sessionDir + path.sep)) {
      return null;
    }
    if (!fs.existsSync(targetPath) || !fs.statSync(targetPath).isFile()) {
      return null;
    }
    const ext = path.extname(safeFilename).toLowerCase();
    return {
      filePath: targetPath,
      mimeType: this.resolveMimeType(ext),
    };
  }

  /**
   * CLI 适配器：返回本机绝对路径与内容摘要，供 Claude Code / Codex CLI 原生 Read & Vision 读取
   */
  formatAttachmentsForCli(attachments: Attachment[]): string {
    if (attachments.length === 0) return '';

    const lines: string[] = ['[多模态本地附件（请直接读取本机绝对路径）]'];
    for (const att of attachments) {
      const sizeKb = (att.size / 1024).toFixed(1);
      lines.push(`- ${att.originalName} (${att.kind}, ${sizeKb} KB): ${att.localPath}`);
      if (att.previewText) {
        const snippet = att.previewText.slice(0, 400).replace(/\n+/g, ' ');
        lines.push(`  摘要: ${snippet}${att.previewText.length > 400 ? '…' : ''}`);
      }
    }
    return lines.join('\n');
  }

  /**
   * API 适配器：提取文档完整文本内容，并将图片转换为 Base64 Data URL
   */
  async formatAttachmentsForApi(attachments: Attachment[]): Promise<ApiFormattedAttachments> {
    if (attachments.length === 0) {
      return { textContext: '', images: [] };
    }

    const textSections: string[] = [];
    const images: ApiFormattedImage[] = [];

    for (const att of attachments) {
      if (att.kind === 'image') {
        if (fs.existsSync(att.localPath)) {
          const buf = await fs.promises.readFile(att.localPath);
          const base64 = buf.toString('base64');
          images.push({
            filename: att.originalName,
            mimeType: att.mimeType || 'image/png',
            base64DataUrl: `data:${att.mimeType || 'image/png'};base64,${base64}`,
          });
        }
        continue;
      }

      // 文档或代码文件：尽量读取真实磁盘全文（截断在安全上限内）
      let textContent = att.previewText ?? '';
      if (fs.existsSync(att.localPath)) {
        const ext = path.extname(att.localPath).toLowerCase();
        if (ext !== '.pdf') {
          const buf = await fs.promises.readFile(att.localPath);
          if (this.isLikelyUtf8Text(buf)) {
            textContent = buf.toString('utf8').slice(0, MAX_API_TEXT_CHARS);
          }
        }
      }

      if (textContent) {
        textSections.push(
          `### 附件: ${att.originalName} (${att.localPath})\n\`\`\`\n${textContent}\n\`\`\``
        );
      } else {
        textSections.push(`### 附件: ${att.originalName} (${att.localPath}, ${att.size} bytes)`);
      }
    }

    return {
      textContext: textSections.join('\n\n'),
      images,
    };
  }
}
