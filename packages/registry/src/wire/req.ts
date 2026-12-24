import { z } from 'zod';

/* What the route schemas are made of; not part of the package's own names. */
export const Empty = z.object({});
export const Ok = z.object({ ok: z.literal(true) });
export const NoContent = z.void();
export function Req<P extends z.ZodType = typeof Empty, Q extends z.ZodType = typeof Empty, B extends z.ZodType = typeof Empty>(params?: P, query?: Q, body?: B) {
  return z.object({ params: (params ?? Empty) as P, query: (query ?? Empty) as Q, body: (body ?? Empty) as B });
}
