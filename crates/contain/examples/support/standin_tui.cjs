// K1v V12 stand-in for a terminal CLI (design stage1-process-containment.md 9.1). Run by
// examples/pty_probe.rs, directly or through examples/proto_shim.rs. It reports what a TUI sees:
// isatty, window size, colour depth, the colour-related environment, inherited ignored signals
// (Linux), resize events, and how Ctrl+C arrives (SIGINT in cooked mode, a 0x03 byte in raw mode).
// Every report is one JSON line prefixed with "@@" so the probe can find it in the screen output.
'use strict';
const fs = require('fs');

const raw = process.argv.includes('--raw');
const say = (o) => process.stdout.write('@@' + JSON.stringify(o) + '\r\n');

let sigIgn = null;
try {
  const m = fs.readFileSync('/proc/self/status', 'utf8').match(/SigIgn:\s*([0-9a-f]+)/);
  if (m) sigIgn = m[1];
} catch {
  // Not Linux: no /proc, nothing to report.
}

say({ ev: "start", pid: process.pid, ppid: process.ppid, raw });
say({ ev: "tty", stdin: !!process.stdin.isTTY, stdout: !!process.stdout.isTTY, stderr: !!process.stderr.isTTY });
say({ ev: "size", cols: process.stdout.columns, rows: process.stdout.rows });
say({ ev: "color", depth: typeof process.stdout.getColorDepth === "function" ? process.stdout.getColorDepth() : null });
say({ ev: "env", TERM: process.env.TERM ?? null, COLORTERM: process.env.COLORTERM ?? null });
say({ ev: "env2", FORCE_COLOR: process.env.FORCE_COLOR ?? null, NO_COLOR: process.env.NO_COLOR ?? null });
say({ ev: "sigign", mask: sigIgn });
say({ ev: "vars", agentOffice: Object.keys(process.env).filter((k) => k.toUpperCase().startsWith("AGENT_OFFICE_")) });
process.stdout.write('\x1b[31mRED\x1b[0m \x1b[38;5;208mORANGE256\x1b[0m\r\n');

process.on('SIGINT', () => {
  say({ ev: 'SIGINT' });
  process.exit(130);
});
process.on('SIGWINCH', () => say({ ev: 'SIGWINCH', cols: process.stdout.columns, rows: process.stdout.rows }));
process.stdout.on('resize', () => say({ ev: 'resize', cols: process.stdout.columns, rows: process.stdout.rows }));

if (raw && process.stdin.isTTY) process.stdin.setRawMode(true);
process.stdin.on('data', (d) => {
  say({ ev: 'data', bytes: [...d].slice(0, 16) });
  if (d.includes(3)) {
    say({ ev: 'ctrl-c-byte' });
    process.exit(131);
  }
});

say({ ev: 'READY' });
setTimeout(() => {
  say({ ev: 'timeout' });
  process.exit(2);
}, 20000);
