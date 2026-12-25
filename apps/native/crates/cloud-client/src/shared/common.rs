//! The version a merge of two others starts from.
use super::{
    Shared,
    lock::{EXTENSIONS, FONTS, Lock, canonical},
    media,
};
use crate::Result;
use pm_ext_history::ObjectId;
use pm_kernel::project_merge;
use pm_project_history::Files;
use pm_text::project_fonts;

impl Shared<'_> {
    /// The last version both `ours` and `theirs` go on from, whatever was
    /// started again in between. Where each had the other's merged before
    /// there are several; they are made one first, which stays on this Mac
    /// and which nothing names.
    pub(super) fn base(&self, ours: ObjectId, theirs: ObjectId) -> Result<Option<ObjectId>> {
        let mut all = self.history.common(ours, theirs)?.into_iter();
        let Some(mut base) = all.next() else {
            return Ok(None);
        };
        for next in all {
            let files = self.both(base, next, [ours, theirs])?;
            base = self.history.commit_merge(files, [base, next], &self.author(), "Both have")?;
        }
        Ok(Some(base))
    }
    /// What `one` and `other` come to for a merge of `sides`, which both go on
    /// from the two of them.
    fn both(&self, one: ObjectId, other: ObjectId, sides: [ObjectId; 2]) -> Result<Files> {
        let was = match self.base(one, other)? {
            Some(was) => self.history.files(was)?,
            None => Files::new(),
        };
        let [one, other] = [self.history.files(one)?, self.history.files(other)?];
        let [ours, theirs] = [self.history.files(sides[0])?, self.history.files(sides[1])?];
        let mut files = project_merge::common(&was, &one, &other, [&ours, &theirs]).map_err(media::here)?;
        // What the two changed apart is as if neither had, but for the files
        // of a copy, which are merged as they are in any other merge.
        let lock = |files: &Files| Lock::read(files.get(EXTENSIONS).map(Vec::as_slice));
        let locks = [lock(&was)?, lock(&one)?, lock(&other)?];
        let mut locked = Lock::merge(&locks[0], &locks[1], &locks[2]);
        locked.entries.retain(|id, _| {
            let [was, one, other] = locks.each_ref().map(|lock| lock.entries.get(id));
            one == other || was == one || was == other
        });
        for (id, one) in &locks[1].entries {
            let (was, Some(other)) = (locks[0].entries.get(id), locks[2].entries.get(id)) else {
                continue;
            };
            if locked.entries.contains_key(id) {
                continue;
            }
            let both = match one.hold.is_some() && other.hold.is_some() {
                true => self.both_copies(id, was, one, other)?,
                false => was.cloned(),
            };
            locked.entries.extend(both.map(|both| (id.clone(), both)));
        }
        files.insert(EXTENSIONS.into(), locked.bytes());
        let fonts = [media::fonts(&was)?, media::fonts(&one)?, media::fonts(&other)?];
        let (mut faces, clashes) = project_fonts::merge(&fonts[0], &fonts[1], &fonts[2]);
        for clash in clashes {
            faces.remove(&clash.family, &clash.style);
        }
        files.insert(FONTS.into(), canonical(&faces.to_value()));
        Ok(files)
    }
}
