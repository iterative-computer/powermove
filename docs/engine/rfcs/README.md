# Engine RFCs

These design records describe the original engine contracts. The native app
uses Rust types in process. The message bridge, handshake, generator and wire
fixtures have been retired. The table preserves the original contract numbers
used in validation errors. See [pm-protocol](../../../engine/crates/pm-protocol/src/lib.rs)
for the current modules.

| # | Contract | Module | RFC | Gates | Freezes at |
|---|---|---|---|---|---|
| 1 | `EvaluatedScene` | `scene` | [01](01-evaluated-scene.md) | Phase 1 | Phase 1 start |
| 2 | `FrameRequest` and `FrameDescriptor` | `frame` | [02](02-frame-request-and-descriptor.md) | Phase 2 | Phase 2 start |
| 3 | The `pm-gpu` interop trait | `interop` | [03](03-gpu-interop.md) | Phase 2 | Phase 2 start |
| 4 | Color | `color` | [04](04-color.md) | Phase 2 | Phase 2 start |
| 5 | Patches (message envelope) | `patch` | [05](05-patches.md) | Phase 1 | Phase 1 start |
| 6 | The playback clock | `clock` | [06](06-playback-clock.md) | Phase 2 | Phase 2 start |
| 7 | Errors and isolation | `error` | [07](07-errors-and-isolation.md) | Phase 2 | Phase 2 start |
| 8 | Budget leases | `lease` | [08](08-budget-leases.md) | Phase 2 | Phase 2 start |
| 9 | Protocol codec and code generation | `envelope`, `codec`, `version`, `common` | [09](09-protocol-codec.md) | Phase 1 | Phase 1 start |
| 10 | Definition snapshots and lifecycle | `definitions` | [10](10-definition-snapshots.md) | Phase 2 | Phase 2 start |
| 11 | Blender jobs, snapshot, surface format | `blender` | [11](11-blender-jobs.md) | Phase 2 | Phase 3a start |
| 12 | Priority classes and agent frame requests | `priority` | [12](12-priority-and-agent-frames.md) | Phase 2 | Phase 2 start |
| 13 | GPU time slicing and deadline signals | `slicing` | [13](13-gpu-time-slicing.md) | Phase 2 | Phase 2 start |
| 14 | Host services | `host` | [14](14-host-services.md) | Phase 2 | Phase 2 start |
| 15 | The headless document host interface | `document_host` | [15](15-document-host.md) | Phase 2 | Phase 3c start |
| 16 | The render transport (extends 2 and 14) | `snapshot` | [16](16-render-transport.md) | Phase 3c | Phase 3c (TypeScript interfaces frozen for the 3c lanes) |
