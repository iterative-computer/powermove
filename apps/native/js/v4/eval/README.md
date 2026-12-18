# v4 API evaluation

The 40 briefs in `tasks.ts` check that the public v4 API can express real
panels. Each has an extension in `../examples/tasks/` written only against the
package's exports, hooks and components.

- `extensions.ts` runs those extensions and checks their behaviour.
- `scenarios.tsx` holds the fixture panels for the reconciler and the owner
  briefs, which cross the real Rust host router with synthetic project data.
- `native-wire.ts` builds the Rust examples that validate every commit.

```sh
bun test eval                                  # both, against the Rust validators
bun eval/runner.ts --include-held-out --wire   # all briefs, as a JSON summary
bun eval/runner.ts --scaffold                  # the fixture panels instead
bun eval/panel-bench.tsx                       # large-list timings
```

Results cover behaviour and the wire protocol. They say nothing about how a
panel looks or how macOS draws it.
