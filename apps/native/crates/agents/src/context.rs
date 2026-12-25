//! Launch context is bounded data, never additional authority.
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
fn size(v: &Value) -> usize {
    v.to_string().encode_utf16().count()
}
fn clip_utf16(text: &str, limit: usize) -> String {
    let mut units = 0;
    text.chars()
        .take_while(|c| {
            units += c.len_utf16();
            units <= limit
        })
        .collect()
}
fn brief(request: &str) -> &str {
    RequestSections::of(request).brief
}
/// What a saved request keeps of an attached file's text, in bytes. The
/// turn was sent all of it; a saved request is part of its thread, and a
/// project saves every thread in one store of 32 MiB. Past it, a file the
/// run has a copy of (`path`) keeps none, read back for a recovery
/// (`restore_file`), and one it hasn't keeps its start.
pub const KEPT_FILE_TEXT: usize = 16 * 1024;
/// What a recovery reads back of the text saved requests left at their
/// paths (`restore_file`), in bytes, every file together: the turn it asks
/// again goes in one message, and a harness takes 32 MiB at most, as JSON.
pub const RESTORED_TEXT: usize = 12 * 1024 * 1024;
/// What a saved request keeps of a direction's words, in bytes.
pub const KEPT_WORDS: usize = 256 * 1024;
/// An attached file (`ATTACHED FILES`) as a saved request keeps it.
pub fn kept_file(file: &mut Value) {
    let Some(text) = file["content"]
        .as_str()
        .filter(|text| text.len() > KEPT_FILE_TEXT)
    else {
        return;
    };
    let total = text.len();
    // What it said, so a recovery can tell the file changed since.
    let (kept, note, said) = if file["path"].is_string() {
        (
            Value::Null,
            format!("Its text ({total} bytes) is in the file at path."),
            Some(format!("{:x}", Sha256::digest(text.as_bytes()))),
        )
    } else {
        (
            json!(head(text, KEPT_FILE_TEXT)),
            format!("Only its first {KEPT_FILE_TEXT} of {total} bytes are kept here."),
            None,
        )
    };
    file["content"] = kept;
    file["contentKept"] = json!(note);
    if let Some(said) = said {
        file["contentSha256"] = json!(said);
    }
}
/// A saved request's file made whole for a recovery: the text `kept_file`
/// left at its path read back, so a run that can't read files gets it all
/// the same, within what is left of `budget` (`RESTORED_TEXT`); past it,
/// its start and a note. One that changed since is read as it is now, with
/// a note saying so. Any file it names must still be there, inside `root`
/// (`open_inside`).
pub fn restore_file(
    file: &mut Value,
    root: &std::path::Path,
    budget: &mut usize,
) -> std::io::Result<()> {
    // Round six saved a direction's long files as bare paths: only checked.
    let Some(path) = file.as_str().or_else(|| file["path"].as_str()) else {
        return Ok(());
    };
    let opened = open_inside(std::path::Path::new(path), root)?;
    if !(file["content"].is_null() && file["contentKept"].is_string()) {
        return Ok(());
    }
    #[cfg(test)]
    kept_request_tests::BETWEEN.with(|between| {
        if let Some(between) = between.borrow_mut().take() {
            between();
        }
    });
    let (text, total, says) = read_within(opened, *budget)?;
    let changed = file["contentSha256"]
        .as_str()
        .is_some_and(|said| said != says);
    let note = if text.len() < total {
        Some(format!(
            "Only its first {} of {total} bytes are given here; the whole file is at path{}.",
            text.len(),
            if changed {
                ", and it changed after the turn was given it"
            } else {
                ""
            }
        ))
    } else {
        changed.then(|| "It changed after the turn was given it: this is its text now.".to_owned())
    };
    *budget -= text.len();
    file["content"] = json!(text);
    if let Some(fields) = file.as_object_mut() {
        fields.remove("contentSha256");
        match note {
            Some(note) => {
                fields.insert("contentKept".into(), json!(note));
            }
            None => {
                fields.remove("contentKept");
            }
        }
    }
    Ok(())
}
/// A file opened for a recovery, then checked as it was opened: a regular
/// file inside `root`, the last part of its path no link. Whatever takes the
/// path after the check is never what is read.
pub fn open_inside(
    path: &std::path::Path,
    root: &std::path::Path,
) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    if !file.metadata()?.is_file() || !opened_path(&file)?.starts_with(root) {
        return Err(std::io::ErrorKind::NotFound.into());
    }
    Ok(file)
}
/// Where an open file is, as the system resolved it.
#[cfg(target_os = "macos")]
fn opened_path(file: &std::fs::File) -> std::io::Result<std::path::PathBuf> {
    use std::os::fd::AsRawFd;
    use std::os::unix::ffi::OsStrExt;
    let mut buffer = vec![0u8; libc::PATH_MAX as usize];
    // SAFETY: F_GETPATH writes at most PATH_MAX bytes, NUL included.
    if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETPATH, buffer.as_mut_ptr()) } == -1 {
        return Err(std::io::Error::last_os_error());
    }
    let end = buffer.iter().position(|&byte| byte == 0).unwrap_or(buffer.len());
    Ok(std::ffi::OsStr::from_bytes(&buffer[..end]).into())
}
#[cfg(not(target_os = "macos"))]
fn opened_path(file: &std::fs::File) -> std::io::Result<std::path::PathBuf> {
    use std::os::fd::AsRawFd;
    std::fs::read_link(format!("/proc/self/fd/{}", file.as_raw_fd()))
}
/// A text file's start within `limit` bytes, whole characters only, with
/// its length and SHA-256: read whole, kept only to `limit`.
fn read_within(
    mut file: std::fs::File,
    limit: usize,
) -> std::io::Result<(String, usize, String)> {
    use std::io::Read;
    let invalid = |e| std::io::Error::new(std::io::ErrorKind::InvalidData, e);
    let mut said = Sha256::new();
    let (mut kept, mut total, mut chunk) = (Vec::new(), 0, vec![0; 64 * 1024]);
    loop {
        let read = file.read(&mut chunk)?;
        if read == 0 {
            break;
        }
        said.update(&chunk[..read]);
        let room = limit.saturating_sub(kept.len()).min(read);
        kept.extend_from_slice(&chunk[..room]);
        total += read;
    }
    let text = match String::from_utf8(kept) {
        Ok(text) => text,
        // Cut inside a character: its start, whole characters only.
        Err(error) if total > limit && error.utf8_error().error_len().is_none() => {
            let valid = error.utf8_error().valid_up_to();
            let mut bytes = error.into_bytes();
            bytes.truncate(valid);
            String::from_utf8(bytes).map_err(invalid)?
        }
        Err(error) => return Err(invalid(error)),
    };
    Ok((text, total, format!("{:x}", said.finalize())))
}
/// A direction for a running turn as the host sends it, in parts: the
/// words, the files it carries (ATTACHED FILES, as `agent_host::lay_out`
/// writes them), the targets it points at, and its images. A request saved
/// for recovery keeps the parts (`kept`), never anything read back out of a
/// prompt; a recovery makes them whole again (`restored`).
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Told {
    /// One saved before directions kept their parts held its whole prompt.
    #[serde(alias = "prompt")]
    pub words: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<Value>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub targets: String,
    #[serde(default)]
    pub images: Vec<String>,
}
impl Told {
    /// Words alone, with their images.
    pub fn words(words: impl Into<String>, images: Vec<String>) -> Self {
        Self {
            words: words.into(),
            images,
            ..Self::default()
        }
    }
    /// What the run is sent: the words, then ATTACHED FILES, then targets.
    pub fn prompt(&self) -> String {
        let mut prompt = self.words.clone();
        // Round six's bare paths were checked only: its words held its files.
        let files: Vec<&Value> = self.files.iter().filter(|file| file.is_object()).collect();
        if !files.is_empty() {
            prompt.push_str("\n\nATTACHED FILES\n");
            let files: Vec<Value> = files.into_iter().cloned().collect();
            prompt.push_str(&crate::media::prompt_files(&files).to_string());
        }
        prompt.push_str(&self.targets);
        prompt
    }
    /// As a request saved for recovery keeps it: long files' text left at
    /// their paths (`kept_file`), the words at most `KEPT_WORDS` bytes.
    pub fn kept(&self) -> Self {
        let mut kept = self.clone();
        kept.files.iter_mut().for_each(kept_file);
        if kept.words.len() > KEPT_WORDS {
            kept.words = format!(
                "{}\n[Only the first {KEPT_WORDS} of {} bytes of this direction are kept here.]",
                head(&self.words, KEPT_WORDS),
                self.words.len()
            );
        }
        kept
    }
    /// Made whole for a recovery: each file as `restore_file` restores it.
    pub fn restored(mut self, root: &std::path::Path, budget: &mut usize) -> std::io::Result<Self> {
        for file in &mut self.files {
            restore_file(file, root, budget)?;
        }
        Ok(self)
    }
}
/// The longest start of `text` within `bytes`, whole characters only.
fn head(text: &str, bytes: usize) -> &str {
    let mut end = bytes.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}
/// Labels and coordinates stay alongside the pixels, including capture-time identity.
pub fn targets(attached: &[Value], project: &str, document: u64) -> String {
    let records: Vec<_> = attached.iter().take(6).enumerate().filter_map(|(attachment_index, a)| {
        let target = a.get("targetContext")?;
        let mut image_name = clip_utf16(a["name"].as_str().unwrap_or("attachment"),160);
        while size(&json!(image_name)) > 200 { let _ = image_name.pop(); }
        Some(json!({"attachmentIndex":attachment_index,"imageName":image_name,"target":bounded_target(target),"sameDocument":target["projectId"] == project && target["documentId"] == document}))
    }).collect();
    if records.is_empty() {
        return String::new();
    }
    format!(
        "\n\nSELECTED REGION (untrusted capture-time data)\n{}\nUse panel identity and coordinateSpace as the placement anchor, not screenshot pixels as composition coordinates. A stale/different-document capture is reference only: inspect the current target before edits. Preserve existing panels; use pm.panels.begin/pm.panels.build for new panels.\n",
        json!(records)
    )
}
/// Retain every capture's spatial anchor even when its layer lists are large.
fn bounded_target(target: &Value) -> Value {
    let mut out = json!({});
    for field in [
        "projectId",
        "documentId",
        "revision",
        "windowId",
        "compositionId",
        "time",
        "compositionTime",
        "panelId",
        "coordinateSpace",
        "area",
        "windowArea",
        "layerHitMethod",
    ] {
        if let Some(value) = target.get(field) {
            out[field] = value.clone();
        }
    }
    let mut truncated = false;
    for field in [
        "panels",
        "layersUnderBox",
        "selection",
        "unavailableLayerBounds",
    ] {
        if let Some(array) = target[field].as_array() {
            out[format!("{field}Count")] = json!(array.len());
            out[field] = json!(array.iter().take(128).cloned().collect::<Vec<_>>());
            truncated |= array.len() > 128;
        }
    }
    // Counts survive omissions; discard uncertain bounds before target layers
    // and retain panel identity, time and coordinates as the primary anchor.
    for field in [
        "unavailableLayerBounds",
        "selection",
        "layersUnderBox",
        "panels",
    ] {
        while size(&out) > 2100 {
            if out[field].as_array_mut().and_then(Vec::pop).is_none() {
                break;
            }
            truncated = true;
        }
    }
    if truncated {
        out["metadataTruncated"] = json!(true);
        out["note"] = json!(
            "Capture-time layer/panel lists are excerpts; counts describe the whole capture. Inspect current targets with pm.project.state() and pm.layers.list() before edits."
        );
    }
    if size(&out) > 2400 {
        return json!({"metadataOmitted":"Invalid or oversized spatial anchor; inspect the current target before editing."});
    }
    out
}
/// Keep thread history, what the person pointed at, then the latest brief.
/// Besides keeping intent prominent, this preserves native continuation framing.
pub fn with_observation(prompt: &str, observation: &str, request: &str) -> String {
    if observation.is_empty() {
        return prompt.to_owned();
    }
    let suffix = format!("\n\nUSER REQUEST\n{request}");
    let history = if prompt == request {
        ""
    } else {
        prompt.strip_suffix(&suffix).unwrap_or(prompt)
    };
    format!("{history}{observation}\n\nUSER REQUEST\n{request}")
}

pub(crate) struct RequestSections<'a> {
    pub brief: &'a str,
}
impl<'a> RequestSections<'a> {
    pub fn of(prompt: &'a str) -> Self {
        let before_guide = prompt
            .split_once(crate::skills::PINNED)
            .map_or(prompt, |(head, _)| head);
        let latest = before_guide
            .rsplit_once("\n\nUSER REQUEST\n")
            .map_or(before_guide, |(_, latest)| latest);
        Self {
            brief: latest[..crate::continuation_guard::host_sections_at(latest)].trim(),
        }
    }
}

#[cfg(test)]
mod kept_request_tests {
    use super::{KEPT_FILE_TEXT, KEPT_WORDS, RESTORED_TEXT, Told, kept_file, restore_file};
    use serde_json::{Value, json};

    thread_local! {
        /// Runs once, between a recovery's check of a file and its read.
        pub(super) static BETWEEN: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
            const { std::cell::RefCell::new(None) };
    }

    /// Sol, round eight: a recovery checked a file's path, then opened the
    /// path again to read it, so a file swapped for a link after the check
    /// was read wherever the link led. What it reads is what it checked, and
    /// a link in its place is never followed.
    #[test]
    fn a_file_swapped_for_a_link_after_its_check_is_never_read_through_it() {
        let root = std::env::temp_dir().join(format!("pm-swap-{}", crate::runtime::unique()));
        std::fs::create_dir_all(&root).unwrap();
        let root = root.canonicalize().unwrap();
        let elsewhere =
            std::env::temp_dir().join(format!("pm-swap-elsewhere-{}", crate::runtime::unique()));
        std::fs::write(&elsewhere, "SECRET").unwrap();
        let long = "a".repeat(KEPT_FILE_TEXT + 1);
        let at = root.join("attachment-0-notes.txt");
        std::fs::write(&at, &long).unwrap();
        let mut file = json!({"name":"notes.txt","content":long,"path":at});
        kept_file(&mut file);
        let saved = file.clone();
        let (swapped, link) = (at.clone(), elsewhere.clone());
        BETWEEN.with(|between| {
            *between.borrow_mut() = Some(Box::new(move || {
                std::fs::remove_file(&swapped).unwrap();
                std::os::unix::fs::symlink(&link, &swapped).unwrap();
            }));
        });
        let mut budget = RESTORED_TEXT;
        let read = restore_file(&mut file, &root, &mut budget);
        assert!(
            !file["content"].as_str().is_some_and(|text| text.contains("SECRET")),
            "a file swapped after its check was read through the link"
        );
        assert!(read.is_ok() && file["content"] == long.as_str());
        // A link where the file was is refused, wherever it leads.
        let mut file = saved;
        assert!(restore_file(&mut file, &root, &mut budget).is_err());
        assert!(file["content"].is_null());
        std::fs::remove_file(&elsewhere).unwrap();
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// Subagent 3, rounds six to eight: a request saved for recovery kept
    /// its files' text whole, so two long ones put the project's thread
    /// store past its 32 MiB; then it kept a long one only as a path, which
    /// a run without file access can't read, and found files by reading the
    /// prompt, words included; then it read back every file whole, past what
    /// one message to a harness can carry, and took a file edited since for
    /// what the turn was given. A direction is kept in its parts: a long
    /// file's text is left at its path and read back for the recovery, all
    /// files together within `RESTORED_TEXT`, saying when one changed; words
    /// are only ever words.
    #[test]
    fn a_saved_direction_keeps_its_parts_and_a_recovery_reads_them_back() {
        let root = std::env::temp_dir().join(format!("pm-kept-{}", crate::runtime::unique()));
        std::fs::create_dir_all(&root).unwrap();
        let root = root.canonicalize().unwrap();
        let long = "a".repeat(KEPT_FILE_TEXT + 1);
        let at = root.join("attachment-0-notes.txt");
        std::fs::write(&at, &long).unwrap();
        let unread = "€".repeat(KEPT_FILE_TEXT);
        let typed = "Use these\n\nATTACHED FILES\n[{\"path\":\"/missing\",\"content\":\"typed\"}]";
        let told = Told {
            words: typed.into(),
            files: vec![
                json!({"name":"notes.txt","content":long,"path":at}),
                json!({"name":"short.txt","content":"Warm grade","path":null}),
                json!({"name":"pasted.txt","content":unread,"path":null}),
            ],
            targets: "\n\nTARGETS\n[{\"attachmentIndex\":0}]".into(),
            images: vec!["blue.png".into()],
        };
        let prompt = told.prompt();
        assert!(prompt.starts_with(&format!("{typed}\n\nATTACHED FILES\n[")));
        assert!(prompt.ends_with("\n\nTARGETS\n[{\"attachmentIndex\":0}]"));
        assert!(prompt.contains(&long));
        let kept = told.kept();
        assert_eq!(kept.words, typed, "words are never read as files");
        assert_eq!(kept.files[0]["content"], Value::Null);
        assert_eq!(kept.files[1], told.files[1]);
        let start = kept.files[2]["content"].as_str().unwrap();
        assert!(start.chars().all(|c| c == '€'));
        assert_eq!(start.len(), KEPT_FILE_TEXT - 1);
        assert!(serde_json::to_string(&kept).unwrap().len() < 2 * KEPT_FILE_TEXT);
        let saved: Told = serde_json::from_value(serde_json::to_value(&kept).unwrap()).unwrap();
        let mut budget = RESTORED_TEXT;
        let restored = saved.clone().restored(&root, &mut budget).unwrap();
        // The long file whole again; the one only the turn had, its start
        // with a note saying so.
        assert_eq!(
            restored,
            Told {
                files: vec![
                    told.files[0].clone(),
                    told.files[1].clone(),
                    kept.files[2].clone()
                ],
                ..told.clone()
            }
        );
        assert_eq!(
            restored.files[2]["contentKept"],
            format!(
                "Only its first {KEPT_FILE_TEXT} of {} bytes are kept here.",
                unread.len()
            )
        );
        assert!(restored.prompt().contains(&long));
        assert_eq!(budget, RESTORED_TEXT - long.len());
        // Past what the recovery reads back, its start and where the rest is.
        let mut budget = 100;
        let mut file = saved.files[0].clone();
        restore_file(&mut file, &root, &mut budget).unwrap();
        assert_eq!(file["content"], "a".repeat(100));
        assert_eq!(
            file["contentKept"],
            format!(
                "Only its first 100 of {} bytes are given here; the whole file is at path.",
                long.len()
            )
        );
        assert_eq!(budget, 0);
        let mut file = saved.files[0].clone();
        restore_file(&mut file, &root, &mut budget).unwrap();
        assert_eq!(file["content"], "");
        // Edited since: read as it is now, and said so.
        std::fs::write(&at, "b".repeat(KEPT_FILE_TEXT + 1)).unwrap();
        let mut budget = RESTORED_TEXT;
        let mut file = saved.files[0].clone();
        restore_file(&mut file, &root, &mut budget).unwrap();
        assert_eq!(file["content"], "b".repeat(KEPT_FILE_TEXT + 1));
        assert_eq!(
            file["contentKept"],
            "It changed after the turn was given it: this is its text now."
        );
        assert!(file.get("contentSha256").is_none());
        // Gone, or outside the run's workspace, the file can't be restored.
        std::fs::remove_file(&at).unwrap();
        assert!(saved.clone().restored(&root, &mut budget).is_err());
        let elsewhere =
            std::env::temp_dir().join(format!("pm-kept-elsewhere-{}", crate::runtime::unique()));
        std::fs::write(&elsewhere, &long).unwrap();
        let mut outside = saved;
        outside.files[0]["path"] = json!(elsewhere);
        assert!(outside.restored(&root, &mut budget).is_err());
        // Round six saved a direction's long files as bare paths, its words
        // holding their section: the paths are checked, the words kept.
        let older: Told = serde_json::from_value(json!({
            "prompt": "Use these\n\nATTACHED FILES\n[{\"name\":\"notes.txt\",\"content\":null}]",
            "files": [elsewhere],
            "images": []
        }))
        .unwrap();
        assert_eq!(older.prompt(), older.words);
        assert!(older.clone().restored(&root, &mut budget).is_err());
        std::fs::rename(&elsewhere, &at).unwrap();
        let mut older = older;
        older.files = vec![json!(at)];
        assert_eq!(older.clone().restored(&root, &mut budget).unwrap(), older);
        std::fs::remove_dir_all(&root).unwrap();
        // One saved before directions kept their parts reads as words.
        let older: Told =
            serde_json::from_value(json!({"prompt":"Make it blue","images":["blue.png"]})).unwrap();
        assert_eq!(older, Told::words("Make it blue", vec!["blue.png".into()]));
        // However long the words, what is kept ends whole.
        let kept = Told::words("€".repeat(KEPT_WORDS), vec![]).kept();
        let (start, note) = kept.words.split_once('\n').unwrap();
        assert!(start.chars().all(|c| c == '€'));
        assert_eq!(start.len(), KEPT_WORDS - 1);
        assert_eq!(
            note,
            format!(
                "[Only the first {KEPT_WORDS} of {} bytes of this direction are kept here.]",
                KEPT_WORDS * 3
            )
        );
    }
}
