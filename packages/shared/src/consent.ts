/**
 * 用户同意：读取其他工具的本机配置、执行工作区里写好的命令。
 * 两类都默认不同意；内核只有在对应记录存在时才会读取或执行。
 */

/** 可读取的其他工具配置来源（每个来源单独同意）。 */
export type ExternalSourceId =
  | 'claude'
  | 'codex'
  | 'opencode'
  | 'aider'
  | 'antigravity'
  | 'grok'
  | 'cursor'
  | 'codebuddy'
  | 'gemini'
  | 'qwen'
  | 'copilot'
  | 'kimi'
  | 'cc-switch';

export interface ExternalSourceInfo {
  id: ExternalSourceId;
  name: string;
  /** 本机上会被打开的文件（已展开为绝对路径） */
  paths: string[];
  /** 会从中取用什么，面向用户的中文说明 */
  reads: string;
  /** 文件里是否可能取用密钥 */
  includesSecrets: boolean;
  granted: boolean;
  grantedAt?: number;
}

export interface SetExternalSourceConsentRequest {
  granted: boolean;
}

export interface WorkspaceCommand {
  /** 命令在配置里的名字，例如 package.json 的脚本名 */
  name: string;
  /** 将要执行的原文 */
  command: string;
}

export type WorkspaceCommandStatus = 'pending' | 'approved' | 'refused';

export interface WorkspaceCommandRequest {
  id: string;
  workspaceKey: string;
  /** 命令来自哪个文件，例如 package.json */
  source: string;
  /** 面向用户的出处说明，例如 “package.json（提交 1a2b3c4d5e6f）” */
  origin: string;
  commands: WorkspaceCommand[];
  /** 工作区与命令内容的哈希；内容变了就是另一条记录，需要重新确认 */
  contentHash: string;
  status: WorkspaceCommandStatus;
  createdAt: number;
  decidedAt?: number;
}

export interface DecideWorkspaceCommandsRequest {
  decision: 'approve' | 'refuse';
  /**
   * 界面所显示记录的内容哈希，不一致时不改动（409）。同一条记录的哈希永远不变（内容变了就是另一条记录），
   * 所以这里只核对请求和记录对得上；“确认的就是看到的命令”靠的是记录内容写入后不可改，不是这个字段。
   */
  contentHash: string;
}

// ---- 命令原文里的不可见字符 ----
//
// 这些字符在界面上看不见或会改变显示顺序（双向控制符），会让“显示的命令”和“实际执行的命令”
// 不一样。内核登记命令时拒绝含有它们的命令；界面显示时把它们转成可见的 \uXXXX 写法。
// 判定范围是固定的码点清单（不依赖运行时的 Unicode 版本），Rust 内核按同一清单实现：
const INVISIBLE_COMMAND_RANGES: ReadonlyArray<readonly [number, number]> = [
  [0x0000, 0x0008], // C0 控制符（保留 U+0009 制表符）
  [0x000a, 0x001f], // C0 控制符，含换行 U+000A 和回车 U+000D
  [0x007f, 0x009f], // DEL 与 C1 控制符
  [0x00a0, 0x00a0], // 不换行空格
  [0x00ad, 0x00ad], // 软连字符
  [0x034f, 0x034f], // 组合字形连接符
  [0x061c, 0x061c], // 阿拉伯字母标记（双向）
  [0x070f, 0x070f], // 叙利亚文缩写标记
  [0x115f, 0x1160], // 谚文填充符
  [0x1680, 0x1680], // 欧甘空格
  [0x17b4, 0x17b5], // 高棉文不发音元音
  [0x180b, 0x180f], // 蒙古文变体选择符与元音分隔符
  [0x2000, 0x200f], // 各种宽度的空格、零宽字符、LRM/RLM
  [0x2028, 0x202f], // 行/段分隔符、双向嵌入与覆盖 U+202A–U+202E、窄不换行空格
  [0x205f, 0x206f], // 数学空格、词连接符、不可见运算符、双向隔离 U+2066–U+2069 等
  [0x2800, 0x2800], // 空白盲文，看起来就是空格
  [0x3000, 0x3000], // 全角空格
  [0x3164, 0x3164], // 谚文填充符
  [0xd800, 0xdfff], // 孤立的代理项（只会出现在 JS 字符串里）
  [0xfe00, 0xfe0f], // 变体选择符
  [0xfeff, 0xfeff], // 零宽不换行空格 / BOM
  [0xffa0, 0xffa0], // 半角谚文填充符
  [0xfff0, 0xfffb], // 未分配的特殊区与行间注释符
  [0x13430, 0x1343f], // 埃及圣书体格式控制符
  [0x1bca0, 0x1bca3], // 速记格式控制符
  [0x1d159, 0x1d159], // 空符头
  [0x1d173, 0x1d17a], // 音乐符号格式控制符
  [0xe0000, 0xe0fff], // 标签字符与补充变体选择符
];

function isInvisibleCommandCodePoint(code: number): boolean {
  return INVISIBLE_COMMAND_RANGES.some(([lo, hi]) => code >= lo && code <= hi);
}

function codePointNotation(code: number): string {
  const hex = code.toString(16).toUpperCase();
  return code > 0xffff ? `\\u{${hex}}` : `\\u${hex.padStart(4, '0')}`;
}

/** 命令原文里出现的不可见字符，按出现顺序去重，写成 \uXXXX；没有则为空数组。 */
export function invisibleCommandCharacters(text: string): string[] {
  const found = new Set<string>();
  // 逐个码点遍历：for...of 会把成对的代理项合成一个码点，孤立的代理项单独出现。
  for (const ch of text) {
    const code = ch.codePointAt(0)!;
    if (isInvisibleCommandCodePoint(code)) found.add(codePointNotation(code));
  }
  return [...found];
}

/** 把不可见字符换成可见的 \uXXXX 写法，供界面显示命令原文。 */
export function revealInvisibleCommandCharacters(text: string): string {
  let out = '';
  for (const ch of text) {
    const code = ch.codePointAt(0)!;
    out += isInvisibleCommandCodePoint(code) ? codePointNotation(code) : ch;
  }
  return out;
}
