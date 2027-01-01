//! A client's comments stand on the Mac's glass over the picture. Elsewhere
//! no editor has them yet, and the viewer's header has no switch to them.
use crate::session::Controller;
use gpui::{App, Context, Empty, IntoElement, Render, Window};
use pm_cloud_client::wire::reviews::NoteState;

pub const SWITCH: &str = "viewer.review";

pub enum ClientNotes {}
impl ClientNotes {
    pub fn turn(&mut self, _: &mut Context<Self>) {
        match *self {}
    }
    pub fn step(&mut self, _: isize, _: &mut Context<Self>) {
        match *self {}
    }
    pub fn settle(&mut self, _: NoteState, _: &mut Context<Self>) {
        match *self {}
    }
    pub fn shows(&self) -> bool {
        match *self {}
    }
    pub fn close(&mut self, _: &mut Context<Self>) {
        match *self {}
    }
}
pub enum Switch {}
impl Switch {
    pub fn least(&self) -> f32 {
        match *self {}
    }
}
impl Render for Switch {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        Empty
    }
}
pub fn linked(_: &Controller, _: &App) -> bool {
    false
}
