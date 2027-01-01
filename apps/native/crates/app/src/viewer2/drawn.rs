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
    pub(super) fn master(&self, viewer: &pm_engine_service::Viewer) -> anyhow::Result<()> {
        viewer.mastering(self.output_mode.mastering())
    }
    pub(super) fn options_applied(&mut self) {}
    pub(super) fn window_title(&self) -> String {
        self.host.borrow().document_title().0
    }
    pub(super) fn open_popout(
        &self,
        _: &str,
        _: &mut Context<Self>,
    ) -> anyhow::Result<(Popout, async_channel::Receiver<()>)> {
        anyhow::bail!("there is none yet")
    }
    pub fn rebuild_popout_viewer(&mut self) {}
}
