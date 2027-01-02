//! The editor window around its panels: tabs, toolbar, menus and what the
//! viewer stands in. No project or document state is authored here.
pub(crate) mod chooser_rows;
mod comment_ground;
mod shared;
pub use shared::*;
mod tab_layout;
mod toolbar_items;
pub(crate) mod toolbar_style;
pub(crate) mod version_rows;
#[cfg(not(target_os = "macos"))]
mod drawn;
#[cfg(not(target_os = "macos"))]
pub use drawn::*;
#[cfg(target_os = "macos")]
mod mac;
#[cfg(target_os = "macos")]
pub use mac::*;

impl Host {
    /// Updates the co-editing chip, project tab and Agent tooltip.
    pub fn set_agent_status(&mut self, mut status: AgentStatus) {
        if !status.working
            && status.undo_document == self.agent_status.undo_document
            && self.agent_status.undo_feedback.is_some()
        {
            status.undo_feedback = self.agent_status.undo_feedback;
            status.undo_available = self.agent_status.undo_available;
        }
        self.apply_agent_status(status);
    }

    pub fn begin_agent_undo(&mut self, document: Option<u64>) -> Option<u64> {
        if self.agent_status.working || self.agent_status.undo_feedback == Some(AgentStatus::UNDOING) {
            return None;
        }
        let mut status = self.agent_status.clone();
        status.undo_document = document;
        status.undo_feedback = Some(AgentStatus::UNDOING);
        self.apply_agent_status(status);
        Some(self.agent_presence_generation.get())
    }

    pub fn agent_undo_pending(&self, document: Option<u64>, version: u64) -> bool {
        self.agent_presence_generation.get() == version
            && self.agent_status.undo_document == document
            && self.agent_status.undo_feedback == Some(AgentStatus::UNDOING)
    }

    pub fn finish_agent_undo(
        &mut self,
        document: Option<u64>,
        version: u64,
        title: &'static str,
        retry: bool,
    ) -> bool {
        if !self.agent_undo_pending(document, version) {
            return false;
        }
        let mut status = self.agent_status.clone();
        status.undo_feedback = Some(title);
        status.undo_available = retry;
        self.apply_agent_status(status);
        true
    }

    /// The project name the window shows, if it shows one (not Home, nor
    /// the untitled window before a project).
    pub fn shown_project_name(&self) -> Option<String> {
        let title = self.document.borrow().0.clone();
        (!title.is_empty() && title != "Untitled" && title != "Home").then_some(title)
    }

    /// The width of the sidebar column under Home or the page showing.
    pub fn sidebar_width(&self) -> f32 {
        if self.pages.borrow().1.is_some() {
            self.tokens.metrics.settings_sidebar
        } else {
            self.tokens.metrics.sidebar
        }
    }

    pub(crate) fn stage_native_panels(&self, geometry: &NativePanelGeometry) {
        let changed = geometry.bodies != *self.native_panels.borrow()
            || geometry.clips != *self.native_panel_clips.borrow()
            || geometry.fades != *self.native_panel_fades.borrow();
        self.staged_native_panels.replace(changed.then(|| geometry.clone()));
    }

    /// Commit staged native panel geometry and run `native_present`, even when
    /// the compositor is not presenting frames (e.g. an occluded window
    /// answering an agent `capture_panel` or `get_panel_state` call).
    pub fn sync_native_panels(&mut self) -> bool {
        let panels = self.staged_native_panels.get_mut().take();
        let panels_moved = panels.is_some();
        if let Some(panels) = panels {
            self.native_panels.replace(panels.bodies);
            self.native_panel_clips.replace(panels.clips);
            self.native_panel_fades.replace(panels.fades);
        }
        let native = self.present_native_panels();
        panels_moved || native
    }
}

/// Effects and layers appear only once the person starts searching.
fn add_palette_content(choices: &mut Vec<crate::transient::Choice>, state: &MenuState) {
    use crate::{menu, transient::Choice};

    choices.extend(state.palette_effects.iter().map(|(id, name)| {
        Choice::new(
            format!("Effect · {name}"),
            menu::palette_command("palette.addEffect", &[serde_json::json!(id)]),
        )
        .within("Effect")
        .on_search()
    }));
    choices.extend(state.palette_layers.iter().map(|(id, name)| {
        Choice::new(
            name.clone(),
            menu::palette_command("palette.selectLayer", &[serde_json::json!(id)]),
        )
        .within("Layer")
        .on_search()
    }));
}
