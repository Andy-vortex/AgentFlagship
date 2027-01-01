// Every failure the screen shows goes through here: what did not happen, why, and what to do next.
// Kernel text is data. It is only ever rendered as plain text (React text nodes), never as HTML.
// Keep this file free of runtime imports so the unit tests can load it directly.

import type { SessionHasWork, WorktreeLeftover } from '@agent-office/shared';

export type KernelErrorKind = 'http' | 'network' | 'timeout' | 'aborted' | 'not-connected';

export interface KernelErrorInit {
  kind: KernelErrorKind;
  status?: number;
  code?: string;
  /** The kernel's own `error` text, or the underlying exception message. */
  serverMessage?: string;
  /** Everything we know, for the expandable detail. Plain text. */
  raw: string;
  memberRun?: string;
  details?: string;
  check?: unknown;
  path?: string;
  reasonCode?: string;
  hasWork?: SessionHasWork;
  left?: string[];
  leftUnsure?: string;
  /** With `WORKTREE_LEFTOVER_NOT_REMOVED` or `WORKTREE_LEFTOVER_NOT_STRUCK`: the entry re-read from the list after the refusal. */
  entry?: WorktreeLeftover | null;
}

/** A failed kernel request. `message` is already a short Chinese reason. */
export class KernelError extends Error {
  kind: KernelErrorKind;
  status?: number;
  code?: string;
  serverMessage?: string;
  raw: string;
  /** With `THREAD_RUN_CHANGED`: the run of the member that is at work. */
  memberRun?: string;
  /** What the system or git said, not in the user's words. */
  details?: string;
  /** With `LOCAL_PROJECT_UNMERGED`: what is in the copy (`LocalCopyCheck`). */
  check?: unknown;
  /** The refused field (`INVALID_SCHEDULE`) and why a sentence was refused (`SCHEDULE_CONTENT_REFUSED`). */
  path?: string;
  reasonCode?: string;
  /** With `SESSION_HAS_WORK`: what the members left. */
  hasWork?: SessionHasWork;
  /** With `SESSION_NOT_FOUND`: what of its members is there still, a line each, and why that may not be all. */
  left?: string[];
  leftUnsure?: string;
  /** With `WORKTREE_LEFTOVER_NOT_REMOVED` or `WORKTREE_LEFTOVER_NOT_STRUCK`: the entry re-read from the list after the refusal. */
  entry?: WorktreeLeftover | null;

  constructor(init: KernelErrorInit) {
    super(explain(init).reason);
    this.name = 'KernelError';
    this.kind = init.kind;
    this.status = init.status;
    this.code = init.code;
    this.serverMessage = init.serverMessage;
    this.raw = init.raw;
    this.memberRun = init.memberRun;
    this.details = init.details;
    this.check = init.check;
    this.path = init.path;
    this.reasonCode = init.reasonCode;
    this.hasWork = init.hasWork;
    this.left = init.left;
    this.leftUnsure = init.leftUnsure;
    this.entry = init.entry;
  }
}

export interface ErrorCopy {
  /** Short reason. Leave out to use the kernel's own Chinese text (it is specific, e.g. upload limits). */
  reason?: string;
  /** What the reason means for the line that was sent. Kept apart: another time it was sent may have arrived (`UiError.cause`). */
  claim?: string;
  /** Append the kernel's Chinese text after the reason. */
  withServer?: boolean;
  hint: string;
  /** The kernel's text is not cut: it names something the user has to find, and a name can be long. */
  whole?: true;
  /** The original text helps us here: where it can be unfolded, `REPORT_HINT` asks for it. Never put that into `hint`. */
  report?: true;
}

/** Only for a place that shows the original text on request: ErrorBanner and FormFailure (test/failure-notices.test.ts). */
export const REPORT_HINT = '反复出现的话，展开详情复制原始信息反馈给我们。';

const REFRESH = '刷新列表后再试。';
const OPEN_IN_EDITOR = '可以在编辑器里直接打开。';

/** Not from the kernel: this UI refuses to send a change to a kernel of another version (api/session.ts). */
export const OTHER_VERSION = 'KERNEL_OTHER_VERSION';
/** Likewise when the kernel answers, but not with its version. */
export const UNREAD_VERSION = 'KERNEL_VERSION_UNREAD';

/** Kernel error code → copy. The one place to add a new code. */
export const ERROR_COPY: Readonly<Record<string, ErrorCopy>> = {
  SESSION_NOT_FOUND: { reason: '这段对话已经不存在（可能在别处删掉了）', hint: '换一段对话继续，或刷新页面更新对话列表。' },
  SESSION_AT_WORK: { reason: '还有成员在干活，或者这一轮还没结束', hint: '最好等这一轮结束再删。不想等可以打开这段对话点「全部停止」，但成员手上还没交付的改动会一起丢掉。' },
  // The kernel's own text says which folder, why, and what is gone all the same.
  SESSION_FOLDERS_STAY: { hint: '处理好以后可以再删一次，会从头看一遍再问你。原因日志里也有。' },
  SESSION_BEING_DELETED: { reason: '这段对话正在删，还没有做完', hint: '等它做完，再看对话列表。' },
  SESSION_HAS_WORK: { reason: '成员的工作树里有别处没有的成果', hint: '再删一次，看清楚会丢什么再决定。' },
  // The kernel names the result to go to, and the way out when the folder will not come back.
  SESSION_UNDO_OPEN: { reason: '有一次撤销还没有做完，要在这段对话里处理', withServer: true, hint: '按上面说的处理好，再删一次。' },
  MESSAGE_NOT_FOUND: { reason: '找不到这条消息', hint: '回到最新消息后再试。' },
  MEMORY_NOT_FOUND: { reason: '这条记忆已经不存在', hint: REFRESH },
  SKILL_NOT_FOUND: { reason: '这个技能已经不存在', hint: REFRESH },
  PROVIDER_NOT_FOUND: { reason: '关联的模型服务商不存在', hint: '在设置里确认服务商还在，再试一次。' },
  CUSTOM_AGENT_NOT_FOUND: { reason: '这个成员已经不存在', hint: REFRESH },
  LOCAL_RELAY_NOT_FOUND: { reason: '没找到可导入的本地中转程序', hint: '重新扫描本地中转程序后再试。' },
  EXTERNAL_SOURCE_NOT_FOUND: { reason: '没有这个配置来源', hint: REFRESH },
  // The panel shows the reason alone, so the way out is in it. By then it has read the list again by itself.
  WORKSPACE_COMMANDS_NOT_FOUND: { reason: '你看到的那条命令记录已经不存在，请看过列表里现在的命令再决定', hint: REFRESH },
  WORKSPACE_COMMANDS_CHANGED: { reason: '命令内容已经变化，请看过列表里现在的命令再决定', hint: '刷新后重新查看，再决定是否执行。' },
  WORKSPACE_COMMANDS_DAMAGED: { reason: '这条记录对不上，不能允许。请点「撤销」，下次用到时会重新询问', hint: '刷新没有用：是保存的记录坏了，不是命令变了。' },
  WORKSPACE_COMMAND_HIDDEN_CHARACTERS: { reason: '命令里包含隐藏控制字符，已拒绝执行', hint: '请检查项目里的命令脚本，去掉不可见字符后再试。' },
  PAYLOAD_TOO_LARGE: { reason: '提交的内容太大', hint: '精简或拆分内容后再试。' },
  FILE_NOT_FOUND: { reason: '文件不存在或读不到', hint: '确认文件还在项目里。' },
  PATH_FORBIDDEN: { reason: '路径在项目目录之外，不允许访问', hint: '只能打开当前项目里的文件。' },
  WORKSPACE_FORBIDDEN: { reason: '只能访问已经打开的项目目录', hint: '先打开这个项目，再试一次。' },
  SENSITIVE_FILE_BLOCKED: { reason: '这是敏感配置文件，安全策略不允许读取', hint: OPEN_IN_EDITOR },
  FILE_TOO_LARGE: { reason: '文件超过 10MB 预览上限', hint: OPEN_IN_EDITOR },
  UNSUPPORTED_ASSET_TYPE: { reason: '这种文件不能预览（只支持图片、SVG、HTML、PDF）', hint: OPEN_IN_EDITOR },
  UPLOAD_TOO_LARGE: { hint: '压缩或拆成几次上传。' },
  UPLOAD_FILE_TOO_LARGE: { hint: '换一个小一点的文件，或压缩后重传。' },
  UPLOAD_TOO_MANY_FILES: { hint: '分几次上传。' },
  INVALID_FORM_DATA: { reason: '上传的内容不完整', hint: '重传一次。' },
  NO_FILE_UPLOADED: { reason: '没有收到文件', hint: '重新选择文件后重传。' },
  INVALID_MESSAGE: { reason: '消息内容是空的', hint: '写点内容再发送。' },
  API_KEY_REQUIRED: { hint: '在设置里填写这个服务商的 API Key 后再试。' },
  // Done and kept, not shown yet: asking again would have the same work done twice.
  STORED_LATER: { hint: '先不用再点。关掉占着数据库的程序会快一些。' },
  DELIVERY_CONFLICT: { hint: '交付的现场已经变化，刷新后重新核对。' },
  // A stop that came too late or has nothing to stop. The kernel's sentence says what happened.
  ALREADY_MERGED: { hint: '交付回执里有这一轮的结果。' },
  TASK_NOT_STOPPABLE: { hint: '在对话里可以看到它现在的状态。' },
  RECOVERY_CONFLICT: { hint: '现场已经变化，刷新后重新核对再决定。' },
  [OTHER_VERSION]: { reason: '本地服务和界面不是同一版，什么都没有做', hint: '请重启应用。' },
  [UNREAD_VERSION]: { reason: '没有读到本地服务的版本，什么都没有做', hint: '再试一次；一直这样的话，请重启应用。' },
  // A yes to something the user was not shown, or not any more. Nothing was done.
  SHOWN_CHANGED: { withServer: true, reason: '内容变了，请重新确认', hint: '看过现在的内容，再确认一次。' },
  SHOWN_MISSING: { reason: '没有核对到你看到的内容，什么都没有做', hint: '看过卡片上现在的内容，再确认一次。' },
  INTERNAL_ERROR: { reason: '本地服务处理时出错了', withServer: true, hint: '再试一次。', report: true },
  // Folders that are not Git repositories, opened as projects through an internal copy.
  INVALID_LOCAL_PROJECT: { reason: '这个文件夹或设置用不了', withServer: true, hint: '按提示改一下再试。' },
  LOCAL_PROJECT_NOT_FOUND: { reason: '没有这个本地文件夹项目', hint: REFRESH },
  LOCAL_PROJECT_EXISTS: { reason: '这个文件夹已经是项目了', hint: '关掉这个窗口，再打开一次这个文件夹。' },
  LOCAL_PROJECT_BUSY: { reason: '这个文件夹正在导入或刷新', hint: '等它做完，或先取消，再试一次。' },
  LOCAL_PROJECT_IN_USE: { hint: '等它结束，或按上面说的处理好，再试一次。' },
  LOCAL_PROJECT_ASK_GONE: { reason: '这个确认已经用过或过期了', hint: '重新导入，再按新的内容确认。' },
  LOCAL_PROJECT_DELETE_FAILED: { reason: '给成员用的那一份没有删干净，你的文件夹没有动过', hint: '关掉可能正在用它的程序，再删一次。' },
  LOCAL_PROJECT_CANCELLED: { reason: '已取消，什么都没有动', hint: '要移除的话，再点一次。' },
  LOCAL_PROJECT_UNMERGED: { hint: '看过列出来的内容，确定不要了再确认一次。' },
  WRITEBACK_CONFLICT: { reason: '有文件你也改过，没有写回', hint: '看下面恢复卡片里列出的文件，再决定用谁的版本。' },
  WRITEBACK_FILE_BUSY: { reason: '文件正被其他程序打开，没有写回', withServer: true, hint: '关掉占用文件的程序，再点「写回文件夹」。' },
  WRITEBACK_FAILED: { reason: '写回没有完成', withServer: true, hint: '看过恢复卡片里的说明，再试一次。' },
  WRITEBACK_UNDO_FAILED: { reason: '没有撤销', withServer: true, hint: REFRESH },
  OVERWRITE_SELECTION_REQUIRED: { reason: '需要先逐个查看并表态冲突文件再确认', hint: '刷新后逐个查看冲突文件并表态，再确认。' },
  OVERWRITE_SELECTION_INVALID: { reason: '这次冲突表态的内容无效', hint: '重新查看冲突文件并表态后再提交。' },
  OVERWRITE_SELECTION_MISMATCH: { reason: '冲突名单已变化或还没表态完', hint: '重新查看冲突列表后再提交。' },
  OVERWRITE_NOT_ALLOWED_FOR_FILE: { reason: '有文件不能直接改用成员的版本', withServer: true, hint: '可以改选「留我的」，或处理好后再试。' },
  OVERWRITE_SEEN_STALE: { whole: true, hint: '重新查看列出的文件后再决定；如果是暂时读不了，处理好后再试。' },
  INVALID_CONFLICT_CONTENT_REQUEST: { reason: '查看冲突内容的请求无效', hint: REFRESH },
  RUN_NOT_FOUND: { reason: '找不到这一轮任务记录', hint: REFRESH },
  WRITEBACK_NOT_IN_CONFLICT: { reason: '这一轮当前没有等待处理的写回冲突', hint: REFRESH },
  CONFLICT_FILE_NOT_FOUND: { reason: '这个路径不在当前的冲突名单里', hint: REFRESH },
  CONFLICT_CONTENT_UNAVAILABLE: { reason: '暂时没法读取冲突文件内容', withServer: true, hint: REFRESH },
  LOCAL_FOLDER_IS_GIT: { reason: '这个文件夹在一个 Git 仓库里', hint: '关掉这个窗口再打开它一次，会按 Git 项目处理。' },
  GIT_MISSING: { reason: '没有可用的 Git', withServer: true, hint: '安装或更新 Git 后再试。' },
  // Not known to be missing: the kernel's sentence says what happened and that nothing started.
  GIT_NOT_RESPONDING: { hint: '稍等一下再试；一直这样的话，重启电脑后再试。' },
  // Small world (packages/shared/src/world.ts WORLD_ERROR_CODES).
  WORLD_LEDGER_CORRUPT: { reason: '小世界的账本和余额对不上，暂时停用', hint: '其他功能不受影响；重启应用后再看。', report: true },
  INVALID_WORLD_PROFILE: { reason: '办公室名字不符合要求', withServer: true, hint: '名字要 1 到 24 个字，不能换行。' },
  INVALID_MILESTONES_SEEN: { reason: '看过的里程碑没有记下来', withServer: true, hint: '不影响徽章本身，过一会儿会再试。' },
  INVALID_MEMBER_PROFILE: { reason: '成员资料不符合要求', withServer: true, hint: '检查名字、语气和口头禅的长度，不能换行。' },
  INVALID_EQUIPMENT: { reason: '这件物品装不到这个位置', hint: '刷新后重新选择。' },
  INVALID_LEDGER_QUERY: { reason: '账本筛选条件无效', hint: '清除筛选后再试。' },
  INVALID_PURCHASE: { reason: '这次购买的内容无效', hint: '刷新商店后再试。' },
  MEMBER_NOT_FOUND: { reason: '这个成员已经不存在', hint: REFRESH },
  OWNED_ITEM_NOT_FOUND: { reason: '这件物品已经不在了', hint: REFRESH },
  ITEM_NOT_FOUND: { reason: '商店里没有这件商品', hint: '刷新商店后再试。' },
  REVISION_CONFLICT: { reason: '资料刚被改过，已载入最新版本', hint: '你填的内容还在，确认后再保存一次。' },
  NOT_OWNER: { reason: '这件物品不属于这个成员', hint: '先给这个成员买一件。' },
  SLOT_MISMATCH: { reason: '这件物品不是这个位置的', hint: '换一个位置，或选别的物品。' },
  ITEM_RETIRED: { reason: '这件商品已经下架', hint: '已经买到的照样能用；换一件别的买。' },
  ITEM_NOT_FOR_SALE: { reason: '这件是里程碑奖励，不能购买', hint: '达成对应的里程碑后会自动放进仓库。' },
  PAYER_MISMATCH: { reason: '这件商品不能由这个账户付款', hint: '服装和个人装备由成员自己的钱包付，家具、装修、扩建、设施和宠物由金库付。' },
  ITEM_OUT_OF_SEASON: { reason: '还没到季节，暂时买不到', withServer: true, hint: '到了季节会再上架，每年都有；已经买到的一直能用。' },
  ITEM_LOCKED: { reason: '这件商品还没解锁', hint: '先买齐它要求的前一项。' },
  ALREADY_OWNED: { reason: '已经有这件了', hint: '在换装里直接穿上。' },
  OWNED_LIMIT: { reason: '这件商品已经买到上限', hint: '换一件别的买。' },
  INSUFFICIENT_FUNDS: { reason: '余额不够', withServer: true, hint: '任务验收通过并合入后成员会领到薪水，攒够了再买。' },
  IDEMPOTENCY_KEY_REUSED: { reason: '这次购买和上一笔请求冲突了', hint: '关掉确认框，重新点一次「买」。' },
  INVALID_LAYOUT: { reason: '这次布置的内容无效', hint: '刷新后再摆一次。' },
  NOT_PLACEABLE: { reason: '只有公司买下的家具能摆进办公室', hint: '换一件家具。' },
  DECOR_SLOT_MISMATCH: { reason: '这件装修不能用在这个位置', hint: '换一件，或换一个位置。' },
  LAYOUT_CONFLICT: { reason: '办公室的布置刚在别处改过', hint: '看过最新的样子再改一次。' },
  PLACEMENT_OUT_OF_ROOM: { reason: '这里放不下', hint: '换一个没有桌椅、墙和走道的地方。' },
  PLACEMENT_LIMIT: { reason: '办公室里的家具已经摆满了', hint: '最多摆 120 件，先收起别的。' },
  // What the user says to a member at work (POST /api/threads/{id}/intervene, action input). The words stay beside the line
  // while the member goes on, so they say how it was then.
  THREAD_ENDED: { reason: '成员当时已经结束', claim: '这条没有送到', hint: '需要接着做的话，点上面的「重新规划」，或在对话里告诉主控。' },
  THREAD_NOT_RECEIVING: { reason: '成员当时收不到', claim: '这条没有送到', withServer: true, hint: '等成员开始干活后再发，或在对话里告诉主控。' },
  THREAD_INPUT_TOO_LATE: { reason: '本地服务太忙，10 秒内没轮到这条', claim: '没有送', hint: '这一次不会再补送，要送到就再发一次。' },
  THREAD_INPUT_PENDING: { reason: '当时前面还有一条没写完，这一次没有打字', hint: '先看终端里有没有这一句，再决定要不要重发。' },
  THREAD_INPUT_WRITING: { reason: '成员没能及时把这一句收完，当时还在往它那边写', hint: '先看终端里有没有这一句，再决定要不要重发。' },
  THREAD_RUN_CHANGED: { reason: '成员已经换了一次运行（或程序重启过）', claim: '这一次没有打字', hint: '要发给现在这次运行，请点「作为新的一句发送」。' },
  THREAD_INPUT_UNCONFIRMED: { reason: '成员随即结束了，不确定有没有读到这条', hint: '先看终端里的说明；需要接着做的话，点上面的「重新规划」。' },
  // Pausing, resuming and stopping it (the other actions of the same route).
  THREAD_NOT_RUNNING: { hint: '看一眼它现在的状态，再决定下一步。' },
  THREAD_NOT_PAUSABLE: { reason: '这个成员暂停不了', withServer: true, hint: '它没有停下，还在继续。不想让它继续，就中止它。' },
  THREAD_NOT_RESUMED: { reason: '这个成员没有恢复', withServer: true, hint: '它没有继续。再点一次「恢复」；还是不行，就中止它再重新规划。' },
  THREAD_PARTLY_PAUSED: { reason: '这个成员只有一部分在跑', withServer: true, hint: '点「再恢复一次」；还是不行，就中止它再重新规划。' },
  // Organization (packages/shared/src/org.ts ORG_ERROR_CODES).
  INVALID_ORG: { reason: '组织架构里有内容不符合要求', withServer: true, hint: '按上面说的改好再保存。' },
  ORG_UNREADABLE: { reason: '组织架构的数据读不出来', hint: '到“设置 → 团队 → 组织架构”里看坏在哪里；限制开着的话，也在那里关。' },
  ORG_NEEDS_UNREADABLE: { whole: true, hint: '数据库文件修好以前，组织架构这一页打不开。' },
  ORG_NOT_READ: { reason: '组织架构的数据这一刻没有读到', hint: '数据库可能正忙，过一会儿再试。' },
  ORG_NOT_SWITCHED_OFF: { reason: '数据库文件现在写不进去', claim: '限制没有关掉，仍在生效', hint: '看看磁盘是不是满了、坏了，或者这个文件不允许写入，处理好再点一次。' },
  ORG_SWITCH_DAMAGED: { reason: '存总开关的那张表坏了，写不进去', claim: '限制没有关掉，仍在生效', hint: '再点一次也没有用；请用组织架构页上方的“修好开关并关掉限制…”。' },
  ORG_SWITCH_NOT_MENDED: { whole: true, hint: '开关修好以前，限制一直生效。' },
  ORG_SWITCH_NOT_REACHED: { whole: true, hint: '总开关关掉以前，限制一直生效。' },
  ORG_POSITION_LOST: { reason: '有人的职位在组织架构里找不到了', withServer: true, hint: '到“设置 → 团队 → 组织架构”里给他重新选一个职位，或者关掉职位限制，再试一次。' },
  ORG_NOT_READY: { reason: '体检还有没确认的问题', hint: '看过体检结果，逐条确认后再让限制生效。' },
  ORG_PAY_NOT_CONFIRMED: { reason: '有职位的工资系数会变，但没有经过你逐行确认', hint: '看清楚现在的数，再改一次工资系数并保存。' },
  // Positions (ruling Q9): which limit it was is in the service's own sentence; where to change it is here.
  SUPERVISOR_NOT_PERMITTED: { reason: '这位成员的职位不允许当主控', withServer: true, hint: '换一位主控，或到“设置 → 团队 → 组织架构”里改。' },
  REVIEW_NOT_PERMITTED: { reason: '主控的职位不允许复核', withServer: true, hint: '到“设置 → 团队 → 组织架构”里允许主控复核，或换一位主控，再试一次。' },
  REVIEW_RANK: { reason: '主控的职级不够复核', withServer: true, hint: '到“设置 → 团队 → 组织架构”里改职级或这条规则，或换职级低一些的成员来做，再试一次。' },
  ORG_NO_WORKERS: { reason: '没有可以接活的成员', withServer: true, hint: '到“设置 → 团队 → 组织架构”里给成员换职位或汇报关系。' },
  ORG_ASSIGNMENT_REFUSED: { reason: '有任务不能派给选定的成员', withServer: true, hint: '换一位成员，或到“设置 → 团队 → 组织架构”里改。' },
  MEMBER_UNAVAILABLE: { reason: '这位成员已不在当前团队中', withServer: true, hint: '换一位成员，或到“设置 → 团队”里查看和管理团队成员。' },
  DISPATCH_NOT_CHECKED: { hint: '数据库可能正忙，过一会儿再试。' },
  DISPATCH_NOT_SAVED: { hint: '这次没有派工，稍后再试一次。' },

  // Scheduled tasks (packages/shared/src/schedule.ts SCHEDULE_ERROR_CODES).
  INVALID_SCHEDULE: { reason: '定时任务里有内容不符合要求', withServer: true, hint: '改好标出来的那一项再保存。' },
  SCHEDULE_NOT_FOUND: { reason: '这个定时任务已经不存在', hint: REFRESH },
  SCHEDULE_LIMIT: { reason: '定时任务的数量到上限了', withServer: true, hint: '删掉或停用一个不用的，再试一次。' },
  SCHEDULE_SESSION_APPROVAL_OFF: { reason: '这段对话关着“先给我看方案”，不能定时运行', hint: '在输入框的更多选项里打开“先给我看方案”，再试一次。' },
  SCHEDULE_CONTENT_REFUSED: { reason: '这句话不能设成定时任务', withServer: true, hint: '换一句话：说清要做什么，不要写确认方案、点名成员或没有授权的技能。' },

  // Member work-tree leftovers (WP1-UI-2a / WP1-UI-3a).
  WORKTREE_LEFTOVER_INVALID: { reason: '残留条目参数无效', withServer: true, hint: '刷新残留清单后再试。' },
  WORKTREE_LEFTOVER_NOT_FOUND: { reason: '清单里没有这一条', hint: REFRESH },
  WORKTREE_LEFTOVER_BUSY: { reason: '已经在删它了，等删完再看', hint: '稍后刷新残留清单确认结果。' },
  WORKTREE_LEFTOVER_SEEN_REQUIRED: { reason: '请先查看里面的内容，再确认删除', hint: '重新查看内容后再确认。' },
  WORKTREE_LEFTOVER_NOT_REMOVED: { whole: true, hint: '以刷新后的清单状态为准；需要的话重新查看后再决定。' },
  WORKTREE_LEFTOVER_NOT_STRUCK: { whole: true, hint: '以刷新后的清单状态为准；需要的话按现在的状态处理。' },
};

/** Request-shape codes the kernel sends with a specific Chinese message, e.g. INVALID_PROVIDER, MISSING_PATH. */
const INPUT_CODE = /^(INVALID|MISSING)_[A-Z0-9_]+$/;
const INPUT_COPY: ErrorCopy = { hint: '检查填写的内容后再试。' };

const STATUS_COPY: Readonly<Record<number, ErrorCopy>> = {
  400: { reason: '请求内容无效', hint: '检查填写的内容后再试。' },
  401: { reason: '本机会话已失效', hint: '刷新页面或重新打开应用，重新连接本地服务。' },
  403: { reason: '没有权限执行这个操作', hint: '确认操作的是当前项目里的内容。' },
  404: { reason: '要操作的内容不存在', hint: '刷新页面后再试。' },
  408: { reason: '本地服务太久没有响应', hint: '稍后再试；一直这样的话，重启应用。' },
  409: { reason: '内容已经变化，和这次操作冲突', hint: '刷新后再试。' },
  413: { reason: '内容太大', hint: '减小内容后再试。' },
  504: { reason: '本地服务太久没有响应', hint: '稍后再试；一直这样的话，重启应用。' },
};
const SERVER_ERROR_COPY: ErrorCopy = { reason: '本地服务出错了', hint: '再试一次。', report: true };

const KIND_COPY: Readonly<Record<Exclude<KernelErrorKind, 'http'>, Required<Pick<ErrorCopy, 'reason' | 'hint'>>>> = {
  network: { reason: '连不上本地服务', hint: '本地服务可能已退出或正在重启。稍后再试；桌面版可以重新打开应用。' },
  timeout: { reason: '本地服务太久没有响应', hint: '稍后再试；一直这样的话，重启应用。' },
  aborted: { reason: '操作已取消', hint: '需要的话再操作一次。' },
  'not-connected': { reason: '还没有连上本地服务', hint: '等连接恢复后再试。' },
};

const UNKNOWN_HINT = '再试一次。';
const MAX_REASON = 200;
const MAX_RAW = 4000;

const hasChinese = (text: string | undefined): text is string => !!text && /[\u4e00-\u9fff]/.test(text);
const clip = (text: string, max: number) => (text.length > max ? text.slice(0, max - 1) + '…' : text);

export interface Explained {
  reason: string;
  /** `UiError.cause`, where the copy has a claim of its own. */
  cause?: string;
  hint: string;
  /** Plain-text original information; empty when there is nothing more than the reason. */
  raw: string;
  /** False when the code (or exception) is not in the tables above and fallback copy was used. */
  known: boolean;
  /** The original text is worth passing on (`REPORT_HINT`). */
  report: boolean;
  /** Nobody knows whether the kernel did it: the request left, no answer came. Never say 「没有成功」 then. */
  unsure: boolean;
}

/** Kinds, statuses and codes after which it may have been done all the same. */
const UNSURE_KINDS: readonly KernelErrorKind[] = ['network', 'timeout', 'aborted'];
const UNSURE_CODES: readonly string[] = ['THREAD_INPUT_UNCONFIRMED', 'THREAD_INPUT_PENDING', 'THREAD_INPUT_WRITING'];
const mayHaveBeenDone = (init: KernelErrorInit) =>
  UNSURE_KINDS.includes(init.kind) || init.status === 408 || init.status === 504 || UNSURE_CODES.includes(init.code ?? '');

/** Turn a kernel failure into Chinese copy. */
export function explain(init: KernelErrorInit): Explained {
  const raw = clip(init.raw, MAX_RAW);
  const unsure = mayHaveBeenDone(init);
  if (init.kind !== 'http') return { ...KIND_COPY[init.kind], raw, known: true, report: false, unsure };
  const byCode = init.code ? ERROR_COPY[init.code] ?? (INPUT_CODE.test(init.code) ? INPUT_COPY : undefined) : undefined;
  const server = hasChinese(init.serverMessage) ? clip(init.serverMessage.trim(), byCode?.whole ? MAX_RAW : MAX_REASON) : undefined;
  const status = init.status ?? 0;
  const byStatus = STATUS_COPY[status] ?? (status >= 500 ? SERVER_ERROR_COPY : undefined);
  if (byCode) {
    const base = byCode.reason ?? server ?? byStatus?.reason ?? '请求没有成功';
    const withServer = (words: string) => (byCode.reason && byCode.withServer && server ? `${words}：${server}` : words);
    const reason = withServer(byCode.claim ? `${base}，${byCode.claim}` : base);
    return { reason, cause: withServer(base), hint: byCode.hint, raw, known: true, report: !!byCode.report, unsure };
  }
  // No code, or one this screen does not know yet: the kernel's Chinese text is the most specific reason we have.
  const reason = server ?? byStatus?.reason ?? `本地服务返回了错误（状态 ${status || '未知'}）`;
  return { reason, hint: byStatus?.hint ?? UNKNOWN_HINT, raw, known: false, report: byStatus ? !!byStatus.report : true, unsure };
}

function rawLine(parts: Array<string | number | undefined>): string {
  return parts.filter((p) => p !== undefined && p !== '').join(' · ');
}

/** A non-2xx response. `body` is the parsed JSON if any, `text` the raw body. */
export function kernelHttpError(status: number, body: unknown, text: string): KernelError {
  const fields = body && typeof body === 'object' ? (body as Record<string, unknown>) : {};
  const error = typeof fields.error === 'string' ? fields.error : undefined;
  const code = typeof fields.code === 'string' ? fields.code : undefined;
  const details = typeof fields.details === 'string' ? fields.details : undefined;
  const serverMessage = error ?? (body === undefined && text ? text.trim() : undefined);
  const hasWork = code === 'SESSION_HAS_WORK' && typeof fields.seen === 'string' && Array.isArray(fields.members)
    ? (body as SessionHasWork) : undefined;
  const left = Array.isArray(fields.left) ? fields.left.filter((line): line is string => typeof line === 'string') : undefined;
  const entry = code === 'WORKTREE_LEFTOVER_NOT_REMOVED' || code === 'WORKTREE_LEFTOVER_NOT_STRUCK'
    ? (fields.entry === null ? null : (fields.entry && typeof fields.entry === 'object' ? (fields.entry as WorktreeLeftover) : undefined))
    : undefined;
  return new KernelError({
    kind: 'http', status, code, hasWork, left, leftUnsure: typeof fields.leftUnsure === 'string' ? fields.leftUnsure : undefined, serverMessage, memberRun: typeof fields.memberRun === 'string' ? fields.memberRun : undefined,
    path: typeof fields.path === 'string' ? fields.path : undefined, reasonCode: typeof fields.reasonCode === 'string' ? fields.reasonCode : undefined,
    details, check: fields.check, entry,
    raw: rawLine([`HTTP ${status}`, code, serverMessage, details]),
  });
}

/** A request that never got a response: offline kernel, timeout, cancellation, no session yet. */
export function kernelTransportError(err: unknown): KernelError {
  if (err instanceof KernelError) return err;
  const name = err instanceof Error || (typeof err === 'object' && err !== null && 'name' in err)
    ? String((err as { name?: unknown }).name ?? '') : '';
  const message = err instanceof Error ? err.message : typeof err === 'string' ? err : '';
  const raw = rawLine([name, message]) || String(err);
  if (name === 'TimeoutError') return new KernelError({ kind: 'timeout', serverMessage: message, raw });
  if (name === 'AbortError') return new KernelError({ kind: 'aborted', serverMessage: message, raw });
  if (message === NOT_CONNECTED) return new KernelError({ kind: 'not-connected', serverMessage: message, raw });
  return new KernelError({ kind: 'network', serverMessage: message, raw });
}

/** The exact text kernelFetch rejects with before a session exists (api/session.ts). */
export const NOT_CONNECTED = '仅可访问已连接的本地服务';

/** What the user was doing. Names follow the words already on screen. */
export const ACTION_LABELS = {
  bootstrap: '连接本地服务',
  createSession: '新建对话',
  switchSession: '打开对话',
  turnPage: '加载历史消息',
  updateSession: '修改对话设置',
  renameSession: '修改对话标题',
  deleteSession: '删除对话',
  sendMessage: '发送消息',
  upload: '上传附件',
  approvePlan: '确认方案',
  startHeldTurn: '开始这句话',
  revisePlan: '提交修改意见',
  cancelPlan: '取消方案',
  dropHeldTurn: '收起这句话',
  stopAll: '停止全部任务',
  intervene: '操作任务',
  pauseMember: '暂停成员',
  resumeMember: '恢复成员',
  stopMember: '中止成员',
  inject: '发送纠偏说明',
  scanAgents: '扫描本机 CLI',
  installCli: '安装 CLI',
  scanRelays: '扫描本地中转程序',
  refreshUsage: '刷新用量',
  refreshPool: '刷新模型池',
  loadWorld: '加载小世界',
  renameWorld: '修改办公室名字',
  updateMemberProfile: '保存成员资料',
  equipItem: '换装',
  unequipItem: '换回默认装扮',
  purchaseItem: '购买',
  arrangeOffice: '改办公室布置',
  loadLedger: '加载账本',
  loadCatalog: '加载商店',
  loadOrg: '加载组织架构',
  saveOrg: '保存组织架构',
  saveSkill: '保存技能',
  saveProvider: '保存服务商',
  createMember: '创建虚拟成员',
  saveMemory: '保存记忆',
  deleteProvider: '删除服务商',
  deleteMember: '删除虚拟成员',
  importSkill: '导入技能',
  deleteSkill: '删除技能',
  toggleSkill: '开关技能',
  deleteMemory: '删除记忆',
  pinMemory: '改置顶',
  compactMemory: '整理对话要点',
  clearLogs: '清空派工记录',
  importRelay: '导入本地中转',
  assignModel: '改接入方式',
  exportOrg: '导出组织架构',
  checkOrgFile: '核对导入文件',
  importOrg: '导入组织架构',
  loadSchedules: '加载定时任务',
  saveSchedule: '保存定时任务',
  enableSchedule: '启用定时任务',
  disableSchedule: '停用定时任务',
  deleteSchedule: '删除定时任务',
  runSchedule: '立即运行',
  loadPlugins: '读取插件清单',
  updatePlugin: '更新插件权限',
  loadTeamCatalog: '读取团队模板',
  previewTeamTemplate: '校验团队模板',
  importTeamTemplate: '导入团队模板',
  importBenchmark: '导入试验记录',
  loadDraft: '读取草稿',
  saveDraft: '保存草稿',
  refreshWorkbench: '刷新项目总览',
  updateWorkbench: '更新项目总览',
} as const;
export type ActionId = keyof typeof ACTION_LABELS;

export interface UiError {
  /** One line: 「<动作>失败：<原因>」 */
  headline: string;
  /** Only the reason, without the action and without what it means for the line (`ErrorCopy.claim`). */
  cause?: string;
  hint: string;
  raw: string;
  known: boolean;
  report: boolean;
  unsure: boolean;
}

/** Anything thrown → copy. Errors that are not from a kernel request keep their own Chinese text. */
export function explainAny(err: unknown): Explained {
  if (err instanceof KernelError) return explain(err);
  if (err instanceof Error) {
    if (err.name === 'TimeoutError' || err.name === 'AbortError' || err instanceof TypeError) return explain(kernelTransportError(err));
    const raw = rawLine([err.name, err.message]);
    if (hasChinese(err.message)) return { reason: clip(err.message, MAX_REASON), hint: '稍后再试。', raw: '', known: true, report: false, unsure: false };
    return { reason: '出现了意外错误', hint: UNKNOWN_HINT, raw: clip(raw, MAX_RAW), known: false, report: true, unsure: false };
  }
  return { reason: '出现了意外错误', hint: UNKNOWN_HINT, raw: clip(String(err), MAX_RAW), known: false, report: true, unsure: false };
}

/** The kernel did nothing, because the yes was not for what holds now: the user is asked again where they said it. */
export function asksAgain(err: unknown): { headline: string; why: string } | undefined {
  if (!(err instanceof KernelError) || (err.code !== 'SHOWN_CHANGED' && err.code !== 'SHOWN_MISSING')) return undefined;
  return { headline: ERROR_COPY[err.code].reason!, why: err.serverMessage ?? '' };
}

/** The headline when no answer came (`unsure`): nobody knows whether it was done, so it does not say 「失败」. */
export function unansweredHeadline({ headline }: Pick<UiError, 'headline'>): string {
  return headline.replace('失败：', '没有等到结果：');
}

export function describeFailure(action: ActionId, err: unknown): UiError {
  const { reason, ...rest } = explainAny(err);
  return { headline: `${ACTION_LABELS[action]}失败：${reason}`, cause: reason, ...rest };
}
