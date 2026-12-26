import { useEffect, useState } from 'react';
import type { KernelNotice } from '../utils/desktop';
import { OtherKernel, useKernelVersion } from './OtherKernel';

/** 桌面端后台服务（内核）重启状态提示：重启中 / 已重新连接 / 已放弃（可重试） */
export function KernelStatusBanner() {
  const [notice, setNotice] = useState<KernelNotice | null>(null);
  const [retrying, setRetrying] = useState(false);

  useEffect(() => {
    const bridge = window.agentOfficeDesktop;
    let alive = true;
    void bridge?.takeKernelNotice?.().then((pending) => {
      if (alive && pending) setNotice(pending);
    }).catch(() => {});
    const unsubscribe = bridge?.onKernelStatus?.((next) => {
      setRetrying(false);
      setNotice(next);
    });
    return () => {
      alive = false;
      unsubscribe?.();
    };
  }, []);

  const other = useKernelVersion() === 'other';
  if (!notice && !other) return null;
  if (!notice) {
    return (
      <div className="fixed top-14 left-1/2 -translate-x-1/2 z-50 w-[min(560px,calc(100vw-32px))] rounded-xl border border-ao-hairline bg-ao-surface shadow-ao-card px-3 py-2">
        <OtherKernel />
      </div>
    );
  }
  const failed = notice.state === 'gave-up';
  const retry = window.agentOfficeDesktop?.retryKernel;

  const onRetry = () => {
    if (!retry || retrying) return;
    setRetrying(true);
    // 主进程接受后会推送“正在重新启动”的状态；没有接受（已在重启）或调用失败时恢复按钮。
    void retry().then((started) => {
      if (!started) setRetrying(false);
    }).catch(() => setRetrying(false));
  };

  return (
    <div className="fixed top-14 left-1/2 -translate-x-1/2 z-50 w-[min(560px,calc(100vw-32px))]">
      <div
        role={failed ? 'alert' : 'status'}
        className="rounded-xl border border-ao-hairline bg-ao-surface shadow-ao-card px-3 py-2 flex items-start gap-3 text-ao-body leading-5"
      >
        <p className={`flex-1 [overflow-wrap:anywhere] ${failed ? 'text-amber-700 dark:text-amber-300' : 'text-ao-primary'}`}>
          {notice.message}
        </p>
        {failed && retry && (
          <button
            type="button"
            onClick={onRetry}
            disabled={retrying}
            className="rounded-md border border-ao-hairline bg-ao-surface hover:bg-ao-hover text-ao-primary px-2.5 py-1 min-h-7 shrink-0 disabled:opacity-60"
          >
            {retrying ? '正在重试…' : '重试'}
          </button>
        )}
        {notice.state === 'restarted' && (
          <button
            type="button"
            onClick={() => setNotice(null)}
            className="rounded-md border border-ao-hairline bg-ao-surface hover:bg-ao-hover text-ao-primary px-2.5 py-1 min-h-7 shrink-0"
          >
            知道了
          </button>
        )}
      </div>
    </div>
  );
}
