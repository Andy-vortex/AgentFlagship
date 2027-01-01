// Name tags in the DOM, above the canvas. Positions, sizes (full / short / minimal) and 1px leader lines
// are written straight to the elements after each rendered frame (no React render per frame); the layout
// (logic/tags.ts) keeps tags disjoint, off the toolbar and the pending strip, within the room coverage cap,
// and stable with hysteresis.
//
// Hovering never reaches that layout. The pointer meets the <button>s only, and those stay where and as large as
// they are while one is hovered; the whole tag is shown by one more element (RaisedTag) that covers the button and
// lets the pointer through. So who is under a resting pointer cannot depend on who is hovered, wherever the tags are.
import { forwardRef, useCallback, useEffect, useImperativeHandle, useLayoutEffect, useRef, useState, type CSSProperties } from 'react';
import { FolderOpen } from 'lucide-react';
import { getCliTheme } from '../../utils/cliTheme';
import {
  TAG_PRIORITY,
  estimateRoomRect,
  figureRect,
  chipPlace,
  layoutBubbles,
  layoutTags,
  raisedPlace,
  type BubbleBox,
  type PreviousTag,
  type Rect,
  type TagInput,
  type TagPlacement,
  type TagPriority,
} from '../logic/tags.ts';
import { HANDOFF_TAG_LABEL } from '../logic/handoff.ts';
import { lineBesideStatus, memberStatus, type OfficeMember } from '../logic/members.ts';
import type { MemberProfile } from '../logic/profile.ts';
import type { ZoneId } from '../logic/officePlan.ts';
import { nameWithTool } from '../logic/profile.ts';
import { sleepingLabel } from '../logic/bubbles.ts';
import { useBubbles } from '../hooks/useBubbles.ts';
import type { BadgeLook } from '../../org/badgeShapes.ts';
import { BadgeMark } from '../../components/org/BadgeMark';
import { Avatar } from './Avatar';
import { Bubbles } from './Bubbles';
import { StatusBadge } from './Lists';

export interface TagLayerHandle {
  /** `reserved`: members whose tag keeps a band free above it (a payday coin float is up). */
  place: (anchors: TagInput[], view: { width: number; height: number }, reserved?: ReadonlySet<string>) => void;
}

interface TagLayerProps {
  members: readonly OfficeMember[];
  /** The mark of the position each member has; nobody listed, nothing drawn. The title itself is on the card. */
  marks?: ReadonlyMap<string, TagMark>;
  /** Members carrying a folder over now (block WU6b): the tag says 送文件夹 instead of their state, no mood chip. */
  carrying?: ReadonlySet<string>;
  /** Members who are asleep in the picture (scene/acts.ts asleepInPicture): the Zz over their tag. */
  asleep?: ReadonlySet<string>;
  /** Zone each person is in now (the layout's `zoneOf`), exposed as `data-zone` for the browser checks. */
  zones?: ReadonlyMap<string, ZoneId>;
  profiles: ReadonlyMap<string, MemberProfile>;
  connected: boolean;
  selectedId: string | null;
  /** Who is being dressed or tries something on: no name tag covers them. */
  shownId?: string | null;
  focusedId: string | null;
  impacted: ReadonlySet<string>;
  /** Returns the control rects (toolbar band, pending strip) in view CSS pixels. */
  getObstacles?: () => Rect[];
  /** Returns the projected 3D room bounding rect in view CSS pixels, or null when unavailable. */
  getRoomRect?: () => Rect | null;
  /** What the camera said when it last came to rest; a new object, a new rest. */
  rested?: object | null;
  onOpen: (id: string) => void;
}

export interface TagMark { title: string; badgeColor: string; badgeLook: BadgeLook }

/** Caption size (class) like the line; the waiting colour comes from the badge itself. */
const TAG_STATUS = { flex: 'none', fontWeight: 600, color: 'var(--ao-text-secondary)' } as const;
/** The 送文件夹 word, laid out as StatusBadge lays out a state. */
const TAG_ERRAND: CSSProperties = { ...TAG_STATUS, display: 'inline-flex', alignItems: 'center', gap: 3, whiteSpace: 'nowrap' };
const NOBODY: ReadonlySet<string> = new Set();
const NO_MARKS: ReadonlyMap<string, TagMark> = new Map();

/** Gap between the head point and the bottom of the tag (lifted high enough that badges clear hair/faces). */
const HEAD_GAP = 14;
/** Viewport size delta (CSS px) that counts as a layout/mode resize and resets stale hysteresis state. */
const RESIZE_RESET_THRESHOLD = 24;
/** Band kept free above a paid member's tag for the coin float (ui/CoinFloat.tsx sits in it). */
export const COIN_BAND = 32;
/** Fallback selectors for controls over the view when `getObstacles` is not provided. */
const OBSTACLES = '.o3d-toolbar, .o3d-inbox';
/** Maximum diameter (CSS px) of a minimal tag badge. */
const MINIMAL_MAX = 32;

interface Size {
  key: string;
  width: number;
  height: number;
  compactWidth: number;
  compactHeight: number;
  minimalWidth: number;
  minimalHeight: number;
  nameHeight: number;
}

/** Full, short and minimal sizes of a tag; measured again only when text changes (data-size-key) or fonts load. */
function measure(el: HTMLElement): Omit<Size, 'key'> {
  const prevSize = el.getAttribute('data-size');
  const wasCompact = el.hasAttribute('data-compact');

  el.setAttribute('data-size', 'full');
  el.removeAttribute('data-compact');
  const width = el.offsetWidth;
  const height = el.offsetHeight;
  const name = el.querySelector<HTMLElement>('.o3d-tag__name');
  const nameHeight = name ? Math.min(height, name.offsetTop + name.offsetHeight + 2) : height;

  el.setAttribute('data-size', 'short');
  el.setAttribute('data-compact', '');
  const compactWidth = el.offsetWidth;
  const compactHeight = el.offsetHeight;

  el.setAttribute('data-size', 'minimal');
  el.setAttribute('data-compact', '');
  const minimalWidth = Math.min(MINIMAL_MAX, el.offsetWidth || 30);
  const minimalHeight = Math.min(MINIMAL_MAX, el.offsetHeight || 30);

  if (prevSize !== null) el.setAttribute('data-size', prevSize);
  else el.removeAttribute('data-size');
  if (wasCompact) el.setAttribute('data-compact', '');
  else el.removeAttribute('data-compact');

  return { width, height, compactWidth, compactHeight, minimalWidth, minimalHeight, nameHeight };
}

function accessibleTagLabel(m: OfficeMember, profile: MemberProfile, mark: TagMark | undefined): string {
  const { name, tool } = nameWithTool(profile);
  const line = lineBesideStatus(m);
  return `${name}${tool ? `（${tool}）` : ''}${mark ? `，${mark.title}` : ''}，${memberStatus(m).label}${line ? `：${line}` : ''}`;
}

/** What a tag says, in every size; the stylesheet leaves out what does not fit. */
function TagFace({ member, profile, mark, errand }: { member: OfficeMember; profile: MemberProfile; mark?: TagMark; errand: boolean }) {
  const { name, tool } = nameWithTool(profile);
  const line = lineBesideStatus(member);
  return (
    <>
      <Avatar profile={profile} />
      {mark && <BadgeMark look={mark.badgeLook} color={mark.badgeColor} className="o3d-tag__badge" />}
      <span className="o3d-tag__text">
        <span className="o3d-tag__name">{name}{tool && <span className="o3d-card__tool"> · {tool}</span>}</span>
        {/* State as icon + word (same word as the card and the lists), then the line the person says.
            Short (data-size=short) keeps name + icon on one line; minimal (data-size=minimal) shows
            a <= 32px avatar + status icon badge. */}
        <span className="o3d-tag__row">
          {errand ? (
            <span className="o3d-tag__status text-ao-caption" style={TAG_ERRAND} data-status="handoff">
              <FolderOpen size={11} aria-hidden="true" style={{ flex: 'none' }} /><span className="o3d-status-word">{HANDOFF_TAG_LABEL}</span>
            </span>
          ) : (
            <StatusBadge member={member} className="o3d-tag__status text-ao-caption" size={11} style={TAG_STATUS} />
          )}
          {line && <span className="o3d-tag__line" data-wait={member.activity === 'waitingUser' || undefined}>{line}</span>}
        </span>
      </span>
    </>
  );
}

interface RaisedTagHandle {
  /** The member whose whole tag is shown, or null. */
  show: (id: string | null) => void;
  node: () => HTMLElement | null;
}

type RaisedTagProps = Pick<TagLayerProps, 'members' | 'marks' | 'carrying' | 'profiles' | 'connected' | 'selectedId' | 'focusedId' | 'impacted'> & {
  /** After every change of what is shown, before it is painted. */
  onShown: () => void;
};

/** The whole tag of the member under the pointer, over their own. It has its own state, so hovering renders nothing else. */
const RaisedTag = forwardRef<RaisedTagHandle, RaisedTagProps>(function RaisedTag(
  { members, marks, carrying, profiles, connected, selectedId, focusedId, impacted, onShown }, ref,
) {
  const [id, setId] = useState<string | null>(null);
  const node = useRef<HTMLDivElement>(null);
  useImperativeHandle(ref, () => ({ show: setId, node: () => node.current }), []);
  useLayoutEffect(onShown);
  const member = connected ? members.find(m => m.id === id) : undefined;
  const profile = member && profiles.get(member.id);
  if (!member || !profile) return null;
  return (
    <div
      ref={node}
      className="o3d-tag o3d-tag--raised"
      data-testid="desk-tag-raised"
      data-member={member.id}
      data-size="full"
      data-impacted={impacted.has(member.id) || undefined}
      data-selected={selectedId === member.id || undefined}
      data-focused={focusedId === member.id || undefined}
      data-hidden=""
    >
      <TagFace member={member} profile={profile} mark={marks?.get(member.id)} errand={!!carrying?.has(member.id)} />
    </div>
  );
});

const tagRect = (p: TagPlacement): Rect => ({ left: p.left, top: p.top, right: p.left + p.width, bottom: p.top + p.height });

export const TagLayer = forwardRef<TagLayerHandle, TagLayerProps>(function TagLayer(
  { members, marks = NO_MARKS, carrying = NOBODY, asleep = NOBODY, zones, profiles, connected, selectedId, shownId = null, focusedId, impacted, getObstacles, getRoomRect, rested = null, onOpen }, ref,
) {
  const bubbles = useBubbles(members, carrying, asleep);
  const carryKey = [...carrying].sort().join(',');
  const bubbleKey = `${bubbles.active.map(b => b.key).join(',')}|${bubbles.chips.map(c => `${c.memberId}:${c.mood}`).join(',')}`;
  const layer = useRef<HTMLDivElement>(null);
  const nodes = useRef(new Map<string, HTMLButtonElement>());
  const leaders = useRef(new Map<string, SVGLineElement>());
  const sizes = useRef(new Map<string, Size>());
  const bubbleNodes = useRef(new Map<string, HTMLDivElement>());
  const bubbleSizes = useRef(new Map<string, { key: string; width: number; height: number }>());
  const previous = useRef(new Map<string, PreviousTag>());
  const hoveredIdRef = useRef<string | null>(null);
  const raised = useRef<RaisedTagHandle>(null);
  /** What the last layout came to, for what is drawn around the tags. */
  const placed = useRef<{ placements: TagPlacement[]; view: { width: number; height: number }; obstacles: Rect[]; reserved?: ReadonlySet<string> } | null>(null);
  const stateRef = useRef({ members, selectedId, shownId, focusedId, getObstacles, getRoomRect, bubbles });
  useLayoutEffect(() => {
    stateRef.current = { members, selectedId, shownId, focusedId, getObstacles, getRoomRect, bubbles };
  });

  const last = useRef('');
  const lastInput = useRef('');
  const lastView = useRef({ width: 0, height: 0 });
  const lastCall = useRef<{ anchors: TagInput[]; view: { width: number; height: number }; reserved?: ReadonlySet<string> } | null>(null);

  /** The raised tag, the mood chips and the bubbles, around the tags as they were placed last. */
  const decorate = useCallback(() => {
    if (!placed.current) return;
    const { placements, view, obstacles, reserved } = placed.current;
    const curBubbles = stateRef.current.bubbles;
    // The whole tag of whoever is hovered, over their own: the chip and the bubble go with it.
    const raisedNode = raised.current?.node() ?? null;
    let raisedTag: TagPlacement | null = null;
    const shown = placements.map(p => {
      const own = nodes.current.get(p.id);
      if (!raisedNode || !p.visible || p.id !== hoveredIdRef.current || p.id !== raisedNode.dataset.member) {
        own?.removeAttribute('data-raised');
        return p;
      }
      raisedNode.style.minWidth = `${p.width}px`;
      raisedNode.style.minHeight = `${p.height}px`;
      const width = raisedNode.offsetWidth;
      const height = raisedNode.offsetHeight;
      const at = raisedPlace(p, { width, height }, { viewWidth: view.width, viewHeight: view.height, obstacles, down: reserved?.has(p.id) });
      raisedNode.style.transform = `translate3d(${at.left}px, ${at.top}px, 0)`;
      own?.setAttribute('data-raised', '');
      raisedTag = { ...p, ...at, width, height, size: 'full', compact: false };
      return raisedTag;
    });
    raisedNode?.toggleAttribute('data-hidden', !raisedTag);
    const tagById = new Map(shown.map(p => [p.id, p]));
    const chipObstacles: Rect[] = [];
    const shownNodes = new Set<string>();
    const standing: { id: string; el: HTMLElement; mood: (typeof curBubbles.chips)[number]['mood']; tag: TagPlacement; size: { width: number; height: number }; tags: Rect[]; moves: boolean }[] = [];

    for (const c of curBubbles.chips) {
      const id = `c:${c.memberId}:${c.mood}`;
      const el = bubbleNodes.current.get(id);
      if (!el) continue;
      const tag = tagById.get(c.memberId);
      if (!tag || !tag.visible) {
        el.setAttribute('data-hidden', '');
        continue;
      }
      let size = bubbleSizes.current.get(id);
      if (!size || size.key !== c.mood) {
        size = { key: c.mood, width: el.offsetWidth, height: el.offsetHeight };
        bubbleSizes.current.set(id, size);
      }
      if (size.width <= 0 || size.height <= 0) {
        el.setAttribute('data-hidden', '');
        continue;
      }
      // The raised tag lies over the others, and so does its chip.
      const tags = tag === raisedTag ? [] : shown.filter(p => p.visible && p !== tag).map(tagRect);
      standing.push({ id, el, mood: c.mood, tag, size, tags, moves: chipPlace(tag, size, tags, [], view).moved });
    }
    // Who keeps the corner first: a chip that has to move makes way for those, never the other way round.
    for (const { id, el, mood, tag, size, tags } of [...standing.filter(c => !c.moves), ...standing.filter(c => c.moves)]) {
      const { left: chipLeft, top: chipTop } = chipPlace(tag, size, tags, [...obstacles, ...chipObstacles], view);
      el.style.transform = `translate3d(${chipLeft}px, ${chipTop}px, 0)`;
      el.style.zIndex = tag === raisedTag ? '5' : ''; // on the corner of the raised tag, which lies over the other chips
      const sleeping = sleepingLabel(mood);
      if (sleeping) el.setAttribute('aria-label', sleeping);
      el.removeAttribute('data-hidden');
      shownNodes.add(id);
      chipObstacles.push({ left: chipLeft, top: chipTop, right: chipLeft + size.width, bottom: chipTop + size.height });
    }

    const boxes: BubbleBox[] = [];
    const bubbleMemberById = new Map<string, string>();
    for (const b of curBubbles.active) {
      const id = `b:${b.key}`;
      const el = bubbleNodes.current.get(id);
      if (!el) continue;
      const sizeKey = `${b.text}|${b.mood ?? ''}`;
      let size = bubbleSizes.current.get(id);
      if (!size || size.key !== sizeKey) {
        size = { key: sizeKey, width: el.offsetWidth, height: el.offsetHeight };
        bubbleSizes.current.set(id, size);
      }
      if (size.width > 0 && size.height > 0) {
        boxes.push({ id, memberId: b.memberId, width: size.width, height: size.height });
        bubbleMemberById.set(id, b.memberId);
      }
    }
    const coinBands = new Map<string, number>();
    if (reserved) {
      for (const id of reserved) coinBands.set(id, COIN_BAND);
    }
    const bubblePos = layoutBubbles(boxes, shown, {
      viewWidth: view.width,
      viewHeight: view.height,
      obstacles: chipObstacles.length > 0 ? [...obstacles, ...chipObstacles] : obstacles,
      coinBands,
    });
    for (const [id, el] of bubbleNodes.current) {
      if (shownNodes.has(id)) continue;
      const pos = bubblePos.get(id);
      const memberId = bubbleMemberById.get(id);
      const tag = memberId ? tagById.get(memberId) : undefined;
      if (pos && tag) {
        const anchorX = tag.left + tag.width / 2;
        el.style.transform = `translate3d(${pos.left}px, ${pos.top}px, 0)`;
        el.style.setProperty('--o3d-bubble-tail-x', `${Math.round(anchorX - pos.left)}px`);
        el.setAttribute('data-tier', String(pos.tier));
        el.removeAttribute('data-hidden');
      } else {
        el.setAttribute('data-hidden', '');
        el.removeAttribute('data-tier');
      }
    }
  }, []);

  const place = useCallback((anchors: TagInput[], view: { width: number; height: number }, reserved?: ReadonlySet<string>) => {
    lastCall.current = { anchors, view, reserved };
    if (
      lastView.current.width > 0
      && (Math.abs(view.width - lastView.current.width) > RESIZE_RESET_THRESHOLD
        || Math.abs(view.height - lastView.current.height) > RESIZE_RESET_THRESHOLD)
    ) {
      // Clear previous size locks on major viewport resizes (e.g. floating -> maximized) so the new
      // viewport never inherits stale minimal badges from a smaller window.
      previous.current.clear();
    }
    lastView.current = { width: view.width, height: view.height };
    const {
      members: curMembers,
      selectedId: curSelected,
      focusedId: curFocused,
      getObstacles: readObstacles,
      getRoomRect: readRoomRect,
      bubbles: curBubbles,
    } = stateRef.current;

    let obstacles: Rect[] = [];
    if (readObstacles) {
      obstacles = readObstacles();
    } else {
      const box = layer.current?.getBoundingClientRect();
      const root = layer.current?.parentElement;
      if (box && root) {
        const bar = root.querySelector<HTMLElement>('.o3d-toolbar');
        if (bar) {
          const r = bar.getBoundingClientRect();
          if (r.height > 0) obstacles.push({ left: 0, top: 0, right: Math.ceil(box.width), bottom: Math.ceil(r.bottom - box.top) });
        }
        const inbox = root.querySelector<HTMLElement>('.o3d-inbox');
        if (inbox) {
          const r = inbox.getBoundingClientRect();
          if (r.width > 0 && r.height > 0) {
            obstacles.push({
              left: Math.floor(r.left - box.left),
              top: Math.floor(r.top - box.top),
              right: Math.ceil(r.right - box.left),
              bottom: Math.ceil(r.bottom - box.top),
            });
          }
        }
      }
    }

    const figure = anchors.find(a => a.id === stateRef.current.shownId && a.visible);
    if (figure) obstacles = [...obstacles, figureRect(figure)];

    const memberById = new Map(curMembers.map(m => [m.id, m]));
    const priorityOf = (id: string): TagPriority => {
      if (id === curFocused) return TAG_PRIORITY.active;
      if (id === curSelected) return TAG_PRIORITY.selected;
      const m = memberById.get(id);
      if (m && (m.activity === 'waitingUser' || m.phase === 'failed')) return TAG_PRIORITY.waiting;
      return TAG_PRIORITY.normal;
    };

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
        ...a,
        y: a.y - HEAD_GAP,
        width: size.width,
        height: size.height,
        visible: a.visible && a.y > 0,
        compactWidth: size.compactWidth,
        compactHeight: size.compactHeight,
        minimalWidth: size.minimalWidth,
        minimalHeight: size.minimalHeight,
        nameHeight: size.nameHeight,
        reserveTop: reserved?.has(a.id) ? COIN_BAND : 0,
        priority: priorityOf(a.id),
      });
    }

    const roomRect = readRoomRect?.() ?? estimateRoomRect(view.width, view.height, obstacles);
    const activeBubbleKeys = curBubbles.active.map(b => b.key);
    const chipKeys = curBubbles.chips.map(c => `${c.memberId}:${c.mood}`);
    const input = JSON.stringify([
      Math.round(view.width),
      Math.round(view.height),
      obstacles,
      [roomRect.left, roomRect.top, roomRect.right, roomRect.bottom],
      curFocused,
      curSelected,
      sized.map(t => [t.id, Math.round(t.x), Math.round(t.y), t.visible, t.width, t.height, t.compactWidth, t.minimalWidth, t.reserveTop, t.priority]),
      activeBubbleKeys,
      chipKeys,
    ]);
    if (input === lastInput.current) return;
    lastInput.current = input;

    const viewKey = `${Math.round(view.width)}x${Math.round(view.height)}`;
    const placements = layoutTags(sized, {
      viewWidth: view.width,
      viewHeight: view.height,
      previous: previous.current,
      obstacles,
      roomRect,
    });
    const key = [
      placements
        .map(p => `${p.id}:${p.left}:${p.top}:${p.size}:${p.visible ? 1 : 0}:${p.layer}:${p.leader ? `${p.leader.x1},${p.leader.y1},${p.leader.x2},${p.leader.y2}` : ''}`)
        .join('|'),
      activeBubbleKeys.join(','),
      chipKeys.join(','),
      // Bubbles and chips keep clear of these as well, also when no tag has to move for them.
      viewKey,
      JSON.stringify(obstacles),
      [...(reserved ?? [])].join(','),
    ].join('#');
    if (key === last.current) return;
    last.current = key;

    for (const p of placements) {
      // Do not overwrite steady-state size with temporary focus expansion so leaving restores cleanly.
      const isTempActive = p.id === curFocused;
      if (!isTempActive) {
        previous.current.set(p.id, { lift: p.lift, shift: p.shift, compact: p.compact, size: p.size });
      }
      const el = nodes.current.get(p.id);
      if (el) {
        el.setAttribute('data-size', p.size);
        if (p.compact) el.setAttribute('data-compact', '');
        else el.removeAttribute('data-compact');
        el.style.zIndex = isTempActive ? '3' : p.layer ? '2' : '';
        el.style.transform = `translate3d(${p.left}px, ${p.top}px, 0)`;
        if (p.visible) el.removeAttribute('data-hidden');
        else el.setAttribute('data-hidden', '');
      }
      const line = leaders.current.get(p.id);
      if (line) {
        if (p.visible && p.leader) {
          line.setAttribute('x1', String(p.leader.x1));
          line.setAttribute('y1', String(p.leader.y1));
          line.setAttribute('x2', String(p.leader.x2));
          line.setAttribute('y2', String(p.leader.y2));
          line.setAttribute('visibility', 'visible');
        } else {
          line.setAttribute('visibility', 'hidden');
        }
      }
    }

    placed.current = { placements, view, obstacles, reserved };
    decorate();
    // The size all this was placed for: after a resize the tags follow with the next frame (scripts/verify-office3d-bubbles.py).
    layer.current?.setAttribute('data-view', viewKey);
  }, [decorate]);

  const triggerRelayout = useCallback(() => {
    const call = lastCall.current;
    lastInput.current = '';
    last.current = '';
    if (call) place(call.anchors, call.view, call.reserved);
  }, [place]);

  useImperativeHandle(ref, () => ({ place }), [place]);

  // Re-layout when selection, keyboard focus, member statuses or bubbles change even if the 3D scene draws no new frame.
  useEffect(() => {
    triggerRelayout();
  }, [members, selectedId, shownId, focusedId, bubbleKey, carryKey, triggerRelayout]);

  // Where a tag was is worth keeping only in the picture it was in. Once the camera rests they are laid out as if for the first
  // time: the same view has its tags in the same places, however the camera came there. Forgotten again afterwards, as with
  // reduced motion the camera says so before the picture is drawn from its new place.
  useEffect(() => {
    if (!rested) return;
    previous.current.clear();
    triggerRelayout();
    previous.current.clear();
  }, [rested, triggerRelayout]);

  // The toolbar wrapping to a second row, the strip growing, fonts arriving: lay out again with the last anchors.
  useEffect(() => {
    const root = layer.current?.parentElement;
    if (!root) return;
    const fonts = typeof document !== 'undefined' ? document.fonts : undefined;
    const onFonts = () => { sizes.current.clear(); bubbleSizes.current.clear(); triggerRelayout(); };
    fonts?.addEventListener?.('loadingdone', onFonts);
    if (typeof ResizeObserver === 'undefined') return () => fonts?.removeEventListener?.('loadingdone', onFonts);
    const observer = new ResizeObserver(triggerRelayout);
    const watch = () => {
      observer.disconnect();
      for (const el of root.querySelectorAll<HTMLElement>(OBSTACLES)) observer.observe(el);
    };
    watch();
    const children = new MutationObserver(() => { watch(); triggerRelayout(); });
    children.observe(root, { childList: true });
    const bar = root.querySelector('.o3d-toolbar');
    if (bar) children.observe(bar, { childList: true });
    return () => {
      observer.disconnect();
      children.disconnect();
      fonts?.removeEventListener?.('loadingdone', onFonts);
    };
  }, [triggerRelayout]);

  const setHovered = useCallback((id: string | null) => {
    if (hoveredIdRef.current === id) return;
    hoveredIdRef.current = id;
    raised.current?.show(id);
  }, []);

  const registerBubble = useCallback((id: string, el: HTMLDivElement | null) => {
    if (el) bubbleNodes.current.set(id, el);
    else {
      bubbleNodes.current.delete(id);
      bubbleSizes.current.delete(id);
    }
  }, []);

  return (
    <div className="o3d-tags" aria-hidden="true" ref={layer}>
      <svg className="o3d-tag-leaders" aria-hidden="true">
        {members.map(m => (
          <line
            key={m.id}
            ref={el => {
              if (el) leaders.current.set(m.id, el);
              else leaders.current.delete(m.id);
            }}
            visibility="hidden"
          />
        ))}
      </svg>
      {members.map(m => {
        const profile = profiles.get(m.id);
        if (!profile) return null;
        const { name, tool } = nameWithTool(profile);
        const line = lineBesideStatus(m);
        const errand = carrying.has(m.id);
        const mark = marks.get(m.id);
        const brandColor = getCliTheme(profile.avatar.brand, profile.avatar.kind).brandColor;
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
            aria-label={accessibleTagLabel(m, profile, mark)}
            data-testid="desk-tag"
            data-member={m.id}
            data-desk-action={m.action?.type}
            data-status={m.phase ?? m.activity}
            data-zone={zones?.get(m.id)}
            data-impacted={impacted.has(m.id) || undefined}
            data-selected={selectedId === m.id || undefined}
            data-focused={focusedId === m.id || undefined}
            data-errand={errand ? 'handoff' : undefined}
            data-size-key={`${mark ? 1 : 0}|${name}|${tool ?? ''}|${errand ? HANDOFF_TAG_LABEL : memberStatus(m).label}|${line ?? ''}`}
            data-hidden=""
            disabled={!connected}
            className="o3d-tag"
            style={{ '--o3d-brand': brandColor } as CSSProperties}
            onMouseEnter={() => setHovered(m.id)}
            onMouseLeave={() => setHovered(null)}
            onClick={() => onOpen(m.id)}
          >
            <TagFace member={m} profile={profile} mark={mark} errand={errand} />
          </button>
        );
      })}
      <Bubbles active={bubbles.active} chips={bubbles.chips} register={registerBubble} />
      <RaisedTag
        ref={raised}
        members={members}
        marks={marks}
        carrying={carrying}
        profiles={profiles}
        connected={connected}
        selectedId={selectedId}
        focusedId={focusedId}
        impacted={impacted}
        onShown={decorate}
      />
    </div>
  );
});
