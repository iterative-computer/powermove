/* What a review link keeps, and how it goes. Its files are its own (schema.ts): nothing here touches a project's, and
   nothing a project does touches these. A file without a link is nobody's, and the scheduled run deletes its bytes. */
import { sql, type SQL } from 'drizzle-orm';
import type { Data, Db } from '../db/client';
import { list, rowsOf } from '../db/list';
import { changed } from '../live';
import { HOLD_DAYS } from '../storage';

/** Days a video may be on its way. One whose app never came back is taken back after that. */
const MAKING_DAYS = 14;
/** Days a file that is up waits for `Ready`: as long as an upload may be taken up again. */
export const reviewLease = sql`now() + interval '3 days'`;
/** Files deleted at once, as many as R2 takes, and how long one run goes on with that. */
const BATCH = 1000, SWEEP_MS = 3 * 60_000;
/** What a lapse took goes for good after as many days (`BACK_DAYS` in lapse.ts). */
const TAKEN = sql`interval '2 days'`;

/** Notes that these links changed: whoever watches at one hears of it, and what it no longer shows can't be read from the
    next request on (link-object.ts). `where`: which of `reviews r`. */
export async function linksChanged(tx: Db, where: SQL): Promise<void> {
  for (const { id, link } of rowsOf<{ id: string; link: string }>(await tx.execute(sql`select r.id, r.secret_hash as link from reviews r where ${where}`))) { changed({ review: id }); changed({ link }); }
}

/** Ends links for good, with all that was sent to them and written there. */
export async function endReviews(tx: Db, where: SQL): Promise<void> {
  const gone = rowsOf<{ id: string }>(await tx.execute(sql`update reviews r set ended_at = now(), password = null, round_since = null where r.ended_at is null and ${where} returning r.id`)).map(({ id }) => id);
  if (!gone.length) return;
  await linksChanged(tx, sql`r.id::text in ${list(gone)}`);
  const its = sql`review_id::text in ${list(gone)}`;
  await tx.execute(sql`update review_files set review_id = null where ${its}`);
  await tx.execute(sql`update uploads set expires_at = now() - interval '1 second' where ${its}`);
  await tx.execute(sql`delete from review_videos where ${its}`);
  await tx.execute(sql`delete from review_visitors where ${its}`);
}
/** What ends with someone's place in a workspace: the links of projects only they have. A suspended one stays whole for whoever
    looks into it, and goes in the scheduled run once that is lifted. */
export const endReviewsOf = (tx: Db, userId: string, workspaceId?: string) => endReviews(tx, sql`r.project_id is null and r.suspended_at is null and r.by = ${userId} ${workspaceId ? sql`and r.workspace_id = ${workspaceId}::uuid` : sql``}`);

/** The links someone made of a project before it was in the cloud go along with it, as they asked: from then on everyone in it
    reads them, and they no longer end with their maker's place. */
export async function shareReviews(tx: Db, userId: string, project: { id: string; workspaceId: string; documentId: string }): Promise<void> {
  const mine = sql`r.project_id is null and r.ended_at is null and r.by = ${userId} and r.workspace_id = ${project.workspaceId}::uuid and r.document_id = ${project.documentId}`;
  const went = rowsOf<{ id: string }>(await tx.execute(sql`update reviews r set project_id = ${project.id}::uuid where ${mine} returning r.id`)).map(({ id }) => id);
  if (went.length) await linksChanged(tx, sql`r.id::text in ${list(went)}`);
}

/** Lets go of the files nothing at their link names any more. */
export const dropUnused = (tx: Db, reviewId?: string) => tx.execute(sql`update review_files f set review_id = null where ${reviewId ? sql`f.review_id = ${reviewId}::uuid` : sql`f.review_id is not null`} and f.leased_until is null
  and not exists (select 1 from review_videos v where v.review_id = f.review_id and f.id in (v.file_id, v.poster_id, v.strip_id)) and not exists (select 1 from review_notes n where n.review_id = f.review_id and n.still_id = f.id)`);

/** The scheduled run's part. Nothing of a video that is still being made goes: neither its pictures nor its file. */
export async function sweepReviews(data: Data, bucket: R2Bucket): Promise<void> {
  const { db } = data;
  await data.tx(async (tx) => {
    // Whoever made it is gone, and nobody else can see it.
    await endReviews(tx, sql`r.project_id is null and (r.by is null or not exists (select 1 from workspace_members m where m.workspace_id = r.workspace_id and m.user_id = r.by))
      and exists (select 1 from workspaces w where w.id = r.workspace_id and w.deleted_at is null and w.suspended_at is null) and r.suspended_at is null`);
    const late = rowsOf<{ id: string }>(await tx.execute(sql`update review_videos v set state = 'withdrawn', poster_id = null, strip_id = null where v.state = 'making' and v.at < now() - make_interval(days => ${MAKING_DAYS})
      and not exists (select 1 from uploads u where u.review_id = v.review_id) returning v.review_id as id`));
    if (late.length) await linksChanged(tx, sql`r.id::text in ${list(late.map(({ id }) => id))}`);
    await tx.execute(sql`update review_files f set leased_until = null where f.leased_until < now() and not exists (select 1 from review_videos v where v.review_id = f.review_id and v.state = 'making')`);
    await dropUnused(tx);
  });
  // As with footage: only once this run has made sure that nobody paid for it (lapse.ts).
  await db.execute(sql`update review_files f set review_id = null where f.taken_at < now() - ${TAKEN} and not exists (select 1 from storage_removals s join reviews r on r.id = f.review_id
    where s.workspace_id = r.workspace_id and s.sha256 = f.id::text and (s.confirmed_at is null or s.confirmed_at < now() - interval '1 hour'))`);
  // One that isn't an hour old may be a picture on its way to its link (links.ts).
  for (const until = Date.now() + SWEEP_MS; Date.now() < until;) {
    const gone = rowsOf<{ id: string; key: string }>(await db.execute(sql`select id, key from review_files where review_id is null and created_at < now() - interval '1 hour' limit ${BATCH}`));
    if (!gone.length) break;
    await bucket.delete(gone.map(({ key }) => key));
    await db.execute(sql`delete from review_files where id::text in ${list(gone.map(({ id }) => id))}`);
  }
  await db.execute(sql`delete from reviews r where r.ended_at < now() - make_interval(days => ${HOLD_DAYS}) and not exists (select 1 from uploads u where u.review_id = r.id)`);
}
