import type { IPty } from 'node-pty';

/**
 * The node-pty internals that closing an exited ConPTY session needs, as found in node-pty 1.1.0
 * lib/windowsTerminal.js and lib/windowsPtyAgent.js. They are private, so each one is checked
 * before use.
 */
interface ConptyTerminalInternals {
  _close?: unknown;
  _agent?: {
    _useConpty?: unknown;
    _useConptyDll?: unknown;
    _pty?: unknown;
    _ptyNative?: { kill?: unknown };
    _inSocket?: { destroy?: unknown };
    _outSocket?: { destroy?: unknown };
    _conoutSocketWorker?: { dispose?: unknown };
  };
}

let warnedUnsupported = false;

/**
 * Closes the pseudo console and the sockets of a Windows pty whose program has already exited,
 * without running node-pty's kill().
 *
 * node-pty's kill() on the default ConPTY path (not the bundled conpty.dll) first forks
 * conpty_console_list_agent to list the processes attached to the shell's console. Once the shell
 * has exited, that agent cannot attach to it ("AttachConsole failed") and exits without an answer,
 * so five seconds later node-pty calls process.kill() on the shell's PID. The native exit watcher
 * has already closed its handle to that process, so Windows may have given the PID to an
 * unrelated process by then. After an exit nothing is left to list, so only the close steps of
 * kill() are needed: ClosePseudoConsole (conpty's native kill() with the DLL flag false closes the
 * pseudo console and, unlike the DLL path, terminates nothing), the input and output sockets, and
 * the worker thread that drains the output pipe.
 *
 * Returns false, and changes nothing, when the installed node-pty does not have these internals
 * (another version, winpty or the conpty.dll path); the caller then uses kill() as before.
 */
export function closeExitedConpty(pty: IPty): boolean {
  const terminal = pty as unknown as ConptyTerminalInternals;
  const agent = terminal._agent;
  const close = terminal._close;
  const nativeKill = agent?._ptyNative?.kill;
  const destroyIn = agent?._inSocket?.destroy;
  const destroyOut = agent?._outSocket?.destroy;
  const disposeWorker = agent?._conoutSocketWorker?.dispose;
  if (
    !agent ||
    agent._useConpty !== true ||
    agent._useConptyDll !== false ||
    typeof agent._pty !== 'number' ||
    typeof close !== 'function' ||
    typeof nativeKill !== 'function' ||
    typeof destroyIn !== 'function' ||
    typeof destroyOut !== 'function' ||
    typeof disposeWorker !== 'function'
  ) {
    if (!warnedUnsupported) {
      warnedUnsupported = true;
      console.warn('[pty] node-pty internals for closing an exited ConPTY session were not found; using kill() instead');
    }
    return false;
  }
  close.call(terminal);
  destroyIn.call(agent._inSocket);
  destroyOut.call(agent._outSocket);
  nativeKill.call(agent._ptyNative, agent._pty, false);
  disposeWorker.call(agent._conoutSocketWorker);
  return true;
}
