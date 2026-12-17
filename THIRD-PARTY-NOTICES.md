# 第三方内容说明 · Third-party notices

本文列出仓库里**不是通过 npm 安装**的第三方或来源需要说明的内容：每项写明路径、是什么、许可和来源。按提交 `cc87b8a` 核对（2026-12-17）；第 1、2 节在 3D 办公室重写时按新的目录内容更新。“来源未能从仓库内确认”表示仓库里的文件、许可文本和 Git 历史都不足以说明它从哪里来；这里不做猜测。

项目自有代码采用 [MIT 许可证](./LICENSE)（版权归 19871017）。npm 依赖各自带有许可文件，随依赖一起安装，不在本文范围内。

## 1. 3D 办公室（已不含内置第三方引擎）

原来的 3D 视图用仓库内置的第三方场景脚本 Magpie（`packages/ui/src/vendor/magpie-scene3d.js` 及其桥接文件，MIT，版权行 `Copyright (c) 2026 QingJ01`，来源未能从仓库内确认）。在 fork 的 3D 办公室重写中，这个脚本、桥接文件、它的许可文件 `MAGPIE-AGENT-OFFICE-LICENSE.txt`，以及桌面安装包里复制这份许可文件的 `extraResources` 条目都已删除，`packages/ui/src/vendor/` 目录不再存在。

现在的 3D 办公室是本项目自己的代码（`packages/ui/src/office3d/`，MIT），用到的 three.js（`three`）和 React Three Fiber（`@react-three/fiber`，MIT）都是普通的 npm 依赖，各自带有许可文件，不在本文范围内。没有使用 `@react-three/drei`。

## 2. 3D 模型（`packages/ui/public/models/`）

该目录下有一份许可说明 [`LICENSE-CC0.txt`](./packages/ui/public/models/LICENSE-CC0.txt)。它是一段摘要，不是 CC0 1.0 的完整法律文本；它逐个列出目录里的文件，写明是 Kenney 的 CC0 素材，来源 Kenney.nl，GLB 副本来自 `github.com/shorepine/kenney`。

整个目录由上游提交 `fc0e2dd`（2026-12-07）一次加入。fork 的 3D 办公室重写删除了来源不明的 9 个家具模型（`bookcaseOpen`、`chairDesk`、`deskSet`、`kitchenCoffeeMachine`、`loungeDesignSofa`、`loungeSofaLong`、`pingPongTable`、`pottedPlant`、`tableCoffeeGlass`）和整个 `concept-refs/` 目录（13 张来源不明、界面也不用的参考图），并按现在的内容改写了许可说明。现在目录里只有：

| 路径 | 数量 | 文件里能看到的信息 | 许可与来源 |
| --- | --- | --- | --- |
| `characters/*.glb`、`characters/Textures/colormap.png` | 8 个 GLB + 1 张贴图 | GLB 生成工具记为 `UnityGLTF`，都引用 `Textures/colormap.png`，各含 32 段动画 | 许可说明写的是 CC0，来源 Kenney。 |
| `furniture/` 中 16 个文件：`bear`、`books`、`coatRackStanding`、`computerKeyboard`、`computerMouse`、`computerScreen`、`desk`、`kitchenBar`、`lampRoundFloor`、`lampRoundTable`、`laptop`、`plantSmall2`、`rugRounded`、`speaker`、`televisionModern`、`trashcan` | 16 | 生成工具记为 `UniGLTF-1.24`，不含图片，每个 3–16 KB | 许可说明写的是 CC0，来源 Kenney。 |

3D 办公室只从这份清单里加载模型（`packages/ui/src/office3d/logic/furniture.ts` 的白名单，有单元测试），不再接受用户填写的模型地址。椅子、长凳、墙和看板等没有对应模型的东西用简单几何体在代码里画出。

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

1. ~~来源不明的 9 个家具模型~~：已在 3D 办公室重写中删除（第 2 节）。
2. ~~`concept-refs/` 的 13 张图~~：已删除，不再进入构建和安装包。
3. ~~`LICENSE-CC0.txt` 的数量与目录不符~~：已按目录现状改写，逐个列出 16 个家具和 8 个角色。
4. ~~界面把来源不明的模型标为 “(CC0)”~~：那个布置抽屉已随旧 3D 视图删除。
5. **`promo-video/` 的素材**仍是上面已删除文件的副本（该工程独立，本次未动）；处理方式相同，另需核对 Remotion 的许可条款是否适用。
6. ~~Magpie 的出处~~：引擎已删除，不再随仓库和安装包分发。
7. **CLI 图标**：记录出处，或换成纯文字或中性图形，以减少商标风险。
8. **随包附带本文件**：桌面安装包目前只附带项目自己的 MIT 许可文件。

## English

This file lists the non-npm items in the repository whose licence or origin needs stating, checked at commit `cc87b8a`; sections 1 and 2 were updated with the 3D office rewrite. Project code is MIT (Copyright 19871017); npm dependencies carry their own licences.

- **3D office**: the bundled third-party scene script (Magpie, MIT, origin not established), its bridge and its licence file were removed when the fork rewrote the 3D view. The new office is the project's own code on top of the npm packages `three` and `@react-three/fiber` (MIT), which carry their own licences. `@react-three/drei` is not used.
- **3D models** (`packages/ui/public/models/`): only the 8 Kenney characters (with their shared texture) and 16 Kenney furniture models remain, all listed by name in `LICENSE-CC0.txt` (a CC0 summary, not the full legal code). The nine furniture models and the 13 `concept-refs` images whose origin could not be established were deleted. The office loads models only from this list.
- **`promo-video/`**: a separate Remotion project outside the workspace, left unchanged; its README notes that Remotion requires a company licence for some entities. Its images and models are byte-identical copies of the deleted items above.
- **CLI names and icons** (`packages/ui/src/utils/cliTheme.tsx`): trademarks of their owners, not covered by MIT; the origin of the SVG path data is not recorded.
- **Own images** (`docs/media`, app icons): added by upstream commits; the committed desktop icon does not match the current output of its generator script.
- No fonts or sounds are bundled. Open items are listed under 待处理 above.
