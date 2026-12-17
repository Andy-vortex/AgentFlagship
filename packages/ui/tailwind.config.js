/** @type {import('tailwindcss').Config} */
export default {
  darkMode: 'class',
  content: ['./index.html', './src/**/*.{ts,tsx}'],
  theme: {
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
        ao: 'var(--ao-ease)',
      },
      transitionDuration: {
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
