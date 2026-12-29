// A press that would agree to something the user has not seen all of asks first: it changes nothing but the words, and only
// a second press agrees (CMD-UI-R5). For any button that must not do its work on the first press.
//
// To use it: `press(showing, what, unseen)` when the button was pressed on purpose (inside `agree` of agreesTo, pressOrigin.ts;
// answer it with `false` after 'asked' or 'too-soon', so that the focus leaves the button), `isAsked(showing)` for the words of
// the button and of the question, `notMeant()` when agreesTo did not take a press. `showing` names all that the button agrees to,
// word for word and in order. pressOrigin.ts sees that the words of the button changed, so that the other half of a click, a key
// that is still down and a press within SEEN are not taken; here every press starts that time anew, so that nobody gets
// through by pressing on and on.
import { useEffect, useRef, useState } from 'react';
import { SEEN } from './pressOrigin.ts';

/** `standing`: `showing` of all there is to agree to now. `onChanged`: what had been asked about is not there any more as it was. */
export function useSecondPress<T>(standing: readonly string[], onChanged: (what: T) => void) {
  const [asked, setAsked] = useState<{ showing: string; what: T } | null>(null);
  const [gone, setGone] = useState<{ what: T } | null>(null);
  const heard = useRef(0);
  if (asked && !standing.includes(asked.showing)) {
    setAsked(null);
    setGone(asked);
  }
  useEffect(() => { if (gone) onChanged(gone.what); }, [gone, onChanged]);

  return {
    isAsked: (showing: string) => asked?.showing === showing,
    /** A press that was not taken: the next one has to wait as long after it. */
    notMeant: () => { heard.current = performance.now(); },
    /** 'agree': do it. 'asked': say what the user has not seen. 'too-soon': the second press came right after another one. */
    press(showing: string, what: T, unseen: boolean): 'agree' | 'asked' | 'too-soon' {
      const now = performance.now(), waited = now - heard.current >= SEEN;
      heard.current = now;
      if (unseen && asked?.showing !== showing) { setAsked({ showing, what }); return 'asked'; }
      if (unseen && !waited) return 'too-soon';
      setAsked(null);
      return 'agree';
    },
  };
}
