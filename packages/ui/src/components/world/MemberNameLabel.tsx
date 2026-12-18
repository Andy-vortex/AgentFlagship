// A member's name as the 3D name tags show it (design 6.1, ruling 28): the world display name, then the
// tool's own name in muted text when the two differ — 「小林 · Claude Code」. Used by the left rail, the
// roster cards and the chat; the name comes from world/ (useMemberName, useMemberNames).
import React from 'react';
import type { MemberName } from '../../world/model.ts';

export const MemberNameLabel: React.FC<{ name: MemberName; toolClassName?: string }> = ({ name, toolClassName = 'font-normal text-ao-muted' }) => (
  <>
    {name.name}
    {name.tool && <span className={toolClassName} data-testid="member-name-tool"> · {name.tool}</span>}
  </>
);
