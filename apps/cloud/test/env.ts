import type { Data } from '../src/db/client';
import { FakeR2 } from './r2';
import { PRICING_JSON } from './pricing';
export class FakeEmail {
  outbox: Array<{ to: string; from: string; subject: string; html: string; text: string }> = [];
  async send(message: { to: string; from: string; subject: string; html: string; text: string }): Promise<{ messageId: string }> {
    this.outbox.push(message);
    return { messageId: String(this.outbox.length) };
  }
}
export function makeEnv(_data:Data):CloudflareBindings { return { DATABASE_URL:'postgresql://localhost/test', BETTER_AUTH_SECRET:'test-secret-at-least-32-characters-long', APP_ORIGIN:'https://cloud.trypowermove.com', ADMIN_ORIGIN:'https://admin.trypowermove.com', HANDLE_MAIL_DOMAIN:'users.trypowermove.com', EMAIL_FROM:'Powermove <sign-in@trypowermove.com>', EMAIL:new FakeEmail(), OBJECTS:new FakeR2(), TARS:new FakeR2(), ICONS:new FakeR2(), MEDIA:new FakeR2(), RL_UPLOAD:{limit:async()=>({success:true})} as RateLimit, RL_AUTH:{limit:async()=>({success:true})} as RateLimit, RL_ADMIN:{limit:async()=>({success:true})} as RateLimit, RL_AERO:{limit:async()=>({success:true})} as RateLimit, RL_STORE:{limit:async()=>({success:true})} as RateLimit, RL_SYNC:{limit:async()=>({success:true})} as RateLimit, AERO_PRICING: PRICING_JSON }; }
/** A request's execution context, and all that its requests left to be done after they were answered. */
export function afterwards() {
  const waiting: Promise<unknown>[] = [];
  return { ctx: { waitUntil: (promise: Promise<unknown>) => { waiting.push(promise); }, passThroughOnException() {}, props: {} } as unknown as ExecutionContext, done: async () => { while (waiting.length) await waiting.shift(); } };
}
