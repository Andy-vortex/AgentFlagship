// Name tags in the DOM, above the canvas. Positions are written straight to the elements after each
// rendered frame (no React render per frame); the layout keeps tags apart and stable.
import { forwardRef, useCallback, useImperativeHandle, useRef } from 'react';
import { layoutTags, type PreviousTag, type TagInput } from '../logic/tags.ts';
import type { OfficeMember } from '../logic/members.ts';
import type { MemberProfile } from '../logic/profile.ts';
import type { ZoneId } from '../logic/officePlan.ts';
import { nameWithTool } from '../logic/profile.ts';
import { Avatar } from './Avatar';
import { StatusBadge } from './Lists';

export interface TagLayerHandle {
  place: (anchors: TagInput[], view: { width: number; height: number }) => void;
}

interface TagLayerProps {
  members: readonly OfficeMember[];
  /** Zone each person is in now (the layout's `zoneOf`), exposed as `data-zone` for the browser checks. */
  zones?: ReadonlyMap<string, ZoneId>;
  profiles: ReadonlyMap<string, MemberProfile>;
  connected: boolean;
  selectedId: string | null;
  focusedId: string | null;
  impacted: ReadonlySet<string>;
  onOpen: (id: string) => void;
}

/** Caption size (class) like the line; the waiting colour comes from the badge itself. */
const TAG_STATUS = { flex: 'none', fontWeight: 600, color: 'var(--ao-text-secondary)' } as const;

/** Gap between the head point and the bottom of the tag. */
const HEAD_GAP = 6;
/** Band at the top of the view kept free for the toolbar. */
const TOP_RESERVED = 52;

export const TagLayer = forwardRef<TagLayerHandle, TagLayerProps>(function TagLayer(
  { members, zones, profiles, connected, selectedId, focusedId, impacted, onOpen }, ref,
) {
  const nodes = useRef(new Map<string, HTMLButtonElement>());
  const previous = useRef(new Map<string, PreviousTag>());
  const last = useRef('');

  const place = useCallback((anchors: TagInput[], view: { width: number; height: number }) => {
    const sized: TagInput[] = [];
    for (const a of anchors) {
      const el = nodes.current.get(a.id);
      if (!el) continue;
      const width = el.offsetWidth;
      const height = el.offsetHeight;
      sized.push({ ...a, y: a.y - HEAD_GAP - TOP_RESERVED, width, height, visible: a.visible && a.y > TOP_RESERVED });
    }
    const placements = layoutTags(sized, { viewWidth: view.width, viewHeight: view.height - TOP_RESERVED, previous: previous.current });
    const key = placements.map(p => `${p.id}:${p.left}:${p.top}:${p.shift}:${p.visible ? 1 : 0}`).join('|');
    if (key === last.current) return;
    last.current = key;
    for (const p of placements) {
      previous.current.set(p.id, { lift: p.lift, shift: p.shift });
      const el = nodes.current.get(p.id);
      if (!el) continue;
      el.style.transform = `translate3d(${p.left}px, ${p.top + TOP_RESERVED}px, 0)`;
      // A thin stem joins a lifted tag to its person's head, also when the tag slid sideways.
      el.style.setProperty('--o3d-stem', `${p.lift > 3 ? p.lift : 0}px`);
      const half = Math.max(0, el.offsetWidth / 2 - 12);
      el.style.setProperty('--o3d-stem-x', `${Math.max(-half, Math.min(half, -p.shift))}px`);
      if (p.visible) el.removeAttribute('data-hidden');
      else el.setAttribute('data-hidden', '');
    }
  }, []);

  useImperativeHandle(ref, () => ({ place }), [place]);

  return (
    <div className="o3d-tags" aria-hidden="true">
      {members.map(m => {
        const profile = profiles.get(m.id);
        if (!profile) return null;
        const { name, tool } = nameWithTool(profile);
        return (
          <button
            key={m.id}
            ref={el => {
              if (el) nodes.current.set(m.id, el);
              else nodes.current.delete(m.id);
            }}
            type="button"
            tabIndex={-1}
            data-testid="desk-tag"
            data-member={m.id}
            data-desk-action={m.action?.type}
            data-status={m.phase ?? m.activity}
            data-zone={zones?.get(m.id)}
            data-impacted={impacted.has(m.id) || undefined}
            data-selected={selectedId === m.id || undefined}
            data-focused={focusedId === m.id || undefined}
            data-hidden=""
            disabled={!connected}
            className="o3d-tag"
            onClick={() => onOpen(m.id)}
          >
            <Avatar profile={profile} />
            <span className="o3d-tag__text">
              <span className="o3d-tag__name">{name}{tool && <span className="o3d-card__tool"> · {tool}</span>}</span>
              {/* State as icon + word (same word as the card and the lists), then the line the person says. */}
              <span style={{ display: 'flex', alignItems: 'center', gap: 6, minWidth: 0 }}>
                <StatusBadge member={m} className="o3d-tag__status text-ao-caption" size={11} style={TAG_STATUS} />
                {m.line && <span className="o3d-tag__line" data-wait={m.activity === 'waitingUser' || undefined}>{m.line}</span>}
              </span>
            </span>
          </button>
        );
      })}
    </div>
  );
});
