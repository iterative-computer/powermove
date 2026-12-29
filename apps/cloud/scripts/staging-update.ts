/* Puts an update of Powermove Staging where the installed ones look: the archive first, then the feed that names it, so a
   feed never names what isn't there. Run by scripts/staging at the top of the repository.

   PM_ENVIRONMENT=staging bun scripts/staging-update.ts <folder with one .zip and its appcast.xml> */
import { readdirSync, readFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { checkBucket, key, onlyStaging, origins, stagingBucket } from './lib/environment';

onlyStaging();
const KEEP = 3;
const from = resolve(process.argv[2] ?? ''), names = readdirSync(from);
const archives = names.filter((name) => /^Powermove-Staging-[1-9]\d*\.zip$/.test(name));
if (archives.length !== 1 || !names.includes('appcast.xml')) throw new Error(`${from} holds no update.`);
const archive = archives[0]!, feed = readFileSync(join(from, 'appcast.xml'), 'utf8'), { app } = origins(), at = `${app}/v1/updates`;
if (!feed.includes(`url="${at}/${archive}"`)) throw new Error('The feed names another archive. Nothing was done.');
const { name, client } = stagingBucket('UPDATES'), number = (file: string) => Number(/-(\d+)\.zip$/.exec(file)?.[1] ?? 0);
await checkBucket(name, client);

const there = await client.exists('appcast.xml') ? Number(/<sparkle:version>(\d+)</.exec(await client.file('appcast.xml').text())?.[1]) : 0;
if (there >= number(archive)) throw new Error(`Build ${there} is there already: an app only takes a newer one. Nothing was done.`);
await client.write(archive, Bun.file(join(from, archive)));
const size = Bun.file(join(from, archive)).size;
if ((await client.stat(archive)).size !== size) throw new Error('The archive didn\'t arrive whole. The feed still names the update before.');
await client.write('appcast.xml', feed);

/* As an installed app asks, and as anyone else would. */
const ask = (file: string, headers: Record<string, string> = {}) => fetch(`${at}/${file}`, { headers });
const mine = { 'X-Powermove-Update-Key': key('update.key') };
const served = await ask('appcast.xml', mine), zip = await ask(archive, mine);
if (await served.text() !== feed) throw new Error('The server gives out another feed than the one just put there.');
if (zip.status !== 200 || Number(zip.headers.get('content-length')) !== size) throw new Error('The server doesn\'t give out the archive.');
await zip.body?.cancel();
for (const file of ['appcast.xml', archive]) if ((await ask(file)).status !== 404) throw new Error(`${file} is given out without the key.`);

const old = ((await client.list()).contents ?? []).map((one) => one.key).filter((one) => /^Powermove-Staging-\d+\.zip$/.test(one)).sort((a, b) => number(b) - number(a)).slice(KEEP);
for (const one of old) await client.delete(one);
console.log(`Build ${number(archive)} is there for every installed Powermove Staging${there ? ` (it was ${there})` : ''}.`);
