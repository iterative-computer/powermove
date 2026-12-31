interface CloudflareBindings {
  /** PostHog (the desktop app's project): host and public project key. See telemetry.ts. */
  POSTHOG_HOST?: string;
  POSTHOG_KEY?: string;
  /** '1' lets a non-production Worker send PostHog events. */
  POSTHOG_LOCAL?: string;
  /** 'production' (wrangler.jsonc), 'staging' (wrangler.staging.jsonc) or 'development' (.dev.vars). See production.ts. */
  ENVIRONMENT?: string;
  /* Staging only (staging.ts). STAGING_PEOPLE is a secret: the addresses that may use it, and theirs with +anything.
     UPDATES holds the app's updates, given out to whoever has UPDATE_KEY (a secret, and in the app). COMMIT, BUILD (how
     many commits it has behind it) and DEPLOYED_AT say what is deployed. */
  STAGING_PEOPLE?: string;
  UPDATES?: R2Bucket;
  UPDATE_KEY?: string;
  COMMIT?: string;
  BUILD?: string;
  DEPLOYED_AT?: string;
  DATABASE_URL: string;
  LOCAL_POSTGRES?: string;
  BETTER_AUTH_SECRET: string;
  GOOGLE_CLIENT_ID?: string;
  GOOGLE_CLIENT_SECRET?: string;
  GOOGLE_DISCOVERY_URL?: string;
  /* Mail (email.ts). LOOPS_API_KEY is a secret; the templates' ids are what `bun run loops:templates` prints. */
  LOOPS_API_KEY?: string;
  LOOPS_CODE_TEMPLATE?: string;
  LOOPS_MESSAGE_TEMPLATE?: string;
  /** Development only: the tests' fake Loops (loopback hosts only). */
  LOOPS_API_BASE?: string;
  DEV_LOG_OTP?: string;
  OTP_SENDER?: (email: string, otp: string) => Promise<void>;
  TURNSTILE_ENABLED?: string;
  TURNSTILE_CLEARANCE_DAYS?: string;
  TURNSTILE_SITE_KEY?: string;
  TURNSTILE_SECRET_KEY?: string;
  /* Billing (v2). Secrets: STRIPE_SECRET_KEY, STRIPE_WEBHOOK_SECRET. Prices by id, or found by lookup key. */
  STRIPE_SECRET_KEY?: string;
  STRIPE_WEBHOOK_SECRET?: string;
  STRIPE_PRICE_AEROLITE?: string;
  COMP_COUPONS?: string;
  STRIPE_PRICE_AERO?: string;
  /** The extra usage pack's exact price id (src/billing/packs.ts); without one, extra usage isn't sold. */
  STRIPE_PRICE_EXTRA_USAGE?: string;
  STRIPE_PRICE_STORAGE?: string;
  /** The Customer Portal's settings (bpc_…), for an account whose dashboard has no default ones: staging's sandbox. */
  STRIPE_PORTAL?: string;
  /** `1` lets a lapse take footage out of the cloud (lapse.ts). Anything else: it only says what it would take. */
  STORAGE_REMOVAL?: string;
  /** Development only: the local fake Stripe (loopback hosts only). */
  STRIPE_API_BASE?: string;
  /* Aero inference. Secrets: OPENAI_API_KEY, ANTHROPIC_API_KEY. Base URLs point at the local simulator. */
  OPENAI_API_KEY?: string;
  ANTHROPIC_API_KEY?: string;
  AERO_OPENAI_BASE_URL?: string;
  AERO_ANTHROPIC_BASE_URL?: string;
  /* Powermove Cloud transcription (routes/transcribe.ts). Secret: ELEVENLABS_API_KEY. The base URL points at the
     local simulator (development only, loopback hosts only). */
  ELEVENLABS_API_KEY?: string;
  ELEVENLABS_BASE_URL?: string;
  /** One Durable Object per Aero call (src/aero/call.ts): it owns the provider stream and settles the call. */
  AERO_CALLS?: DurableObjectNamespace;
  /** One Durable Object per account (src/live-object.ts): the lines its apps hear changes on. */
  LIVE?: DurableObjectNamespace;
  /** One Durable Object per review link (src/reviews/link-object.ts): what may be watched there, and who does. */
  REVIEW_LINKS?: DurableObjectNamespace;
  /** Per-IP edge limit for Aero and billing (Workers Rate Limiting). */
  RL_AERO?: RateLimit;
  /** The most Aero may spend across all accounts in a UTC day, in USD (default 50). */
  AERO_GLOBAL_DAILY_USD?: string;
  /** What Aero costs, a secret (aero/pricing.ts has the shape). */
  AERO_PRICING?: string;
  /** What rendering in the cloud costs and may take, a secret (cloud/settings.ts has the shape). Without it there is none. */
  CLOUD_RENDER?: string;
  /** One Durable Object for all renders in the cloud (src/cloud/driver.ts): it goes on with them when nobody asks. */
  CLOUD_RENDERS?: DurableObjectNamespace;
  /** Where machines come from (cloud/door.ts), given by tests. */
  MACHINES?: import('./cloud/door').Door;
  /** Mails sent across all addresses in a UTC day (default 5,000). */
  EMAIL_DAILY_LIMIT?: string;
  /* Support (Median). MEDIAN_KEY is a secret (median_key_…): it signs the widget identity and verifies Median's tool
     calls. MEDIAN_TOOLS_URL is the tools route's public address. */
  MEDIAN_KEY?: string;
  MEDIAN_TOOLS_URL?: string;
  /** The help site (Median's public site on our domain). Defaults to https://support.trypowermove.com. */
  SUPPORT_SITE_URL?: string;
}
