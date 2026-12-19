//! Semantic focus, paging and follow state. DESIGN-TODO(opus): the v4 view
//! maps these facts to reviewed controls; this crate specifies no geometry.

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThreadSummary {
    pub id: String,
    pub title: String,
    pub busy: bool,
    pub updated_at: u64,
}
#[derive(Clone, Debug, Default)]
pub struct Follow {
    pub show_jump: bool,
    pub user_scrolled: bool,
    pub pointer_selecting: bool,
    pub has_text_selection: bool,
}
impl Follow {
    pub fn switch_thread(&mut self) {
        *self = Self::default();
    }
}
