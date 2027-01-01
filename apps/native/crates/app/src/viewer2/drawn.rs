//! The viewer's options and its outline where the interface is drawn by GPUI.
//! The View menu's items are the drawn menu bar's; there is no popout yet.
use super::*;
use gpui::App;
use std::{cell::RefCell, rc::Rc};

pub fn install(_entity: &gpui::Entity<Controller>, _cx: &mut App) {}

/// Checkmarks of View ▸ Skimming: the drawn menu reads the state itself.
pub fn update_skim_checks(_skimming: bool, _audio: bool) {}

/// The popout viewer, which nothing opens yet.
pub struct Popout {
    pub viewer: Rc<RefCell<Option<pm_engine_service::Viewer>>>,
    pub output: Rc<std::cell::Cell<Option<pm_engine_service::Output>>>,
}
/// The screens by their headroom, which only the Mac tells.
pub fn screens() -> Vec<serde_json::Value> {
    vec![]
}
impl Popout {
    pub fn shutdown(self) {
        if let Some(viewer) = self.viewer.borrow_mut().take() {
            viewer.retire();
        }
    }
}

impl Controller {
    /// The outline and handles: drawn over the picture (`gizmo_layer`), on
    /// screen with the first picture of the revision they show
    /// (`gizmo_depicts`), never ahead of it.
    pub fn set_gizmos(
        &mut self,
        lines: Vec<OverlayLine>,
        at: Option<crate::gizmo_layer::Placement>,
    ) {
        let bare = self.bare_picture;
        // Of the playhead as it stands. The skimmer's picture is of another
        // time, and one the playhead has left never comes.
        let start = |seconds: f64| crate::session::frame_start_at(self.rate, seconds);
        let time = self
            .gizmo_time
            .filter(|_| self.skimming.at.is_none())
            .and_then(start)
            .filter(|time| start(self.sought()) == Some(*time));
        self.gizmo_lock.attach();
        self.gizmo_lock.draw(crate::gizmo_layer::Drawing {
            depicts: if at.is_some() {
                self.gizmo_depicts
            } else {
                crate::gizmo_layer::Depicts::Now
            },
            time,
            lines: if bare { Vec::new() } else { lines },
            marks: if bare {
                Vec::new()
            } else {
                self.gizmo_marks.clone()
            },
            at,
            scale: 1.,
            since: std::time::Instant::now(),
        });
        if let Some(wake) = &self.playback_wake {
            let _ = wake.try_send(());
        }
    }
    /// An outline waiting past `GIZMO_WAIT_AT_MOST` (a failed frame, a hidden
    /// viewer) shows anyway. The others go with their picture
    /// (`Lock::takes`).
    pub fn settle_gizmos(&self) {
        if self
            .gizmo_lock
            .waiting_since()
            .is_some_and(|since| since.elapsed() >= GIZMO_WAIT_AT_MOST)
        {
            self.gizmo_lock.flush();
        }
    }
    /// Re-applies output mode, media, Preview Resolution and overlays to the
    /// viewer (after it is created or an option changes).
    pub fn apply_viewer_options(&mut self) {
        let Some(viewer) = &self.viewer else { return };
        if let Err(e) = viewer
            .mastering(self.output_mode.mastering())
            .and_then(|_| viewer.media_mode(self.media_mode))
            .and_then(|_| viewer.quality(self.quality))
            .and_then(|_| viewer.focus_group(self.focus_group.clone()))
            .and_then(|_| viewer.safe_areas(self.overlay()))
        {
            self.message = format!("Viewer: {e}");
        }
    }
    pub fn toggle_popout(&mut self, _: &mut Context<Self>) {}
    pub fn rebuild_popout_viewer(&mut self) {}
}
