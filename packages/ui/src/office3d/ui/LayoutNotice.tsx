// Said once after the office grew or a piece got another size: which pieces no longer fit where they stood and are in the store room now
// (hooks/useLayoutUpkeep.ts).
import { putAwayText, type PutAway } from '../logic/layoutShown.ts';

export function LayoutNotice({ pieces, onArrange, onDismiss }: { pieces: readonly PutAway[]; onArrange: () => void; onDismiss: () => void }) {
  return (
    <div className="o3d-notice" role="status" data-testid="office3d-layout-notice">
      <span>{putAwayText(pieces)}</span>
      {pieces.length > 0 && (
        <span className="o3d-row">
          <button type="button" className="o3d-btn" onClick={() => { onDismiss(); onArrange(); }}>去布置</button>
          <button type="button" className="o3d-btn" onClick={onDismiss}>知道了</button>
        </span>
      )}
    </div>
  );
}
