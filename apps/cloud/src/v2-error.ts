import type { LibraryError, SyncError } from '@powermove/registry/wire';

/* v2 errors carry a code and, for some, a machine-readable reason: `{"error": {"code": "...", "reason": "..."}}`. The
   backend's own error text never reaches a v2 response body (app.ts maps v1 ApiErrors and unknown failures under /v2
   to codes too). */
export class V2Error extends Error {
  constructor(readonly status: 400 | 401 | 402 | 403 | 404 | 409 | 410 | 413 | 422 | 429 | 500 | 502 | 503, readonly code: string, readonly retryAfter?: number, readonly reason?: string, readonly more?: Record<string, unknown>) { super(code); }
}

/** A refusal of push and pull that says more than a code (wire/sync.ts, wire/library.ts). */
export function syncError(error: SyncError | LibraryError): V2Error {
  const { code, ...more } = error;
  return new V2Error(SYNC_STATUS[code], code, undefined, undefined, more);
}
const SYNC_STATUS: Record<(SyncError | LibraryError)['code'], V2Error['status']> = {
  moved: 409, branch_exists: 409, branch_removed: 409, not_forward: 409, objects_missing: 422, needs_yes: 409, guest_extension: 403, guest_change: 409, extension_exists: 409, bad_extension: 422,
  plan_required: 402, payment_needed: 402, storage_full: 413, guest_storage_full: 413, parts_missing: 409, in_use: 409, proxies_only: 422, render_refused: 409, library_moved: 409, new_readers: 409,
};

/** A v2 error's response body. */
export const v2Body = (error: V2Error) => ({ error: { code: error.code, ...(error.reason && { reason: error.reason }), ...error.more } });
