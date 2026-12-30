// What makes an office alive: the one list of it. As long as anything here is in the room the picture never comes to rest
// by itself (logic/framePace.ts); with nothing of it, it does, a while after the last change. Pure; test/office3d/alive.test.ts.
//
// Not in the list, because an office always has them and nobody would keep a computer busy for them: plants (they sway
// while the picture moves for another reason), lamps, screens and furniture.

export interface RoomLife {
  /** Everybody drawn; `away`: as they were when the connection to the kernel went down, so nobody is really there. */
  people: ReadonlyArray<{ away?: boolean }>;
  /** The company's pets that are out today. The fish tank and the parrot on its stand are pets like the others. */
  pets: readonly unknown[];
  /** What falls outside the windows (logic/decor.ts), null for nothing. */
  falling: string | null | undefined;
}

const LIVES = {
  somebody: (r: RoomLife) => r.people.some(p => !p.away),
  pet: (r: RoomLife) => r.pets.length > 0,
  weather: (r: RoomLife) => Boolean(r.falling),
};
export type Life = keyof typeof LIVES;

/** What keeps this office going, in the order of the list; empty: nothing does. */
export function whatLives(room: RoomLife): Life[] {
  return (Object.keys(LIVES) as Life[]).filter(life => LIVES[life](room));
}
