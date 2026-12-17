// Stands in for every AI CLI during conformance runs. It records how it was called and answers
// `--version`; anything else prints one line and exits 0, without network access.
import { appendFileSync } from 'node:fs';
import path from 'node:path';

const args = process.argv.slice(2);
const name = path.basename(process.argv[1] ?? 'stub', path.extname(process.argv[1] ?? ''));
if (process.env.AF_STUB_LOG) {
  try { appendFileSync(process.env.AF_STUB_LOG, JSON.stringify({ name, args }) + '\n'); } catch { /* best effort */ }
}
if (args.includes('--version') || args.includes('-v')) {
  process.stdout.write('stub-cli 1.0.0\n');
} else {
  process.stdout.write('stub-cli: no model here\n');
}
