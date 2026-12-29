/* A real code from a Worker nobody else uses yet: a version deployed at 0% answers only requests that name it.
   Asks it for a code, waits for the browser check if there is one, then signs in with the code and out again.

   bun run mail:check <version-id> <an address of ours> [https://cloud.trypowermove.com] */
interface Io { say: (line: string) => void; ask: (question: string) => string | null | Promise<string | null> }

export async function mailCheck(origin: string, version: string, email: string, { say, ask }: Io): Promise<void> {
  const call = async (path: string, body?: unknown, headers: Record<string, string> = {}) => {
    const response = await fetch(origin + path, { method: body ? 'POST' : 'GET', headers: { 'Content-Type': 'application/json', 'Cloudflare-Workers-Version-Overrides': `powermove-cloud="${version}"`, ...headers }, ...(body !== undefined && { body: JSON.stringify(body) }) });
    return { status: response.status, body: await response.json().catch(() => null) as any };
  };
  // Cloudflare says nothing when it doesn't have the version there: whoever answers must be the one that was asked.
  const answered = (await call('/health')).body?.version;
  if (answered !== version) throw new Error(`Version ${answered} answered. Is ${version} deployed (at 0%)? A new deployment takes a moment to be everywhere.`);
  let sent = await call('/v1/auth/email/send', { email });
  if (sent.body?.error === 'human_verification_required') {
    const { ticket } = sent.body;
    say(`Open this and pass the check: ${origin}/v1/human?ticket=${ticket}`);
    let clearance: string | undefined;
    for (const end = Date.now() + 5 * 60_000; !clearance && Date.now() < end;) {
      await new Promise((resolve) => setTimeout(resolve, 1_500));
      clearance = (await call('/v1/human/result', { ticket })).body?.clearance;
    }
    if (!clearance) throw new Error('Nobody passed the check in time.');
    sent = await call('/v1/auth/email/send', { email }, { 'X-Powermove-Human': clearance });
  }
  if (sent.status !== 200) throw new Error(`The code wasn't sent: ${sent.status} ${JSON.stringify(sent.body)}`);
  say('Sent. The mail comes from sign-in@mail.trypowermove.com.');
  const { status, body } = await call('/v1/auth/email/verify', { email, otp: (await ask('The code in it:'))?.trim() });
  if (status !== 200) throw new Error(`The code didn't sign in: ${status} ${JSON.stringify(body)}`);
  await call('/v1/auth/sign-out', {}, { Authorization: `Bearer ${body.token}` });
  say('Signed in with it, and out again.');
}

if (import.meta.main) {
  const [version, email, origin = 'https://cloud.trypowermove.com'] = process.argv.slice(2);
  if (!version || !email) throw new Error('bun run mail:check <version-id> <an address of ours>');
  try { await mailCheck(origin, version, email, { say: console.log, ask: prompt }); } catch (error) { console.error((error as Error).message); process.exit(1); }
  process.exit(0);
}
