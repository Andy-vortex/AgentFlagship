/** @type {import('tailwindcss').Config} */
export default {
  darkMode: 'class',
  content: ['./index.html', './src/**/*.{ts,tsx}'],
  theme: {
    // 间距统一为 4px 网格（px 单位）。根字号是 14px，默认 rem 刻度会落在 3.5px 网格上，因此这里改用固定像素；
    // 半格（0.5 / 1.5 / 2.5 / 3.5）只用于图标与圆点尺寸，不用于内外边距
    spacing: Object.fromEntries(
      [0, 0.5, 1, 1.5, 2, 2.5, 3, 3.5, 4, 5, 6, 7, 8, 9, 10, 11, 12, 14, 16, 20, 24, 28, 32, 36, 40, 44, 48, 52, 56, 60, 64, 72, 80, 96]
        .map((n) => [String(n), `${n * 4}px`])
        .concat([['px', '1px']]),
    ),
    borderRadius: {
      none: '0px',
      sm: '2px',
      DEFAULT: '4px',
      md: '6px',
      lg: '8px',
      xl: '12px',
      '2xl': '16px',
      full: '9999px',
    },
    extend: {
      colors: {
        ao: {
          canvas: 'var(--ao-bg-canvas)',
          surface: 'var(--ao-bg-surface)',
          elevated: 'var(--ao-bg-elevated)',
          subtle: 'var(--ao-bg-subtle)',
          hover: 'var(--ao-bg-hover)',
          active: 'var(--ao-bg-active)',
          hairline: 'var(--ao-border-hairline)',
          strong: 'var(--ao-border-strong)',
          primary: 'var(--ao-text-primary)',
          secondary: 'var(--ao-text-secondary)',
          muted: 'var(--ao-text-muted)',
          btn: 'var(--ao-btn-bg)',
          'btn-hover': 'var(--ao-btn-bg-hover)',
          'btn-text': 'var(--ao-btn-text)',
          scrim: 'var(--ao-scrim)',
        },
        signal: {
          idle: '#71717A',
          running: '#10B981',
          thinking: '#F59E0B',
          error: '#EF4444',
        },
      },
      // 字号只分 4 级：说明 / 正文 / 标题 / 大标题；更多层级只靠字重与颜色区分
      fontSize: {
        'ao-caption': 'var(--ao-fs-caption)',
        'ao-body': 'var(--ao-fs-body)',
        'ao-title': 'var(--ao-fs-title)',
        'ao-heading': 'var(--ao-fs-heading)',
      },
      transitionTimingFunction: {
        DEFAULT: 'var(--ao-ease)',
        ao: 'var(--ao-ease)',
      },
      transitionDuration: {
        DEFAULT: 'var(--ao-dur-fast)',
        'ao-fast': 'var(--ao-dur-fast)',
        'ao-base': 'var(--ao-dur-base)',
        'ao-slow': 'var(--ao-dur-slow)',
      },
      boxShadow: {
        'ao-card': 'var(--ao-card-shadow)',
        'ao-drawer': 'var(--ao-drawer-shadow)',
      },
      fontFamily: {
        sans: [
          'Inter',
          '-apple-system',
          'BlinkMacSystemFont',
          '"Segoe UI"',
          'Roboto',
          'sans-serif',
        ],
        mono: [
          '"JetBrains Mono"',
          '"SF Mono"',
          'ui-monospace',
          'SFMono-Regular',
          'Menlo',
          'Monaco',
          'Consolas',
          'monospace',
        ],
      },
    },
  },
  plugins: [],
};
