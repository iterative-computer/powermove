//! An export of a shared project while some of its footage is only here as a
//! small copy: never without saying so.
use pm_environment::{here, words::HERE};
use super::ask_sheet::{self, Pick, Row, Said, Words};
use super::person::At;
use crate::session::Controller;
use gpui::{App, Context};
use pm_cloud_client::{shared::NotHere, transfer::Fetched};
use pm_engine_service::MediaCatalog;
use pm_export::render::{OfflineClip, offline_media_with_audio};
use pm_panel_media::SmallCopy;
use pm_promedia::export_panel::{Format, Options};
use serde_json::{Value, json};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Say {
    Get,
    Someone,
    Small,
}
/// Where the original of the clip called `name` is. True: it can be had.
fn whereabouts(name: &str, not_here: &[NotHere]) -> (String, bool) {
    match not_here.iter().find(|file| file.name == name).map(|file| &file.why) {
        Some(Fetched::Drive(by)) => {
            let who = by.user.as_ref().map_or("somebody", |who| who.name.as_str());
            (format!("On {who}’s drive"), false)
        }
        Some(Fetched::Removed | Fetched::NotShared) => ("Not in the cloud any more".into(), false),
        _ => ("In the cloud".into(), true),
    }
}
fn words(clips: &[OfflineClip], not_here: &[NotHere], someone: bool) -> Words<Say> {
    let title = match clips {
        [one] => format!("“{}” Is Only Here as a Small Copy", one.name),
        all => format!("{} Clips Are Only Here as Small Copies", all.len()),
    };
    let gone = if clips.len() == 1 { "Its original isn’t" } else { "Their originals aren’t" };
    let text = format!("{gone} on {HERE}. Small copies are softer and have less color to work with.");
    let mut words = Words::new(title, text);
    let places: Vec<_> = clips.iter().map(|clip| whereabouts(&clip.name, not_here)).collect();
    let mut pick = |answer, title: &str, note: &str| {
        words.options.push(Pick { answer, title: title.into(), note: note.into() });
    };
    let there = places.iter().filter(|(_, can)| *can).count();
    let some = format!("{there} of {} can come. The rest stay small copies.", clips.len());
    match (there, clips.len()) {
        (0, _) => {}
        (1, 1) => pick(Say::Get, "Get the original", "It comes first now. Export again once it’s here."),
        (n, all) if n < all => pick(Say::Get, "Get what’s in the cloud", &some),
        _ => pick(Say::Get, "Get the originals", "They come first now. Export again once they’re here."),
    }
    if someone {
        pick(Say::Someone, "Ask someone to render it", here!("Someone whose Mac has the originals makes the video for you."));
    }
    pick(Say::Small, "Export from the small copies", "Good for a look. Everything else is as in the final video.");
    words.yes = Some(("Continue", None));
    let rows = clips.iter().zip(places).map(|(clip, (at, _))| Row::new(clip.name.as_str(), at, ""));
    words.rows("", rows.collect())
}

impl Controller {
    /// The open project's footage that plays from small copies, and where the
    /// original of each is.
    pub(crate) fn small_copies(&self, cx: &App) -> BTreeMap<String, SmallCopy> {
        let small = &self.builtins.small;
        if small.is_empty() {
            return BTreeMap::new();
        }
        let names = self.asset_names();
        let status = self.sharing_status(cx);
        let coming = status.and_then(|status| status.rest.as_ref()).map(|rest| rest.progress());
        let not_here = status.map_or(&[][..], |status| &status.not_here);
        let asked = |id: &String| status.is_some_and(|status| status.first.contains(id));
        let of = |id: &String| {
            let name = names.get(id).map_or("", String::as_str);
            let file = coming.iter().flat_map(|now| &now.files).find(|file| file.name == name);
            match file.filter(|file| (file.done > 0 || asked(id)) && file.done < file.size) {
                Some(file) => SmallCopy::Getting { percent: (file.done * 100 / file.size) as u8 },
                None => match whereabouts(name, not_here) {
                    (_, true) => SmallCopy::Here,
                    (at, false) => SmallCopy::Only(at),
                },
            }
        };
        small.iter().map(|id| (id.clone(), of(id))).collect()
    }
    /// Has every video of a review launch's project whose file isn't there
    /// play from the small copy `PM_NATIVE_REVIEW_SMALL`.
    #[cfg(debug_assertions)]
    pub(super) fn review_small(&mut self, cx: &mut Context<Self>) {
        let (Some(session), Some(copy)) = (&self.session, std::env::var_os("PM_NATIVE_REVIEW_SMALL")) else {
            return;
        };
        let gone = self.asset_names().into_iter().filter(|(id, name)| {
            name.ends_with(".mov") && !self.media_base.originals.contains_key(id)
        });
        let copies = gone.map(|(id, _)| (id, copy.clone().into())).collect();
        self.pro_media.take_small(session.project.clone(), copies);
        cx.notify();
    }
    /// The clips an export with `options` would draw that have nothing but
    /// their small copy here. None for a draft, which is made from proxies.
    pub(crate) fn small_clips(
        &self,
        published: &pm_kernel::Published,
        media: &MediaCatalog,
        options: &Options,
    ) -> Vec<OfflineClip> {
        if options.format == Format::Json || options.use_proxies {
            return vec![];
        }
        let small = &self.builtins.small;
        if small.is_empty() {
            return vec![];
        }
        let sound = options.audio && !matches!(options.format, Format::Png | Format::Still);
        let mut clips = offline_media_with_audio(
            &published.snapshot.document,
            &published.snapshot.render_comp(),
            &media.export_paths(false),
            sound,
        );
        clips.retain(|clip| small.contains(&clip.asset) && media.proxies.contains_key(&clip.asset));
        clips
    }
    /// Asks what to do about `clips` on the Export sheet, and does it.
    pub(crate) fn ask_about_small(
        &mut self,
        clips: Vec<OfflineClip>,
        options: Value,
        enqueue: bool,
        cx: &mut Context<Self>,
    ) {
        let not_here = self.sharing_status(cx).map(|status| status.not_here.clone()).unwrap_or_default();
        let video = pm_builtins::delivery::options(&options)
            .is_ok_and(|options| !matches!(options.format, Format::Png | Format::Still | Format::Json));
        let words = words(&clips, &not_here, video && self.can_ask_someone());
        let At { window, tokens } = self.at();
        #[cfg(target_os = "macos")]
        let window = window.attachedSheet().unwrap_or(window);
        let at = At { window, tokens };
        let this = cx.entity().downgrade();
        cx.defer(move |cx: &mut App| {
            ask_sheet::open(words, &at, cx, move |said, cx| {
                let _ = this.update(cx, |v, cx| {
                    if said == Said::Answer(Say::Small) {
                        v.builtins.export_small = true;
                        return v.begin_export_mode(options, false, false, enqueue, cx);
                    }
                    if let Some(runtime) = &v.builtins.runtime {
                        let _ = runtime.observe_export(json!({ "phase": "idle" }));
                    }
                    match said {
                        Said::Answer(Say::Get) => {
                            v.get_originals(clips.into_iter().map(|clip| clip.asset).collect(), cx);
                        }
                        Said::Answer(Say::Someone) => v.turn_to_asking(),
                        _ => {}
                    }
                    cx.notify();
                });
            });
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pm_cloud_client::wire::{Sha256, sync::Stamp};
    fn clip(name: &str) -> OfflineClip {
        OfflineClip { asset: name.to_lowercase(), name: name.into() }
    }
    fn on_a_drive(name: &str) -> NotHere {
        let by: Stamp = serde_json::from_value(json!({ "user": { "id": "ana", "name": "Ana" }, "as": "member", "at": null })).unwrap();
        NotHere { sha256: Sha256::new("b".repeat(64)).unwrap(), name: name.into(), why: Fetched::Drive(by) }
    }
    #[test]
    fn it_names_the_clips_and_offers_only_what_can_be_done() {
        let said = words(&[clip("Boat.mov"), clip("Pier.mov")], &[on_a_drive("Pier.mov")], true);
        assert_eq!(said.title, "2 Clips Are Only Here as Small Copies");
        assert_eq!(said.options.iter().map(|x| x.answer).collect::<Vec<_>>(), [Say::Get, Say::Someone, Say::Small]);
        let rows: Vec<_> = said.parts[0].rows.iter().map(|row| row.value.as_str()).collect();
        assert_eq!(rows, ["In the cloud", "On Ana’s drive"]);
        // It promises no more than can come.
        assert_eq!(said.options[0].note, "1 of 2 can come. The rest stay small copies.");
        let said = words(&[clip("Boat.mov"), clip("Pier.mov")], &[], true);
        assert_eq!(said.options[0].title, "Get the originals");
        // Nothing to get, nobody to ask.
        let said = words(&[clip("Pier.mov")], &[on_a_drive("Pier.mov")], false);
        assert_eq!(said.options.iter().map(|x| x.answer).collect::<Vec<_>>(), [Say::Small]);
        assert!(said.title.contains("“Pier.mov”"));
    }
}
