import React from 'react';

export type CliBrandKey =
  | 'claude'
  | 'codex'
  | 'opencode'
  | 'aider'
  | 'antigravity'
  | 'grok'
  | 'cursor'
  | 'codebuddy'
  | 'qwen'
  | 'kimi'
  | 'copilot'
  | 'gemini'
  | 'deepseek'
  | 'goose'
  | 'amp'
  | 'droid'
  | 'kiro'
  | 'cline'
  | 'kilo'
  | 'vibe'
  | 'auggie'
  | 'continue'
  | 'crush'
  | 'openhands'
  | 'rovodev'
  | 'api';

export interface CliThemeMeta {
  key: CliBrandKey;
  brandColor: string;
  softBg: string;
  borderTint: string;
  tileBg: string;
  tileFg: string;
  tileBorder: string;
  tileShadow: string;
  badgeLabel: 'CLI' | 'API';
  displayTag: string;
}

const CLI_THEME_MAP: Record<CliBrandKey, CliThemeMeta> = {
  claude: {
    key: 'claude',
    brandColor: '#D97757',
    softBg: 'rgba(217, 119, 87, 0.14)',
    borderTint: 'rgba(217, 119, 87, 0.34)',
    tileBg: '#D97757',
    tileFg: '#FFFFFF',
    tileBorder: 'rgba(255, 255, 255, 0.14)',
    tileShadow: '0 1px 3px rgba(0, 0, 0, 0.24), inset 0 1px 0 rgba(255, 255, 255, 0.18)',
    badgeLabel: 'CLI',
    displayTag: 'Claude Code',
  },
  codex: {
    key: 'codex',
    brandColor: '#10A37F',
    softBg: 'rgba(16, 163, 127, 0.14)',
    borderTint: 'rgba(16, 163, 127, 0.34)',
    tileBg: '#FFFFFF',
    tileFg: '#0D0D0D',
    tileBorder: 'rgba(15, 23, 42, 0.14)',
    tileShadow: '0 1px 3px rgba(15, 23, 42, 0.18)',
    badgeLabel: 'CLI',
    displayTag: 'Codex CLI',
  },
  opencode: {
    key: 'opencode',
    brandColor: '#78716C',
    softBg: 'rgba(120, 113, 108, 0.14)',
    borderTint: 'rgba(120, 113, 108, 0.34)',
    tileBg: '#211E1E',
    tileFg: '#FDFCFC',
    tileBorder: 'rgba(255, 255, 255, 0.16)',
    tileShadow: '0 1px 3px rgba(0, 0, 0, 0.34), inset 0 1px 0 rgba(255, 255, 255, 0.08)',
    badgeLabel: 'CLI',
    displayTag: 'OpenCode',
  },
  aider: {
    key: 'aider',
    brandColor: '#14B014',
    softBg: 'rgba(20, 176, 20, 0.14)',
    borderTint: 'rgba(20, 176, 20, 0.34)',
    tileBg: '#042111',
    tileFg: '#1CFF88',
    tileBorder: 'rgba(28, 255, 136, 0.28)',
    tileShadow: '0 1px 3px rgba(0, 0, 0, 0.34), inset 0 1px 0 rgba(28, 255, 136, 0.14)',
    badgeLabel: 'CLI',
    displayTag: 'Aider',
  },
  antigravity: {
    key: 'antigravity',
    brandColor: '#4285F4',
    softBg: 'rgba(66, 133, 244, 0.14)',
    borderTint: 'rgba(66, 133, 244, 0.34)',
    tileBg: '#FFFFFF',
    tileFg: '#4285F4',
    tileBorder: 'rgba(15, 23, 42, 0.14)',
    tileShadow: '0 1px 3px rgba(15, 23, 42, 0.18)',
    badgeLabel: 'CLI',
    displayTag: 'Antigravity CLI',
  },
  grok: {
    key: 'grok',
    brandColor: '#71717A',
    softBg: 'rgba(113, 113, 122, 0.14)',
    borderTint: 'rgba(113, 113, 122, 0.34)',
    tileBg: '#09090B',
    tileFg: '#FFFFFF',
    tileBorder: 'rgba(255, 255, 255, 0.18)',
    tileShadow: '0 1px 3px rgba(0, 0, 0, 0.36), inset 0 1px 0 rgba(255, 255, 255, 0.10)',
    badgeLabel: 'CLI',
    displayTag: 'Grok CLI',
  },
  cursor: {
    key: 'cursor',
    brandColor: '#71717A',
    softBg: 'rgba(113, 113, 122, 0.14)',
    borderTint: 'rgba(113, 113, 122, 0.34)',
    tileBg: '#09090B',
    tileFg: '#FFFFFF',
    tileBorder: 'rgba(255, 255, 255, 0.18)',
    tileShadow: '0 1px 3px rgba(0, 0, 0, 0.36), inset 0 1px 0 rgba(255, 255, 255, 0.10)',
    badgeLabel: 'CLI',
    displayTag: 'Cursor CLI',
  },
  codebuddy: {
    key: 'codebuddy',
    brandColor: '#0052D9',
    softBg: 'rgba(0, 82, 217, 0.14)',
    borderTint: 'rgba(0, 82, 217, 0.34)',
    tileBg: '#0052D9',
    tileFg: '#FFFFFF',
    tileBorder: 'rgba(255, 255, 255, 0.16)',
    tileShadow: '0 1px 3px rgba(0, 0, 0, 0.24), inset 0 1px 0 rgba(255, 255, 255, 0.18)',
    badgeLabel: 'CLI',
    displayTag: 'CodeBuddy',
  },
  qwen: {
    key: 'qwen',
    brandColor: '#615CED',
    softBg: 'rgba(97, 92, 237, 0.14)',
    borderTint: 'rgba(97, 92, 237, 0.34)',
    tileBg: '#615CED',
    tileFg: '#FFFFFF',
    tileBorder: 'rgba(255, 255, 255, 0.16)',
    tileShadow: '0 1px 3px rgba(0, 0, 0, 0.24), inset 0 1px 0 rgba(255, 255, 255, 0.18)',
    badgeLabel: 'CLI',
    displayTag: 'Qwen Code',
  },
  kimi: {
    key: 'kimi',
    brandColor: '#71717A',
    softBg: 'rgba(113, 113, 122, 0.14)',
    borderTint: 'rgba(113, 113, 122, 0.34)',
    tileBg: '#0B0B0F',
    tileFg: '#FFFFFF',
    tileBorder: 'rgba(255, 255, 255, 0.18)',
    tileShadow: '0 1px 3px rgba(0, 0, 0, 0.36), inset 0 1px 0 rgba(255, 255, 255, 0.10)',
    badgeLabel: 'CLI',
    displayTag: 'Kimi Code CLI',
  },
  copilot: {
    key: 'copilot',
    brandColor: '#6E7681',
    softBg: 'rgba(110, 118, 129, 0.14)',
    borderTint: 'rgba(110, 118, 129, 0.34)',
    tileBg: '#161B22',
    tileFg: '#FFFFFF',
    tileBorder: 'rgba(255, 255, 255, 0.18)',
    tileShadow: '0 1px 3px rgba(0, 0, 0, 0.34), inset 0 1px 0 rgba(255, 255, 255, 0.10)',
    badgeLabel: 'CLI',
    displayTag: 'GitHub Copilot',
  },
  gemini: {
    key: 'gemini',
    brandColor: '#4285F4',
    softBg: 'rgba(66, 133, 244, 0.14)',
    borderTint: 'rgba(66, 133, 244, 0.34)',
    tileBg: '#FFFFFF',
    tileFg: '#4285F4',
    tileBorder: 'rgba(15, 23, 42, 0.14)',
    tileShadow: '0 1px 3px rgba(15, 23, 42, 0.18)',
    badgeLabel: 'API',
    displayTag: 'Gemini',
  },
  deepseek: {
    key: 'deepseek',
    brandColor: '#4D6BFE',
    softBg: 'rgba(77, 107, 254, 0.14)',
    borderTint: 'rgba(77, 107, 254, 0.34)',
    tileBg: '#4D6BFE',
    tileFg: '#FFFFFF',
    tileBorder: 'rgba(255, 255, 255, 0.16)',
    tileShadow: '0 1px 3px rgba(0, 0, 0, 0.24), inset 0 1px 0 rgba(255, 255, 255, 0.18)',
    badgeLabel: 'API',
    displayTag: 'DeepSeek',
  },
  goose: {
    key: 'goose',
    brandColor: '#18181B',
    softBg: 'rgba(24, 24, 27, 0.14)',
    borderTint: 'rgba(24, 24, 27, 0.34)',
    tileBg: '#0A0A0C',
    tileFg: '#FFFFFF',
    tileBorder: 'rgba(255, 255, 255, 0.18)',
    tileShadow: '0 1px 3px rgba(0, 0, 0, 0.34), inset 0 1px 0 rgba(255, 255, 255, 0.10)',
    badgeLabel: 'CLI',
    displayTag: 'Goose',
  },
  amp: {
    key: 'amp',
    brandColor: '#F34E3F',
    softBg: 'rgba(243, 78, 63, 0.14)',
    borderTint: 'rgba(243, 78, 63, 0.34)',
    tileBg: '#F34E3F',
    tileFg: '#FFFFFF',
    tileBorder: 'rgba(255, 255, 255, 0.16)',
    tileShadow: '0 1px 3px rgba(0, 0, 0, 0.24), inset 0 1px 0 rgba(255, 255, 255, 0.18)',
    badgeLabel: 'CLI',
    displayTag: 'Amp',
  },
  droid: {
    key: 'droid',
    brandColor: '#EF6F2E',
    softBg: 'rgba(239, 111, 46, 0.14)',
    borderTint: 'rgba(239, 111, 46, 0.34)',
    tileBg: '#EF6F2E',
    tileFg: '#FFFFFF',
    tileBorder: 'rgba(255, 255, 255, 0.16)',
    tileShadow: '0 1px 3px rgba(0, 0, 0, 0.24), inset 0 1px 0 rgba(255, 255, 255, 0.18)',
    badgeLabel: 'CLI',
    displayTag: 'Factory Droid',
  },
  kiro: {
    key: 'kiro',
    brandColor: '#790ECB',
    softBg: 'rgba(121, 14, 203, 0.14)',
    borderTint: 'rgba(121, 14, 203, 0.34)',
    tileBg: '#790ECB',
    tileFg: '#FFFFFF',
    tileBorder: 'rgba(255, 255, 255, 0.16)',
    tileShadow: '0 1px 3px rgba(0, 0, 0, 0.26), inset 0 1px 0 rgba(255, 255, 255, 0.18)',
    badgeLabel: 'CLI',
    displayTag: 'Kiro CLI',
  },
  cline: {
    key: 'cline',
    brandColor: '#3B82F6',
    softBg: 'rgba(59, 130, 246, 0.14)',
    borderTint: 'rgba(59, 130, 246, 0.34)',
    tileBg: '#0B0F19',
    tileFg: '#FFFFFF',
    tileBorder: 'rgba(255, 255, 255, 0.18)',
    tileShadow: '0 1px 3px rgba(0, 0, 0, 0.34), inset 0 1px 0 rgba(255, 255, 255, 0.10)',
    badgeLabel: 'CLI',
    displayTag: 'Cline CLI',
  },
  kilo: {
    key: 'kilo',
    brandColor: '#EAB308',
    softBg: 'rgba(234, 179, 8, 0.16)',
    borderTint: 'rgba(234, 179, 8, 0.36)',
    tileBg: '#F5D90A',
    tileFg: '#111111',
    tileBorder: 'rgba(17, 17, 17, 0.14)',
    tileShadow: '0 1px 3px rgba(0, 0, 0, 0.22), inset 0 1px 0 rgba(255, 255, 255, 0.32)',
    badgeLabel: 'CLI',
    displayTag: 'Kilo Code',
  },
  vibe: {
    key: 'vibe',
    brandColor: '#FA500F',
    softBg: 'rgba(250, 80, 15, 0.14)',
    borderTint: 'rgba(250, 80, 15, 0.34)',
    tileBg: '#121214',
    tileFg: '#FFFFFF',
    tileBorder: 'rgba(255, 255, 255, 0.16)',
    tileShadow: '0 1px 3px rgba(0, 0, 0, 0.34), inset 0 1px 0 rgba(255, 255, 255, 0.08)',
    badgeLabel: 'CLI',
    displayTag: 'Mistral Vibe',
  },
  auggie: {
    key: 'auggie',
    brandColor: '#10D589',
    softBg: 'rgba(16, 213, 137, 0.14)',
    borderTint: 'rgba(16, 213, 137, 0.34)',
    tileBg: '#0B1215',
    tileFg: '#10D589',
    tileBorder: 'rgba(16, 213, 137, 0.28)',
    tileShadow: '0 1px 3px rgba(0, 0, 0, 0.34), inset 0 1px 0 rgba(16, 213, 137, 0.14)',
    badgeLabel: 'CLI',
    displayTag: 'Auggie CLI',
  },
  continue: {
    key: 'continue',
    brandColor: '#6366F1',
    softBg: 'rgba(99, 102, 241, 0.14)',
    borderTint: 'rgba(99, 102, 241, 0.34)',
    tileBg: '#111827',
    tileFg: '#FFFFFF',
    tileBorder: 'rgba(255, 255, 255, 0.18)',
    tileShadow: '0 1px 3px rgba(0, 0, 0, 0.34), inset 0 1px 0 rgba(255, 255, 255, 0.10)',
    badgeLabel: 'CLI',
    displayTag: 'Continue CLI',
  },
  crush: {
    key: 'crush',
    brandColor: '#FF5F87',
    softBg: 'rgba(255, 95, 135, 0.14)',
    borderTint: 'rgba(255, 95, 135, 0.34)',
    tileBg: '#1A1025',
    tileFg: '#FF5F87',
    tileBorder: 'rgba(255, 95, 135, 0.28)',
    tileShadow: '0 1px 3px rgba(0, 0, 0, 0.36), inset 0 1px 0 rgba(255, 95, 135, 0.16)',
    badgeLabel: 'CLI',
    displayTag: 'Crush',
  },
  openhands: {
    key: 'openhands',
    brandColor: '#F5B73B',
    softBg: 'rgba(245, 183, 59, 0.14)',
    borderTint: 'rgba(245, 183, 59, 0.34)',
    tileBg: '#18181B',
    tileFg: '#F5B73B',
    tileBorder: 'rgba(245, 183, 59, 0.28)',
    tileShadow: '0 1px 3px rgba(0, 0, 0, 0.34), inset 0 1px 0 rgba(245, 183, 59, 0.14)',
    badgeLabel: 'CLI',
    displayTag: 'OpenHands',
  },
  rovodev: {
    key: 'rovodev',
    brandColor: '#0052CC',
    softBg: 'rgba(0, 82, 204, 0.14)',
    borderTint: 'rgba(0, 82, 204, 0.34)',
    tileBg: '#FFFFFF',
    tileFg: '#0052CC',
    tileBorder: 'rgba(15, 23, 42, 0.14)',
    tileShadow: '0 1px 3px rgba(15, 23, 42, 0.18)',
    badgeLabel: 'CLI',
    displayTag: 'Rovo Dev',
  },
  api: {
    key: 'api',
    brandColor: '#6366F1',
    softBg: 'rgba(99, 102, 241, 0.14)',
    borderTint: 'rgba(99, 102, 241, 0.34)',
    tileBg: '#1E293B',
    tileFg: '#F8FAFC',
    tileBorder: 'rgba(148, 163, 184, 0.24)',
    tileShadow: '0 1px 3px rgba(0, 0, 0, 0.28)',
    badgeLabel: 'API',
    displayTag: 'API Model',
  },
};

/**
 * 根据智能体标识或名称与类型，解析对应的品牌色彩与图标主题
 */
export function getCliTheme(agentIdOrName?: string | null, kind?: 'cli' | 'api'): CliThemeMeta {
  const token = (agentIdOrName || '').toLowerCase();
  if (token.includes('claude')) return CLI_THEME_MAP.claude;
  if (token.includes('codex')) return CLI_THEME_MAP.codex;
  if (token.includes('opencode') || token.includes('open-code')) return CLI_THEME_MAP.opencode;
  if (token.includes('aider')) return CLI_THEME_MAP.aider;
  if (token.includes('antigravity') || token === 'agy' || token.includes('反重力')) {
    return CLI_THEME_MAP.antigravity;
  }
  if (token.includes('grok') || token.includes('gork')) return CLI_THEME_MAP.grok;
  if (token.includes('cursor')) {
    return kind === 'api'
      ? { ...CLI_THEME_MAP.cursor, badgeLabel: 'API' }
      : CLI_THEME_MAP.cursor;
  }
  if (
    token.includes('codebuddy') ||
    token.includes('workbuddy') ||
    token === 'cbc'
  ) {
    return CLI_THEME_MAP.codebuddy;
  }
  if (
    token.includes('qwen') ||
    token.includes('tongyi') ||
    token.includes('dashscope') ||
    token.includes('千问')
  ) {
    return kind === 'api'
      ? { ...CLI_THEME_MAP.qwen, badgeLabel: 'API', displayTag: 'Qwen' }
      : CLI_THEME_MAP.qwen;
  }
  if (token.includes('kimi') || token.includes('moonshot')) {
    return kind === 'api'
      ? { ...CLI_THEME_MAP.kimi, badgeLabel: 'API', displayTag: 'Kimi' }
      : CLI_THEME_MAP.kimi;
  }
  if (token.includes('copilot')) {
    return kind === 'api'
      ? { ...CLI_THEME_MAP.copilot, badgeLabel: 'API' }
      : CLI_THEME_MAP.copilot;
  }
  if (token.includes('openai') || token.includes('gpt')) {
    return kind === 'api'
      ? { ...CLI_THEME_MAP.codex, badgeLabel: 'API', displayTag: 'OpenAI' }
      : CLI_THEME_MAP.codex;
  }
  if (token.includes('gemini')) {
    return kind === 'cli'
      ? { ...CLI_THEME_MAP.gemini, badgeLabel: 'CLI' }
      : CLI_THEME_MAP.gemini;
  }
  if (token.includes('deepseek')) {
    return kind === 'cli'
      ? { ...CLI_THEME_MAP.deepseek, badgeLabel: 'CLI' }
      : CLI_THEME_MAP.deepseek;
  }
  if (token.includes('goose')) return CLI_THEME_MAP.goose;
  if (token === 'amp' || token.includes('ampcode')) return CLI_THEME_MAP.amp;
  if (token.includes('droid') || token.includes('factory')) return CLI_THEME_MAP.droid;
  if (token.includes('kiro')) return CLI_THEME_MAP.kiro;
  if (token.includes('cline')) return CLI_THEME_MAP.cline;
  if (token.includes('kilo')) return CLI_THEME_MAP.kilo;
  if (token.includes('vibe') || token.includes('mistral')) return CLI_THEME_MAP.vibe;
  if (token.includes('auggie') || token.includes('augment')) return CLI_THEME_MAP.auggie;
  if (token.includes('continue') || token === 'cn') return CLI_THEME_MAP.continue;
  if (token.includes('crush') || token.includes('charmland')) return CLI_THEME_MAP.crush;
  if (token.includes('openhands') || token.includes('opendevin')) return CLI_THEME_MAP.openhands;
  if (token.includes('rovodev') || token.includes('rovo') || token === 'acli') {
    return CLI_THEME_MAP.rovodev;
  }
  if (kind === 'api') return CLI_THEME_MAP.api;
  if (kind === 'cli') {
    return {
      ...CLI_THEME_MAP.api,
      badgeLabel: 'CLI',
      displayTag: 'CLI',
    };
  }
  return CLI_THEME_MAP.api;
}

/**
 * 一个成员按什么认品牌：编号认得出就按编号（和名单一样），认不出再看名字。
 * 两个不能拼成一串去认：有的工具（Amp）要整个相等才算，拼起来就成了没有品牌的。
 */
export function brandNameOf(id: string, name: string): string {
  const known = (token: string) => getCliTheme(token).key !== 'api';
  return !known(id) && known(name) ? name : id;
}

/**
 * 生成原生 App Icon 瓷砖容器样式
 */
export function getCliTileStyle(
  theme: CliThemeMeta,
  options?: { isSupervisor?: boolean; supervisorGapBg?: string },
): React.CSSProperties {
  // 主控身份已由皇冠角标表达，这里不再叠加金色外环
  void options;
  const baseShadow = theme.tileShadow;
  return {
    backgroundColor: theme.tileBg,
    border: `1px solid ${theme.tileBorder}`,
    boxShadow: baseShadow,
  };
}

export interface CliBrandIconProps {
  agentIdOrName?: string | null;
  kind?: 'cli' | 'api';
  className?: string;
  size?: number;
  color?: string;
  /** 是否渲染在官方实色 App Icon 瓷砖底板上 */
  onTile?: boolean;
}

/**
 * 定制 CLI / API 品牌 SVG 图标（不使用 emoji）
 */
export const CliBrandIcon: React.FC<CliBrandIconProps> = ({
  agentIdOrName,
  kind,
  className = '',
  size = 14,
  color,
  onTile = false,
}) => {
  const rawId = React.useId();
  const gradId = `cli-grad-${rawId.replace(/[^a-zA-Z0-9_-]/g, '')}`;
  const theme = getCliTheme(agentIdOrName, kind);

  if (theme.key === 'claude') {
    // Claude Code：Anthropic Claude 官方非对称 12 芒星品牌矢量 Logo
    const fillColor = color ?? (onTile ? theme.tileFg : theme.brandColor);
    return (
      <svg
        width={size}
        height={size}
        viewBox="0 0 24 24"
        fill="none"
        aria-hidden="true"
        className={className}
      >
        <path
          fill={fillColor}
          d="m4.714 15.956l4.718-2.648l.079-.23l-.08-.128h-.23l-.79-.048l-2.695-.073l-2.337-.097l-2.265-.122l-.57-.121l-.535-.704l.055-.353l.48-.321l.685.06l1.518.104l2.277.157l1.651.098l2.447.255h.389l.054-.158l-.133-.097l-.103-.098l-2.356-1.596l-2.55-1.688l-1.336-.972l-.722-.491L2 6.223l-.158-1.008l.656-.722l.88.06l.224.061l.893.686l1.906 1.476l2.49 1.833l.364.304l.146-.104l.018-.072l-.164-.274l-1.354-2.446l-1.445-2.49l-.644-1.032l-.17-.619a3 3 0 0 1-.103-.729L6.287.133L6.7 0l.995.134l.42.364l.619 1.415L9.735 4.14l1.555 3.03l.455.898l.243.832l.09.255h.159V9.01l.127-1.706l.237-2.095l.23-2.695l.08-.76l.376-.91l.747-.492l.583.28l.48.685l-.067.444l-.286 1.851l-.558 2.903l-.365 1.942h.213l.243-.242l.983-1.306l1.652-2.064l.728-.82l.85-.904l.547-.431h1.032l.759 1.129l-.34 1.166l-1.063 1.347l-.88 1.142l-1.263 1.7l-.79 1.36l.074.11l.188-.02l2.853-.606l1.542-.28l1.84-.315l.832.388l.09.395l-.327.807l-1.967.486l-2.307.462l-3.436.813l-.043.03l.049.061l1.548.146l.662.036h1.62l3.018.225l.79.522l.473.638l-.08.485l-1.213.62l-1.64-.389l-3.825-.91l-1.31-.329h-.183v.11l1.093 1.068l2.003 1.81l2.508 2.33l.127.578l-.321.455l-.34-.049l-2.204-1.657l-.85-.747l-1.925-1.62h-.127v.17l.443.649l2.343 3.521l.122 1.08l-.17.353l-.607.213l-.668-.122l-1.372-1.924l-1.415-2.168l-1.141-1.943l-.14.08l-.674 7.254l-.316.37l-.728.28l-.607-.461l-.322-.747l.322-1.476l.388-1.924l.316-1.53l.285-1.9l.17-.632l-.012-.042l-.14.018l-1.432 1.967l-2.18 2.945l-1.724 1.845l-.413.164l-.716-.37l.066-.662l.401-.589l2.386-3.036l1.439-1.882l.929-1.086l-.006-.158h-.055L4.138 18.56l-1.13.146l-.485-.456l.06-.746l.231-.243l1.907-1.312Z"
        />
      </svg>
    );
  }

  if (theme.key === 'codex') {
    // Codex CLI / OpenAI：官方六瓣交织花结（白底纯黑，行内自适应黑白）
    const fillColor = color ?? (onTile ? theme.tileFg : 'var(--ao-text-primary)');
    return (
      <svg
        width={size}
        height={size}
        viewBox="0 0 24 24"
        fill="none"
        aria-hidden="true"
        className={className}
      >
        <path
          fill={fillColor}
          d="M22.282 9.821a6 6 0 0 0-.516-4.91a6.05 6.05 0 0 0-6.51-2.9A6.065 6.065 0 0 0 4.981 4.18a6 6 0 0 0-3.998 2.9a6.05 6.05 0 0 0 .743 7.097a5.98 5.98 0 0 0 .51 4.911a6.05 6.05 0 0 0 6.515 2.9A6 6 0 0 0 13.26 24a6.06 6.06 0 0 0 5.772-4.206a6 6 0 0 0 3.997-2.9a6.06 6.06 0 0 0-.747-7.073M13.26 22.43a4.48 4.48 0 0 1-2.876-1.04l.141-.081l4.779-2.758a.8.8 0 0 0 .392-.681v-6.737l2.02 1.168a.07.07 0 0 1 .038.052v5.583a4.504 4.504 0 0 1-4.494 4.494M3.6 18.304a4.47 4.47 0 0 1-.535-3.014l.142.085l4.783 2.759a.77.77 0 0 0 .78 0l5.843-3.369v2.332a.08.08 0 0 1-.033.062L9.74 19.95a4.5 4.5 0 0 1-6.14-1.646M2.34 7.896a4.5 4.5 0 0 1 2.366-1.973V11.6a.77.77 0 0 0 .388.677l5.815 3.354l-2.02 1.168a.08.08 0 0 1-.071 0l-4.83-2.786A4.504 4.504 0 0 1 2.34 7.872zm16.597 3.855l-5.833-3.387L15.119 7.2a.08.08 0 0 1 .071 0l4.83 2.791a4.494 4.494 0 0 1-.676 8.105v-5.678a.79.79 0 0 0-.407-.667m2.01-3.023l-.141-.085l-4.774-2.782a.78.78 0 0 0-.785 0L9.409 9.23V6.897a.07.07 0 0 1 .028-.061l4.83-2.787a4.5 4.5 0 0 1 6.68 4.66zm-12.64 4.135l-2.02-1.164a.08.08 0 0 1-.038-.057V6.075a4.5 4.5 0 0 1 7.375-3.453l-.142.08L8.704 5.46a.8.8 0 0 0-.393.681zm1.097-2.365l2.602-1.5l2.607 1.5v2.999l-2.597 1.5l-2.607-1.5Z"
        />
      </svg>
    );
  }

  if (theme.key === 'opencode') {
    // OpenCode：官方双层嵌套几何方框品牌 Logo（炭黑底暖白外框 + 暖灰内块）
    const outerFill = color ?? (onTile ? '#FDFCFC' : 'var(--ao-text-primary)');
    const innerFill = color ?? (onTile ? '#6E6B6B' : 'var(--ao-text-primary)');
    return (
      <svg
        width={size}
        height={size}
        viewBox="0 0 240 300"
        fill="none"
        aria-hidden="true"
        className={className}
      >
        <path
          d="M180 240H60V120H180V240Z"
          fill={innerFill}
          opacity={onTile || color ? undefined : 0.36}
        />
        <path
          d="M180 60H60V240H180V60ZM240 300H0V0H240V300Z"
          fill={outerFill}
          fillRule="evenodd"
          clipRule="evenodd"
        />
      </svg>
    );
  }

  if (theme.key === 'aider') {
    // Aider：官方 aider.chat 原版 CRT 荧光像素风小写 'a'（GlassTTYVT220 点阵轮廓）
    const fillColor = color ?? (onTile ? theme.tileFg : theme.brandColor);
    return (
      <svg
        width={size}
        height={size}
        viewBox="0 0 24 24"
        fill="none"
        aria-hidden="true"
        className={className}
        style={
          onTile && !color
            ? { filter: 'drop-shadow(0 0 2px rgba(28, 255, 136, 0.55))' }
            : undefined
        }
      >
        <g fill={fillColor}>
          {/* 顶横 */}
          <rect x="5.6" y="2.5" width="9.6" height="3.8" />
          {/* 右竖 */}
          <rect x="15.2" y="6.3" width="3.2" height="11.4" />
          {/* 中横 */}
          <rect x="5.6" y="10.1" width="9.6" height="3.8" />
          {/* 左腹 */}
          <rect x="2.4" y="13.9" width="3.2" height="3.8" />
          {/* 底横 */}
          <rect x="5.6" y="17.7" width="9.6" height="3.8" />
          {/* 右下点阵脚 */}
          <rect x="18.4" y="17.7" width="3.2" height="3.8" />
        </g>
      </svg>
    );
  }

  if (theme.key === 'antigravity') {
    // Antigravity CLI：Google Antigravity 官方悬浮弧拱（Google 四色渐变）
    return (
      <svg
        width={size}
        height={size}
        viewBox="0 0 24 24"
        fill="none"
        aria-hidden="true"
        className={className}
      >
        {!color && (
          <defs>
            <linearGradient id={gradId} x1="10%" y1="18%" x2="90%" y2="85%">
              <stop offset="0%" stopColor="#4285F4" />
              <stop offset="35%" stopColor="#EA4335" />
              <stop offset="68%" stopColor="#FBBC05" />
              <stop offset="100%" stopColor="#34A853" />
            </linearGradient>
          </defs>
        )}
        <path
          fill={color ?? `url(#${gradId})`}
          d="M19.94 20.59c1.09.82 2.73.27 1.23-1.23C16.67 15 17.62 3 12.03 3S7.39 15 2.89 19.36c-1.64 1.64.14 2.05 1.23 1.23c4.23-2.86 3.95-7.91 7.91-7.91s3.68 5.05 7.91 7.91"
        />
      </svg>
    );
  }

  if (theme.key === 'grok') {
    // Grok CLI：xAI Grok 官方标志性黑洞斜切矢量 Logo（纯黑底纯白）
    const fillColor = color ?? (onTile ? theme.tileFg : 'var(--ao-text-primary)');
    return (
      <svg
        width={size}
        height={size}
        viewBox="0 0 256 246"
        fill="none"
        aria-hidden="true"
        className={className}
      >
        <path
          fill={fillColor}
          d="M63.83 56.843c27.469-27.48 67.635-34.865 101.712-21.87l2.314.917c7.645 2.844 14.309 6.89 19.507 10.651l-28.857 13.342c-26.869-11.286-57.649-3.609-76.435 15.2-25.405 25.414-30.539 69.484-.764 97.96L0 245.764c4.296-5.923 9.457-11.573 14.75-17.178l5.815-6.13 2.608-2.774c15.53-16.655 28.81-33.77 20.496-56.709l-.766-1.98c-14.592-35.497-6.094-77.096 20.928-104.15m156.956-21.587L256 0l-10.128 14.069c-21.094 29.716-30.456 48.424-21.11 88.659l-.065-.065c7.23 30.728-.503 64.803-25.472 89.802-31.478 31.538-81.852 38.558-123.336 10.17l28.923-13.407c26.476 10.41 55.442 5.839 76.26-15.003 20.818-20.844 25.493-51.2 15.03-76.462-1.989-4.79-7.952-5.992-12.125-2.909L98.87 157.755 220.786 35.147z"
        />
      </svg>
    );
  }

  if (theme.key === 'cursor') {
    // Cursor：纯黑底 + 官方立体切面棱镜光标几何标
    const fillColor = color ?? (onTile ? theme.tileFg : 'var(--ao-text-primary)');
    return (
      <svg
        width={size}
        height={size}
        viewBox="0 0 24 24"
        fill="none"
        aria-hidden="true"
        className={className}
      >
        <path
          fill={fillColor}
          fillOpacity="0.28"
          d="M12 2L21 7V17L12 22L3 17V7L12 2Z"
        />
        <path
          fill={fillColor}
          d="M12 2L21 7L12 12L3 7L12 2ZM12 12L21 7V17L12 22V12Z"
        />
      </svg>
    );
  }

  if (theme.key === 'codebuddy') {
    // CodeBuddy / WorkBuddy：腾讯蓝底 + 菱形代码伙伴徽标
    const strokeColor = color ?? (onTile ? theme.tileFg : theme.brandColor);
    return (
      <svg
        width={size}
        height={size}
        viewBox="0 0 24 24"
        fill="none"
        aria-hidden="true"
        className={className}
      >
        <path
          d="M8.5 7L3.5 12L8.5 17M15.5 7L20.5 12L15.5 17"
          stroke={strokeColor}
          strokeWidth="2.3"
          strokeLinecap="round"
          strokeLinejoin="round"
        />
        <circle cx="12" cy="12" r="2.2" fill={strokeColor} />
      </svg>
    );
  }

  if (theme.key === 'qwen') {
    // Qwen Code：通义紫蓝底 + 官方六角星花轮廓
    const fillColor = color ?? (onTile ? theme.tileFg : theme.brandColor);
    return (
      <svg
        width={size}
        height={size}
        viewBox="0 0 24 24"
        fill="none"
        aria-hidden="true"
        className={className}
      >
        <path
          fill={fillColor}
          fillRule="evenodd"
          clipRule="evenodd"
          d="M12 2.2L15.1 7.6L21.3 7.6L18.2 12.9L21.3 18.2L15.1 18.2L12 21.8L8.9 18.2L2.7 18.2L5.8 12.9L2.7 7.6L8.9 7.6L12 2.2ZM12 7.8L15.6 14L8.4 14L12 7.8Z"
        />
      </svg>
    );
  }

  if (theme.key === 'kimi') {
    // Kimi Code CLI：纯黑底 + 几何 K 字与右上轨道星点
    const strokeColor = color ?? (onTile ? theme.tileFg : 'var(--ao-text-primary)');
    return (
      <svg
        width={size}
        height={size}
        viewBox="0 0 24 24"
        fill="none"
        aria-hidden="true"
        className={className}
      >
        <path
          d="M6.2 4.8V19.2M15.4 6.2L8.2 12L16.2 19.2"
          stroke={strokeColor}
          strokeWidth="2.6"
          strokeLinecap="round"
          strokeLinejoin="round"
        />
        <circle cx="18.2" cy="5.6" r="1.9" fill={strokeColor} />
      </svg>
    );
  }

  if (theme.key === 'copilot') {
    // GitHub Copilot：墨黑底 + 标志性护目镜双目轮廓
    const strokeColor = color ?? (onTile ? theme.tileFg : 'var(--ao-text-primary)');
    return (
      <svg
        width={size}
        height={size}
        viewBox="0 0 24 24"
        fill="none"
        aria-hidden="true"
        className={className}
      >
        <path
          d="M4.5 11.5C4.5 7.4 7.8 4.8 12 4.8C16.2 4.8 19.5 7.4 19.5 11.5V16.2C19.5 17.6 18.2 18.6 16.8 18.6H7.2C5.8 18.6 4.5 17.6 4.5 16.2V11.5Z"
          stroke={strokeColor}
          strokeWidth="2"
          strokeLinejoin="round"
        />
        <path
          d="M2.5 12.2H4.5M19.5 12.2H21.5M9.3 11.2V14.2M14.7 11.2V14.2"
          stroke={strokeColor}
          strokeWidth="2.2"
          strokeLinecap="round"
        />
      </svg>
    );
  }

  if (theme.key === 'gemini') {
    // Google Gemini：标志性平滑四角星三色渐变
    return (
      <svg
        width={size}
        height={size}
        viewBox="0 0 24 24"
        fill="none"
        aria-hidden="true"
        className={className}
      >
        {!color && (
          <defs>
            <linearGradient id={gradId} x1="0%" y1="0%" x2="100%" y2="100%">
              <stop offset="0%" stopColor="#4285F4" />
              <stop offset="52%" stopColor="#9B72CB" />
              <stop offset="100%" stopColor="#D96570" />
            </linearGradient>
          </defs>
        )}
        <path
          fill={color ?? `url(#${gradId})`}
          d="M12 2C12.4 7.5 16.5 11.6 22 12C16.5 12.4 12.4 16.5 12 22C11.6 16.5 7.5 12.4 2 12C7.5 11.6 11.6 7.5 12 2Z"
        />
      </svg>
    );
  }

  if (theme.key === 'deepseek') {
    // DeepSeek：钴蓝品牌徽标（极简鲸背跃动轮廓）
    const fillColor = color ?? (onTile ? theme.tileFg : theme.brandColor);
    return (
      <svg
        width={size}
        height={size}
        viewBox="0 0 24 24"
        fill="none"
        aria-hidden="true"
        className={className}
      >
        <path
          fill={fillColor}
          d="M18.65 5.45c.88-.55 1.98-.12 2.25.88c.28 1.04-.31 2.13-1.36 2.38c-.47.11-.91.38-1.15.8c-.44 2.4-1.36 4.7-3.04 6.53C13.38 18.2 10.6 19.2 7.6 18.92c-2.54-.23-4.64-1.7-5.32-3.98c-.44-1.46-.14-3.11.79-4.3c.72-.93 1.88-1.48 3.09-1.43c.97.04 1.84.56 2.35 1.38c.32.51.84.82 1.44.82c.98 0 1.72-.9 1.56-1.88c-.21-1.26-.88-2.37-1.91-3.12c2.16-.87 4.6-.72 6.55.44c.78.47 1.46 1.08 1.99 1.81c.13-.91.69-1.72 1.51-2.21ZM7.45 12.8a1.15 1.15 0 1 0 0 2.3a1.15 1.15 0 0 0 0-2.3Z"
        />
      </svg>
    );
  }

  if (theme.key === 'goose') {
    // Goose (Block)：纯黑底 + 极简几何展翼鹅首轮廓
    const fillColor = color ?? (onTile ? theme.tileFg : 'var(--ao-text-primary)');
    return (
      <svg
        width={size}
        height={size}
        viewBox="0 0 24 24"
        fill="none"
        aria-hidden="true"
        className={className}
      >
        <path
          fill={fillColor}
          d="M17.2 4.2c-2.2 0-3.9 1.4-4.5 3.4l-1.4 4.7c-.4 1.3-1.6 2.2-3 2.2H4.2c-.5 0-.8.5-.5.9c1.5 2.4 4.2 4 7.3 4c4.3 0 7.8-3.2 8.2-7.4l.4-3.6h1.6c.4 0 .7-.4.5-.8l-.9-1.7c-.7-1.1-2-1.7-3.6-1.7Zm-1.1 3.1a1 1 0 1 1 0 2a1 1 0 0 1 0-2Z"
        />
      </svg>
    );
  }

  if (theme.key === 'amp') {
    // Amp (Sourcegraph)：朱红底 + 官方闪电脉冲 A 几何标
    const fillColor = color ?? (onTile ? theme.tileFg : theme.brandColor);
    return (
      <svg
        width={size}
        height={size}
        viewBox="0 0 24 24"
        fill="none"
        aria-hidden="true"
        className={className}
      >
        <path
          fill={fillColor}
          d="M13.2 2.5L4.5 14h6.1l-1.8 7.5L19.5 10h-6.1l-.2-7.5Z"
        />
      </svg>
    );
  }

  if (theme.key === 'droid') {
    // Factory Droid：活力橙底 + 官方机械六边形同心核心标
    const fillColor = color ?? (onTile ? theme.tileFg : theme.brandColor);
    return (
      <svg
        width={size}
        height={size}
        viewBox="0 0 24 24"
        fill="none"
        aria-hidden="true"
        className={className}
      >
        <path
          fill={fillColor}
          fillRule="evenodd"
          clipRule="evenodd"
          d="M12 2.2L20.5 7.1v9.8L12 21.8L3.5 16.9V7.1L12 2.2Zm0 3.4L6.5 8.8v6.4l5.5 3.2l5.5-3.2V8.8L12 5.6Zm0 3.4a3 3 0 1 1 0 6a3 3 0 0 1 0-6Z"
        />
      </svg>
    );
  }

  if (theme.key === 'kiro') {
    // Kiro CLI (AWS)：电光紫底 + 官方精灵幽灵轮廓标
    const fillColor = color ?? (onTile ? theme.tileFg : theme.brandColor);
    return (
      <svg
        width={size}
        height={size}
        viewBox="0 0 24 24"
        fill="none"
        aria-hidden="true"
        className={className}
      >
        <path
          fill={fillColor}
          fillRule="evenodd"
          clipRule="evenodd"
          d="M12 2.5c-4.4 0-7.6 3.3-7.6 7.8v8.4c0 .8.9 1.3 1.6.8l2.2-1.6l2.3 1.7c.5.4 1.1.4 1.6 0l1.9-1.4l1.9 1.4c.5.4 1.1.4 1.6 0l1.6-1.2c.3-.2.5-.6.5-1v-7.1c0-4.5-3.2-7.8-7.6-7.8Zm-2.5 6.8a1.35 1.35 0 1 1 0 2.7a1.35 1.35 0 0 1 0-2.7Zm5 0a1.35 1.35 0 1 1 0 2.7a1.35 1.35 0 0 1 0-2.7Z"
        />
      </svg>
    );
  }

  if (theme.key === 'cline') {
    // Cline CLI：深空黑底 + 官方极简机器人双目天线轮廓标
    const strokeColor = color ?? (onTile ? theme.tileFg : 'var(--ao-text-primary)');
    return (
      <svg
        width={size}
        height={size}
        viewBox="0 0 24 24"
        fill="none"
        aria-hidden="true"
        className={className}
      >
        <path
          d="M12 3.2V6.2M5.2 9.2C5.2 7.5 6.5 6.2 8.2 6.2H15.8C17.5 6.2 18.8 7.5 18.8 9.2V16.2C18.8 17.9 17.5 19.2 15.8 19.2H8.2C6.5 19.2 5.2 17.9 5.2 16.2V9.2Z"
          stroke={strokeColor}
          strokeWidth="2"
          strokeLinecap="round"
          strokeLinejoin="round"
        />
        <circle cx="9.4" cy="12.6" r="1.4" fill={strokeColor} />
        <circle cx="14.6" cy="12.6" r="1.4" fill={strokeColor} />
      </svg>
    );
  }

  if (theme.key === 'kilo') {
    // Kilo Code CLI：亮黄底 + 官方纯黑几何 K 块标
    const fillColor = color ?? (onTile ? theme.tileFg : theme.brandColor);
    return (
      <svg
        width={size}
        height={size}
        viewBox="0 0 24 24"
        fill="none"
        aria-hidden="true"
        className={className}
      >
        <path
          fill={fillColor}
          d="M5 4h3.8v6.8L15.2 4h4.6l-6.6 7.4L20 20h-4.7l-4.9-6.2l-1.6 1.7V20H5V4Z"
        />
      </svg>
    );
  }

  if (theme.key === 'vibe') {
    // Mistral Vibe：官方经典五阶暖色像素矩阵 M 标
    return (
      <svg
        width={size}
        height={size}
        viewBox="0 0 24 24"
        fill="none"
        aria-hidden="true"
        className={className}
      >
        <rect x="3" y="4" width="3.6" height="3.2" fill={color ?? '#FFD800'} />
        <rect x="17.4" y="4" width="3.6" height="3.2" fill={color ?? '#FFD800'} />
        <rect x="3" y="7.2" width="7.2" height="3.2" fill={color ?? '#FFAF00'} />
        <rect x="13.8" y="7.2" width="7.2" height="3.2" fill={color ?? '#FFAF00'} />
        <rect x="3" y="10.4" width="18" height="3.2" fill={color ?? '#FF8205'} />
        <rect x="3" y="13.6" width="3.6" height="3.2" fill={color ?? '#FA500F'} />
        <rect x="10.2" y="13.6" width="3.6" height="3.2" fill={color ?? '#FA500F'} />
        <rect x="17.4" y="13.6" width="3.6" height="3.2" fill={color ?? '#FA500F'} />
        <rect x="3" y="16.8" width="5.4" height="3.2" fill={color ?? '#E10500'} />
        <rect x="15.6" y="16.8" width="5.4" height="3.2" fill={color ?? '#E10500'} />
      </svg>
    );
  }

  if (theme.key === 'auggie') {
    // Auggie CLI (Augment Code)：墨绿底 + 官方翠绿折角 A 几何标
    const fillColor = color ?? (onTile ? theme.tileFg : theme.brandColor);
    return (
      <svg
        width={size}
        height={size}
        viewBox="0 0 24 24"
        fill="none"
        aria-hidden="true"
        className={className}
      >
        <path
          fill={fillColor}
          d="M12 3L3.5 19.5h3.8l2-4.1h5.4l2 4.1h3.8L12 3Zm0 6.4l1.7 3.5h-3.4L12 9.4Z"
        />
      </svg>
    );
  }

  if (theme.key === 'continue') {
    // Continue CLI：深灰黑底 + 官方双折角前进箭头 >> 标
    const strokeColor = color ?? (onTile ? theme.tileFg : 'var(--ao-text-primary)');
    return (
      <svg
        width={size}
        height={size}
        viewBox="0 0 24 24"
        fill="none"
        aria-hidden="true"
        className={className}
      >
        <path
          d="M5.5 6.5L11 12L5.5 17.5M12.5 6.5L18 12L12.5 17.5"
          stroke={strokeColor}
          strokeWidth="2.5"
          strokeLinecap="round"
          strokeLinejoin="round"
        />
      </svg>
    );
  }

  if (theme.key === 'crush') {
    // Crush (Charmbracelet)：暗紫底 + 霓虹粉紫渐变几何菱晶标
    return (
      <svg
        width={size}
        height={size}
        viewBox="0 0 24 24"
        fill="none"
        aria-hidden="true"
        className={className}
      >
        {!color && (
          <defs>
            <linearGradient id={gradId} x1="0%" y1="0%" x2="100%" y2="100%">
              <stop offset="0%" stopColor="#FF5F87" />
              <stop offset="100%" stopColor="#A855F7" />
            </linearGradient>
          </defs>
        )}
        <path
          fill={color ?? `url(#${gradId})`}
          d="M12 2.2L20.8 12L12 21.8L3.2 12L12 2.2Zm0 4.4L7.4 12L12 17.4L16.6 12L12 6.6Z"
          fillRule="evenodd"
          clipRule="evenodd"
        />
      </svg>
    );
  }

  if (theme.key === 'openhands') {
    // OpenHands CLI：炭黑底 + 官方琥珀金双环掌托标
    const strokeColor = color ?? (onTile ? theme.tileFg : theme.brandColor);
    return (
      <svg
        width={size}
        height={size}
        viewBox="0 0 24 24"
        fill="none"
        aria-hidden="true"
        className={className}
      >
        <path
          d="M6.5 13.5V8.8a1.3 1.3 0 0 1 2.6 0v3.2M9.1 12V6.8a1.3 1.3 0 0 1 2.6 0v5.2m0-4.2a1.3 1.3 0 0 1 2.6 0v4.2m0-2.7a1.3 1.3 0 0 1 2.6 0v4.8c0 3.2-2.3 5.7-5.5 5.7c-2.8 0-4.9-1.9-5.6-4.5l-.8-2.8a1.2 1.2 0 0 1 1.5-1.5"
          stroke={strokeColor}
          strokeWidth="1.9"
          strokeLinecap="round"
          strokeLinejoin="round"
        />
      </svg>
    );
  }

  if (theme.key === 'rovodev') {
    // Rovo Dev CLI (Atlassian)：白底 + 官方四色几何星形标
    return (
      <svg
        width={size}
        height={size}
        viewBox="0 0 24 24"
        fill="none"
        aria-hidden="true"
        className={className}
      >
        <path d="M12 2.5L14.8 9.2L12 12L9.2 9.2L12 2.5Z" fill={color ?? '#0052CC'} />
        <path d="M21.5 12L14.8 14.8L12 12L14.8 9.2L21.5 12Z" fill={color ?? '#FFAB00'} />
        <path d="M12 21.5L9.2 14.8L12 12L14.8 14.8L12 21.5Z" fill={color ?? '#36B37E'} />
        <path d="M2.5 12L9.2 9.2L12 12L9.2 14.8L2.5 12Z" fill={color ?? '#6554C0'} />
      </svg>
    );
  }

  // 第三方 API 模型：云端节点图标
  const strokeColor = color ?? (onTile ? theme.tileFg : theme.brandColor);
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 24 24"
      fill="none"
      stroke={strokeColor}
      strokeWidth="2"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
      className={className}
    >
      <path d="M7 18h9.5a4 4 0 0 0 .6-7.95A5.5 5.5 0 0 0 6.4 9.2 3.8 3.8 0 0 0 7 18z" />
      <circle cx="10" cy="13.5" r="1" fill={strokeColor} stroke="none" />
      <circle cx="14.5" cy="13.5" r="1" fill={strokeColor} stroke="none" />
      <path d="M11 13.5h2.5" />
    </svg>
  );
};
