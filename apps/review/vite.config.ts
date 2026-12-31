import { createReadStream, statSync } from 'node:fs';
import { join, normalize } from 'node:path';
import { svelte } from '@sveltejs/vite-plugin-svelte';
import { defineConfig, type Plugin } from 'vite';

/* `bun run dev` shows the page over an in-memory stand-in for the server: http://localhost:5189/?demo (see
   src/page/stand-in.ts). `bun run dev -- --mode worker` goes to the local Worker instead, at any link of its own. Its films
   are what `src/page/check/films.mjs` made beside itself, or a folder of your own in REVIEW_FILMS. */
const films = (folder: string): Plugin => ({
  name: 'films',
  configureServer(server) {
    server.middlewares.use('/films', (req, res) => {
      const path = join(folder, normalize(decodeURIComponent((req.url ?? '').split('?')[0]!)));
      let size = 0;
      try { size = statSync(path).size; } catch { res.statusCode = 404; return void res.end(); }
      const [, from = '', to = ''] = /bytes=(\d*)-(\d*)/.exec(req.headers.range ?? '') ?? [];
      const start = from ? +from : 0, end = Math.min(to ? +to : size - 1, start + 4 * 1024 * 1024, size - 1);
      res.writeHead(req.headers.range ? 206 : 200, {
        'Content-Type': path.endsWith('.mp4') ? 'video/mp4' : 'image/jpeg', 'Accept-Ranges': 'bytes', 'Cache-Control': 'no-store',
        ...(req.headers.range ? { 'Content-Range': `bytes ${start}-${end}/${size}`, 'Content-Length': end - start + 1 } : { 'Content-Length': size }),
      });
      createReadStream(path, req.headers.range ? { start, end } : {}).pipe(res);
    });
  },
});

export default defineConfig(({ mode }) => ({
  plugins: [svelte(), films(process.env.REVIEW_FILMS ?? join(import.meta.dirname, 'src/page/check/.films'))],
  build: {
    target: 'es2022', modulePreload: { polyfill: false }, assetsInlineLimit: 0,
    // Always these names, asked about each time (`no-cache`). A deploy keeps nothing of the one before it, so with a new name for
    // every build, a page that began to load just before one, or an older copy of it, would find no script and no styles.
    rollupOptions: { output: { entryFileNames: '[name].js', chunkFileNames: '[name].js', assetFileNames: '[name][extname]' } },
  },
  server: {
    port: 5189, strictPort: true, host: 'localhost',
    ...(mode === 'worker' && { proxy: { '/api': { target: process.env.REVIEW_WORKER ?? 'http://localhost:8789', ws: true } } }),
  },
}));
