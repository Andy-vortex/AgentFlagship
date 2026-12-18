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
| `logic/layout.ts` | 按人数算房间（`planRoom`）：工位怎么排、房间多大、白板旁和休息区的位置、灯和家具的位置、走路路线、每张桌上的小物件。 |
| `logic/tags.ts` | 名牌防重叠、名牌颜色。 |
| `logic/lighting.ts` | 按本地时间算光线；`lightingMode`（自动 / 开灯 / 关灯）。 |
| `logic/furniture.ts` | 可选摆件、模型白名单、读写 `/api/office3d/diy-config`。 |
| `logic/demoTeam.ts` | 只给截图用的替身团队（见文末）。 |
| `logic/legacy.ts` | 清掉旧版本留在本地存储里的 3D 主题和画质键。 |
| `logic/quality.ts` | 自动画质：按设备选起点，帧慢了往下降一档。 |
| `logic/profile.ts`、`hooks/useMemberProfile.ts` | 成员的显示名、头像颜色、人物模型。以后“改资料”接到这里。 |
| `logic/contrast.ts`、`logic/motion.ts` | 对比度计算；缓动和走路时长。 |
| `hooks/` | 从现有 store 取数据（`useOfficeData`）、布置的读写（`useArrangement`）、时间和“减少动态效果”（`useEnvironment`）。 |
| `scene/` | three 部分：`OfficeCanvas`（画布、按需渲染、清理）、`Room`、`Person`、`Lights`、`CameraRig`、`Model` 和 `modelCache`（模型只加载一次，卸载时释放）。 |
| `ui/` | 网页部分：`TagLayer` 名牌、`MemberCard` 卡片、`Lists` 键盘列表和退回列表、`ArrangePanel` 布置面板、`DeskInbox`、`ErrorBoundary`。 |
| `office3d.css` | 本视图全部样式。字号用全局的四级字号（`index.css` 的 `--ao-fs-*`）；间距在文件开头定义一次。 |

## 状态怎么变成画面

只用 2D 视图已经在用的数据（成员、当前会话的线程、`deskSignals`、方案状态、连接状态），画面上不会出现没发生的事。按从上到下的顺序，命中第一条就停：

| 条件 | 状态 | 卡片/列表上的字 | 人在哪、什么动作 | 头顶那句话 |
| --- | --- | --- | --- | --- |
| 工具没装或不可用 | `absent` 不在 | 不在 | 不进房间，只在列表里 | 无 |
| 和内核断开 | `offline` 离线 | 离线 | 坐在工位，不动；名牌不能点，收件格写“离线快照 · 重连后可处理” | 无 |
| 他的线程有待你处理的事（审批、回执、失败） | `waitingUser` 等你 | 等你 | 走到门边白板旁站着（白板旁站满后留在工位） | “方案等你确认”“……，等你处理” |
| 主控、方案等你确认 | `waitingUser` 等你 | 等你 | 同上 | “方案等你确认” |
| 线程在派发、运行、复核、返工 | `working` 在做 | 在做 | 坐在工位 | 线程标题 |
| 主控、正在想方案 | `working` 在做 | 在做 | 坐在工位 | “在想方案” |
| 内核报告他在做视图外的任务 | `working` 在做 | 在做 | 坐在工位 | 任务标题 |
| 线程排队 | `waitingColleague` 等同事 | 等同事 | 坐在工位 | “等 某某 做完”或“排队中” |
| 主控、方案执行中且别人还在做 | `waitingColleague` 等同事 | 等同事 | 坐在工位 | “等大家做完” |
| 其他 | `resting` 歇着 | 歇着 | 走到休息区：先坐沙发，再坐小凳，再站到咖啡角（坐满后留在工位） | “做完了，歇着”或“歇着” |

房间最多画 12 个人，按“等你 > 在做 > 等同事 > 离线 > 歇着”挑；画不下的只出现在列表里。

## 房间怎么随人数变

- 工位朝窗：1–2 人一排两张；3–8 人两排，每排 ⌈n/2⌉ 张；9–12 人三排四张。房间宽 = 左边休息区 2.2 + 过道 + 工位列数 × 0.8 + 右边留白，深 = 排数 × 1.3 + 0.9（最少 3.6）。所以两三个人是一间小屋，十二个人才是整间大屋。
- 左边固定是：门和白板（等你的人站在白板前，2 × 2 个站位）、咖啡角、面向镜头的三人沙发、地毯和小茶几、小凳；房间深时茶几前再多两张小凳。人从工位后面的过道走到左边，不穿过桌子。
- 每张桌子有键盘、鼠标和一两样按成员 id 固定的小物件（书、杯子、台灯、小盆栽，或显示器旁再放一台笔记本）。在做的人屏幕亮、身体轻轻前后动（减少动态效果时不动）；等着的人屏幕暗一档；没人坐的桌子屏幕黑，椅子推进去。
- 白板上只有便签的颜色块，不写字；有人等你时边框和图钉变成琥珀色，每个等你的人一颗图钉（最多 4 颗）。
- 灯（工位上方、休息区、门边各一盏，加落地灯和台灯）按时间自动亮，也可在“布置办公室”里设成一直开/一直关。
- 可选摆件（绿植、小熊、一摞书、衣帽架、音箱、垃圾桶）存的还是第一版的固定坐标；读的时候按最近的那个预设位置认，再画到当前房间里对应的位置（`OPTIONAL_PIECES[].anchors` → `RoomPlan.anchors`），所以人数变了摆件也在合理的地方。

光照用 three 的物理单位：漫反射亮度 = 颜色 × 照度 / π，所以 `logic/lighting.ts` 里的强度是按这个算的（第一版的强度低了约 π 倍，墙发灰发褐就是这个原因）。深色主题下光照不变，只把曝光降到 0.86，背后加一圈很淡的暖光，免得亮房间直接贴在黑底上。

动作用的是人物模型自带的三段：`idle`（站着）、`walk`（走路）、`sit`（坐下）。模型里没有打字和挥手，所以没有这两种动作。打开“减少动态效果”后，人直接出现在目的地，镜头直接切过去。

## 加一件家具

1. 只用能查到来源和 CC0 许可的模型。放进 `packages/ui/public/models/furniture/`。
2. 在 `logic/furniture.ts` 的 `FURNITURE_MODELS` 里加一行；不在这里的文件不会被加载（`isAllowedModelPath`、`isAllowedResourceUrl`）。
3. 要让用户在“布置办公室”里摆，就在 `OPTIONAL_PIECES` 里加一项，给中文名、存储用的预设坐标（`spots`）和对应的房间位置名（`anchors`，在 `logic/layout.ts` 的 `planRoom` 里按人数算）。
4. 在 `packages/ui/public/models/LICENSE-CC0.txt` 和 `THIRD-PARTY-NOTICES.md` 第 2 节登记文件名和来源。
5. 跑 `pnpm test`：`settings.test.ts` 会检查模型目录里的文件和白名单完全一致。

布置写回内核时只写 `shape: 'glb'` 加白名单里的 `glbUrl`，配置结构不变。旧版本的方块、远程模型和 `avatarGlbUrl` 不画也不删。

## 画不出 3D 时

- 浏览器没有 WebGL：直接显示列表，写明“这台电脑现在画不出 3D 办公室，先用列表看大家在做什么。”
- 画面中途断开（WebGL 上下文丢失）或场景报错（错误边界接住）：显示列表和“再试一次”按钮。
- 名牌、卡片、键盘列表在画布外面，模型还没加载好时已经能用。
- 视图被隐藏时不渲染；卸载时释放模型、贴图、阴影、人物骨骼贴图，并让 WebGL 上下文主动丢弃。开发时可以在控制台看 `window.__AO_OFFICE3D_STATS__`（`renderer.info` 在挂载、释放前、释放后、卸载后 50 ms、上下文丢弃后的数字）。卸载后几何体和贴图都是 0；`programs` 还剩 3 个，是 three 阴影贴图内部缓存的深度材质（`WebGLShadowMap` 不提供释放方法，应用拿不到），随上下文一起消失，只是计数没清零。

测试时可以用 `window.__AO_OFFICE3D_CLOCK__ = 1230`（午夜起的分钟数，这里是 20:30）固定光线用的时间。

截图脚本还可以在页面打开前设 `window.__AO_OFFICE3D_TEAM__ = 8`（0–20 的整数），让 3D 视图画一组替身成员，用来看 2、8、12、20 人的房间。性能脚本 `scripts/verify-office3d-perf.mjs` 另设 `window.__AO_OFFICE3D_BENCH__ = true`：画布每帧都渲染、不再自动降画质，并在 `window.__AO_OFFICE3D_STATS__.frame` 里写上一帧的 draw call（主通道、阴影通道分开）、三角形、几何体、贴图、program 数，在 `gpuBytesEstimate` 里写显存估算；上限见 `scripts/office3d-budget.json`。不设时这些都不运行。这只是页面上的一个变量：内核、存储、网址里的内容都进不来，也不会写回任何设置；不设时不起作用。
