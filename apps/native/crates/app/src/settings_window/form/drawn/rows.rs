//! Extra rows in the Export sheet.
use super::*;

impl Draw<'_, '_> {
    pub(super) fn row_kind(&mut self, _: &Node, _: &str) -> Option<AnyElement> {
        None
    }
}
