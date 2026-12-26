//! Small copies of footage: what the others play while the whole file is on
//! its way to them, or stays on somebody's drive. One is made before a push
//! names its original, never sent under the original's name, and never made
//! where it wouldn't be smaller.
use super::{
    Link, Shared,
    media::{self, Kind, Named, Places, named, retained},
    pull::NotHere,
};
use crate::{
    Error, FileError, Problem, Result,
    transfer::{Fetched, FileProgress, Phase, Source, Wanted, fetch_files},
    wire::Sha256,
};
use pm_model::{
    Value,
    shared_tree::{self, Files, Media},
};
use pm_project_history::known_as;
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{Read as _, Seek as _, SeekFrom},
    path::{Path, PathBuf},
};

/// What a small copy is a file of ([`pm_proxy`]'s small format).
const EXTENSION: &str = "mov";

/// The length of an original, for a sequence of all its frames.
fn length(media: &Media) -> u64 {
    match media {
        Media::Bytes { length, .. } => *length,
        Media::Sequence(sequence) => sequence.frames.iter().map(|(.., length)| length).sum(),
    }
}
fn originals(media: &Media) -> Vec<Sha256> {
    let hashes: Vec<&String> = match media {
        Media::Bytes { sha256, .. } => vec![sha256],
        Media::Sequence(sequence) => sequence.frames.iter().map(|(_, sha256, _)| sha256).collect(),
    };
    hashes.into_iter().filter_map(|sha256| Sha256::new(sha256.as_str())).collect()
}
/// The frames of the image sequences `files` names a small copy of.
pub(super) fn frames(files: &Files) -> Result<BTreeSet<Sha256>> {
    let small = shared_tree::proxies(files).map_err(media::here)?;
    let media = shared_tree::media(files).map_err(media::here)?.into_iter();
    let sequences = media.filter(|(id, media)| {
        matches!(media, Media::Sequence(_)) && small.contains_key(id)
    });
    Ok(sequences.flat_map(|(_, media)| originals(&media)).collect())
}
/// Whether the small copy of `media` is the file itself, as small already.
pub(super) fn itself(media: &Media, small: &str) -> bool {
    matches!(media, Media::Bytes { sha256, .. } if sha256 == small)
}
/// How an original gets to the others where the workspace takes only small
/// copies.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Goes {
    /// As it is: nothing smaller stands in for a still, for a sound without a
    /// copy, or for what is as small as its copy would be.
    Whole,
    /// Not at all: a video no copy could be made of.
    Not,
    AsSmall,
}
/// For each original an asset of `files` names. One that several do goes as
/// the strictest of them says, which is how the server reads them.
pub(super) fn goes(files: &Files) -> Result<BTreeMap<Sha256, Goes>> {
    let small = shared_tree::proxies(files).map_err(media::here)?;
    let mut out = BTreeMap::new();
    for (id, media) in shared_tree::media(files).map_err(media::here)? {
        // Whatever doesn't say what it is counts as video.
        let kind = media::asset(files, &id).and_then(|a| Some(a.get("kind")?.as_str()?.to_owned()));
        let goes = match small.get(&id) {
            Some((small, _)) if itself(&media, small) => Goes::Whole,
            Some(_) => Goes::AsSmall,
            None if kind.is_some_and(|kind| kind != "video") => Goes::Whole,
            None => Goes::Not,
        };
        for sha256 in originals(&media) {
            let known = out.entry(sha256).or_insert(goes);
            *known = goes.max(*known);
        }
    }
    Ok(out)
}
/// The originals `files` names a small copy of.
pub(super) fn copied(files: &Files) -> Result<BTreeSet<Sha256>> {
    let small = goes(files)?.into_iter().filter(|(_, goes)| *goes == Goes::AsSmall);
    Ok(small.map(|(sha256, _)| sha256).collect())
}
/// The video of `files` that has none, each by a name for it.
pub(super) fn without(files: &Files) -> Result<BTreeMap<Sha256, Named>> {
    let goes = goes(files)?;
    let mut named = named(files)?;
    named.retain(|sha256, _| goes.get(sha256) == Some(&Goes::Not));
    Ok(named)
}

impl Shared<'_> {
    /// Makes the small copies the footage going out lacks. True when the
    /// newest version now names one it didn't.
    pub(super) fn make_small(&self) -> Result<bool> {
        let Some(head) = self.history.head()? else {
            return Ok(false);
        };
        let files = self.history.files(head)?;
        let sent = match self.history.cloud_head()? {
            Some(cloud) => shared_tree::media(&self.history.files(cloud)?).map_err(media::here)?,
            None => BTreeMap::new(),
        };
        let sent: BTreeSet<_> = sent.values().map(known_as).collect();
        let small = shared_tree::proxies(&files).map_err(media::here)?;
        let known = self.history.small_copies();
        let open = self.mac.open().map_err(Error::Here)?;
        let gets_one = |id: &str| {
            let asset = open.project.get("assets").and_then(|assets| assets.get(id));
            matches!(asset.and_then(|asset| asset.get("kind")?.as_str()), Some("video" | "audio"))
        };
        let (mut named, mut make) = (false, vec![]);
        for (id, media) in shared_tree::media(&files).map_err(media::here)? {
            let of = known_as(&media);
            if small.contains_key(&id) || sent.contains(&of) || !gets_one(&id) {
                continue;
            }
            match known.get(&of) {
                Some(copy) => named |= copy.is_some(),
                None => make.push((id, of, media)),
            }
        }
        if !make.is_empty() {
            let places = Places::look(self.profile, &self.history, &open.project)?;
            self.transfer.phase(Phase::Copying);
            let shown = make.iter().map(|(id, of, media)| {
                Ok(FileProgress {
                    sha256: Sha256::new(of.as_str()).ok_or(Error::Unexpected)?,
                    name: crate::wire::shown(name(&open.project, id)),
                    size: length(media),
                    done: 0,
                })
            });
            self.transfer.show(shown.collect::<Result<_>>()?);
            for (n, (id, of, media)) in make.iter().enumerate() {
                self.transfer.go()?;
                let copy = self.small(&open.project, id, media, &places, n)?;
                self.transfer.set_done(n, length(media));
                match &copy {
                    None => continue,
                    Some(Made::Copy(path)) => self.history.note_small(of, Some(path))?,
                    Some(Made::Itself) => self.history.note_small_itself(of, length(media))?,
                    Some(Made::Nothing) => self.history.note_small(of, None)?,
                }
                named |= !matches!(copy, Some(Made::Nothing));
            }
        }
        if named {
            self.mac.save_again().map_err(Error::Here)?;
        }
        Ok(named)
    }
    /// The small copy of one. `None` when it can't be told now whether there
    /// is one to be had: the push goes on without.
    fn small(
        &self,
        project: &Value,
        id: &str,
        media: &Media,
        places: &Places<'_>,
        n: usize,
    ) -> Result<Option<Made>> {
        let whole = length(media);
        let going = |share: f64| {
            self.transfer.set_done(n, (share.clamp(0., 1.) * whole as f64) as u64);
            self.transfer.go().is_ok()
        };
        // One inside the project file is taken out of it for this.
        let mut taken = None;
        let source = match media {
            // Read only where the frames are the person's to share.
            Media::Sequence(_) => sequence_file(project, id, self.profile)
                .filter(|path| std::fs::read(path).is_ok_and(|says| places.sequence(&says))),
            Media::Bytes { sha256, .. } => {
                match Sha256::new(sha256.as_str()).and_then(|sha256| places.find(&sha256)) {
                    Some((Source::File(path), _)) => Some(path),
                    Some((Source::Within { path, offset }, size)) => {
                        let to = media::incoming(self.profile).join(format!("{sha256}.whole"));
                        take_out(&path, offset, size, &to).map_err(media::here)?;
                        taken = Some(to.clone());
                        Some(to)
                    }
                    // Nothing on a disk is ever only in memory.
                    Some((Source::Bytes(_), _)) | None => None,
                }
            }
        };
        let Some(source) = source else {
            return Ok(None);
        };
        // Nobody added the pictures a single file says it is made of.
        let made = match media {
            Media::Bytes { .. } if pm_project_history::is_sequence(&source) => Ok(None),
            _ => self.mac.small_copy(&source, &going),
        };
        if let Some(taken) = taken {
            let _ = std::fs::remove_file(taken);
        }
        self.transfer.go()?;
        match made {
            Ok(copy) => {
                let copy = copy.and_then(|path| Some((path.metadata().ok()?.len(), path)));
                Ok(Some(match copy.filter(|(length, _)| *length > 0) {
                    Some((length, path)) if length < whole => Made::Copy(path),
                    Some(_) if matches!(media, Media::Bytes { .. }) => Made::Itself,
                    _ => Made::Nothing,
                }))
            }
            Err(error) => {
                eprintln!("[cloud] no small copy of {source:?}: {error}");
                Ok(None)
            }
        }
    }

    /// Fetches the small copies `files` names of the originals `lacks`: where
    /// each that is here now is, by what [`known_as`] says of its original.
    /// Those the cloud `gave`, and all it was asked for, are for
    /// [`ProjectHistory::came`].
    ///
    /// [`ProjectHistory::came`]: pm_project_history::ProjectHistory::came
    pub(super) fn bring_small(
        &self,
        link: &Link,
        files: &Files,
        places: &Places<'_>,
        lacks: &BTreeSet<Sha256>,
        gave: &mut BTreeSet<String>,
        named_only: &mut BTreeSet<String>,
    ) -> Result<BTreeMap<Sha256, PathBuf>> {
        let unreadable = || Error::Here("The shared project can’t be read.".into());
        let media = shared_tree::media(files).map_err(media::here)?;
        let names = named(files)?;
        let mut of = BTreeMap::new();
        for (id, (small, _)) in shared_tree::proxies(files).map_err(media::here)? {
            let small = Sha256::new(small.as_str()).ok_or_else(unreadable)?;
            if let Some(media) = media.get(&id).filter(|media| !itself(media, small.as_str()))
                && originals(media).iter().any(|original| lacks.contains(original))
            {
                of.insert(small, Sha256::new(known_as(media)).ok_or_else(unreadable)?);
            }
        }
        let downloaded = media::kept(self.history.dir());
        media::keep(&self.history, of.keys())?;
        let mut out = BTreeMap::new();
        let mut wanted_now = vec![];
        for (small, original) in of {
            // One found by its hash alone may be another project's.
            let came = downloaded.contains(small.as_str());
            match came.then(|| places.own(&small)).flatten() {
                Some(path) => _ = out.insert(original, path),
                None => {
                    named_only.insert(small.to_string());
                    wanted_now.push((small, original));
                }
            }
        }
        let ask: Vec<Wanted> = (wanted_now.iter())
            .filter_map(|(small, _)| Some(wanted(small, names.get(small)?)))
            .collect();
        let incoming = media::incoming(self.profile);
        let here = |sha256: &Sha256| places.whole(sha256);
        let got =
            fetch_files(self.cloud, &link.project, &ask, &incoming, &here, &|_| None, self.transfer)?;
        for ((small, original), got) in wanted_now.into_iter().zip(got) {
            // Without it the whole file is waited for.
            let Fetched::Here(path) = got else {
                continue;
            };
            let to = media::object(self.profile, &small, Some(EXTENSION));
            place(&path, &to, names.get(&small).map_or("", |file| &file.name))?;
            if path.starts_with(&incoming) {
                let _ = std::fs::remove_file(&path);
            }
            gave.insert(small.to_string());
            out.insert(original, to);
        }
        Ok(out)
    }

    /// Brings the whole files the project so far only has small copies of, or
    /// nothing when a branch opened without them, and the files of comments
    /// that couldn't be had yet; first has the small copies played meanwhile.
    /// It takes as long as it takes: the
    /// app has it go on beside everything else, and again when the project is
    /// next opened.
    pub fn fetch_rest(&self, first: &BTreeSet<String>) -> Result<Vec<NotHere>> {
        let (Some(link), Some(head)) = (self.link()?, self.history.head()?) else {
            return Ok(vec![]);
        };
        if self.arriving()? {
            return Ok(vec![]);
        }
        let files = self.history.files(head)?;
        let copied = copied(&files)?;
        let downloaded = media::kept(self.history.dir());
        let open = self.mac.open().map_err(Error::Here)?;
        let places = Places::look(self.profile, &self.history, &open.project)?;
        let assets = open.project.get("assets").and_then(Value::as_object);
        let waits: BTreeSet<&str> = (assets.into_iter().flat_map(|assets| assets.iter()))
            .filter_map(|(_, asset)| asset.get("sourcePath")?.as_str())
            .chain(media::kept_with_comments(&open.project).filter_map(|file| file.get("path")?.as_str()))
            .collect();
        let waits = |sha256: &Sha256, file: &Named| {
            waits.contains(&*media::footage(self.profile, sha256, &file.name).to_string_lossy())
        };
        let versions = media::originals(&files);
        // Here with something else, such as a comment, and not where its
        // footage is read.
        let elsewhere = |sha256: &Sha256, file: &Named| {
            let missing = match versions.contains_key(sha256.as_str()) {
                true => !retained(self.profile, sha256).is_file(),
                false => {
                    waits(sha256, file) && !media::footage(self.profile, sha256, &file.name).is_file()
                }
            };
            missing && places.own(sha256).is_some()
        };
        let mut rest: Vec<(Sha256, Named)> = (named(&files)?.into_iter())
            .filter(|(sha256, file)| {
                (copied.contains(sha256) || waits(sha256, file))
                    && downloaded.contains(sha256.as_str())
                    && (places.outgoing(sha256, file).is_err() || elsewhere(sha256, file))
            })
            .collect();
        if rest.is_empty() {
            return Ok(vec![]);
        }
        let lacks = rest.iter().map(|(sha256, _)| sha256.clone()).collect();
        // The frames of a sequence come together, with a pull that has them.
        let frames = frames(&files)?;
        rest.retain(|(sha256, _)| !frames.contains(sha256));
        let (mut gave, mut asked) = (BTreeSet::new(), BTreeSet::new());
        let small = self.bring_small(&link, &files, &places, &lacks, &mut gave, &mut asked)?;
        self.history.came(&gave, &asked)?;
        let media = shared_tree::media(&files).map_err(media::here)?;
        let first: BTreeSet<&str> = (first.iter().filter_map(|asset| match media.get(asset.as_str())? {
            Media::Bytes { sha256, .. } => Some(sha256.as_str()),
            _ => None,
        }))
        .collect();
        rest.sort_by_key(|(sha256, _)| !first.contains(sha256.as_str()));
        let play = media.iter().filter_map(|(id, media)| {
            Some((id.clone(), small.get(&Sha256::new(known_as(media))?)?.clone()))
        });
        self.mac.take_small(play.collect());
        let ask: Vec<Wanted> = rest.iter().map(|(sha256, file)| wanted(sha256, file)).collect();
        let incoming = media::incoming(self.profile);
        let (here, own) = (|x: &Sha256| places.whole(x), |x: &Sha256| places.own(x));
        let got = fetch_files(self.cloud, &link.project, &ask, &incoming, &here, &own, self.transfer)?;
        let (mut not_here, mut gave) = (vec![], BTreeSet::new());
        for ((sha256, file), got) in rest.into_iter().zip(got) {
            let path = match got {
                Fetched::Here(path) => {
                    gave.insert(sha256.to_string());
                    path
                }
                Fetched::Own(path) => path,
                // The comment itself says that it isn't here yet.
                _ if file.kind == Kind::Comment => continue,
                why => {
                    not_here.push(NotHere { sha256, name: file.name, why });
                    continue;
                }
            };
            let to = media::footage(self.profile, &sha256, &file.name);
            place(&path, &to, &file.name)?;
            if versions.contains_key(sha256.as_str()) {
                place(&path, &retained(self.profile, &sha256), &file.name)?;
            }
            if path.starts_with(&incoming) {
                let _ = std::fs::remove_file(&path);
            }
        }
        self.history.came(&gave, &BTreeSet::new())?;
        self.mac.files_arrived().map_err(Error::Here)?;
        Ok(not_here)
    }
}
/// What came of making a small copy.
enum Made {
    Copy(PathBuf),
    /// The file is no larger than its copy.
    Itself,
    Nothing,
}
/// Puts the downloaded file `name` in its place.
pub(super) fn place(from: &Path, to: &Path, name: &str) -> Result<()> {
    media::put(from, to).map_err(|e| {
        eprintln!("[cloud] a download can't be put in place: {e}");
        Error::File(FileError {
            name: name.to_owned(),
            problem: Problem::Disk,
        })
    })
}
pub(super) fn wanted(sha256: &Sha256, file: &Named) -> Wanted {
    Wanted {
        sha256: sha256.clone(),
        name: file.name.clone(),
        size: file.size,
    }
}
fn name<'a>(project: &'a Value, id: &'a str) -> &'a str {
    let asset = project.get("assets").and_then(|assets| assets.get(id));
    asset.and_then(|asset| asset.get("name")?.as_str()).unwrap_or(id)
}
/// The small file that says where the frames of sequence `asset` are.
fn sequence_file(project: &Value, asset: &str, profile: &Path) -> Option<PathBuf> {
    let path = match shared_tree::version_of(project, asset) {
        Some(version) => {
            let versions = project.get("nativeMediaVersions")?.get("originals")?;
            retained(profile, &Sha256::new(versions.get(version)?.get("sha256")?.as_str()?)?)
        }
        None => project.get("assets")?.get(asset)?.get("sourcePath")?.as_str()?.into(),
    };
    path.is_file().then_some(path)
}
pub(super) fn take_out(from: &Path, offset: u64, size: u64, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to.parent().unwrap_or(to))?;
    let mut file = std::fs::File::open(from)?;
    file.seek(SeekFrom::Start(offset))?;
    std::io::copy(&mut file.take(size), &mut std::fs::File::create(to)?)?;
    Ok(())
}
