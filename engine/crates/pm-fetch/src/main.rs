//! `pm-fetch`: the one part of a machine that renders in the cloud that
//! speaks with anyone. It turns the ticket in its order into a pass, brings
//! the files, has the walls tried and the video drawn behind them, and sends
//! that back (`docs/engine/walls.md`). `pm-machine` starts it, and ends the
//! machine's work when it ends.
//!
//! What it says of itself is a number, and what it hears of the renderer is
//! numbers. It never looks into the video.

#[cfg(target_os = "linux")]
mod files;
#[cfg(target_os = "linux")]
mod job;
#[cfg(target_os = "linux")]
mod lines;
#[cfg(target_os = "linux")]
mod server;

fn main() {
    #[cfg(target_os = "linux")]
    std::process::exit(job::main());
    #[cfg(not(target_os = "linux"))]
    std::process::exit(2);
}
