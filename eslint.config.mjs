import { builtinRules } from 'eslint/use-at-your-own-risk';
import jsxA11y from 'eslint-plugin-jsx-a11y';
import reactHooks from 'eslint-plugin-react-hooks';
import globals from 'globals';
import tseslint from 'typescript-eslint';

// ESLint's own "recommended" set, read from the installed rules so that no extra
// package is needed for it (it is the same list @eslint/js ships as recommended).
const eslintRecommended = Object.fromEntries(
  [...builtinRules].filter(([, rule]) => rule.meta?.docs?.recommended).map(([name]) => [name, 'error']),
);

// Files whose regular expressions match control characters on purpose: stripping
// terminal escape codes from CLI output, or rejecting control characters in paths.
// no-control-regex stays on everywhere else; add a file here only for the same reasons.
const controlCharacterFiles = [
  'packages/ui/src/components/ChatFormatting.tsx',
  'packages/ui/src/components/InspectorPane.tsx',
  'packages/ui/src/store/useOfficeStore.ts',
  'packages/ui/src/utils/modelQuota.ts',
  'packages/ui/src/utils/threadBatches.ts',
];

const unusedVars = ['error', {
  args: 'all', argsIgnorePattern: '^_', caughtErrorsIgnorePattern: '^_',
  destructuredArrayIgnorePattern: '^_', ignoreRestSiblings: true,
}];

// typescript-eslint's recommended set, including its overrides that switch off the
// core rules TypeScript already checks (no-undef, no-redeclare, ...).
const tsRecommended = Object.assign({}, ...tseslint.configs.recommended.map((c) => c.rules ?? {}));

const uiDebtRules = [
  'react-hooks/exhaustive-deps',
  'react-hooks/preserve-manual-memoization',
  'react-hooks/purity',
  'react-hooks/refs',
  'react-hooks/set-state-in-effect',
  'jsx-a11y/click-events-have-key-events',
  'jsx-a11y/label-has-associated-control',
  'jsx-a11y/no-autofocus',
  'jsx-a11y/no-interactive-element-to-noninteractive-role',
  'jsx-a11y/no-noninteractive-element-interactions',
  'jsx-a11y/no-static-element-interactions',
];

export default [
  {
    ignores: [
      '**/node_modules/**', '**/dist/**', '**/release/**', 'promo-video/**', 'packages/desktop/bundle/**',
    ],
  },
  { linterOptions: { reportUnusedDisableDirectives: 'error' } },
  {
    files: ['packages/*/src/**/*.{ts,tsx}'],
    languageOptions: {
      parser: tseslint.parser,
      parserOptions: { projectService: true, tsconfigRootDir: import.meta.dirname },
    },
    plugins: { '@typescript-eslint': tseslint.plugin },
    rules: {
      ...eslintRecommended,
      ...tsRecommended,
      '@typescript-eslint/no-floating-promises': 'error',
      '@typescript-eslint/no-unused-vars': unusedVars,
    },
  },
  {
    // Tests and scripts are not part of any tsconfig project, so they get the
    // recommended sets without type information.
    files: ['packages/*/test/**/*.ts', 'scripts/**/*.mts'],
    languageOptions: {
      parser: tseslint.parser,
      globals: { ...globals.node },
    },
    plugins: { '@typescript-eslint': tseslint.plugin },
    rules: {
      ...eslintRecommended,
      ...tsRecommended,
      '@typescript-eslint/no-unused-vars': unusedVars,
      // Tests reach into private members on purpose to replace process boundaries.
      '@typescript-eslint/no-explicit-any': 'off',
    },
  },
  {
    files: ['**/*.{js,mjs,cjs}'],
    languageOptions: {
      ecmaVersion: 'latest',
      sourceType: 'module',
      globals: { ...globals.node },
    },
    rules: {
      ...eslintRecommended,
      'no-unused-vars': unusedVars,
    },
  },
  {
    files: ['packages/ui/src/**/*.{ts,tsx}'],
    languageOptions: { globals: { ...globals.browser } },
    plugins: { 'react-hooks': reactHooks, 'jsx-a11y': jsxA11y },
    rules: {
      ...reactHooks.configs['recommended-latest'].rules,
      ...jsxA11y.flatConfigs.recommended.rules,
      // Full-width spaces in Chinese display text are intended.
      'no-irregular-whitespace': ['error', { skipJSXText: true }],
      // Text from models, repositories and the kernel is shown as text. React escapes it; this is the one
      // way around that (eslint-plugin-react's no-danger, without the plugin).
      'no-restricted-syntax': ['error', ...[
        "JSXAttribute[name.name='dangerouslySetInnerHTML']",
        "Property[key.name='dangerouslySetInnerHTML']",
        "Property[key.value='dangerouslySetInnerHTML']",
      ].map((selector) => ({ selector, message: 'dangerouslySetInnerHTML puts unescaped HTML on the page; render elements instead.' }))],
      // Existing debt in UI code that is being rebuilt separately. These stay warnings,
      // and scripts/lint-budget.json caps their count so the debt cannot grow.
      ...Object.fromEntries(uiDebtRules.map((rule) => [rule, 'warn'])),
    },
  },
  {
    files: controlCharacterFiles,
    rules: { 'no-control-regex': 'off' },
  },
];
