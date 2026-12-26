/* What deploy-guard.ts is to production, for staging: only scripts/staging deploys it, which sets PM_DEPLOY after its own checks. */
import { guard, type Target } from './deploy-guard';

export const STAGING: Target = { name: 'staging', unasked: 'staging is deployed by scripts/staging', main: false };
if (import.meta.main) guard(STAGING);
