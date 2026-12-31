/* What a messenger shows of a link before anyone opens it: the title and the video's first picture. Of one with a password, and
   of one that isn't there, only that it is a review. */
import { EVERY } from './headers';

export interface Card { title: string; by: string; picture: string | null; width: number | null; height: number | null }
/** Null when the link says nothing of itself. */
export async function card(cloud: Fetcher, secret: string, from: string): Promise<Card | 'gone' | null> {
  try {
    const said = await cloud.fetch(new Request('https://cloud/card', { headers: { 'X-From': from, 'X-Secret': secret } }));
    return said.ok ? await said.json() as Card : said.status === 404 ? 'gone' : null;
  } catch { return null; }
}

/** The page's own HTML with the card in its head. Whatever the sender typed is put there as text. */
export function withCard(page: Response, origin: string, shown: Card | null): Response {
  const tags: [string, string][] = [['og:type', 'website'], ['og:site_name', 'Powermove'], ['og:title', shown?.title ?? 'Review'], ['og:description', shown ? `${shown.by} sent you a video.` : 'Someone sent you a video.']];
  if (shown?.picture) {
    tags.push(['og:image', `${origin}${shown.picture}`], ['og:image:type', 'image/jpeg'], ['twitter:card', 'summary_large_image']);
    if (shown.width && shown.height) tags.push(['og:image:width', String(shown.width)], ['og:image:height', String(shown.height)]);
  }
  const head = ['<meta name="robots" content="noindex, nofollow, noarchive">', ...tags.map(([name, content]) => `<meta ${name.startsWith('og:') ? 'property' : 'name'}="${name}" content="${escaped(content)}">`)].join('');
  const changed = new HTMLRewriter().on('head', { element(element) { element.append(head, { html: true }); } });
  if (shown) changed.on('title', { element(element) { element.setInnerContent(shown.title); } });
  return changed.transform(page);
}
const escaped = (text: string) => text.replaceAll('&', '&amp;').replaceAll('"', '&quot;').replaceAll('<', '&lt;').replaceAll('>', '&gt;');

/** Messengers ask here before they fetch the card. Everyone else is told to stay away. */
const MESSENGERS = ['Slackbot-LinkExpanding', 'Slack-ImgProxy', 'facebookexternalhit', 'WhatsApp', 'Twitterbot', 'TelegramBot', 'Discordbot', 'LinkedInBot'];
export const robots = () => new Response(`${MESSENGERS.map((name) => `User-agent: ${name}\n`).join('')}Allow: /\n\nUser-agent: *\nDisallow: /\n`, { headers: { ...EVERY, 'Content-Type': 'text/plain; charset=utf-8' } });
