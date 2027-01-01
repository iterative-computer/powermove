//! Whether a run's model hears: takes sound as input, so `pm.watch` hands it
//! the sound of what it watches. OpenAI's audio-understanding guide names
//! GPT-6.3 Astra as the one model that does (Responses `input_audio`);
//! Claude models take text and images. A model that doesn't hear gets what
//! was said (the transcript) and what sounds where (sound facts) instead.

use crate::Provider;
use std::collections::BTreeMap;
use std::sync::{Mutex, OnceLock};

/// Whether each model on Codex's own list takes sound (`model/list`'s
/// `inputModalities`), as the signed-in account last read it, and empty
/// once that sign-in ends (`codex_inputs`). Codex hands a model it lists
/// without audio a note in the sound's place, whatever the model's name
/// says.
fn codex_list() -> &'static Mutex<BTreeMap<String, bool>> {
    static LIST: OnceLock<Mutex<BTreeMap<String, bool>>> = OnceLock::new();
    LIST.get_or_init(Default::default)
}
/// Codex's list as the account just read it: each model that says what it
/// takes, and whether that includes sound.
pub fn codex_inputs(list: BTreeMap<String, bool>) {
    *codex_list().lock().unwrap() = list;
}

/// Whether the model a run uses hears: `Ok` says how it gets the sound,
/// `Err` why it doesn't, each in a line the agent reads. `model` is the
/// run's chosen model (none or "default": the provider's own default).
pub fn hearing(provider: Provider, model: Option<&str>) -> Result<String, String> {
    hearing_in(provider, model, &codex_list().lock().unwrap())
}
fn hearing_in(
    provider: Provider,
    model: Option<&str>,
    codex: &BTreeMap<String, bool>,
) -> Result<String, String> {
    let named = model.map(str::trim).filter(|m| !m.is_empty() && !m.eq_ignore_ascii_case("default"));
    match provider {
        Provider::Claude => Err("Claude models take text and images, not sound".into()),
        // Codex hands a model without audio input a note in the sound's
        // place, so a run on its default model (unnamed here) gets it. Only
        // its own list for this sign-in says a model hears: one that hears
        // by name alone gets the sound and what was said, since Codex may
        // not have that list itself.
        Provider::Chatgpt => match named {
            None => Ok(CODEX_PASSES.into()),
            Some(id) => match codex.get(id) {
                Some(true) => Ok(format!("{} hears it", label(id))),
                Some(false) => Err(format!("Codex lists {} without sound input", label(id))),
                None if model_hears(id) => Ok(CODEX_PASSES.into()),
                None => Err(not_heard(id)),
            },
        },
        // Aero relays sound only to a model that hears, through a cloud that
        // carries it (AERO_SOUND).
        Provider::Aero => match named {
            Some(id) if model_hears(id) && AERO_SOUND => Ok(format!("{} hears it", label(id))),
            Some(id) if model_hears(id) => Err(format!(
                "{} receives the transcript from pm.watch and hears source footage with video_read",
                label(id)
            )),
            Some(id) => Err(not_heard(id)),
            None => Err("The selected model takes no sound".into()),
        },
        // The OpenAI-compatible link sends tool results as text and images.
        Provider::Compatible => Err("Powermove passes no sound to models connected by API".into()),
    }
}

/// How a Codex run on a model Powermove doesn't know (Codex's own default)
/// gets sound. Such a run may not hear, so a watch reads what was said too.
pub const CODEX_PASSES: &str =
    "Codex hands it to this run's model when the model hears, and leaves it out when it doesn't";

/// Aero carries a watch's sound to the model. Off: the Powermove cloud
/// carries sound only in GPT-6.3 Astra's own media reads (`read_media`,
/// `video_read`, `crate::media`), so on Aero Astra hears the source there and
/// a watch of the edit hands it what was said.
pub const AERO_SOUND: bool = false;

/// GPT Astra from 6.3 on (`gpt-6.3-astra`, `openai/gpt-6.3-astra`, a dated
/// or bracketed variant of either).
pub fn model_hears(id: &str) -> bool {
    let id = id.trim().to_ascii_lowercase();
    let id = id.rsplit('/').next().unwrap_or(&id);
    let id = id.split('[').next().unwrap_or(id);
    let Some(rest) = id.strip_prefix("gpt-") else {
        return false;
    };
    let (version, tier) = rest.split_once('-').unwrap_or((rest, ""));
    if !tier.starts_with("astra") {
        return false;
    }
    let mut parts = version.split('.').map(|p| p.parse::<u32>().ok());
    match (parts.next().flatten(), parts.next().unwrap_or(Some(0))) {
        (Some(major), Some(minor)) => (major, minor) >= (6, 3),
        _ => false,
    }
}

fn not_heard(id: &str) -> String {
    format!("{} takes no sound (GPT-6.3 Astra hears)", label(id))
}

/// A model's name as the picker shows it (`openai/gpt-6.3-astra` is GPT-6.3
/// Astra).
fn label(id: &str) -> String {
    crate::account::codex_model_label(id.rsplit('/').next().unwrap_or(id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn astra_hears_from_six_point_three() {
        for id in ["gpt-6.3-astra", "openai/gpt-6.3-astra", "GPT-6.3-Astra", "gpt-6.4-astra", "gpt-7-astra", "gpt-6.3-astra-2026-12-01"] {
            assert!(model_hears(id), "{id}");
        }
        for id in ["gpt-6.2-astra", "gpt-6-astra", "gpt-6.3-sol", "gpt-6.2-sol", "claude-opus-5-5", "astra", "gpt-x-astra", ""] {
            assert!(!model_hears(id), "{id}");
        }
    }

    #[test]
    fn each_provider_hears_only_through_a_model_that_hears() {
        let unread = BTreeMap::new();
        let listed = BTreeMap::from([("gpt-6.3-astra".to_owned(), true)]);
        assert_eq!(
            hearing_in(Provider::Chatgpt, Some("gpt-6.3-astra"), &listed).unwrap(),
            "GPT-6.3 Astra hears it"
        );
        assert_eq!(
            hearing_in(Provider::Chatgpt, None, &unread).unwrap(),
            CODEX_PASSES,
            "Codex's own default: Codex drops sound a model can't take"
        );
        assert_eq!(
            hearing_in(Provider::Chatgpt, Some("default"), &unread).unwrap(),
            CODEX_PASSES
        );
        // Before Codex's list is read (or after its sign-in ends), a model
        // that hears by name gets the sound and what was said.
        assert_eq!(
            hearing_in(Provider::Chatgpt, Some("openai/gpt-6.3-astra"), &unread).unwrap(),
            CODEX_PASSES
        );
        assert_eq!(
            hearing_in(Provider::Chatgpt, Some("gpt-6.2-sol"), &unread).unwrap_err(),
            "GPT-6.2 Sol takes no sound (GPT-6.3 Astra hears)"
        );
        assert_eq!(hearing(Provider::Claude, Some("claude-opus-5-5")).unwrap_err(), "Claude models take text and images, not sound");
        assert!(hearing(Provider::Claude, None).is_err());
        assert!(hearing(Provider::Compatible, Some("gpt-6.3-astra")).is_err(), "the compatible link carries no audio");
        assert_eq!(hearing(Provider::Aero, Some("gpt-6.3-astra")).is_ok(), AERO_SOUND);
        assert!(hearing(Provider::Aero, Some("claude-opus-5-5")).is_err());
        assert!(hearing(Provider::Aero, None).is_err());
    }

    /// Codex decides what reaches its model by its own list: a model it
    /// lists without audio gets a note in the sound's place, so it doesn't
    /// hear whatever its name says, and one it lists with audio does.
    #[test]
    fn codexs_own_list_outranks_the_models_name() {
        let codex = BTreeMap::from([
            ("gpt-6.3-astra".to_owned(), false),
            ("gpt-6.4-sol".to_owned(), true),
        ]);
        assert_eq!(
            hearing_in(Provider::Chatgpt, Some("gpt-6.3-astra"), &codex).unwrap_err(),
            "Codex lists GPT-6.3 Astra without sound input"
        );
        assert_eq!(
            hearing_in(Provider::Chatgpt, Some("gpt-6.4-sol"), &codex).unwrap(),
            "GPT-6.4 Sol hears it"
        );
        // A model the list doesn't say, by its name: one that hears gets
        // what was said too, since Codex's own run may not hear it.
        assert_eq!(
            hearing_in(Provider::Chatgpt, Some("gpt-7-astra"), &codex).unwrap(),
            CODEX_PASSES
        );
        assert!(hearing_in(Provider::Chatgpt, Some("gpt-6.2-sol"), &codex).is_err());
        assert_eq!(
            hearing_in(Provider::Chatgpt, None, &codex).unwrap(),
            CODEX_PASSES
        );
        // Only Codex's list speaks for Codex.
        assert!(hearing_in(Provider::Claude, Some("gpt-6.4-sol"), &codex).is_err());
    }
}
