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
    if !path.symlink_metadata()?.is_file() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    trash_item(path)?;
    Ok(path.to_owned())
}

/// A file or a folder to the desktop's trash; where that can't be, it stays.
pub fn trash_item(path: &Path) -> io::Result<()> {
    let item = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    pollster::block_on(ashpd::desktop::trash::trash_file(&item)).map_err(io::Error::other)
}
