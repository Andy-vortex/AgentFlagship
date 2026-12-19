import type { IPty } from 'node-pty';
import { appendKernelLog } from '../utils/logger.js';

/**
 * The node-pty internals that closing an exited ConPTY session needs, as found in node-pty 1.1.0
 * lib/windowsTerminal.js, lib/windowsPtyAgent.js and lib/windowsConoutConnection.js. They are
 * private, so each one is checked before use.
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
    _conoutSocketWorker?: { dispose?: unknown; _worker?: { terminate?: unknown } };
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
 * That worker thread is stopped first, and the rest is closed only once it has ended. Closing the
 * session makes conhost write its final mode resets ("\x1b[?9001l\x1b[?1004l") to the output pipe.
 * By then node-pty has already closed the socket the thread pipes that output into; if the bytes
 * reach the thread between that socket's end and its close, the thread writes after FIN, throws
 * EPIPE ("This socket has been ended by the other party"), and node-pty, which does not listen for
 * worker errors, lets it surface as an uncaught exception. With the thread gone, conhost's write
 * goes to a pipe that has no reader, and nothing in Node sees it. The close steps run even if
 * ending the thread fails.
 *
 * Returns false, and changes nothing, when the installed node-pty does not have these internals
 * (another version, winpty or the conpty.dll path); the caller then uses kill() as before.
 * Otherwise returns true at once; the close steps finish asynchronously.
 */
export function closeExitedConpty(pty: IPty): boolean {
  const terminal = pty as unknown as ConptyTerminalInternals;
  const agent = terminal._agent;
  const close = terminal._close;
  const nativeKill = agent?._ptyNative?.kill;
  const destroyIn = agent?._inSocket?.destroy;
  const destroyOut = agent?._outSocket?.destroy;
  const conout = agent?._conoutSocketWorker;
  const disposeWorker = conout?.dispose;
  const worker = conout?._worker;
  const terminate = worker?.terminate;
  if (
    !agent ||
    agent._useConpty !== true ||
    agent._useConptyDll !== false ||
    typeof agent._pty !== 'number' ||
    typeof close !== 'function' ||
    typeof nativeKill !== 'function' ||
    typeof destroyIn !== 'function' ||
    typeof destroyOut !== 'function' ||
    typeof disposeWorker !== 'function' ||
    typeof terminate !== 'function'
  ) {
    if (!warnedUnsupported) {
      warnedUnsupported = true;
      console.warn('[pty] node-pty internals for closing an exited ConPTY session were not found; using kill() instead');
    }
    return false;
  }
  void Promise.resolve()
    .then(() => terminate.call(worker))
    .catch(() => {})
    .then(() => {
      // Each step runs even if an earlier one throws. Nothing awaits this chain, and the kernel
      // exits on an unhandled rejection, so a failing step is logged rather than rethrown.
      const steps: Array<[string, () => unknown]> = [
        ['_close', () => close.call(terminal)],
        ['destroy input', () => destroyIn.call(agent._inSocket)],
        ['destroy output', () => destroyOut.call(agent._outSocket)],
        ['close pseudo console', () => nativeKill.call(agent._ptyNative, agent._pty, false)],
        ['dispose output worker', () => disposeWorker.call(conout)],
      ];
      for (const [name, step] of steps) {
        try {
          step();
        } catch (err) {
          appendKernelLog('WARN', 'PTY', `关闭已退出的 ConPTY 会话时出错（${name}）`, err);
        }
      }
    });
  return true;
}
