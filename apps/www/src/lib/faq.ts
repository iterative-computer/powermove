import type { Qa } from './site';

export const HOME_FAQ: Qa[] = [
  {
    q: 'What is Powermove?',
    a: 'Powermove is an open-source video and motion editor built for agents, on Apple silicon Macs. Describe what you want and the agent edits clips, animates layers, builds 3D scenes, and makes new effects, panels, and interfaces inside the app.',
  },
  {
    q: 'How do interface mods work?',
    a: 'A mod can change the layout, tools, and panels you see without replacing your project. Open Settings → Mods & Extensions → Interface to choose a saved layout. Use the menu on a preview to rename it, go back to an earlier version, or delete it.',
  },
  {
    q: 'Can an agent build tools while I edit?',
    a: 'Yes. Ask your agent to change layers, add keyframes, create effects and shaders, or make a custom panel. Agent edits go through the same undo history as your own.',
  },
  {
    q: 'Which agents can I use?',
    a: 'Claude Code and Codex, with your own subscription. If you don’t have one, Aerolite gives you AI built into Powermove for $9.99 a month, with 1,000 AI credits.',
  },
  {
    q: 'Are these the actual After Effects and Resolve apps?',
    a: 'No. The previews show custom interfaces inside Powermove. A mod can give you familiar controls and layouts, but it doesn’t run another app. Powermove doesn’t open After Effects project files or run its plug-ins.',
  },
  {
    q: 'Which formats can I export?',
    a: 'Export video with audio as MP4, WebM, or ProRes, save still frames or PNG sequences, or package a project with its layers and media.',
  },
  {
    q: 'Which Macs are supported?',
    a: 'The current Mac download requires Apple silicon (M1 or later) and macOS 26 or later. There’s no Windows or Linux version.',
  },
  {
    q: 'What data leaves my Mac?',
    a: 'Your projects are stored locally. Agents send prompts and the files or context they need to their providers. Requests paid with Aerolite credits go through Powermove. Cloud transcription sends audio to ElevenLabs. You can choose on-device transcription and local 3D grouping instead.',
  },
];
