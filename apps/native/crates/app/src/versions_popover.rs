//! The Aero sample publishes its model through its existing toolbar slot.
//! AppKit owns the transient window. Send input through the same generation
//! and revision checks as a normal surface click.
use block2::RcBlock;
use objc2::{msg_send, rc::Retained, runtime::NSObject};
use objc2_app_kit::NSWindow;
use objc2_foundation::NSString;
use pm_builtins::{Builtins, Publication};
use pm_surface::events::EventDetail;
use std::{path::Path, sync::Arc};

pub const SLOT: &str = "aero-review@slot:toolbar.popover";

unsafe extern "C" {
    fn pm_versions_popover() -> *mut NSObject;
}

pub struct VersionsPopover(Retained<NSObject>);

impl Drop for VersionsPopover {
    fn drop(&mut self) {
        // SAFETY: owned Swift instance. The controller only runs on AppKit's main thread.
        unsafe {
            let _: () = msg_send![&*self.0, invalidate];
        }
    }
}

pub fn present(
    current: &mut Option<VersionsPopover>,
    window: &NSWindow,
    profile: &Path,
    runtime: &Arc<Builtins>,
    publication: &Publication,
) -> bool {
    let Some((target, model)) = publication.surface.nodes().iter().find_map(|(&id, node)| {
        Some((
            id,
            node.props
                .get("metadata")?
                .get("versionsPopover")?
                .as_str()?,
        ))
    }) else {
        return false;
    };
    let strip = "extToolbarLeading";
    let Some(anchor) = window.toolbar().and_then(|toolbar| {
        toolbar
            .items()
            .iter()
            .find(|item| item.itemIdentifier().to_string() == strip && item.isVisible())?
            .view()
    }) else {
        return false;
    };
    let runtime = Arc::downgrade(runtime);
    let generation = publication.generation;
    let revision = publication.surface.revision();
    let action = RcBlock::new(move |event: *const NSString| {
        // SAFETY: Swift borrows a nonnull NSString for this synchronous callback.
        let value = unsafe { &*event }.to_string();
        if let Some(runtime) = runtime.upgrade() {
            let detail = EventDetail {
                value: Some(value.into()),
                ..Default::default()
            };
            let _ = runtime.event(SLOT, generation, revision, target, "click", detail);
        }
    });
    let artwork = NSString::from_str(&profile.join("Atmosphere.jpg").to_string_lossy());
    let data = NSString::from_str(model);
    let popover = current.get_or_insert_with(|| {
        // SAFETY: the Swift factory transfers one retain to this owner.
        VersionsPopover(unsafe { Retained::from_raw(pm_versions_popover()) }.unwrap())
    });
    // SAFETY: matches VersionsPopover.update(_:anchor:artwork:action:).
    // Swift copies the escaping block and replaces it on each new publication.
    let shown: bool = unsafe {
        msg_send![&*popover.0, update: &*data, anchor: &*anchor, artwork: &*artwork, action: &*action]
    };
    if !shown {
        current.take();
    }
    shown
}
