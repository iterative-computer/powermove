/* Drizzle writes a column straight into a selected expression without its table's name when the query has one table, so a
   subquery that means the outer row reads its own: every subquery passes the outer row's columns through `outer`. */
import { expect, test } from 'bun:test';
import { Glob } from 'bun';
import { resolve } from 'node:path';

test('no subquery names a column of the query around it without `outer`', async () => {
  const src = resolve(import.meta.dir, '../src'), bare: string[] = [];
  let subqueries = 0;
  for await (const file of new Glob('**/*.ts').scan(src)) {
    const text = await Bun.file(`${src}/${file}`).text();
    for (const [whole] of text.matchAll(/sql(?:<[^>`]*>)?`\s*\(?\s*(?:not )?(?:exists\s*)?\(\s*select\b(?:[^`$]|\$\{[^}`]*\}|\$(?!\{))*/g)) {
      subqueries++;
      // `table.column`, both plain names: a value of ours is written `${access.workspaceId}::uuid`.
      for (const [, name] of whole.matchAll(/\$\{(\w+\.\w+)\}(?!::)/g)) if (!/^(caller|c|s|access|ctx|options|payer)\./.test(name!)) bare.push(`${file}: ${name}`);
    }
  }
  expect(subqueries).toBeGreaterThan(10);
  expect(bare).toEqual([]);
});
