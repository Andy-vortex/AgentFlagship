/**
 * 内核自身的启动与控制变量，执行成员不需要也不应继承。
 * 用户在 Shell 中导出的变量（API Key、代理、PATH、语言、HOME、各 CLI 自己的配置）全部保留。
 */
const KERNEL_ONLY_KEYS = new Set([
  // 桌面端启动内核时注入：内核监听地址与界面目录。工作区里的开发服务器读到 PORT 会与内核抢端口。
  'HOST',
  'PORT',
  'AGENT_OFFICE_HOST',
  'AGENT_OFFICE_WORKSPACE',
  'AGENT_OFFICE_UI_DIST',
  // 内核内部开关
  'AF_UNIT_PRICES',
  'AF_SHADOW_DIFF',
  // 用 Electron 自带 Node 运行内核时注入；被继承后，成员启动的 Electron 应用会退化成纯 Node。
  'ELECTRON_RUN_AS_NODE',
  // Node 父子进程 IPC 通道
  'NODE_CHANNEL_FD',
  'NODE_CHANNEL_SERIALIZATION_MODE',
  'NODE_UNIQUE_ID',
  // 桌面端选择内核与内核程序路径（packages/desktop/src/kernel-launch.ts）
  'AF_DESKTOP_KERNEL',
  'AF_KERNEL_BIN',
  // 进程收容（Rust 内核）：尝试令牌只经执行成员的补丁设置；垫片的控制地址和一次性密钥不给 CLI
  'AGENT_OFFICE_CONTAIN_TOKEN',
  'AGENT_OFFICE_SHIM_ADDR',
  'AGENT_OFFICE_SHIM_KEY',
]);

/** 合成执行成员的环境：继承内核环境，去掉内核专用变量，再叠加本次调用的显式补丁。 */
export function workerEnv(
  base: Record<string, string | undefined>,
  patch: Record<string, string | undefined> = {},
): Record<string, string> {
  const env: Record<string, string> = {};
  for (const [key, value] of Object.entries(base)) {
    if (typeof value === 'string' && !KERNEL_ONLY_KEYS.has(process.platform === 'win32' ? key.toUpperCase() : key)) {
      env[key] = value;
    }
  }
  for (const [key, value] of Object.entries(patch)) {
    if (typeof value === 'string') env[key] = value;
    else delete env[key];
  }
  return env;
}
