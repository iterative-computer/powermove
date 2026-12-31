import { WorkerEntrypoint } from 'cloudflare:workers';
import { createApp } from './app';
import { dataFor } from './db/client';
import { gc } from './gc';
import { createReviewPage } from './routes/review-page';
const app = createApp({ data: dataFor }), reviewPage = createReviewPage({ data: dataFor });
export { AeroCall } from './aero/call';
export { Live } from './live-object';
export { CloudRenders } from './cloud/driver';
export { ReviewLink } from './reviews/link-object';
/** What the page of review links gets here (apps/review), and all it does. */
export class ReviewPages extends WorkerEntrypoint<CloudflareBindings> {
  override fetch(request: Request): Promise<Response> { return Promise.resolve(reviewPage.fetch(request, this.env, this.ctx)); }
}
export type { AppType } from './app';
export default { fetch: app.fetch, scheduled: gc, request: app.request.bind(app) };
