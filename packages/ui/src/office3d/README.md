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
| `logic/officePlan.ts` | 大办公室（`planOffice`）：固定分区按 0.4 的格子摆，谁坐哪张桌、谁去白板 / 休息区 / 会议桌，L 形走廊，格子占用。视图用它。 |
| `logic/layout.ts` | 共用的位置类型、座位和走路路线（`deskSeat`、`walkPath`）、每张桌上的小物件；还有旧的按人数缩放的房间（`planRoom`、`layoutOffice`，最多 12 人），只留给测试和摆件的旧坐标。 |
| `logic/cameraControl.ts`、`logic/shortcuts.ts` | 镜头的转动、平移、缩放上下限和跳区取景；快捷键表和“这次按键归不归 3D 视图”的判定（见下文“镜头和快捷键”）。 |
| `logic/tags.ts` | 名牌防重叠、名牌颜色。 |
| `logic/lighting.ts` | 按本地时间算光线；`lightingMode`（自动 / 开灯 / 关灯）。 |
| `logic/furniture.ts` | 可选摆件、模型白名单、读写 `/api/office3d/diy-config`。 |
| `logic/appearance.ts`、`logic/catalogArt.ts` | 外观键注册表和默认外观；商店目录里每件商品界面能画成什么（人物、颜色、配件、家具模型，或占位）。 |
| `logic/furnitureGrid.ts`、`logic/companyFurniture.ts` | 「布置办公室」的格子版：公司家具按格子摆的校验、旧版存法的读和删、要画的件。 |
| `logic/layoutShown.ts`、`logic/legacyPlacements.ts` | 内核里的摆放加上还没搬完的旧摆放、没存上时怎么说；把旧版存在 3D 设置里的摆放逐件搬进内核。 |
| `logic/storageFilter.ts`、`logic/decorChoices.ts` | 布置面板的仓库搜索、分类和分组；装修页每个位置能选什么。 |
| `logic/wardrobe.ts` | 换装：每个位置已拥有、正穿着、可试穿的东西。 |
| `logic/demoTeam.ts` | 只给截图用的替身团队（见文末）。 |
| `logic/legacy.ts` | 清掉旧版本留在本地存储里的 3D 主题和画质键。 |
| `logic/quality.ts` | 自动画质：按设备选起点，帧慢了往下降一档。 |
| `logic/profile.ts`、`hooks/useMemberProfile.ts` | 成员的显示名、头像颜色、人物模型。以后“改资料”接到这里。 |
| `logic/contrast.ts`、`logic/motion.ts` | 对比度计算；缓动和走路时长。 |
| `hooks/` | 从现有 store 取数据（`useOfficeData`）、布置的读写（`useArrangement`）、时间和“减少动态效果”（`useEnvironment`）；世界资料到外观的接线（`useWorldLooks`）、试穿（`useMemberProfile` 的 `setLookPreview`）、公司家具（`useCompanyFurniture`）。 |
| `scene/` | three 部分：`OfficeCanvas`（画布、按需渲染、清理）、`Room`、`Person`、`Lights`、`CameraRig`、`Accessories` 和 `DeskOrnaments`（配件、工位摆件）、`useLoadedModel` 和 `modelCache`（模型只加载一次，卸载时释放；家具都走 `InstancedFurniture` 的实例化批次）。 |
| `ui/` | 网页部分：`TagLayer` 名牌、`MemberCard` 卡片、`Lists` 键盘列表和退回列表、`ArrangePanel` 布置面板、`WardrobePanel` 换装、`ShortcutHelp` 快捷键说明、`DeskInbox`、`ErrorBoundary`。商店面板在 `components/world/ShopPanel.tsx`，由本视图挂。 |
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
| 主控自己手上没活、别人还有没做完的（和名单同一条：`utils/teamVoice.ts` 的 `leaderAwaitsTeam`） | `waitingColleague` 等同事 | 等同事 | 坐在工位 | “等大家做完” |
| 其他 | `resting` 歇着 | 歇着 | 走到休息区：先坐沙发，再坐小凳，再站到咖啡角（坐满后留在工位） | “做完了”或无 |

头顶那句话从不重复旁边的状态词（`lineBesideStatus`）：只有状态词就不写，以状态词开头或结尾就去掉它。键盘列表和退回列表也一样。

名牌（`logic/tags.ts`、`ui/TagLayer.tsx`）：
- 不盖工具栏和底部待处理条：两者每帧量一次位置交给布局当障碍；工具栏折成两行、待处理条展开时也跟着让。面板和名片从工具栏下沿开始（`--o3d-top`），不盖半截按钮。
- 先按完整名牌找空位（头顶、原位、侧移、抬高）；放不下的收成短名牌（一行：名字和状态图标）。只要有一张找不到空位，整群改用短名牌、在整个画面里找最近的空位。还放不下的才压在别人的第二行（状态那行）上、画在上层，但不盖任何人的名字；最后一步才允许挡名字。
- 有人刚领了钱，他的名牌上方留出一条给金币数字（`COIN_BAND`），金币只在这条里升起，不压别人的名牌和工具栏。
- 断开时名牌不能点，但不变淡（应用给禁用按钮的 50% 透明会把字变成灰底灰字），用虚线边和“离线”表示。

底部待处理条（`ui/DeskInbox.tsx`、`logic/inbox.ts`）：回执的批次用人能读的名字（方案的第一件事、线程那一轮的标题，都没有时是本会话回执里的第几批），不用运行 id 的碎片。一行放不下时，多出来的项藏起来（读屏和 Tab 也跳过），行尾出现“还有 N 项”按钮，按下后整条往上展开，再按“收起”。

房间最多画 20 个人，按“等你 > 在做 > 等同事 > 离线 > 歇着”挑（同一档里已经在屋里的先留下，再主控，再按 id）；画不下的只出现在列表里，工具栏写“还有 N 位在走廊，看列表”。

## 房间怎么摆（`logic/officePlan.ts`）

- 房间宽固定 7.2（18 格，每格 0.4）。左边一条宽 2.4：门边是商店柜台和衣帽架，门旁白板前 3 × 2 = 6 个站位，下面是咖啡角和休息区（三人沙发、茶几、3 张小凳、咖啡角站 2 人，共 8 个位置）。右边是工位区：5 列 × 4 排 = 20 张，朝窗。
- 解锁“大开间”之前只摆用得到的排（至少 2 排；第 11、16 张桌子有人坐时才加第 3、4 排），房间深 4.4 / 4.8 / 6.4；解锁后固定 4 排，前面再加会议桌（6 座）和摆件角，房间 7.2 × 7.2。现在还没有房间存档，按没解锁画。
- 主控坐第一排最左（离白板最近），其余按 id 排；视图记着上一次的座位，有人来去时别人不换桌，换状态也不换桌。
- 谁去哪个区由一个可替换的函数决定，默认：等你 → 白板，歇着 → 休息区，其余 → 工位。视图传的是 `logic/members.ts` 的 `memberZoneOf`（即 `zoneFor`，区名和这里一样）：等你和出错了 → 白板，验收中 → 会议桌，歇着 → 休息区，其余 → 工位；不在的人不进屋。区里站满、没解锁（会议桌要“大开间”）或没有位置（商店）时留在自己工位。名牌上的 `data-zone` 是这个人现在实际所在的区。
- 走廊是 L 形：沿工位区左边往下，再沿最后一排后面的主过道往右。每个位置出来的路都先走到左边那条竖的走廊，所以走路不穿桌子（测试用格子占用逐点检查）。
- 会议桌、商店柜台、没人坐的空桌，位置已经算好，场景里还没画（`Room.tsx` 由别的块改）。
- 每张桌子有键盘、鼠标和一两样按成员 id 固定的小物件（书、杯子、台灯、小盆栽，或显示器旁再放一台笔记本）。屏幕颜色按 `screenToneFor`：在做亮（混入成员品牌色），验收中蓝、返工中琥珀、出错了红，等你和等同事暗一档，歇着黑；离线和不在的人屏幕一律黑，不管停在哪一步（名牌上仍写验收中、返工中或出错了）；颜色都在同一个实例化屏幕面上按实例写，不多一次绘制，也只是辅助，名牌上另有图标和字。在做的人身体轻轻前后动（减少动态效果时不动）；没人坐的桌子屏幕黑，椅子推进去。
- 白板上只有便签的颜色块，不写字；有人等你时边框和图钉变成琥珀色，每个等你的人一颗图钉（最多 4 颗，白板前现在有 6 个站位）。
- 灯（工位上方、休息区、门边各一盏，加落地灯和台灯）按时间自动亮，也可在“布置办公室”里设成一直开/一直关。
- 公司的家具（金库在商店里买的）按 0.4 的格子摆（`logic/furnitureGrid.ts`）：只有已拥有、并且界面有模型的家具能摆；桌椅、座位、站位、走道、沙发地毯落地灯等都占着格子，别的家具也占着，摆不上去会说原因。放不下的件不画，面板里提示重摆。摆放存在内核里（`/api/world/layout`，经 `world/layoutQueue.ts` 排队发送），最多 120 件；办公室扩建后没处放的件由界面收回仓库，并在画面左上说一次（`hooks/useLayoutUpkeep.ts`）。别的页面刚改过布置（409）时换成最新的样子，面板说哪件没摆上。
- 旧版本把摆放存在 `/api/office3d/diy-config`，每件一项，id 是 `af-office:grid:<买下的那件的 id>`（x、z 是 0.4 + 格号 × 0.4，rotationY 是角度）。打开 3D 视图时逐件搬进内核，内核收下一件才删一项；没搬成的留在原处、照样显示，下次打开再搬；不是本公司的件和别的项一律不动。
- 布置面板的「装修」页：地板、墙面、灯饰、窗外各用一件，点一下换上，点「默认」换回；界面还画不出的写「外观制作中」。选了什么由内核的 `layout.decor` 说了算（`hooks/useRoomDecor.ts` 读），刷新和别的窗口都一样；面板和商店里的小图用房间里同一套画法（`ui/DecorThumb.tsx`）。
- 布置面板的格子图（`logic/gridMap.ts`）：能放的是空白格，放不了的是斜线格，已摆的家具是实心格，选中的那件是强调色实心格加中间一个圆点，光标要摆到的位置是双层描边；下面有图例。亮暗两套颜色和这些纹理在 `test/office3d/gridMap.test.ts` 里按 3:1 查。
- 保存（`logic/arrangementSync.ts`）：保存时先读一遍存储、把本页的改动重放上去；某件改动在那时被拒（比如另一个标签页把 60 项填满了），面板会说“「某件」没存上：原因”。保存失败会自己隔一会儿再试几次（约 2、5、15、30 秒），之后面板写“还有改动没存上”并给“再试一次”；再打开视图时也会补存。换了世界（`economyStartedAt` 变了）时，上一个世界没存上的改动丢掉，不写进新世界。
- 可选摆件（绿植、小熊、一摞书、衣帽架、音箱、垃圾桶）存的还是第一版的固定坐标；读的时候按最近的那个预设位置认，再画到当前房间里对应的位置（`OPTIONAL_PIECES[].anchors` → `RoomPlan.anchors`），所以房间变了摆件也在合理的地方。

光照用 three 的物理单位：漫反射亮度 = 颜色 × 照度 / π，所以 `logic/lighting.ts` 里的强度是按这个算的（第一版的强度低了约 π 倍，墙发灰发褐就是这个原因）。深色主题下光照不变，只把曝光降到 0.86，背后加一圈很淡的暖光，免得亮房间直接贴在黑底上。

动作用的是人物模型自带的三段：`idle`（站着）、`walk`（走路）、`sit`（坐下）。模型里没有打字和挥手，所以没有这两种动作。打开“减少动态效果”后，人直接出现在目的地，镜头直接切过去。

## 镜头和快捷键（`logic/cameraControl.ts`、`logic/shortcuts.ts`、`scene/CameraRig.tsx`、`ui/ShortcutHelp.tsx`）

- 默认是四分之三俯视，自动取景整间房。鼠标拖动转视角（往下看 25°–70°，左右各 50°），右键或按住 Shift 拖动平移，滚轮缩放（最近 3.5 或默认距离的 0.45 倍，最远默认距离的 1.35 倍）。平移时画面中心始终在房间地板上，所以房间不会被整个移出画面。这些上下限和每一步走多少都是 `logic/cameraControl.ts` 里的纯函数（`clampTarget`、`zoomRange`、`orbitStep`、`panStep`、`zoneView`），有单测。
- 快捷键只有一张表 `SHORTCUTS`（`logic/shortcuts.ts`）：视图按它绑定按键，「?」帮助按它列出来，所以两边不会对不上。

| 键 | 作用 |
| --- | --- |
| `0` | 回到默认视角（同工具栏「回到默认视角」） |
| `1`–`5` | 看工位 / 白板 / 会议 / 休息 / 商店区（顺序就是 `ZONE_IDS`；工具栏有同样五个按钮）。会议区没解锁时镜头不动，工具栏下写「会议区还没解锁……」 |
| `+` / `-` | 拉近 / 拉远 |
| 方向键 | 转视角（左右转、上下俯仰） |
| `Shift` + 方向键 | 平移（不出房间） |
| `?` | 打开快捷键说明（工具栏「?」按钮也行） |
| `Tab`、`Enter`、`Esc` | 名牌间移动、开名片、关名片或面板（原来就有，只在说明里列出） |

- 什么时候生效：焦点在 3D 视图里（点一下画面、名牌或工具栏都算）。焦点在输入框、文本域、可编辑文字里，或在名片、布置面板、快捷键说明这些对话框里时一律不拦截；按着 Ctrl、⌘ 或 Alt 时也不拦截，所以应用自己的 ⌘/Ctrl + K、B、J、逗号、N 和浏览器的 Ctrl + 0、+、- 照旧。
- 快捷键说明是一个模态对话框：打开时焦点进去，Tab 在里面转，Esc 或「知道了」关闭后焦点回到打开它的按钮（用 `?` 键打开的回到原来的位置）；Esc 只关说明，不关后面的名片或浮窗。
- 镜头每次移动结束后，视图根元素上写 `data-camera-zone`（`home`、五个区名、`person`、`free`）、`data-camera-target`（画面中心在地板上的 x,z）和 `data-camera-distance`，浏览器脚本靠它们断言，不比像素。
- 减少动态效果打开时，跳区、按键和推近都直接切过去，拖动松手后也不再惯性滑动。

## 里程碑（`logic/celebration.ts`、`hooks/useCelebration.ts`、`scene/Confetti.tsx`）

- 公司达成里程碑：屋里的人一起举手跳一次（正在走路的边走边跳，坐着的人举手欢呼；手里拿着东西就举着它，手臂用 0.18 秒过渡过去、再过渡回来），彩带落两秒。成员拿到徽章：本人点头，头上冒一句。横幅和徽章提示在 `components/world/PayrollToasts.tsx`。
- 扩建的里程碑：新房间画出来以后，镜头去新区域停两秒再回来。只在镜头停在默认视角或某个区域时去；用户自己转过镜头、正看着某个人，就不动；中途用户一操作就不再自动回来。
- 减少动态效果时没人动、没有彩带，镜头直接切过去再切回来。最低画质不放彩带。彩带是一批实例化的小方片，只在播放时多一次绘制，着色器程序和桌上屏幕共用（全身装扮加最重装修时程序数已到上限）。
- 消息只来自 `world/store.ts` 的 `subscribeMilestones`：每个只报一次，升级时补发的、快照里带来的都不报。奖金和奖励物品只跟着账本变，这里不动钱。

## 加一件家具

1. 只用能查到来源和 CC0 许可的模型。放进 `packages/ui/public/models/furniture/`。
2. 在 `logic/furniture.ts` 的 `FURNITURE_MODELS` 里加一行；不在这里的文件不会被加载（`isAllowedModelPath`、`isAllowedResourceUrl`）。
   已入库但还没画的模型放在 `STAGED_FURNITURE_MODELS`（家具）、`STAGED_CHARACTER_MODELS`（人物，`logic/profile.ts`）里：加载器允许，但商店、布置、换装都看不到。接进画面的块把它挪进 `FURNITURE_MODELS` / `CHARACTER_MODELS`，并在同一次改动里给 `ASSETS.json` 的 `assetKeys` 加键。
3. 要让用户在“布置办公室”里摆，就在 `OPTIONAL_PIECES` 里加一项，给中文名、存储用的预设坐标（`spots`）和对应的房间位置名（`anchors`，在 `logic/officePlan.ts` 的 `planOfficeRoom` 里按房间算）。
4. 在 `ASSETS.json` 的 `files` 里登记（来源、sha256、包内路径），`node scripts/assets-notices.mjs --write` 重新生成 `THIRD-PARTY-NOTICES.md` 第 2 节，再在 `LICENSE-CC0.txt` 补文件名。
5. 跑 `pnpm test`：`settings.test.ts` 会检查模型目录里的文件和白名单完全一致。
6. 要在商店里卖：目录（内核内置）里这件的 `assetKey` 写成 `furniture.<文件名的连字符写法>.default`（例如 `coatRackStanding.glb` → `furniture.coat-rack-standing.default`），`logic/catalogArt.ts` 就会认出它（同时在 `ASSETS.json` 的 `assetKeys` 里登记这个键，测试会核对）；认不出的商品照样上架，显示占位图，买来后留在仓库，不能摆。

布置写回内核时只写 `shape: 'glb'` 加白名单里的 `glbUrl`，配置结构不变。旧版本的方块、远程模型和 `avatarGlbUrl` 不画也不删。

## 画不出 3D 时

- 浏览器没有 WebGL：直接显示列表，写明“这台电脑现在画不出 3D 办公室，先用列表看大家在做什么。”
- 画面中途断开（WebGL 上下文丢失）或场景报错（错误边界接住）：显示列表和“再试一次”按钮。
- 名牌、卡片、键盘列表在画布外面，模型还没加载好时已经能用。
- 视图被隐藏时不渲染；卸载时释放模型、贴图、阴影、人物骨骼贴图，并让 WebGL 上下文主动丢弃。开发时可以在控制台看 `window.__AO_OFFICE3D_STATS__`（`renderer.info` 在挂载、释放前、释放后、卸载后 50 ms、上下文丢弃后的数字）。卸载后几何体和贴图都是 0；`programs` 还剩 3 个，是 three 阴影贴图内部缓存的深度材质（`WebGLShadowMap` 不提供释放方法，应用拿不到），随上下文一起消失，只是计数没清零。

测试时可以用 `window.__AO_OFFICE3D_CLOCK__ = 1230`（午夜起的分钟数，这里是 20:30）固定光线用的时间。

## 外观、换装和商店（`logic/appearance.ts`、`ui/WardrobePanel.tsx`、`components/world/ShopPanel.tsx`）

- 每位成员的样子 = 人物底模 + 六个位置（上衣、下装、头饰、脸部、手持、工位摆件）。戴帽子时帽檐以上的头发收进帽子，戴眼镜或口罩时收起人物自带的眼镜或胡子（`scene/hiddenPieces.ts`）。手持的东西走动和站着时拿在右手，坐到自己工位上就放在鼠标右边。世界资料里没装备的位置、或装的东西界面还不认识（目录比界面新），都退回由成员 id 算出的默认样子，开发时在控制台提醒一次，不报错。工位摆件立在自己桌子靠前、远离鼠标的那个角上。
- 每样东西有近、远两版（`logic/detail.ts`）。平时看全屋一律是远版：人物的三角形约减一半（`scene/simplify.ts` 只换索引，骨架、材质、顶点都是原模型的），配件是单独画的简版（`scene/farShapes.ts`，每人一整套最多 104 个三角形：头 48、脸 16、手 24、桌 16）。镜头推近后，画面里离镜头最近的几个人（6 个，三级起的大办公室 4 个）和工位摆件（12 件，大办公室 6 件）换成近版。加一件配件要两版都画，`test/office3d/farView.test.ts` 会查。
- 两个模型包各自的 `colormap.png` 全局只留一份，按引用计数释放（`scene/sharedTextures.ts`）。气球每帧跟着手走，但始终朝上（`HeldItem.follow`）。
- 世界资料加载好以后，`hooks/useWorldLooks.ts` 把所有成员资料和目录交给 `setWorldLooks`，之后每次变化都再交一次；换装是乐观更新，内核拒绝时人会换回原来的样子。
- 换装（工具栏「换装」）：选一位成员，镜头推近到这个人（借 `CameraRig` 现有的 `focusId`，不改它）；点已拥有的就穿上，再点一次换回默认。没买的可以「试穿」：只改画面（`setLookPreview`），不写进任何数据，关掉面板就没了。
- 内核收九个槽位：上面五个，加手持、椅子、显示器、桌面。后四个在换装里只有「有东西可换」（目录在卖，或成员已经有）时才出现；界面还画不出的件照样能换上，写明先显示默认样子。
- 商店（工具栏「商店」，或顶栏钱包里的「去商店」）是 3D 右侧 360 宽的面板；视图窄于 900 时盖在房间上，镜头不让位（换装、试穿时例外：人站在面板旁边露出来的地方）。没买的衣服可以「试穿」、装修可以「看看效果」（`logic/itemPreview.ts`、`hooks/useRoomDecor.ts`），只改画面；装修买到后能直接「现在换上」。价格、余额、能不能买都以内核为准。
- 世界没准备好（内核没有世界接口，或还在加载、加载失败）时，商店和换装两个按钮都不出现，「布置办公室」也只有自带小物件和灯。

测试和截图时可以在页面打开前设 `window.__AO_OFFICE3D_LOOKS__`：一个数组，每项 `{ agentId, characterKey?, equipment?: { top|bottom|head|face|hand|desk: 外观键 或 { assetKey } } }`，例如 `[{ agentId: 'claude', characterKey: 'character.female-b.default', equipment: { head: 'head.cap.blue', desk: 'desk.duck.yellow' } }]`。只在世界资料还没加载时生效（加载后以世界资料为准），最多读 64 项，别的内容忽略；不存、不发、不影响任何设置。

职位（`logic/positions.ts`）只决定坐哪张工位（职级 1–2 坐高管室或第一排，3–4 坐每排最左）、名片和列表里的头衔、工牌颜色；名牌仍是名字和状态两行，没有职位的人和以前一样。0 级办公室不会因为头衔多出工位排。测试时在页面打开前设 `window.__AO_ORG_FIXTURE__ = 'demo'`，用页面自带的假组织架构。

截图脚本还可以在页面打开前设 `window.__AO_OFFICE3D_TEAM__ = 8`（0–20 的整数），让 3D 视图画一组替身成员，用来看 2、8、12、20 人的房间。性能脚本 `scripts/verify-office3d-perf.mjs` 另设 `window.__AO_OFFICE3D_BENCH__ = true`：画布每帧都渲染、不再自动降画质，并在 `window.__AO_OFFICE3D_STATS__.frame` 里写上一帧的 draw call（主通道、阴影通道分开）、三角形、几何体、贴图、program 数，在 `gpuBytesEstimate` 里写显存估算；上限见 `scripts/office3d-budget.json`。不设时这些都不运行。脚本还在同一套上限下量最坏情形（20 人各穿最重的一套、每人都不同、最重的装修、两者一起，L0、L3、L5、L6，再摆满目录里每种家具；外加推近，沿途每一帧取最高值），并在全员换装 30 次、换装修 30 次后核对资源数和原来完全一样；它改了上面两个变量后在 `window` 上发 `ao-office3d-bench-change`，视图就重新读一遍（只在性能模式下监听）。这只是页面上的一个变量：内核、存储、网址里的内容都进不来，也不会写回任何设置；不设时不起作用。

### 小动作（SW-F）

- 什么时候做：`logic/gestureCues.ts`（纯函数，只看成员前后两次的状态和发薪记录，人数和间隔都有上限）；由 `hooks/useGestures.ts` 播放。
- 还在等的人：`logic/waitingCues.ts`。一阵一阵地来：几个人在 3.4 秒内挥手或看过去，然后停到满 1 分钟，停的时候不请求新帧；2 分钟没有碰鼠标键盘就改成 4 分钟一阵，回来后恢复。这几种动作每秒只画 30 帧。出错的人不挥手，是低头再抬头、手挠头（`sorry`），嘴角朝下、眉毛皱起（`scene/worriedFace.ts`，改在头的几何体里，不多一次 draw call）。
- 睡着的人闭眼：`scene/closedEyes.ts`，两条中间微微下弯的线，每个人自己的骨架多两根骨头，把眼睛原来的八个角上下挪，头的几何体还是大家共用一份，所以谁睡着都不多三角形、draw call、几何体和着色程序。睡着 = `act` 是 `nap` 或 `doze`，或者午休时间里坐着歇的人；走路、做动作、欢呼时睁眼，减少动态时也闭眼。眼睛和名牌上的 Zz 用同一个判断（`scene/acts.ts` 的 `asleepInPicture`）：站着的人不闭眼，也没有 Zz；睡着的人起身或做动作的那一会儿由场景告诉视图（`SceneRuntime.stirs`），Zz 跟着收起。
- 做完和返工：人先在工位上站起来、转向镜头做动作，椅子往后滚开（`DeskPlace.chairBack`、`instancing.ts` 的 `rollChairs`），人走开后椅子再推回去；返工的人做完坐回去。`ScenePerson.seatFixed`：座位不能动的人（轮椅）原地做动作，椅子不滚，人不离地；现在还没有人设它。
- 怎么做：`scene/gestures.ts`（一次性的）、`scene/acts.ts`（持续的，`ScenePerson.act`）、`scene/personBody.ts`（每帧叠在片段上）、`scene/sweat.ts`（汗滴）。汗滴和交接的文件夹各合成一次 draw call，不管有几个（`scene/hanging.ts`：每个是一个实例，画之前按骨头算位置）。模型没有肘关节、头很大，手臂用方向给，`gestures.test.ts` 会量手有没有进到头里。
- 减少动态效果：都不播，汗滴停在脸侧，其余只剩名牌图标、气泡图标和离线的“…”。
- 截图开关：`window.__AO_OFFICE3D_CUES__ = [{ id, cue, to?, afterMs }]`，`cue` 是 `pump | cheer | stretch | sleeves | wave | sorry | hop | nod | glance | sweat`。
- 测试开关：页面里先设 `window.__AO_OFFICE3D_GESTURE_LOG__ = []`，谁真的开始做动作就记一条 `{ id, what }`（还有 `worried` / `smiling`、`eyes-shut` / `eyes-open`，以及椅子停下时的位置：`chair:<成员>` 记 `in` / `seat` / `back`）；不设就什么都不记。
