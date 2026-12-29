// A small portrait of a character for lists (the wardrobe, the profile panel): skin, hair, and the one or two things
// one knows them by, drawn as a few shapes in the colours of the 3D model. The words beside it say who it is, so it is
// hidden from screen readers. FACES has one entry per character model; test/office3d/characterFace.test.ts.
import React from 'react';
import { FACES, type Face } from './characterFaces.ts';

const Extra: React.FC<{ face: Face }> = ({ face }) => (
  <>
    {face.extras.map(extra => {
      switch (extra) {
        case 'glasses': return <g key={extra} fill="#fff" stroke="#8f88a8" strokeWidth="1.4"><circle cx="15.5" cy="22" r="3.6" /><circle cx="24.5" cy="22" r="3.6" /><path d="M19 22h2" /></g>;
        case 'patch': return <g key={extra}><path d="M10 15.5 30 20" stroke="#8f88a8" strokeWidth="1.6" /><circle cx="24.5" cy="22" r="3.6" fill="#26262c" /></g>;
        case 'beard': return <path key={extra} d="M11 25.5h18v5.5l-3 4.5H14l-3-4.5z" fill={face.beard} />;
        case 'moustache': return <path key={extra} d="M15 26.8c2-1.6 8-1.6 10 0l-1 1.6h-8z" fill={face.beard} />;
        case 'cap': return <g key={extra}><path d="M9 14 11 5h18l2 9z" fill="#5b7fd0" /><path d="M8 13.4h24v2.6H8z" fill="#26262c" /><path d="m20 6.4 2 1.2-.4 3-1.6 1.2-1.6-1.2-.4-3z" fill="#e9c65a" /></g>;
        case 'helmet': return <g key={extra}><path d="M9.5 14C9.5 7.5 14 4 20 4s10.5 3.5 10.5 10z" fill="#e8c050" /><path d="M18 3.6h4V14h-4z" fill="#d1a53c" /><path d="M7 13.2h26v2.8H7z" fill="#d9b045" /></g>;
        case 'band': return <path key={extra} d="M10.5 15.5 13 9.5h3l-2.5 6z" fill={face.accent} />;
        case 'aerial': return <g key={extra}><path d="M19.2 6h1.6v5h-1.6z" fill="#8f88a8" /><circle cx="20" cy="5" r="2.8" fill="#e0b95c" /><path d="M7.2 19h3v7h-3zM29.8 19h3v7h-3z" fill="#e0b95c" /></g>;
        case 'feelers': return <g key={extra} fill={face.skin}><circle cx="8.5" cy="9.5" r="3" /><circle cx="31.5" cy="9.5" r="3" /><path d="m9 10 4 4 1-2zM31 10l-4 4-1-2z" /></g>;
      }
    })}
  </>
);

const Hair: React.FC<{ face: Face }> = ({ face }) => {
  const top = <path d="M10 20v-7l3-3h14l3 3v7l-2-4H12z" fill={face.hair} />;
  switch (face.style) {
    case 'none': return null;
    case 'short': return top;
    case 'fringe': return <path d="M10 21v-8l3-3h14l3 3v8l-2-3-2 1.5-3-2.5-3 2-3-2-3 2.5-2-1.5z" fill={face.hair} />;
    case 'spikes': return <g fill={face.hair}>{top}<path d="m14 11 2-4 2 3.5 2-4.5 2 4.5L24 7l2 4z" /></g>;
    case 'bun': return top;
    case 'long': return <path d="M9 32V13l4-4h14l4 4v19h-4V17H13v15z" fill={face.hair} />;
    case 'pigtails': return top;
    case 'bob': return <path d="M6.5 28 8 13l5-4h14l5 4 1.5 15-6 2-1-13H13.5l-1 13z" fill={face.hair} />;
  }
};

export const CharacterFace: React.FC<{ assetKey: string | null; size?: number }> = ({ assetKey, size = 40 }) => {
  const face = assetKey ? FACES[assetKey] : undefined;
  if (!face) {
    return (
      <svg width={size} height={size} viewBox="0 0 40 40" aria-hidden="true" focusable="false">
        <rect x="10" y="10" width="20" height="22" rx="5" fill="none" stroke="currentColor" strokeWidth="1.6" strokeDasharray="3 2.4" opacity="0.7" />
        <path d="M17 18.5c0-4 6-4 6-.5 0 2.5-3 2.5-3 5M20 27v.5" stroke="currentColor" strokeWidth="1.8" fill="none" strokeLinecap="round" />
      </svg>
    );
  }
  return (
    <svg width={size} height={size} viewBox="0 0 40 40" aria-hidden="true" focusable="false">
      <path d="M8 40c0-5 5-7 12-7s12 2 12 7z" fill={face.top} />
      {face.style === 'bun' && <circle cx={face.sideBun ? 27 : 20} cy="8" r="4.6" fill={face.hair} />}
      {face.style === 'pigtails' && <g fill={face.hair}><circle cx="9.5" cy="11" r="4" /><circle cx="30.5" cy="11" r="4" /></g>}
      <path d="M7.8 20h2.7v6H7.8zM29.5 20h2.7v6h-2.7z" fill={face.skin} />
      <rect x="10" y="10" width="20" height="22" rx="3.5" fill={face.skin} />
      <g fill={face.eyes ?? '#2b2730'}><rect x="14" y="20.5" width="3" height="3.4" rx="1" /><rect x="23" y="20.5" width="3" height="3.4" rx="1" />{face.thirdEye && <rect x="18.5" y="17.5" width="3" height="3.4" rx="1" />}</g>
      <path d="M17 27.2c1.5 1.6 4.5 1.6 6 0" stroke={face.mouth ?? '#2b2730'} strokeWidth="1.6" fill="none" strokeLinecap="round" />
      <Hair face={face} />
      <Extra face={face} />
    </svg>
  );
};
