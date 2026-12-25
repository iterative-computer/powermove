# Powermove native engine

Rust workspace for the native engine. The design and plan are in
[`docs/rust-engine.md`](../docs/rust-engine.md).

```sh
source engine/env.sh        # pinned toolchain (rustup, see rust-toolchain.toml)
cd engine && cargo build
```

Tests that need optimised code (the renderer's, above all) build about ten times
sooner after an edit with `--profile fast` than with `--release`:

```sh
cargo test --profile fast -p pm-studio --test environments
```

Keep `--release` for timings you will quote and for anything that ships.

Crates map to the plan's crate table (section 4). Contracts live in `pm-protocol`
with RFCs in `docs/engine/rfcs/`.
