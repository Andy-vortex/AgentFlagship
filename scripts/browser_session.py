"""Pair only with the isolated in-memory browser fixture, never an installed app."""
import os
import subprocess
import time
from pathlib import Path
from urllib.parse import urlsplit

# Pass to scripts/delivery-fixture.mts after <port> <scenario>, and start it with stdin=subprocess.PIPE: closing
# its input then stops the fixture kernel through its own shutdown, on every platform (stop_fixture).
STOP_ON_STDIN = '--exit-when-stdin-closes'

# Every `timeout` below, and every one the scripts pass, only guards against a hang: the verdict is the exit itself
# (a normal stop takes well under a second), and running out of it is a failure, never a pass.


def wait_kernel_gone(folder, timeout=10):
    """Returns once the fixture kernel recorded in <folder>/kernel.pid has exited (its files are then closed).
    Windows: waits on the process handle. Elsewhere: until the pid no longer exists."""
    pid_file = Path(folder) / 'kernel.pid'
    assert pid_file.exists(), f'{pid_file} is missing: cannot tell whether the fixture kernel is gone'
    pid = int(pid_file.read_text())
    if os.name == 'nt':
        import ctypes
        k32 = ctypes.WinDLL('kernel32', use_last_error=True)
        k32.OpenProcess.restype = ctypes.c_void_p
        handle = k32.OpenProcess(0x00100000, False, pid)  # SYNCHRONIZE
        if not handle:
            return  # already gone
        try:
            assert k32.WaitForSingleObject(ctypes.c_void_p(handle), int(timeout * 1000)) == 0, f'kernel {pid} still running'
        finally:
            k32.CloseHandle(ctypes.c_void_p(handle))
        return
    end = time.monotonic() + timeout
    while True:
        try:
            os.kill(pid, 0)
        except ProcessLookupError:
            return
        assert time.monotonic() < end, f'kernel {pid} still running'
        time.sleep(0.05)


def stop_fixture(proc, folder, timeout=10):
    """Stops a fixture started with STOP_ON_STDIN: closes its input, waits for it to exit with code 0 (it exits
    only after its kernel did), then checks the kernel is gone. proc.terminate() is not enough on Windows:
    there it ends node at once, without its shutdown, and the kernel holds history.db a moment longer."""
    if proc.poll() is None:
        proc.stdin.close()
        try:
            proc.wait(timeout=timeout)
        except subprocess.TimeoutExpired:
            kill_fixture(proc, folder, timeout)  # leave nothing running, then fail all the same
            raise
        assert proc.returncode == 0, f'fixture exit code {proc.returncode}'
    wait_kernel_gone(folder, timeout)


def kill_fixture(proc, folder, timeout=10):
    """Takes the fixture away outright (no shutdown), then waits until its kernel is gone too."""
    proc.kill()
    proc.wait(timeout=timeout)
    wait_kernel_gone(folder, timeout)


def connect(page, folder):
    origin = urlsplit(page.url)
    assert origin.hostname == '127.0.0.1' and origin.scheme == 'http'
    token = (Path(folder) / 'fixture-session').read_text()
    page.get_by_label('本机开发会话凭据').fill(token)
    page.get_by_role('button', name='连接本地服务').click()
    page.get_by_label('本机开发会话凭据').wait_for(state='detached')

    def read(url):
        assert url.startswith('http://' + origin.netloc + '/api/')
        return page.request.get(url, headers={'Authorization': 'Bearer ' + token}, max_redirects=0)
    page.kernel_get = read

    def send(url):
        assert url.startswith('http://' + origin.netloc + '/api/')
        return page.request.post(url, headers={'Authorization': 'Bearer ' + token}, data={}, max_redirects=0)
    page.kernel_post = send
