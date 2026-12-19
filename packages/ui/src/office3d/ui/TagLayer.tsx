// Name tags in the DOM, above the canvas. Positions are written straight to the elements after each
// rendered frame (no React render per frame); the layout (logic/tags.ts) keeps tags apart, off the toolbar
// and the pending strip, and stable.
import { forwardRef, useCallback, useEffect, useImperativeHandle, useRef } from 'react';
import { layoutTags, type PreviousTag, type Rect, type TagInput } from '../logic/tags.ts';
import { lineBesideStatus, memberStatus, type OfficeMember } from '../logic/members.ts';
import type { MemberProfile } from '../logic/profile.ts';
import type { ZoneId } from '../logic/officePlan.ts';
import { nameWithTool } from '../logic/profile.ts';
import { Avatar } from './Avatar';
import { StatusBadge } from './Lists';

export interface TagLayerHandle {
  /** `reserved`: members whose tag keeps a band free above it (a payday coin float is up). */
  place: (anchors: TagInput[], view: { width: number; height: number }, reserved?: ReadonlySet<string>) => void;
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
/** Band kept free above a paid member's tag for the coin float (ui/CoinFloat.tsx sits in it). */
export const COIN_BAND = 32;
/** Controls over the view that tags never cover: the toolbar's pieces and the pending strip. */
const OBSTACLES = '.o3d-toolbar > *, .o3d-inbox';

interface Size { key: string; width: number; height: number; compactWidth: number; compactHeight: number; nameHeight: number }

/** Full and short size of a tag; measured again only when what it says changes (data-size-key) or fonts load. */
function measure(el: HTMLElement): Omit<Size, 'key'> {
  const wasCompact = el.hasAttribute('data-compact');
  if (wasCompact) el.removeAttribute('data-compact');
  const width = el.offsetWidth;
  const height = el.offsetHeight;
  const name = el.querySelector<HTMLElement>('.o3d-tag__name');
  // offsetTop of the name is inside the tag (the tag is absolutely positioned); 2 px of air below it.
  const nameHeight = name ? Math.min(height, name.offsetTop + name.offsetHeight + 2) : height;
  el.setAttribute('data-compact', '');
  const compactWidth = el.offsetWidth;
  const compactHeight = el.offsetHeight;
  if (!wasCompact) el.removeAttribute('data-compact');
  return { width, height, compactWidth, compactHeight, nameHeight };
}

export const TagLayer = forwardRef<TagLayerHandle, TagLayerProps>(function TagLayer(
  { members, zones, profiles, connected, selectedId, focusedId, impacted, onOpen }, ref,
) {
  const layer = useRef<HTMLDivElement>(null);
  const nodes = useRef(new Map<string, HTMLButtonElement>());
  const sizes = useRef(new Map<string, Size>());
  const previous = useRef(new Map<string, PreviousTag>());
  const last = useRef('');
  const lastInput = useRef('');
  const lastCall = useRef<{ anchors: TagInput[]; view: { width: number; height: number }; reserved?: ReadonlySet<string> } | null>(null);

  const place = useCallback((anchors: TagInput[], view: { width: number; height: number }, reserved?: ReadonlySet<string>) => {
    lastCall.current = { anchors, view, reserved };
    const box = layer.current?.getBoundingClientRect();
    const root = layer.current?.parentElement;
    const obstacles: Rect[] = [];
    if (box && root) {
      for (const el of root.querySelectorAll<HTMLElement>(OBSTACLES)) {
        const r = el.getBoundingClientRect();
        if (r.width === 0 || r.height === 0) continue;
        obstacles.push({ left: Math.floor(r.left - box.left), top: Math.floor(r.top - box.top), right: Math.ceil(r.right - box.left), bottom: Math.ceil(r.bottom - box.top) });
      }
    }
    const sized: TagInput[] = [];
    for (const a of anchors) {
      const el = nodes.current.get(a.id);
      if (!el) continue;
      const key = el.dataset.sizeKey ?? '';
      let size = sizes.current.get(a.id);
      if (!size || size.key !== key) {
        size = { key, ...measure(el) };
        sizes.current.set(a.id, size);
      }
      sized.push({
        ...a, y: a.y - HEAD_GAP, width: size.width, height: size.height, visible: a.visible && a.y > 0,
        compactWidth: size.compactWidth, compactHeight: size.compactHeight, nameHeight: size.nameHeight,
        reserveTop: reserved?.has(a.id) ? COIN_BAND : 0,
      });
    }
    // Same picture as last time (camera still, nobody moved): nothing to lay out.
    const input = JSON.stringify([Math.round(view.width), Math.round(view.height), obstacles,
      sized.map(t => [t.id, Math.round(t.x), Math.round(t.y), t.visible, t.width, t.height, t.compactWidth, t.reserveTop])]);
    if (input === lastInput.current) return;
    lastInput.current = input;
    const placements = layoutTags(sized, { viewWidth: view.width, viewHeight: view.height, previous: previous.current, obstacles });
    const key = placements.map(p => `${p.id}:${p.left}:${p.top}:${p.shift}:${p.visible ? 1 : 0}:${p.compact ? 1 : 0}:${p.layer}`).join('|');
    if (key === last.current) return;
    last.current = key;
    for (const p of placements) {
      previous.current.set(p.id, { lift: p.lift, shift: p.shift, compact: p.compact });
      const el = nodes.current.get(p.id);
      if (!el) continue;
      if (p.compact) el.setAttribute('data-compact', '');
      else el.removeAttribute('data-compact');
      el.style.zIndex = p.layer ? '1' : '';
      el.style.transform = `translate3d(${p.left}px, ${p.top}px, 0)`;
      // A thin stem joins a lifted tag to its person's head, also when the tag slid sideways.
      el.style.setProperty('--o3d-stem', `${p.lift > 3 ? p.lift : 0}px`);
      const half = Math.max(0, el.offsetWidth / 2 - 12);
      el.style.setProperty('--o3d-stem-x', `${Math.max(-half, Math.min(half, -p.shift))}px`);
      if (p.visible) el.removeAttribute('data-hidden');
      else el.setAttribute('data-hidden', '');
    }
  }, []);

  useImperativeHandle(ref, () => ({ place }), [place]);

  // The toolbar wrapping to a second row, the strip growing, fonts arriving: lay out again with the last anchors,
  // also when the scene draws no new frame.
  useEffect(() => {
    const root = layer.current?.parentElement;
    if (!root) return;
    const again = () => {
      const call = lastCall.current;
      lastInput.current = '';
      if (call) place(call.anchors, call.view, call.reserved);
    };
    const fonts = typeof document !== 'undefined' ? document.fonts : undefined;
    const onFonts = () => { sizes.current.clear(); again(); };
    fonts?.addEventListener?.('loadingdone', onFonts);
    if (typeof ResizeObserver === 'undefined') return () => fonts?.removeEventListener?.('loadingdone', onFonts);
    const observer = new ResizeObserver(again);
    const watch = () => {
      observer.disconnect();
      for (const el of root.querySelectorAll<HTMLElement>(OBSTACLES)) observer.observe(el);
    };
    watch();
    // Controls come and go (the strip, the camera note): watch the new ones.
    const children = new MutationObserver(() => { watch(); again(); });
    children.observe(root, { childList: true });
    const bar = root.querySelector('.o3d-toolbar');
    if (bar) children.observe(bar, { childList: true });
    return () => {
      observer.disconnect();
      children.disconnect();
      fonts?.removeEventListener?.('loadingdone', onFonts);
    };
  }, [place]);

  return (
    <div className="o3d-tags" aria-hidden="true" ref={layer}>
      {members.map(m => {
        const profile = profiles.get(m.id);
        if (!profile) return null;
        const { name, tool } = nameWithTool(profile);
        const line = lineBesideStatus(m);
        return (
          <button
            key={m.id}
            ref={el => {
              if (el) nodes.current.set(m.id, el);
              else {
                nodes.current.delete(m.id);
                sizes.current.delete(m.id);
              }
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
            data-size-key={`${name}|${tool ?? ''}|${memberStatus(m).label}|${line ?? ''}`}
            data-hidden=""
            disabled={!connected}
            className="o3d-tag"
            onClick={() => onOpen(m.id)}
          >
            <Avatar profile={profile} />
            <span className="o3d-tag__text">
              <span className="o3d-tag__name">{name}{tool && <span className="o3d-card__tool"> · {tool}</span>}</span>
              {/* State as icon + word (same word as the card and the lists), then the line the person says.
                  The short form (data-compact) keeps the name and the state word on one line. */}
              <span className="o3d-tag__row">
                <StatusBadge member={m} className="o3d-tag__status text-ao-caption" size={11} style={TAG_STATUS} />
                {line && <span className="o3d-tag__line" data-wait={m.activity === 'waitingUser' || undefined}>{line}</span>}
              </span>
            </span>
          </button>
        );
      })}
    </div>
  );
});
