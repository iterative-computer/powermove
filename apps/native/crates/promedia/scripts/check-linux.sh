#!/usr/bin/env bash
# Validate this owned lane without changing the out-of-lane native lockfile.
set -euo pipefail
repo=$(git rev-parse --show-toplevel)
mkdir -p "$repo/work"
validation_root=$(mktemp -d "$repo/work/pm-promedia.XXXXXXXX")
mkdir -p "$validation_root/apps/native/crates"
cp -R "$repo/apps/native/crates/promedia" "$validation_root/apps/native/crates/"
# Use the real engine workspace for inherited manifests and shader includes.
ln -s "$repo/engine" "$validation_root/engine"
cp "$repo/apps/native/Cargo.lock" "$validation_root/apps/native/Cargo.lock"
cat > "$validation_root/apps/native/Cargo.toml" <<'MANIFEST'
[workspace]
resolver = "3"
members = ["crates/promedia"]
[workspace.package]
version = "0.1.0"
edition = "2024"
license = "AGPL-3.0-or-later"
MANIFEST
cd "$validation_root/apps/native"
# Keep registry dependencies at the seed lock's versions; add the new workspace
# package and prune unreachable packages only in this disposable workspace.
cargo update --quiet --workspace
cargo fmt -p pm-promedia -- --check
cargo test --locked -p pm-promedia
cargo clippy --locked -p pm-promedia --all-targets -- -D warnings
printf 'Validation snapshot: %s\n' "$validation_root"
