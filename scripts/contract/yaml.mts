/** Minimal YAML writer for JSON data: block mappings and sequences, strings always double-quoted. */
export function toYaml(value: unknown): string {
  return emit(value, 0).replace(/^\n/, '') + '\n';
}

const plainKey = /^[A-Za-z_$][A-Za-z0-9_$.-]*$/;
const key = (k: string) => (plainKey.test(k) && !['true', 'false', 'null', 'yes', 'no', 'on', 'off'].includes(k.toLowerCase()) ? k : JSON.stringify(k));

function scalar(value: unknown): string {
  if (value === null) return 'null';
  if (typeof value === 'string') return JSON.stringify(value);
  if (typeof value === 'number' || typeof value === 'boolean') return String(value);
  throw new Error('not JSON data: ' + typeof value);
}

function emit(value: unknown, indent: number): string {
  const pad = '  '.repeat(indent);
  if (Array.isArray(value)) {
    if (!value.length) return ' []';
    return value.map(item => {
      const inner = emit(item, indent + 1);
      return '\n' + pad + '-' + (inner.startsWith('\n') ? inner.replace(/^\n\s*/, ' ') : inner);
    }).join('');
  }
  if (value && typeof value === 'object') {
    const entries = Object.entries(value as Record<string, unknown>).filter(([, v]) => v !== undefined);
    if (!entries.length) return ' {}';
    return entries.map(([k, v]) => '\n' + pad + key(k) + ':' + emit(v, indent + 1)).join('');
  }
  return ' ' + scalar(value);
}
