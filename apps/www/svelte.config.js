import adapter from '@sveltejs/adapter-static';
import { vitePreprocess } from '@sveltejs/vite-plugin-svelte';

/** @type {import('@sveltejs/kit').Config} */
const config = {
  preprocess: vitePreprocess(),
  kit: {
    // Every route is prerendered (see src/routes/+layout.ts), so the output in
    // build/ is plain HTML + assets that any static host can serve. No SPA
    // fallback: there are no client-only routes.
    adapter: adapter({
      pages: 'build',
      assets: 'build',
      fallback: undefined,
      precompress: false,
      strict: true,
    }),
    prerender: {
      // `/download` is handled dynamically at the edge by `worker.ts` (302 to latest DMG).
      handleHttpError({ path, message }) {
        if (path === '/download') return;
        throw new Error(message);
      },
    },
  },
};

export default config;
