//! Platform-independent input descriptors shared by the Inspector model.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Modifiers {
    pub shift: bool,
    pub alt: bool,
    pub meta: bool,
    pub ctrl: bool,
}
impl Modifiers {
    pub fn command(self) -> bool {
        self.meta || self.ctrl
    }
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NumericSpec {
    pub step: f64,
    pub speed: f64,
    pub min: Option<f64>,
    pub max: Option<f64>,
}
impl Default for NumericSpec {
    fn default() -> Self {
        Self {
            step: 1.0,
            speed: 0.5,
            min: None,
            max: None,
        }
    }
}
