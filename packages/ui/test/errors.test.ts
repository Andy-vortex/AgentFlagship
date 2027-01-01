import assert from 'node:assert/strict';
import test from 'node:test';
import {
  ACTION_LABELS, ERROR_COPY, asksAgain, KernelError, NOT_CONNECTED, describeFailure, unansweredHeadline, explainAny, kernelHttpError, kernelTransportError,
} from '../src/api/errors.ts';

const CJK = /[\u4e00-\u9fff]/;

// Every code the Rust kernel sends today (crates/kernel/src: ApiError::new/not_found/conflict/bad_request, too_large), with its status.
const KERNEL_CODES: Array<[string, number, string]> = [
  ['SESSION_NOT_FOUND', 404, '会话不存在'], ['MESSAGE_NOT_FOUND', 404, '未找到对应历史消息'],
  ['MEMORY_NOT_FOUND', 404, '记忆条目不存在'], ['SKILL_NOT_FOUND', 404, 'Skill 不存在'],
  ['PROVIDER_NOT_FOUND', 404, '服务商不存在'], ['CUSTOM_AGENT_NOT_FOUND', 404, '自定义成员不存在'],
  ['LOCAL_RELAY_NOT_FOUND', 404, '未找到可导入的本地中转通道或端点配置'], ['EXTERNAL_SOURCE_NOT_FOUND', 404, '没有这个来源'],
  ['WORKSPACE_COMMANDS_NOT_FOUND', 404, '没有这条记录'], ['WORKSPACE_COMMANDS_CHANGED', 409, '命令内容已经变化，请刷新后重新查看'],
  ['WORKSPACE_COMMANDS_DAMAGED', 409, '这条记录对不上，不能允许。请点「撤销」，下次用到时会重新询问'],
  ['WORKSPACE_COMMAND_HIDDEN_CHARACTERS', 400, '工作区命令包含隐藏控制字符'], ['PAYLOAD_TOO_LARGE', 413, '请求内容过大'],
  ['FILE_NOT_FOUND', 404, '文件不存在或无法读取'], ['PATH_FORBIDDEN', 403, '禁止越权访问工作区之外的路径'],
  ['WORKSPACE_FORBIDDEN', 403, '只能访问已打开的项目目录'], ['SENSITIVE_FILE_BLOCKED', 403, '安全策略禁止读取敏感配置文件'],
  ['FILE_TOO_LARGE', 403, '资产文件超过 10MB 预览上限'], ['UNSUPPORTED_ASSET_TYPE', 403, '仅允许预览图片、SVG、HTML 或 PDF 资产文件'],
  ['UPLOAD_TOO_LARGE', 413, '上传内容超过 64MB 上限'], ['UPLOAD_FILE_TOO_LARGE', 413, '单个文件不能超过 20MB'],
  ['UPLOAD_TOO_MANY_FILES', 413, '一次最多上传 10 个文件'], ['INVALID_FORM_DATA', 400, '无效的 multipart/form-data 请求'],
  ['NO_FILE_UPLOADED', 400, '未接收到上传文件'], ['INVALID_MESSAGE', 400, '消息内容不能为空'],
  ['INTERNAL_ERROR', 500, 'SQLITE_BUSY: database is locked'],
  ['API_KEY_REQUIRED', 400, '请先填写 API Key'], ['DELIVERY_CONFLICT', 409, '候选提交已变化，请重新核对'],
  ['RECOVERY_CONFLICT', 409, '请重新核对现场'],
  ['GIT_NOT_RESPONDING', 409, 'git 没有及时回应，这次没有开始，你的文件夹没有改动，请再试一次'],
  ['ALREADY_MERGED', 409, '已经合入，来不及中止。'], ['TASK_NOT_STOPPABLE', 409, '这个任务已经做完，这一轮也结束了，没有可以中止的。'],
  ['LOCAL_PROJECT_NOT_FOUND', 404, '没有这个本地文件夹项目'], ['LOCAL_PROJECT_EXISTS', 409, '这个文件夹已经登记过了'],
  ['LOCAL_PROJECT_BUSY', 409, '这个文件夹正在导入或刷新，等它做完或先取消'], ['LOCAL_PROJECT_ASK_GONE', 409, '这个确认已经用过或过期了，请重新导入'],
  ['LOCAL_PROJECT_IN_USE', 409, '这个文件夹正在派工或规划，或者还有一轮任务没结束，或者程序正在整理保存的那一份。请等它结束或取消后再试，你的文件夹没有动过'],
  ['LOCAL_PROJECT_DELETE_FAILED', 409, '内部副本没有删干净，请再删一次'], ['LOCAL_FOLDER_IS_GIT', 409, '这个文件夹在一个 Git 仓库里，请按 Git 项目打开'],
  ['GIT_MISSING', 409, '需要先安装 Git（2.36 或更新）才能导入本地文件夹'], ['INVALID_LOCAL_PROJECT', 400, '找不到这个文件夹'],
  ['MEMBER_UNAVAILABLE', 409, '没有派工：成员“小码”已不在当前团队中。'],
  ['DISPATCH_NOT_CHECKED', 409, '数据库正忙，没能核对职位并开始这次派工，没有派工，请过一会儿再试一次。'],
  ['DISPATCH_NOT_SAVED', 409, '没能保存这次派工记录，没有派工，可以再试一次。'],
  ['REVIEW_NOT_PERMITTED', 409, '没有派工：这一轮做完要由主控复核，而“小码”的职位“组长”不允许复核。可以在“设置 → 团队 → 组织架构”里改。'],
  ['REVIEW_RANK', 409, '没有派工：这一轮做完要由主控复核，而“小码”职级没有高过这一轮所有干活的人，不能由他复核。可以在“设置 → 团队 → 组织架构”里改。'],
  // The INVALID_* / MISSING_* family: the kernel's own sentence is the reason.
  ['INVALID_PROVIDER', 400, '服务商名称与 Base URL 不能为空'], ['MISSING_PATH', 400, '缺少文件路径参数 path'],
  ['INVALID_EXTERNAL_SOURCE_CONSENT', 400, '请说明是否同意'], ['INVALID_WORKSPACE_COMMAND_DECISION', 400, '请选择执行或不执行'],
];

test('errors: every kernel code has Chinese copy, a next step, and keeps the original text', () => {
  for (const [code, status, error] of KERNEL_CODES) {
    const err = kernelHttpError(status, { error, code }, JSON.stringify({ error, code }));
    const ui = describeFailure('deleteSession', err);
    assert.ok(ui.known, code + ' should be a known code');
    assert.match(ui.headline, /^删除对话失败：/, code);
    assert.match(ui.headline, CJK, code);
    assert.doesNotMatch(ui.headline, /HTTP|\d{3}\b/, code + ' headline must not show a bare HTTP status');
    assert.ok(ui.hint.length > 0 && CJK.test(ui.hint), code + ' needs a next step');
    assert.ok(ui.raw.includes(code) && ui.raw.includes(`HTTP ${status}`) && ui.raw.includes(error), code + ' raw keeps everything');
    assert.ok(err instanceof KernelError && err instanceof Error);
    assert.equal(err.message, ui.headline.replace(/^删除对话失败：/, ''), code + ' message is the same Chinese reason');
  }
});

test('errors: specific kernel copy', () => {
  const gone = describeFailure('switchSession', kernelHttpError(404, { error: '会话不存在', code: 'SESSION_NOT_FOUND' }, ''));
  assert.equal(gone.headline, '打开对话失败：这段对话已经不存在（可能在别处删掉了）');
  // Upload limits: the kernel's sentence carries the actual limit, so it is the reason.
  const big = describeFailure('upload', kernelHttpError(413, { error: '单个文件不能超过 20MB', code: 'UPLOAD_FILE_TOO_LARGE' }, ''));
  assert.equal(big.headline, '上传附件失败：单个文件不能超过 20MB');
  // An English internal error never becomes the headline; it stays in the detail.
  const internal = describeFailure('sendMessage', kernelHttpError(500, { error: 'SQLITE_BUSY: database is locked', code: 'INTERNAL_ERROR' }, ''));
  assert.equal(internal.headline, '发送消息失败：本地服务处理时出错了');
  assert.match(internal.raw, /SQLITE_BUSY/);
  const internalZh = describeFailure('sendMessage', kernelHttpError(500, { error: '数据库写入失败', code: 'INTERNAL_ERROR' }, ''));
  assert.equal(internalZh.headline, '发送消息失败：本地服务处理时出错了：数据库写入失败');
  assert.ok(Object.keys(ERROR_COPY).length >= 20);
  // A yes that did not count is told where it was given (asksAgain), with these words.
  assert.deepEqual(asksAgain(kernelHttpError(409, { error: '变了（文件夹）', code: 'SHOWN_CHANGED' }, '')), { headline: '内容变了，请重新确认', why: '变了（文件夹）' });
  assert.ok(asksAgain(kernelHttpError(409, { error: '没带', code: 'SHOWN_MISSING' }, '')));
  assert.equal(asksAgain(kernelHttpError(409, { error: '恢复版本已变化', code: 'RECOVERY_CONFLICT' }, '')), undefined);
});

test('errors: a Git that did not answer is not told as a missing one', () => {
  const error = 'git 没有及时回应，这次没有开始，你的文件夹没有改动，请再试一次';
  const silent = describeFailure('createSession', kernelHttpError(409, { error, code: 'GIT_NOT_RESPONDING' }, ''));
  assert.equal(silent.headline, '新建对话失败：' + error);
  assert.doesNotMatch(silent.headline + silent.hint, /安装/);
  const missing = describeFailure('createSession', kernelHttpError(409, { error: 'x', code: 'GIT_MISSING' }, ''));
  assert.match(missing.headline + missing.hint, /没有可用的 Git.*安装/);
});

test('errors: a revised plan that is kept and comes later is not asked for again', () => {
  const error = '方案已经做好，也保住了。数据库现在写不进去，多半是正被别的程序占着；等它空出来，方案卡片会自己出现，不用重新规划。';
  const kept = describeFailure('revisePlan', kernelHttpError(404, { error, code: 'STORED_LATER' }, ''));
  assert.ok(kept.known && kept.headline.endsWith(error), kept.headline);
  assert.doesNotMatch(kept.hint, /再试|刷新/);
});

test('errors: a stop that came too late is told in the words of the answer', () => {
  const late = describeFailure('stopAll', kernelHttpError(409, { error: '已经合入，来不及中止。其他还在进行的事已经停下。', code: 'ALREADY_MERGED' }, ''));
  assert.equal(late.headline, '停止全部任务失败：已经合入，来不及中止。其他还在进行的事已经停下。');
  assert.equal(late.hint, '交付回执里有这一轮的结果。');
  const handedIn = describeFailure('intervene', kernelHttpError(409, { error: '这个任务已经做完、交回来了，不能再单独中止。要停下整轮，请用“全部停止”。', code: 'TASK_NOT_STOPPABLE' }, ''));
  assert.equal(handedIn.headline, '操作任务失败：这个任务已经做完、交回来了，不能再单独中止。要停下整轮，请用“全部停止”。');
  assert.doesNotMatch(handedIn.headline + handedIn.hint + late.hint, /内核|runtime|409/);
});

test('errors: an unknown code falls back to copy by status and keeps the original text', () => {
  const unknown = describeFailure('approvePlan', kernelHttpError(409, { error: 'plan locked by another run', code: 'PLAN_LOCKED' }, ''));
  assert.equal(unknown.known, false);
  assert.equal(unknown.headline, '确认方案失败：内容已经变化，和这次操作冲突');
  assert.match(unknown.hint, CJK);
  assert.equal(unknown.raw, 'HTTP 409 · PLAN_LOCKED · plan locked by another run');
  // Unknown code with a Chinese sentence: the kernel's sentence is the most specific reason.
  const zh = describeFailure('sendMessage', kernelHttpError(409, { error: '本项目未启用该技能，请在 Skill / MCP 核对授权。' }, ''));
  assert.equal(zh.headline, '发送消息失败：本项目未启用该技能，请在 Skill / MCP 核对授权。');
  // No JSON at all, an odd status.
  const odd = describeFailure('stopAll', kernelHttpError(418, undefined, '<html>teapot</html>'));
  assert.equal(odd.headline, '停止全部任务失败：本地服务返回了错误（状态 418）');
  assert.match(odd.raw, /HTTP 418 · <html>teapot<\/html>/);
  const server = describeFailure('stopAll', kernelHttpError(502, undefined, ''));
  assert.equal(server.headline, '停止全部任务失败：本地服务出错了');
  // Status-only copy for every status the kernel uses without a code.
  for (const status of [400, 401, 403, 404, 409, 500]) {
    const ui = describeFailure('createSession', kernelHttpError(status, { error: 'x' }, ''));
    assert.match(ui.headline, /^新建对话失败：.*[\u4e00-\u9fff]/, String(status));
    assert.doesNotMatch(ui.headline, /HTTP/);
  }
  // Oversized kernel text is clipped in the headline, not in a way that loses the start.
  const long = describeFailure('createSession', kernelHttpError(400, { error: '很长'.repeat(500) }, ''));
  assert.ok(long.headline.length < 260 && long.headline.endsWith('…'));
});

test('errors: network failure (kernel offline) is Chinese and names the action', () => {
  const err = kernelTransportError(new TypeError('Failed to fetch'));
  assert.equal(err.kind, 'network');
  const ui = describeFailure('deleteSession', err);
  assert.equal(ui.headline, '删除对话失败：连不上本地服务');
  assert.match(ui.hint, /稍后再试/);
  assert.equal(ui.raw, 'TypeError · Failed to fetch');
  // A raw TypeError that never went through the client is still treated as a network failure.
  assert.equal(describeFailure('sendMessage', new TypeError('NetworkError when attempting to fetch resource.')).headline, '发送消息失败：连不上本地服务');
});

test('errors: timeout, cancellation and 「not connected yet」', () => {
  const timeout = kernelTransportError(new DOMException('signal timed out', 'TimeoutError'));
  assert.equal(timeout.kind, 'timeout');
  assert.equal(describeFailure('deleteSession', timeout).headline, '删除对话失败：本地服务太久没有响应');
  assert.equal(describeFailure('deleteSession', kernelHttpError(504, undefined, '')).headline, '删除对话失败：本地服务太久没有响应');
  const aborted = kernelTransportError(new DOMException('aborted', 'AbortError'));
  assert.equal(aborted.kind, 'aborted');
  assert.equal(describeFailure('upload', aborted).headline, '上传附件失败：操作已取消');
  const offline = kernelTransportError(new Error(NOT_CONNECTED));
  assert.equal(offline.kind, 'not-connected');
  assert.equal(describeFailure('bootstrap', offline).headline, '连接本地服务失败：还没有连上本地服务');
  assert.equal(kernelTransportError(offline), offline);
});

test('errors: errors not from a request keep their own Chinese text; others get a fallback and the original', () => {
  assert.equal(describeFailure('turnPage', new Error('消息正在更新，请再试一次')).headline, '加载历史消息失败：消息正在更新，请再试一次');
  const odd = describeFailure('turnPage', new RangeError('Invalid array length'));
  assert.equal(odd.headline, '加载历史消息失败：出现了意外错误');
  assert.equal(odd.raw, 'RangeError · Invalid array length');
  assert.equal(odd.known, false);
  assert.equal(explainAny('weird').raw, 'weird');
  for (const label of Object.values(ACTION_LABELS)) assert.match(label, CJK);
});

test('errors: kernel text stays plain text (no markup interpretation here)', () => {
  const ui = describeFailure('createSession', kernelHttpError(400, { error: '<img src=x onerror=alert(1)>标题不能为空' }, ''));
  assert.equal(ui.headline, '新建对话失败：<img src=x onerror=alert(1)>标题不能为空');
  const source = String(describeFailure);
  assert.doesNotMatch(source, /innerHTML/);
});

test('errors: every error code the kernel source can send is in the copy table', async () => {
  const { readdirSync, readFileSync } = await import('node:fs');
  const { join } = await import('node:path');
  const root = new URL('../../../crates/kernel/src/', import.meta.url).pathname.replace(/^\/([A-Za-z]:)/, '$1');
  const files: string[] = [];
  const walk = (dir: string) => {
    for (const entry of readdirSync(dir, { withFileTypes: true })) {
      const full = join(dir, entry.name);
      if (entry.isDirectory()) {
        walk(full);
      } else if (entry.name.endsWith('.rs')) {
        files.push(full);
      }
    }
  };
  walk(root);
  const codes = new Set<string>();
  const patterns = [
    /ApiError::(?:new|not_found|conflict)\([^;]*?Some\("([A-Z][A-Z0-9_]+)"\)/g,
    /ApiError::bad_request\([^;]*?,\s*"([A-Z][A-Z0-9_]+)"\s*\)/g,
    /too_large\([^;]*?,\s*"([A-Z][A-Z0-9_]+)"\s*\)/g,
    /code:\s*Some\("([A-Z][A-Z0-9_]+)"/g,
    // Forms that carry the code as a plain string: the body reader, the module-local `conflict` helpers
    // (world/layout.rs, world/purchase.rs), a refusal tuple `Err((400, "…", "CODE"))` and an answer
    // body written out as `json!({ "error": …, "code": "CODE" })`.
    /parse_json(?:::<[^>]*>)?\([^;]*?,\s*"([A-Z][A-Z0-9_]+)"\s*\)/g,
    /\bconflict\([^;]*?,\s*"([A-Z][A-Z0-9_]+)"\s*,?\s*\)/g,
    /Err\(\(\s*\d{3}\s*,[^;]*?,\s*"([A-Z][A-Z0-9_]+)"\s*,?\s*\)\)/g,
    /"code":\s*"([A-Z][A-Z0-9_]+)"/g,
  ];
  // Codes that cannot reach the UI:
  // - SYMBOL_NOT_FOUND: only returned by GET /api/repo/symbol/body (crates/kernel/src/code_index/routes.rs:183),
  //   which is used by the MCP tool `read_symbol_body` and never called from packages/ui/src.
  // - NOT_FOUND: the answer to an `/api/` path no route matches (crates/kernel/src/server.rs); the UI only
  //   calls routes of the contract, and a kernel that lacks one is covered by the copy for status 404.
  const unreachableInUi = new Set(['SYMBOL_NOT_FOUND', 'NOT_FOUND']);
  for (const file of files) {
    const text = readFileSync(file, 'utf8');
    for (const pattern of patterns) {
      for (const m of text.matchAll(pattern)) {
        if (!unreachableInUi.has(m[1])) codes.add(m[1]);
      }
    }
  }
  assert.ok(codes.size >= 20, 'found ' + codes.size + ' codes; the scan patterns are out of date');
  // One code of each form above, so that a pattern that stops matching is noticed.
  for (const code of ['INVALID_MEMORY_PATCH', 'ITEM_RETIRED', 'INVALID_MANUAL_FALLBACK', 'ORG_NOT_READY']) {
    assert.ok(codes.has(code), code + ' was not found; its scan pattern is out of date');
  }
  for (const code of codes) {
    const ui = describeFailure('createSession', kernelHttpError(400, { error: 'x', code }, ''));
    assert.ok(ui.known, code + ' is sent by the kernel but has no copy in api/errors.ts');
  }
});

test('errors: a refusal by a position says which limit stopped whom and where to change it', () => {
  const said = '“小码”的职位“员工”不接受用 @ 直接派活。';
  for (const code of ['SUPERVISOR_NOT_PERMITTED', 'ORG_NO_WORKERS', 'ORG_ASSIGNMENT_REFUSED']) {
    const ui = describeFailure('createSession', kernelHttpError(409, { error: said, code }, ''));
    assert.ok(ui.known && ui.headline.includes(said), ui.headline);
    assert.match(ui.hint ?? '', /设置 → 团队 → 组织架构/);
  }
});

test('errors: conflict overwrite and content codes match kernel wording and real UI button labels', async () => {
  const { readFileSync } = await import('node:fs');
  const decideSrc = readFileSync(new URL('../src/components/ConflictDecide.tsx', import.meta.url), 'utf8');
  assert.match(decideSrc, /<span>留我的<\/span>/);

  // OVERWRITE_NOT_ALLOWED_FOR_FILE: hint names the real button 「留我的」, not the old label.
  const notAllowed = describeFailure(
    'intervene',
    kernelHttpError(409, { error: '“ro.txt”不能改用成员的版本：它是只读的。', code: 'OVERWRITE_NOT_ALLOWED_FOR_FILE' }, ''),
  );
  assert.ok(notAllowed.known);
  assert.match(notAllowed.headline, /有文件不能直接改用成员的版本：.*只读/);
  assert.match(notAllowed.hint, /「留我的」/);
  assert.doesNotMatch(notAllowed.hint, /保留我的版本/);

  // OVERWRITE_SEEN_STALE: uses kernel text verbatim (whole: true) for both kernel phrasings, never hardcoding "文件又变了".
  const mirrorErr = '没能核对成员交回的改动：git diff 超时';
  const staleMirror = describeFailure('intervene', kernelHttpError(409, { error: mirrorErr, code: 'OVERWRITE_SEEN_STALE' }, ''));
  assert.ok(staleMirror.known);
  assert.equal(staleMirror.headline, `操作任务失败：${mirrorErr}`);
  assert.doesNotMatch(staleMirror.headline, /你看过之后文件又变了/);

  const longList = '以下 25 个文件在你看过之后又变了（或暂时没法读取），请重新查看再决定：\n' +
    Array.from({ length: 20 }, (_, i) => `- dir/sub/file-${i}.txt（没有权限读取）`).join('\n');
  const staleLong = describeFailure('intervene', kernelHttpError(409, { error: longList, code: 'OVERWRITE_SEEN_STALE' }, ''));
  assert.ok(staleLong.known);
  assert.equal(staleLong.headline, `操作任务失败：${longList}`);
  assert.ok(staleLong.headline.length > 250, 'whole: true must not clip long stale file lists');

  // All conflict-line codes are known and have Chinese copy + hint.
  for (const [code, status, error] of [
    ['WRITEBACK_CONFLICT', 409, '没有写回，有冲突'],
    ['WRITEBACK_FILE_BUSY', 409, '文件正被打开'],
    ['WRITEBACK_FAILED', 409, '写回出错'],
    ['WRITEBACK_UNDO_FAILED', 409, '没有可以撤销的写回'],
    ['OVERWRITE_SELECTION_REQUIRED', 409, '需要先逐个查看并表态冲突文件再确认'],
    ['OVERWRITE_SELECTION_INVALID', 400, '冲突表态参数无效'],
    ['OVERWRITE_SELECTION_MISMATCH', 409, '冲突名单变了或者没表态完'],
    ['INVALID_CONFLICT_CONTENT_REQUEST', 400, '请求体必须是只包含字符串字段 path 的 JSON 对象'],
    ['RUN_NOT_FOUND', 404, '找不到这一轮任务记录'],
    ['WRITEBACK_NOT_IN_CONFLICT', 409, '这一轮当前没有等待处理的写回冲突'],
    ['CONFLICT_FILE_NOT_FOUND', 404, '这个路径不在当前的冲突名单里'],
    ['CONFLICT_CONTENT_UNAVAILABLE', 409, '这一轮缺少版本记录，暂时没法查看冲突内容'],
  ] as const) {
    const ui = describeFailure('intervene', kernelHttpError(status, { error, code }, ''));
    assert.ok(ui.known, `${code} must be known`);
    assert.match(ui.headline, CJK, code);
    assert.match(ui.hint, CJK, code);
  }
});

test('errors: an unavailable member refusal keeps the kernel sentence and points to team settings', () => {
  const said = '没有派工：成员“小码”已不在当前团队中。';
  const ui = describeFailure('sendMessage', kernelHttpError(409, { error: said, code: 'MEMBER_UNAVAILABLE' }, ''));
  assert.ok(ui.known && ui.headline.includes(said), ui.headline);
  assert.match(ui.hint ?? '', /设置 → 团队/);
  assert.doesNotMatch(ui.headline + ui.hint, /MEMBER_UNAVAILABLE|409/);
});

test('errors: without an answer the headline says so in place of 「失败」, and keeps the action and the reason', () => {
  for (const [err, reason] of [
    [new TypeError('fetch failed'), '连不上本地服务'],
    [new DOMException('late', 'TimeoutError'), '本地服务太久没有响应'],
    [kernelHttpError(504, {}, ''), '本地服务太久没有响应'],
  ] as const) {
    const ui = describeFailure('updatePlugin', err);
    assert.equal(ui.unsure, true);
    assert.equal(ui.headline, `更新插件权限失败：${reason}`);
    assert.equal(unansweredHeadline(ui), `更新插件权限没有等到结果：${reason}`);
  }
  // Only the first 「失败：」 is the action's: the same words in the reason stay.
  assert.equal(unansweredHeadline({ headline: '保存草稿失败：上次失败：磁盘满了' }), '保存草稿没有等到结果：上次失败：磁盘满了');
});
