import { useEffect, useState } from 'react';
import { CircleHelp, TriangleAlert } from 'lucide-react';
import type { LocalProject, LocalProjectFolder } from '@agent-office/shared';
import { explainAny } from '../api/errors.ts';
import type { RecognizeApi } from '../localFolder/api.ts';
import { RECOGNIZE_LABEL, asksWhoseFolder, recognizedText, shownPath } from '../localFolder/model.ts';
import { FormFailure } from './FormFailure.tsx';
import { GuardedImportButton } from './LocalFolderDialog.tsx';
import { whyNot, type NotMeant } from './pressOrigin.ts';

const BUTTON = 'min-h-7 px-2.5 py-1 rounded-md text-ao-body text-ao-primary ao-btn cursor-pointer disabled:opacity-50 disabled:cursor-not-allowed';

/** What is told of a folder that is not known to be the registered one, and the button that says it is the user's. */
export function WhoseFolder({
  project, folder, busy = false, error = null, notTaken = null, onAgree, onNotMeant,
}: {
  project: Pick<LocalProject, 'id' | 'path'>;
  folder: LocalProjectFolder;
  busy?: boolean;
  error?: unknown;
  notTaken?: NotMeant | null;
  onAgree: () => void;
  onNotMeant: (why: NotMeant) => void;
}) {
  const Icon = folder.state === 'otherFolder' ? TriangleAlert : CircleHelp;
  const failed = error ? explainAny(error) : null;
  return (
    <div data-testid="recognize-folder" data-state={folder.state} className="rounded-lg border border-ao-hairline bg-ao-surface p-2.5 space-y-2">
      <p role="alert" className="flex items-start gap-1.5 text-ao-body text-ao-primary">
        <Icon className="mt-0.5 w-4 h-4 shrink-0" aria-hidden="true" />
        <span className="min-w-0 break-words">{folder.message}</span>
      </p>
      <p className="text-ao-caption text-ao-secondary break-all select-text">现在在这个位置上的：<bdi>{shownPath(project.path)}</bdi></p>
      <div className="flex flex-wrap items-center gap-2">
        <GuardedImportButton
          guardName={`recognize ${project.id} ${folder.shown}`}
          showing={`${folder.message} ${project.path} ${folder.shown}`}
          label={RECOGNIZE_LABEL}
          testId="recognize-folder-yes"
          className={BUTTON}
          disabled={busy}
          onAgree={onAgree}
          onNotMeant={onNotMeant}
        />
      </div>
      {notTaken && (
        <p role="alert" data-testid="recognize-folder-not-meant" className="flex items-start gap-1.5 text-ao-caption text-ao-primary">
          <TriangleAlert className="mt-0.5 w-3.5 h-3.5 shrink-0" aria-hidden="true" />
          <span className="min-w-0">{whyNot(notTaken, '没有重新认', '上面的说明和位置', RECOGNIZE_LABEL)}</span>
        </p>
      )}
      {failed && <FormFailure testId="recognize-folder-error" headline={failed.reason} hint={failed.hint} detail={failed} />}
    </div>
  );
}

/** Looks where the folder of `project` is, each time the list is read, and asks about it when it is not known to be the one. */
export function RecognizeFolder({ project, api }: { project: LocalProject; api: RecognizeApi }) {
  const [folder, setFolder] = useState<LocalProjectFolder | null>(null);
  const [look, setLook] = useState(0);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<unknown>(null);
  const [notTaken, setNotTaken] = useState<NotMeant | null>(null);
  const [done, setDone] = useState(false);
  useEffect(() => {
    let active = true;
    // One that cannot be asked now says nothing here: the list tells what is wrong with it.
    void api.detail(project.id).then(d => { if (active) setFolder(d.folder); }, () => undefined);
    return () => { active = false; };
  }, [api, project, look]);
  const agree = async (shown: string) => {
    setBusy(true);
    setError(null);
    setNotTaken(null);
    try {
      await api.recognize(project.id, { shown });
      setDone(true);
    } catch (e) {
      setError(e);
    } finally {
      // Also after a refusal: what is there may be another one by now, and that is what the next press is about.
      setBusy(false);
      setLook(n => n + 1);
    }
  };
  if (!asksWhoseFolder(folder)) {
    return done && folder?.state === 'there' ? <p role="status" data-testid="recognize-folder-done" className="text-ao-caption text-ao-primary">{recognizedText}</p> : null;
  }
  return (
    <WhoseFolder project={project} folder={folder} busy={busy} error={error} notTaken={notTaken}
      onAgree={() => void agree(folder.shown)} onNotMeant={setNotTaken} />
  );
}
