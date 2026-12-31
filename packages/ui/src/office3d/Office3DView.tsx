// The 3D view: one office where every member is a person. Loaded lazily by FloatingWorkspaceWindow.
// The scene (three.js through React Three Fiber) is a separate chunk again, so the DOM part — names,
// card, lists — appears first and stays usable when WebGL is not.
import { Suspense, lazy, useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { LayoutGrid, LocateFixed, Shirt, ShoppingBag } from 'lucide-react';
import { getCliTheme } from '../utils/cliTheme';
import { useOfficeStore } from '../store/useOfficeStore';
import { asleepInPicture } from './scene/acts.ts';
import { ZONE_IDS, createOfficePlanner, zoneBounds, type ZoneId } from './logic/officePlan.ts';
import { keyIsForSomethingElse, shortcutFor, zoneLockedNote, type ShortcutAction } from './logic/shortcuts.ts';
import { levelOverride, officeWorldOf } from './logic/officeWorld.ts';
import { facilitiesOverride } from './logic/facilities.ts';
import { habitOf } from './logic/habits.ts';
import { deskSeat } from './logic/layout.ts';
import { loopsNow } from './logic/routine.ts';
import {
  TOOLBAR_COMPACT_ACTIONS_WIDTH,
  TOOLBAR_DEFAULT_METRICS,
  activeCameraZone,
  shownZoneLabels,
  toolbarLayout,
  toolbarTopOffset,
  zoneButtonAriaLabel,
  zoneButtonLabel,
  zoneButtonShown,
  zoneDisabledTip,
  zoneDisabledTipId,
  zoneGroupWidth,
} from './scene/sceneContext.ts';
import { lightAt, skyAt } from './logic/lighting.ts';
import { decorLight, decorOverride, officeDecorOf } from './logic/decor.ts';
import { activePieces, drawnModel } from './logic/furniture.ts';
import { roomForWheels } from './logic/wheelRoom.ts';
import { isHalted, memberZoneOf, screenToneFor, type OfficeMember } from './logic/members.ts';
import { BENCH_CHANGE_EVENT, benchOverride, demoTeam, teamOverride } from './logic/demoTeam.ts';
import { cheaperQuality, dearerQuality, initialQuality, isSimplest, nextQuality, qualityOverride, type Quality } from './logic/quality.ts';
import type { Rect, TagInput } from './logic/tags.ts';
import { useOfficeData } from './hooks/useOfficeData';
import { useOfficePositions } from './hooks/useOfficePositions';
import { rereadDemoLooks, setLookPreview, useAids, useDeskGear, useMemberProfiles, useTryingGear, useWheeled } from './hooks/useMemberProfile';
import { usePets } from './hooks/usePets';
import { usePetTour, type PetTour } from './hooks/usePetTour.ts';
import { petLovers, petLoversOverride } from './logic/petLovers.ts';
import { PET_REGISTRY, petsMayMove } from './logic/pets.ts';
import { strokePet } from './logic/petStroke.ts';
import { PetKeys, type PetKeysHandle } from './ui/PetKeys';
import type { PetAnchor, PetsProps } from './scene/Pets';
import { dressingLook, useCameraOrder, useCameraOrders } from './hooks/useCameraOrders.ts';
import { useRoomDecor } from './hooks/useRoomDecor';
import { useWorldLooks } from './hooks/useWorldLooks';
import { useArrangement } from './hooks/useArrangement';
import { useLocalMinutes, useReducedMotion, useVisible } from './hooks/useEnvironment';
import type { DeskView } from './scene/Room';
import type { ScenePerson } from './scene/OfficeCanvas';
import type { CameraReport } from './scene/CameraRig';
import { TagLayer, type TagLayerHandle } from './ui/TagLayer';
import { MemberCard } from './ui/MemberCard';
import { EMPTY_OFFICE_TEXT, FallbackList, KeyboardList, StatusAnnouncer } from './ui/Lists';
import { ArrangePanel } from './ui/ArrangePanel';
import { DeskInbox } from './ui/DeskInbox';
import { useProfileEditor, useWorldMemberNames } from '../components/world/memberProfileEntry.ts';
import { SceneErrorBoundary } from './ui/ErrorBoundary';
import { ShortcutHelp } from './ui/ShortcutHelp';
// Shop and wardrobe (block B15).
import { WardrobePanel } from './ui/WardrobePanel';
import { OutfitNotice } from './ui/OutfitNotice';
import { dressingWork, type DressingWork } from './logic/wardrobe.ts';
import { ShopPanel } from '../components/world/ShopPanel';
import { closeShop, openShop, tellEquipFailure, useShopEntry, useShopHost } from '../components/world/shopEntry.ts';
import { ROOM_BESIDE_WIDE, SHOP_WIDE } from '../components/world/shopFilter.ts';
import { useWorldStore } from '../world/store.ts';
import { useCompanyFurniture } from './hooks/useCompanyFurniture';
import { useLayoutUpkeep } from './hooks/useLayoutUpkeep';
import { LayoutNotice } from './ui/LayoutNotice';
import { usePlaceCamera, usePlacePreview } from './hooks/usePlacePreview';
import { useCelebration } from './hooks/useCelebration';
import { useWidth } from './hooks/useWidth';
import { useIdleMotion } from './hooks/useIdleMotion';
import { usePetsOut } from './hooks/usePetsOut.ts';
import { CoinFloat, type CoinFloatHandle } from './ui/CoinFloat';
import { OfficeSounds } from './sound/OfficeSounds';
import './office3d.css';

/** Width the card and the arrange panel cover on the right (300 px wide + 12 px margin + a little air). */
const PANEL_INSET = 324;
/** The shop and the wardrobe are 360 wide; below WIDE_MIN view width they cover the room instead (design 6.8). */
const WIDE_INSET = 384;
const WIDE_MIN = 900;
/** The same for the shop spread out. The camera leaves a panel at most half of the view, and stays over the room: only in a
 * view a little over twice as wide is a pet beside the wide shop, words and all, wherever it stands (viewWiring.test.ts). */
const SPREAD_INSET = SHOP_WIDE + 24;
const SEE_BESIDE_SPREAD = 2 * SPREAD_INSET + 72;

/** Too narrow a view for the shop and what it leads to: the shop closes or draws back. Says which; null: there is room for both. */
function shopMakesRoom(viewWidth: number): 'closed' | 'narrow' | null {
  if (viewWidth < WIDE_MIN) {
    closeShop();
    return 'closed';
  }
  if (!useShopEntry.getState().wide || viewWidth >= SEE_BESIDE_SPREAD) return null;
  useShopEntry.setState({ wide: false });
  return 'narrow';
}

const NOBODY: ReadonlySet<string> = new Set();

const OfficeCanvas = lazy(() => import('./scene/OfficeCanvas'));

type Broken = null | 'unsupported' | 'lost' | 'error';

const BROKEN_NOTE: Record<Exclude<Broken, null>, string> = {
  unsupported: '这台电脑现在画不出 3D 办公室，先用列表看大家在做什么。',
  lost: '3D 画面断开了，先用列表看大家在做什么。',
  error: '3D 办公室出了点问题，先用列表看大家在做什么。',
};

function webglAvailable(): boolean {
  try {
    const c = document.createElement('canvas');
    return !!(c.getContext('webgl2') || c.getContext('webgl'));
  } catch {
    return false;
  }
}

export interface Office3DViewProps {
  /** Opens the profile editor of a member. Without it the card has no 「改资料」 button. */
  onEditProfile?: (memberId: string, tab?: 'form' | 'growth') => void;
}

export function Office3DView({ onEditProfile }: Office3DViewProps = {}) {
  // Looks (character, clothes, headwear, glasses, desk ornament) follow the world profiles (B12b).
  useWorldLooks();
  const data = useOfficeData();
  const { signals, connected, impacted } = data;
  // Test-only: a stand-in team of another size, set by the screenshot driver before the view opens.
  const [demoSize] = useState(() => teamOverride(typeof window === 'undefined' ? undefined : window));
  const demo = useMemo(() => (demoSize === null ? null : demoTeam(demoSize)), [demoSize]);
  const members = demo ?? data.members;
  const demoNames = useMemo(() => (demo ? new Map(demo.map(m => [m.id, m.toolName])) : undefined), [demo]);
  const setViewMode = useOfficeStore(s => s.setViewMode);
  const dark = useOfficeStore(s => s.resolvedTheme) === 'dark';
  const ids = useMemo(() => members.map(m => m.id), [members]);
  // World display names on the name tags, card and lists (design 6.1); the editor behind 「改资料」 (B12).
  const profiles = useWorldMemberNames(useMemberProfiles(ids, demoNames));
  const arrangement = useArrangement();
  const minutes = useLocalMinutes();
  const reducedMotion = useReducedMotion();
  const rootRef = useRef<HTMLDivElement>(null);
  const visible = useVisible(rootRef);
  const tagsRef = useRef<TagLayerHandle>(null);
  const petKeysRef = useRef<PetKeysHandle>(null);
  const petAnchorsRef = useRef<readonly PetAnchor[]>([]);
  const petTourRef = useRef<PetTour | null>(null);
  const roomBoundsReaderRef = useRef<(() => Rect | null) | null>(null);
  const coinsRef = useRef<CoinFloatHandle>(null); // payday coins over heads (B16)
  const openerRef = useRef<HTMLElement | null>(null);

  const [broken, setBroken] = useState<Broken>(() => (webglAvailable() ? null : 'unsupported'));
  const [sceneKey, setSceneKey] = useState(0);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [focusedId, setFocusedId] = useState<string | null>(null);
  const [arranging, setArranging] = useState(false);
  const [pokes, setPokes] = useState(0);
  // Everything that sends the camera somewhere goes through this: whoever asked last has it.
  const cameraOrders = useCameraOrders();
  const { turns, command: cameraCommand, resetToken, moveCamera, goHome, lookAt } = cameraOrders;
  // Shop and wardrobe (B15): only with a ready world; at most one panel at a time.
  const worldReady = useWorldStore(s => s.status === 'ready');
  const shopOpen = useShopEntry(s => s.shopOpen) && worldReady;
  const tryMember = useShopEntry(s => (s.shopOpen ? s.tryMember : null));
  const [arrangePage, setArrangePage] = useState<'furniture' | 'decor'>('furniture');
  const shopWide = useShopEntry(s => s.shopOpen && s.wide);
  const shopSeq = useShopEntry(s => s.seq);
  const [wardrobeId, setWardrobeId] = useState<string | null>(null);
  const shopBtnRef = useRef<HTMLButtonElement>(null);
  const wardrobeBtnRef = useRef<HTMLButtonElement>(null);
  const viewWidth = useWidth(rootRef);
  // Panels and the card open below the toolbar, however many rows it wraps to (a narrow view has two):
  // --o3d-top on the view is the toolbar's bottom edge plus a gap (office3d.css).
  const toolbarRef = useRef<HTMLDivElement>(null);
  const [toolbarBottom, setToolbarBottom] = useState(0);
  useEffect(() => {
    const root = rootRef.current;
    const bar = toolbarRef.current;
    if (!root || !bar || typeof ResizeObserver === 'undefined') return;
    const sync = () => root.style.setProperty('--o3d-top', `${toolbarTopOffset(bar.offsetTop, bar.offsetHeight)}px`);
    sync();
    // The camera frames the room below the toolbar (CameraRig insetTop). A ResizeObserver reports once on observe().
    const observer = new ResizeObserver(() => {
      sync();
      setToolbarBottom(toolbarTopOffset(bar.offsetTop, bar.offsetHeight));
    });
    observer.observe(bar);
    return () => observer.disconnect();
  }, []);
  // The quality this device begins with, and the one it is at.
  const [best, setBest] = useState<Quality>(() => qualityOverride(window, window.devicePixelRatio || 1) ?? initialQuality({
    devicePixelRatio: window.devicePixelRatio || 1,
    hardwareConcurrency: navigator.hardwareConcurrency,
  }));
  const [quality, setQuality] = useState(best);
  const lively = !isSimplest(quality);

  // The office grows with the room expansions the treasury bought (logic/officeWorld.ts); the screenshot
  // driver may fix the level with window.__AO_OFFICE3D_LEVEL__. Seats follow positions (logic/positions.ts).
  const [levelSwitch] = useState(() => levelOverride(typeof window === 'undefined' ? undefined : window));
  const worldStatus = useWorldStore(s => s.status);
  const inventory = useWorldStore(s => s.inventory);
  const officeWorld = useMemo(
    () => (levelSwitch !== null ? { level: levelSwitch, facilities: facilitiesOverride(window) } : officeWorldOf(worldStatus, inventory)),
    [levelSwitch, worldStatus, inventory],
  );
  const [planner] = useState(() => createOfficePlanner<OfficeMember>(memberZoneOf));
  const { seats, positions } = useOfficePositions();
  const layout = useMemo(() => planner(officeWorld, members, seats), [planner, officeWorld, members, seats]);
  const shown = useMemo(() => members.filter(m => layout.spots.has(m.id)), [members, layout]);

  const furniture = useCompanyFurniture(arrangement.placements, layout.plan);
  const upkeep = useLayoutUpkeep(arrangement, furniture.rows, layout.plan);
  const standing = useMemo(() => [...activePieces(arrangement.pieces, layout.plan)
    .map(p => ({ id: p.piece.id, model: drawnModel(p.piece.model), at: p.at, scale: p.piece.scale })), ...furniture.pieces], [arrangement.pieces, layout.plan, furniture.pieces]);
  // 「看看摆哪」 in the shop: the piece where it would stand, in the picture only. Nobody in a wheelchair makes room for a look.
  const { spot: placing, turn: placeTurn, control: placeControl } = usePlacePreview(arrangement, furniture.rows, layout.plan, turns);
  const pieces = useMemo(() => (placing ? [...standing, ...placing.pieces] : standing), [standing, placing]);
  const floorThings = useMemo(() => standing.filter(p => p.at.y < 0.05).map(p => ({ x: p.at.x, z: p.at.z })), [standing]);

  const seated = useMemo<ScenePerson[]>(() => shown.flatMap(m => {
    const profile = profiles.get(m.id);
    const spot = layout.spots.get(m.id);
    return profile && spot ? [{ id: m.id, model: profile.characterModel, spot, working: m.activity === 'working' && spot.kind === 'desk', ...(isHalted(m.activity) ? { halted: true } : {}), ...(m.activity === 'offline' ? { away: true } : {}) }] : [];
  }), [shown, profiles, layout]);
  // Wheelchairs need more floor than the plan gives somebody standing or on the sofa (logic/wheelRoom.ts).
  const wheeled = useWheeled(ids);
  const aids = useAids(ids);
  const wheels = useMemo(() => roomForWheels(seated, wheeled, layout.plan, floorThings), [seated, wheeled, layout.plan, floorThings]);
  // Their seat is their own: no small gesture takes them off it, and no chair rolls back for them.
  const people = useMemo(() => (wheeled.size > 0 ? seated.map(p => (wheeled.has(p.id) ? { ...p, spot: wheels.spots.get(p.id) ?? p.spot, seatFixed: true } : p)) : seated), [seated, wheeled, wheels]);
  const takenKey = JSON.stringify(wheels.taken);
  const taken = useMemo(() => JSON.parse(takenKey) as Array<{ x: number; z: number }>, [takenKey]);

  // The little habit of each member (block U8): from their profile, otherwise fixed by the id.
  const worldMembers = useWorldStore(s => s.members);
  const habits = useMemo(() => new Map(shown.map(m => [m.id, habitOf(m.id, demo ? null : worldMembers[m.id]?.habit)])), [shown, worldMembers, demo]);
  const ownDesks = useMemo(() => new Map(layout.desks.map(d => [d.memberId, deskSeat(d, layout.plan)])), [layout]);

  // Idle walks of resting people (B5); off with reduced motion, a hidden view or the lowest quality step.
  const petsOut = usePetsOut();
  const { people: scenePeople, doorOpen, chairsBack } = useIdleMotion(people, members, layout.plan, {
    enabled: !reducedMotion && visible && lively, habits, desks: ownDesks, pets: petsOut, aids,
  });
  // The looping ones (running, playing, nodding along, the swing) count as a change when they begin.
  const loops = loopsNow(scenePeople, layout.plan);
  // Who carries a folder over now (block WU6b): their name tag says so instead of 歇着, without the lunch Zz.
  const carrying = useMemo(() => new Set(scenePeople.filter(p => p.carrying).map(p => p.id)), [scenePeople]);

  // Who is asleep in the picture: the Zz over the name tag is theirs alone. The scene says who of them is up right now.
  const [stirring, setStirring] = useState<ReadonlySet<string>>(NOBODY);

  const desks = useMemo<DeskView[]>(() => layout.desks.map(d => {
    const m = members.find(x => x.id === d.memberId);
    const profile = profiles.get(d.memberId);
    return {
      ...d,
      ownSeat: wheeled.has(d.memberId),
      chairBack: chairsBack.includes(d.memberId),
      screen: m ? screenToneFor(m) : 'off',
      color: getCliTheme(`${d.memberId} ${profile?.toolName ?? ''}`).brandColor,
    };
  }), [layout, members, profiles, chairsBack, wheeled]);

  // The members' own chairs, screens and desks (block U12c); the office's own for everybody when the picture is slow.
  const ownGear = useDeskGear();
  const gear = lively ? ownGear : undefined;
  // The company's pets (block U9): lying in their baskets with reduced motion or at the lowest quality step.
  const petsMove = petsMayMove({ reducedMotion, visible, lively });
  const petFriends = useMemo(() => petLoversOverride(window) ?? petLovers(ids, habits), [ids, habits]);
  const petsNow = usePets(layout.plan, furniture.rows, scenePeople, petsMove, petFriends);
  const [hoveredPet, setHoveredPet] = useState<string | null>(null);
  const pets = useMemo<PetsProps | undefined>(() => (petsNow.pets.length === 0 ? undefined : {
    ...petsNow, people: scenePeople, lovers: petFriends, still: !petsMove, onHover: setHoveredPet,
    onAnchors: list => {
      petAnchorsRef.current = list;
      petKeysRef.current?.place(list);
      petTourRef.current?.look(list, !petsMove);
    },
  }), [petsNow, petsMove, scenePeople, petFriends]);
  // What is put up in the room: the kernel's choice (hooks/useRoomDecor.ts); the screenshot driver may set
  // window.__AO_OFFICE3D_DECOR__ instead.
  const roomDecor = useRoomDecor();
  const [decorChoice, setDecorChoice] = useState(() => decorOverride(typeof window === 'undefined' ? undefined : window));
  const decor = useMemo(() => officeDecorOf(decorChoice ?? roomDecor), [decorChoice, roomDecor]);
  useEffect(() => {
    if (!benchOverride(window) && !qualityOverride(window, 1)) return;
    const reread = () => {
      setDecorChoice(decorOverride(window));
      rereadDemoLooks();
      setQuality(q => qualityOverride(window, window.devicePixelRatio || 1) ?? q);
    };
    window.addEventListener(BENCH_CHANGE_EVENT, reread);
    return () => window.removeEventListener(BENCH_CHANGE_EVENT, reread);
  }, []);
  const lightingMode = arrangement.config.lightingMode;
  const light = useMemo(() => decorLight(lightAt(minutes, lightingMode, dark ? 'dark' : 'light'), lightingMode, decor.light), [minutes, lightingMode, dark, decor]);
  const sky = useMemo(() => skyAt(minutes), [minutes]);
  const arrangeNow = useCallback(() => { lookAt(''); setSelectedId(null); closeShop(); setWardrobeId(null); setArrangePage('furniture'); setArranging(true); }, [lookAt]);
  const waitingCount = members.filter(m => m.activity === 'waitingUser').length;

  // Any change of what people do, of the room or a touch of the user: the loops run a little faster for a while (logic/framePace.ts).
  const activityToken = [
    members.map(m => `${m.id}:${m.activity}:${m.phase ?? ''}:${m.line ?? ''}`).join('|'),
    pieces.map(p => `${p.id}@${p.at.x},${p.at.z}`).join('|'),
    light.phase, pokes, loops,
  ].join('#');

  // A member that left the office closes its card.
  const selected = selectedId ? members.find(m => m.id === selectedId) : undefined;
  // 「改资料」 only for a member with a world profile (not the stand-in team), like the roster and the rail.
  const editProfile = useProfileEditor(selected?.id);
  const openId = selected ? selected.id : null;

  const openCard = useCallback((id: string, opener?: HTMLElement) => {
    openerRef.current = opener ?? (document.activeElement instanceof HTMLElement ? document.activeElement : null);
    lookAt(`card ${id}`);
    setArranging(false);
    closeShop();
    setWardrobeId(null);
    setSelectedId(id);
  }, [lookAt]);

  const closeCard = useCallback(() => {
    lookAt('');
    setSelectedId(null);
    const opener = openerRef.current;
    openerRef.current = null;
    if (opener && opener.isConnected) opener.focus({ preventScroll: true });
    else rootRef.current?.querySelector<HTMLElement>('[data-testid="office3d-member-key"]')?.focus({ preventScroll: true });
  }, [lookAt]);

  // Like the shop: only with a ready world (a world that becomes unavailable closes it, review fix 9).
  const wardrobeMember = worldReady && wardrobeId && shown.some(m => m.id === wardrobeId) ? wardrobeId : null;
  // Who comes to the mirror: whoever tries on or changes clothes. A chair, screens or a desk are seen where they stand.
  const [gearPage, setGearPage] = useState(false);
  const tryingGear = useTryingGear(wardrobeMember ?? tryMember);
  const mirrorId = tryingGear || (wardrobeMember && gearPage) ? null : wardrobeMember ?? tryMember;
  const cameraOrder = useCameraOrder(cameraOrders, openId ? `card ${openId}` : wardrobeMember ? dressingLook('wardrobe', wardrobeMember, !mirrorId) : tryMember ? dressingLook('try', tryMember, !mirrorId) : '');
  // Whoever tries something on stands there awake.
  const asleep = useMemo(() => new Set(scenePeople.filter(p => p.id !== mirrorId && asleepInPicture(p, p.spot.pose, stirring.has(p.id))).map(p => p.id)), [scenePeople, stirring, mirrorId]);
  // Work that comes in while they are being dressed is said in the panel; they go back to it when it closes.
  const [dressing, setDressing] = useState<DressingWork>({ memberId: null, working: false, came: false });
  const dressingNow = dressingWork(dressing, wardrobeMember, members.some(m => m.id === wardrobeMember && m.activity === 'working'));
  if (dressingNow !== dressing) setDressing(dressingNow);
  const [outfitNote, setOutfitNote] = useState('');
  const equipFailure = useShopEntry(s => s.equipFailure);
  const showWardrobe = useCallback((id: string | null) => {
    lookAt(id ? dressingLook('wardrobe', id, gearPage) : '');
    setWardrobeId(id);
  }, [lookAt, gearPage]);
  const openWardrobe = useCallback((id: string | null) => {
    setOutfitNote('');
    setSelectedId(null);
    setArranging(false);
    // What the shop had tried on is over now, not only when it is gone: a chair among it would keep them at the desk until then.
    if (useShopEntry.getState().shopOpen) setLookPreview(null);
    closeShop();
    showWardrobe(id);
  }, [setOutfitNote, showWardrobe]);
  // Each request for the shop (toolbar, wallet popover, a panel's link) closes the other panels: from then on nobody is looked at.
  useEffect(() => useShopEntry.subscribe((now, before) => { if (now.seq !== before.seq) lookAt(''); }), [lookAt]);
  const [shopSeen, setShopSeen] = useState(shopSeq);
  if (shopOpen && shopSeen !== shopSeq) {
    setShopSeen(shopSeq);
    setSelectedId(null);
    setArranging(false);
    setWardrobeId(null);
  }
  useShopHost();
  const sidePanel = shopOpen || !!wardrobeMember;

  const onAnchors = useCallback((anchors: TagInput[], view: { width: number; height: number }) => {
    // Tags first (paid members keep a band free above their tag), then the coins into those bands.
    tagsRef.current?.place(anchors, view, coinsRef.current?.members());
    coinsRef.current?.place(anchors);
  }, []);

  const getRoomRect = useCallback((): Rect | null => roomBoundsReaderRef.current?.() ?? null, []);

  const getTagObstacles = useCallback((): Rect[] => {
    const root = rootRef.current;
    if (!root) return [];
    const box = root.getBoundingClientRect();
    if (box.width === 0 || box.height === 0) return [];
    const out: Rect[] = [];
    const bar = toolbarRef.current;
    if (bar) {
      const r = bar.getBoundingClientRect();
      if (r.height > 0) {
        out.push({ left: 0, top: 0, right: Math.ceil(box.width), bottom: Math.ceil(r.bottom - box.top) });
      }
    }
    const inbox = root.querySelector<HTMLElement>('.o3d-inbox');
    if (inbox) {
      const r = inbox.getBoundingClientRect();
      if (r.width > 0 && r.height > 0) {
        out.push({
          left: Math.floor(r.left - box.left),
          top: Math.floor(r.top - box.top),
          right: Math.ceil(r.right - box.left),
          bottom: Math.ceil(r.bottom - box.top),
        });
      }
    }
    for (const a of petAnchorsRef.current) if (a.keepClear) out.push(a.keepClear);
    return out;
  }, []);

  const onRenderer = useCallback(({ software }: { software: boolean }) => {
    if (!software || qualityOverride(window, 1)) return;
    const soft = initialQuality({ devicePixelRatio: window.devicePixelRatio || 1, softwareRenderer: true });
    setBest(soft);
    setQuality(q => (q.level >= soft.level ? q : soft));
  }, []);

  const onFrameTiming = useCallback((ms: number) => {
    if (!qualityOverride(window, 1)) setQuality(q => nextQuality(q, ms, window.devicePixelRatio || 1));
  }, []);

  const onTooDear = useCallback(() => {
    if (!qualityOverride(window, 1)) setQuality(q => cheaperQuality(q, window.devicePixelRatio || 1));
  }, []);
  const onCheap = useCallback(() => {
    if (!qualityOverride(window, 1)) setQuality(q => dearerQuality(q, best, window.devicePixelRatio || 1));
  }, [best]);

  const onContextLost = useCallback(() => setBroken('lost'), []);
  const retry = useCallback(() => {
    setBroken(webglAvailable() ? null : 'unsupported');
    setSceneKey(k => k + 1);
  }, []);

  // ---- Camera keys, zone buttons and the 「?」 help (logic/shortcuts.ts, logic/cameraControl.ts) ----
  const [cameraReport, setCameraReport] = useState<CameraReport | null>(null);
  const [cameraNote, setCameraNote] = useState('');
  /** What the shop did so that 「去看看」 has something to show, and for which pet; said until it is undone or the camera goes elsewhere. */
  const [shopGaveWay, setShopGaveWay] = useState<{ how: 'closed' | 'narrow'; pet: string } | null>(null);
  const [helpOpen, setHelpOpen] = useState(false);
  const helpOpenerRef = useRef<HTMLElement | null>(null);
  const helpButtonRef = useRef<HTMLButtonElement>(null);
  const lockedZones = useMemo(() => new Set(ZONE_IDS.filter(z => !layout.plan.zones[z])), [layout.plan]);
  const activeZone = activeCameraZone(cameraReport?.focus, lockedZones);

  /** Returns the number it was asked for with; null: there is no such zone yet. */
  const goToZone = useCallback((zone: ZoneId) => {
    const bounds = zoneBounds(layout.plan, zone);
    if (!bounds) {
      setCameraNote(zoneLockedNote(zone));
      return null;
    }
    setCameraNote('');
    setShopGaveWay(null);
    return moveCamera({ kind: 'zone', zone, bounds });
  }, [layout.plan, moveCamera]);

  const petTour = usePetTour({ turns, moveCamera });
  useEffect(() => { petTourRef.current = petTour; }, [petTour]);
  // 「去看看」 in the shop: the camera goes to a pet that is out today, and it is glad to see somebody.
  const seePet = useMemo(() => {
    const find = (assetKey: string) => petsNow.pets.find(p => PET_REGISTRY[p.kind].key === assetKey);
    return {
      can: (assetKey: string) => !broken && !!find(assetKey),
      go: (assetKey: string) => {
        const pet = find(assetKey);
        // As the last picture has it; its goal when there was none yet.
        const at = pet && (petAnchorsRef.current.find(a => a.id === pet.id)?.place ?? petsNow.goals.get(pet.id));
        if (!pet || !at) return;
        const how = shopMakesRoom(rootRef.current?.clientWidth ?? 0);
        if (how === 'closed') lookAt('');
        setCameraNote('');
        setShopGaveWay(how && { how, pet: PET_REGISTRY[pet.kind].label });
        petTour.go(pet.id, at);
        window.setTimeout(() => strokePet(pet.id), reducedMotion ? 0 : 900);
      },
    };
  }, [petsNow, broken, petTour, reducedMotion, lookAt]);

  // Milestones: jump, confetti, a short visit to a new part of the office (block U17).
  usePlaceCamera(placing, {
    root: rootRef, plan: layout.plan, report: cameraReport, command: cameraCommand, resetToken, turns, asked: placeTurn, taken: !!(openId ?? wardrobeMember ?? tryMember), moveCamera, goToZone, goHome,
  });
  const { party, partyOver } = useCelebration({
    live: visible && !broken, reducedMotion, confetti: lively, peopleIds: scenePeople.map(p => p.id), places: scenePeople.map(p => p.spot), plan: layout.plan, focus: cameraReport?.focus,
    touches: pokes + resetToken, commandSeq: cameraCommand?.seq ?? 0, turns, goToZone, goHome,
  });
  const confetti = useMemo(() => {
    const area = party && !reducedMotion && lively ? party.crowd ?? zoneBounds(layout.plan, party.zone) ?? zoneBounds(layout.plan, 'desks') : null;
    return party && area ? { seed: party.seed, area } : null;
  }, [party, reducedMotion, lively, layout.plan]);

  const openHelp = useCallback((opener: HTMLElement | null) => {
    helpOpenerRef.current = opener;
    setHelpOpen(true);
  }, []);

  const closeHelp = useCallback(() => {
    setHelpOpen(false);
    const opener = helpOpenerRef.current;
    helpOpenerRef.current = null;
    const back = opener && opener.isConnected ? opener : helpButtonRef.current;
    back?.focus({ preventScroll: true });
  }, []);

  const runShortcut = useCallback((action: ShortcutAction, opener: HTMLElement | null) => {
    if (action.kind === 'zone') goToZone(action.zone);
    else if (action.kind === 'home') {
      setCameraNote('');
      setShopGaveWay(null);
      goHome();
    } else if (action.kind === 'help') openHelp(opener);
    else moveCamera(action);
  }, [goToZone, goHome, moveCamera, openHelp]);

  // Keys work while focus is inside the view (a click on the picture focuses it), never while typing in a
  // field or inside the card, a panel or the help, and never with Ctrl, ⌘ or Alt (the app's shortcuts).
  const keyState = useRef({ runShortcut, live: !broken && !helpOpen });
  useEffect(() => {
    keyState.current = { runShortcut, live: !broken && !helpOpen };
  }, [runShortcut, broken, helpOpen]);
  useEffect(() => {
    const root = rootRef.current;
    if (!root) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.defaultPrevented || !keyState.current.live) return;
      const target = e.target instanceof HTMLElement ? e.target : null;
      if (keyIsForSomethingElse(target, el => el !== root && root.contains(el as Node))) return;
      const shortcut = shortcutFor(e);
      if (!shortcut?.action) return;
      e.preventDefault();
      keyState.current.runShortcut(shortcut.action, target ?? root);
    };
    root.addEventListener('keydown', onKey);
    return () => root.removeEventListener('keydown', onKey);
  }, []);

  const card = selected && profiles.get(selected.id) ? (
    <MemberCard
      member={selected}
      profile={profiles.get(selected.id)!}
      position={positions.get(selected.id)}
      connected={connected}
      onClose={closeCard}
      onEditProfile={onEditProfile ?? editProfile}
      onWardrobe={worldReady && !broken ? id => openWardrobe(id) : undefined}
    />
  ) : null;

  const fallback = (kind: Exclude<Broken, null>, onRetry?: () => void) => (
    <FallbackList members={members.filter(m => m.activity !== 'absent')} profiles={profiles} positions={positions} onOpen={openCard}
      note={BROKEN_NOTE[kind]} onRetry={onRetry} />
  );

  const gaveWay = !shopGaveWay || selected || arranging || wardrobeMember ? ''
    : shopGaveWay.how === 'closed' && !shopOpen ? `商店先收起来了，好看到${shopGaveWay.pet}。点「商店」就能再打开。`
    : shopGaveWay.how === 'narrow' && shopOpen && !shopWide ? `商店先收窄了，好看到${shopGaveWay.pet}。点它右上角的展开按钮就能变回宽版。` : '';

  const shownCount = shown.length;
  const empty = members.every(m => m.activity === 'absent');
  // One toolbar row whenever the words can shorten enough (scene/sceneContext.ts toolbarLayout).
  const zoneLabels = useMemo(() => shownZoneLabels(lockedZones), [lockedZones]);
  const bar = toolbarLayout(Math.max(0, viewWidth - 24), { ...TOOLBAR_DEFAULT_METRICS, zonesWidth: zoneGroupWidth(zoneLabels) });
  const compactActions = viewWidth > 0 && (viewWidth < TOOLBAR_COMPACT_ACTIONS_WIDTH || bar.actionLabels === 'icons');
  const shortActions = viewWidth > 0 && !compactActions && bar.actionLabels === 'short';

  return (
    <div
      ref={rootRef}
      className="o3d"
      data-testid="office3d"
      data-trying={tryMember ?? undefined}
      data-placing={placing?.itemId}
      data-handles-escape={selected || arranging || sidePanel ? '' : undefined}
      tabIndex={-1}
      data-camera-zone={cameraReport?.focus ?? 'home'}
      data-camera-target={cameraReport ? `${cameraReport.x},${cameraReport.z}` : undefined}
      data-camera-distance={cameraReport?.distance}
      data-camera-view={cameraReport?.view}
      data-office-level={layout.plan.level}
      data-celebrating={confetti ? '' : undefined}
      onPointerDown={() => setPokes(t => t + 1)}
      onWheel={() => setPokes(t => t + 1)}
    >
      <StatusAnnouncer members={members} />

      {broken ? fallback(broken, broken === 'unsupported' ? undefined : retry) : (
        <SceneErrorBoundary key={sceneKey} fallback={again => fallback('error', () => { again(); retry(); })}>
          <Suspense fallback={null}>
            <OfficeCanvas
              people={scenePeople}
              doorOpen={doorOpen}
              plan={layout.plan}
              desks={desks}
              pieces={pieces}
              taken={taken}
              gear={gear}
              offices={layout.offices}
              pets={pets}
              light={light}
              habits={habits}
              decor={decor}
              sky={sky}
              waitingCount={waitingCount}
              dark={dark}
              quality={quality}
              visible={visible}
              reducedMotion={reducedMotion}
              selectedId={openId ?? wardrobeMember ?? tryMember}
              shownId={mirrorId}
              resetToken={resetToken}
              insetRight={selected || arranging ? PANEL_INSET : shopOpen && shopWide && viewWidth >= ROOM_BESIDE_WIDE ? SPREAD_INSET : sidePanel && viewWidth >= WIDE_MIN ? WIDE_INSET
                // Too narrow for the whole room beside the panel, but whoever is being dressed, or the place being looked at, is in what is left.
                : tryMember || wardrobeMember || placing ? Math.min(WIDE_INSET, viewWidth / 2) : 0}
              insetTop={toolbarBottom}
              cameraCommand={cameraCommand}
              cameraOrder={cameraOrder}
              onCameraReport={setCameraReport}
              activityToken={activityToken}
              positions={positions}
              confetti={confetti}
              onConfettiDone={partyOver}
              onPick={id => openCard(id)}
              onStirring={setStirring}
              onAnchors={onAnchors}
              roomBoundsReaderRef={roomBoundsReaderRef}
              onContextLost={onContextLost}
              onRenderer={onRenderer}
              onFrameTiming={onFrameTiming}
              onTooDear={onTooDear}
              onCheap={onCheap}
              bestLevel={best.level}
            />
          </Suspense>
          <TagLayer
            ref={tagsRef}
            members={shown}
            marks={positions}
            carrying={carrying}
            asleep={asleep}
            zones={layout.zoneOf}
            profiles={profiles}
            connected={connected}
            selectedId={openId ?? wardrobeMember ?? tryMember}
            shownId={mirrorId}
            focusedId={focusedId}
            impacted={impacted}
            getObstacles={getTagObstacles}
            getRoomRect={getRoomRect}
            rested={cameraReport}
            onOpen={id => openCard(id)}
          />
          <CoinFloat ref={coinsRef} reducedMotion={reducedMotion} />
          <PetKeys ref={petKeysRef} pets={petsNow.pets} hovered={hoveredPet} />
          <KeyboardList members={shown} profiles={profiles} positions={positions} onOpen={openCard} onFocusMember={setFocusedId} />
        </SceneErrorBoundary>
      )}

      <OfficeSounds visible={visible} typing={broken ? 0 : people.filter(p => p.working).length} reducedMotion={reducedMotion} music={!broken && scenePeople.some(p => p.act === 'sway')} />
      <div className="o3d-toolbar" ref={toolbarRef} data-compact-actions={compactActions ? '' : undefined} data-short-actions={shortActions ? '' : undefined}>
        <div className="o3d-toolbar__main">
          <div className="o3d-toolbar__group">
            <span className="o3d-toolbar__count">{shownCount} 位成员</span>
            {!broken && (
              <button type="button" className="o3d-btn o3d-toolbar__action o3d-toolbar__action--long" data-testid="office3d-reset-view" aria-label="回到默认视角" aria-keyshortcuts="0" title="回到默认视角（0）"
                onClick={() => runShortcut({ kind: 'home' }, null)}>
                <LocateFixed size={13} aria-hidden="true" /><span className="o3d-toolbar__label">回到默认视角</span>
              </button>
            )}
            {!broken && (
              <button
                type="button"
                className="o3d-btn o3d-toolbar__action o3d-toolbar__action--long"
                data-testid="office3d-arrange-btn"
                aria-label="布置办公室"
                title="布置办公室"
                aria-pressed={arranging}
                onClick={() => { lookAt(''); setSelectedId(null); closeShop(); setWardrobeId(null); setArrangePage('furniture'); setArranging(v => !v); }}
              >
                <LayoutGrid size={13} aria-hidden="true" /><span className="o3d-toolbar__label">布置办公室</span>
              </button>
            )}
            {worldReady && (
              <button ref={shopBtnRef} type="button" className="o3d-btn o3d-toolbar__action" data-testid="office3d-shop-btn" aria-label="商店" title="商店" aria-pressed={shopOpen} aria-haspopup="dialog"
                onClick={() => { if (!shopOpen) return openShop({ memberId: openId }); lookAt(''); closeShop(); }}>
                <ShoppingBag size={13} aria-hidden="true" /><span className="o3d-toolbar__label">商店</span>
              </button>
            )}
            {worldReady && !broken && (
              <button ref={wardrobeBtnRef} type="button" className="o3d-btn o3d-toolbar__action" data-testid="office3d-wardrobe-btn" aria-label="换装" title="换装" aria-pressed={!!wardrobeMember} aria-haspopup="dialog"
                disabled={shown.length === 0} onClick={() => openWardrobe(wardrobeMember ? null : openId ?? shown[0]?.id ?? null)}>
                <Shirt size={13} aria-hidden="true" /><span className="o3d-toolbar__label">换装</span>
              </button>
            )}
          </div>
          {!broken && (
            <div className="o3d-toolbar__group" role="group" aria-label="看哪个区">
              {ZONE_IDS.map((zone, i) => {
                const locked = lockedZones.has(zone);
                if (!zoneButtonShown(zone, locked)) return null;
                const label = zoneButtonLabel(zone);
                const ariaLabel = zoneButtonAriaLabel(zone);
                const disabledTip = locked ? zoneDisabledTip(zone) : undefined;
                return (
                  <button
                    key={zone}
                    type="button"
                    className={locked ? 'o3d-btn o3d-btn--tip' : 'o3d-btn'}
                    data-testid={`office3d-zone-${zone}`}
                    aria-label={ariaLabel}
                    aria-describedby={locked ? zoneDisabledTipId(zone) : undefined}
                    aria-keyshortcuts={String(i + 1)}
                    aria-pressed={activeZone === zone}
                    aria-disabled={locked ? 'true' : undefined}
                    data-disabled-tip={disabledTip}
                    title={locked ? undefined : `${ariaLabel}（${i + 1}）`}
                    onClick={() => goToZone(zone)}
                  >
                    {label}
                  </button>
                );
              })}
              {ZONE_IDS.filter(zone => lockedZones.has(zone) && zoneButtonShown(zone, true)).map(zone => (
                <span key={zone} id={zoneDisabledTipId(zone)} className="o3d-sr">{zoneDisabledTip(zone)}</span>
              ))}
            </div>
          )}
          <p className="o3d-toolbar__note" role="status" data-testid="office3d-camera-note" style={{ margin: 0 }}>{cameraNote || gaveWay}</p>
          {layout.offscreen.length > 0 && (
            <button type="button" className="o3d-btn" onClick={() => setViewMode('list')}>
              还有 {layout.offscreen.length} 位在走廊，看列表
            </button>
          )}
        </div>
        {!broken && (
          <button
            ref={helpButtonRef}
            type="button"
            className="o3d-btn o3d-btn--icon o3d-toolbar__help"
            data-testid="office3d-shortcuts-btn"
            aria-label="快捷键"
            aria-haspopup="dialog"
            aria-expanded={helpOpen}
            aria-keyshortcuts="?"
            title="快捷键（?）"
            onClick={e => openHelp(e.currentTarget)}
          >
            ?
          </button>
        )}
      </div>

      {empty && !broken && (
        <div className="o3d-fallback" style={{ pointerEvents: 'none', alignItems: 'flex-end', paddingBottom: 72 }}>
          <p className="o3d-fallback__note" style={{ margin: 0 }}>{EMPTY_OFFICE_TEXT}</p>
        </div>
      )}

      {worldReady && !broken && <LayoutNotice pieces={upkeep.putAway} onArrange={arrangeNow} onDismiss={upkeep.dismiss} />}
      {card}
      {arranging && !card && (
        <ArrangePanel arrangement={arrangement} onClose={() => setArranging(false)} plan={layout.plan} furniture={worldReady ? furniture.rows : null} startPage={arrangePage}
          onOpenShop={tab => openShop({ tab })} />
      )}
      {shopOpen && (
        <ShopPanel onClose={() => { lookAt(''); closeShop(); }} lookAt={lookAt} returnTo={shopBtnRef} defaultMemberId={openId}
          onOpenWardrobe={id => openWardrobe(id)} onOpenArrange={page => { lookAt(''); closeShop(); setArrangePage(page); setArranging(true); }} visibleIds={shown.map(m => m.id)} seePet={seePet} place={broken ? undefined : placeControl} viewWidth={viewWidth} />
      )}
      {wardrobeMember && !broken && (
        <WardrobePanel memberId={wardrobeMember} memberIds={shown.map(m => m.id)} onPickMember={showWardrobe} onClose={() => showWardrobe(null)}
          returnTo={wardrobeBtnRef} onOpenShop={id => openShop({ tab: 'apparel', memberId: id })} onDress={atDesk => lookAt(dressingLook('wardrobe', wardrobeMember, atDesk))} workCame={dressingNow.came} onLateResult={setOutfitNote} onGearPage={setGearPage} />
      )}
      <OutfitNotice text={outfitNote} onDismiss={() => setOutfitNote('')} />
      <OutfitNotice text={equipFailure} failed onDismiss={() => tellEquipFailure('')} />
      <DeskInbox actions={signals.actions} connected={connected} batches={data.batches} />
      {helpOpen && <ShortcutHelp onClose={closeHelp} lockedZones={lockedZones} />}
    </div>
  );
}

export default Office3DView;
