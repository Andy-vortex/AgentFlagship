// What is drawn of the whole office, thing by thing, for materialTable.test.ts: where its material was asked for (and which
// file helped), the name of the mesh if it has one, the kind it is of, and what it is set to. Written down from what the
// tests found and read through against the sources; from then on it is what they are held against. `is` holds always, or
// is one list for each theme, or for a time of day and a theme. The strength of the edge of light (scene/rimLight.ts) is
// there for everything that has the line for it in its shader: `edge 0 0 0` is none.
export type Setting = string[] | Partial<Record<'light' | 'dark' | 'noon light' | 'noon dark' | 'night light' | 'night dark', string[]>>;
export interface Row { kind: string; from: string | null; is: Setting }

/** The kinds, each of them one shader program, and nothing else is one. */
export const KINDS = ['falling', 'glass', 'light', 'lit', 'lit, both sides', 'people', 'picture', 'screen', 'worn'];

export const TABLE: Readonly<Record<string, Row>> = {
  'scene/Confetti.tsx Confetti': {
    kind: 'screen', from: 'screenMaterial',
    is: ['rough 0.35 metal 0, glows #ffffff x1'],
  },
  'scene/DecorLayer.tsx Bulbs': {
    kind: 'light', from: 'lightMaterial',
    is: {
      'noon light': [
        '#fcfcfc, unlit',
        '#fcfcfc, unlit, nearer',
      ],
      'noon dark': [
        'shines 1.012 1.012 1.012, unlit',
        'shines 1.012 1.012 1.012, unlit, nearer',
      ],
      'night light': [
        'shines 1.25 1.25 1.25, unlit',
        'shines 1.25 1.25 1.25, unlit, nearer',
      ],
      'night dark': [
        'shines 1.25 1.25 1.25, unlit',
        'shines 1.25 1.25 1.25, unlit, nearer',
      ],
    },
  },
  'scene/DecorLayer.tsx Falling < scene/decorParts.ts decor-fall': {
    kind: 'falling', from: null,
    is: ['its own shader'],
  },
  'scene/DecorLayer.tsx Fixture': {
    kind: 'lit, both sides', from: 'litBothSides',
    is: ['rough 0.7 metal 0, both sides'],
  },
  'scene/DecorLayer.tsx Halos': {
    kind: 'light', from: 'lightMaterial',
    is: {
      'noon light': ['unlit, see-through 0.31, added, picture'],
      'noon dark': ['unlit, see-through 0.375, added, picture'],
      'night light': ['unlit, see-through 0.62, added, picture'],
      'night dark': ['unlit, see-through 0.5, added, picture'],
    },
  },
  'scene/DecorLayer.tsx WallPicture < scene/OneThing.tsx decor-wall': {
    kind: 'picture', from: 'pictureMaterial',
    is: {
      light: ['rough 0.95 metal 0, picture, receives'],
      dark: ['#b1b1b1, rough 0.95 metal 0, picture, receives'],
    },
  },
  'scene/Facilities.tsx Facilities < scene/instancing.ts': {
    kind: 'lit', from: 'litMaterial',
    is: {
      light: [
        'rough 0.9 metal 0, casts, receives',
        'rough 0.9 metal 0, receives',
      ],
      dark: [
        '#748296, rough 0.9 metal 0, casts, receives',
        '#a4b2c4, rough 0.9 metal 0, receives',
      ],
    },
  },
  'scene/InstancedFurniture.tsx BoardSigns < scene/instancing.ts': {
    kind: 'lit', from: 'litMaterial',
    is: [
      '#f0a94a, rough 0.7 metal 0, glows #f0a94a x0.25',
      'rough 1 metal 0, glows #f0a94a x0.6',
    ],
  },
  'scene/InstancedFurniture.tsx DoorLeaf < scene/instancing.ts': {
    kind: 'lit', from: 'litMaterial',
    is: {
      light: ['rough 0.8 metal 0'],
      dark: ['#a4b2c4, rough 0.8 metal 0'],
    },
  },
  'scene/InstancedFurniture.tsx GearInstances < scene/instancing.ts': {
    kind: 'lit', from: 'litMaterial',
    is: ['rough 1 metal 0, casts, receives'],
  },
  'scene/InstancedFurniture.tsx ModelInstances < scene/instancing.ts': {
    kind: 'lit', from: 'litMaterial',
    is: [
      'rough 1 metal 0, casts, receives',
      'rough 1 metal 0, receives',
    ],
  },
  'scene/InstancedFurniture.tsx PlacedQuarter < scene/instancing.ts': {
    kind: 'lit', from: 'litMaterial',
    is: ['rough 1 metal 0, casts, receives'],
  },
  'scene/InstancedFurniture.tsx RoomShell < scene/instancing.ts': {
    kind: 'lit', from: 'litMaterial',
    is: {
      light: [
        'rough 0.5 metal 0, casts, receives',
        'rough 0.5 metal 0, receives',
        'rough 0.8 metal 0',
        'rough 0.8 metal 0, casts',
        'rough 0.9 metal 0',
        'rough 0.9 metal 0, casts, receives',
        'rough 0.9 metal 0, receives',
        'rough 1 metal 0',
      ],
      dark: [
        '#748296, rough 0.9 metal 0, casts, receives',
        '#a4b2c4, rough 0.5 metal 0, casts, receives',
        '#a4b2c4, rough 0.5 metal 0, receives',
        '#a4b2c4, rough 0.8 metal 0',
        '#a4b2c4, rough 0.8 metal 0, casts',
        '#a4b2c4, rough 0.9 metal 0, receives',
        '#a4b2c4, rough 1 metal 0',
        '#c0cbd9, rough 0.9 metal 0',
      ],
    },
  },
  'scene/InstancedFurniture.tsx ScreenInstances < scene/instancing.ts': {
    kind: 'screen', from: 'screenMaterial',
    is: ['rough 0.35 metal 0, glows #ffffff x1'],
  },
  'scene/InstancedFurniture.tsx SimpleInstances < scene/instancing.ts': {
    kind: 'lit', from: 'litMaterial',
    is: {
      'noon light': [
        'rough 0.4 metal 0, glows #ffe2b0 x1.25',
        'rough 0.5 metal 0',
        'rough 0.6 metal 0, casts',
        'rough 0.6 metal 0, receives',
        'rough 0.9 metal 0, casts, receives',
      ],
      'noon dark': [
        'rough 0.4 metal 0, glows #ffe2b0 x1.8',
        'rough 0.5 metal 0',
        'rough 0.6 metal 0, casts',
        'rough 0.6 metal 0, receives',
        'rough 0.9 metal 0, casts, receives',
      ],
      'night light': [
        'rough 0.4 metal 0, glows #ffe2b0 x2.35',
        'rough 0.5 metal 0',
        'rough 0.6 metal 0, casts',
        'rough 0.6 metal 0, receives',
        'rough 0.9 metal 0, casts, receives',
      ],
      'night dark': [
        'rough 0.4 metal 0, glows #ffe2b0 x2.35',
        'rough 0.5 metal 0',
        'rough 0.6 metal 0, casts',
        'rough 0.6 metal 0, receives',
        'rough 0.9 metal 0, casts, receives',
      ],
    },
  },
  'scene/InstancedFurniture.tsx WindowGlass < scene/instancing.ts': {
    kind: 'picture', from: 'litMaterial',
    is: {
      'noon light': ['rough 0.3 metal 0, glows #ffffff x0.7, picture'],
      'noon dark': ['#dce0eb, rough 0.3 metal 0, glows #dce0eb x0.625, picture'],
      'night light': ['#b9c0d6, rough 0.3 metal 0, glows #b9c0d6 x0.55, picture'],
      'night dark': ['#b9c0d6, rough 0.3 metal 0, glows #b9c0d6 x0.55, picture'],
    },
  },
  'scene/Person.tsx Folder folder': {
    kind: 'lit', from: 'litMaterial',
    is: ['#f2b84b, rough 0.8 metal 0'],
  },
  'scene/Person.tsx SelectionRing': {
    kind: 'light', from: 'lightMaterial',
    is: ['#0284c7, unlit, see-through 0.55'],
  },
  'scene/Room.tsx FloatShadow': {
    kind: 'light', from: 'lightMaterial',
    is: ['unlit, see-through 1, picture'],
  },
  'scene/Room.tsx Floor < scene/OneThing.tsx': {
    kind: 'picture', from: 'pictureMaterial',
    is: ['rough 0.75 metal 0, picture, receives'],
  },
  'scene/RoomWings.tsx Nameplate': {
    kind: 'picture', from: 'pictureMaterial',
    is: {
      light: ['rough 0.9 metal 0, picture'],
      dark: ['#c0cbd9, rough 0.9 metal 0, picture'],
    },
  },
  'scene/RoomWings.tsx RoomWingsGlow < scene/instancing.ts': {
    kind: 'lit', from: 'litMaterial',
    is: {
      'noon light': ['rough 0.4 metal 0, glows #ffe2b0 x1.25'],
      'noon dark': ['rough 0.4 metal 0, glows #ffe2b0 x1.8'],
      'night light': ['rough 0.4 metal 0, glows #ffe2b0 x2.35'],
      'night dark': ['rough 0.4 metal 0, glows #ffe2b0 x2.35'],
    },
  },
  'scene/RoomWings.tsx RoomWingsShell < scene/instancing.ts': {
    kind: 'lit', from: 'litMaterial',
    is: {
      light: [
        'rough 0.9 metal 0',
        'rough 0.9 metal 0, casts, receives',
        'rough 0.9 metal 0, receives',
      ],
      dark: [
        '#748296, rough 0.9 metal 0, casts, receives',
        '#a4b2c4, rough 0.9 metal 0, receives',
        '#c0cbd9, rough 0.9 metal 0',
      ],
    },
  },
  'scene/RoomWings.tsx RoomWingsShell < scene/instancing.ts (see-through)': {
    kind: 'glass', from: 'litMaterial',
    is: {
      light: ['rough 0.3 metal 0, see-through 0.35'],
      dark: ['#a4b2c4, rough 0.3 metal 0, see-through 0.35'],
    },
  },
  'scene/RoutineProps.tsx HabitTokens habit-lamps': {
    kind: 'worn', from: 'wornMaterial',
    is: {
      'noon light': ['rough 0.62 metal 0, flat, edge 0 0 0'],
      'noon dark': ['rough 0.62 metal 0, glows #ffb95e x1.4, flat, edge 0 0 0'],
      'night light': ['rough 0.62 metal 0, glows #ffb95e x1.4, flat, edge 0 0 0'],
      'night dark': ['rough 0.62 metal 0, glows #ffb95e x1.4, flat, edge 0 0 0'],
    },
  },
  'scene/RoutineProps.tsx HabitTokens habit-tokens': {
    kind: 'worn', from: 'wornMaterial',
    is: ['rough 0.62 metal 0, flat, edge 0 0 0'],
  },
  'scene/RoutineProps.tsx RoutineProps ao-routine-prop': {
    kind: 'worn', from: 'wornMaterial',
    is: ['rough 0.62 metal 0, flat, edge 0 0 0'],
  },
  'scene/chestBadge.ts BadgeMesh ao-chest-badges': {
    kind: 'screen', from: 'screenMaterial',
    is: ['rough 0.62 metal 0, glows #ffffff x1'],
  },
  'scene/dress.ts acquireMaterial ao-desk-ornament': {
    kind: 'worn', from: 'wornMaterial',
    is: {
      light: ['rough 0.62 metal 0, flat, edge 0 0 0, receives'],
      dark: ['rough 0.62 metal 0, flat, edge 0.2 0.235 0.3, receives'],
    },
  },
  'scene/palette.ts createPersonMaterial ao-person': {
    kind: 'people', from: null,
    is: {
      light: ['rough 1 metal 0, both sides, edge 0 0 0, casts, receives'],
      dark: ['rough 1 metal 0, both sides, edge 0.2 0.235 0.3, casts, receives'],
    },
  },
  'scene/petHerd.ts PetHerd < scene/instancing.ts': {
    kind: 'lit', from: 'litMaterial',
    is: ['rough 1 metal 0, casts, receives'],
  },
};
