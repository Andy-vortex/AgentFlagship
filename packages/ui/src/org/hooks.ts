// Loading and reading for the views that show the organization (settings page, 3D office, members' pages).
import { useEffect, useMemo } from 'react';
import { useOfficeStore } from '../store/useOfficeStore';
import { useMemberNames } from '../world/hooks';
import { memberOrgOf, memberRefText, type MemberOrg } from './memberOrg.ts';
import { useOrgStore } from './store.ts';

/**
 * Loads the organization when the view opens and again after the office connection comes back (an
 * ORG_UPDATED may have been missed). Harmless when several views use it: one request at a time, and none
 * at all while the local service has no organization routes (org/api.ts ORG_SERVED).
 */
export function useOrgSync(): void {
  useEffect(() => {
    void useOrgStore.getState().load();
    return useOfficeStore.subscribe((state, previous) => {
      if (state.wsStatus !== previous.wsStatus && state.wsStatus === 'connected') void useOrgStore.getState().load();
    });
  }, []);
}

/** A member's position, department and superior; null without a row, or while there is no organization to read. */
export function useMemberOrg(agentId: string | null | undefined): MemberOrg | null {
  const org = useOrgStore((s) => s.org);
  return useMemo(() => memberOrgOf(org, agentId), [org, agentId]);
}

/** useMemberOrg for lists. */
export function useMemberOrgs(): (agentId: string | null | undefined) => MemberOrg | null {
  const org = useOrgStore((s) => s.org);
  return useMemo(() => (agentId) => memberOrgOf(org, agentId), [org]);
}

/** memberRefText for the pages that have ids only (dispatch advice, team templates). */
export function useMemberRefText(): (agentId: string) => string {
  const nameOf = useMemberNames();
  const orgOf = useMemberOrgs();
  return useMemo(() => (agentId) => {
    const { name, tool } = nameOf(agentId);
    // `tool` is there when the member goes by a name of their own; the tool's name says no more than the id.
    return memberRefText(agentId, tool ? name : agentId, orgOf(agentId));
  }, [nameOf, orgOf]);
}
