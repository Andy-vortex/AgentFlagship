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

/**
 * Where the file of a kernel process is: `inside` the package, `outside` of it, or `unknown` when the
 * system named no full path. Whoever asks has to say so then: nothing was compared.
 */
export function locateKernel(entry, { packageDir, platform, realpath }) {
  const file = plainExecutablePath(entry.executablePath, platform);
  if (!pathsOf(platform).isAbsolute(file)) return { pid: entry.pid, place: 'unknown', file };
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

/** What a passed run says about one kernel's file. */
export function kernelFileLine({ pid, place, file }) {
  if (place === 'inside') return `  - kernel file:    ${file} (PID=${pid}，在被测的包内)`;
  return `  - kernel file:    PID=${pid} 没拿到可执行文件路径，没法核对它是否在包内${file ? `（系统只给了 ${file}）` : ''}`;
}
