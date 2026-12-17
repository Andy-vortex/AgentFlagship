import { CliBrandIcon } from '../../utils/cliTheme';
import type { MemberProfile } from '../logic/profile.ts';

export function Avatar({ profile, large = false }: { profile: MemberProfile; large?: boolean }) {
  const { avatar } = profile;
  return (
    <span
      aria-hidden="true"
      className={large ? 'o3d-avatar o3d-avatar--lg' : 'o3d-avatar'}
      style={{ background: avatar.tileBg, borderColor: avatar.tileBorder }}
    >
      <CliBrandIcon agentIdOrName={avatar.brand} kind={avatar.kind} size={large ? 20 : 13} onTile />
    </span>
  );
}
