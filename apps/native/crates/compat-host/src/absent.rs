//! Where there is no WebKit there is no page: extensions made for one (the
//! kinds before v4) run without a panel. Nobody can have a [`MacDomHost`]
//! here, so what is asked of one needs no answer.
use crate::{
    CanvasFrame, CaptureTicket, DomPanelHost, Generation, PageFace, PanelId, PanelSlot, PanelSpec,
    Rect, Result,
};
use serde_json::Value;
use std::collections::BTreeMap;

pub enum MacDomHost {}
#[derive(Default)]
pub struct StoreDataStores;
#[derive(Clone, Default)]
pub struct PanelSnapshotCache;

impl MacDomHost {
    pub fn update_renderer_style(&mut self, _: &str, _: pm_design::Scheme) {
        match *self {}
    }
    pub fn set_custom_css(&mut self, _: Option<&str>) {
        match *self {}
    }
    pub fn read_contribution(&self, _: &str) -> Result<CaptureTicket<Value>> {
        match *self {}
    }
    pub fn capture_panel_png(&self, _: &str, _: Rect) -> Result<CaptureTicket<Vec<u8>>> {
        match *self {}
    }
    pub fn panel_capture_ready(&self, _: &str, _: Rect) -> bool {
        match *self {}
    }
    pub fn set_fonts(&mut self, _: &BTreeMap<String, PageFace>) -> Result<()> {
        match *self {}
    }
    pub fn present_canvas(&mut self, _: PanelId, _: &CanvasFrame) -> Result<()> {
        match *self {}
    }
    pub fn set_panel_document_revision(&mut self, _: Option<(u64, u64)>) {
        match *self {}
    }
    pub fn next_panel_expiry(&self) -> Option<std::time::Instant> {
        match *self {}
    }
    pub fn service_panel_renderers(&mut self) {
        match *self {}
    }
    pub fn forget_panel_snapshot(&mut self, _: &str) {
        match *self {}
    }
    pub fn finish_panel_build(&mut self, _: &str) {
        match *self {}
    }
    pub fn panel_layout_applied(&self, _: &str, _: Rect) -> bool {
        match *self {}
    }
    pub fn end_background_job(&mut self) {
        match *self {}
    }
}
impl DomPanelHost for MacDomHost {
    fn generation(&self) -> Generation {
        match *self {}
    }
    fn create(&mut self, _: PanelSpec) -> Result<()> {
        match *self {}
    }
    fn attach(&mut self, _: PanelId, _: PanelSlot) -> Result<()> {
        match *self {}
    }
    fn detach(&mut self, _: PanelId) -> Result<()> {
        match *self {}
    }
    fn destroy(&mut self, _: PanelId) -> Result<()> {
        match *self {}
    }
    fn apply(&mut self, _: Generation, _: PanelId, _: Value) -> Result<()> {
        match *self {}
    }
    fn focus(&mut self, _: PanelId, _: Option<u64>) -> Result<()> {
        match *self {}
    }
}
