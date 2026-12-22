import { nativeExample, surfaceWire } from "../eval/native-wire";

// Built before any test starts, so a cold Rust build is not interaction time.
surfaceWire();
nativeExample("pm-surface", "host_wire");
