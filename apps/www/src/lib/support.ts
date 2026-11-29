import { goto } from '$app/navigation';
import { MEDIAN_PUBLIC_KEY } from './links';

/* Mallo, Powermove's support agent (Median), in the corner of every page. The widget loads after the page, in its
   own container; nothing here runs during prerendering. Visitors here are anonymous: signing in happens on the help
   site (support.trypowermove.com), which the app opens signed in. */

let mounted: Promise<void> | undefined;

export function startSupport(): Promise<void> {
  mounted ??= Promise.all([import('@mediansh/widget'), import('@mediansh/widget/styles.css')]).then(([module]) => {
    module.mountMedianSupport({ apiKey: MEDIAN_PUBLIC_KEY, onNavigate: (path) => void goto(path) });
  });
  return mounted;
}
