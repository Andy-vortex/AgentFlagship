import fs from 'node:fs';
import path from 'node:path';
import type {
  DeliveryCheckItem,
  DeliveryCheckKind,
  DeliveryVerificationResult,
  FileDiffEntry,
  LandedAssetRef,
} from '@agent-office/shared';

const IMAGE_EXT_RE = /\.(png|jpe?g|webp|gif|bmp|avif)$/i;
const SVG_EXT_RE = /\.svg$/i;
const HTML_EXT_RE = /\.html?$/i;

const ASSET_PATH_EXT_RE =
  /(?:^|[\s`'("])((?:\.\/)?(?:[\w\u4e00-\u9fa5.-]+\/)*[\w\u4e00-\u9fa5.-]+\.(?:png|jpe?g|webp|gif|bmp|avif|svg|html?|pdf|ts|tsx|js|jsx|py|go|rs|java|css|json|sh|yaml|yml))(?=$|[\s`'"),:;。，！？】])/gi;

const CLAIMED_SAVE_FILE_RE =
  /(?:已保存(?:到|至)?|已生成(?:到|至)?|已写入(?:到|至)?|已创建(?:文件)?|saved\s+to|wrote\s+to|created\s+file)\s*[`"'：:]*((?:\.\/)?(?:[\w\u4e00-\u9fa5.-]+\/)*[\w\u4e00-\u9fa5.-]+\.[a-z0-9]{1,8})/gi;

const URL_RE = /https?:\/\/[^\s<>()[\]"'`]+/gi;
const PLACEHOLDER_URL_HOST_RE = /^https?:\/\/(?:www\.)?(?:example\.(?:com|org|net)|your-domain\.com|domain\.com|placeholder\.com)(?:\/|$)/i;
const MARKDOWN_IMAGE_RE = /!\[[^\]]*\]\(([^)\s]+)(?:\s+["'][^"']*["'])?\)/gi;
const HTML_IMG_TAG_RE = /<img\b[^>]*\bsrc\s*=\s*["']([^"']+)["'][^>]*>/gi;

const EXPECTED_KIND_ORDER: DeliveryCheckKind[] = ['text', 'link', 'image', 'html_svg', 'file'];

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

/**
 * 剥离系统自动注入的上下文/纪律/台账模板段落，保留真实用户任务文本，避免模板词误触发交付维度
 */
function extractUserIntentText(input: {
  title?: string;
  executionSpec?: string;
  userGoal?: string;
}): string {
  const stripSystemSections = (raw?: string): string => {
    if (!raw) return '';
    const lines = raw.split(/\r?\n/);
    const kept: string[] = [];
    let skippingBlock = false;
    for (const line of lines) {
      const trimmed = line.trim();
      if (
        trimmed.startsWith('[当前会话任务台账]') ||
        trimmed.startsWith('[最近对话记忆') ||
        trimmed.startsWith('[关联历史记录原文召回') ||
        trimmed.startsWith('[跨会话关联历史召回') ||
        trimmed.startsWith('[历史全量归档查档能力]') ||
        trimmed.startsWith('[代码库结构骨架图') ||
        trimmed.startsWith('[精准代码查档能力]') ||
        trimmed.startsWith('[项目架构蓝图') ||
        trimmed.startsWith('[任务精准上下文包') ||
        trimmed.startsWith('[并行防冲突禁改边界]') ||
        trimmed.startsWith('[压缩错误诊断') ||
        trimmed.startsWith('[会话前情提要') ||
        trimmed.startsWith('[工作区长期记忆') ||
        trimmed.startsWith('[前置工程纪律:') ||
        trimmed.startsWith('[前置技能') ||
        trimmed.startsWith('[皇冠主控管理者人设]') ||
        trimmed.startsWith('[分层成本调度规范]') ||
        trimmed.startsWith('[项目长期记忆]') ||
        trimmed.startsWith('[可派发成员清单]') ||
        trimmed.startsWith('[本轮下游经济模型预览]') ||
        trimmed.startsWith('[交付落地验收要求]') ||
        trimmed.startsWith('[主控管理者派单指示]') ||
        trimmed.startsWith('[全局方案确认单]') ||
        trimmed.startsWith('[工作区文件与附件]') ||
        trimmed.startsWith('请严格返回 JSON 对象')
      ) {
        skippingBlock = true;
        continue;
      }
      if (
        skippingBlock &&
        (trimmed.startsWith('任务标题:') ||
          trimmed.startsWith('用户需求:') ||
          trimmed.startsWith('执行规范:') ||
          trimmed.startsWith('目标:') ||
          trimmed.startsWith('[用户目标]'))
      ) {
        skippingBlock = false;
        if (trimmed.startsWith('[用户目标]')) continue;
      }
      if (skippingBlock) continue;
      if (
        trimmed.startsWith('重要：不要把本次回答') ||
        trimmed.startsWith('你正在为工作区 ') ||
        trimmed.startsWith('[推理模式:') ||
        trimmed === '---'
      ) {
        continue;
      }
      kept.push(line);
    }
    return kept.join('\n');
  };

  return [
    input.title?.trim() ?? '',
    stripSystemSections(input.userGoal),
    stripSystemSections(input.executionSpec),
  ]
    .filter(Boolean)
    .join('\n');
}

/**
 * 根据任务标题、原始需求、执行规范与目标文件，推断必须核验的交付维度
 */
export function inferExpectedDeliverables(input: {
  title?: string;
  executionSpec?: string;
  userGoal?: string;
  targetFiles?: string[];
}): DeliveryCheckKind[] {
  const set = new Set<DeliveryCheckKind>(['text']);
  const text = extractUserIntentText(input);
  const lower = text.toLowerCase();
  const targetFiles = input.targetFiles ?? [];

  if (targetFiles.length > 0) {
    set.add('file');
    if (targetFiles.some((f) => IMAGE_EXT_RE.test(f))) {
      set.add('image');
    }
    if (targetFiles.some((f) => SVG_EXT_RE.test(f) || HTML_EXT_RE.test(f))) {
      set.add('html_svg');
    }
  }

  // 1. 链接交付意图（明确索要 URL / 官网 / 来源 / 参考链接 / 下载地址）
  if (
    /(?:给出|提供|附上|附带|列出|返回|给我|带上|带有|包含|找出|搜索|查一下|查找).{0,16}(?:链接|网址|url|官网|来源|出处|参考链接|原文链接|下载地址|仓库地址|项目地址)/i.test(
      text,
    ) ||
    /(?:链接|网址|url|参考链接|官网地址|原文链接|下载地址)(?:也|一并|一起)?(?:发给我|给我|列出来|附上|返回)/i.test(
      text,
    ) ||
    /\b(?:with\s+links?|include\s+urls?|provide\s+links?|reference\s+links?|source\s+urls?)\b/i.test(
      lower,
    )
  ) {
    set.add('link');
  }

  // 2. HTML / SVG 成品展示意图
  if (
    /(?:\bhtml\b|\bsvg\b|网页|页面展示|静态页面|交互页面|动画展示|可视化页面|小游戏页面|canvas动画)/i.test(
      text,
    )
  ) {
    set.add('html_svg');
  }

  // 3. 图片 / 配图 / 绘图意图（纯绘图如画个SVG/画一张图）
  if (
    /(?:图片|配图|插图|照片|海报|封面|截图|png|jpg|jpeg|webp|gif)/i.test(text) ||
    /(?:画一张|生成一张|画一幅|生成图|绘制一张|做一张图|画个图|draw\s+an?\s+image|generate\s+an?\s+image)/i.test(
      lower,
    )
  ) {
    set.add('image');
  }

  // 4. 代码 / 文件落盘意图（纯问答解释/纯聊天 HTML/SVG 展示不强制要求磁盘文件，除非提及扩展名或文件落盘动词）
  if (
    /(?:创建|新建|写入|保存到|保存为|保存至|落地到|修改代码|改一下代码|修复\s*bug|重构|编写脚本|写一个脚本|写个脚本|输出到文件|导出为|create\s+file|write\s+to\s+file|modify\s+the\s+code|implement\s+)/i.test(
      text,
    ) ||
    /(?:制作|生成|写一个|编写).{0,14}(?:\.(?:html|svg|ts|tsx|js|py|css|json|sh)|文件|脚本|组件|模块)/i.test(
      text,
    )
  ) {
    set.add('file');
  }

  return EXPECTED_KIND_ORDER.filter((k) => set.has(k));
}

/**
 * 为 Worker 提示词生成简明的交付验收前置清单
 */
export function buildDeliveryRequirementHint(expectedKinds: DeliveryCheckKind[]): string {
  const nonText = expectedKinds.filter((k) => k !== 'text');
  if (nonText.length === 0) return '';

  const items: string[] = [];
  if (expectedKinds.includes('link')) {
    items.push('正文中必须包含真实可点击的完整 https:// 或 http:// 链接（禁止占位域名）');
  }
  if (expectedKinds.includes('image')) {
    items.push('必须实际落地图片文件（或完整 SVG / Markdown 图片），确保文件非空且可预览');
  }
  if (expectedKinds.includes('html_svg')) {
    items.push('若输出 HTML/SVG，需确保标签完整闭合（包含 </html> 或 </svg>）并尽量落地对应文件');
  }
  if (expectedKinds.includes('file')) {
    items.push('必须将目标文件/代码改动真实写入工作区磁盘，不能只停留在口头方案');
  }
  return `[交付落地验收要求]\n完成后系统将自动核验以下交付项：\n- ${items.join('\n- ')}`;
}

function cleanExtractedUrl(raw: string): string | null {
  let url = raw.trim();
  url = url.replace(/[.,;:!?)\]}>"'`，。；！？）】》]+$/g, '');
  if (!/^https?:\/\/[^\s/$.?#].[^\s]*$/i.test(url)) {
    return null;
  }
  if (url.includes('...') || PLACEHOLDER_URL_HOST_RE.test(url)) {
    return null;
  }
  try {
    const parsed = new URL(url);
    if (!parsed.hostname || !parsed.hostname.includes('.')) {
      // 允许本地 localhost / 127.0.0.1
      if (parsed.hostname !== 'localhost' && parsed.hostname !== '127.0.0.1') {
        return null;
      }
    }
    return parsed.toString();
  } catch {
    return null;
  }
}

function extractValidLinks(text: string): string[] {
  const found = new Set<string>();
  const matches = text.match(URL_RE) ?? [];
  for (const m of matches) {
    const cleaned = cleanExtractedUrl(m);
    if (cleaned) {
      found.add(cleaned);
      if (found.size >= 12) break;
    }
  }
  return Array.from(found);
}

function classifyAssetKind(relPath: string): LandedAssetRef['kind'] {
  if (IMAGE_EXT_RE.test(relPath)) return 'image';
  if (SVG_EXT_RE.test(relPath) || HTML_EXT_RE.test(relPath)) return 'html_svg';
  return 'file';
}

function resolveSafeExistingAsset(
  relPath: string,
  searchRoots: string[],
): { normPath: string; sizeBytes: number } | null {
  const cleanRel = relPath.trim().replace(/^\.\//, '').replace(/\\/g, '/');
  if (!cleanRel || path.isAbsolute(cleanRel) || cleanRel.split('/').includes('..')) {
    return null;
  }
  if (isSensitiveRelPath(cleanRel)) {
    return null;
  }

  for (const root of searchRoots) {
    if (!root) continue;
    const resolvedRoot = path.resolve(root);
    const targetPath = path.resolve(resolvedRoot, cleanRel);
    const relCheck = path.relative(resolvedRoot, targetPath);
    if (!relCheck || relCheck.startsWith('..') || path.isAbsolute(relCheck)) {
      continue;
    }
    try {
      const lstat = fs.lstatSync(targetPath);
      if (!lstat.isSymbolicLink() && lstat.isFile() && lstat.size > 0) {
        return {
          normPath: relCheck.replace(/\\/g, '/'),
          sizeBytes: lstat.size,
        };
      }
    } catch {
      // ignore missing path on this root
    }
  }
  return null;
}

function isSubstantiveTextAnswer(outputExcerpt: string): boolean {
  const stripped = outputExcerpt
    .replace(/```[\s\S]*?```/g, (m) => (m.length > 20 ? ' codeblock ' : ''))
    .replace(/\[(?:AgentOffice[^\]]*|进程退出[^\]]*|超时保护|成本路由)\]/gi, '')
    .replace(/[\s`*#>\-_|:：。，、！？!?,.;()[\]{}]+/g, '')
    .trim();
  if (stripped.length >= 6) return true;

  // 若回复主要是一个有实质长度的代码块或 URL/Markdown 图片，也算有效内容
  const rawTrimmed = outputExcerpt.trim();
  if (rawTrimmed.length >= 24 && (rawTrimmed.includes('http') || rawTrimmed.includes('<svg') || rawTrimmed.includes('```'))) {
    return true;
  }
  return false;
}

function hasCompleteHtmlOrSvg(text: string): { complete: boolean; partialOnly: boolean; kind?: 'html' | 'svg' } {
  const lower = text.toLowerCase();
  const hasSvgOpen = /<svg\b/.test(lower);
  const hasSvgClose = lower.includes('</svg>');
  const hasHtmlOpen = lower.includes('<!doctype') || /<html\b/.test(lower) || /<body\b/.test(lower);
  const hasHtmlClose = lower.includes('</html>') || lower.includes('</body>');

  if (hasHtmlOpen && hasHtmlClose) {
    return { complete: true, partialOnly: false, kind: 'html' };
  }
  if (hasSvgOpen && hasSvgClose) {
    return { complete: true, partialOnly: false, kind: 'svg' };
  }
  if (hasHtmlOpen || hasSvgOpen) {
    return { complete: false, partialOnly: true, kind: hasHtmlOpen ? 'html' : 'svg' };
  }
  return { complete: false, partialOnly: false };
}

/**
 * 对任务执行产物进行通用交付落地核验（文本、链接、图片、HTML/SVG、文件落地）
 */
export function verifyTaskDelivery(params: {
  title?: string;
  executionSpec?: string;
  userGoal?: string;
  targetFiles?: string[];
  outputExcerpt: string;
  files: FileDiffEntry[];
  executionPath?: string;
  workspacePath?: string;
}): DeliveryVerificationResult {
  const expectedKinds = inferExpectedDeliverables({
    title: params.title,
    executionSpec: params.executionSpec,
    userGoal: params.userGoal,
    targetFiles: params.targetFiles,
  });
  const requiredSet = new Set<DeliveryCheckKind>(expectedKinds);

  const output = (params.outputExcerpt || '').trim();
  const nonDeletedDiffFiles = params.files.filter((f) => f.status !== 'deleted');
  const searchRoots = Array.from(
    new Set(
      [params.executionPath, params.workspacePath]
        .map((p) => (p ? path.resolve(p) : ''))
        .filter(Boolean),
    ),
  );

  // 1. 提取正文链接
  const links = extractValidLinks(output);

  // 2. 盘点真实落盘资产（来自 Git Diff、targetFiles、正文提及路径）
  const assetMap = new Map<string, LandedAssetRef>();
  const addAsset = (normPath: string, sizeBytes?: number) => {
    const existing = assetMap.get(normPath);
    if (existing) {
      if (sizeBytes && !existing.sizeBytes) existing.sizeBytes = sizeBytes;
      return;
    }
    if (assetMap.size >= 12) return;
    assetMap.set(normPath, {
      path: normPath,
      kind: classifyAssetKind(normPath),
      sizeBytes,
    });
  };

  for (const diffFile of nonDeletedDiffFiles) {
    const cleanRel = diffFile.path.trim().replace(/\\/g, '/').replace(/^\.\//, '');
    if (!cleanRel || isSensitiveRelPath(cleanRel)) continue;
    const disk = resolveSafeExistingAsset(cleanRel, searchRoots);
    if (disk) {
      addAsset(disk.normPath, disk.sizeBytes);
    } else if (diffFile.additions > 0 || diffFile.diff.trim().length > 0) {
      addAsset(cleanRel);
    }
  }

  for (const target of params.targetFiles ?? []) {
    const disk = resolveSafeExistingAsset(target, searchRoots);
    if (disk) {
      addAsset(disk.normPath, disk.sizeBytes);
    }
  }

  // 检查文本中提及的本地文件路径
  const candidateRelPaths = new Set<string>();
  let match: RegExpExecArray | null;
  ASSET_PATH_EXT_RE.lastIndex = 0;
  while ((match = ASSET_PATH_EXT_RE.exec(output)) !== null) {
    const rawPath = match[1]?.trim();
    if (rawPath && !rawPath.includes('://')) {
      candidateRelPaths.add(rawPath);
    }
  }

  const missingClaimedPaths: string[] = [];
  CLAIMED_SAVE_FILE_RE.lastIndex = 0;
  while ((match = CLAIMED_SAVE_FILE_RE.exec(output)) !== null) {
    const claimed = match[1]?.trim();
    if (!claimed || claimed.includes('://')) continue;
    candidateRelPaths.add(claimed);
    const disk = resolveSafeExistingAsset(claimed, searchRoots);
    const inDiff = nonDeletedDiffFiles.some(
      (f) => f.path.replace(/\\/g, '/').replace(/^\.\//, '') === claimed.replace(/\\/g, '/').replace(/^\.\//, ''),
    );
    if (!disk && !inDiff) {
      missingClaimedPaths.push(claimed);
    }
  }

  for (const cand of candidateRelPaths) {
    const disk = resolveSafeExistingAsset(cand, searchRoots);
    if (disk) {
      addAsset(disk.normPath, disk.sizeBytes);
    }
  }

  // 检查 Markdown 图片与 HTML <img>
  const inlineImageRefs: string[] = [];
  const brokenLocalImages: string[] = [];
  MARKDOWN_IMAGE_RE.lastIndex = 0;
  while ((match = MARKDOWN_IMAGE_RE.exec(output)) !== null) {
    const src = match[1]?.trim();
    if (!src) continue;
    if (/^(?:https?:\/\/|\/api\/|data:image\/)/i.test(src)) {
      inlineImageRefs.push(src);
    } else {
      const disk = resolveSafeExistingAsset(src, searchRoots);
      if (disk) {
        addAsset(disk.normPath, disk.sizeBytes);
        inlineImageRefs.push(disk.normPath);
      } else {
        brokenLocalImages.push(src);
      }
    }
  }

  HTML_IMG_TAG_RE.lastIndex = 0;
  while ((match = HTML_IMG_TAG_RE.exec(output)) !== null) {
    const src = match[1]?.trim();
    if (!src) continue;
    if (/^(?:https?:\/\/|\/api\/|data:image\/)/i.test(src)) {
      inlineImageRefs.push(src);
    } else {
      const disk = resolveSafeExistingAsset(src, searchRoots);
      if (disk) {
        addAsset(disk.normPath, disk.sizeBytes);
        inlineImageRefs.push(disk.normPath);
      }
    }
  }

  const landedAssets = Array.from(assetMap.values());
  const landedImageAssets = landedAssets.filter(
    (a) => a.kind === 'image' || SVG_EXT_RE.test(a.path),
  );
  const landedHtmlSvgAssets = landedAssets.filter((a) => a.kind === 'html_svg');
  const htmlSvgInline = hasCompleteHtmlOrSvg(output);

  // 3. 构造各维度核验明细
  const checks: DeliveryCheckItem[] = [];

  // 3a. 文本回答（总是核验）
  const textOk =
    nonDeletedDiffFiles.length > 0
      ? output.length > 0 || nonDeletedDiffFiles.length > 0
      : isSubstantiveTextAnswer(output);
  checks.push({
    kind: 'text',
    label: '文本回答',
    required: true,
    ok: textOk,
    detail: textOk
      ? `有效输出 ${output.length} 字符`
      : output.length === 0
        ? '未检测到任何有效输出文本'
        : '输出内容过短或仅为空白占位，未形成实质回答',
  });

  // 3b. 链接核验
  const linkRequired = requiredSet.has('link');
  if (linkRequired || links.length > 0) {
    const ok = links.length > 0;
    checks.push({
      kind: 'link',
      label: '链接',
      required: linkRequired,
      ok,
      count: links.length,
      detail: ok
        ? `已包含 ${links.length} 个有效 http(s) 链接`
        : '任务要求提供链接/网址，但回复中未检测到任何有效的 http(s):// URL',
    });
  }

  // 3c. 图片核验
  const imageRequired = requiredSet.has('image');
  const totalImages =
    landedImageAssets.length + inlineImageRefs.length + (htmlSvgInline.kind === 'svg' && htmlSvgInline.complete ? 1 : 0);
  if (imageRequired || totalImages > 0 || brokenLocalImages.length > 0) {
    const ok = totalImages > 0;
    let detail = ok
      ? `已核验 ${totalImages} 处可预览图片/SVG 产物`
      : '任务要求生成或附带图片，但既无落盘图片文件也无有效 Markdown/SVG 图片输出';
    if (!ok && brokenLocalImages.length > 0) {
      detail = `回复引用了本地图片（${brokenLocalImages.join(', ')}），但工作区磁盘中未找到对应非空文件`;
    }
    checks.push({
      kind: 'image',
      label: '图片',
      required: imageRequired,
      ok,
      count: totalImages,
      detail,
    });
  }

  // 3d. HTML / SVG 核验
  const htmlRequired = requiredSet.has('html_svg');
  const htmlOk = landedHtmlSvgAssets.length > 0 || htmlSvgInline.complete;
  if (htmlRequired || htmlOk || htmlSvgInline.partialOnly) {
    let detail = '未检测到完整 HTML/SVG 成品';
    if (landedHtmlSvgAssets.length > 0) {
      detail = `已在工作区落地 ${landedHtmlSvgAssets.length} 个 HTML/SVG 文件`;
    } else if (htmlSvgInline.complete) {
      detail = `已在回复正文中输出完整闭合的 ${htmlSvgInline.kind?.toUpperCase()} 代码`;
    } else if (htmlSvgInline.partialOnly) {
      detail = `输出的 ${htmlSvgInline.kind?.toUpperCase()} 代码缺少闭合标签（疑似在输出中途截断）`;
    }
    checks.push({
      kind: 'html_svg',
      label: 'HTML / SVG',
      required: htmlRequired,
      ok: htmlOk,
      count: landedHtmlSvgAssets.length > 0 ? landedHtmlSvgAssets.length : htmlSvgInline.complete ? 1 : 0,
      detail,
    });
  }

  // 3e. 文件/代码落地核验
  const fileRequired = requiredSet.has('file');
  const fileCount = Math.max(nonDeletedDiffFiles.length, landedAssets.length);
  if (fileRequired || fileCount > 0 || missingClaimedPaths.length > 0) {
    const ok = fileCount > 0 && missingClaimedPaths.length === 0;
    const detail = ok
      ? `已在磁盘核实 ${fileCount} 个落地文件`
      : missingClaimedPaths.length > 0
        ? `文本声称已保存文件（${missingClaimedPaths.join(', ')}），但磁盘与 Diff 中均未找到真实文件`
        : '任务要求创建或修改工作区文件/代码，但未检测到任何磁盘文件改动';
    checks.push({
      kind: 'file',
      label: '文件落地',
      required: fileRequired,
      ok,
      count: fileCount,
      detail,
    });
  }

  const failedRequired = checks.filter((c) => c.required && !c.ok);
  const passed = failedRequired.length === 0;
  const missingLabels = failedRequired.map((c) => c.label);

  const summaryTokens = checks
    .filter((c) => c.required || c.ok)
    .map((c) => {
      const countSuffix = typeof c.count === 'number' && c.count > 0 ? `(${c.count})` : '';
      return `${c.label}${countSuffix} ${c.ok ? '✓' : '✕'}`;
    });

  const summary = passed
    ? summaryTokens.join(' · ') || '文本回答 ✓'
    : `缺少或未通过交付项：${missingLabels.join('、')}${summaryTokens.length > 0 ? `（${summaryTokens.join(' · ')}）` : ''}`;

  let reworkReason: string | undefined;
  if (!passed) {
    const fixLines = failedRequired.map((c) => `- 【${c.label}未落地】${c.detail}`);
    reworkReason = `交付落地核验未通过：\n${fixLines.join('\n')}\n请补齐上述缺失交付项并确保真实写入或完整输出后再结束。`;
  }

  return {
    passed,
    expectedKinds,
    checks,
    missingLabels,
    links,
    landedAssets,
    summary,
    reworkReason,
  };
}
