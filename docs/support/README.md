# Support knowledge base

What Mallo (Powermove's support agent on Median) answers from. One topic per file, customer-facing, grounded in the
code and release notes: never a price, date, policy or capability that isn't real. Keep these current when the
product changes, then sync:

```sh
bun docs/support/sync.ts          # needs `median login` on the iterative-computer workspace
```

The sync writes each file as a document titled by its first `# heading`, edits the one already there, and leaves
documents from other sources (the site crawl, learned answers) alone. This README is not loaded.
