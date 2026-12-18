# 威胁模型：内核信任什么，执行成员能做什么

本文描述当前代码的实际边界，不是安全承诺。AgentFlagship 是本机单用户工具，假设本机账户本身可信。

## 内核信任的对象

- **本机用户与桌面端**：内核只监听回环地址，每次启动生成随机会话令牌，经父子进程 IPC 交给桌面端，不写入环境变量或磁盘。HTTP/WebSocket 请求须带该令牌，并通过 Host 与 Origin 校验。
- **可信基础提交**：交付验收时运行的检查脚本必须与审批前的基础提交一致，在临时 HOME、精简环境变量、离线 npm 和独立进程组中运行，超时即整组结束。
- **不信任模型输出与执行成员**：方案、回执和工作树内容都按待核对材料处理，合入前要经过回读、检查和（可选的）人工确认。

## 执行成员现在能做什么

执行成员是用户本机安装的 CLI（claude、codex、gemini 等），由内核在伪终端中启动：

- 以**当前用户的权限**运行，能读写该用户能访问的任何文件，包括本应用的数据目录，也能访问网络。
- **Git 工作树只隔离仓库**：每个任务在独立 worktree 和分支上修改，合入前由内核核对改动范围。工作树不限制文件系统其他位置，也不限制网络。
- 继承用户 Shell 导出的环境变量（API Key、代理、PATH、语言、HOME、各 CLI 自己的配置），因为这些 CLI 依赖它们工作。
- 不挂载主控 MCP 工具，并以 `AGENT_OFFICE_ROLE=worker` 启动。

## 本分支的改动

- **环境变量**：去掉内核自身的启动与控制变量后再交给执行成员和主控 CLI：监听用的 `HOST`/`PORT`、`AGENT_OFFICE_HOST`/`AGENT_OFFICE_WORKSPACE`/`AGENT_OFFICE_UI_DIST`、内部开关 `AF_UNIT_PRICES`/`AF_SHADOW_DIFF`、`ELECTRON_RUN_AS_NODE` 以及 Node IPC 变量。核对代码后，会话令牌和服务商密钥本来就不在环境变量里；这次是减少无关泄露和端口冲突，不是修补已知的密钥外泄。用户导出的变量不做过滤。
- **终止进程**：超时或手动终止时，POSIX 上先向执行成员的整个进程组发 SIGTERM，宽限期后发 SIGKILL，组长退出后再清理组内残留进程。内核等到系统回报真实退出才结算这次尝试并释放并发工位；有限等待后仍未回报则按“未确认退出”保留现场。
- **超时单独记录**：超时不再记成用户终止，走回执里原有的超时分支（失败，不自动返工）。
- **未知退出不算成功**：取不到退出状态时回执记为失败。

## 仍未解决

- **没有操作系统级沙箱**：未使用 sandbox-exec、容器、独立账户或网络隔离。恶意或失控的执行成员仍可读取本机文件（包括本应用数据库里保存的服务商配置）、访问网络、修改工作树以外的文件。
- 进程组终止只覆盖留在同一进程组里的后代；主动脱离进程组或会话的后台进程不在内核控制范围内。
- Windows 仍是原来的单次终止，没有进程组升级，未在 Windows 上测试。node-pty 不可用时，Windows 回退路径通过 Shell 启动 CLI，提示词中的特殊字符可能被 Shell 解释；尚未改动。
- 用户在 Shell 中导出的任何密钥都会被执行成员看到。只在需要的终端会话里导出密钥。

## English

This describes the current code, not a guarantee. AgentFlagship is a single-user local tool that assumes the local account is trusted.

- **Trusted:** the local user and the desktop shell (loopback-only listener, per-launch random token handed over IPC, never in env or on disk); verification checks pinned to the approved base commit and run with a minimal env, temporary HOME, offline npm and their own process group. Model output and workers are treated as untrusted material that is checked before integration.
- **What workers can do today:** run with the user's permissions, read and write anything the user can (including this app's data directory) and use the network. Git worktrees isolate the repository only, not the filesystem or network. Workers inherit the user's exported shell variables because the CLIs need them.
- **This branch:** strips the kernel's own launch and control variables (HOST/PORT, AGENT_OFFICE_* paths, AF_* switches, ELECTRON_RUN_AS_NODE, Node IPC variables) from worker and planner environments; the session token and provider keys were never in env. On POSIX, termination signals the whole process group, escalates to SIGKILL after a grace period and waits for the real exit before releasing the slot. Timeouts are recorded as timeouts, and an unknown exit status is no longer treated as success.
- **Still open:** no OS-level sandbox (no sandbox-exec, containers, separate accounts or network isolation). Descendants that leave the process group are not tracked. Windows keeps single-process termination and its shell-based fallback; none of this was tested on Windows.
