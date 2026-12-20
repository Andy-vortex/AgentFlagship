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

  it('waitForProcessGone excludes PowerShell probe duration from the exit timeout budget', async () => {
    let clock = 0;
    let probeCalls = 0;
    let alive = true;

    // Timeout is 500ms, yet the first PowerShell probe takes 12_000ms.
    // Because probe overhead is excluded from waitedMs, the loop gets to poll again and observe exit.
    await waitForProcessGone(
      { pid: 9001, startToken: '100' },
      'slow-probe-exit',
      500,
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
            clock += 12_000;
            alive = false;
            return '100|node.exe\r\n';
          },
          sleep: async ms => {
            clock += ms;
          },
        },
      },
    );
    assert.equal(probeCalls, 1);

    // A process that truly never exits still times out once waitedMs reaches timeoutMs.
    let stuckClock = 0;
    let sleeps = 0;
    await assert.rejects(
      () => waitForProcessGone(
        { pid: 9002, startToken: '100' },
        'never-exits',
        300,
        {
          platform: 'win32',
          deps: {
            now: () => stuckClock,
            writeStderr: () => {},
            kill: aliveKill,
            execFile: () => {
              stuckClock += 5_000;
              return '100|node.exe\r\n';
            },
            sleep: async ms => {
              sleeps++;
              stuckClock += ms;
            },
          },
        },
      ),
      /timed out waiting for process 9002 \(never-exits\) to exit/,
    );
    assert.equal(sleeps, 2);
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
