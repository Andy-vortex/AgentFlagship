// Diagnostic reporter (debug/windows-ci-diag only): one JSON line per finished test.
const ser = (e) => {
  if (!e || typeof e !== 'object') return e ?? null;
  const o = {};
  for (const k of ['message', 'code', 'failureType', 'exitCode', 'signal']) if (e[k] !== undefined) o[k] = e[k];
  if (typeof e.stderr === 'string') o.stderr = e.stderr.slice(-4000);
  if (e.cause) o.cause = ser(e.cause);
  return o;
};
export default async function* diag(source) {
  for await (const ev of source) {
    if (ev.type !== 'test:pass' && ev.type !== 'test:fail') continue;
    const d = ev.data;
    yield JSON.stringify({ t: Date.now(), type: ev.type, name: d.name, nesting: d.nesting, file: d.file ?? null,
      ms: d.details?.duration_ms ?? null, error: ev.type === 'test:fail' ? ser(d.details?.error) : undefined }) + '\n';
  }
}
