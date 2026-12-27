import assert from 'node:assert/strict';
import { describe, it } from 'node:test';
import {
  captureProcessIdentity,
  isSameProcessAlive,
  parseDarwinPsLine,
  parseLinuxStat,
  parseWindowsProcessLine,
  readProcessSnapshot,
  waitForProcessGone,
  WINDOWS_POWERSHELL_SLOW_MS,
  WINDOWS_POWERSHELL_TIMEOUT_MS,
  type ProcessQueryDeps,
} from '../src/process.js';

function makeErrno(code: string, message: string): NodeJS.ErrnoException {
  const err = new Error(message) as NodeJS.ErrnoException;
  err.code = code;
  return err;
}

const aliveKill: NonNullable<ProcessQueryDeps['kill']> = () => {};
const deadKill: NonNullable<ProcessQueryDeps['kill']> = () => {
  throw makeErrno('ESRCH', 'no such process');
};

describe('process identity helpers', () => {
  it('uses a 30s timeout and retries once on Windows PowerShell ETIMEDOUT, succeeding on the second attempt', () => {
    let clock = 1_000;
    let calls = 0;
    const timeouts: number[] = [];
    const stderr: string[] = [];

    const snapshot = readProcessSnapshot(4242, 'win32', {
      kill: aliveKill,
      now: () => clock,
      writeStderr: line => { stderr.push(line); },
      execFile: (_file, _args, options) => {
        calls++;
        timeouts.push(options.timeout);
        if (calls === 1) {
          clock += 30_005;
          throw makeErrno('ETIMEDOUT', 'spawnSync powershell.exe ETIMEDOUT');
        }
        clock += 450;
        return '639123456789000000|node.exe worker.js\r\n';
      },
    });

    assert.equal(calls, 2);
    assert.deepEqual(timeouts, [WINDOWS_POWERSHELL_TIMEOUT_MS, WINDOWS_POWERSHELL_TIMEOUT_MS]);
    assert.equal(WINDOWS_POWERSHELL_TIMEOUT_MS, 30_000);
    assert.deepEqual(snapshot, {
      startToken: '639123456789000000',
      commandLine: 'node.exe worker.js',
    });
    assert.ok(stderr.some(line => line.includes('4242') && line.includes('30005ms') && line.includes('retrying once')), stderr.join('\n'));
  });

  it('throws on the second consecutive ETIMEDOUT without retrying further', () => {
    let clock = 5_000;
    let calls = 0;
    const stderr: string[] = [];

    assert.throws(
      () => readProcessSnapshot(5151, 'win32', {
        kill: aliveKill,
        now: () => clock,
        writeStderr: line => { stderr.push(line); },
        execFile: () => {
          calls++;
          clock += 30_010;
          throw makeErrno('ETIMEDOUT', 'spawnSync powershell.exe ETIMEDOUT');
        },
      }),
      /ETIMEDOUT/,
    );

    assert.equal(calls, 2);
    assert.equal(stderr.filter(line => line.includes('retrying once')).length, 1);
  });

  it('does not retry on non-zero exit code or unparseable output', () => {
    let calls = 0;
    const exitErr = Object.assign(new Error('Command failed with exit code 1'), { status: 1 });
    assert.throws(
      () => readProcessSnapshot(6001, 'win32', {
        kill: aliveKill,
        writeStderr: () => {},
        execFile: () => {
          calls++;
          throw exitErr;
        },
      }),
      /exit code 1/,
    );
    assert.equal(calls, 1);

    let parseCalls = 0;
    assert.throws(
      () => readProcessSnapshot(6002, 'win32', {
        kill: aliveKill,
        writeStderr: () => {},
        execFile: () => {
          parseCalls++;
          return 'unexpected output without separator\r\n';
        },
      }),
      /failed to parse Windows process snapshot/,
    );
    assert.equal(parseCalls, 1);
  });

  it('treats empty PowerShell output as an exited process rather than a parse error', () => {
    const snapshot = readProcessSnapshot(6003, 'win32', {
      kill: aliveKill,
      writeStderr: () => {},
      execFile: () => '   \r\n',
    });
    assert.equal(snapshot, undefined);
  });

  it('logs a diagnostic line to stderr only when a Windows PowerShell call exceeds 3s', () => {
    let clock = 100;
    const fastStderr: string[] = [];
    readProcessSnapshot(7001, 'win32', {
      kill: aliveKill,
      now: () => clock,
      writeStderr: line => { fastStderr.push(line); },
      execFile: () => {
        clock += WINDOWS_POWERSHELL_SLOW_MS;
        return '123|node.exe\r\n';
      },
    });
    assert.deepEqual(fastStderr, []);

    const slowStderr: string[] = [];
    readProcessSnapshot(7002, 'win32', {
      kill: aliveKill,
      now: () => clock,
      writeStderr: line => { slowStderr.push(line); },
      execFile: () => {
        clock += WINDOWS_POWERSHELL_SLOW_MS + 250;
        return '123|node.exe\r\n';
      },
    });
    assert.equal(slowStderr.length, 1);
    assert.match(slowStderr[0], /7002/);
    assert.match(slowStderr[0], /3250ms/);
  });

  it('skips spawning PowerShell when the PID is already gone or needs no token/marker check on Windows', () => {
    let execCalls = 0;
    const deps: ProcessQueryDeps = {
      kill: deadKill,
      execFile: () => {
        execCalls++;
        return '123|node.exe\r\n';
      },
    };

    assert.deepEqual(captureProcessIdentity(8001, 'marker', 'win32', deps), {
      pid: 8001,
      marker: 'marker',
      startToken: undefined,
    });
    assert.equal(isSameProcessAlive({ pid: 8001, startToken: '123', marker: 'marker' }, 'win32', deps), false);
    assert.equal(execCalls, 0);

    // Alive PID on Windows with no startToken and no marker does not need PowerShell either.
    assert.equal(
      isSameProcessAlive({ pid: 8002 }, 'win32', { ...deps, kill: aliveKill }),
      true,
    );
    assert.equal(execCalls, 0);
  });

  it('waitForProcessGone succeeds when the process exits within the wall-clock timeout', async () => {
    let clock = 0;
    let probeCalls = 0;
    let alive = true;

    await waitForProcessGone(
      { pid: 9001, startToken: '100' },
      'exits-in-time',
      1_000,
      {
        platform: 'win32',
        deps: {
          now: () => clock,
          writeStderr: () => {},
          kill: () => {
            if (!alive) throw makeErrno('ESRCH', 'gone');
          },
          execFile: () => {
            probeCalls++;
            clock += 50;
            if (probeCalls === 2) alive = false;
            return '100|node.exe\r\n';
          },
          sleep: async ms => {
            clock += ms;
          },
        },
      },
    );

    assert.equal(probeCalls, 2);
    assert.ok(clock <= 1_000, `expected exit within 1000ms, got ${clock}ms`);
  });

  it('waitForProcessGone times out at the wall-clock deadline when probes are fast without oversleeping', async () => {
    let clock = 0;
    let probeCalls = 0;
    const probeDuration = 10;
    const timeoutMs = 500;
    const sleepCalls: Array<{ at: number; ms: number; after: number }> = [];

    await assert.rejects(
      () => waitForProcessGone(
        { pid: 9002, startToken: '100' },
        'fast-probes-stuck',
        timeoutMs,
        {
          platform: 'win32',
          deps: {
            now: () => clock,
            writeStderr: () => {},
            kill: aliveKill,
            execFile: () => {
              probeCalls++;
              clock += probeDuration;
              return '100|node.exe\r\n';
            },
            sleep: async ms => {
              const at = clock;
              clock += ms;
              sleepCalls.push({ at, ms, after: clock });
            },
          },
        },
      ),
      err => {
        assert.ok(err instanceof Error);
        assert.match(err.message, /timed out waiting for process 9002 \(fast-probes-stuck\) to exit/);
        assert.match(err.message, /after 510ms wall time/);
        assert.match(err.message, /timeout 500ms/);
        assert.match(err.message, new RegExp(`probes=${probeCalls}`));
        assert.match(err.message, /slowestProbe=10ms/);
        return true;
      },
    );

    assert.ok(clock >= timeoutMs, `expected wall time >= ${timeoutMs}ms, got ${clock}ms`);
    assert.ok(
      clock <= timeoutMs + 2 * probeDuration,
      `expected wall time <= ${timeoutMs + 2 * probeDuration}ms, got ${clock}ms`,
    );
    assert.ok(sleepCalls.length > 0);
    for (const s of sleepCalls) {
      assert.ok(s.after <= timeoutMs, `sleep overshot deadline: started at ${s.at}, slept ${s.ms}, ended at ${s.after}`);
    }
    assert.equal(sleepCalls[sleepCalls.length - 1].after, timeoutMs);
  });

  it('waitForProcessGone bounds wall-clock time to timeout plus at most two probes even when probes are slow', async () => {
    let clock = 0;
    let probeCalls = 0;
    const probeDuration = 3_000;
    const timeoutMs = 10_000;
    const sleepCalls: Array<{ at: number; ms: number; after: number }> = [];

    await assert.rejects(
      () => waitForProcessGone(
        { pid: 9003, startToken: '100' },
        'slow-probes-stuck',
        timeoutMs,
        {
          platform: 'win32',
          deps: {
            now: () => clock,
            writeStderr: () => {},
            kill: aliveKill,
            execFile: () => {
              probeCalls++;
              clock += probeDuration;
              return '100|node.exe\r\n';
            },
            sleep: async ms => {
              const at = clock;
              clock += ms;
              sleepCalls.push({ at, ms, after: clock });
            },
          },
        },
      ),
      err => {
        assert.ok(err instanceof Error);
        assert.match(err.message, /timed out waiting for process 9003 \(slow-probes-stuck\) to exit/);
        assert.match(err.message, /timeout 10000ms/);
        assert.match(err.message, new RegExp(`probes=${probeCalls}`));
        assert.match(err.message, /slowestProbe=3000ms/);
        assert.match(err.message, new RegExp(`after ${clock}ms wall time`));
        return true;
      },
    );

    assert.ok(clock >= timeoutMs, `expected wall time >= ${timeoutMs}ms, got ${clock}ms`);
    assert.ok(
      clock <= timeoutMs + 2 * probeDuration,
      `expected wall time <= ${timeoutMs + 2 * probeDuration}ms, got ${clock}ms`,
    );
    for (const s of sleepCalls) {
      assert.ok(s.after <= timeoutMs, `sleep overshot deadline: started at ${s.at}, slept ${s.ms}, ended at ${s.after}`);
    }
  });

  it('waitForProcessGone runs an immediate final probe without sleeping when a pre-deadline probe finishes past the deadline', async () => {
    // Case A: probe starts before deadline, returns alive after deadline; immediate final probe sees process gone -> succeeds.
    let clockA = 0;
    let probesA = 0;
    let sleepsA = 0;
    let aliveA = true;

    await waitForProcessGone(
      { pid: 9004, startToken: '100' },
      'straddling-then-gone',
      500,
      {
        platform: 'win32',
        deps: {
          now: () => clockA,
          writeStderr: () => {},
          kill: () => {
            if (!aliveA) throw makeErrno('ESRCH', 'gone');
          },
          execFile: () => {
            probesA++;
            clockA += 600;
            aliveA = false;
            return '100|node.exe\r\n';
          },
          sleep: async ms => {
            sleepsA++;
            clockA += ms;
          },
        },
      },
    );

    assert.equal(probesA, 1);
    assert.equal(sleepsA, 0);

    // Case B: probe starts before deadline, returns alive after deadline; immediate final probe also returns alive -> fails.
    let clockB = 0;
    let probesB = 0;
    let sleepsB = 0;

    await assert.rejects(
      () => waitForProcessGone(
        { pid: 9005, startToken: '100' },
        'straddling-still-alive',
        500,
        {
          platform: 'win32',
          deps: {
            now: () => clockB,
            writeStderr: () => {},
            kill: aliveKill,
            execFile: () => {
              probesB++;
              clockB += 600;
              return '100|node.exe\r\n';
            },
            sleep: async ms => {
              sleepsB++;
              clockB += ms;
            },
          },
        },
      ),
      /timed out waiting for process 9005 \(straddling-still-alive\) to exit after 1200ms wall time \(timeout 500ms, probes=2, slowestProbe=600ms\)/,
    );

    assert.equal(probesB, 2);
    assert.equal(sleepsB, 0);
  });

  // A process that is "gone" because the look failed is one that the cleanup leaves running without a word.
  it('macOS: a ps that fails, times out or cannot be read is no process that has ended', () => {
    const ask = (execFile: ProcessQueryDeps['execFile'], kill = aliveKill) =>
      () => isSameProcessAlive({ pid: 31, startToken: 'Mon Dec 20 10:00:00 2026' }, 'darwin', { kill, execFile });
    const fails = (error: object) => () => { throw Object.assign(new Error('Command failed: ps'), error); };
    /** Free by the second look: the process ended between the two. */
    const endedMeanwhile = () => { let looks = 0; return () => { if (looks++ > 1) throw makeErrno('ESRCH', 'no such process'); }; };

    assert.throws(ask(fails({ code: 'ETIMEDOUT', status: null, stdout: '' })), /cannot tell whether pid 31 is still running: Command failed: ps/);
    assert.throws(ask(fails({ code: 'ENOENT' })), /cannot tell/);
    assert.throws(ask(fails({ status: 1, stdout: '' })), /cannot tell/, 'nothing found, and the pid still answers');
    assert.throws(ask(fails({ status: 2, stdout: '' }), endedMeanwhile()), /cannot tell/, 'not the way ps says that there is none');
    for (const said of ['', '\n', 'S 20/12/2026 node worker.js\n']) assert.throws(ask(() => said), /cannot tell .*ps says/, JSON.stringify(said));

    assert.equal(ask(fails({ status: 1, stdout: '' }), endedMeanwhile())(), false, 'ps finds none, and the pid is free');
    assert.equal(ask(() => 'Z+   Mon Dec 20 10:00:00 2026 <defunct>\n')(), false);
    assert.equal(ask(() => 'Z\n')(), false, 'a zombie, whatever else there is of it');
    assert.equal(ask(() => 'S+   Mon Dec 20 10:00:00 2026 node worker.js\n')(), true);
    assert.equal(ask(() => 'S+   Mon Dec 20 11:00:00 2026 node other.js\n')(), false, 'another one with its pid');
  });

  it('Linux: a /proc that cannot be read is no process that has ended', () => {
    const stat = (state: string) => `32 (a) b) ${state} ${Array.from({ length: 18 }, () => '0').join(' ')} 987654`;
    const ask = (of: { stat: string | NodeJS.ErrnoException; cmdline?: string | NodeJS.ErrnoException }, answers = Infinity) => {
      let looks = 0;
      return () => isSameProcessAlive({ pid: 32, startToken: '987654', marker: 'worker' }, 'linux', {
        kill: () => { if (looks++ >= answers) throw makeErrno('ESRCH', 'no such process'); },
        readFile: file => {
          const said = file === '/proc/32/stat' ? of.stat : file === '/proc/32/cmdline' ? of.cmdline ?? 'node\0worker.js\0' : assert.fail(file);
          if (typeof said !== 'string') throw said;
          return said;
        },
      });
    };
    const none = makeErrno('ENOENT', 'no such file');
    assert.throws(ask({ stat: makeErrno('EMFILE', 'too many open files') }), /cannot tell whether pid 32 is still running: too many open files/);
    assert.throws(ask({ stat: none }), /cannot tell/, 'hidden, and the pid still answers');
    assert.throws(ask({ stat: 'nonsense' }), /cannot tell .*its stat is/);
    assert.throws(ask({ stat: stat('S'), cmdline: makeErrno('EIO', 'i/o error') }), /cannot tell/);
    // The pid answers to both looks before /proc is read, and is free after it.
    assert.equal(ask({ stat: none }, 2)(), false);
    assert.equal(ask({ stat: stat('S'), cmdline: makeErrno('ESRCH', 'no such process') }, 2)(), false);
    for (const state of ['Z', 'X']) assert.equal(ask({ stat: stat(state) })(), false, state);
    assert.equal(ask({ stat: stat('S') })(), true);
    assert.equal(ask({ stat: stat('S'), cmdline: 'node\0other.js\0' })(), false, 'another one with its pid');
  });

  it('parses platform snapshot lines and rejects zombies/malformed output', () => {
    assert.deepEqual(parseWindowsProcessLine('639000|node.exe --flag\r\n'), {
      startToken: '639000',
      commandLine: 'node.exe --flag',
    });
    assert.equal(parseWindowsProcessLine('no-pipe-here'), undefined);
    assert.deepEqual(parseDarwinPsLine('S+ Mon Dec 20 10:00:00 2026 node worker.js\n'), {
      startToken: 'Mon Dec 20 10:00:00 2026',
      commandLine: 'node worker.js',
    });
    assert.equal(parseDarwinPsLine('Z+ Mon Dec 20 10:00:00 2026 <defunct>\n'), undefined);
    const linuxFields = ['S', ...Array.from({ length: 18 }, () => '0'), '987654'].join(' ');
    assert.deepEqual(parseLinuxStat(`123 (node) ${linuxFields}`), { state: 'S', startToken: '987654' });
    assert.equal(parseLinuxStat(`123 (node) Z ${Array.from({ length: 18 }, () => '0').join(' ')} 987654`), undefined);
  });
});
