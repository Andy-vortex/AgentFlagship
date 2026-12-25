// A Git project the kernel could not start on: the two cases a user can put right, in plain words. Lines
// stored by earlier kernels carry Git's own English. Every other text stays as it is.
const DETACHED = /项目没有停在分支上|Cannot start on a detached Git HEAD/i;
const NO_COMMIT = /项目还没有任何提交|Needed a single revision|unknown revision or path not in the working tree/i;

export function plainGitStart(line: string): string {
  if (!line.startsWith('未启动')) return line;
  if (DETACHED.test(line)) return '未启动：项目没有停在分支上，先切回一个分支再派工';
  if (NO_COMMIT.test(line)) return '未启动：项目还没有任何提交，先提交一次再派工';
  return line;
}
