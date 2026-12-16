/* v2 errors carry a code and, for some, a reason: `{"error": {"code": "...", "reason": "..."}}`. Aero's image errors
   also carry structured `detail` (a cause, the provider, its status and error code; never its text). The backend's
   own error text never reaches a v2 response body (app.ts maps v1 ApiErrors and unknown failures under /v2 to codes
   too). */
export type V2Status = 400 | 401 | 402 | 403 | 404 | 409 | 413 | 422 | 429 | 500 | 502 | 503 | 504;
export type V2Detail = Record<string, string | number>;
export class V2Error extends Error {
  constructor(readonly status: V2Status, readonly code: string, readonly retryAfter?: number, readonly reason?: string, readonly detail?: V2Detail) { super(code); }
}

/** A v2 error's response body. */
export const v2Body = (error: V2Error) => ({ error: { code: error.code, ...(error.reason && { reason: error.reason }), ...(error.detail && { detail: error.detail }) } });
