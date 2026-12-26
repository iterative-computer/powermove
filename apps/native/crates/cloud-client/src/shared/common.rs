//! The version a merge of two others starts from.
use super::{
    Shared,
    lock::{EXTENSIONS, FONTS, Lock, canonical},
    media,
};
use crate::Result;
use pm_ext_history::ObjectId;
use pm_kernel::project_merge;
use pm_project_history::{Common, Files, Side, With, Without};
use pm_text::project_fonts::{self, FontsLock};

impl Shared<'_> {
    /// The last version both `ours` and `theirs` go on from, whatever was
    /// started again in between. Where each had the other's merged before
    /// there are several, and what they have in common may not be here: then
    /// one is made of what is known, which stays on this Mac and which nothing
    /// names. With it, what the two are without once they are merged.
    pub(super) fn base(&self, ours: &Side, theirs: &Side, with: With) -> Result<(Option<ObjectId>, Without)> {
        let Common { here, less, without, gone } = self.history.common(ours, theirs, with)?;
        if here.len() < 2 && less.is_empty() && gone.is_none() {
            return Ok((here.first().copied(), without));
        }
        let sides = [&self.history.files(ours.version)?, &self.history.files(theirs.version)?];
        let made = |files, from: &[ObjectId], without| {
            self.history.commit_merge(files, from, None, without, &self.author(), "Both have")
        };
        let mut base = None;
        for mut next in here {
            if let Some(less) = less.get(&next) {
                let (mut files, mut side) = (self.history.files(next)?, self.history.side(next)?);
                for merge in less {
                    let said = [ours, theirs].into_iter().find_map(|side| side.without.get(merge));
                    side.without.entry(*merge).or_insert_with(|| said.cloned().unwrap_or_default());
                    if !self.history.has(*merge)? {
                        // What it brought shows only in what undoing it took
                        // away, among what else was changed then.
                        let undid = self.history.files(self.history.undid([ours, theirs], *merge)?)?;
                        files = alike(&Files::new(), &files, &undid, sides)?;
                        continue;
                    }
                    let before = self.files_or_none(self.history.version(*merge)?.parent)?;
                    files = self.both(&self.history.files(*merge)?, &files, &before, sides)?;
                }
                next = made(files, &[next], side.without)?;
            }
            base = Some(match base {
                Some(base) => {
                    let (was, without) = self.base(&self.history.side(base)?, &self.history.side(next)?, With::Branch)?;
                    let was = self.files_or_none(was)?;
                    let files = self.both(&was, &self.history.files(base)?, &self.history.files(next)?, sides)?;
                    made(files, &[base, next], without)?
                }
                None => next,
            });
        }
        let Some(mut gone) = gone else {
            return Ok((base, without));
        };
        // The same whoever merges.
        gone.sort();
        let was = self.files_or_none(base)?;
        let mut each = vec![];
        for took in gone {
            let mut files = was.clone();
            for (version, from) in took.by {
                let from = from.map(|from| self.history.files(from)).transpose()?;
                files = self.both(from.as_ref().unwrap_or(&was), &files, &self.history.files(version)?, sides)?;
            }
            each.push((took.only, files));
        }
        let files = match &each[..] {
            [(true, files), (false, _)] | [(false, _), (true, files)] => files.clone(),
            [(_, one), (_, other)] => alike(&was, one, other, sides)?,
            _ => unreachable!("two sides"),
        };
        let known = base.map(|base| self.history.side(base)).transpose()?.map(|base| base.without);
        Ok((Some(made(files, base.as_slice(), known.unwrap_or_default())?), without))
    }
    fn files_or_none(&self, version: Option<ObjectId>) -> Result<Files> {
        Ok(version.map(|version| self.history.files(version)).transpose()?.unwrap_or_default())
    }
    /// What `one` and `other` come to for a merge of `sides`, which both go on
    /// from the two of them. They last had `was` in common.
    fn both(&self, was: &Files, one: &Files, other: &Files, sides: [&Files; 2]) -> Result<Files> {
        let mut files = project_merge::common(was, one, other, sides).map_err(media::here)?;
        let locks = [lock(was)?, lock(one)?, lock(other)?];
        let mut locked = Lock::merge(&locks[0], &locks[1], &locks[2]);
        locked.entries.retain(|id, _| {
            let [was, one, other] = locks.each_ref().map(|lock| lock.entries.get(id));
            one == other || was == one || was == other
        });
        // The files of a copy are merged as they are in any other merge.
        for (id, one) in &locks[1].entries {
            if let Some(other) = locks[2].entries.get(id).filter(|other| one.hold.is_some() && other.hold.is_some())
                && !locked.entries.contains_key(id)
                && let Some(both) = self.both_copies(id, locks[0].entries.get(id), one, other)?
            {
                locked.entries.insert(id.clone(), both);
            }
        }
        let faces = [media::fonts(was)?, media::fonts(one)?, media::fonts(other)?];
        let (mut fonts, clashes) = project_fonts::merge(&faces[0], &faces[1], &faces[2]);
        for clash in clashes {
            fonts.remove(&clash.family, &clash.style);
        }
        uses(&mut files, locked, &locks, &fonts);
        Ok(files)
    }
}
/// What `one` and `other` both had of what isn't here, for the same.
fn alike(was: &Files, one: &Files, other: &Files, sides: [&Files; 2]) -> Result<Files> {
    let mut files = project_merge::alike(was, one, other, sides).map_err(media::here)?;
    let locks = [lock(was)?, lock(one)?, lock(other)?];
    let mut locked = locks[1].clone();
    locked.entries.retain(|id, entry| locks[2].entries.get(id) == Some(entry));
    let (mut fonts, others) = (media::fonts(one)?, media::fonts(other)?);
    for styles in fonts.fonts.iter_mut() {
        styles.1.retain(|style, face| others.get(styles.0, style) == Some(face));
    }
    uses(&mut files, locked, &locks, &fonts);
    Ok(files)
}
fn lock(files: &Files) -> Result<Lock> {
    Lock::read(files.get(EXTENSIONS).map(Vec::as_slice))
}
/// Has `files` use these extensions and fonts. An extension the last two of
/// `locks` have apart is as if neither had changed it: whoever has another one
/// now is asked, or has both merged. Of a copy that isn't said, so that is
/// asked wherever its files are not the same.
fn uses(files: &mut Files, mut locked: Lock, locks: &[Lock; 3], fonts: &FontsLock) {
    for (id, was) in &locks[0].entries {
        let [one, other] = [&locks[1], &locks[2]].map(|lock| lock.entries.get(id));
        if one.zip(other).is_some_and(|(one, other)| one.hold.is_none() || other.hold.is_none()) {
            locked.entries.entry(id.clone()).or_insert_with(|| was.clone());
        }
    }
    files.insert(EXTENSIONS.into(), locked.bytes());
    files.insert(FONTS.into(), canonical(&fonts.to_value()));
}
