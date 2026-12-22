//! Memory usage categories shared across engine subsystems.

use crate::common::ByteSize;
use serde::{Deserialize, Serialize};

/// Bytes held per category.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LeaseCategories {
    pub frame_cache: ByteSize,
    pub render_cache: ByteSize,
    pub blender_surfaces: ByteSize,
    pub geometry_3d: ByteSize,
    pub surface_pool: ByteSize,
    pub decoders: ByteSize,
    pub pipelines: ByteSize,
    pub other: ByteSize,
}

impl LeaseCategories {
    /// The sum, or `None` if it leaves the safe integer range.
    pub fn total(&self) -> Option<ByteSize> {
        let parts = [
            self.frame_cache,
            self.render_cache,
            self.blender_surfaces,
            self.geometry_3d,
            self.surface_pool,
            self.decoders,
            self.pipelines,
            self.other,
        ];
        let sum = parts
            .iter()
            .try_fold(0u64, |acc, part| acc.checked_add(part.get()))?;
        ByteSize::new(sum).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bytes(n: u64) -> ByteSize {
        ByteSize::new(n).unwrap()
    }

    #[test]
    fn totals_sum_categories_and_reject_overflow() {
        let categories = LeaseCategories {
            frame_cache: bytes(100),
            ..Default::default()
        };
        assert_eq!(categories.total(), Some(bytes(100)));
        let overflow = LeaseCategories {
            frame_cache: ByteSize::MAX,
            render_cache: bytes(1),
            ..Default::default()
        };
        assert_eq!(overflow.total(), None);
    }
}
