//! Brings a finished video to a client's link. The same again goes on with
//! the parts that are up.
use crate::{
    Cloud, Error, FileError, Problem, Result,
    shared::render::digest,
    transfer::{Outgoing, Source, Transfer, send_files},
    wire::{Uuid, reviews::{Review, Strip}},
};
use std::path::PathBuf;

/// The video and its pictures, as JPEGs.
pub struct Finished {
    pub file: PathBuf,
    pub poster: Vec<u8>,
    pub strip: (Strip, Vec<u8>),
}
/// `there`: all of it is up, and the cloud looks at it.
pub fn send_video(
    cloud: &Cloud,
    review: &Uuid,
    video: &Uuid,
    finished: &Finished,
    transfer: &Transfer,
    there: impl FnOnce(),
) -> Result<Review> {
    let name = finished.file.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let gone = |_| Error::File(FileError { name: name.clone(), problem: Problem::Missing });
    let (sha256, size) = digest(&finished.file).map_err(gone)?;
    let (strip, pictures) = &finished.strip;
    transfer.ask(|_| cloud.set_poster(review, video, finished.poster.clone()))?;
    transfer.ask(|_| cloud.set_strip(review, video, pictures.clone()))?;
    let source = Source::File(finished.file.clone());
    let file = Outgoing { sha256: sha256.clone(), size, name, source };
    send_files(cloud, crate::Objects::Review(review), &[file], transfer)?;
    there();
    transfer.ask(|_| cloud.video_ready(review, video, &sha256, Some(*strip)))
}
