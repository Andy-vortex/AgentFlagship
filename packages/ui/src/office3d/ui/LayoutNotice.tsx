// Said once after the office grew: which pieces no longer fit where they stood and are in the store room now
// (hooks/useLayoutUpkeep.ts).
import { outgrownText } from '../logic/layoutShown.ts';

export function LayoutNotice({ names, onArrange, onDismiss }: { names: readonly string[]; onArrange: () => void; onDismiss: () => void }) {
  return (
    <div className="o3d-notice" role="status" data-testid="office3d-layout-notice">
      <span>{names.length > 0 && outgrownText(names)}</span>
      {names.length > 0 && (
        <span className="o3d-row">
          <button type="button" className="o3d-btn" onClick={() => { onDismiss(); onArrange(); }}>去布置</button>
          <button type="button" className="o3d-btn" onClick={onDismiss}>知道了</button>
        </span>
      )}
    </div>
  );
}
