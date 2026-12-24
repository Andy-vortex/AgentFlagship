import React, { useRef } from 'react';
import { FolderOpen } from 'lucide-react';
import { useOfficeStore } from '../store/useOfficeStore';
import { isElectronDesktop, pickWorkspaceDirectory } from '../utils/desktop';
import { keyLabel } from '../utils/shortcutLabel.ts';
import { ProjectWorkbench } from './ProjectWorkbench';
import { LocalImportPill } from './LocalFolderDialog';
import { useLocalFolders } from '../localFolder';
import { useShownWorldName } from './world/useShownWorldName';
import { WORLD_NAME_FALLBACK } from './world/worldName';
import { OrgButton } from './org/OrgButton';
import { MilestoneButton } from './world/MilestoneBook';
import { WalletChip } from './world/WalletChip';
import { usePressGate } from './world/usePressGate.ts';

/** The small world's name (settings → 小世界 → 办公室); "AgentFlagship" without one. */
const WorldNameLabel: React.FC = () => {
  const shown = useShownWorldName(WORLD_NAME_FALLBACK);
  return (
    <span
      data-testid="topbar-world-name"
      data-source={shown.pending ? 'pending' : shown.fromWorld ? 'world' : 'fallback'}
      aria-hidden={shown.pending ? true : undefined}
      title={shown.pending ? undefined : shown.text}
      className={`min-w-0 max-w-[14rem] truncate text-ao-body font-medium text-ao-secondary shrink ${shown.pending ? 'invisible' : ''}`}
    >
      {shown.text}
    </span>
  );
};

/**
 * 标题栏：只放「在哪个项目里」。可以拖动窗口，左侧给 macOS 的红绿灯留位。
 * 和这段对话有关的东西都放到了对话自己的标题里。
 */
export const TopBar: React.FC = () => {
  const bootstrapped = useOfficeStore((s) => s.bootstrapped);
  const inElectron = isElectronDesktop();
  const openButton = useRef<HTMLButtonElement>(null);
  // Putting the import panel away by key brings the focus back here: the same press does not ask for a folder again.
  usePressGate(openButton);
  const pick = async () => {
    const dir = await pickWorkspaceDirectory();
    if (dir) await useLocalFolders.getState().pick(dir);
  };
  return (
    <header className="h-10 shrink-0 bg-ao-rail border-b border-ao-hairline ao-drag-region ao-macos-traffic-inset pl-3 pr-2 flex items-center gap-2 select-none relative z-40">
      <img src="/agentflagship-icon.png" alt="AgentFlagship" className="w-5 h-5 rounded-md object-cover shrink-0" />
      <WorldNameLabel />
      <div className="ao-no-drag min-w-0 flex-1 flex items-center">{bootstrapped && <ProjectWorkbench />}</div>
      <LocalImportPill />
      <OrgButton />
      <MilestoneButton />
      <WalletChip />
      {inElectron && (
        <button
          ref={openButton}
          type="button"
          data-testid="topbar-open-workspace-button"
          aria-label="打开本地项目目录"
          title={`打开一个本机项目 (${keyLabel('Mod+O')})`}
          onClick={() => void pick()}
          className="ao-no-drag h-7 px-2 rounded-md flex items-center gap-1 text-ao-body text-ao-muted hover:text-ao-primary ao-btn-quiet cursor-pointer shrink-0"
        >
          <FolderOpen className="w-3.5 h-3.5" aria-hidden="true" />
          <span className="hidden md:inline">打开项目</span>
        </button>
      )}
    </header>
  );
};
