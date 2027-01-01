# CI 检查与安全门禁（维护说明）

本文说明仓库里每一道自动检查做什么、失败了怎么处理，以及哪些开关只有仓库所有者能在 GitHub 设置里打开。

## 每道检查做什么

表里前四行（`verify`、`rust-kernel`、`rust-kernel-conformance`、`desktop-package`）在 Linux 和 Windows 上是各自的任务；在 macOS 上是同一个任务 `macos` 的四个阶段，见“macOS：四项检查合成一个任务”。`macos` 任务不是每次推送都跑，见那一节的“什么时候跑”。表里 `ci.yml` 各行的“每次推送”，在块分支上，和改动无关的任务不跑检查、直接显示绿，见“块分支的推送：和改动无关的任务不跑检查”。

| 检查 | 文件 | 什么时候跑 | 做什么 |
| --- | --- | --- | --- |
| 主流程 | `.github/workflows/ci.yml`（`verify`） | 每次推送（名字以 `wip/` 开头的分支除外）、每个 PR、手动 | 在 Linux、Windows 两台机器上依次跑 `pnpm lint`、`pnpm typecheck`、`cargo build --release --locked -p agentflagship-kernel`（`pnpm test` 中有脚本测试依赖该二进制）、`cargo fetch --locked`（`pnpm test` 里的许可检查要离线读各平台的 crate）、`pnpm test`、`pnpm build`（时限 40 分钟）。macOS 上的同一套见下文 `macos` 任务，那里多一步磁盘镜像安装演练。 |
| Rust 内核 | `ci.yml` 里的 `rust-kernel` | 同上 | 在同样两台机器上安装 `rust-toolchain.toml` 固定的 Rust 版本，依次跑 `cargo fmt --all --check`（格式）、编译全部测试程序（`cargo test --no-run`）、`cargo clippy --locked --all-targets -- -D warnings`、`cargo clippy --locked -p agentflagship-kernel --all-targets --features fault-injection -- -D warnings`（任何告警都算失败）、`cargo test --locked -p agentflagship-kernel`、`cargo test --locked -p agentflagship-kernel --features fault-injection --test fatal_exit`、`cargo test --locked -p contain`（时限 30 分钟）。内核测试放在一个任务里会撞上时限（Windows 一直如此；Ubuntu 2026-12-31 在慢机器上没有一条测试失败，整个任务却没跑完就被取消），所以两个系统都拆成同样的 `core`、`core-modules`、`core-runs`、`core-carry`、`core-positions`、`core-git`、`core-worktree`、`local`、`local-crash`、`local-states`、`local-runs`、`local-kept`、`local-undo`、`local-lost` 十四个任务（任务名如 `rust-kernel (ubuntu-24.04, local)`、`rust-kernel (windows-2025, local)`），其余几步只在 `core` 里跑；分片见下文。黑盒接口测试在单独的 `rust-kernel-conformance` job 运行。 |
| Rust 内核接口测试 | `ci.yml` 里的 `rust-kernel-conformance` | 同上 | 在 Linux、Windows 上编译 Rust 内核发布版并按分片跑 `pnpm test:kernel-rs --shard`（Ubuntu 为 `1/1`，Windows 拆为 `1/7`–`7/7`；时限 45 分钟）。每个系统的第 1 片另外跑桌面启动器冒烟和升级演练，都用刚编好的内核。 |
| 桌面打包与冒烟 | `ci.yml` 里的 `desktop-package` | 同上 | 在 Linux、Windows 上构建解包态桌面产物（`package:dir`），运行 `verify-packaged-kernel` 校验随包 Rust 内核，核对随包的 npm、crate 和 Electron 许可文件，再运行 `verify-packaged-app` 做解包后启动冒烟（时限 30 分钟）；冒烟结尾会打印启动用时和目录大小，只供参考，不影响结论。 |
| 3D 办公桌与浏览器校验 | `ci.yml` 里的 `verify-desk-browser` | 同上 | 在 Ubuntu 上先编译 Rust 内核发布版与界面、运行 `scripts/delivery-fixture.test.mjs` 夹具自检，再以真实 Chrome 对隔离 Rust 夹具内核运行 10 项浏览器校验：3D 办公桌（`verify-desk-browser.py`）、错误页（`verify-errors-browser.py`）、组织架构导入（`verify-org-browser.py`），以及交付 / 团队 / 历史 / 重连恢复 / 工作台 / 插件 / 定时任务流程（`verify-delivery-browser.py`、`verify-team-browser.py`、`verify-history-browser.py`、`verify-rc-browser.py`、`verify-workbench-browser.py`、`verify-plugins-browser.py`、`verify-schedule-browser.py`）（时限 30 分钟）。 |
| 工作区命令确认 | `ci.yml` 里的 `verify-consent-browser` | 同上 | 环境同上一行，另起一个任务并行跑 `verify-consent-browser.py`：工作区命令的同意按键检查（只有面向按钮的真实操作才能允许执行）。2026-12-30 从 `verify-desk-browser` 拆出（此前两者合在一起贴近 30 分钟时限）。时限 30 分钟。 |
| 小世界与重命名 | `ci.yml` 里的 `verify-world-browser` | 同上 | 环境同上一行，另起一个任务并行跑 `verify-world-browser.py`：小世界的换装、钱包、弹窗和商店检查的前半，以及从四个入口给会话改名。小世界每加一块内容它就更长：2026-12-24 和上一行同在一个任务里时撞上了 30 分钟时限，单独成任务后 2026-12-26 又在慢机器上用到 24 分钟，所以把商店的后半分到下一行。时限 30 分钟。 |
| 商店（后半） | `ci.yml` 里的 `verify-shop-browser` | 同上 | 环境同“3D 办公桌与浏览器校验”，另起一个任务并行跑 `verify-shop-browser.py`：一串连点剩下的几下落在哪里、商店旁边的镜头、“去看看”、两个按钮紧挨着按时镜头归后按的那个（`world_camera_checks.py`）、找东西。商店的哪一部分归哪个脚本只写在 `scripts/world_shop_checks.py` 的 `SHOP_PARTS` 里；漏掉一部分或两边都跑，`scripts/ci-browser-steps.test.mjs` 和两个脚本自己都会失败。时限 30 分钟。 |
| 办公室气泡与代码改动着色 | `ci.yml` 里的 `verify-view-browser` | 同上 | 环境同“3D 办公桌与浏览器校验”，另起一个任务并行跑：`verify-office3d-bubbles.py`（3D 办公室的气泡、心情和午休标记）、`verify-office3d-outline.py`（深色主题里全身黑衣的人对地面的轮廓对比不低于 3，只量余量最小的几处；加 `--all` 量出全表，不用内核）和 `verify-diff-highlight.py`（检查器里带颜色的代码改动，在内核真实的内容安全策略下）。时限 30 分钟。 |
| 打开本地文件夹 | `ci.yml` 里的 `verify-local-folder-browser` | 同上 | 环境同“3D 办公桌与浏览器校验”，另起一个任务并行跑 `verify-local-folder-browser.py`：选普通文件夹、看过说明再同意、导入、询问、报告，以及窗口的每种状态。时限 30 分钟。 |
| 3D 办公室渲染预算 | `ci.yml` 里的 `verify-office3d-perf` | 同上 | 在 Ubuntu 上编译 Rust 内核发布版与界面，用真实 Chrome 跑 `verify-office3d-perf.mjs`：绘制次数、三角形、几何体、贴图、着色器程序和贴图字节数不得超过 `scripts/office3d-budget.json` 的上限，只计数、不看帧率。时限 45 分钟：2026-12-22 实测脚本约 19.5 分钟，加准备共约 22 分钟，留一倍余量。 |
| 依赖审计 | `.github/workflows/security.yml` 里的 `dependency-audit` | 推送到 main、每个 PR、每周一、手动 | 运行 `pnpm audit --json`，再用 `scripts/audit-gate.mjs` 判断：出现没有被白名单覆盖的高危（high）或严重（critical）漏洞就失败；中低危只列出，不拦。 |
| Rust 依赖审计 | `security.yml` 里的 `rust-advisories` | 推送到 main、每个 PR、每周一、手动 | 安装固定版本的 cargo-audit（0.23.0，带 `--locked`），对照 RustSec 漏洞库检查 `Cargo.lock`；有漏洞或警告（例如依赖已停止维护）就失败。目前没有白名单。 |
| 密钥扫描 | `security.yml` 里的 `secret-scan` | 同上 | 用 gitleaks 扫描本次推送或 PR 的提交（定时和手动时扫全部历史），发现疑似密钥就失败。 |
| 静态安全扫描 | `.github/workflows/codeql.yml` | 推送到 main、每个 PR、每周三、手动 | 用 CodeQL（`security-extended` 查询集）分析 JavaScript / TypeScript 代码，结果显示在仓库的 Security 页面。 |
| 性能取数（不是检查） | `.github/workflows/baseline.yml` | 只在推送名字以 `baseline/` 开头的分支时、或手动 | 在三台机器上把解包后的桌面应用启动三次，打印启动各段用时、空闲一分钟后的内存和安装目录大小，再跑一遍内核 bench，结果存成构建产物。只量数，不设门槛，别的检查不依赖它。 |
| 界面截图（不是检查） | `.github/workflows/ui-screenshots.yml` | 推送到 `ui/world` 且改了界面、共享类型或截图脚本时 | 在 Ubuntu 上用真实 Chrome 拍主界面、3D 办公室和小世界面板，拍之前先核对每个场景；有一项不对任务就失败。图片存成构建产物，留 14 天。时限 30 分钟。文件里也写了手动触发，但 GitHub 只给默认分支上有的工作流提供手动运行。 |
| 依赖更新 | `.github/dependabot.yml` | 每周 | 为 npm 依赖、GitHub Actions 和 cargo 依赖自动开更新 PR；npm 和 cargo 的小版本各合并成一组，Actions 合成一组。npm 和 Actions 最多各同时开 2 个，cargo 最多 5 个（每个 PR 都会跑推送那一套 CI，不含 macOS）。 |

所有工作流默认只有读权限，只有 CodeQL 额外拿到“写入安全结果”的权限。

所有用到的 Action 都按完整的提交哈希固定，后面的注释写着对应的版本号（例如 `# v3.0.0`）。升级时由 Dependabot 开 PR，哈希和注释一起改；手动改时用 `gh api repos/<owner>/<repo>/git/ref/tags/<tag>` 查哈希（annotated tag 要再查一层 `git/tags/<sha>`），不要凭记忆写。

## Lint 规则与告警上限

- `pnpm lint` 实际运行 `scripts/lint-budget.mjs`，检查范围是整个仓库：源码、测试和脚本都算。
- 已启用 ESLint 推荐规则、typescript-eslint 推荐规则、React Hooks 规则和无障碍（jsx-a11y）规则。
- `no-control-regex` 只在少数确实要匹配控制字符的文件里关掉（剥离终端转义码、拒绝路径里的控制字符），名单在 `eslint.config.mjs` 的 `controlCharacterFiles`。其他文件仍然检查；只有同样的理由才能往名单里加文件。
- 界面源码里不许用 `dangerouslySetInnerHTML`（`no-restricted-syntax`，报 error）：模型输出、仓库内容和内核返回的文字一律当文字显示。
- 界面代码里已有的 Hooks 和无障碍问题暂时只算告警。每条规则的告警上限记录在 `scripts/lint-budget.json`。
  - 任何错误，或某条规则的告警数超过记录的上限（没列出的规则上限是 0），`pnpm lint` 就失败。问题只能变少，不能变多。
  - 修掉一些告警后，运行 `node scripts/lint-budget.mjs --write` 把更小的数字记下来，和修改一起提交。
  - 不要为了通过检查把数字改大；评审时注意这个文件的变化。
  - `lint-budget.json` 读不到、不是合法 JSON、或里面的数字不是非负整数时，检查直接失败，不会“没有上限就放行”。

### 失败了怎么办

- 报 error：按提示修代码。新规则合入后，其他分支 rebase 到 main 时先在本机跑一次 `pnpm lint`。
- 报某条规则超上限：修掉新增的告警，不要调高上限。

## Rust 内核的接口测试

- `pnpm test:kernel-rs` 不在 `pnpm test` 里，单独运行。它先编译 Rust 内核发布版，再逐个运行 `packages/kernel-conformance/test/` 下的所有接口测试文件（每文件均有超时保护，CI 用 `--shard` 分片并行）。
- Rust 内核自己的测试在 Ubuntu 和 Windows 上按同一份名单分片，分片只写在 `scripts/kernel-unit.mjs` 的 `SHARDS` 里，`ci.yml` 只写分片的名字。每个分片在开跑前（Ubuntu 的 `core` 另有单独一步 `node scripts/kernel-unit.mjs --check`），都会在自己的系统上拿 `cargo test -- --list` 的结果核对：每条测试恰好属于一片，`ci.yml` 里每片恰好一个任务，否则失败。macOS 用同样的十四片，每片一步，只有 `core-runs` 和 `SHARDS` 里排在它后面的各片合成一步（见下文）。Windows 上一片的整个任务超过 22 分钟就再切，不调时限；每多一片，每个系统都多付一次准备和编译（Windows 上 7.5–9.5 分钟）。新加顶层模块时，把它写进 `SHARDS` 里的一片；没写时测试仍会在 `core` 里跑，但这道检查会失败。`orchestrator::` 里新加的模块也一样：必须写进 `ORCHESTRATOR_RUNS`、`ORCHESTRATOR_CARRY`、`ORCHESTRATOR_POSITIONS`（整轮运行、跑得慢的，分别归 `core-runs`、`core-carry`（停下或重启之后接着做）、`core-positions`（职位限制、整批审查、迟到的成果）片）、`ORCHESTRATOR_GIT`（专测 git 出错、变慢、不在的，归 `core-git`）或 `ORCHESTRATOR_CORE`（归 `core-modules`），否则这道检查和 `scripts/kernel-unit.test.mjs` 都会失败；名字以这几个名单里某一项或 `local_` 开头的算已经写了。已有模块里新加的慢测试，检查看不出来。
- `rust-kernel` 和 `rust-kernel-conformance` 的 Windows 任务从编译前到测试结束，后台每 3 秒记一行机器状态：CPU、等待运行的线程数、可用内存、还没写盘的缓存、各盘的队列和读写量、Defender（`MsMpEng`）用掉的 CPU、最忙的几个进程；结束后打印在“Print the samples of the machine”这一步的日志里。它是给“整台机器停住几十秒，正在跑的命令撞上时限”留证据的：测试失败时，拿失败的时刻去对这份记录（时间都是 UTC）。`gap_s` 明显大于 3，说明采样器自己也停住了。记录由 `scripts/ci-sample.ps1` 完成，只看不改；全部 `ci.yml` 里只有它的两步可以带 `continue-on-error`，`scripts/kernel-unit.test.mjs` 看着这一条。
- 这两种任务在 Windows 上把 `TEMP`、`TMP` 指到工作盘上每轮新建的文件夹（“Put temporary folders on the work disk”），因为测试的小文件原先都落在系统盘，而系统盘时常让所有人等上几十秒。这个文件夹的权限设成和原来的临时文件夹一样、能往下继承：工作盘本身不给继承，那里“不许看这个文件夹”的测试挡不住文件夹里面的东西。有几条测试在工作盘上通过了也不说明什么或会漏掉系统盘联接覆盖，所以在系统盘上再跑一次：三条查 8.3 短文件名的、三条隔着系统盘默认临时目录下联接操作工作树的（`worktree::removing`）和一条要有第二个盘的（`core` 分片），以及一个临时目录路径里带短名（`RUNNER~1`）的黑盒文件（第 1 份）。新写的测试如果要短文件名、第二个盘或系统盘，加进那两步。位置和名单都由 `scripts/kernel-unit.test.mjs` 逐字看着。
- 所有测试文件必须全部通过（平台专属用例按平台规则跳过）。
- 本地运行需要先装好 Rust（版本见 `rust-toolchain.toml`）。

## 浏览器校验：分任务、字体、用时

- 哪个任务跑哪几项、按什么顺序，写在 `scripts/ci-browser-steps.test.mjs` 的 `CHECKS` 里，测试拿它和 `ci.yml` 逐条比对。新加一项校验或把一项挪到别的任务时，两处一起改；少一项、多一项、换了命令、加了 `continue-on-error` 都会失败。
- 中文字体由 `.github/actions/cjk-fonts` 安装：软件包的地址和 SHA-256 固定在 `font-package.json`，先从 Actions 缓存取，没有才从 Ubuntu 镜像下载一次（61 MB）。装完核对系统能找到那几种字体，找不到就失败，不会用缺字的页面跑出假结果。
- 装字体这一步的时限是 5 分钟。它超时说明 Ubuntu 镜像慢或缓存取不下来，不是代码出错，后面的校验也还没有跑。
- 缓存按分支存：一个分支第一次运行，或缓存被挤掉之后（整个仓库上限 10 GB，最久没用的先删），仍要下载一次。
- 每项校验结束时在日志里打印自己的秒数；任务最后一步 `Step times` 把它们列成表，放在运行的摘要页。被时限切断的那一项写作 `cut off`。

## 块分支的推送：和改动无关的任务不跑检查

推送到块分支时，`ci.yml` 的每个任务（`macos` 除外）在 checkout 之后先问一句：这个分支从 `integration/stage1-merged` 分出来（`git merge-base`）以后的改动，和本任务有没有关系？没有关系，后面的步骤全部跳过，任务马上结束。

**并入门槛不变：预备分支（`integration/next`）和正式分支（`integration/stage1-merged`、`main`）的推送永远全量，含 macOS 的手动轮永远全量，PR 也永远全量。**

**块分支上的绿不等于“全部检查都过了”。** 没跑检查的任务也显示成绿。块分支的一轮只说明跑了检查的那些任务通过，不能当并入或发布的依据；全量结果只看预备分支、正式分支和手动轮。

| 只改了 | 跑检查 | 不跑检查 |
| --- | --- | --- |
| 界面（`packages/ui/**`、浏览器校验脚本） | `verify`、`desktop-package`、七个浏览器任务 | `rust-kernel`、`rust-kernel-conformance` |
| 内核、内核接口测试、契约文档、`packages/shared/**` | 全部（浏览器任务和打包都要起真内核） | 无 |
| 桌面端（`packages/desktop/**`、`scripts/verify-packaged-*`） | `verify`、`rust-kernel-conformance`（它的第 1 片跑桌面启动器）、`desktop-package` | `rust-kernel`、七个浏览器任务 |
| `README.md`、`CHANGELOG.md`、`docs/releases/**` | `verify`、`desktop-package`（打包时核对版本说明） | 其余全部 |
| 其他文档（`docs/**`、根目录的说明文件、`examples/**`、`promo-video/**`） | `verify` | 其余全部 |
| `.github/**`、根目录的包清单和配置、公共脚本、任何没有归类的路径 | 全部 | 无 |

- 改了几类就取并集。路径归哪组、任务看哪几组，只写在 `scripts/ci-changes.json`；判断逻辑在 `scripts/ci-changes.mjs`；`scripts/ci-changes.test.mjs` 拿它们和 `ci.yml` 核对。
- **拿不准就跑全部检查**：取不到历史、找不到基底、和基底没有差别、有没归类的路径、脚本自己出错或超过 100 秒，都算有关。只有脚本正常结束、并且一字不差地只回答了 `skip=true`，才不跑检查。
- **怎么看哪些任务没跑检查**：打开运行的摘要页。没跑的任务各写一行“本任务这一轮没有跑检查”，并各有一条提示；`verify`（Linux）那一段是整轮的汇总：基底、命中的组、哪些任务没有跑检查。`verify` 自己从不省略。
- **裁剪过的一轮长什么样**（以只改界面为例）：
  - `rust-kernel` 和 `rust-kernel-conformance` 的各个任务里，判断那一步成功，它后面的步骤全是 skipped。
  - `verify`（Linux）的汇总写明 11 种任务里有 2 种没有跑检查，并列出名字。
  - 任务列表和整轮结论仍然显示绿，光看 success 分不出来。所以并入只认 `integration/next` 那一轮或手动轮。
- 为什么不用一个单独的任务来判断、把无关的显示成“已跳过”：其余任务都得等它，队长的时候每个任务等于排两次队，而多数块本来就要全量。
- **新加任务**：写进 `ci-changes.json` 的 `jobs`，照别的任务在 checkout 后面放上 `id: scope` 那一步。**新加步骤**：带上 `if: steps.scope.outputs.skip != 'true'`；本来有条件的写成 `steps.scope.outputs.skip != 'true' && (原条件)`。只认这几种写法，漏了或写成别的，测试失败。
- **新加顶层目录或文件**：归进一组，否则测试失败（在那之前它按全量算）。
- **内核或黑盒测试新读了自己目录以外的文件，要人工确认它归进了 `kernel`。** 守卫是搜文字的，只认这几种写法，认出来而没归组才会失败：
  - Rust：字面量里的 `"../../…"`（`include_str!`、`concat!`、`.join`），以及用到 `CARGO_MANIFEST_DIR` 的文件里 `.join("..")`、`.parent()`、`.join("目录/文件")` 连成的一串。
  - 黑盒测试：`path.join(repoRoot, '…', …)`、`${repoRoot}/…`、`'../../…'` 这样的相对路径。
  - 别的写法（路径放在变量或常量里、`format!`、循环拼出来、只写一个顶层目录名）守卫看不见，不会失败。漏了的话，块分支上可能少跑任务，要到预备分支的全量轮才红。
- 要在块分支上看全量结果，手动运行一次 CI（它会同时跑 `macos`）。
- 从旧提交开出的块分支，用的是它自己那份 `ci.yml`，合入这条规则之前仍跑全量。

## 哪些推送不跑、哪些会被取消

- **只想把分支存到 GitHub 上、不想跑 CI**：推到名字以 `wip/` 开头的分支。`ci.yml` 不在那里跑，所以那里没有绿也没有红，不能当任何结论。要全量结论时，对任何分支手动运行，或看 `integration/next`、`integration/stage1-merged`、`main` 上的那一轮。推到别的名字（包括其他 `integration/…`）只算块分支，得到的可能是裁剪过的一轮，见上一节。从 `wip/` 分支开的 PR 照常跑。
- **同一个块分支或 PR 又有新推送时，旧的那轮自动取消**，只有最新的提交有结论。
- **不会被取消的**：手动运行，以及 `main`、`integration/stage1-merged`、`integration/next` 的每一次推送。

## 构建缓存：谁写、写什么

GitHub 给整个仓库 10 GB，超过就先删最久没用的。一个分支只能读自己的和默认分支（`main`）的缓存，**读不到别的分支的**，所以块分支不能借用 `integration/next` 的缓存。

| 缓存 | 约多大 | 谁写 |
| --- | --- | --- |
| `rust-debug-v2`（`rust-kernel` 用） | 改动前 1.6 GB | 只有 `main`、`integration/stage1-merged`、`integration/next`；写之前用 `cargo clean -p` 去掉本仓库自己的两个包和它们的增量编译文件（每次都会重编，存了没用） |
| `rust-release` | 200 MB | 每个分支：同一轮里先编完的任务存，后面的十几个任务用 |
| pnpm 依赖、中文字体 | 80 MB、61 MB | 每个分支：很小，不值得限制 |

- 块分支的 `rust-kernel` 每次都从头编依赖。改动前它们也几乎如此：2026-12-24 的 22 轮块分支里，88 次读 `rust-debug` 只命中 6 次。没有缓存时最慢的一次是 1241 秒，时限 30 分钟。
- **存不存只看编译，不看测试**：最后一个编译步骤成功就存，测试红了、超时了都不影响；有东西没编译成的不存，免得存下缺一半的。`rust-kernel` 为此先用 `cargo test --no-run` 把全部测试程序编完，后面的测试步骤只管跑。原因：2026-12-25 的运行 51786894460 没有缓存，`macos` 第 2 阶段因此超时，超时又让缓存存不上，下一轮还是没有。
- `macos` 的四个阶段都在最后一个编译步骤之后立刻存。Linux / Windows 的 `rust-kernel` 仍放在任务最后（存之前要删掉自己的包，删了再跑测试就得重编），所以整个任务撞上 30 分钟被取消时仍然存不上。分片之后由 `core` 一片存，它不再等其余各片的测试。2026-12-31 Ubuntu 还没分片时，`integration/next` 的一轮就是这样没存上的。
- 键里的 `v2` 是内容版本：改了存什么就加一，旧的不再被读到，由 GitHub 自己删掉。`macos` 任务仍用没有版本的旧键。
- 规则由 `scripts/ci-cache.test.mjs` 核对；换集成分支时一起改。
- `macos` 任务只在手动运行时跑，在自己的 Mac 上不用这些缓存；在 GitHub 的机器上，它自己存的缓存没有去掉本仓库的包。

## macOS：四项检查合成一个任务

macOS 只有一个任务 `macos (机型)`，只由手动运行触发，在一台机器上依次跑四个阶段。它们就是 Linux / Windows 上的四个同名任务，步骤一样：

| 阶段 | 内容 | 时限 |
| --- | --- | --- |
| `1/4 verify` | lint、类型检查、内核发布版、`pnpm test`、`pnpm build`、磁盘镜像演练 | 40 分钟 |
| `2/4 rust-kernel` | 格式、两次 clippy、内核测试（和 Windows 一样的十四片，六步）、`fatal_exit`、`contain` | 每步各按 30 分钟算，见“怎么看结果” |
| `3/4 rust-kernel-conformance` | 全部黑盒接口测试（`1/1`）、桌面启动器、升级演练、磁盘镜像 | 45 分钟 |
| `4/4 desktop-package` | 打包解包态桌面程序，核对内核和许可文件，启动一次 | 30 分钟 |

**为什么合并**：GitHub 的 macOS 机器不够，同时排四个任务时大多数拿不到机器，排队约 15 分钟后被取消（注记：`The job was not acquired by Runner of type hosted even after multiple attempts`），什么都没验证。换机型不解决问题：

- 运行 51429756123（Intel，`22dba99d`）：四项里只有 `desktop-package` 拿到机器并通过，另三项试了两次都没拿到。
- 运行 51544727482（Apple 芯片，同一提交）：四项都没拿到，GitHub 注明 Apple 芯片机器容量不足。

合并后只需要拿到一次机器。如果 `macos` 任务“已取消”而且没有任何步骤，就是没拿到机器：这一轮 macOS 没有验证，不是通过，也不是代码出错。

**什么时候跑**

| 触发 | macOS |
| --- | --- |
| 推送（`wip/` 以外的任何分支）、PR | 不跑，任务 `macos (none)` 显示为“已跳过”（skipped）；Linux 和 Windows 各项照常（块分支上和改动无关的不跑检查） |
| 手动运行（任何分支） | 由输入 `macos` 决定，默认 `self-hosted`（自己的 Mac），可选 `macos-15-intel`、`macos-15` |

**推送的 CI 全绿不包括 macOS。** 要 macOS 的结论，就在同一个提交上手动运行一次，并看到 `macos` 任务真的跑完并通过；“已跳过”不算。发布脚本 `scripts/release.mjs` 也按这条查，缺了就拒绝。推送不要 Mac 的原因：

- GitHub 的 Intel 机器快慢差一倍。三轮的“release 编译 / 内核测试 / 黑盒测试”是 4:18 / 12:30 / 25:18（通过）、6:37 / 15:44 / 28:45、8:34 / 超过 16 分 / 超过 31 分（运行 51904818746，超时时测试仍在逐条通过）。时限不调高，所以慢机器上跑不完。
- GitHub 的 Apple 芯片机器（`macos-15`）基本分不到。
- 自己的 Mac 不常驻，推送若要求它，任务会一直排队。

手动运行前先确认自己的 Mac 上的运行器在线，否则任务会排队等它。

**自己的 Mac（`self-hosted`）**：手动运行的默认机型。任务会送到登记了标签 `self-hosted, macOS, ARM64, af-ci` 的机器。

- 只有手动运行（`workflow_dispatch`，要有仓库写权限）能到这台机器；其他任何事件在 `runs-on` 的表达式里都得不到它的标签。`scripts/ci-macos.test.mjs` 核对这一点，也核对别的任务和别的工作流都没有用到它。
- **`ci.yml` 挡不住 fork 来的 PR**：PR 用的是它自己带来的工作流文件，可以把 `runs-on` 改成这台机器。能挡住的是仓库设置：登记机器之前，把 Settings → Actions → General 里 fork PR 的审批改成 “Require approval for all external contributors”，并且批准前先看 PR 有没有改 `.github/`。
- **机器上只需要 Xcode 命令行工具和 rustup**（macOS 自带的命令除外）。Node 不用装：`[own Mac] Node` 在 `pnpm/action-setup` 之前按 `.node-version` 装到运行器的工具缓存里（安装 pnpm 的脚本要调用 `node`），整个任务只装这一次，四个阶段共用；版本不变就不再下载。GitHub 的机器自带 Node，仍走原来的 `[setup] Node`。工作流里不要用 `gh`、`python`、`brew`、`cmake` 这类机器上没有的命令。
- **每台 Mac 跑的测试相同**。隔离测试 P3 和 D1 要用免密 sudo，所以运行器的账户必须能执行 `sudo -n true`；做不到时 `scripts/kernel-rs.mjs` 直接失败并写明原因，不会少跑。
- 因为要给免密 sudo，运行器放在专用的虚拟机里，不要装在日常使用的账户里。
- **和 GitHub 之间尽量少传**：不用 GitHub 的构建缓存（取、存都跳过，Node 那一步也不带缓存）。编译产物留在 `~/Library/Caches/agentflagship-ci/target-<系统>-<架构>-<工具链和 Cargo.lock 的哈希>`，四个阶段和以后各轮共用；哈希变了，旧的在任务开头删掉，超过 30 GB 也清掉重来。pnpm 的包放在旁边的 `pnpm-store`。
- 四次 checkout 都由 `actions/checkout` 自己清工作区（`git clean -ffdx`、`git reset --hard`），`.git` 留着，所以只取新的提交。账户自己的 `~/.cargo`、`~/Library/Caches`、`~/.agenthub` 不动。
- 因为产物共用，后面的阶段可以用前面编好的东西，这一点和 GitHub 的机器不同。
- **本仓库自己的包每轮重新编译**：时钟往回跳过之后，cargo 会把上一轮编的程序当成新的。所以装好工具链后先用 `cargo clean -p` 清掉 `agentflagship-kernel` 和 `contain`，依赖留着。代价是每轮多编译约 2.5 分钟（12 核虚拟机上发布版 45 秒、测试 62 秒、两次 clippy 40 秒）。
- **上一轮或前一阶段留下的进程**：任务开头和第 2–4 阶段开头各清一次（只清命令行里带本任务工作区或编译目录的），先 TERM 再 KILL；还有剩的就失败，并写出 pid。测试自己起的进程由测试自己收尾（`packages/kernel-conformance/src/leftovers.ts`），包括用 sudo 起的；收不干净，那条测试就失败。
- **手动运行谁也不取消**：同一分支再手动运行一次，两轮都跑完，自己的 Mac 一次接一个。不要的那轮要自己取消；被取消的那轮不能当证据。
- **任务前后各清一次场**（`scripts/own-mac-clean.mjs`，只在自己的 Mac 上）：任务被取消或超时后，临时文件夹里的测试文件夹和没结束的程序会留到下一轮。
  - 只删临时文件夹里属于本账户、名字和本仓库测试或 CI 脚本起的完全一样的文件夹（名单 `TEMP_NAMES`，连后缀的形状也要对）。产品自己起的名字不在名单里：`agentoffice-run-…` 这类可能是用户的工作树。
  - 只结束程序文件在本次检出目录或编译目录里的进程，先 TERM 再 KILL。进程名、命令行里的路径都不算数，所以用 `node` 跑本仓库脚本的进程只列出来、不动。
  - 认不准的打印 `left alone`，不影响结论。认得出却清不掉的（结束不了、删不掉、文件夹正被认不准的进程使用），列出来并让这一步失败。
  - 开头那步失败，说明机器不干净，后面什么都不跑：按日志列出的 pid 和文件夹到机器上处理，再重新手动运行。结尾那步失败，说明这一轮留下了清不掉的东西。
  - 新加一种临时文件夹名时写进 `TEMP_NAMES`；没写的不会被删，结尾会打印出来。
- **离线的 `ci-mac` 也登记了同样的标签**，它一上线就会和 `ci-vm` 一样接单。只想用其中一台时，另一台不要启动运行器，或在仓库设置里去掉它的 `af-ci` 标签。
- 编译最多用 16 个并行任务（`CARGO_BUILD_JOBS`）。代理和镜像站在运行器的环境里设，工作流不设也不改。
- 运行日志是公开的。主目录的路径在日志里换成 `***`，但运行器自己会打印电脑名，文件属主名也可能出现，所以账户名和电脑名不要用真名。

- 只看触发方式的条件写在 `macos` 任务的 `if:` 里，`scripts/ci-macos.test.mjs` 核对它。
- GitHub 用的是被推送的那个提交里的 `ci.yml`：从旧提交开出的分支，合入这条规则之前，推送仍可能要 Intel Mac。
- `scripts/ci-macos.test.mjs` 还记着整个 `macos` 任务（除 `if:` 外）的 SHA-256。有意改这个任务时，把测试报出的新值写进去。

**怎么看结果**

- 一个阶段失败，后面的阶段照样跑，各自给出结论；任何一个阶段失败，整个任务就失败。四个阶段的结论列在运行的摘要页；日志里搜 `=====` 能找到每个阶段的开头和结论。
- 除内核测试的各片外，阶段内部是一步接一步：前一步失败，同阶段后面的步骤跳过（和原来的单独任务一样）。
- 日志里“Time left”一步写着下一步最多能跑几分钟：一个阶段的总时间不会超过上表的时限，内核测试例外：
  - 六步一步接一步跑（`core-runs` 和 `SHARDS` 里排在它后面的各片是一步），一步失败不影响后面的步，也不影响 `fatal_exit` 和 `contain`；任何一步失败，这个阶段就失败。
  - 每步能用的分钟数，都等于内核测试还是一整步时能得到的分钟数：阶段的 30 分钟减去之前用掉的，再减 6 分钟预留。每步开始时，时钟拨回第一步开始的时候。这和 Windows 上每个任务各有 30 分钟是同一条规则，任何一步的时限都没有调高。
  - 所以整个任务的时限是 40 + 6 × 30 + 45 + 30 = 295 分钟（步数 × 30，其余三项各一次）。Windows 在 `core-runs` 之后又多了八个任务，这里没有跟着加时间：它们和 `core-runs` 在自己的 Mac 上是一步，估计合起来 7–8 分钟。
- 在 GitHub 的机器上，第 2–4 阶段开始前会清空工作区、cargo 下载目录和 Electron 下载目录，重新检出、重新安装依赖，所以前一阶段留下的东西不会掩盖后一阶段的问题。共用的只有 Node、pnpm 和它的下载仓库、Rust 工具链，以及按锁文件保存的构建缓存。

**改步骤时**：改了 `verify` 等四个任务里 macOS 也要跑的步骤，要在 `macos` 任务里一起改；`scripts/ci-macos.test.mjs` 会逐步核对，漏改就失败。这四个任务里带 `if: runner.os == 'macOS'` 的步骤不再执行，只用来做这个核对。

**怎么手动运行**：Actions → CI → Run workflow，选分支，`macos` 选机型。其余任务也会一起跑；它和同一分支的推送、别的手动运行都互不取消。桌面产物的架构跟着机器走：Intel 机器打出 `release/mac`（x64），Apple 芯片机器打出 `release/mac-arm64`。

**Mac 上最近的结果**（截至 2026-12-26；有新结果后请更新）：

- 自己的 Mac（Apple 芯片，`self-hosted`）：运行 51967621449，提交 `699ab725`，四个阶段全部通过，`macos` 任务用时约 43 分钟；同一轮的 Linux 和 Windows 各项也全部通过。
- GitHub 的 Intel 机器：最后一次四个阶段全过是运行 51879331083（2026-12-26，提交 `6300481e`）；之后的 51904818746（`467542bd`）撞上时限失败。改成只由手动触发以后，还没有在 Intel 上跑过。
- GitHub 的 Apple 芯片机器（`macos-15`）：12-25 和 12-26 的三次手动运行都没有等到机器，被取消。

## 依赖审计与白名单

`scripts/audit-gate.mjs` 读 `pnpm audit --json` 的输出（pnpm 12 的格式：`advisories` 下每条有 `github_advisory_id`、`module_name`、`severity`），按下面的规则判断：

- 中危、低危：只在输出里列出（`below gate:`），不失败。
- 高危、严重：必须被 `scripts/audit-allowlist.json` 里的一条覆盖，否则失败（`FAIL: new ...`）。“覆盖”要同时满足：
  1. GHSA 编号相同；
  2. 包名相同（`package` 等于报告里的 `module_name`）；
  3. 报告里的严重度不高于白名单记的严重度。白名单记的是 high、实际变成 critical，就不再放行，要重新评估后改条目；
  4. 还没过期。
- 审计输出不是报告（比如 registry 出错时的错误 JSON）、文件读不到或不是合法 JSON、白名单读不到或格式不对：一律失败，不会放行。

### 白名单怎么写

每一条都必须有：

| 字段 | 要求 |
| --- | --- |
| `id` | GHSA 编号，例如 `GHSA-mrhx-c7xc-m3w5` |
| `package` | 受影响的包名，和 `pnpm audit` 报的 `module_name` 一致 |
| `severity` | `high` 或 `critical`，写评估时的严重度 |
| `reason` | 为什么暂时不能修、什么时候怎么修（至少 20 个字符） |
| `expires` | 到期日，`YYYY-MM-DD`，必须是真实存在的日期 |

### 到期

- 到期日当天仍然放行，第二天起这一条失效，所有 PR 和每周定时运行都会失败。日期按日历日比较（UTC），不是按字符串比较。
- 到期前 30 天起，每次运行都会在输出里打出 `WARNING: allowlist entry expiring soon: ...`，并在 GitHub 运行摘要页上显示一条警告（`::warning::`），但不失败。看到警告就该处理：升级修掉，或者重新评估后把到期日往后改，并在 `reason` 里写明新的判断。
- 漏洞修好、不再出现时，检查会提示 `allowlist entry no longer reported, remove it`，把这一条删掉。
- 目前只有一条：zod 3 的高危问题（GHSA-mrhx-c7xc-m3w5），修复只在 zod 4；现在只有 `eslint-plugin-react-hooks` 间接用到它（只在跑 lint 时用，不随应用分发），等升级那个插件时一起处理，到期日 2027-03-31（2027-03-01 起开始警告）。

### 本机怎么跑

```
pnpm audit --json > audit.json      # 有任何漏洞时这一步退出码非 0，正常
node scripts/audit-gate.mjs audit.json
```

`--allowlist <文件>` 和 `--today YYYY-MM-DD` 只用于测试。

## 密钥扫描误报

- 推送和 PR 只扫本次的提交；定时和手动运行扫 fork 上所有分支的全部历史，所以别的分支里的问题也会让它失败。
- 失败时先看日志里的 `File`、`Line`、`Commit`：确实是真密钥，就立即作废那个密钥，再处理历史；确认不是密钥（测试里编的样例值等），就把日志里的 `Fingerprint` 加进仓库根目录的 `.gitleaksignore`，上面一行写明理由。
- 指纹里带提交号：同一处内容被 rebase 或 cherry-pick 成新提交后，要为新提交再加一行。
- 现有的三条：RFC 6455 的 WebSocket 示例握手密钥（两处测试），和 Rust 日志脱敏测试里编造的密钥样子的字符串。

## 只有仓库所有者能打开的开关

以下设置在 GitHub 仓库的 Settings 里，代码改不了，需要所有者手动打开：

1. **在 fork 上启用 Actions**：fork 默认不运行工作流。打开仓库的 Actions 页面，点“I understand my workflows, go ahead and enable them”。定时任务（每周的审计和 CodeQL）在 fork 上也需要单独确认启用。
2. **Dependabot 提醒和安全更新**：Settings → Code security → 打开 Dependabot alerts 和 Dependabot security updates。`dependabot.yml` 只管定期更新，不打开这里就收不到漏洞提醒。fork 上 Dependabot 的定期更新默认也是关的，需要所有者打开。
3. **密钥扫描**：Settings → Code security → 打开 Secret scanning（公开仓库免费），建议同时打开 Push protection，推送含密钥的提交时直接拦下。这和工作流里的 gitleaks 互为补充。
4. **gitleaks 许可证**：仓库属于个人账号时不需要；属于组织时 gitleaks-action 要求在仓库 secrets 里配置 `GITLEAKS_LICENSE`，否则 `secret-scan` 会失败。
5. **CodeQL 结果**：公开仓库可直接使用。如果 Settings → Code security 里已经开了 CodeQL 的“默认设置”，要么关掉默认设置，要么删掉 `codeql.yml`，两者同时存在时上传会冲突。
6. **分支保护**：Settings → Branches 给 main 加规则，把 `CI`、`Security`、`CodeQL` 设为合并前必须通过。

## 注意

- `security.yml` 和 `codeql.yml` 只在推送到 main、PR、定时和手动时运行，普通分支推送不会触发。第一次运行时请看一下日志：审计门列出的条目是否和本机一致，gitleaks 有没有新的误报（处理方法见上面“密钥扫描误报”）。
- 每周定时运行失败时，GitHub 只通知仓库所有者。
- 推送和 PR 都不跑 macOS；手动运行 `CI` 才跑，默认在自己的 Mac 上，见上面“什么时候跑”。
