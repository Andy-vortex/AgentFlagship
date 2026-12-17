// Strip at the bottom listing what waits for the user in this session (same items as before the rewrite).
import type { DeskAction } from '../../utils/deskSignals';
import { openDeskAction } from '../actions';

export function DeskInbox({ actions, connected }: { actions: readonly DeskAction[]; connected: boolean }) {
  if (connected && actions.length === 0) return null;
  return (
    <div className="o3d-inbox" data-testid="desk-inbox" role="region" aria-label="本会话待处理">
      <span className="o3d-inbox__title">{connected ? `等你处理 · ${actions.length}` : '离线快照 · 重连后可处理'}</span>
      {connected && actions.map(a => (
        <button key={a.key} type="button" className="o3d-btn" data-desk-target={a.type} title={a.detail} onClick={() => void openDeskAction(a)}>
          <span className="o3d-inbox__label">{a.label}</span>
          <span className="o3d-inbox__detail">{a.detail}</span>
        </button>
      ))}
    </div>
  );
}
