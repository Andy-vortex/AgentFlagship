// How 「穿上整套」 ended when its panel was closed on the way (ui/WardrobePanel.tsx onLateResult): always mounted, so a
// screen reader hears the sentence when it comes in; seen until it is dismissed or the wardrobe opens again.
export function OutfitNotice({ text, onDismiss }: { text: string; onDismiss: () => void }) {
  return (
    <div className="o3d-notice" role="status" data-testid="office3d-outfit-notice">
      <span>{text}</span>
      {text && <button type="button" className="o3d-btn" onClick={onDismiss}>知道了</button>}
    </div>
  );
}
