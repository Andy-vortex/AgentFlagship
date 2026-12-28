const ENGLISH_REASONING_LEAD_RE =
  /^(?:The user\s+(?:is asking|wants|asked|referred|mentioned|has)|Looking at\s+|Let me\s+|I\s+(?:need to|should|will|'ll|am going to|can\b|just need|don't need)|We\s+need to\s+|First,\s+let me|Okay,\s+|Now\s+let me)/i;

/** 兜底剥离历史消息中混入的英文思考前导段（仅在明确接续中文正文时触发） */
function stripLeadingEnglishReasoning(text: string): string {
  if (!text) return '';
  const totalCjk = (text.match(/[\u4e00-\u9fa5]/g) || []).length;
  if (totalCjk < 15) return text;
  const trimmed = text.trimStart();
  if (!ENGLISH_REASONING_LEAD_RE.test(trimmed)) return text;

  const lines = trimmed.split('\n');
  for (let i = 0; i < lines.length; i++) {
    const lineTrim = lines[i].trim();
    if (!lineTrim) continue;
    if (
      /^(?:[\u4e00-\u9fa5]|#{1,6}\s+[\u4e00-\u9fa5*]|\*\*[\u4e00-\u9fa5]|[-*]\s+(?:\*\*)?[\u4e00-\u9fa5]|\d+[.)]\s+(?:\*\*)?[\u4e00-\u9fa5])/.test(
        lineTrim
      )
    ) {
      const rest = lines.slice(i).join('\n').trim();
      if ((rest.match(/[\u4e00-\u9fa5]/g) || []).length >= 15) return rest;
    }
  }

  const inlineTransitionRe =
    /(?:[.!?])\s*(?=(?:[\u4e00-\u9fa5]|#{1,6}\s*[\u4e00-\u9fa5*]|\*\*[\u4e00-\u9fa5]))/g;
  let match: RegExpExecArray | null;
  while ((match = inlineTransitionRe.exec(trimmed)) !== null) {
    const idx = match.index + match[0].length;
    const prefix = trimmed.slice(0, idx);
    if ((prefix.match(/"/g) || []).length % 2 === 1) continue;
    if (/「[^」]*$/.test(prefix) || /（[^）]*$/.test(prefix)) continue;
    const rest = trimmed.slice(idx).trim();
    if ((rest.match(/[\u4e00-\u9fa5]/g) || []).length >= 15) return rest;
  }
  return text;
}

/** 剥离方案书详情中的“注入的项目长期经验记忆”段落（兼容历史消息） */
export function sanitizePlanMarkdownForDisplay(rawMarkdown: string): string {
  if (!rawMarkdown) return '';
  return rawMarkdown
    .replace(/\r\n/g, '\n')
    .replace(/\n?###\s*(?:\d+\.\s*)?注入的项目长期经验记忆[\s\S]*?(?=\n###\s|$)/g, '')
    .replace(/\n{3,}/g, '\n\n')
    .trim();
}

/**
 * 清洗主 Agent 汇报正文：保留完整模型 Markdown 与代码块，剥离 Codex 思考/exec 内部流转储与内核系统噪音行
 */
export function sanitizeSupervisorReport(rawContent: string, isStreaming = false): string {
  const withoutThinking = (rawContent || '')
    .replace(/\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)/g, '')
    .replace(/\x1b\[[0-9;?]*[a-zA-Z]/g, '')
    .replace(/\r\n/g, '\n')
    .replace(/<(?:think|thinking|thought)>[\s\S]*?<\/(?:think|thinking|thought)>/gi, '')
    .replace(/<(?:think|thinking|thought)>[\s\S]*$/gi, '');

  const lines = withoutThinking.split('\n');
  // 兼容清理历史已入库的 Codex 原始终端流转储（保留首行状态摘要 + 最后一个独立 `codex` 行后的纯净回答）
  const hasCodexRawDump =
    lines.some((l) => l.trim().toLowerCase() === 'codex') &&
    lines.some(
      (l) =>
        l.trim().toLowerCase().startsWith('user [推理模式:') ||
        l.trim().toLowerCase() === 'user' ||
        l.trim().toLowerCase() === 'exec'
    );

  if (hasCodexRawDump) {
    let lastCodexIdx = -1;
    for (let i = 0; i < lines.length; i++) {
      if (lines[i].trim().toLowerCase() === 'codex') {
        lastCodexIdx = i;
      }
    }
    if (lastCodexIdx !== -1) {
      const headerLine = lines.find((l) => /^\s*(?:✅|❌|本轮工作任务)/.test(l));
      const answerLines: string[] = [];
      for (let i = lastCodexIdx + 1; i < lines.length; i++) {
        const t = lines[i].trim();
        if (
          t.toLowerCase() === 'tokens used' ||
          t.startsWith('[进程退出 code=') ||
          t.startsWith('[超时保护]')
        ) {
          break;
        }
        answerLines.push(lines[i]);
      }
      while (answerLines.length > 0 && /^\d{1,3}(?:,\d{3})+$/.test(answerLines[answerLines.length - 1].trim())) {
        answerLines.pop();
      }
      const pureAnswer = answerLines.join('\n').replace(/\n{3,}/g, '\n\n').trim();
      if (pureAnswer) {
        return headerLine ? `${headerLine.trim()}\n\n${pureAnswer}` : pureAnswer;
      }
    }
  }

  const cleanLines: string[] = [];
  let skippingCompaction = false;
  for (const line of lines) {
    const t = line.trim();
    if (t === '## Objective') {
      skippingCompaction = true;
      continue;
    }
    if (skippingCompaction) {
      if (
        t.startsWith('---') ||
        t.startsWith('#### ') ||
        (t.length >= 20 &&
          !t.startsWith('#') &&
          !t.startsWith('-') &&
          !t.startsWith('*') &&
          !/^(?:Ran |Investigating |Cannot |Repo |Working tree|No source)/i.test(t))
      ) {
        skippingCompaction = false;
      } else {
        continue;
      }
    }
    if (
      t.startsWith('[AgentOffice]') ||
      t.startsWith('[AgentFlagship]') ||
      t.startsWith('[成本路由]') ||
      t.startsWith('[进程退出') ||
      t.startsWith('[降级启动]') ||
      t.startsWith('[API 推理]') ||
      t.startsWith('[思考调度]') ||
      t.startsWith('[模型自适应切换]') ||
      t.startsWith('[路由自动降级]') ||
      t.startsWith('[claude-code:') ||
      /^warning:\s+/i.test(t) ||
      /^Fetching available models/i.test(t) ||
      /^>\s+[\w.-]+\s+·\s+[\w./:-]+$/.test(t)
    ) {
      continue;
    }
    cleanLines.push(line);
  }
  let normalized = cleanLines.join('\n').replace(/\n{3,}/g, '\n\n').trim();
  if (!isStreaming && normalized) {
    normalized = stripLeadingEnglishReasoning(normalized);
    const fenceCount = (normalized.match(/```/g) || []).length;
    if (fenceCount % 2 === 1) {
      normalized += '\n```';
    }
  }
  return normalized;
}
