//! The 3D of a document for this service: see `pm-studio-scene`.
pub use pm_studio_scene::*;

/// Bind existing engine viewers to the data; the designer owns their surfaces.
pub fn apply_views(views: &Views, viewers: &[crate::Viewer]) -> anyhow::Result<()> {
    views.validate().map_err(anyhow::Error::msg)?;
    anyhow::ensure!(
        viewers.len() == views.count(),
        "View count does not match the Studio layout"
    );
    let shared = &viewers[0].shared;
    let mut ids = std::collections::HashSet::new();
    let mut state = shared.state.lock().unwrap();
    for viewer in viewers {
        anyhow::ensure!(
            std::sync::Arc::ptr_eq(shared, &viewer.shared) && ids.insert(viewer.id),
            "Studio panes need distinct viewers on the same engine service"
        );
        anyhow::ensure!(state.views.contains_key(&viewer.id), "viewer retired");
    }
    for (pane, viewer) in views.panes().iter().zip(viewers) {
        let view = state.views.get_mut(&viewer.id).unwrap();
        if view.studio_view != pane.camera || view.studio_preview != pane.tier {
            view.studio_view = pane.camera.clone();
            view.studio_preview = pane.tier;
            view.stamp.sequence += 1;
            view.dirty = true;
        }
    }
    drop(state);
    shared.wake.try_send(()).ok();
    Ok(())
}
