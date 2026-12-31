use pm_kernel::project_io::{SharedWriteCoordinator, TrashHook};
use std::{
    fs::OpenOptions,
    io,
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    sync::Arc,
};

pub fn coordinator() -> Option<SharedWriteCoordinator> {
    None
}

pub fn trash() -> TrashHook {
    TrashHook(Arc::new(move_to_trash))
}

/// The portal takes a descriptor and returns no destination. A declined
/// request leaves the version in place for the kernel to report.
fn move_to_trash(path: &Path) -> io::Result<PathBuf> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    pollster::block_on(ashpd::desktop::trash::trash_file(&file)).map_err(io::Error::other)?;
    Ok(path.to_owned())
}
