// A press that would agree to something the user has not seen all of asks first: it changes nothing but the words, and only
// a second press agrees (CMD-UI-R5). For any button that must not do its work on the first press.
//
// Never without pressOrigin.ts (press-together.test.ts): `press(showing, what, unseen, waited)` runs inside `agree` of agreesTo,
// handing on the `waited` that agreesTo gives it (measured from the last press anywhere on the page by the event's own time, so
// swallowed bursts and a page that stood still cannot slip through). Answer agreesTo with `false` after 'asked' or 'too-soon',
// so that the focus leaves the button. `isAsked(showing)` gives the words of the button and of the question. `showing` names
// all that the button agrees to, word for word and in order.
import { useEffect, useState } from 'react';

/** `standing`: `showing` of all there is to agree to now. `onChanged`: what had been asked about is not there any more as it was. */
export function useSecondPress<T>(standing: readonly string[], onChanged: (what: T) => void) {
  const [asked, setAsked] = useState<{ showing: string; what: T } | null>(null);
  const [gone, setGone] = useState<{ what: T } | null>(null);
  if (asked && !standing.includes(asked.showing)) {
    setAsked(null);
    setGone(asked);
  }
  useEffect(() => { if (gone) onChanged(gone.what); }, [gone, onChanged]);

  return {
    isAsked: (showing: string) => asked?.showing === showing,
    /** 'agree': do it. 'asked': say what the user has not seen. 'too-soon': the second press came right after another one. */
    press(showing: string, what: T, unseen: boolean, waited: boolean): 'agree' | 'asked' | 'too-soon' {
      if (unseen && asked?.showing !== showing) { setAsked({ showing, what }); return 'asked'; }
      if ((unseen || asked?.showing === showing) && !waited) return 'too-soon';
      setAsked(null);
      return 'agree';
    },
  };
}
