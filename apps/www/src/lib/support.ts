import { goto } from '$app/navigation';
import { CLOUD, MEDIAN_PUBLIC_KEY } from './links';

/* Mallo, Powermove's support agent (Median), on every page. The widget loads after the page, in its own container;
   nothing here runs during prerendering. A visit from the app's Help ▸ Contact Support carries a one-time ticket in
   the URL fragment: it leaves the address bar at once, is traded at the cloud for the signed identity, and the
   conversation opens as that account. Without one (or when it has expired) the visitor is anonymous. */

type Widget = typeof import('@mediansh/widget');
type User = { id: string; hash: string; name?: string; email?: string; avatarUrl?: string };

let mounted: Promise<{ module: Widget; update: (options: { user: User }) => void }> | undefined;

function mount() {
  mounted ??= Promise.all([import('@mediansh/widget'), import('@mediansh/widget/styles.css')]).then(([module]) => {
    const instance = module.mountMedianSupport({ apiKey: MEDIAN_PUBLIC_KEY, onNavigate: (path) => void goto(path) });
    return { module, update: instance.update };
  });
  return mounted;
}

/** What the app put in the fragment (`#ticket=…` signed in, `#open` signed out), removed from the address bar
    before anything else happens. */
function takeHandoff(): { ticket: string | null } | null {
  const match = location.hash.match(/^#(?:ticket=([A-Za-z0-9_-]{43})|open)$/);
  if (!match) return null;
  history.replaceState(history.state, '', location.pathname + location.search);
  return { ticket: match[1] ?? null };
}

/** The signed identity for a ticket, or null (expired, used, or the cloud is unreachable: support stays anonymous). */
async function signedUser(ticket: string): Promise<User | null> {
  try {
    const response = await fetch(`${CLOUD}/v1/support/identity`, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ ticket }),
      credentials: 'omit',
      signal: AbortSignal.timeout(10_000),
    });
    if (!response.ok) return null;
    const answer = (await response.json()) as { user?: User };
    return answer.user?.id && answer.user.hash ? answer.user : null;
  } catch {
    return null;
  }
}

/** Puts the launcher on the page. With `handoff` (the support page), a visitor the app sent is signed in when the
    ticket holds, and the conversation opens. */
export async function startSupport(options: { handoff?: boolean } = {}): Promise<void> {
  const handoff = options.handoff ? takeHandoff() : null;
  const [{ module, update }, user] = await Promise.all([mount(), handoff?.ticket ? signedUser(handoff.ticket) : Promise.resolve(null)]);
  if (user) update({ user });
  if (handoff) module.medianSupport.open();
}

export async function openSupport(): Promise<void> {
  (await mount()).module.medianSupport.open();
}
