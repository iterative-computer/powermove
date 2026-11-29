# Support knowledge base

What Mallo (Powermove's support agent on Median) answers from, and the help center at
https://support.trypowermove.com (Median's public site on our domain). One topic per file, customer-facing, grounded
in the code and release notes: never a price, date, policy or capability that isn't real. Keep these current when the
product changes, then sync:

```sh
bun docs/support/sync.ts --check  # what a sync would change; changes nothing
bun docs/support/sync.ts          # needs `median login` on the iterative-computer workspace
```

Each file is a document titled by its first `# heading`, in the help center collection `COLLECTIONS` in sync.ts gives
it; a new file must be added there. The sync edits only documents whose text changed, keeps every document in its
collection and published, never unpublishes or deletes, and leaves documents from other sources (the site crawl,
learned answers) alone. Renaming a `# heading` makes a new document: delete the old one in Median. This README is not
loaded.

Sign-in on the help center is "Your app": `https://cloud.trypowermove.com/v1/support/site` (apps/cloud
`routes/support.ts`). The app's Help › Contact Support… signs the browser in through a one-time ticket; a plain
browser signs in with Google or an email code.
