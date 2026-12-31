/* A round of notes: from the first a client writes until they press an answer, or have been quiet for a while. Whoever reads
   the link is told once for all of it. */
import { sql, type SQL } from 'drizzle-orm';
import type { Data, Db } from '../db/client';
import { reviewReaders } from '../access';
import { rowsOf } from '../db/list';
import { tell } from '../people';

export const QUIET_MS = 5 * 60_000;

/** Notes that something was written just now, at a link that is locked. */
export const stir = (tx: Db, reviewId: string) => tx.execute(sql`update reviews set round_since = coalesce(round_since, now()), round_last = now() where id = ${reviewId}::uuid`);

/** Ends the round of a link (`reviews r`) and tells of it: with their answer at once, otherwise only if they have been quiet for
    long enough. If not, answers with when they will have been. */
export async function endRound(tx: Db, where: SQL, answer?: { videoId: string; answer: 'approved' | 'changes' }): Promise<number | null> {
  const [round] = rowsOf<{ id: string; documentId: string; client: string; title: string; since: string | null; last: string | null }>(await tx.execute(sql`select r.id, r.document_id as "documentId", r.client, r.title, r.round_since as since, r.round_last as last from reviews r where r.ended_at is null and ${where} for update`));
  if (!round || !answer && !round.since) return null;
  const { since, last, ...about } = round, quiet = last ? new Date(last).getTime() + QUIET_MS : 0;
  // A timer and a clock needn't agree to the millisecond.
  if (!answer && quiet > Date.now() + 1000) return quiet;
  const its = sql`n.review_id = ${round.id}::uuid and v.review_id = n.review_id and v.id = n.video_id and v.state <> 'withdrawn'`, from = sql`${since}::timestamptz`;
  const wrote = since === null ? [] : rowsOf<{ videoId: string; number: number }>(await tx.execute(sql`select "videoId", number from (
      select n.video_id as "videoId", v.number, greatest(n.at, n.edited_at) as at from review_notes n, review_videos v where ${its}
      union all select n.video_id, v.number, a.at from review_replies a, review_notes n, review_videos v where ${its} and a.review_id = n.review_id and a.note_id = n.id
    ) said where at >= ${from} order by at desc`));
  await tx.execute(sql`update reviews set round_since = null, round_last = null where id = ${round.id}::uuid`);
  const [video] = answer ? rowsOf<{ videoId: string; number: number }>(await tx.execute(sql`select id as "videoId", number from review_videos where review_id = ${round.id}::uuid and id = ${answer.videoId}::uuid`)) : wrote;
  // All of it was taken back again.
  if (!video) return null;
  const readers = rowsOf<{ user_id: string }>(await tx.execute(sql`select who.user_id from reviews r cross join lateral ${reviewReaders} who where r.id = ${round.id}::uuid`)).map((row) => row.user_id);
  // Of an earlier video as well, they are counted where they are.
  const notes = wrote.filter(({ videoId }) => videoId === video.videoId).length;
  await tell(tx, readers, 'review_round', { review: { ...about, ...video, notes, answer: answer?.answer ?? null } });
  return null;
}

/** Rounds whose object never came back to end them. */
export async function endLateRounds(data: Data): Promise<void> {
  for (const { id } of rowsOf<{ id: string }>(await data.db.execute(sql`select id from reviews where ended_at is null and round_last < now() - interval '15 minutes'`))) await data.tx((tx) => endRound(tx, sql`r.id = ${id}::uuid`));
}
