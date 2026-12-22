// The organization's entry in the top bar; mounted once there, it also loads the organization for every page that
// shows titles. A red dot only when the restrictions are in effect and something in the set-up stops work: while
// they are not, nothing is wrong and nothing is said. Hidden when the local service has no organization.
import React from 'react';
import { IdCard } from 'lucide-react';
import { useOfficeStore } from '../../store/useOfficeStore';
import { useOrgSync } from '../../org/hooks';
import { orgAlerts } from '../../org/refusal.ts';
import { useOrgStore } from '../../org/store.ts';
import { ORG_TEXT } from './orgText.ts';

export const OrgButton: React.FC = () => {
  useOrgSync();
  const org = useOrgStore((s) => s.org);
  if (!org) return null;
  const alerts = orgAlerts(org);
  const state = alerts.length ? `${alerts.length} 处要处理：${alerts[0].message}` : org.enforced ? ORG_TEXT.active : ORG_TEXT.inactive;
  return (
    <button
      type="button"
      data-testid="topbar-org"
      data-alerts={alerts.length}
      aria-label={`组织架构，${state}`}
      title={`组织架构 · ${state}`}
      onClick={() => useOfficeStore.getState().openSettings('org')}
      className="ao-no-drag relative h-7 px-2 rounded-md flex items-center gap-1 text-ao-body text-ao-secondary hover:text-ao-primary ao-btn-quiet cursor-pointer shrink-0"
    >
      <IdCard className="w-3.5 h-3.5" aria-hidden="true" />
      {alerts.length > 0 && <span aria-hidden="true" className="absolute top-1 right-1 w-1.5 h-1.5 rounded-full bg-red-500" />}
    </button>
  );
};
