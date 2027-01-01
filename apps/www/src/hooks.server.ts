import type { Handle } from '@sveltejs/kit';
import { themeOf } from '$lib/theme';

/** Each page is written out in its own theme, so none flashes as it loads. */
export const handle: Handle = ({ event, resolve }) =>
  resolve(event, { transformPageChunk: ({ html }) => html.replace('%theme%', themeOf(event.url.pathname)) });
