// In the shop's 宠物 tab: how many pets are out at once, who is out today and who rests (block U9).
import { usePetRoster } from '../hooks/usePetRoster';
import { petRosterText } from '../logic/petRoster.ts';

export function PetRoster() {
  const lines = petRosterText(usePetRoster());
  return (
    <div className="o3d-pet-roster" data-testid="shop-pet-roster">
      {lines.map(line => <p key={line} className="o3d-panel__note">{line}</p>)}
    </div>
  );
}
