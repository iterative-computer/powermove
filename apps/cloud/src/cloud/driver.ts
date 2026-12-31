/* One object for all renders in the cloud. It keeps nothing: it only comes back, by its alarm, for as long as `tick` has
   something to do, and whenever a route pokes it. If it is ever lost, the next poke or the scheduled run goes on. */
import type { Data } from '../db/client';
import { dataFor } from '../db/client';
import { tellingAfter } from '../live';
import { refusal } from '../mark';
import { doorOf } from './door';
import { tick } from './drive';

/** All of a DurableObjectState there is here. */
export type Alarm = { storage: Pick<DurableObjectStorage, 'setAlarm' | 'deleteAlarm'> };
/** How long after one that failed; and a break this long means that machines may have called in vain. */
const FAILED_MS = 15_000, BREAK_MS = 60_000;

export class CloudRenders {
  private poked = false;
  private since = new Date();
  private last = 0;
  constructor(private readonly ctx: Alarm, private readonly env: CloudflareBindings, private readonly open: () => Data = () => dataFor(env)) {}

  async fetch(_request?: Request): Promise<Response> {
    this.poked = true;
    await this.ctx.storage.setAlarm(Date.now());
    return new Response(null, { status: 204 });
  }

  async alarm(): Promise<void> {
    this.poked = false;
    if (Date.now() - this.last > BREAK_MS) this.since = new Date();
    let wait: number | null = FAILED_MS;
    try {
      const data = this.open();
      try {
        if ((await refusal(this.env, data)).length) throw new Error('misconfigured');
        await tellingAfter(this.env, this.open, async () => { wait = await tick(data, this.env, doorOf(this.env), this.since); });
        this.last = Date.now();
      } finally { await data.end(); }
    } catch (error) { console.error('cloud: tick', (error as Error)?.name); }
    if (this.poked) wait = 0;
    if (wait === null) await this.ctx.storage.deleteAlarm();
    else await this.ctx.storage.setAlarm(Date.now() + wait);
  }
}

/** Something changed that a render may go on from. Never throws: it is looked at anyway, later. */
export async function poke(env: CloudflareBindings): Promise<void> {
  const all = env.CLOUD_RENDERS;
  if (all) await all.get(all.idFromName('all')).fetch('https://cloud/', { method: 'POST' }).catch((error: unknown) => console.error('cloud: poke', (error as Error)?.name));
}
