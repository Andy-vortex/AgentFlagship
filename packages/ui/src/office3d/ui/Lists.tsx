// Two DOM lists of the members: the keyboard list over the scene (visually hidden, the focused member's
// tag shows the ring) and the plain list used when the 3D picture cannot be drawn.
import { ACTIVITY_LABEL, type OfficeMember } from '../logic/members.ts';
import { nameWithTool, type MemberProfile } from '../logic/profile.ts';
import { Avatar } from './Avatar';

interface ListProps {
  members: readonly OfficeMember[];
  profiles: ReadonlyMap<string, MemberProfile>;
  onOpen: (id: string, opener: HTMLElement) => void;
}

function label(m: OfficeMember, profile: MemberProfile): string {
  const { name, tool } = nameWithTool(profile);
  return `${name}${tool ? `（${tool}）` : ''}，${ACTIVITY_LABEL[m.activity]}${m.line ? `：${m.line}` : ''}`;
}

export function KeyboardList({ members, profiles, onOpen, onFocusMember }: ListProps & { onFocusMember: (id: string | null) => void }) {
  return (
    <ul className="o3d-keys" aria-label="办公室成员">
      {members.map(m => {
        const profile = profiles.get(m.id);
        if (!profile) return null;
        return (
          <li key={m.id}>
            <button
              type="button"
              data-testid="office3d-member-key"
              data-member={m.id}
              onFocus={() => onFocusMember(m.id)}
              onBlur={() => onFocusMember(null)}
              onClick={e => onOpen(m.id, e.currentTarget)}
            >
              {label(m, profile)}
            </button>
          </li>
        );
      })}
    </ul>
  );
}

export function FallbackList({ members, profiles, onOpen, note, onRetry }: ListProps & { note: string; onRetry?: () => void }) {
  return (
    <div className="o3d-fallback" data-testid="office3d-fallback">
      <div className="o3d-fallback__box">
        <p className="o3d-fallback__note" style={{ margin: 0 }}>{note}</p>
        {onRetry && (
          <div><button type="button" className="o3d-btn" onClick={onRetry}>再试一次</button></div>
        )}
        {members.length === 0 ? (
          <p className="o3d-fallback__note" style={{ margin: 0 }}>办公室里现在没有人。</p>
        ) : (
          <ul className="o3d-list" aria-label="办公室成员">
            {members.map(m => {
              const profile = profiles.get(m.id);
              if (!profile) return null;
              const { name, tool } = nameWithTool(profile);
              return (
                <li key={m.id}>
                  <button type="button" className="o3d-list__item" data-member={m.id} onClick={e => onOpen(m.id, e.currentTarget)}>
                    <Avatar profile={profile} />
                    <span className="o3d-tag__text" style={{ flex: 1 }}>
                      <span className="o3d-tag__name">{name}{tool && <span className="o3d-card__tool"> · {tool}</span>}</span>
                      <span className="o3d-tag__line" data-wait={m.activity === 'waitingUser' || undefined}>{m.line ?? m.doing}</span>
                    </span>
                    <span className="o3d-chip" data-wait={m.activity === 'waitingUser' || undefined}>{ACTIVITY_LABEL[m.activity]}</span>
                  </button>
                </li>
              );
            })}
          </ul>
        )}
      </div>
    </div>
  );
}
