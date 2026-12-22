# TypeScript checker artifact

`typescript-5.9.3.min.js.zst` is `lib/typescript.js` from the npm package
`typescript@5.9.3` (the version `apps/native/js/v4` pins), whitespace-minified
with `Bun.Transpiler({ loader: "js", minifyWhitespace: true, deadCodeElimination: true })`
and compressed with `zstd -19`; `LICENSE.txt` is its Apache-2.0 license.
`lib.es2022.d.ts.zst` is `lib.es2022.d.ts` and every lib file it references
from the same package, concatenated with their `/// <reference>` lines removed
(the checker runs with `noLib` and this one file) and compressed with `zstd -19`.

`host.js` is ours: it runs TypeScript's checker in strict mode over that lib,
a run's `pm` declarations and one agent script, inside V8 (`src/checker.rs`).

- upstream `typescript.js` SHA-256: `3ae902c92cc44dace175c0e69e13a4b0899f6983c6121d76b9ab8dd5795e7675`
- `typescript-5.9.3.min.js.zst` SHA-256: `4bb95c09c6a3d7eb1998a1ba71b59aed92a962a8631fd1a8526cf83050223092`
- `lib.es2022.d.ts.zst` SHA-256: `68f4622eeeb809dc98ecd27004424ee5aedd7f6e2b1bb43aed7df9611c5d7799`
