// A Git project the kernel could not start on, in plain words. A folder without a commit or outside Git is told by
// the kernel itself, with what to do next (`NoStart` in worktree.rs); lines stored by earlier kernels carry a short
// form or Git's own English and are shown as that same sentence. Every other text stays as it is.
const DETACHED = /项目没有停在分支上|Cannot start on a detached Git HEAD/i;
const NO_COMMIT = /（项目还没有任何提交）|Needed a single revision|unknown revision or path not in the working tree/i;
const NOT_GIT = /（这个文件夹不是 git 项目）/;

export function plainGitStart(line: string): string {
  if (!line.startsWith('未启动')) return line;
  if (DETACHED.test(line)) return '未启动：项目没有停在分支上，先切回一个分支再派工';
  if (NO_COMMIT.test(line)) return '未启动：这个项目还没有任何提交，没法给成员准备各自的工作目录。请先在这个文件夹里提交一次（哪怕只有一个文件），再派工。没有动你的文件夹。';
  if (NOT_GIT.test(line)) return '未启动：这个文件夹不是 git 项目。请把它当作本地文件夹项目打开，再派工。没有动你的文件夹。';
  return line;
}

/** A line that ends with what the user can do next: cut short it would lose just that. */
export const tellsNextStep = (line: string): boolean => line.startsWith('未启动：') && line.endsWith('没有动你的文件夹。');
