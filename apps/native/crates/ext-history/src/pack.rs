//! Many new objects at once go into one pack file: a large project's first
//! version is hundreds of small files, each of which would take a flush and
//! at least a disk block of its own.
use crate::*;
use gix::{objs::Kind, odb::pack, zlib};

/// An object a history doesn't have yet.
pub(crate) struct New<'a> {
    pub id: ObjectId,
    pub kind: Kind,
    pub data: Cow<'a, [u8]>,
}

/// More new objects than this go into a pack.
const LOOSE: usize = 64;

/// Stores `new`, each object after those it names, in a pack if they are many.
pub(crate) fn store(repo: &gix::Repository, new: &[New<'_>]) -> Result<()> {
    if new.len() > LOOSE {
        packed(repo, new)
    } else {
        loose(repo, new)
    }
}

/// Stores `new` one file each. An extension's history always does: a fetched
/// release replaces a damaged object by removing its file.
pub(crate) fn loose(repo: &gix::Repository, new: &[New<'_>]) -> Result<()> {
    use gix::objs::Write as _;
    for object in new {
        repo.objects
            .write_buf_with_known_id(object.kind, &object.data, object.id)
            .map_err(fail)?;
    }
    Ok(())
}

/// Writes `new` as a pack, on the disk when this returns.
fn packed(repo: &gix::Repository, new: &[New<'_>]) -> Result<()> {
    let mut bytes = pack::data::header::encode(pack::data::Version::V2, new.len() as u32).to_vec();
    for object in new {
        use pack::data::entry::Header;
        let header = match object.kind {
            Kind::Blob => Header::Blob,
            Kind::Tree => Header::Tree,
            Kind::Commit => Header::Commit,
            Kind::Tag => Header::Tag,
        };
        header.write_to(object.data.len() as u64, &mut bytes)?;
        let mut out = zlib::stream::deflate::Write::new(bytes, zlib::Compression::DEFAULT);
        std::io::Write::write_all(&mut out, &object.data)?;
        std::io::Write::flush(&mut out)?;
        bytes = out.into_inner();
    }
    let mut hasher = gix::hash::hasher(repo.object_hash());
    hasher.update(&bytes);
    bytes.extend_from_slice(hasher.try_finalize().map_err(fail)?.as_slice());

    let folder = repo.git_dir().join("objects/pack");
    fs::create_dir_all(&folder)?;
    let written = pack::Bundle::write_to_directory(
        &mut bytes.as_slice(),
        Some(&folder),
        &mut gix::progress::Discard,
        &std::sync::atomic::AtomicBool::new(false),
        None::<gix::objs::find::Never>,
        repo.object_hash(),
        pack::bundle::write::Options {
            thread_limit: Some(2),
            ..Default::default()
        },
    )
    .map_err(fail)?;
    for file in [written.data_path, written.index_path]
        .into_iter()
        .flatten()
    {
        fs::File::open(file)?.sync_all()?;
    }
    fs::File::open(&folder)?.sync_all()?;
    // It says not to clean the pack up yet. Nothing here cleans up.
    if let Some(keep) = written.keep_path {
        fs::remove_file(keep)?;
    }
    Ok(())
}
