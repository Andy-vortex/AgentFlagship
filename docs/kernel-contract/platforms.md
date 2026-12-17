# Platform requirements: macOS, Windows, Linux

Requirements for any kernel implementation, derived from where the TypeScript kernel and its launcher branch on the platform. Each line says how it is known. "From code reading, not run" means nobody has run it on that system for this document; only Linux was run (conformance suite and kernel tests).

## Paths

1. The data directory is `<home>/.agenthub`, where home is `os.homedir()`: `$HOME` on macOS and Linux, `%USERPROFILE%` on Windows. Build paths with the platform separator; never hard-code `/`. *Linux: run. macOS, Windows: from code reading, not run.*
2. Upload file names and session ids are checked against `/`, `\\` and `..` before they become paths (`server.ts` session delete, `upload-manager.ts`); both separators must be refused on every platform, because a Windows path accepts both. *From code reading; refusal of `../` checked on Linux by the suite.*
3. Workspace file preview refuses absolute paths and any `..` segment split on both `/` and `\\`, and resolves symlinks before deciding a path is inside the workspace (`resolvesOutside`). On Windows, junctions must be treated like symlinks. *Linux: run. Windows junction case: from code reading, not run.*
4. Paths returned to the UI (`/api/workspace/file` `path`, tree `path`) use `/` on every platform (`replace(/\\/g, '/')`). *From code reading; Linux run.*
5. Temporary files (ready file, dev token file, upload staging) go to the OS temp folder or next to their target, never a hard-coded `/tmp`. *From code reading; the suite uses `os.tmpdir()`.*

## Permissions

6. POSIX: data directory and its `logs`, `uploads`, `mcp` folders 0700; database, WAL/SHM, backups, logs, uploads, `secret.key` and the ready file 0600. Tightened again on every start; a failed `chmod` is logged, never fatal. *Linux: run (suite checks data dir, db, key file, ready file). macOS: from code reading, not run.*
7. Windows: mode bits are not used (`private-files.ts` is a no-op there). The kernel relies on the user profile ACL; the ready file is only as private as the folder the launcher chose. A future implementation may set an explicit owner-only ACL; it must not fail start-up when it cannot. *From code reading, not run.*

## Shell use

8. CLIs and git are run without a shell on POSIX (`execFile`/`spawn` with argv). *From code reading; Linux run for `--version` probes.*
9. On Windows, npm-installed CLIs are `.cmd` shims. Node refuses to run `.cmd`/`.bat` files through `execFile` without a shell, so the scanner's `--version` probe (`cli-scanner.ts` `probeBinaryVersion`, plain `execFileAsync`) most likely fails for them and reports no version. Worker runs use `shell: true` on Windows (`pty-manager.ts`) and installs go through `cmd.exe /c` with an argv that was checked to contain no shell syntax (`cli-installer.ts`). An implementation must quote arguments for `cmd.exe` itself when it uses a shell. *From code reading, not run; listed in open-questions.md.*
10. Worktree setup commands run through `/bin/sh -c` on POSIX and `cmd.exe /c` on Windows (`worktree-manager.ts`). *From code reading, not run on Windows or macOS.*
11. Review and preflight child processes get `GIT_CONFIG_GLOBAL=/dev/null` (POSIX) or `NUL` (Windows) and `SYSTEMROOT` passed through on Windows (`run-review.ts`, `preflight.ts`). *From code reading, not run.*

## CLI discovery

12. POSIX: `PATH`, then `/opt/homebrew/bin`, `/usr/local/bin` and folders under home, even when they are not on `PATH`; executable bit required. macOS apps started from Finder get a minimal `PATH`, so the desktop app first reads the login shell's environment (`packages/desktop/src/env-path.ts`). *Linux: run. macOS: from code reading, not run.*
13. Windows: `where` with `.exe`, `.cmd`, `.ps1`, bare name, then `%APPDATA%\npm`. No executable-bit check. *From code reading, not run.*

## Terminals (pty)

14. Worker CLIs run in a pseudo-terminal through `node-pty` when it loads (ConPTY on Windows, forkpty on POSIX), else as plain child processes. Terminal size changes come from `PTY_RESIZE`. *From code reading; not exercised by the suite on any platform.*
15. Plain child processes are started in their own process group on POSIX (`detached: true`) so stopping a worker ends its children; on Windows there is no group and children may survive a stop. *From code reading, not run.*

## Signals

16. Pause and resume of a worker thread use `SIGSTOP`/`SIGCONT` on POSIX. On Windows there is no equivalent; only the pty output is paused and the process keeps running. An implementation must report the same thread state either way. *From code reading, not run.*
17. Kernel shutdown: `SIGTERM`/`SIGINT` on POSIX end the kernel cleanly with exit code 0. On Windows `child.kill()` terminates at once without clean-up; IPC `disconnect` is the only graceful path there. A non-Node launcher on Windows has no graceful stop today. *Linux: SIGTERM exit 0 checked by the suite. Windows: from code reading, not run.*

## Line endings and encodings

18. JSON over HTTP and WebSocket is UTF-8 on all platforms; MCP stdio frames end with `\n` (the SDK writes `\n`, and must accept `\r\n` from Windows clients). *From code reading; Linux run.*

## What the conformance suite does per platform

- Stub CLIs: a `#!<node>` script per CLI name on POSIX, a `.cmd` file on Windows, in a bin folder put first on `PATH`. On Windows the scanner's `--version` probe of a `.cmd` stub is expected to fail (item 9), so the stubs are found but report no version; tests do not depend on the version.
- POSIX-only assertions (file modes, `SIGTERM` exit code) are skipped on Windows; everything else runs everywhere.
