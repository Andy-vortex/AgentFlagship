import React, { useEffect, useState } from 'react';
import { version as packageVersion } from '../../../../package.json';
import { getAppVersion, getDesktopPlatform } from '../utils/desktop';
import { type BuildInfo, fetchBuildInfo, normalizeAppVersion } from '../utils/buildInfo';

/** 设置里的「关于与更新」：只显示版本和说明，不联网检查，也不给下载入口。 */
export const UpdateTab: React.FC = () => {
  const [buildInfo, setBuildInfo] = useState<BuildInfo | null>(null);
  const [currentVersion, setCurrentVersion] = useState(normalizeAppVersion(packageVersion));

  useEffect(() => {
    let cancelled = false;
    void getAppVersion().then((version) => {
      if (!cancelled && version) setCurrentVersion(normalizeAppVersion(version));
    });
    void fetchBuildInfo().then((info) => {
      if (!cancelled) setBuildInfo(info);
    });
    return () => {
      cancelled = true;
    };
  }, []);

  return (
    <section className="rounded-xl border border-ao-hairline p-4">
      <div className="text-ao-body text-ao-muted">当前安装版本</div>
      <div
        data-testid="app-version"
        className="mt-1 text-ao-heading font-semibold tracking-tight font-mono-tabular text-ao-primary"
      >
        v{currentVersion}
      </div>
      <div className="mt-1 text-ao-body text-ao-muted">AgentFlagship · {getDesktopPlatform()}</div>
      <div className="mt-2 text-ao-body text-ao-muted font-mono-tabular">
        构建：{buildInfo?.buildTime ? new Date(buildInfo.buildTime).toLocaleString('zh-CN') : '开发模式'} ·
        Commit：{buildInfo?.gitCommit ?? 'dev'} · 通道：{buildInfo?.channel ?? 'dev'}
      </div>
      <p data-testid="update-note" className="mt-3 text-ao-body leading-relaxed text-ao-secondary">
        这个版本不会自动检查或下载更新。要更新，请从你拿到这个软件的地方获取新版。
      </p>
    </section>
  );
};
