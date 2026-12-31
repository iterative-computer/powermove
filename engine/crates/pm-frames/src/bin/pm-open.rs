//! `pm-open <folder> <n>`: opens the folder's files for a `pm-movie` that
//! doesn't, over `n` connections it was started with
//! (`docs/engine/walls.md`). It ends when the other side does.

use std::path::Path;
use std::process::ExitCode;

use pm_frames::link;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [folder, links] = args.as_slice() else {
        eprintln!("pm-open <folder> <connections>");
        return ExitCode::from(2);
    };
    let links = links.parse().map_err(std::io::Error::other).and_then(link::handed);
    let served = links
        .map_err(|e| e.to_string())
        .and_then(|links| link::serve(Path::new(folder), links).map_err(|e| e.to_string()));
    match served {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("pm-open: {e}");
            ExitCode::FAILURE
        }
    }
}
