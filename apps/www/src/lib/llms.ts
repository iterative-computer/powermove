import { HOME_FAQ } from './faq';
import { DISCORD, GITHUB, HELP, RELEASES, SUPPORT_EMAIL } from './links';
import { HEADLINE, MALLEABLE, absolute } from './site';

/* llms.txt (https://llmstxt.org) and its long form, built from the same data
   as the pages so the two never drift apart. */

const SUMMARY = `${HEADLINE}. ${MALLEABLE} Powermove is free and open source (AGPL-3.0), for Macs with Apple silicon.`;

const FACTS = [
  'Powermove is a native Rust and Metal video and motion editor for Apple silicon Macs, with layers, keyframes, easing curves, and GPU effects on a timeline.',
  'Aerolite is Powermove’s subscription tier for access to included ChatGPT and Anthropic models ($9.99/month, 1,000 AI credits monthly). You can also connect your own Claude Code or Codex account for free.',
  'A deliberately tiny kernel (project store, typed edits, undo, compositor). Panels, effects, transitions, themes, and keymaps are extensions, and the agent can write new ones on the spot.',
  'Extensions can be turned off in Settings and back on when needed. Examples include motion tracking and audio-reactive visuals.',
  'Export MP4, WebM, or ProRes video with audio, still frames, PNG sequences, or a self-contained editable project with every layer and its media.',
  'Projects, media, and renders stay local on your Mac. For included models, Powermove forwards prompts to the selected model provider. Claude Code and Codex use your own accounts directly.',
  'Free and open source under AGPL-3.0. Runs natively on Apple silicon Macs (M1 and newer).',
];

export function llmsTxt(downloadHref: string): string {
  return `# Powermove

> ${SUMMARY}

${FACTS.map((fact) => `- ${fact}`).join('\n')}

## Pages

- [Home](${absolute('/')}): ${HEADLINE}. What Powermove is, what it does, and FAQs.
- [Powermove Quanta](${absolute('/quanta')}): the built-in 3D renderer, its Fast and High modes, and timings against Blender Cycles.
- [Help center and support](${HELP}): Powermove’s help articles, and Mallo, Powermove’s support agent.

## Get Powermove

- [Download for Mac](${downloadHref}): Latest release (.dmg, Apple silicon).
- [Source code on GitHub](${GITHUB}): AGPL-3.0.
- [Releases](${RELEASES})
- [Discord](${DISCORD})

## Optional

- [Full text for language models](${absolute('/llms-full.txt')})
- [Privacy policy](${absolute('/privacy')})
- [Terms of service](${absolute('/terms')})
`;
}

export function llmsFullTxt(downloadHref: string): string {
  const qa = (items: { q: string; a: string }[]) => items.map(({ q, a }) => `### ${q}\n\n${a}`).join('\n\n');
  return `# Powermove

> ${SUMMARY}

Website: ${absolute('/')}
Download: ${downloadHref}
Source: ${GITHUB}

## What Powermove is

${FACTS.map((fact) => `- ${fact}`).join('\n')}

## Frequently asked questions

${qa(HOME_FAQ)}

## Support

The help center is at ${HELP}. Ask Mallo, Powermove’s support agent, at ${HELP}/support. In the app, Help ▸ Contact Support opens it signed in to your Powermove Account. The community is on Discord (${DISCORD}) and the team reads ${SUPPORT_EMAIL}.
`;
}
