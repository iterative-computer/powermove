//! The appcast: Sparkle's format, with Sparkle's signature of the feed itself
//! in a comment at its end (`sign_update` on the release's Mac writes both).
use crate::{Error, Result, number};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use ed25519_dalek::Signature;
pub use ed25519_dalek::VerifyingKey;

const SPARKLE: &str = "http://www.andymatuschak.org/xml-namespaces/sparkle";
const SIGNED: &[u8] = b"<!-- sparkle-signatures:\n";
/// More than any appcast has.
pub const MAX_BYTES: u64 = 1 << 20;
/// More than any archive of Powermove has.
pub const MAX_ARCHIVE: u64 = 1 << 30;

/// The public half of the key that signs (`SUPublicEDKey`), in base64.
pub fn key(text: &str) -> Option<VerifyingKey> {
    let bytes: [u8; 32] = STANDARD.decode(text.trim()).ok()?.try_into().ok()?;
    VerifyingKey::from_bytes(&bytes).ok()
}
fn signature(text: &str) -> Option<Signature> {
    Signature::from_slice(&STANDARD.decode(text.trim()).ok()?).ok()
}

/// A version the feed offers.
#[derive(Clone, Debug, PartialEq)]
pub struct Offer {
    /// `2.1.0`
    pub version: String,
    pub title: Option<String>,
    /// Markdown.
    pub notes: Option<String>,
    pub url: String,
    pub size: u64,
    pub signature: Signature,
}

/// The newest version in `feed` that runs on this system (its C library is
/// `glibc`), once the feed's own signature holds.
pub fn read(feed: &[u8], key: &VerifyingKey, glibc: &str) -> Result<Option<Offer>> {
    let text = verified(feed, key)?;
    let bad = Error::Unverified("the feed can't be read");
    let Ok(document) = roxmltree::Document::parse(text) else { return Err(bad) };
    let offers = document.descendants().filter(|node| node.has_tag_name("item")).filter_map(|item| {
        let words = |name: roxmltree::ExpandedName<'static, 'static>| {
            let node = item.children().find(|node| node.has_tag_name(name))?;
            let text: String = node.children().filter_map(|child| child.text()).collect();
            Some(text.trim().to_owned()).filter(|text| !text.is_empty())
        };
        let needs = words((SPARKLE, "minimumSystemVersion").into());
        if needs.is_some_and(|needs| pair(&needs).is_none_or(|needs| Some(needs) > pair(glibc))) {
            return None;
        }
        let archive = item.children().find(|node| node.has_tag_name("enclosure"))?;
        let version = words((SPARKLE, "version").into())?;
        number(&version)?;
        Some(Offer {
            version,
            title: words("title".into()),
            notes: words("description".into()),
            url: archive.attribute("url")?.to_owned(),
            size: archive.attribute("length")?.parse().ok().filter(|size| (1..=MAX_ARCHIVE).contains(size))?,
            signature: signature(archive.attribute((SPARKLE, "edSignature"))?)?,
        })
    });
    Ok(offers.max_by_key(|offer| number(&offer.version)))
}
/// `2.39`, as the C library says its version.
fn pair(version: &str) -> Option<(u32, u32)> {
    let (major, minor) = version.trim().split_once('.')?;
    Some((major.parse().ok()?, minor.parse().ok()?))
}

/// The feed without the comment that signs it.
fn verified<'a>(feed: &'a [u8], key: &VerifyingKey) -> Result<&'a str> {
    let bad = || Error::Unverified("the feed's signature");
    let at = feed.windows(SIGNED.len()).rposition(|bytes| bytes == SIGNED).ok_or_else(bad)?;
    let (content, comment) = (&feed[..at], &feed[at + SIGNED.len()..]);
    let comment = std::str::from_utf8(comment).map_err(|_| bad())?;
    let (block, rest) = comment.split_once("-->").ok_or_else(bad)?;
    let field = |name| block.lines().find_map(|line| line.strip_prefix(name)).map(str::trim);
    let signature = field("edSignature:").and_then(signature).ok_or_else(bad)?;
    // What stands after the signature is signed by nobody.
    if !rest.trim().is_empty() || field("length:").and_then(|n| n.parse().ok()) != Some(content.len()) {
        return Err(bad());
    }
    key.verify_strict(content, &signature).map_err(|_| bad())?;
    std::str::from_utf8(content).map_err(|_| bad())
}

/// This system's C library, which every package names the least version of.
pub fn glibc() -> String {
    // SAFETY: a static string of the C library's.
    unsafe { std::ffi::CStr::from_ptr(libc::gnu_get_libc_version()) }.to_string_lossy().into_owned()
}
