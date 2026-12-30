// The pets for keyboard and screen reader, and the one small tag that names a pet while it is pointed at, focused or
// was just stroked (block U9). The buttons are hidden like those of the members; the tag stands over the pet itself.
import { forwardRef, useCallback, useEffect, useImperativeHandle, useRef, useState } from 'react';
import { Heart } from 'lucide-react';
import { onStroke, strokePet } from '../logic/petStroke.ts';
import { PET_REGISTRY, type Pet } from '../logic/pets.ts';
import type { PetAnchor } from '../scene/Pets';

export interface PetKeysHandle { place: (anchors: readonly PetAnchor[]) => void }

const SAID_MS = 2600;

export const PetKeys = forwardRef<PetKeysHandle, { pets: readonly Pet[]; hovered: string | null }>(function PetKeys({ pets, hovered }, ref) {
  const tag = useRef<HTMLDivElement>(null);
  const anchors = useRef<readonly PetAnchor[]>([]);
  const [focused, setFocused] = useState<string | null>(null);
  const [stroked, setStroked] = useState<{ id: string; n: number } | null>(null);
  const shown = [stroked?.id, focused, hovered].map(id => pets.find(p => p.id === id)).find(Boolean) ?? null;
  const shownId = shown?.id ?? null;

  const move = useCallback(() => {
    const el = tag.current;
    if (!el) return;
    const at = anchors.current.find(a => a.id === shownId);
    el.style.visibility = at?.visible ? '' : 'hidden';
    // For tests: it is at rest, and not just standing somewhere on its way.
    el.toggleAttribute('data-rests', !!at?.place?.there);
    if (at) el.style.transform = `translate3d(${Math.round(at.x)}px, ${Math.round(at.y - 4)}px, 0) translate(-50%, -100%)`;
  }, [shownId]);
  useImperativeHandle(ref, () => ({ place: next => { anchors.current = next; move(); } }), [move]);
  useEffect(move);

  // A member who strokes one is something to see, not to be told about again and again.
  useEffect(() => onStroke((id, by) => { if (by === undefined) setStroked(s => ({ id, n: (s?.n ?? 0) + 1 })); }), []);
  useEffect(() => {
    if (!stroked) return;
    const timer = window.setTimeout(() => setStroked(null), SAID_MS);
    return () => window.clearTimeout(timer);
  }, [stroked]);

  const said = stroked ? pets.find(p => p.id === stroked.id) : undefined;
  if (pets.length === 0) return null;
  return (
    <>
      <ul className="o3d-keys" aria-label="办公室宠物">
        {pets.map(p => (
          <li key={p.id}>
            <button type="button" data-testid="office3d-pet-key" data-pet={p.kind} onFocus={() => setFocused(p.id)} onBlur={() => setFocused(null)} onClick={() => strokePet(p.id)}>
              摸摸{PET_REGISTRY[p.kind].label}
            </button>
          </li>
        ))}
      </ul>
      {/* Stroked again: the same words are new text, so they are read out again. */}
      <p className="o3d-sr" role="status" data-testid="office3d-pet-said">{said ? <span key={stroked?.n}>{PET_REGISTRY[said.kind].petted}</span> : ''}</p>
      {shown && (
        <div ref={tag} className="o3d-pet-tag" aria-hidden="true" data-testid="office3d-pet-tag" data-focused={focused === shown.id || undefined}>
          {said?.id === shown.id
            ? <><Heart size={11} fill="currentColor" className="o3d-pet-tag__heart" />{PET_REGISTRY[shown.kind].petted}</>
            : <>{PET_REGISTRY[shown.kind].label}<span className="o3d-pet-tag__hint">点一下摸摸</span></>}
        </div>
      )}
    </>
  );
});
