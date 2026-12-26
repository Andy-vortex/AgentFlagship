// Somebody strokes a pet: the pointer, a key, or a member who crouches beside it. The scene shows how glad it is
// (scene/Pets.tsx), the view says it in words (ui/PetKeys.tsx). Nothing is stored or sent.
/** `by`: the member who strokes it; absent: the user does. */
type Listener = (petId: string, by?: string) => void;
const listeners = new Set<Listener>();

export function strokePet(petId: string, by?: string): void {
  for (const l of [...listeners]) l(petId, by);
}

export function onStroke(listener: Listener): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}
