// Two DOM lists of the members: the keyboard list over the scene (visually hidden, the focused member's
// tag shows the ring) and the plain list used when the 3D picture cannot be drawn. Also the state badge
// every view uses (icon + the same word) and the screen-reader announcer that speaks only changes.
import { useEffect, useRef, useState, type CSSProperties } from 'react';
import { Coffee, DoorOpen, Ellipsis, Hourglass, Keyboard, ListChecks, Repeat, Search, TriangleAlert, WifiOff, type LucideIcon } from 'lucide-react';
import { describeChanges, lineBesideStatus, memberStatus, statusSnapshot, type OfficeMember, type StatusIcon as IconKey, type StatusSnapshot } from '../logic/members.ts';
import type { MemberPosition } from '../logic/positions.ts';
import { HALT_ICONS } from '../../components/HaltMark';
import { nameWithTool, type MemberProfile } from '../logic/profile.ts';
import { Avatar } from './Avatar';

const ICONS: Record<IconKey, LucideIcon> = {
  keyboard: Keyboard, hourglass: Hourglass, ellipsis: Ellipsis, coffee: Coffee, door: DoorOpen,
  unplugged: WifiOff, search: Search, checks: ListChecks, repeat: Repeat, alert: TriangleAlert, ...HALT_ICONS,
};

/** The drawn icon of a state; decorative, the word next to it carries the meaning. */
export function StatusIcon({ icon, size = 12 }: { icon: IconKey; size?: number }) {
  const Icon = ICONS[icon];
  return <Icon size={size} aria-hidden="true" style={{ flex: 'none' }} />;
}

const BADGE: CSSProperties = { display: 'inline-flex', alignItems: 'center', gap: 3, whiteSpace: 'nowrap' };

/** Icon + word of a member's state, as one inline piece. `className` picks the look (chip, tag line, …). */
export function StatusBadge({ member, className, size, style }: {
  member: Pick<OfficeMember, 'activity' | 'phase' | 'unseen'>; className?: string; size?: number; style?: CSSProperties;
}) {
  const s = memberStatus(member);
  // Outside a chip (which colours itself by data-wait), a waiting state takes the waiting colour here.
  const tone = s.wait && className !== 'o3d-chip' ? { color: 'var(--o3d-wait)' } : undefined;
  return (
    <span className={className} style={{ ...BADGE, ...style, ...tone }} data-status={s.key} data-wait={s.wait || undefined}>
      <StatusIcon icon={s.icon} size={size} /><span className="o3d-status-word">{s.label}</span>
    </span>
  );
}

/** How long changes are gathered before one sentence is spoken. */
export const ANNOUNCE_DELAY_MS = 2000;

/**
 * Polite live region that speaks only what changed (「Codex CLI：验收中。」), gathering the changes of
 * {@link ANNOUNCE_DELAY_MS} into one sentence. Nothing is spoken when the view opens.
 */
export function StatusAnnouncer({ members }: { members: readonly OfficeMember[] }) {
  const [text, setText] = useState('');
  const spoken = useRef<StatusSnapshot | null>(null);
  const latest = useRef(members);
  const timer = useRef<ReturnType<typeof setTimeout> | null>(null);

  useEffect(() => {
    latest.current = members;
    if (spoken.current === null) {
      spoken.current = statusSnapshot(members);
      return;
    }
    if (timer.current !== null) return;
    timer.current = setTimeout(() => {
      timer.current = null;
      const now = statusSnapshot(latest.current);
      const sentence = describeChanges(spoken.current!, now);
      spoken.current = now;
      if (sentence) setText(sentence);
    }, ANNOUNCE_DELAY_MS);
  }, [members]);

  useEffect(() => () => {
    if (timer.current !== null) clearTimeout(timer.current);
    timer.current = null;
  }, []);

  return <p className="o3d-sr" aria-live="polite" data-testid="office3d-announcer">{text}</p>;
}

interface ListProps {
  members: readonly OfficeMember[];
  profiles: ReadonlyMap<string, MemberProfile>;
  /** Titles by member (logic/positions.ts); a member without a position is absent. */
  positions: ReadonlyMap<string, MemberPosition>;
  onOpen: (id: string, opener: HTMLElement) => void;
}

function label(m: OfficeMember, profile: MemberProfile, position: MemberPosition | undefined): string {
  const { name, tool } = nameWithTool(profile);
  const line = lineBesideStatus(m);
  return `${name}${tool ? `（${tool}）` : ''}${position ? `，${position.title}` : ''}，${memberStatus(m).label}${line ? `：${line}` : ''}`;
}

export function KeyboardList({ members, profiles, positions, onOpen, onFocusMember }: ListProps & { onFocusMember: (id: string | null) => void }) {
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
              data-status={memberStatus(m).key}
              onFocus={() => onFocusMember(m.id)}
              onBlur={() => onFocusMember(null)}
              onClick={e => onOpen(m.id, e.currentTarget)}
            >
              {label(m, profile, positions.get(m.id))}
            </button>
          </li>
        );
      })}
    </ul>
  );
}

/** Shared empty-office message used by both the 3D scene overlay and the fallback list. */
export const EMPTY_OFFICE_TEXT = '办公室里还没有人。装好命令行工具后，成员会来这里坐下。';

export function FallbackList({ members, profiles, positions, onOpen, note, onRetry }: ListProps & { note: string; onRetry?: () => void }) {
  return (
    <div className="o3d-fallback" data-testid="office3d-fallback">
      <div className="o3d-fallback__box">
        <p className="o3d-fallback__note" style={{ margin: 0 }}>{note}</p>
        {onRetry && (
          <div><button type="button" className="o3d-btn" onClick={onRetry}>再试一次</button></div>
        )}
        {members.length === 0 ? (
          <p className="o3d-fallback__note" style={{ margin: 0 }}>{EMPTY_OFFICE_TEXT}</p>
        ) : (
          <ul className="o3d-list" aria-label="办公室成员">
            {members.map(m => {
              const profile = profiles.get(m.id);
              if (!profile) return null;
              const { name, tool } = nameWithTool(profile);
              const position = positions.get(m.id);
              return (
                <li key={m.id}>
                  <button type="button" className="o3d-list__item" data-member={m.id} onClick={e => onOpen(m.id, e.currentTarget)}>
                    <Avatar profile={profile} />
                    <span className="o3d-tag__text" style={{ flex: 1 }}>
                      <span className="o3d-tag__name">{name}{tool && <span className="o3d-card__tool"> · {tool}</span>}{position && <span className="o3d-card__tool"> · {position.title}</span>}</span>
                      <span className="o3d-tag__line" data-wait={m.activity === 'waitingUser' || undefined}>{lineBesideStatus(m) ?? lineBesideStatus({ ...m, line: m.doing })}</span>
                    </span>
                    <StatusBadge member={m} className="o3d-chip" />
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
