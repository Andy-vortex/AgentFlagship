// What CharacterFace.tsx draws for each character: the colours and marks of the 3D models. Data only.
export interface Face {
  skin: string;
  hair: string;
  style: 'none' | 'short' | 'fringe' | 'spikes' | 'bun' | 'long' | 'pigtails' | 'bob';
  /** The colour of what the model came in. */
  top: string;
  extras: ReadonlyArray<'glasses' | 'patch' | 'beard' | 'moustache' | 'cap' | 'helmet' | 'band' | 'aerial' | 'feelers'>;
  beard?: string;
  accent?: string;
  eyes?: string;
  mouth?: string;
  thirdEye?: boolean;
  /** The bun is on the side, not on top. */
  sideBun?: boolean;
}

const [LIGHT, TAN, DARK] = ['#edb991', '#d98452', '#8c4a30'];
const [BLACK, GINGER, AUBURN, SLATE] = ['#2b2b31', '#dd8148', '#a94f2c', '#6b6390'];

/** By asset key. */
export const FACES: Readonly<Record<string, Face>> = {
  'character.male-a.default': { skin: DARK, hair: BLACK, style: 'fringe', top: '#58a878', extras: ['glasses'] },
  'character.female-a.default': { skin: DARK, hair: BLACK, style: 'bun', top: '#9c6fd0', extras: [] },
  'character.male-b.default': { skin: LIGHT, hair: LIGHT, style: 'none', top: '#dc5a48', extras: ['beard', 'moustache'], beard: '#cf6f3c' },
  'character.female-b.default': { skin: LIGHT, hair: GINGER, style: 'pigtails', top: '#e3bf62', extras: ['band'], accent: '#e8c050' },
  'character.male-c.default': { skin: LIGHT, hair: GINGER, style: 'fringe', top: '#5b7fd0', extras: ['cap', 'moustache'], beard: '#b95e30' },
  'character.female-c.default': { skin: TAN, hair: SLATE, style: 'bun', top: '#5b7fd0', extras: ['band'], accent: '#d9503c' },
  'character.male-d.default': { skin: LIGHT, hair: GINGER, style: 'spikes', top: '#3a3a44', extras: [] },
  'character.female-d.default': { skin: LIGHT, hair: GINGER, style: 'bun', sideBun: true, top: '#6b6390', extras: [] },
  'character.female-e.default': { skin: LIGHT, hair: BLACK, style: 'long', top: '#f4f1ee', extras: [] },
  'character.male-e.default': { skin: LIGHT, hair: AUBURN, style: 'short', top: '#e3bf62', extras: ['glasses'] },
  'character.female-f.default': { skin: LIGHT, hair: AUBURN, style: 'bob', top: '#3a3a44', extras: [] },
  'character.male-f.default': { skin: TAN, hair: BLACK, style: 'fringe', top: '#58a878', extras: [] },
  'character.worker.default': { skin: DARK, hair: BLACK, style: 'short', top: '#5b7fd0', extras: ['helmet'] },
  'character.male-g.default': { skin: LIGHT, hair: SLATE, style: 'short', top: '#b9b2cc', extras: ['patch', 'beard'], beard: '#57507a' },
  'character.robot.default': { skin: '#b5aeca', hair: '#b5aeca', style: 'none', top: '#8f88a8', extras: ['aerial'], eyes: '#e8c050' },
  'character.alien.default': { skin: '#9458c8', hair: BLACK, style: 'short', top: '#f4f1ee', extras: ['feelers'], eyes: '#f0cc62', thirdEye: true },
};
