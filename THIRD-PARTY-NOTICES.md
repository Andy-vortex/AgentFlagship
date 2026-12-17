# 第三方内容说明 · Third-party notices

本文列出仓库里**不是通过 npm 安装**的第三方或来源需要说明的内容：每项写明路径、是什么、许可和来源。按 `main` 分支提交 `eb275b6` 核对（2026-12-18）。“来源未能从仓库内确认”表示仓库里的文件、许可文本和 Git 历史都不足以说明它从哪里来；这里不做猜测。

项目自有代码采用 [MIT 许可证](./LICENSE)（版权归 19871017）。npm 依赖各自带有许可文件，随依赖一起安装，不在本文范围内。

## 1. 内置 3D 办公室引擎（Magpie）

| 项 | 内容 |
| --- | --- |
| 路径 | `packages/ui/src/vendor/magpie-scene3d.js`、`packages/ui/src/vendor/magpieScene3dBridge.ts` |
| 是什么 | 3D 办公室场景脚本（经典脚本，暴露全局 `AgentOfficeScene3D`）及其 TypeScript 桥接 |
| 许可 | MIT，许可文件 [`packages/ui/src/vendor/MAGPIE-AGENT-OFFICE-LICENSE.txt`](./packages/ui/src/vendor/MAGPIE-AGENT-OFFICE-LICENSE.txt)，版权行 `Copyright (c) 2026 QingJ01`。许可文件没有写明它覆盖目录里的哪些文件。 |
| 文件自述 | 脚本开头写着“Agent Office 3D — a real WebGL office scene for the magpie page”，版本常量 `VERSION = "1.0.0"`；并保留了 three.js r169 的 MIT 声明（“Copyright © 2010-2024 three.js authors”），说 three.js 打包在 `page/three.min.js`。 |
| 来源 | 来源未能从仓库内确认。三个文件由上游首个提交 `f6b5647`（2026-12-05）加入，提交说明没有提到出处。 |
| 本地修改 | 有。`magpie-scene3d.js` 之后在 `fc0e2dd`（2026-12-07，新增 2947 行、删除 315 行，同时改了桥接文件）和 `4df8c65`（2026-12-08，新增 71 行、删除 8 行）中被修改。首版不加载任何 `.glb`，当前版本从 `/models/` 加载 GLB 模型。 |
| 与文件自述不符之处 | ① 本仓库没有 `page/three.min.js`；three.js 来自 npm 依赖 `three`（`^0.169.0`），由桥接文件挂到全局（`magpieScene3dBridge.ts` 第 156 行）。② 自述说“every asset here is procedural”，与当前版本加载 GLB 模型不符。 |
| 随包分发 | 桌面安装包把许可文件复制为 `MAGPIE-AGENT-OFFICE-LICENSE.txt`（`packages/desktop/package.json` 的 `extraResources`）。构建出的界面脚本保留了 three.js 声明，但不含 QingJ01 的版权行；内核直接托管界面目录时不附带这份许可文件。 |

## 2. 3D 模型（`packages/ui/public/models/`）

该目录下只有一份许可文件 [`LICENSE-CC0.txt`](./packages/ui/public/models/LICENSE-CC0.txt)。它是一段摘要，不是 CC0 1.0 的完整法律文本，内容是：Kenney 3D 素材，CC0 1.0；“Furniture Kit (23 GLB models in ./furniture/)”；“Mini Characters (8 animated GLB character models + Textures/colormap.png in ./characters/)”；来源 Kenney.nl，GLB 镜像 `github.com/shorepine/kenney`。

整个目录由上游提交 `fc0e2dd`（2026-12-07）一次加入，之后没有修改。逐项核对结果：

| 路径 | 数量 | 文件里能看到的信息 | 许可与来源 |
| --- | --- | --- | --- |
| `characters/*.glb`、`characters/Textures/colormap.png` | 8 个 GLB + 1 张贴图 | GLB 生成工具记为 `UnityGLTF`，都引用 `Textures/colormap.png`，各含 32 段动画 | 与许可文件描述一致：许可文件写的是 CC0，来源 Kenney。 |
| `furniture/` 中 16 个小文件：`bear`、`books`、`coatRackStanding`、`computerKeyboard`、`computerMouse`、`computerScreen`、`desk`、`kitchenBar`、`lampRoundFloor`、`lampRoundTable`、`laptop`、`plantSmall2`、`rugRounded`、`speaker`、`televisionModern`、`trashcan` | 16 | 生成工具记为 `UniGLTF-1.24`，不含图片，每个 3–16 KB | 许可文件写的是 CC0，来源 Kenney。 |
| `furniture/` 中 9 个大文件：`bookcaseOpen`、`chairDesk`、`deskSet`、`kitchenCoffeeMachine`、`loungeDesignSofa`、`loungeSofaLong`、`pingPongTable`、`pottedPlant`、`tableCoffeeGlass` | 9 | 生成工具记为 `pygltflib@v1.16.5`，各内嵌 3 张 JPEG 贴图，每个 3–6 MB，和上一行的文件明显不是同一种做法 | **来源未能从仓库内确认**，不能确定属于许可文件说的 Kenney 素材。 |
| `concept-refs/*.jpg` | 13 | 1024×1024 JPEG，没有 EXIF 或 XMP 信息；界面源码里没有任何地方引用它们，但 `pnpm build` 会把它们复制进 `packages/ui/dist/models/concept-refs/`，从而进入安装包 | **没有许可文件覆盖，来源未能从仓库内确认。** |

和 README 原来说法的出入：

- README 把这个目录统称为“Kenney 3D 素材”，链接到 `LICENSE-CC0.txt`。但许可文件写的是家具 23 个，目录里实际有 25 个；其中 9 个的制作方式和其余不同，来源不明；`concept-refs/` 的 13 张图根本不在许可文件的描述范围内。
- 界面的 3D 布置抽屉把 `loungeDesignSofa`、`chairDesk`、`kitchenCoffeeMachine` 标为“(CC0)”（`packages/ui/src/components/Office3DDiyDrawer.tsx` 第 64–66 行），这三个都属于来源不明的 9 个文件。

## 3. 宣传视频工程（`promo-video/`）

| 项 | 内容 |
| --- | --- |
| 是什么 | 一个独立的 Remotion 视频工程，有自己的 `package.json` 和 `package-lock.json`，不在 pnpm workspace 里，不参与应用构建和测试 |
| 许可 | `promo-video/package.json` 写着 `"license": "MIT"`。工程自带的 `promo-video/README.md` 提醒：Remotion 本身对部分机构要求购买公司许可，并链接到 Remotion 的许可条款。本仓库没有安装这些依赖，未核对条款内容。 |
| 素材 | `public/assets/` 的 7 张 JPG 与 `packages/ui/public/models/concept-refs/` 中的同名文件逐字节相同；`public/models/` 的 5 个 GLB（`chairDesk`、`deskSet`、`loungeSofaLong`、`pingPongTable`、`pottedPlant`）与上面来源不明的 9 个家具文件中的同名文件逐字节相同。**来源未能从仓库内确认。** |
| 加入 | 上游提交 `fc0e2dd`（2026-12-07） |

## 4. 各家 CLI 的名称与图标

| 项 | 内容 |
| --- | --- |
| 路径 | `packages/ui/src/utils/cliTheme.tsx`（26 个内联 SVG 图标及品牌色） |
| 是什么 | 界面里代表各个 AI CLI 和服务的图标。代码注释称其为各厂商的官方标志。 |
| 许可 | 这些名称、图标和标志是各自权利人的商标，**不在本项目的 MIT 许可范围内**，也不表示这些厂商为本项目背书。 |
| 来源 | 来源未能从仓库内确认（SVG 路径数据的出处没有记录）。上游首个提交 `f6b5647` 里已有 5 个，之后在 `fc0e2dd`、`0bf6703`（提交说明写着“各公司原版 Logo”）、`6876776` 等提交中陆续增加到现在的 26 个。 |

## 5. 本项目自己的图片

| 路径 | 是什么 | 说明 |
| --- | --- | --- |
| `docs/media/desk-v2.png`、`docs/media/workstation.png`、`docs/media/dispatch.gif` | README 里的截图和动图 | 由上游提交 `ab40c21`、`5095471` 加入；README 说明它们取自程序在合成测试场景里的真实画面。画面里可能出现第 4 节所说的第三方商标。没有单独的许可文件。 |
| `packages/ui/public/agentflagship-icon.png`、`packages/ui/public/agentflagship-watermark.png` | 应用图标和水印 | 由上游提交 `6876776` 加入，没有单独的许可文件，来源未能从仓库内确认。 |
| `packages/desktop/build/icon.png` | 安装包图标 | 由上游提交 `0bf6703` 加入，`6876776` 修改。仓库里有生成脚本 `packages/desktop/scripts/generate-icon.mjs`，但在本次核对中，脚本当前的输出与这份文件**不相同**，所以不能认为它就是脚本生成的。 |

## 6. 字体与声音

- 仓库不带字体文件。界面按名称使用 `Inter`、`JetBrains Mono`、`SF Mono` 等字体，用户系统里没有时退回系统字体（`packages/ui/src/index.css`、`tailwind.config.js`）。
- 仓库里没有声音文件。

## 待处理

以下问题只记录，不在本次修改；替换或删除素材由维护者决定。

1. **来源不明的 9 个家具模型**（第 2 节）：查明来源和许可；查不明的，换成许可清楚的模型，或从仓库和安装包里移除。
2. **`concept-refs/` 的 13 张图**：界面不使用它们，却随构建进入安装包。查明来源；查不明的，建议移除，至少不再打包。
3. **`LICENSE-CC0.txt` 的数量与目录不符**（写 23，实际 25）：在来源查清之后改正，并写明它覆盖哪些文件。
4. **界面把来源不明的模型标为 “(CC0)”**（`Office3DDiyDrawer.tsx` 第 64–66 行）：属于产品文字，需要和第 1 项一起处理。
5. **`promo-video/` 的素材**与上面两项重复，处理方式相同；另需核对 Remotion 的许可条款是否适用。
6. **Magpie 的出处**：记录上游项目地址和对应版本；更正脚本开头与本仓库不符的两处自述（three.js 的位置、“全部程序生成”）。
7. **CLI 图标**：记录出处，或换成纯文字或中性图形，以减少商标风险。
8. **随包附带本文件**：桌面安装包目前只附带 MIT 和 Magpie 两份许可文件。

## English

This file lists the non-npm items in the repository whose licence or origin needs stating, checked at commit `eb275b6` on `main`. Project code is MIT (Copyright 19871017); npm dependencies carry their own licences.

- **Embedded 3D engine** (`packages/ui/src/vendor/magpie-scene3d.js` and its bridge): MIT, Copyright (c) 2026 QingJ01 (`MAGPIE-AGENT-OFFICE-LICENSE.txt`). Origin could not be established from the repository; it came in with upstream's first commit `f6b5647` and was modified locally in `fc0e2dd` and `4df8c65`. Its header names a `page/three.min.js` that is not in this repository (three.js comes from npm) and calls all assets procedural, which the current version no longer is.
- **3D models** (`packages/ui/public/models/`): `LICENSE-CC0.txt` is a summary naming Kenney CC0 assets, "23" furniture models and 8 characters. The folder holds 25 furniture models. The 8 characters and 16 small furniture models match the summary. Nine large furniture models (made with a different tool, with embedded JPEG textures) and the 13 `concept-refs` images, which no code uses but which ship in the build, have no established origin and are not covered by any licence file.
- **`promo-video/`**: a separate Remotion project outside the workspace; its README notes that Remotion requires a company licence for some entities. Its images and models are byte-identical copies of the unestablished items above.
- **CLI names and icons** (`packages/ui/src/utils/cliTheme.tsx`): trademarks of their owners, not covered by MIT; the origin of the SVG path data is not recorded.
- **Own images** (`docs/media`, app icons): added by upstream commits; the committed desktop icon does not match the current output of its generator script.
- No fonts or sounds are bundled. Open items are listed under 待处理 above; nothing was removed or replaced in this change.
