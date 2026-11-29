# @forge/www

The Forge marketing site. SvelteKit + Svelte 5 (runes), prerendered to
static HTML with `@sveltejs/adapter-static`.

Forge builds on [Powermove](https://github.com/iterative-computer/powermove),
the open-source malleable editor by Iterative Computer; this site was
rebranded from the upstream Powermove site and keeps linking the upstream
repository for downloads and releases until Forge has its own (see
`src/lib/links.ts`).

## Commands

Run from the repo root (bun workspaces) or from this directory:

```sh
bun install                       # once, from the repo root
bun run --cwd apps/www dev    # http://localhost:5173
bun run --cwd apps/www build  # static output in apps/www/build/
bun run --cwd apps/www preview
bun run --cwd apps/www check  # svelte-check (alias: typecheck)
```

## Where things come from

- **Design tokens**: `@powermove/tokens/tokens.css` (`packages/tokens`), imported
  once in `src/routes/+layout.svelte`. The site does not keep its own copy.
  (Package names still carry the upstream `powermove` scope; they are shared
  workspaces outside this app's ownership.)
- **Site styles**: `src/app.css`, a straight port of the old `globals.css` with
  the same class names. No Tailwind.
- **Font**: Geist variable, self-hosted at `static/fonts/geist-latin-variable.woff2`
  and declared via `@font-face` in the layout as `--font-geist-sans`.
- **Brand**: `src/lib/BrandMark.svelte` draws the Forge wordmark as vector
  outlines extracted from Geist (wght 540, "Aerolite" at 380), the ember spark,
  and the streaking cursor. Favicons, the app icon, `forge-logo.png`, and
  `og.png` are rendered from the same spark geometry.
- **Domains**: there is no production Forge domain yet. Every canonical/OG/
  sitemap URL derives from the placeholder `SITE_URL` in `src/lib/site.ts`
  (`https://forge.example.com`); replace that one constant (and the matching
  literal in `static/robots.txt`) when the real domain exists. The upstream
  Powermove domain is never claimed.

## Search and AI answer engines

- **Positioning and metadata**: `src/lib/site.ts` holds the headline, the home
  title and description, the page list, and the JSON-LD builders.
  `src/lib/Seo.svelte` writes each page's title, description, canonical,
  Open Graph, and JSON-LD.
- **Generated files**: `sitemap.xml`, `llms.txt`, and `llms-full.txt` are
  prerendered routes built from the same data (`src/routes/*/+server.ts`), so a
  new page in `PAGES` shows up everywhere. `static/robots.txt`
  allows crawlers and points at the sitemap.
- **FAQ**: `src/lib/faq.ts`. Keep answers short and self-contained; answer
  engines quote them one at a time.

## Binary assets that still show the upstream Powermove UI

These screenshots are captures of the upstream app and cannot be regenerated
until the rebranded app itself ships; they still show Powermove interface
branding and need fresh captures then:

- `static/editor-window.png` / `.webp` (the hero screenshot on the home page)
- `static/editor-hero.png` / `.webp`, `static/editor-screenshot.png`,
  `static/editor-1.png`, `static/editor-2.png` (currently unused)
- `static/launch.mp4` / `launch-poster.jpg` (unused launch video)
- `static/agent-lens-flare.jpg` (an effect render; no interface chrome)
- `design-references/2026-09-20/*.png` (upstream app captures used as
  references for the HTML previews)

## Deployment

`bun run build` writes a fully prerendered site to `build/` (`index.html` plus
hashed assets under `_app/`). It works on any static host (Netlify, Vercel
static, GitHub Pages, S3, nginx...). If Cloudflare Pages is chosen,
`@sveltejs/adapter-cloudflare` is a drop-in replacement for `adapter-static`
in `svelte.config.js`; the prerender settings stay the same.

`wrangler.jsonc` names the Worker `forge-www` and deliberately commits no
custom-domain routes; add them alongside the real domain when it exists.

Cloudflare Web Analytics is included only when `VITE_CF_BEACON_TOKEN` is set
at build time. Put it in the gitignored `apps/www/.env`. Builds without it
print a warning and ship no beacon.
