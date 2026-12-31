use pm_kernel::project_io::{SharedWriteCoordinator, TrashHook};
pub fn coordinator() -> Option<SharedWriteCoordinator> {
    None
}
pub fn trash() -> TrashHook {
    TrashHook(std::sync::Arc::new(|_| {
        Err(std::io::ErrorKind::Unsupported.into())
    }))
}
