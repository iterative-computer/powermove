//! No glow where there are no agents yet.

#[derive(Default)]
pub struct Glow;

impl crate::session::Controller {
    pub(crate) fn agent_glow_published(
        &mut self,
        _: Option<&pm_kernel::Published>,
        _: &pm_kernel::Published,
        _: &mut gpui::Context<Self>,
    ) {
    }
}
