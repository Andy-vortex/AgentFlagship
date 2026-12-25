// How to get Git onto this computer, for someone who has never heard of it. Text only: the app never runs
// or downloads anything, the user copies a command or opens the official page. Commands and pages are the
// ones git-scm.com/install lists. Shown by GitInstallGuide.tsx.

export type GitGuideSystem = 'windows' | 'macos' | 'linux';

/** The kernel decides (MIN_GIT in crates/kernel/src/git_version.rs); the test holds this to it. The screen has it from here only. */
export const GIT_MIN_VERSION = '2.36';

/** The only hosts the guide links to; the test holds every link to this list. */
export const GIT_GUIDE_HOSTS: readonly string[] = ['git-scm.com', 'brew.sh'];

export interface GitGuideCommand {
  /** Which system or tool the command is for, shown above it and read out by its copy button. */
  label: string;
  command: string;
}

export interface GitGuideWay {
  title: string;
  /** What to do before and after, in order. */
  steps: string[];
  commands: GitGuideCommand[];
  link?: { label: string; url: string };
}

export interface GitGuide {
  title: string;
  intro: string;
  ways: GitGuideWay[];
  /** After installing. */
  after: string;
}

/** The system to explain: the desktop shell's own answer, else what the browser says (`navigator.platform`). */
export function gitGuideSystem(desktop: string, browserPlatform: string): GitGuideSystem {
  if (desktop === 'windows' || desktop === 'macos' || desktop === 'linux') return desktop;
  if (/^Mac/i.test(browserPlatform)) return 'macos';
  return /^Win/i.test(browserPlatform) ? 'windows' : 'linux';
}

const installer = (old: boolean): GitGuideWay => ({
  title: old ? '下载新版安装程序' : '下载安装程序',
  steps: [
    '打开 Git 官网的 Windows 下载页，下载安装程序（Setup）。',
    `双击下载好的文件，每一步都用默认选项，一直点 Next，最后点 Install。${old ? '它会直接替换旧版本。' : ''}`,
  ],
  commands: [],
  link: { label: '打开 Git 官网下载页', url: 'https://git-scm.com/install/windows' },
});

function ways(system: GitGuideSystem, old: boolean): GitGuideWay[] {
  switch (system) {
    case 'windows':
      return [
        installer(old),
        {
          title: `或者用命令${old ? '更新' : '安装'}`,
          steps: ['在开始菜单里搜「终端」或「PowerShell」并打开，粘贴下面的命令，按回车。'],
          commands: [{ label: 'winget', command: `winget ${old ? 'upgrade' : 'install'} --id Git.Git -e --source winget` }],
        },
      ];
    case 'macos': {
      const brew: GitGuideWay = {
        title: old ? '用 Homebrew 装一个新的' : '或者用 Homebrew 安装',
        steps: ['已经在用 Homebrew 的话，在「终端」里运行下面的命令；还没有的话，先照它官网的说明装好。'],
        commands: [{ label: 'Homebrew', command: 'brew install git' }],
        link: { label: '打开 Homebrew 官网', url: 'https://brew.sh/' },
      };
      if (old) {
        return [
          { title: '更新系统自带的那份', steps: ['打开「系统设置」→「通用」→「软件更新」，把列出的「Command Line Tools」更新装上。没有列出的话，用下面的办法。'], commands: [] },
          brew,
        ];
      }
      return [
        {
          title: '用系统自带的方式安装',
          steps: ['按 Command＋空格，输入「终端」，按回车打开它；粘贴下面的命令，再按回车。', '在弹出的窗口里点「安装」，等它装完。'],
          commands: [{ label: '苹果命令行工具', command: 'xcode-select --install' }],
        },
        brew,
      ];
    }
    case 'linux':
      return [
        {
          title: old ? '用系统的软件包管理器更新' : '用系统的软件包管理器安装',
          steps: ['打开终端，运行和你的系统对应的那一条，按提示输入登录密码（输入时屏幕上不会显示）。'],
          commands: [
            { label: 'Ubuntu / Debian', command: 'sudo apt update && sudo apt install git' },
            { label: 'Fedora', command: `sudo dnf ${old ? 'upgrade' : 'install'} git` },
            { label: 'Arch Linux', command: old ? 'sudo pacman -Syu git' : 'sudo pacman -S git' },
            { label: 'openSUSE', command: `sudo zypper ${old ? 'update' : 'install'} git` },
          ],
        },
        {
          title: old ? '更新完还是太旧' : '装好的版本太旧，或者是别的系统',
          steps: ['较老的系统自带的 Git 可能达不到要求。官网的说明里有更多系统的命令，Ubuntu 还有装到较新版本的办法。'],
          commands: [],
          link: { label: '打开 Git 官网的 Linux 说明', url: 'https://git-scm.com/install/linux' },
        },
      ];
  }
}

/** `foundVersion` is `LocalFolderInspection.gitVersion`: null when there is no Git, else the version that is too old. */
export function gitInstallGuide(system: GitGuideSystem, foundVersion: string | null): GitGuide {
  const old = foundVersion !== null;
  return {
    title: old ? '这台电脑上的 Git 太旧了' : '还需要一个小工具：Git',
    intro: old
      ? `现在装的是 ${foundVersion}，需要 ${GIT_MIN_VERSION} 或更新的版本。照下面任选一种办法更新一次就行，Git 是免费的。`
      : `成员的改动靠 Git 来记录和核对，这台电脑上还没有找到它。照下面任选一种办法装一次就行，它是免费的，以后不用管它。版本要 ${GIT_MIN_VERSION} 或更新。`,
    ways: ways(system, old),
    after: `${old ? '更新' : '装'}好后回到这里，点「重新检测」。如果结果没有变，把本软件完全退出再打开。`,
  };
}
