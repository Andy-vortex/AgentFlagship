// Is the kernel the packaged app started the one the package carries? Used by verify-packaged-app.mjs.
//
// The package is the folder that check was given: the unpacked folder on Windows and Linux (an AppImage
// has to be extracted or mounted first, and the folder it then lies in is the package), the `.app` on macOS.
import fs from 'node:fs';
import path from 'node:path';

const pathsOf = (platform) => (platform === 'win32' ? path.win32 : path.posix);

/** The file the system named, without what it adds to the path. */
export function plainExecutablePath(file, platform) {
  const text = String(file ?? '').trim();
  // Linux adds the mark when the file was removed or replaced while it runs.
  if (platform === 'linux') return text.replace(/ \(deleted\)$/, '');
  // \\?\C:\x and \\?\UNC\server\share are other spellings of C:\x and \\server\share.
  if (platform === 'win32') return text.replace(/^\\\\\?\\UNC\\/i, '\\\\').replace(/^\\\\\?\\(?=[a-z]:\\)/i, '');
  return text;
}

/**
 * Where `file` really is: links, 8.3 short names and /var for /private/var resolved by `realpath`. Of a
 * path that is no longer there, the part that still is.
 */
export function realLocation(file, platform, realpath = fs.realpathSync.native) {
  const paths = pathsOf(platform);
  const whole = paths.normalize(plainExecutablePath(file, platform));
  const rest = [];
  for (let head = whole; paths.dirname(head) !== head; head = paths.dirname(head)) {
    try {
      return paths.join(plainExecutablePath(realpath(head), platform), ...rest);
    } catch {
      rest.unshift(paths.basename(head));
    }
  }
  return whole;
}

/** Whether `file` lies below `dir`; both are real locations. Windows does not tell upper from lower case. */
export function isBelow(dir, file, platform) {
  const { sep } = pathsOf(platform);
  const spelled = (text) => (platform === 'win32' ? text.toLowerCase() : text);
  return spelled(file).startsWith(spelled(dir.endsWith(sep) ? dir : dir + sep));
}

/** `entry.pathError` is the code of the error that reading the path gave, other than that it is not there. */
function whyNoPath({ pid, pathError }, file, platform) {
  if (file) return `系统给出的 ${JSON.stringify(file)} 不是完整路径，解析不了`;
  if (platform === 'linux') {
    const link = `/proc/${pid}/exe`;
    if (pathError === 'EACCES' || pathError === 'EPERM') return `没有权限读 ${link}（${pathError}）`;
    return pathError ? `读 ${link} 出错（${pathError}）` : `${link} 不存在，进程已退出`;
  }
  if (platform === 'win32') return 'Win32_Process 的 ExecutablePath 为空：没有权限读取，或进程已退出';
  return 'ps 没有给出它的命令';
}

/**
 * Where the file of a kernel process is: `inside` the package, `outside` of it, or `unknown` when the
 * system named no full path: nothing was compared then, and `why` says what is known about the reason.
 */
export function locateKernel(entry, { packageDir, platform, realpath }) {
  const file = plainExecutablePath(entry.executablePath, platform);
  if (!pathsOf(platform).isAbsolute(file)) return { pid: entry.pid, place: 'unknown', file, why: whyNoPath(entry, file, platform) };
  const real = realLocation(file, platform, realpath);
  const realPackage = realLocation(packageDir, platform, realpath);
  return { pid: entry.pid, place: isBelow(realPackage, real, platform) ? 'inside' : 'outside', file, real, realPackage };
}

const named = (file, real) => (file === real ? file : `${file}，实际位置 ${real}`);

/** The failure for kernels started from outside the package, or null when there is none. */
export function outsideMessage(kernels, packageDir) {
  const outside = kernels.filter((kernel) => kernel.place === 'outside');
  if (outside.length === 0) return null;
  const files = outside.map((kernel) => named(kernel.file, kernel.real)).join('；');
  return `桌面端起的内核不在被测的包里：${files}（包在 ${named(packageDir, outside[0].realPackage)}）`;
}

/** The failure for kernels whose file the system did not name, or null when there is none. */
export function unknownMessage(kernels, packageDir, platform) {
  const unknown = kernels.filter((kernel) => kernel.place === 'unknown');
  if (unknown.length === 0) return null;
  const each = unknown.map(({ pid, why }) => `PID=${pid}（${platform}）${why}`).join('；');
  return `没拿到内核的可执行文件路径，没法核对它是否在被测的包里：${each}（包在 ${packageDir}）`;
}

/** What a passed run says about one kernel's file; it passes only with kernels from inside the package. */
export function kernelFileLine({ pid, file }) {
  return `  - kernel file:    ${file} (PID=${pid}，在被测的包内)`;
}
