//! Remaining semantic adapters. Platform hit tests produce these intents by id.
use crate::{
    HostEffect, ModelError, Plan, TimelineModel,
    interaction::{finite, frame},
};
use pm_kernel::commands::{
    captions::CaptionEdit,
    keyframes::{KeyframeSpec, ReplaceKeyframes},
    layers::LayerPatch,
    properties::SetProperty,
};
use pm_kernel::{
    Command, ContentCommand, GroupCommand, KeyframeCommand, LayerCommand, PropertyCommand,
};
use pm_model::{Map, Value};
use std::collections::HashSet;

#[derive(Clone, Copy, Debug)]
pub struct NumericMetadata {
    pub step: f64,
    pub min: f64,
    pub max: f64,
}
impl Default for NumericMetadata {
    fn default() -> Self {
        Self {
            step: 0.1,
            min: f64::NEG_INFINITY,
            max: f64::INFINITY,
        }
    }
}
/// property-values.ts:55–60. `delta` is a logical field drag delta from the host.
pub fn dragged_value(
    start: f64,
    delta: f64,
    meta: NumericMetadata,
    fine: bool,
    fast: bool,
) -> Result<f64, ModelError> {
    finite(start)?;
    finite(delta)?;
    finite(meta.step)?;
    if meta.min.is_nan() || meta.max.is_nan() || meta.min > meta.max {
        return Err(ModelError::InvalidNumber);
    }
    let result = start
        + delta
            * meta.step
            * if fine {
                0.1
            } else if fast {
                10.
            } else {
                1.
            };
    finite(result)?;
    Ok(((result * 1e6 + 0.5).floor() / 1e6).clamp(meta.min, meta.max))
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TimeViewport {
    pub start: f64,
    pub end: f64,
    pub first_row: usize,
}
impl TimeViewport {
    pub fn new(start: f64, end: f64) -> Result<Self, ModelError> {
        finite(start)?;
        finite(end)?;
        if end <= start {
            return Err(ModelError::InvalidNumber);
        }
        Ok(Self {
            start,
            end,
            first_row: 0,
        })
    }
    pub fn pan(&mut self, delta: f64, minimum: f64) -> Result<(), ModelError> {
        finite(delta)?;
        finite(minimum)?;
        let width = self.end - self.start;
        self.start = (self.start + delta).max(minimum);
        self.end = self.start + width;
        Ok(())
    }
    /// No zoom limits or physical sizes: the Opus view supplies its legal range.
    pub fn zoom(&mut self, anchor: f64, factor: f64, minimum: f64) -> Result<(), ModelError> {
        finite(anchor)?;
        finite(factor)?;
        finite(minimum)?;
        if factor <= 0. {
            return Err(ModelError::InvalidNumber);
        }
        let start = anchor + (self.start - anchor) / factor;
        let end = anchor + (self.end - anchor) / factor;
        if !start.is_finite() || !end.is_finite() || end <= start {
            return Err(ModelError::InvalidNumber);
        }
        let shift = (minimum - start).max(0.);
        self.start = start + shift;
        self.end = end + shift;
        Ok(())
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompositionTab {
    pub id: String,
    pub active: bool,
    pub closable: bool,
}
pub fn composition_tabs(ids: &[String], active: &str) -> Vec<CompositionTab> {
    ids.iter()
        .map(|id| CompositionTab {
            id: id.clone(),
            active: id == active,
            closable: ids.len() > 1,
        })
        .collect()
}

impl TimelineModel {
    /// Expands key ids for Graph Editor edits: links `scale.*` axes whenever
    /// Scale is not explicitly unlinked, and links `position.*` axes whenever
    /// Position dimensions are not explicitly separated.
    pub fn expand_graph_keys(&self, ids: &[String]) -> Vec<String> {
        let mut result = ids.to_vec();
        for id in ids {
            if let Some((l, c, k)) = self.index.key(id) {
                let family = if !l.scale_unlinked
                    && (c.path == "scale.x"
                        || c.path == "scale.y"
                        || (l.three_d && c.path == "scale.z"))
                {
                    Some("scale")
                } else if !l.position_separated && c.path.starts_with("position.") {
                    Some("position")
                } else {
                    None
                };
                if let Some(path) = family {
                    for other_id in self
                        .track_channels(&l.id, path)
                        .into_iter()
                        .flat_map(|ch| &ch.keys)
                        .filter(|other| (other.time - k.time).abs() < 1e-9)
                        .map(|k| k.id.clone())
                    {
                        if !result.contains(&other_id) {
                            result.push(other_id);
                        }
                    }
                }
            }
        }
        result
    }
    /// True when `layer`'s Position is combined (not explicitly separated) and
    /// has two or more animated axes, so the Graph Editor edits it as a single
    /// unified Speed curve (After Effects behavior).
    pub fn is_combined_position_speed(&self, layer_id: &str, channel: &str) -> bool {
        if !(channel == "position" || channel.starts_with("position.")) {
            return false;
        }
        let Some(layer) = self.index.layer(layer_id) else {
            return false;
        };
        if layer.position_separated {
            return false;
        }
        self.track_channels(layer_id, "position")
            .into_iter()
            .filter(|c| !c.keys.is_empty())
            .count()
            >= 2
    }
    pub fn expand_scale_keys(&self, ids: &[String]) -> Vec<String> {
        self.expand_scale(ids, |id| self.index.key(id))
    }
    /// [`expand_scale_keys`](Self::expand_scale_keys) for keys on `layer`.
    pub fn expand_scale_keys_on(&self, layer: &str, ids: &[String]) -> Vec<String> {
        self.expand_scale(ids, |id| self.index.key_on(layer, id))
    }
    fn expand_scale<'a>(
        &'a self,
        ids: &[String],
        resolve: impl Fn(&str) -> Option<(&'a crate::Layer, &'a crate::Channel, &'a crate::Key)>,
    ) -> Vec<String> {
        let mut result = ids.to_vec();
        for id in ids {
            if let Some((l, c, k)) = resolve(id)
                && ((!l.scale_unlinked
                    && (c.path == "scale.x"
                        || c.path == "scale.y"
                        || (l.three_d && c.path == "scale.z")))
                    || (!l.position_separated && c.path.starts_with("position.")))
            {
                let path = if c.path.starts_with("position.") {
                    "position"
                } else {
                    "scale"
                };
                for id in self
                    .track_channels(&l.id, path)
                    .into_iter()
                    .flat_map(|c| &c.keys)
                    .filter(|other| (other.time - k.time).abs() < 1e-9)
                    .map(|k| k.id.clone())
                {
                    if !result.contains(&id) {
                        result.push(id);
                    }
                }
            }
        }
        result
    }
    /// timeline.ts:201–218 removes at all targets only when every axis has a key.
    pub fn property_diamond(
        &self,
        targets: &[(String, String)],
        time: f64,
    ) -> Result<Plan, ModelError> {
        finite(time)?;
        for (l, c) in targets {
            self.require_channel(l, c)?;
        }
        let all = targets.iter().all(|(l, c)| {
            self.index.channel(l, c).unwrap().keys.iter().any(|k| {
                (self.index.layer(l).unwrap().from + k.time - time).abs() < 0.5 / self.index.fps
            })
        });
        let mut commands = Vec::new();
        for (l, c) in targets {
            let at = self.index.channel(l, c).unwrap().keys.iter().find(|k| {
                (self.index.layer(l).unwrap().from + k.time - time).abs() < 0.5 / self.index.fps
            });
            if all {
                if let Some(k) = at {
                    commands.push(
                        KeyframeCommand::DeleteAt {
                            key_ids: vec![k.id.clone()],
                            time,
                        }
                        .into(),
                    );
                }
            } else if at.is_none() {
                commands.push(
                    KeyframeCommand::Add {
                        layer_id: l.clone(),
                        channel: c.clone(),
                        time,
                        key_id: pm_kernel::new_id("K"),
                        value: None,
                    }
                    .into(),
                );
            }
        }
        Ok(Plan::edit(commands, self.index.revision))
    }
    pub fn stopwatch(&self, layer: &str, channel: &str, time: f64) -> Result<Plan, ModelError> {
        self.require_channel(layer, channel)?;
        finite(time)?;
        Ok(Plan::edit(
            vec![
                PropertyCommand::ToggleStopwatch {
                    layer_id: layer.into(),
                    channel: channel.into(),
                    time,
                }
                .into(),
            ],
            self.index.revision,
        ))
    }
    pub fn scale_link(&self, layer: &str, linked: bool) -> Plan {
        Plan::edit(
            vec![
                LayerCommand::Set {
                    layer_id: layer.into(),
                    patch: LayerPatch {
                        scale_linked: Some(linked),
                        ..Default::default()
                    },
                }
                .into(),
            ],
            self.index.revision,
        )
    }
    pub fn mute(&self, layer: &str, time: f64) -> Result<Plan, ModelError> {
        let l = self
            .index
            .layer(layer)
            .ok_or_else(|| ModelError::UnknownId(layer.into()))?;
        let mut patch = Map::new();
        patch.insert("audioMuted", Value::Bool(!l.audio_muted));
        Ok(Plan::edit(
            vec![
                ContentCommand::Set {
                    layer_id: layer.into(),
                    patch,
                    time,
                }
                .into(),
            ],
            self.index.revision,
        ))
    }
    pub fn toggle_motion_blur(&self, layer: &str, time: f64) -> Result<Plan, ModelError> {
        let l = self
            .index
            .layer(layer)
            .ok_or_else(|| ModelError::UnknownId(layer.into()))?;
        if l.effectively_locked || l.kind == "audio" {
            return Ok(Plan::default());
        }
        Ok(Plan::edit(
            vec![
                LayerCommand::Set {
                    layer_id: layer.into(),
                    patch: LayerPatch {
                        motion_blur: Some(!l.motion_blur),
                        time,
                        ..Default::default()
                    },
                }
                .into(),
            ],
            self.index.revision,
        ))
    }
    pub fn cycle_label_color(&self, layer: &str) -> Result<Plan, ModelError> {
        let l = self.index.layer(layer).ok_or_else(|| ModelError::UnknownId(layer.into()))?;
        if l.effectively_locked { return Ok(Plan::default()); }
        let names = pm_design::Labels::NAMES;
        let next = l.label_color.as_deref().and_then(|color| names.iter().position(|s| *s == color))
            .map_or(Some(names[0]), |i| names.get(i + 1).copied());
        Ok(Plan::edit(vec![LayerCommand::Set {
            layer_id: layer.into(),
            patch: LayerPatch { label_color: Some(next.map(str::to_owned)), ..Default::default() },
        }.into()], self.index.revision))
    }

    pub fn cycle_blend_mode(&self, layer: &str, time: f64) -> Result<Plan, ModelError> {
        const MODES: [&str; 7] = [
            "normal",
            "multiply",
            "screen",
            "add",
            "overlay",
            "darken",
            "lighten",
        ];
        let l = self
            .index
            .layer(layer)
            .ok_or_else(|| ModelError::UnknownId(layer.into()))?;
        if l.effectively_locked || l.kind == "audio" {
            return Ok(Plan::default());
        }
        let next = MODES
            .iter()
            .position(|m| m.eq_ignore_ascii_case(&l.blend_mode))
            .map_or(MODES[0], |i| MODES[(i + 1) % MODES.len()]);
        Ok(Plan::edit(
            vec![
                LayerCommand::Set {
                    layer_id: layer.into(),
                    patch: LayerPatch {
                        blend: Some(next.to_owned()),
                        time,
                        ..Default::default()
                    },
                }
                .into(),
            ],
            self.index.revision,
        ))
    }
    /// A track row's switch (Tracks mode, v1's track view): `lock` locks or
    /// unlocks every clip on the lane, `visibility` hides or shows them (an
    /// audio lane's `mute` or `visibility` mutes or unmutes them), and `solo`
    /// solos or unsolos them — one undo step named for the track.
    /// The state flips from what the row shows: locked when every clip is,
    /// on when every clip is.
    pub fn track_switch(
        &self,
        area: crate::tracks::Area,
        lane: usize,
        switch: &str,
        _time: f64,
    ) -> Result<Plan, ModelError> {
        use crate::tracks::Area;
        let layout = self.track_layout();
        let count = match area {
            Area::Video => layout.video,
            Area::Audio => layout.audio,
            Area::Captions => layout.captions,
        };
        if lane >= count {
            return Err(ModelError::UnknownId(format!(
                "{area:?} track {}",
                lane + 1
            )));
        }
        let clips: Vec<_> = layout
            .items
            .iter()
            .filter(|i| i.area == area && i.lane == lane)
            .filter_map(|i| self.index.layer(&i.id))
            .collect();
        if clips.is_empty() {
            return Ok(Plan::default());
        }
        let audio = area == Area::Audio;
        let (label, commands): (&str, Vec<Command>) = match switch {
            "lock" => {
                let locked = clips.iter().all(|l| l.locked);
                let commands = clips
                    .iter()
                    .map(|l| {
                        LayerCommand::Set {
                            layer_id: l.id.clone(),
                            patch: LayerPatch {
                                locked: Some(!locked),
                                ..Default::default()
                            },
                        }
                        .into()
                    })
                    .collect();
                (if locked { "Unlock Track" } else { "Lock Track" }, commands)
            }
            "solo" => {
                let unlocked: Vec<_> = clips.iter().filter(|l| !l.effectively_locked).collect();
                if unlocked.is_empty() {
                    return Err(ModelError::Locked(clips[0].id.clone()));
                }
                let solo = unlocked.iter().all(|l| l.solo);
                let commands = unlocked
                    .iter()
                    .map(|l| {
                        LayerCommand::Set {
                            layer_id: l.id.clone(),
                            patch: LayerPatch {
                                solo: Some(!solo),
                                ..Default::default()
                            },
                        }
                        .into()
                    })
                    .collect();
                (if solo { "Unsolo Track" } else { "Solo Track" }, commands)
            }
            "mute" | "visibility" if audio => {
                let unlocked: Vec<_> = clips.iter().filter(|l| !l.effectively_locked).collect();
                if unlocked.is_empty() {
                    return Err(ModelError::Locked(clips[0].id.clone()));
                }
                // Pure audio layers silence via `on` (`visible`) rather than `d.audioMuted`
                // (which exists only on video/precomp embedded audio).
                let on = unlocked.iter().all(|l| l.visible);
                let commands = unlocked
                    .iter()
                    .map(|l| {
                        LayerCommand::Set {
                            layer_id: l.id.clone(),
                            patch: LayerPatch {
                                visible: Some(!on),
                                ..Default::default()
                            },
                        }
                        .into()
                    })
                    .collect();
                (if on { "Mute Track" } else { "Unmute Track" }, commands)
            }
            "visibility" => {
                let unlocked: Vec<_> = clips.iter().filter(|l| !l.effectively_locked).collect();
                if unlocked.is_empty() {
                    return Err(ModelError::Locked(clips[0].id.clone()));
                }
                let on = unlocked.iter().all(|l| l.visible);
                let commands = unlocked
                    .iter()
                    .map(|l| {
                        LayerCommand::Set {
                            layer_id: l.id.clone(),
                            patch: LayerPatch {
                                visible: Some(!on),
                                ..Default::default()
                            },
                        }
                        .into()
                    })
                    .collect();
                (if on { "Hide Track" } else { "Show Track" }, commands)
            }
            other => return Err(ModelError::UnknownId(other.into())),
        };
        let mut plan = Plan::edit(commands, self.index.revision);
        if let Some(pm_kernel::Call::Transact { label: slot, .. }) = plan.calls.first_mut() {
            *slot = Some(label.into());
        }
        Ok(plan)
    }
    /// Selects all clips on a track lane (a click on its track header).
    /// With Shift or Cmd, toggles or adds that track's clips in the selection.
    pub fn track_select(
        &mut self,
        area: crate::tracks::Area,
        lane: usize,
        modifiers: crate::Modifiers,
    ) -> Plan {
        let layout = self.track_layout();
        let lane_ids: Vec<String> = layout
            .items
            .iter()
            .filter(|i| i.area == area && i.lane == lane)
            .map(|i| i.id.clone())
            .collect();
        self.key_selection_active = false;
        let ids = if modifiers.shift || modifiers.command() {
            let mut next = self.selection.layers().to_vec();
            let all_selected = !lane_ids.is_empty()
                && lane_ids.iter().all(|id| next.iter().any(|s| s == id));
            if all_selected {
                next.retain(|id| !lane_ids.iter().any(|l| l == id));
            } else {
                for id in lane_ids {
                    if !next.iter().any(|s| s == &id) {
                        next.push(id);
                    }
                }
            }
            next
        } else {
            lane_ids
        };
        Plan {
            calls: vec![
                pm_kernel::SelectionCall::Layers { ids, add: false }
                    .user()
                    .into(),
            ],
            ..Default::default()
        }
    }
    /// The video clips whose sound shows on linked audio lane `n`.
    fn linked_ids(&self, n: usize) -> Vec<String> {
        let layout = self.track_layout();
        crate::tracks::linked_audio(&self.index, &layout)
            .into_iter()
            .nth(n)
            .map(|(_, ids)| ids)
            .unwrap_or_default()
    }
    /// A click on a linked audio lane's header selects its clips, as a click
    /// on any track header does.
    pub fn linked_select(&mut self, n: usize, modifiers: crate::Modifiers) -> Plan {
        let lane_ids = self.linked_ids(n);
        self.key_selection_active = false;
        let ids = if modifiers.shift || modifiers.command() {
            let mut next = self.selection.layers().to_vec();
            let all = !lane_ids.is_empty() && lane_ids.iter().all(|id| next.contains(id));
            if all {
                next.retain(|id| !lane_ids.contains(id));
            } else {
                next.extend(lane_ids.into_iter().filter(|id| !self.selection.layers().contains(id)));
            }
            next
        } else {
            lane_ids
        };
        Plan {
            calls: vec![pm_kernel::SelectionCall::Layers { ids, add: false }.user().into()],
            ..Default::default()
        }
    }
    /// A linked audio lane's switches: Mute silences its clips' own sound
    /// (their picture plays on), Solo and Lock act on its clips.
    pub fn linked_switch(&self, n: usize, switch: &str, time: f64) -> Result<Plan, ModelError> {
        let clips: Vec<_> = self
            .linked_ids(n)
            .iter()
            .filter_map(|id| self.index.layer(id))
            .filter(|l| !l.effectively_locked || switch == "lock")
            .collect();
        if clips.is_empty() {
            return Ok(Plan::default());
        }
        let (label, commands): (&str, Vec<Command>) = match switch {
            "mute" | "visibility" | "audio" => {
                let muted = clips.iter().all(|l| l.audio_muted);
                let commands = clips
                    .iter()
                    .map(|l| {
                        let mut patch = Map::new();
                        patch.insert("audioMuted", Value::Bool(!muted));
                        ContentCommand::Set { layer_id: l.id.clone(), patch, time }.into()
                    })
                    .collect();
                (if muted { "Unmute Track" } else { "Mute Track" }, commands)
            }
            "solo" => {
                let solo = clips.iter().all(|l| l.solo);
                let commands = clips
                    .iter()
                    .map(|l| {
                        LayerCommand::Set {
                            layer_id: l.id.clone(),
                            patch: LayerPatch { solo: Some(!solo), ..Default::default() },
                        }
                        .into()
                    })
                    .collect();
                (if solo { "Unsolo Track" } else { "Solo Track" }, commands)
            }
            "lock" => {
                let locked = clips.iter().all(|l| l.locked);
                let commands = clips
                    .iter()
                    .map(|l| {
                        LayerCommand::Set {
                            layer_id: l.id.clone(),
                            patch: LayerPatch { locked: Some(!locked), ..Default::default() },
                        }
                        .into()
                    })
                    .collect();
                (if locked { "Unlock Track" } else { "Lock Track" }, commands)
            }
            other => return Err(ModelError::UnknownId(other.into())),
        };
        let mut plan = Plan::edit(commands, self.index.revision);
        if let Some(pm_kernel::Call::Transact { label: slot, .. }) = plan.calls.first_mut() {
            *slot = Some(label.into());
        }
        Ok(plan)
    }
    /// The clips on V1, the primary track (Final Cut's storyline), in time
    /// order: (id, from, end).
    fn primary_clips(&self) -> Vec<(String, f64, f64)> {
        let layout = self.track_layout();
        let mut clips: Vec<_> = layout
            .items
            .iter()
            .filter(|i| i.area == crate::tracks::Area::Video && i.lane == 0 && i.depth == 0)
            .filter_map(|i| self.index.layer(&i.id))
            .map(|l| (l.id.clone(), l.from, l.from + l.duration))
            .collect();
        clips.sort_by(|a, b| a.1.total_cmp(&b.1));
        clips
    }
    /// Whether `id` is on V1, the primary track: on a magnetic storyline
    /// (`magneticStyle`) a plain trim of it ripples, as in Final Cut.
    pub fn on_storyline(&self, id: &str) -> bool {
        self.primary_clips().iter().any(|(clip, ..)| clip == id)
    }
    /// Where the primary track's last clip ends (Append, Final Cut's E).
    pub fn storyline_end(&self) -> f64 {
        self.primary_clips().iter().map(|c| c.2).fold(0., f64::max)
    }
    /// Room for `duration` seconds at `time` on V1, as Resolve's and Final
    /// Cut's source edits make it: Insert splits the clip under `time` and
    /// pushes V1 and every clip that starts at or after `time` later;
    /// Overwrite clears exactly that span of V1. Returns the commands (lanes
    /// pinned first, so new pieces keep their tracks) and V1's track number
    /// for the clip that goes in. One undo step with the clip's own add.
    pub fn storyline_room(
        &self,
        time: f64,
        duration: f64,
        insert: bool,
    ) -> Result<(Vec<Command>, u32), ModelError> {
        finite(time)?;
        finite(duration)?;
        let eps = 1. / self.index.fps.max(1.) / 4.;
        let lanes = crate::tracks::relative_lanes(&self.index, &self.reveal);
        let primary = self.primary_clips();
        let track = primary
            .first()
            .and_then(|(id, ..)| lanes.iter().find(|(l, _)| l == id).map(|(_, t)| *t))
            .unwrap_or(0);
        let mut commands: Vec<Command> = vec![pm_kernel::commands::timing::TimingCommand::PinTracks { lanes }.into()];
        let editable = |id: &str| self.index.layer(id).is_some_and(|l| !l.effectively_locked);
        if insert {
            let mut moved: Vec<(String, f64)> = vec![];
            for (id, from, end) in &primary {
                if !editable(id) {
                    continue;
                }
                if *from < time - eps && *end > time + eps {
                    // The clip under the playhead splits; its tail moves on.
                    let tail = pm_kernel::new_id("L");
                    commands.push(
                        pm_kernel::commands::timing::TimingCommand::Split {
                            layer_ids: vec![id.clone()],
                            time,
                            new_ids: vec![tail.clone()],
                        }
                        .into(),
                    );
                    moved.push((tail, time));
                } else if *from >= time - eps {
                    moved.push((id.clone(), *from));
                }
            }
            // Clips connected above or below that start at or after the
            // playhead move with the storyline; ones across it stay.
            for l in self.index.layers.iter() {
                if l.group.is_some() || l.effectively_locked || primary.iter().any(|(id, ..)| *id == l.id) {
                    continue;
                }
                if l.from >= time - eps {
                    moved.push((l.id.clone(), l.from));
                }
            }
            for (id, from) in moved {
                commands.push(
                    LayerCommand::Set {
                        layer_id: id,
                        patch: LayerPatch { from: Some(from + duration), ..Default::default() },
                    }
                    .into(),
                );
            }
        } else {
            let ids: Vec<String> = primary
                .iter()
                .filter(|(id, from, end)| editable(id) && *from < time + duration - eps && *end > time + eps)
                .map(|(id, ..)| id.clone())
                .collect();
            if !ids.is_empty() {
                commands.push(
                    pm_kernel::commands::timing::TimingCommand::RemoveRange {
                        layer_ids: ids,
                        start: time,
                        end: time + duration,
                        close: false,
                    }
                    .into(),
                );
            }
        }
        Ok((commands, track))
    }
    /// Delete on a magnetic storyline (`magneticStyle`): the selection is
    /// deleted, and only V1 closes up. Each later storyline clip moves up by
    /// the deleted storyline time before it, with the clips explicitly
    /// connected to it (parented to it, or its unlinked sound); nothing else
    /// moves, and nothing unselected is removed or trimmed. `None` when
    /// nothing selected is on V1.
    pub fn magnetic_delete(&self, ids: &[String], time: f64) -> Option<Plan> {
        let primary = self.primary_clips();
        let unlocked = |id: &str| self.index.layer(id).is_some_and(|l| !l.effectively_locked);
        let gone: Vec<(f64, f64)> = primary
            .iter()
            .filter(|(id, ..)| ids.contains(id) && unlocked(id))
            .map(|(_, from, end)| (*from, *end))
            .collect();
        if gone.is_empty() {
            return None;
        }
        let eps = 1. / self.index.fps.max(1.) / 4.;
        let lanes = crate::tracks::relative_lanes(&self.index, &self.reveal);
        let mut commands: Vec<Command> = vec![
            pm_kernel::commands::timing::TimingCommand::PinTracks { lanes }.into(),
            LayerCommand::DeleteAt { layer_ids: ids.to_vec(), time }.into(),
        ];
        let mut moved = std::collections::HashSet::new();
        for (id, from, _) in &primary {
            if ids.contains(id) {
                continue;
            }
            let shift: f64 = gone
                .iter()
                .filter(|(_, end)| *end <= from + eps)
                .map(|(start, end)| end - start)
                .sum();
            let Some(clip) = self.index.layer(id).filter(|l| !l.effectively_locked) else {
                continue;
            };
            if shift <= eps {
                continue;
            }
            let connected = self.index.layers.iter().filter(|l| {
                !ids.contains(&l.id)
                    && !l.effectively_locked
                    && (l.parent.as_deref() == Some(id.as_str())
                        || clip.detached_audio.as_deref() == Some(l.id.as_str()))
            }).map(|l| &**l);
            for l in std::iter::once(clip).chain(connected) {
                if moved.insert(l.id.clone()) {
                    commands.push(
                        LayerCommand::Set {
                            layer_id: l.id.clone(),
                            patch: LayerPatch { from: Some(l.from - shift), ..Default::default() },
                        }
                        .into(),
                    );
                }
            }
        }
        let mut plan = Plan::edit(commands, self.index.revision);
        if let Some(pm_kernel::Call::Transact { label: slot, .. }) = plan.calls.first_mut() {
            *slot = Some("Delete".into());
        }
        Some(plan)
    }
    /// Link Clips (Resolve's ⌥⌘L, Premiere's Link): toggles the selected
    /// video clips' sound between linked and unlinked. Unlinking puts a
    /// clip's own sound on an audio layer of its own (same media, same
    /// timing), which then moves and trims apart from its picture; the
    /// picture's sound is silenced so it plays once. Linking it again folds
    /// that audio layer back into its clip when the two are still in sync,
    /// and says so when they are not.
    pub fn toggle_link(&self, time: f64) -> Result<Plan, ModelError> {
        let selected: Vec<_> = self
            .selection
            .layers()
            .iter()
            .filter_map(|id| self.index.layer(id))
            .collect();
        // A detached sound (or its clip) selected: link them back.
        let mut relink = vec![];
        for l in self.index.layers.iter() {
            let Some(audio_id) = l.detached_audio.as_deref() else {
                continue;
            };
            if selected.iter().any(|s| s.id == l.id || s.id == audio_id) {
                relink.push((l, self.index.layer(audio_id)));
            }
        }
        let mut commands: Vec<Command> = vec![];
        if !relink.is_empty() {
            for (video, audio) in relink {
                // The clip's own sound comes back as the separate sound
                // last played: off (muted) stays muted. With that layer gone
                // there is nothing to go by, and its sound plays again.
                let muted = audio.is_some_and(|a| !a.visible || a.audio_muted);
                let mut patch = Map::new();
                patch.insert("audioMuted", Value::Bool(muted));
                patch.insert("detachedAudio", Value::Null);
                if let Some(audio) = audio {
                    let close = |a: f64, b: f64| (a - b).abs() < 1e-3;
                    if !(close(audio.from, video.from)
                        && close(audio.duration, video.duration)
                        && close(audio.trim, video.trim)
                        && close(audio.speed, video.speed))
                    {
                        return Err(ModelError::KernelPlan(format!(
                            "{}'s sound has been moved or trimmed apart from its picture: put it back in sync to link them",
                            video.name.to_string_lossy()
                        )));
                    }
                    commands.push(LayerCommand::Delete { layer_ids: vec![audio.id.clone()] }.into());
                }
                commands.push(ContentCommand::Set { layer_id: video.id.clone(), patch, time }.into());
            }
            let mut plan = Plan::edit(commands, self.index.revision);
            if let Some(pm_kernel::Call::Transact { label: slot, .. }) = plan.calls.first_mut() {
                *slot = Some("Link Clips".into());
            }
            return Ok(plan);
        }
        // Otherwise unlink every selected clip that carries its own sound.
        for video in selected.iter().filter(|l| {
            l.kind == "video" && l.embedded_audio && l.detached_audio.is_none() && !l.effectively_locked
        }) {
            let Some(asset) = video.asset.clone() else {
                continue;
            };
            // Audio layers play at their media's own rate.
            if (video.speed - 1.).abs() > 1e-6 {
                return Err(ModelError::KernelPlan(format!(
                    "{} plays at {}%: its sound can be unlinked at 100% speed",
                    video.name.to_string_lossy(),
                    (video.speed * 100.).round()
                )));
            }
            let id = pm_kernel::new_id("L");
            let mut content = Map::new();
            content.insert("asset", Value::from(asset));
            content.insert("trim", Value::Number(video.trim.into()));
            commands.push(
                LayerCommand::Add(Box::new(pm_kernel::commands::layers::AddLayer {
                    id: id.clone(),
                    layer_type: "audio".into(),
                    name: Some(video.name.to_string_lossy()),
                    comp: None,
                    from: Some(video.from),
                    duration: Some(video.duration),
                    content,
                    properties: Map::new(),
                    color: None,
                    index: None,
                    parent: None,
                    blend: None,
                    motion_blur: None,
                    // An audio layer is silenced by being off.
                    visible: Some(!video.audio_muted),
                    shy: None,
                    collapsed: None,
                    track: None,
                    time,
                }))
                .into(),
            );
            let mut patch = Map::new();
            patch.insert("audioMuted", Value::Bool(true));
            patch.insert("detachedAudio", Value::from(id));
            commands.push(ContentCommand::Set { layer_id: video.id.clone(), patch, time }.into());
        }
        if commands.is_empty() {
            return Ok(Plan::default());
        }
        let mut plan = Plan::edit(commands, self.index.revision);
        if let Some(pm_kernel::Call::Transact { label: slot, .. }) = plan.calls.first_mut() {
            *slot = Some("Unlink Clips".into());
        }
        Ok(plan)
    }
    /// Deletes every unlocked clip on a track lane in one undo step.
    pub fn delete_track_clips(
        &self,
        area: crate::tracks::Area,
        lane: usize,
        time: f64,
    ) -> Result<Plan, ModelError> {
        let layout = self.track_layout();
        let clips: Vec<_> = layout
            .items
            .iter()
            .filter(|i| i.area == area && i.lane == lane)
            .filter_map(|i| self.index.layer(&i.id))
            .collect();
        if clips.is_empty() {
            return Ok(Plan::default());
        }
        let unlocked: Vec<String> = clips
            .iter()
            .filter(|l| !l.effectively_locked)
            .map(|l| l.id.clone())
            .collect();
        if unlocked.is_empty() {
            return Err(ModelError::Locked(clips[0].id.clone()));
        }
        let mut plan = Plan::edit(
            vec![
                pm_kernel::TimingCommand::PinTracks {
                    lanes: crate::tracks::relative_lanes(&self.index, &self.reveal),
                }
                .into(),
                LayerCommand::DeleteAt {
                    layer_ids: unlocked,
                    time,
                }
                .into(),
            ],
            self.index.revision,
        );
        if let Some(pm_kernel::Call::Transact { label: slot, .. }) = plan.calls.first_mut() {
            *slot = Some("Delete Track Clips".into());
        }
        Ok(plan)
    }
    /// Finds a closeable gap `(gap_start, gap_end)` on `(area, lane)` containing
    /// `click_time` — empty space between clips (or before the first clip) with
    /// at least one unlocked clip after it on that track.
    pub fn track_gap(
        &self,
        area: crate::tracks::Area,
        lane: usize,
        click_time: f64,
    ) -> Option<(f64, f64)> {
        if !click_time.is_finite() || click_time < 0. {
            return None;
        }
        let layout = self.track_layout();
        let mut spans: Vec<(f64, f64, bool)> = layout
            .items
            .iter()
            .filter(|i| i.area == area && i.lane == lane && i.parent.is_none())
            .filter_map(|i| {
                let l = self.index.layer(&i.id)?;
                Some((i.from, i.from + i.duration, l.effectively_locked))
            })
            .collect();
        if spans.is_empty() {
            return None;
        }
        spans.sort_by(|a, b| a.0.total_cmp(&b.0));
        // Point must not lie inside any clip on this track.
        if spans
            .iter()
            .any(|&(s, e, _)| click_time >= s - 1e-6 && click_time <= e + 1e-6)
        {
            return None;
        }
        let gap_start = spans
            .iter()
            .filter(|&&(.., e, _)| e <= click_time + 1e-6)
            .map(|&(_, e, _)| e)
            .fold(0.0_f64, f64::max);
        let gap_end = spans
            .iter()
            .filter(|&&(s, _, _)| s >= click_time - 1e-6)
            .map(|&(s, _, _)| s)
            .reduce(f64::min)?;
        if gap_end - gap_start <= 1e-6 {
            return None;
        }
        // Need at least one unlocked clip starting at or after the gap's end.
        let has_movable = spans
            .iter()
            .any(|&(s, _, locked)| !locked && s >= gap_end - 1e-6);
        has_movable.then_some((gap_start, gap_end))
    }
    /// Closes the gap on `(area, lane)` containing `click_time` (Ripple Delete
    /// on a gap), keeping every clip on its track.
    pub fn ripple_delete_gap(
        &self,
        area: crate::tracks::Area,
        lane: usize,
        click_time: f64,
    ) -> Result<Plan, ModelError> {
        let Some((gap_start, gap_end)) = self.track_gap(area, lane, click_time) else {
            return Ok(Plan::default());
        };
        let layout = self.track_layout();
        let shift = gap_start - gap_end;
        let moving: Vec<String> = layout
            .items
            .iter()
            .filter(|i| {
                i.area == area
                    && i.lane == lane
                    && i.parent.is_none()
                    && i.from >= gap_end - 1e-6
            })
            .filter(|i| {
                self.index
                    .layer(&i.id)
                    .is_some_and(|l| !l.effectively_locked)
            })
            .map(|i| i.id.clone())
            .collect();
        if moving.is_empty() {
            return Ok(Plan::default());
        }
        let mut plan = Plan::edit(
            vec![
                pm_kernel::TimingCommand::PinTracks {
                    lanes: crate::tracks::relative_lanes(&self.index, &self.reveal),
                }
                .into(),
                pm_kernel::TimingCommand::Move {
                    layer_ids: moving,
                    delta: shift,
                }
                .into(),
            ],
            self.index.revision,
        );
        if let Some(pm_kernel::Call::Transact { label: slot, .. }) = plan.calls.first_mut() {
            *slot = Some("Close Gap".into());
        }
        Ok(plan)
    }
    /// Moves the selected clips visually up (`direction > 0`) or down
    /// (`direction < 0`) by one track in Tracks mode (Option+Up /
    /// Option+Down): video and captions move up to higher track
    /// numbers (`V1 -> V2`), while audio moves up toward `A1` (`A2 -> A1`) and
    /// down to higher track numbers (`A1 -> A2`).
    pub fn move_selected_tracks(&self, direction: isize) -> Result<Plan, ModelError> {
        if direction == 0 {
            return Ok(Plan::default());
        }
        let ids: Vec<String> = self
            .selection
            .layers()
            .iter()
            .filter(|id| {
                self.index
                    .layer(id)
                    .is_some_and(|l| !l.effectively_locked)
            })
            .cloned()
            .collect();
        if ids.is_empty() {
            return Ok(Plan::default());
        }
        let lanes = crate::tracks::LaneDelta {
            video: direction,
            audio: -direction,
            captions: direction,
        };
        let ops = Self::track_move_ops(
            &self.index,
            &self.reveal,
            &ids,
            0.,
            lanes,
            pm_kernel::Origin::Interface,
            true,
        )?;
        if ops.is_empty() {
            return Ok(Plan::default());
        }
        let label = if direction > 0 {
            "Move Clip Up a Track"
        } else {
            "Move Clip Down a Track"
        };
        Ok(Plan {
            calls: vec![pm_kernel::Call::Transact {
                label: Some(label.into()),
                body: pm_kernel::WriteBody::Ops(ops),
                expected_revision: Some(self.index.revision),
            }],
            expected_document: Some(self.index.doc_id),
            required_origin: Some(pm_kernel::Origin::Interface),
            ..Default::default()
        })
    }
    /// Reorder is addressed by destination ID; resolve index in this revision and
    /// fence the transaction. Group pose/cycle and lock validation stays in kernel.
    pub fn reorder(
        &self,
        ids: &[String],
        target: &str,
        after: bool,
        time: f64,
    ) -> Result<Plan, ModelError> {
        self.drop_layers(
            ids,
            target,
            if after {
                DropMode::After
            } else {
                DropMode::Before
            },
            time,
            pm_kernel::Origin::Interface,
        )
    }
    pub fn import_drop(
        &self,
        time: f64,
        before_layer: Option<String>,
        alt: bool,
    ) -> Result<HostEffect, ModelError> {
        finite(time)?;
        if let Some(id) = &before_layer {
            self.index
                .layer(id)
                .ok_or_else(|| ModelError::UnknownId(id.clone()))?;
        }
        Ok(HostEffect::Import {
            time: frame(time, self.index.fps).max(0.),
            before_layer,
            as_folder: alt,
        })
    }
    /// Quick offset preserves exact subframes, relative timing within each layer,
    /// and every unknown key field. A group index is supplied per selected key.
    /// timeline.ts:222–270; keyframe replacement still validates in the kernel.
    pub fn quick_offset_keys(
        &self,
        groups: &[Vec<String>],
        requested: f64,
        time: f64,
    ) -> Result<Plan, ModelError> {
        finite(requested)?;
        finite(time)?;
        if groups.len() < 2 {
            return Ok(Plan::default());
        }
        let mut total = requested;
        let mut selected = std::collections::HashMap::new();
        for (i, group) in groups.iter().enumerate() {
            for id in group {
                let (l, _, k) = self
                    .index
                    .key(id)
                    .ok_or_else(|| ModelError::UnknownId(id.clone()))?;
                if l.effectively_locked {
                    return Err(ModelError::Locked(l.id.clone()));
                }
                let factor = i as f64 / (groups.len() - 1) as f64;
                if factor > 0. {
                    let composition = l.from + k.time;
                    total = total
                        .max((composition.min(0.) - composition) / factor)
                        .min((composition.max(self.index.duration) - composition) / factor);
                }
                if selected.insert(id.clone(), factor).is_some() {
                    return Err(ModelError::InvalidGesture);
                }
            }
        }
        let mut commands = Vec::new();
        for l in &self.index.layers {
            for c in l.channels() {
                if !c.keys.iter().any(|k| selected.contains_key(&k.id)) {
                    continue;
                }
                let destinations: Vec<_> = c
                    .keys
                    .iter()
                    .filter_map(|k| selected.get(&k.id).map(|factor| k.time + factor * total))
                    .collect();
                let keys: Vec<_> = c
                    .keys
                    .iter()
                    .filter(|k| {
                        selected.contains_key(&k.id)
                            || !destinations.iter().any(|t| (*t - k.time).abs() < 1e-9)
                    })
                    .map(|k| {
                        let mut spec = KeyframeSpec::new(
                            k.time + selected.get(&k.id).copied().unwrap_or(0.) * total,
                            k.value.to_value(),
                        );
                        spec.id = Some(k.id.clone());
                        spec.temporal = Some(k.stored.to_value());
                        spec
                    })
                    .collect();
                commands.push(
                    KeyframeCommand::Replace(Box::new(ReplaceKeyframes {
                        layer_id: l.id.clone(),
                        channel: c.path.clone(),
                        keyframes: keys,
                        replace: true,
                        expression: None,
                        preserve_hand_edits: false,
                        time,
                    }))
                    .into(),
                );
            }
        }
        Ok(Plan::edit(commands, self.index.revision))
    }
    /// Produces the typed caption request.
    pub fn caption_edit(&self, layer: &str, edit: CaptionEdit) -> Result<Plan, ModelError> {
        let l = self
            .index
            .layer(layer)
            .ok_or_else(|| ModelError::UnknownId(layer.into()))?;
        if l.kind != "captions" {
            return Err(ModelError::UnknownId(layer.into()));
        }
        if l.effectively_locked {
            return Err(ModelError::Locked(layer.into()));
        }
        Ok(Plan::edit(
            vec![
                pm_kernel::CaptionCommand::Edit {
                    layer_id: layer.into(),
                    edit,
                }
                .into(),
            ],
            self.index.revision,
        ))
    }
}

/// Pure text-animator drag arithmetic, text-stagger.ts:103–113.
#[derive(Clone, Copy, Debug)]
pub struct TextStagger {
    pub delay: f64,
    pub duration: f64,
    pub stagger: f64,
    pub cascade: f64,
}
impl TextStagger {
    pub fn commands(
        self,
        layer: &str,
        animator: &str,
        stretch: bool,
        delta: f64,
        fps: f64,
        time: f64,
    ) -> Result<Vec<Command>, ModelError> {
        for v in [
            self.delay,
            self.duration,
            self.stagger,
            self.cascade,
            delta,
            fps,
            time,
        ] {
            finite(v)?;
        }
        if fps <= 0. {
            return Err(ModelError::InvalidNumber);
        }
        let values = if !stretch {
            vec![("delay", frame(self.delay + delta, fps))]
        } else {
            let span = self.duration + self.cascade;
            if span <= 0. {
                vec![("duration", frame(delta, fps).max(0.))]
            } else {
                let scale = frame(span + delta, fps).max(1. / fps) / span;
                vec![
                    (
                        "duration",
                        (self.duration * scale * 1e3 + 0.5).floor() / 1e3,
                    ),
                    ("stagger", (self.stagger * scale * 1e3 + 0.5).floor() / 1e3),
                ]
            }
        };
        Ok(values
            .into_iter()
            .map(|(key, value)| {
                let mut set = SetProperty::new(layer, format!("ta.{animator}.{key}"), value, time);
                set.preserve_hand_edits = false;
                PropertyCommand::Set(set).into()
            })
            .collect())
    }
}

/// Independent cue selection, caption-track.ts:157–171. Modifier clicks toggle
/// cue membership without starting a drag; choosing a layer clears cue selection.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CueSelection {
    pub layer: Option<String>,
    pub ids: Vec<String>,
}
impl CueSelection {
    pub fn click(&mut self, layer: &str, id: &str, additive: bool) -> bool {
        if self.layer.as_deref() != Some(layer) {
            self.ids.clear();
            self.layer = Some(layer.into());
        }
        let selected = self.ids.iter().any(|i| i == id);
        if additive {
            if selected {
                self.ids.retain(|i| i != id);
            } else {
                self.ids.push(id.into());
            }
            false
        } else {
            if !selected {
                self.ids = vec![id.into()];
            }
            true
        }
    }
    pub fn clear(&mut self) {
        *self = Self::default();
    }
}

/// Strict identity filtering for semantic marquee/hit results.
pub fn unique_ids(ids: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut seen = HashSet::new();
    ids.into_iter()
        .filter(|id| seen.insert(id.clone()))
        .collect()
}

#[derive(Clone, Copy, Debug)]
pub enum TrackHeaderAction {
    Select,
    Lock,
    Visible,
    Disclosure,
}
impl TimelineModel {
    /// Tracks use modifier toggles, unlike Layers' Shift range (track-view.ts:665).
    pub fn select_track_layer(
        &mut self,
        id: &str,
        modifiers: crate::Modifiers,
    ) -> Result<(Vec<pm_kernel::Call>, bool), ModelError> {
        self.index
            .layer(id)
            .ok_or_else(|| ModelError::UnknownId(id.into()))?;
        self.key_selection_active = false;
        let mut ids = self.selection.layers().to_vec();
        let selected = ids.iter().any(|i| i == id);
        let drag = if modifiers.shift || modifiers.command() {
            if selected {
                ids.retain(|i| i != id);
            } else {
                ids.push(id.into());
            }
            !selected
        } else {
            if !selected {
                ids = vec![id.into()];
            }
            true
        };
        Ok((
            vec![
                pm_kernel::SelectionCall::Layers { ids, add: false }
                    .user()
                    .into(),
            ],
            drag,
        ))
    }
    pub fn track_header(
        &mut self,
        area: crate::tracks::Area,
        lane: usize,
        action: TrackHeaderAction,
    ) -> Plan {
        let layout = self.track_layout();
        let ids: Vec<_> = layout
            .items
            .iter()
            .filter(|i| i.area == area && i.lane == lane)
            .map(|i| i.id.clone())
            .collect();
        if ids.is_empty() {
            return Plan::default();
        }
        match action {
            TrackHeaderAction::Select => {
                self.key_selection_active = false;
                Plan {
                    calls: vec![
                        pm_kernel::SelectionCall::Layers { ids, add: false }
                            .user()
                            .into(),
                    ],
                    ..Default::default()
                }
            }
            TrackHeaderAction::Lock | TrackHeaderAction::Visible => {
                let state = if matches!(action, TrackHeaderAction::Lock) {
                    ids.iter().all(|id| self.index.layer(id).unwrap().locked)
                } else {
                    ids.iter().any(|id| self.index.layer(id).unwrap().visible)
                };
                let commands = ids
                    .into_iter()
                    .map(|id| {
                        LayerCommand::Set {
                            layer_id: id,
                            patch: if matches!(action, TrackHeaderAction::Lock) {
                                LayerPatch {
                                    locked: Some(!state),
                                    ..Default::default()
                                }
                            } else {
                                LayerPatch {
                                    visible: Some(!state),
                                    ..Default::default()
                                }
                            },
                        }
                        .into()
                    })
                    .collect();
                Plan::edit(commands, self.index.revision)
            }
            TrackHeaderAction::Disclosure => {
                let ids: Vec<_> = ids
                    .into_iter()
                    .filter(|id| {
                        self.index.layer(id).unwrap().kind != "group"
                            && self
                                .index
                                .layer(id)
                                .unwrap()
                                .channels()
                                .iter()
                                .any(|c| !c.keys.is_empty())
                    })
                    .collect();
                let open = !ids.iter().any(|id| {
                    !self
                        .reveal
                        .layers
                        .get(id)
                        .map(|d| d.collapsed)
                        .unwrap_or(self.index.layer(id).unwrap().collapsed)
                });
                for id in ids {
                    self.reveal.layers.entry(id).or_default().collapsed = !open;
                }
                self.rebuild_rows();
                Plan::default()
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DropMode {
    Before,
    Inside,
    After,
}
impl TimelineModel {
    /// timeline.ts:3467–3492. Plan command-validated membership changes then an
    /// ID permutation on a scratch snapshot. This never writes a live document.
    pub fn drop_layers(
        &self,
        ids: &[String],
        target: &str,
        mode: DropMode,
        time: f64,
        origin: pm_kernel::Origin,
    ) -> Result<Plan, ModelError> {
        use pm_kernel::{Call, WriteBody, model};
        use pm_model::{Document, JsString, Op};
        finite(time)?;
        if ids.is_empty() {
            return Ok(Plan::default());
        }
        let target_layer = self
            .index
            .layer(target)
            .ok_or_else(|| ModelError::UnknownId(target.into()))?;
        if target_layer.effectively_locked {
            return Err(ModelError::Locked(target.into()));
        }
        if mode == DropMode::Inside && target_layer.kind != "group" {
            return Err(ModelError::InvalidGesture);
        }
        let expanded = self.index.expanded_ids(ids);
        let selected: HashSet<_> = expanded.iter().map(String::as_str).collect();
        if selected.contains(target) {
            return Err(ModelError::InvalidGesture);
        }
        for id in ids {
            self.index
                .layer(id)
                .ok_or_else(|| ModelError::UnknownId(id.clone()))?;
        }
        for id in &expanded {
            if self.index.layer(id).unwrap().effectively_locked {
                return Err(ModelError::Locked(id.clone()));
            }
        }
        let requested: HashSet<_> = ids.iter().map(String::as_str).collect();
        let roots: Vec<_> = expanded
            .iter()
            .filter(|id| {
                requested.contains(id.as_str())
                    && !self
                        .index
                        .layer(id)
                        .unwrap()
                        .group
                        .as_deref()
                        .is_some_and(|group| selected.contains(group))
            })
            .cloned()
            .collect();
        let group = if mode == DropMode::Inside {
            Some(target.into())
        } else {
            target_layer.group.clone()
        };
        let source = self
            .index
            .source
            .as_ref()
            .ok_or(ModelError::InvalidGesture)?;
        let mut scratch = Document::from_root(source.root().cloned(), source.revision);
        let mut ops = Vec::new();
        let changing: Vec<_> = roots
            .into_iter()
            .filter(|id| self.index.layer(id).unwrap().group != group)
            .collect();
        if !changing.is_empty() {
            let command: Command = GroupCommand::MoveToGroup {
                layer_ids: changing,
                group,
                time,
            }
            .into();
            let next = command
                .plan(scratch.root().unwrap(), origin)
                .map_err(|e| ModelError::KernelPlan(e.to_string()))?;
            scratch
                .apply_ops(&next)
                .map_err(|e| ModelError::KernelPlan(e.to_string()))?;
            ops.extend(next);
        }
        let mut remaining: Vec<_> = self
            .index
            .layers
            .iter()
            .filter(|l| !selected.contains(l.id.as_str()))
            .map(|l| l.id.clone())
            .collect();
        let mut at = remaining
            .iter()
            .position(|id| id == target)
            .ok_or(ModelError::InvalidGesture)?;
        if mode != DropMode::Before {
            at += 1;
            if mode == DropMode::After {
                let descendants: HashSet<_> = self
                    .index
                    .expanded_ids(&[target.into()])
                    .into_iter()
                    .collect();
                while at < remaining.len() && descendants.contains(&remaining[at]) {
                    at += 1;
                }
            }
        }
        remaining.splice(at..at, expanded);
        let mut path = model::comp_path(self.index.comp_id.as_deref());
        path.push("layers".into());
        ops.push(Op::Order {
            path,
            ids: remaining
                .iter()
                .map(|id| JsString::from(id.as_str()))
                .collect(),
        });
        Ok(Plan {
            calls: vec![Call::Transact {
                label: Some("Move Layers".into()),
                body: WriteBody::Ops(ops),
                expected_revision: Some(self.index.revision),
            }],
            expected_document: Some(self.index.doc_id),
            required_origin: Some(origin),
            ..Default::default()
        })
    }
    /// Computes the exact kernel ops for a Tracks move (timing, preferred track,
    /// and safe stack reorder). When `skip_locked_resting` is true, untouched
    /// locked layers keep their stored `track` instead of blocking the move.
    pub(crate) fn track_move_ops(
        index: &crate::TimelineIndex,
        reveal: &crate::RevealState,
        ids: &[String],
        delta: f64,
        lanes: crate::tracks::LaneDelta,
        origin: pm_kernel::Origin,
        skip_locked_resting: bool,
    ) -> Result<Vec<pm_model::Op>, ModelError> {
        use pm_kernel::model;
        use pm_model::{Document, JsString, Op, Patch};
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let planned = crate::tracks::plan_move(index, reveal, ids, delta, lanes)?;
        let source = index.source.as_ref().ok_or(ModelError::InvalidGesture)?;
        let mut scratch = Document::from_root(source.root().cloned(), source.revision);
        let mut ops = Vec::new();
        for l in &planned {
            let before = index.layer(&l.id).unwrap();
            if l.from != before.from {
                let cmd: Command = LayerCommand::Set {
                    layer_id: l.id.clone(),
                    patch: LayerPatch {
                        from: Some(l.from),
                        ..Default::default()
                    },
                }
                .into();
                let next = cmd
                    .plan(scratch.root().unwrap(), origin)
                    .map_err(|e| ModelError::KernelPlan(e.to_string()))?;
                scratch
                    .apply_ops(&next)
                    .map_err(|e| ModelError::KernelPlan(e.to_string()))?;
                ops.extend(next);
            }
            if l.track != before.preferred_track {
                if before.effectively_locked {
                    if skip_locked_resting {
                        continue;
                    }
                    return Err(ModelError::Locked(l.id.clone()));
                }
                let loc = model::find_layer(scratch.root().unwrap(), &l.id)
                    .ok_or_else(|| ModelError::UnknownId(l.id.clone()))?;
                let mut path = loc.path();
                path.push("track".into());
                ops.push(Op::Leaf(Patch::set(path, Value::Number(l.track as f64))));
            }
        }
        // Only the moved clips change place in the stack, and only where no
        // untouched relation changes (see `tracks::move_order`).
        let order: Vec<String> = planned.iter().map(|l| l.id.clone()).collect();
        if let Some(stack) = crate::tracks::move_order(index, ids, &order) {
            let mut path = model::comp_path(index.comp_id.as_deref());
            path.push("layers".into());
            ops.push(Op::Order {
                path,
                ids: stack.iter().map(|id| JsString::from(id.as_str())).collect(),
            });
        }
        Ok(ops)
    }
    /// Track stack and preferences commit together using the kernel's native
    /// operation transaction. Target checks, origin and revision are fenced;
    /// document/history/journal authority stays in pm-kernel.
    pub fn move_tracks(
        &self,
        ids: &[String],
        delta: f64,
        lanes: crate::tracks::LaneDelta,
        origin: pm_kernel::Origin,
    ) -> Result<Plan, ModelError> {
        use pm_kernel::{Call, WriteBody};
        if ids.is_empty() {
            return Ok(Plan::default());
        }
        let ops = Self::track_move_ops(
            &self.index,
            &self.reveal,
            ids,
            delta,
            lanes,
            origin,
            false,
        )?;
        Ok(Plan {
            calls: vec![Call::Transact {
                label: Some("Move Clips".into()),
                body: WriteBody::Ops(ops),
                expected_revision: Some(self.index.revision),
            }],
            expected_document: Some(self.index.doc_id),
            required_origin: Some(origin),
            ..Default::default()
        })
    }
}

impl TimelineModel {
    /// timeline.ts:161–199: property commands retarget by effect/mask ordinal,
    /// compatible type and exact ownership. Unknown paths are never guessed.
    pub fn property_targets(
        &self,
        primary: &str,
        paths: &[String],
    ) -> Result<Vec<(String, String)>, ModelError> {
        let source = self
            .index
            .layer(primary)
            .ok_or_else(|| ModelError::UnknownId(primary.into()))?;
        let selected = self.selection.layers();
        let candidates: Vec<_> = if selected.iter().any(|id| id == primary) {
            self.index
                .layers
                .iter()
                .filter(|l| selected.contains(&l.id))
                .map(|l| &**l)
                .collect()
        } else {
            vec![source]
        };
        let mut result = Vec::new();
        for l in candidates {
            if l.effectively_locked {
                continue;
            }
            let mut parent = l.group.as_ref();
            let mut seen = HashSet::new();
            let mut implied = false;
            while let Some(id) = parent {
                if !seen.insert(id) {
                    break;
                }
                if selected.contains(id) {
                    implied = true;
                    break;
                }
                parent = self.index.layer(id).and_then(|l| l.group.as_ref());
            }
            if implied {
                continue;
            }
            for path in paths {
                let mapped = if path.starts_with("c.") {
                    Some(path.clone())
                } else if path.starts_with("l.") {
                    if l.kind != "audio" || path == "l.on" {
                        Some(path.clone())
                    } else {
                        None
                    }
                } else if path.starts_with("u.") || path.starts_with("x.") {
                    if source.kind == l.kind
                        && (source.kind != "extension" || source.definition == l.definition)
                    {
                        Some(path.clone())
                    } else {
                        None
                    }
                } else if ["g.", "mp.", "ta.", "ts."]
                    .iter()
                    .any(|p| path.starts_with(p))
                {
                    if source.id == l.id {
                        Some(path.clone())
                    } else {
                        None
                    }
                } else if let Some(rest) = path.strip_prefix("m.") {
                    rest.split_once('.').and_then(|(id, suffix)| {
                        source
                            .masks
                            .iter()
                            .position(|m| m == id)
                            .and_then(|i| l.masks.get(i))
                            .map(|id| format!("m.{id}.{suffix}"))
                    })
                } else if let Some((id, suffix)) = path.split_once('.') {
                    source
                        .effects
                        .iter()
                        .position(|fx| fx.0 == id)
                        .and_then(|i| {
                            l.effects
                                .get(i)
                                .filter(|fx| fx.1 == source.effects[i].1)
                                .map(|fx| format!("{}.{suffix}", fx.0))
                        })
                        .or_else(|| self.index.channel(&l.id, path).map(|_| path.clone()))
                } else {
                    Some(path.clone())
                };
                if let Some(path) = mapped
                    && self.index.channel(&l.id, &path).is_some()
                {
                    result.push((l.id.clone(), path));
                }
            }
        }
        Ok(result)
    }
    /// Shared inspector scale binding semantics, controls/binding.ts:39–67.
    /// The evaluated baselines are explicit inputs; no static-value approximation.
    pub fn scale_value(
        &self,
        layer: &str,
        axis: &str,
        value: f64,
        time: f64,
        primary: f64,
        other: f64,
    ) -> Result<Plan, ModelError> {
        let paired = match axis {
            "scale.x" => "scale.y",
            "scale.y" => "scale.x",
            _ => return Err(ModelError::UnknownId(axis.into())),
        };
        self.scale_values(layer, axis, value, time, primary, &[(paired, other)])
    }
    /// Linked scale semantics across all active axes (`scale.x`, `scale.y`, and
    /// `scale.z` in 3D mode), matching `panel-inspector`.
    pub fn scale_values(
        &self,
        layer: &str,
        axis: &str,
        value: f64,
        time: f64,
        primary: f64,
        peers: &[(&str, f64)],
    ) -> Result<Plan, ModelError> {
        for n in [value, time, primary] {
            finite(n)?;
        }
        for (_, other) in peers {
            finite(*other)?;
        }
        if !matches!(axis, "scale.x" | "scale.y" | "scale.z") {
            return Err(ModelError::UnknownId(axis.into()));
        }
        let l = self
            .index
            .layer(layer)
            .ok_or_else(|| ModelError::UnknownId(layer.into()))?;
        self.require_channel(layer, axis)?;
        let animated = std::iter::once(axis)
            .chain(peers.iter().map(|(p, _)| *p))
            .filter_map(|p| self.index.channel(layer, p))
            .any(|c| !c.keys.is_empty());
        let mut set = SetProperty::new(layer, axis, value, time);
        set.preserve_hand_edits = false;
        set.mark_intent = true;
        if animated {
            set.mode = pm_kernel::commands::properties::KeyMode::Keyframe;
        }
        let mut commands = vec![PropertyCommand::Set(set.clone()).into()];
        if l.scale_linked {
            for (paired, other) in peers {
                if *paired == axis || self.index.channel(layer, paired).is_none() {
                    continue;
                }
                let mut peer_set = set.clone();
                peer_set.channel = (*paired).into();
                peer_set.value = Value::Number(
                    value
                        * if primary.abs() > 1e-8 {
                            *other / primary
                        } else {
                            1.
                        },
                );
                commands.push(PropertyCommand::Set(peer_set).into());
            }
        }
        Ok(Plan::edit(commands, self.index.revision))
    }
}
