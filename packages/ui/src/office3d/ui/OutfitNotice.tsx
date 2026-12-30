import { TriangleAlert } from 'lucide-react';

// How something that was put on ended when its panel was closed on the way: 「穿上整套」 (ui/WardrobePanel.tsx onLateResult), and
// 「现在换上」 of the shop when it did not work (`failed`; components/world/shopEntry.ts equipFailure). Always mounted, so a
// screen reader hears the sentence when it comes in; seen until it is dismissed or, for an outfit, the wardrobe opens again.
export function OutfitNotice({ text, failed = false, onDismiss }: { text: string; failed?: boolean; onDismiss: () => void }) {
  return (
    <div className={failed ? 'o3d-notice o3d-notice--failed' : 'o3d-notice'} role="status" data-testid={failed ? 'office3d-equip-notice' : 'office3d-outfit-notice'}>
      {failed && text && <TriangleAlert size={14} className="o3d-notice__icon" aria-hidden="true" />}
      <span>{text}</span>
      {text && <button type="button" className="o3d-btn" onClick={onDismiss}>知道了</button>}
    </div>
  );
}
