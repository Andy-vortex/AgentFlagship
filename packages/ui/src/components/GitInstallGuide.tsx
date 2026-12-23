import React from 'react';
import { ExternalLink } from 'lucide-react';
import { CliCommandLine } from './CliCommandLine';
import { gitInstallGuide, type GitGuideSystem } from './gitGuideText.ts';

/**
 * What to do when Git is missing or too old, for one system: steps, commands to copy, official pages.
 * It only explains; nothing is run or downloaded from here. The title is left to the caller's dialog
 * (`gitInstallGuide(...).title`). `onRecheck` asks the kernel again; `checking` while it does.
 */
export const GitInstallGuide: React.FC<{
  system: GitGuideSystem;
  /** The version that was found and is too old; null when there is no Git. */
  foundVersion: string | null;
  onRecheck: () => void;
  checking?: boolean;
}> = ({ system, foundVersion, onRecheck, checking = false }) => {
  const guide = gitInstallGuide(system, foundVersion);
  return (
    <div data-testid="git-install-guide" data-system={system} className="space-y-3 text-ao-body text-ao-secondary">
      <p>{guide.intro}</p>
      {guide.ways.map(way => (
        <section key={way.title} aria-label={way.title} className="rounded-md border border-ao-hairline p-3 space-y-2">
          <h3 className="font-medium text-ao-primary">{way.title}</h3>
          <ol className={way.steps.length > 1 ? 'list-decimal pl-5 space-y-1' : 'space-y-1'}>
            {way.steps.map(step => <li key={step}>{step}</li>)}
          </ol>
          {way.commands.map(({ label, command }) => (
            <div key={label}>
              {way.commands.length > 1 && <p className="text-ao-caption text-ao-muted">{label}</p>}
              <CliCommandLine text={command} toolName={`Git（${label}）`} kind="command" />
            </div>
          ))}
          {way.link && (
            <a href={way.link.url} target="_blank" rel="noopener noreferrer"
              className="inline-flex items-center gap-1 h-8 px-3 rounded-md text-ao-body text-ao-primary ao-btn">
              <ExternalLink className="w-3.5 h-3.5" aria-hidden="true" />
              <span>{way.link.label}</span>
            </a>
          )}
        </section>
      ))}
      <div className="flex flex-wrap items-center justify-between gap-2">
        <p className="min-w-0 flex-1">{guide.after}</p>
        <button type="button" data-testid="git-recheck" disabled={checking} onClick={onRecheck}
          className="shrink-0 h-8 px-3 rounded-md text-ao-body font-medium ao-btn-primary cursor-pointer disabled:opacity-50 disabled:cursor-not-allowed">
          {checking ? '正在检测…' : '重新检测'}
        </button>
      </div>
    </div>
  );
};
