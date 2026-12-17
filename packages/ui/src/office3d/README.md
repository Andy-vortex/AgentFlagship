# 3D 办公室（`packages/ui/src/office3d/`）

3D 视图是一间浮在淡色背景上的办公室：每位成员是一个人，坐在自己的工位上；在做事的坐着干活，等你处理的站到白板旁，歇着的去休息区。名牌、卡片、列表都是普通网页元素，盖在画布上面，所以键盘、读屏和没有 WebGL 的电脑都能用。

技术栈：React 18、`three`、`@react-three/fiber` 8.x。没有用 drei，控制器和模型加载直接用 `three/examples/jsm` 里的 `OrbitControls`、`GLTFLoader`、`SkeletonUtils`。

## 目录

| 位置 | 内容 |
| --- | --- |
| `Office3DView.tsx` | 入口（`FloatingWorkspaceWindow` 懒加载它）。决定画 3D 还是退回列表，摆放名牌层、卡片、布置面板和工具栏。 |
| `actions.ts` | 卡片按钮做的事：去处理、看过程、找他。 |
| `logic/` | 纯函数，不碰 React 和 three，用 `node --test` 测（`packages/ui/test/office3d/`）。 |
| `logic/members.ts` | 成员状态 → 在做什么、说哪句话（见下表）。 |
| `logic/layout.ts` | 房间尺寸、工位网格、休息区和白板旁的位置、走路路线。 |
| `logic/tags.ts` | 名牌防重叠、名牌颜色。 |
| `logic/lighting.ts` | 按本地时间算光线；`lightingMode`（自动 / 开灯 / 关灯）。 |
| `logic/furniture.ts` | 内置家具、模型白名单、读写 `/api/office3d/diy-config`。 |
| `logic/legacy.ts` | 清掉旧版本留在本地存储里的 3D 主题和画质键。 |
| `logic/quality.ts` | 自动画质：按设备选起点，帧慢了往下降一档。 |
| `logic/profile.ts`、`hooks/useMemberProfile.ts` | 成员的显示名、头像颜色、人物模型。以后“改资料”接到这里。 |
| `logic/contrast.ts`、`logic/motion.ts` | 对比度计算；缓动和走路时长。 |
| `hooks/` | 从现有 store 取数据（`useOfficeData`）、布置的读写（`useArrangement`）、时间和“减少动态效果”（`useEnvironment`）。 |
| `scene/` | three 部分：`OfficeCanvas`（画布、按需渲染、清理）、`Room`、`Person`、`Lights`、`CameraRig`、`Model` 和 `modelCache`（模型只加载一次，卸载时释放）。 |
| `ui/` | 网页部分：`TagLayer` 名牌、`MemberCard` 卡片、`Lists` 键盘列表和退回列表、`ArrangePanel` 布置面板、`DeskInbox`、`ErrorBoundary`。 |
| `office3d.css` | 本视图全部样式。4 级字号和间距在文件开头定义一次。 |

## 状态怎么变成画面

只用 2D 视图已经在用的数据（成员、当前会话的线程、`deskSignals`、方案状态、连接状态），画面上不会出现没发生的事。按从上到下的顺序，命中第一条就停：

| 条件 | 状态 | 卡片/列表上的字 | 人在哪、什么动作 | 头顶那句话 |
| --- | --- | --- | --- | --- |
| 工具没装或不可用 | `absent` 不在 | 不在 | 不进房间，只在列表里 | 无 |
| 和内核断开 | `offline` 离线 | 离线 | 坐在工位，不动；名牌不能点，收件格写“离线快照 · 重连后可处理” | 无 |
| 他的线程有待你处理的事（审批、回执、失败） | `waitingUser` 等你 | 等你 | 走到门边白板旁站着（满 4 人后留在工位） | “方案等你确认”“……，等你处理” |
| 主控、方案等你确认 | `waitingUser` 等你 | 等你 | 同上 | “方案等你确认” |
| 线程在派发、运行、复核、返工 | `working` 在做 | 在做 | 坐在工位 | 线程标题 |
| 主控、正在想方案 | `working` 在做 | 在做 | 坐在工位 | “在想方案” |
| 内核报告他在做视图外的任务 | `working` 在做 | 在做 | 坐在工位 | 任务标题 |
| 线程排队 | `waitingColleague` 等同事 | 等同事 | 坐在工位 | “等 某某 做完”或“排队中” |
| 主控、方案执行中且别人还在做 | `waitingColleague` 等同事 | 等同事 | 坐在工位 | “等大家做完” |
| 其他 | `resting` 歇着 | 歇着 | 走到休息区长凳坐下（满 4 人后留在工位） | “做完了，歇着”或“歇着” |

房间最多画 12 个人，按“等你 > 在做 > 等同事 > 离线 > 歇着”挑；画不下的只出现在列表里。

动作用的是人物模型自带的三段：`idle`（站着）、`walk`（走路）、`sit`（坐下）。模型里没有打字和挥手，所以没有这两种动作。打开“减少动态效果”后，人直接出现在目的地，镜头直接切过去。

## 加一件家具

1. 只用能查到来源和 CC0 许可的模型。放进 `packages/ui/public/models/furniture/`。
2. 在 `logic/furniture.ts` 的 `FURNITURE_MODELS` 里加一行；不在这里的文件不会被加载（`isAllowedModelPath`、`isAllowedResourceUrl`）。
3. 要让用户在“布置办公室”里摆，就在 `OPTIONAL_PIECES` 里加一项，给中文名和几个预设位置（房间坐标，见 `logic/layout.ts` 的 `ROOM`）。
4. 在 `packages/ui/public/models/LICENSE-CC0.txt` 和 `THIRD-PARTY-NOTICES.md` 第 2 节登记文件名和来源。
5. 跑 `pnpm test`：`settings.test.ts` 会检查模型目录里的文件和白名单完全一致。

布置写回内核时只写 `shape: 'glb'` 加白名单里的 `glbUrl`，配置结构不变。旧版本的方块、远程模型和 `avatarGlbUrl` 不画也不删。

## 画不出 3D 时

- 浏览器没有 WebGL：直接显示列表，写明“这台电脑现在画不出 3D 办公室，先用列表看大家在做什么。”
- 画面中途断开（WebGL 上下文丢失）或场景报错（错误边界接住）：显示列表和“再试一次”按钮。
- 名牌、卡片、键盘列表在画布外面，模型还没加载好时已经能用。
- 视图被隐藏时不渲染；卸载时释放模型、贴图、阴影，并让 WebGL 上下文主动丢弃。开发时可以在控制台看 `window.__AO_OFFICE3D_STATS__`（`renderer.info` 在挂载、释放前后的数字）。

测试时可以用 `window.__AO_OFFICE3D_CLOCK__ = 1230`（午夜起的分钟数，这里是 20:30）固定光线用的时间。
