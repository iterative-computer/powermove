# TypeScript checker artifact

`typescript-5.9.3.js` is the unmodified `lib/typescript.js` of the npm package
`typescript@5.9.3` (the version `apps/native/js/v4` pins); `LICENSE.txt` is its
Apache-2.0 license. `lib.es2022.d.ts` is `lib.es2022.d.ts` and every lib file it
references from the same package, concatenated with their `/// <reference>`
lines removed (the checker runs with `noLib` and this one file).

`host.js` is ours: it runs TypeScript's checker in strict mode over that lib,
a run's `pm` declarations and one agent script, inside V8 (`src/checker.rs`).

- typescript.js SHA-256: `3ae902c92cc44dace175c0e69e13a4b0899f6983c6121d76b9ab8dd5795e7675`
