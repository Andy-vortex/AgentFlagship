// Which member's profile panel is open, and the small hooks the four entry points use (the 3D card's
// 「改资料」, the roster card, the left rail's member row, the command palette). Every entry opens the
// same panel (MemberProfileHost in App.tsx); closing it puts focus back on the control that opened it.
import { useMemo, type ButtonHTMLAttributes } from 'react';
import { create } from 'zustand';
import { useOfficeStore } from '../../store/useOfficeStore';
import { useWorldStore } from '../../world/store.ts';
import { canEditProfile, profileCommands, withWorldNames, type ProfileCommand } from './memberProfileForm.ts';

/** 资料 (the form), 成长 (what the member earned), 职位 (what the user made them; only with an organization). */
export type ProfileTab = 'form' | 'growth' | 'position';

interface ProfilePanelState {
  agentId: string | null;
  /** The page the panel opens on. */
  tab: ProfileTab;
  opener: HTMLElement | null;
  /** Asked when the panel closes if the opener is gone (the 3D card closed meanwhile). */
  fallback: (() => HTMLElement | null) | null;
}

export const useProfilePanel = create<ProfilePanelState>(() => ({ agentId: null, tab: 'form', opener: null, fallback: null }));

/**
 * Open the panel for a member. `opener` gets focus back on close; when left out, the focused element
 * right now is taken (a button that was just clicked or pressed). `fallback` names a sure place for when
 * the opener is gone by then. The panel (components/Dialog.tsx) moves focus back itself.
 */
export function openMemberProfile(agentId: string, opener?: HTMLElement | null, fallback?: () => HTMLElement | null, tab: ProfileTab = 'form'): void {
  const focused = typeof document !== 'undefined' && document.activeElement instanceof HTMLElement ? document.activeElement : null;
  useProfilePanel.setState({ agentId, tab, opener: opener === undefined ? focused : opener, fallback: fallback ?? null });
}

/** Close the panel; the Dialog it sits in hands focus back to the opener (or the fallback). */
export function closeMemberProfile(): void {
  useProfilePanel.setState({ agentId: null, opener: null, fallback: null });
}

/**
 * Where focus goes when a panel opened from the 3D card of `memberId` closes and the card is gone: the
 * member's row in the view's keyboard list, else the 3D view itself.
 */
export function cardFallback(memberId: string): () => HTMLElement | null {
  return () => {
    if (typeof document === 'undefined') return null;
    const rows = [...document.querySelectorAll<HTMLElement>('[data-testid="office3d-member-key"]')];
    return rows.find((el) => el.dataset.member === memberId) ?? document.querySelector<HTMLElement>('[data-testid="office3d"]');
  };
}

/** Whether 「改资料」 shows for this member (world loaded and the member has a profile in it). */
export function useCanEditProfile(agentId: string): boolean {
  return useWorldStore((s) => canEditProfile(s.status, s.members[agentId]));
}

/**
 * The left rail's member row: right-click (or the context-menu key, Shift+F10) and F2 open the panel,
 * like the rail's session rows open their title editor. Nothing is added while profiles cannot be edited.
 */
export function useProfileEntry(agentId: string): {
  hint: string;
  props: Pick<ButtonHTMLAttributes<HTMLButtonElement>, 'onContextMenu' | 'onKeyDown' | 'aria-keyshortcuts'>;
} {
  const editable = useCanEditProfile(agentId);
  return useMemo(() => {
    if (!editable) return { hint: '', props: {} };
    return {
      hint: '\n右键或按 F2 改资料',
      props: {
        'aria-keyshortcuts': 'F2',
        onContextMenu: (e) => {
          e.preventDefault();
          openMemberProfile(agentId, e.currentTarget);
        },
        onKeyDown: (e) => {
          if (e.key !== 'F2') return;
          e.preventDefault();
          openMemberProfile(agentId, e.currentTarget);
        },
      },
    };
  }, [editable, agentId]);
}

/**
 * For the 3D card of `memberId`: the editor when that member's profile can be edited (world loaded and the
 * member has a profile in it, the same rule as the roster and the rail), else undefined (the card hides the
 * button). The 3D view's stand-in team has no profiles, so its cards get none.
 */
export function useProfileEditor(memberId: string | undefined): ((memberId: string, tab?: ProfileTab) => void) | undefined {
  const editable = useWorldStore((s) => memberId !== undefined && canEditProfile(s.status, s.members[memberId]));
  return editable ? editFromCard : undefined;
}

function editFromCard(memberId: string, tab?: ProfileTab): void {
  openMemberProfile(memberId, undefined, cardFallback(memberId), tab);
}

/** The command palette's 「修改某某的资料」 entries (empty unless the world is loaded). */
export function useProfileCommands(): ProfileCommand[] {
  const agents = useOfficeStore((s) => s.agents);
  const status = useWorldStore((s) => s.status);
  const members = useWorldStore((s) => s.members);
  return useMemo(() => profileCommands({ status, members }, agents), [status, members, agents]);
}

/** The 3D office's profiles with the world's display names on them (name tags, card, lists). */
export function useWorldMemberNames<P extends { displayName: string }>(profiles: Map<string, P>): Map<string, P> {
  const members = useWorldStore((s) => (s.status === 'ready' ? s.members : null));
  return useMemo(() => withWorldNames(profiles, members), [profiles, members]);
}
