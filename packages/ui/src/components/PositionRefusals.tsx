import { Ban } from 'lucide-react';

/**
 * Whom a position keeps from a task, in the words of the local service, which name the member and the limit and say
 * where it is changed. The sign and the heading say it without colour, and nothing of it is only in a tooltip.
 */
export function PositionRefusals({ heading, reasons }: { heading: string; reasons: readonly string[] | undefined }) {
  if (!reasons?.length) return null;
  return (
    <div data-testid="position-refusals" className="mt-1 flex items-start gap-1.5 text-ao-primary">
      <Ban className="mt-1 w-3.5 h-3.5 shrink-0" aria-hidden="true" />
      <div className="min-w-0 break-words">
        <p className="font-medium">{heading}</p>
        <ul>{[...new Set(reasons)].map((why) => <li key={why}>{why}</li>)}</ul>
      </div>
    </div>
  );
}
