import { sql, type SQL } from 'drizzle-orm';

/** The single definition of release reachability: what the Store may show, and to whom. */
export function hasReleaseReference(sha: SQL, visibility?: SQL): SQL {
  return sql`exists (
    select 1 from release_objects ro
    join releases rel on rel.id = ro.release_id
    join repos repo on repo.id = rel.repo_id
    where ro.sha = ${sha} ${visibility ? sql`and (${visibility})` : sql``}
  )`;
}

/** Whether anything still needs the object: a Store release, a workspace or a project. Cleanup, and what counts as nobody's, ask this. */
export const hasReference = (sha: SQL): SQL => sql`(${hasReleaseReference(sha)}
  or exists (select 1 from workspace_objects wo where wo.sha = ${sha}) or exists (select 1 from project_objects po where po.sha = ${sha}))`;
