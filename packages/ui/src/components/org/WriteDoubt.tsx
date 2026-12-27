import React from 'react';
import { useOrgStore } from '../../org/store.ts';
import { FormFailure } from '../FormFailure';
import { READ_AGAIN, doubtText } from './doubtText.ts';

const button = 'h-7 px-3 rounded-md text-ao-body text-ao-primary ao-btn cursor-pointer disabled:cursor-not-allowed disabled:opacity-50';

/** Reads what is stored, on a click only, and changes nothing. */
export const ReadAgain: React.FC<{ testId: string; onStored?: () => void }> = ({ testId, onStored }) => {
  const reread = useOrgStore((s) => s.reread);
  const writing = useOrgStore((s) => s.writing);
  const onRead = async () => { if (await reread()) onStored?.(); };
  return <button type="button" data-testid={testId} disabled={writing !== null} onClick={() => void onRead()} className={button}>{writing ? '正在读…' : READ_AGAIN}</button>;
};

/** A save or an import that got no answer, and what is known of it. `kept`: there are unsaved changes on the page. */
export const WriteDoubt: React.FC<{ kept: boolean; className?: string }> = ({ kept, className }) => {
  const doubt = useOrgStore((s) => s.doubt);
  if (!doubt || doubt.now === 'stored') return null;
  const { headline, hint, detail } = doubtText({ ...doubt, now: doubt.now }, kept);
  return (
    <FormFailure key={doubt.now} testId="org-doubt" kind={doubt.now === 'not' ? 'failed' : 'changed'} headline={headline} hint={hint} detail={detail} className={className}>
      {doubt.now === 'unknown' && <ReadAgain testId="org-doubt-read" />}
    </FormFailure>
  );
};
