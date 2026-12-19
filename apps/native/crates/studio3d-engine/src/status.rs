//! Exact names and copy from design/surfaces/3d-studio.md §§1,3,10.
//! Raw engine details belong in the Error Log, not these strings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LightKind {
    Softbox,
    Spotlight,
    Bulb,
    Sun,
}
impl LightKind {
    pub fn from_stored_type(value: &str) -> Option<Self> {
        Some(match value {
            "area" => Self::Softbox,
            "spot" => Self::Spotlight,
            "point" => Self::Bulb,
            "sun" => Self::Sun,
            _ => return None,
        })
    }
    pub fn stored_type(self) -> &'static str {
        match self {
            Self::Softbox => "area",
            Self::Spotlight => "spot",
            Self::Bulb => "point",
            Self::Sun => "sun",
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::Softbox => "Softbox",
            Self::Spotlight => "Spotlight",
            Self::Bulb => "Bulb",
            Self::Sun => "Sun",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Progress {
    Fast,
    Live,
    Preparing {
        completed_triangles: u64,
        total_triangles: u64,
    },
    Refining {
        samples: u32,
        goal: u32,
    },
    Clean,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    /// Use only after the attached Fast path has actually succeeded.
    ModelTooLargeShowingFast,
    /// Use only after the attached Fast path has actually succeeded.
    QualityStoppedShowingFast,
    SceneLoad,
    ExportFrame {
        timecode: String,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn names_do_not_change_stored_types() {
        for (stored, name) in [
            ("area", "Softbox"),
            ("spot", "Spotlight"),
            ("point", "Bulb"),
            ("sun", "Sun"),
        ] {
            let kind = LightKind::from_stored_type(stored).unwrap();
            assert_eq!(kind.name(), name);
            assert_eq!(kind.stored_type(), stored);
        }
        assert!(LightKind::from_stored_type("directional").is_none());
    }
}

/// Worker progress, independent of capsule copy or presentation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RefineStage { Sampling, Denoising, Complete }
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RefineProgress {
    pub samples_done: u32,
    pub samples_target: u32,
    pub stage: RefineStage,
}
