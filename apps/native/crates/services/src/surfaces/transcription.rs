//! S090–S092. Frozen shared/transcription-pick.ts model selection.
//! Models are measured host publications, never inferred installed capabilities.
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ModelState {
    Absent,
    Downloading,
    Ready,
    Error,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Model {
    pub id: String,
    pub languages: String,
    pub word_timestamps: bool,
    #[serde(default)]
    pub language_codes: Option<Vec<String>>,
    #[serde(default)]
    pub detects_language: Option<bool>,
    pub state: ModelState,
    #[serde(default)]
    pub featured: bool,
    #[serde(default)]
    pub recommended: bool,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    pub models: Vec<Model>,
    pub active_model_id: Option<String>,
    /// Missing is the frozen older-host contract; native default is false until
    /// a concrete native engine has actually reported availability.
    pub available: Option<bool>,
    pub language: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}
impl Default for Status {
    fn default() -> Self {
        Self {
            models: vec![],
            active_model_id: None,
            available: Some(false),
            language: None,
            extra: BTreeMap::new(),
        }
    }
}
pub fn base_language(language: Option<&str>) -> String {
    language
        .filter(|s| *s != "auto")
        .unwrap_or("")
        .split('-')
        .next()
        .unwrap_or("")
        .to_lowercase()
}
fn spoken_language(active: Option<&Model>, language: Option<&str>) -> String {
    let base = base_language(language);
    if !base.is_empty() {
        return base;
    }
    match active {
        Some(m) if m.languages == "en" || m.detects_language == Some(false) => "en".into(),
        _ => String::new(),
    }
}
impl Status {
    pub fn model_for(&self, words: bool, language: Option<&str>) -> Option<&Model> {
        if self.available == Some(false) {
            return None;
        }
        let active = self
            .models
            .iter()
            .find(|m| Some(&m.id) == self.active_model_id.as_ref() && m.state == ModelState::Ready);
        if !words || active.is_some_and(|m| m.word_timestamps) {
            return active;
        }
        let spoken = spoken_language(active, language.or(self.language.as_deref()));
        self.models
            .iter()
            .filter(|m| m.state == ModelState::Ready && m.word_timestamps)
            .find(|m| {
                if !spoken.is_empty() {
                    m.language_codes
                        .as_ref()
                        .map_or(m.languages == "en" && spoken == "en", |codes| {
                            codes.contains(&spoken)
                        })
                } else if active.is_some_and(|m| m.languages == "multi") {
                    m.languages == "multi" && m.detects_language != Some(false)
                } else {
                    true
                }
            })
    }
    pub fn offered(&self, words: bool) -> Vec<&Model> {
        let fits = |m: &&Model| !words || m.word_timestamps;
        let curated: Vec<_> = self
            .models
            .iter()
            .filter(fits)
            .filter(|m| m.featured || m.state == ModelState::Downloading)
            .collect();
        let curated = if curated.is_empty() {
            self.models.iter().filter(fits).collect()
        } else {
            curated
        };
        if !words {
            return curated;
        }
        let closes = |m: &&Model| {
            if m.state == ModelState::Downloading {
                return true;
            }
            if m.state == ModelState::Ready || !m.word_timestamps {
                return false;
            }
            let mut after = self.clone();
            after
                .models
                .iter_mut()
                .find(|entry| entry.id == m.id)
                .unwrap()
                .state = ModelState::Ready;
            after.model_for(true, None).is_some()
        };
        let offered: Vec<_> = curated.into_iter().filter(closes).collect();
        if offered.is_empty() {
            self.models
                .iter()
                .filter(|m| m.word_timestamps)
                .filter(closes)
                .collect()
        } else {
            offered
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn model(
        id: &str,
        languages: &str,
        words: bool,
        codes: Option<Vec<&str>>,
        detects: Option<bool>,
    ) -> Model {
        Model {
            id: id.into(),
            languages: languages.into(),
            word_timestamps: words,
            language_codes: codes.map(|v| v.into_iter().map(String::from).collect()),
            detects_language: detects,
            state: ModelState::Ready,
            featured: false,
            recommended: false,
            extra: BTreeMap::new(),
        }
    }
    fn status() -> Status {
        Status {
            available: Some(true),
            active_model_id: Some("active".into()),
            models: vec![
                model("active", "multi", false, None, Some(true)),
                model("english", "en", true, None, None),
            ],
            ..Status::default()
        }
    }
    #[test]
    fn unknown_multilingual_speech_never_falls_back_to_english() {
        let mut s = status();
        assert!(s.model_for(true, None).is_none());
        s.models
            .push(model("multi", "multi", true, None, Some(true)));
        assert_eq!(s.model_for(true, None).unwrap().id, "multi");
    }
    #[test]
    fn explicit_language_uses_base_and_exact_language_inventory() {
        let mut s = status();
        s.models.push(model(
            "german",
            "multi",
            true,
            Some(vec!["de"]),
            Some(false),
        ));
        assert_eq!(s.model_for(true, Some("de-AT")).unwrap().id, "german");
        assert!(s.model_for(true, Some("ja")).is_none());
    }
    #[test]
    fn non_detecting_active_auto_means_english() {
        let mut s = status();
        s.models[0].detects_language = Some(false);
        assert_eq!(s.model_for(true, None).unwrap().id, "english");
    }
    #[test]
    fn native_unavailable_is_never_optimistic() {
        let mut s = status();
        s.available = Some(false);
        assert!(s.model_for(false, None).is_none());
        assert_eq!(Status::default().available, Some(false));
    }
    #[test]
    fn active_timed_model_and_missing_active_follow_tag() {
        let mut s = status();
        s.models[0].word_timestamps = true;
        assert_eq!(s.model_for(true, Some("ja")).unwrap().id, "active");
        s.active_model_id = None;
        assert!(s.model_for(false, None).is_none());
        assert_eq!(s.model_for(true, None).unwrap().id, "active");
    }
    #[test]
    fn chooser_excludes_incompatible_curated_and_falls_back() {
        let mut s = status();
        s.models[1].state = ModelState::Absent;
        s.models[1].featured = true;
        s.models
            .push(model("multi", "multi", true, None, Some(true)));
        s.models[2].state = ModelState::Absent;
        assert_eq!(
            s.offered(true)
                .iter()
                .map(|m| m.id.as_str())
                .collect::<Vec<_>>(),
            vec!["multi"]
        );
    }
    #[test]
    fn future_model_metadata_survives_roundtrip() {
        let raw = json!({"id":"m","languages":"en","wordTimestamps":true,"state":"ready","future":{"x":1}});
        let m: Model = serde_json::from_value(raw).unwrap();
        assert_eq!(serde_json::to_value(m).unwrap()["future"], json!({"x":1}));
    }
}
