import { Hono } from 'hono';
import type { Env } from '../env';

export const health = new Hono<Env>().get('/', (c) =>
  // The version that answered: undefined, and so left out, but on Cloudflare.
  c.json({ ok: true as const, service: 'powermove-cloud' as const, version: c.env?.VERSION?.id }),
);
