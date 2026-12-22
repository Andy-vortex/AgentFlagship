// Somebody strokes a pet: the pointer, a key, or a member who crouches beside it. The scene shows how glad it is
// (scene/Pets.tsx), the view says it in words (ui/PetKeys.tsx). Nothing is stored or sent.
type Listener = (petId: string) => void;
const listeners = new Set<Listener>();

export function strokePet(petId: string): void {
  for (const l of [...listeners]) l(petId);
}

export function onStroke(listener: Listener): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}
