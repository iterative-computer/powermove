/* v2 errors carry a code and, for some, a machine-readable reason: `{"error": {"code": "...", "reason": "..."}}`. The
   backend's own error text never reaches a v2 response body (app.ts maps v1 ApiErrors and unknown failures under /v2
   to codes too). */
export class V2Error extends Error {
  constructor(readonly status: 400 | 401 | 402 | 403 | 404 | 409 | 413 | 429 | 500 | 502 | 503, readonly code: string, readonly retryAfter?: number, readonly reason?: string) { super(code); }
}

/** A v2 error's response body. */
export const v2Body = (error: V2Error) => ({ error: { code: error.code, ...(error.reason && { reason: error.reason }) } });
