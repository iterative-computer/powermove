import { betterAuth } from 'better-auth';
import { drizzleAdapter } from 'better-auth/adapters/drizzle';
import { bearer, emailOTP, genericOAuth, oneTimeToken, username } from 'better-auth/plugins';
import { and, eq, gt, ne } from 'drizzle-orm';
import { type Data, type Db, tables } from './db/client';
import { HANDLE_RE, isReserved } from './handles';
import { session as sessions } from './db/auth-schema';
import { tell } from './people';
import { deliver, otpEmail } from './email';

/** Tells an account that is signed in elsewhere about a new sign-in. A sign-in never fails for it. */
async function tellSignedIn(db: Db, session: { id: string; userId: string; userAgent?: string | null }) {
  try {
    const [other] = await db.select({ id: sessions.id }).from(sessions).where(and(eq(sessions.userId, session.userId), ne(sessions.id, session.id), gt(sessions.expiresAt, new Date()))).limit(1);
    if (other) await tell(db, [session.userId], 'signed_in', session.userAgent ? { from: session.userAgent.slice(0, 200) } : {});
  } catch (error) { console.error('sign-in notice', (error as Error)?.name); }
}
export function createAuth(data: Data, env: CloudflareBindings, trackOtpDelivery?: (delivery: Promise<boolean>) => void) {
  return betterAuth({
    database: drizzleAdapter(data.authDb(), { provider: 'pg', schema: tables }),
    baseURL: env.APP_ORIGIN,
    basePath: '/v1/auth',
    secret: env.BETTER_AUTH_SECRET,
    emailAndPassword: { enabled: false },
    plugins: [
      ...(env.GOOGLE_CLIENT_ID && env.GOOGLE_CLIENT_SECRET ? [genericOAuth({ config: [{
        providerId: 'google',
        discoveryUrl: env.GOOGLE_DISCOVERY_URL ?? 'https://accounts.google.com/.well-known/openid-configuration',
        clientId: env.GOOGLE_CLIENT_ID,
        clientSecret: env.GOOGLE_CLIENT_SECRET,
        scopes: ['openid', 'email', 'profile'],
        pkce: true,
        redirectURI: `${env.APP_ORIGIN}/v1/auth/oauth2/callback/google`,
      }] })] : []),
      username({
        minUsernameLength: 2,
        maxUsernameLength: 39,
        usernameValidator: (h) => HANDLE_RE.test(h) && !isReserved(h),
        immutableUsername: true,
      }),
      emailOTP({
        expiresIn: 300,
        otpLength: 6,
        allowedAttempts: 3,
        storeOTP: 'hashed',
        sendVerificationOTP: async ({ email, otp }) => {
          const delivery = (async () => {
            if (env.DEV_LOG_OTP === '1') {
              console.log(`OTP for ${email}: ${otp}`);
              return true;
            }
            if (env.OTP_SENDER) {
              await env.OTP_SENDER(email, otp);
              return true;
            }
            return deliver(env, email, otpEmail(otp));
          })().catch(() => false);
          trackOtpDelivery?.(delivery);
          await delivery;
        },
      }),
      bearer(),
      oneTimeToken({ expiresIn: 3, storeToken: 'hashed' }),
    ],
    session: { expiresIn: 60 * 60 * 24 * 90 },
    databaseHooks: { session: { create: { after: async (session) => { await tellSignedIn(data.authDb(), session); } } } },
    // Google's state stays single-use and bound to its verification row; the
    // browser cookie check is off because some browsers load the start link
    // twice, and the cookie from the second load breaks the first flow. The
    // desktop and web hand-offs are bound by their own PKCE verifier instead.
    account: { accountLinking: { enabled: true, trustedProviders: ['google'] }, skipStateCookieCheck: true },
  });
}
