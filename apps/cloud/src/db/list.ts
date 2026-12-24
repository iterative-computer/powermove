import { sql, type SQL } from 'drizzle-orm';

/** Many values as one parameter: thousands of hashes stay one short statement. Use as `x in ${list(values)}`. */
export const list = (values: Iterable<string>): SQL => sql`(select jsonb_array_elements_text(${JSON.stringify([...values])}::jsonb))`;
/** Rows as one parameter, for `insert ... select` and joins: `from ${rows(items, 'sha text, size int')}`, named `r`. */
export const rows = (items: readonly object[], columns: string): SQL => sql`jsonb_to_recordset(${JSON.stringify(items)}::jsonb) as r(${sql.raw(columns)})`;

/** A raw statement's rows, whichever driver ran it. */
export function rowsOf<T>(result: unknown): T[] {
  return (Array.isArray(result) ? result : (result as { rows: T[] }).rows) as T[];
}
