//! The walls of a machine that renders in the cloud (`docs/engine/walls.md`):
//! [`boxed`] starts one program with nothing but what it is given, and
//! [`calls`] is what that program may ask of the kernel. `pm-machine` puts
//! them up, and `pm-fetch` asks it to ([`control`]).
#![cfg(target_os = "linux")]

pub mod boxed;
pub mod calls;
pub mod cgroup;
pub mod control;
pub mod scratch;
pub mod sys;
