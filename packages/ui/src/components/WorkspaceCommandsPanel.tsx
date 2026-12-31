import React, { useCallback, useEffect, useRef, useState } from 'react';
import { Ban, Check, Clock, type LucideIcon } from 'lucide-react';
import {
  invisibleCommandCharacters,
  revealInvisibleCommandCharacters,
  type WorkspaceCommandRequest,
} from '@agent-office/shared';
import { apiClient } from '../api/client';
import { CommandCount, oneCommand } from './CommandCount.tsx';
import {
  approveAnyway,
  approveWords,
  initialCommandListState,
  visibleCommandListState,
  WorkspaceCommandList,
  type CommandListApi,
  type CommandListState,
} from './consentPanelState';
import { GUARD_COOLING_CLASS, GuardLabel } from './GuardLabel';
import { oneClickPerBurst } from './oneClick.ts';
import { agreesTo, longestWhyNot, readFirst, useGuardCooling, type NotMeant } from './pressOrigin.ts';
import { useSecondPress } from './secondPress.ts';

/** 图标和文字一起说状态，不靠颜色。 */
const STATUS_LABEL: Record<WorkspaceCommandRequest['status'], { text: string; icon: LucideIcon; cls: string }> = {
  pending: { text: '等你确认', icon: Clock, cls: 'text-amber-700 dark:text-amber-300 border-amber-500/25 bg-amber-500/10' },
  approved: { text: '已允许执行', icon: Check, cls: 'text-emerald-700 dark:text-emerald-400 border-emerald-500/25 bg-emerald-500/10' },
  refused: { text: '已选择不执行', icon: Ban, cls: 'text-ao-secondary border-ao-hairline bg-ao-elevated' },
};

const defaultApi: CommandListApi = {
  list: (workspacePath) => apiClient.listWorkspaceCommands(workspacePath),
  decide: (id, decision, contentHash) => apiClient.decideWorkspaceCommands(id, { decision, contentHash }),
  revoke: (id) => apiClient.revokeWorkspaceCommands(id),
};

/** 记录里出现的不可见字符（已写成 \uXXXX）。 */
function hiddenCharacters(request: WorkspaceCommandRequest): string[] {
  return [...new Set(request.commands.flatMap((c) => invisibleCommandCharacters(c.name + c.command)))];
}

/** 每条命令的原文，不可见字符显示为转义写法，显示的就是会执行的。 */
const commandLines = (request: WorkspaceCommandRequest) =>
  request.commands.map((c) => `${revealInvisibleCommandCharacters(c.name)}: ${revealInvisibleCommandCharacters(c.command)}`);

export const commandText = (request: WorkspaceCommandRequest): string => commandLines(request).join('\n');

/** 允许以后，这组命令什么时候、在哪里运行。两种来源在内核里走的是两条路（batch_review.rs、worktree.rs）。 */
export function whatAllowingDoes(source: string): string {
  if (source === 'package.json') {
    return '每次验收时，在应用另建的一份隔离副本里（不在你的项目文件夹里），用 npm run 运行下面的命令。副本里是执行成员这一轮改过的候选代码，命令调用的文件可能已被改写。';
  }
  if (source === '.agentoffice.json') {
    return '每次给执行成员新建工作副本时，在那份副本里（不在你的项目文件夹里）依次运行下面的命令。';
  }
  return `需要用到 ${source} 里的命令时，运行下面的命令。`;
}

export interface WorkspaceCommandsViewProps {
  state: CommandListState;
  onRefresh: () => void;
  onAct: (request: WorkspaceCommandRequest, action: 'approve' | 'refuse' | 'revoke') => void;
  /** 点在「允许执行」或「撤销」上，但那一下不是冲着它去的（pressOrigin.ts） */
  onNotMeant: (request: WorkspaceCommandRequest, action: 'approve' | 'revoke', why: NotMeant, button?: string) => void;
  /** 还有没看过的命令，按过一下；等第二下的时候，那一组变了 */
  onChanged: (was: WorkspaceCommandRequest) => void;
}

/** 按钮的位置按最长的字留好：字变了，或按钮不在了，旁边的都不动。 */
const Kept: React.FC<{ words: string; children: React.ReactNode }> = ({ words, children }) => (
  <div
    data-room={words}
    className="shrink-0 h-6 grid text-ao-caption [&>*]:[grid-area:1/1] before:[grid-area:1/1] before:invisible before:border before:px-2.5 before:whitespace-nowrap before:content-[attr(data-room)]"
  >
    {children}
  </div>
);

/** 按下去会同意的全部内容，一字不差、按先后。 */
const showing = (request: WorkspaceCommandRequest) =>
  JSON.stringify([request.id, request.contentHash, request.status, request.commands.map((c) => [c.name, c.command])]);

interface WorkspaceCommandCardProps {
  request: WorkspaceCommandRequest;
  waiting: boolean;
  failed: React.ReactNode;
  failedOn: string | undefined;
  second: ReturnType<typeof useSecondPress<WorkspaceCommandRequest>>;
  onAct: (request: WorkspaceCommandRequest, action: 'approve' | 'refuse' | 'revoke') => void;
  onNotMeant: (request: WorkspaceCommandRequest, action: 'approve' | 'revoke', why: NotMeant, button?: string) => void;
}

const WorkspaceCommandCard: React.FC<WorkspaceCommandCardProps> = ({ request, waiting, failed, failedOn, second, onAct, onNotMeant }) => {
  const status = STATUS_LABEL[request.status], Icon = status.icon;
  const lines = commandLines(request), shows = showing(request), anyway = approveAnyway(request);
  const hidden = hiddenCharacters(request);
  const approveGuard = request.status !== 'approved' && !waiting && hidden.length === 0 ? `${request.id} ${request.contentHash}` : '';
  const revokeGuard = !waiting ? `${request.id} ${request.contentHash} revoke` : '';
  const approveCooling = useGuardCooling(approveGuard);
  const revokeCooling = useGuardCooling(revokeGuard);
  // 还有没看过的：第一下只说出来，第二下才算。按下时再问一次还剩几条。
  const approve = (unseen: number, button: string, waited: boolean) => {
    const pressed = second.press(shows, request, unseen > 0, waited);
    if (pressed === 'agree') { onAct(request, 'approve'); return true; }
    onNotMeant(request, 'approve', pressed === 'asked' ? 'not-all-seen' : 'just-changed', pressed === 'asked' ? anyway : button);
    return false;
  };
  return (
    <div
      role="group"
      aria-label={`来自 ${request.origin} 的命令`}
      data-focus-place
      data-testid="workspace-command-set"
      className="p-2.5 rounded-md border border-ao-hairline bg-ao-surface space-y-1.5"
      {...oneClickPerBurst}
    >
      <div className="flex flex-wrap items-center gap-1.5 text-ao-caption">
        <span className={`inline-flex items-center gap-1 px-1.5 py-0.5 rounded text-ao-caption border ${status.cls}`}>
          <Icon aria-hidden="true" className="w-3 h-3 shrink-0" />{status.text}
        </span>
        <span className="text-ao-secondary">共 {lines.length} 条命令</span>
        <span className="text-ao-secondary">来自 {request.origin}</span>
      </div>
      <div className="text-ao-caption text-ao-secondary break-all">项目：{revealInvisibleCommandCharacters(request.workspaceKey)}</div>
      {/* 说明放在命令上面：命令的末尾紧挨着按钮，窗口再小、再放大，按钮在眼前时也看得到命令。 */}
      <ul className="list-disc pl-4 text-ao-caption text-ao-secondary space-y-0.5">
        <li>{request.status === 'approved' ? '已允许' : '允许后'}：{whatAllowingDoes(request.source)}</li>
        <li>撤销：删掉这条记录，不再运行，下次遇到会重新询问。已经运行过的，造成的改动撤不回来。</li>
      </ul>
      {hidden.length > 0 && (
        <div className="text-ao-caption text-red-600 dark:text-red-400">
          含看不见的字符（{hidden.join('、')}），下面已显示为转义写法。显示的和实际执行的可能不一样，不会执行。
        </div>
      )}
      <pre
        data-agreed-text
        aria-label={`来自 ${request.origin} 的命令原文`}
        // 字符一律按先后从左到右排：希伯来文、阿拉伯文不用控制符也会把旁边的 && 和 ; 换到别处去显示。
        // break-spaces：一长串空格照样占地方，不会缩成一个看着像换行的断口。
        style={{ direction: 'ltr', unicodeBidi: 'bidi-override' }}
        className="text-ao-caption font-mono text-ao-primary whitespace-break-spaces break-all bg-ao-canvas border border-ao-hairline rounded p-2">
        {lines.map((line, i) => <React.Fragment key={i}>{i > 0 && '\n'}<span {...oneCommand}>{line}</span></React.Fragment>)}
      </pre>
      {/* 「允许执行」单独在左边，别的按钮（包括上面的「刷新」）都靠右：列表怎么上下移动，它都不会到别的按钮待过的位置。
          位置以外的情况由 pressOrigin.ts 挡住。 */}
      {/* 地方不够宽时，右边两个按钮换到下一行，仍靠右：旁边那句话不会被挤成一条。 */}
      <div className="flex flex-wrap items-center gap-x-6 gap-y-1.5">
        {/* 允许以后，按钮的位置和旁边那句话都留着：高矮不变，下面各组不会移动。 */}
        <CommandCount
          count={lines.length}
          words={lines.join('\n')}
          asked={second.isAsked(shows)}
          button={(left, leftNow) => {
            const says = left && second.isAsked(shows) ? anyway : approveWords(request);
            return (
              <Kept words={anyway}>
                {request.status !== 'approved' && (
                  <button
                    type="button"
                    disabled={waiting || hidden.length > 0}
                    aria-disabled={waiting || hidden.length > 0 || approveCooling || undefined}
                    {...readFirst}
                    {...agreesTo(`${request.id} ${request.contentHash}`, (waited) => approve(leftNow(), says, waited), (why) => onNotMeant(request, 'approve', why, says))}
                    className={`h-6 px-2.5 rounded-md border border-emerald-500/30 bg-emerald-500/10 text-ao-caption text-emerald-700 dark:text-emerald-300 cursor-pointer disabled:opacity-50 disabled:pointer-events-none${
                      approveCooling ? ` ${GUARD_COOLING_CLASS}` : ''
                    }`}
                  >
                    {says}
                  </button>
                )}
              </Kept>
            );
          }}
        />
        <span data-seen-count="" className="inline-flex items-center text-ao-caption text-ao-muted">
          <GuardLabel label="" cooling={approveCooling || revokeCooling} />
        </span>
        <div className="ml-auto shrink-0 flex gap-2">
          <Kept words="不执行">
            {request.status !== 'refused' && (
              <button
                type="button"
                disabled={waiting}
                onClick={() => onAct(request, 'refuse')}
                className="h-6 px-2.5 rounded-md border border-ao-hairline text-ao-caption text-ao-secondary cursor-pointer disabled:opacity-50"
              >
                不执行
              </button>
            )}
          </Kept>
          <button
            type="button"
            disabled={waiting}
            aria-disabled={waiting || revokeCooling || undefined}
            // 撤销以后这条记录就没有了，点一下恢复不了；「不执行」留着记录，随时能改回来，所以不必这样守。
            {...agreesTo(`${request.id} ${request.contentHash} revoke`, () => onAct(request, 'revoke'), (why) => onNotMeant(request, 'revoke', why))}
            className={`h-6 px-2.5 rounded-md border border-ao-hairline text-ao-caption text-ao-muted cursor-pointer disabled:opacity-50${
              revokeCooling ? ` ${GUARD_COOLING_CLASS}` : ''
            }`}
          >
            撤销
          </button>
        </div>
      </div>
      {/* 按最长的那一句留地方：说明出现、消失，都不会推动别组的按钮。占满整行，不放在两边按钮中间：那里的宽度随按钮多少变，留的地方就会变高变矮，推动下面各组。 */}
      <div
        data-room={longestWhyNot('没有允许', '命令', anyway)}
        className="grid text-ao-caption [&>*]:[grid-area:1/1] before:[grid-area:1/1] before:invisible before:content-[attr(data-room)]"
      >
        {failedOn === request.id && failed}
      </div>
    </div>
  );
};

export const WorkspaceCommandsView: React.FC<WorkspaceCommandsViewProps> = ({ state, onRefresh, onAct, onNotMeant, onChanged }) => {
  const { requests, loading, loadError, actionError, busy } = state;
  // 说在按钮下面留好的地方（data-room）：点的人看得到，也不会推动任何按钮。那一组已经没有了，才说在上面。
  const failed = actionError && <div role="alert" className="text-ao-caption text-red-600 dark:text-red-400">{actionError}</div>;
  const failedOn = requests.find((request) => request.id === state.actionOn)?.id;
  // 处理或重新读取时都不能点：读回来的列表可能换了位置。
  const waiting = busy !== null || loading;
  const second = useSecondPress(requests.map(showing), onChanged);
  return (
    <div className="mt-3 space-y-2" data-testid="workspace-commands-panel">
      <div className="flex items-center justify-between gap-2">
        <div className="text-ao-body font-medium text-ao-primary">工作区命令</div>
        <button
          type="button"
          onClick={onRefresh}
          disabled={loading}
          className="h-6 px-2 rounded-md border border-ao-hairline text-ao-caption text-ao-secondary hover:text-ao-primary cursor-pointer disabled:opacity-50"
        >
          刷新
        </button>
      </div>
      <p className="text-ao-caption text-ao-muted">
        项目里写好的命令（例如 package.json 的 test）第一次要执行、或内容有变化时，会先停下来等你在这里看过原文再决定。
        你确认的只是这一行命令文字没变。命令以你的身份运行，不断网，能读写你能访问的其他文件。
      </p>
      {loadError && <div role="alert" className="text-ao-caption text-red-600 dark:text-red-400">读取失败：{loadError}</div>}
      {failedOn === undefined && failed}
      {!state.workspacePath ? (
        <div className="text-ao-caption text-ao-muted">先打开一个项目，才能看到它的命令。</div>
      ) : requests.length === 0 ? (
        loading ? (
          <div className="text-ao-caption text-ao-muted">正在读取…</div>
        ) : loadError ? null : (
          <div className="text-ao-caption text-ao-muted">还没有遇到需要确认的命令。</div>
        )
      ) : (
        requests.map((request) => (
          <WorkspaceCommandCard
            key={request.id}
            request={request}
            waiting={waiting}
            failed={failed}
            failedOn={failedOn}
            second={second}
            onAct={onAct}
            onNotMeant={onNotMeant}
          />
        ))
      )}
    </div>
  );
};

/**
 * 当前工作区里写好的命令：第一次出现或内容变化时在这里等你确认。
 * 换工作区时换一个读取器：旧工作区还没回来的结果直接作废，列表先清空再读；渲染时只显示属于当前工作区的状态。
 */
export const WorkspaceCommandsPanel: React.FC<{ workspacePath: string; api?: CommandListApi }> = ({ workspacePath, api = defaultApi }) => {
  const [state, setState] = useState<CommandListState>(() => initialCommandListState(workspacePath));
  const list = useRef<WorkspaceCommandList | null>(null);

  useEffect(() => {
    const current = new WorkspaceCommandList(api, setState, workspacePath);
    list.current = current;
    void current.load(workspacePath);
    return () => current.dispose();
  }, [api, workspacePath]);

  const onChanged = useCallback((was: WorkspaceCommandRequest) => list.current?.changed(was), []);

  return (
    <WorkspaceCommandsView
      state={visibleCommandListState(state, workspacePath)}
      onRefresh={() => void list.current?.load()}
      onAct={(request, action) => void list.current?.act(request, action)}
      onNotMeant={(...press) => list.current?.notMeant(...press)}
      onChanged={onChanged}
    />
  );
};
