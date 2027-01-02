//! GPUI owns the portal connection and the parent window identifier.
use super::answer;
use crate::alert::{Alert, Button};
use async_channel::Receiver;
use gpui::{PathPromptOptions, SharedString};
use pm_shell::{OsWindow, OsWindowRef};
use std::{
    cell::RefCell,
    ffi::OsStr,
    path::{Path, PathBuf},
};

thread_local! {
    static ACTIVE: RefCell<Vec<OsWindow>> = const { RefCell::new(Vec::new()) };
    #[cfg(debug_assertions)]
    static REVIEW: RefCell<Option<Vec<PathBuf>>> = const { RefCell::new(None) };
}
pub fn choosing(window: &OsWindowRef) -> bool {
    ACTIVE.with_borrow(|windows| windows.contains(window))
}
#[cfg(debug_assertions)]
pub fn answer_next_open_panel(paths: Vec<PathBuf>) {
    REVIEW.set(Some(paths));
}
fn prompt<T: Default + 'static>(
    window: &OsWindowRef,
    run: impl Future<Output = anyhow::Result<T>> + 'static,
) -> Receiver<T> {
    let Some(platform) = pm_shell::launch::platform() else {
        return answer(T::default());
    };
    let window = *window;
    if choosing(&window) {
        return answer(T::default());
    }
    ACTIVE.with_borrow_mut(|active| active.push(window));
    let (tx, rx) = async_channel::bounded(1);
    platform
        .foreground_executor()
        .spawn(async move {
            let result = run.await;
            ACTIVE.with_borrow_mut(|active| active.retain(|w| *w != window));
            let value = result.unwrap_or_else(|error| {
                crate::alert::note("The file chooser couldn’t open", &error.to_string());
                T::default()
            });
            let _ = tx.try_send(value);
        })
        .detach();
    rx
}

fn open<T: Default + 'static>(
    window: &OsWindowRef,
    mut options: PathPromptOptions,
    map: impl FnOnce(Option<Vec<PathBuf>>) -> T + 'static,
) -> Receiver<T> {
    #[cfg(debug_assertions)]
    if let Some(paths) = REVIEW.take() {
        return answer(map(Some(paths)));
    }
    let parent = *window;
    prompt(window, async move {
        let Some(platform) = pm_shell::launch::platform() else {
            return Ok(T::default());
        };
        if options.files && options.directories && !platform.can_select_mixed_files_and_dirs() {
            let choice = Alert::new(
                "Choose files or a folder",
                "",
                vec![
                    Button::new("Files", Some(false)).default(),
                    Button::new("Folder", Some(true)),
                    Button::new("Cancel", None).cancel(),
                ],
            )
            .sheet(&parent);
            let Some(folder) = choice.recv().await.ok().flatten().flatten() else {
                return Ok(map(None));
            };
            options.files = !folder;
            options.directories = folder;
        }
        if options.directories {
            options.extensions.clear();
        }
        Ok(map(platform.prompt_for_paths(options).await??))
    })
}

fn options(folders: bool, multiple: bool, extensions: &[&str], label: &str) -> PathPromptOptions {
    PathPromptOptions {
        files: !folders,
        directories: folders,
        multiple,
        prompt: Some(label.to_owned().into()),
        extensions: extensions
            .iter()
            .map(|s| SharedString::from(s.to_string()))
            .collect(),
        title: None,
        start: None,
    }
}
fn first(paths: Option<Vec<PathBuf>>) -> Option<PathBuf> {
    paths?.into_iter().next()
}

pub fn choose_paths(
    window: &OsWindowRef,
    folders: bool,
    multiple: bool,
    extensions: &[&str],
    label: &str,
) -> Receiver<Vec<PathBuf>> {
    open(
        window,
        options(folders, multiple, extensions, label),
        Option::unwrap_or_default,
    )
}
pub fn import_media_paths(window: &OsWindowRef, extensions: &[&str]) -> Receiver<Vec<PathBuf>> {
    let mut opts = options(false, true, extensions, "Import");
    opts.directories = true;
    open(window, opts, Option::unwrap_or_default)
}
pub fn typed_file(
    window: &OsWindowRef,
    message: &str,
    types: &[&str],
) -> Receiver<Option<PathBuf>> {
    open(window, asks_for(message, types), first)
}
/// What it is for stands over the window; on its button there is room for a
/// word.
fn asks_for(message: &str, types: &[&str]) -> PathPromptOptions {
    let mut options = options(false, false, types, "Choose");
    options.title = Some(message.trim_end_matches('.').to_owned().into());
    options
}
pub fn paths_named_in(
    window: &OsWindowRef,
    save: bool,
    name: &str,
    start: Option<&Path>,
) -> Receiver<Option<PathBuf>> {
    if !save {
        // Open also starts a project from media, including captions.
        let mut extensions = pm_builtins::media_import::extensions();
        extensions.extend(["pmv", "json", "srt", "vtt"]);
        let mut opts = options(false, false, &extensions, "Open");
        opts.start = start.map(Path::to_owned);
        return open(window, opts, first);
    }
    let project = Path::new(name)
        .extension()
        .filter(|ext| ext.eq_ignore_ascii_case(OsStr::new("pmv")));
    save_path(window, name, start, project)
}

// GTK selects the stem, so typing a complete name can leave the suggested
// extension after the one the person typed. Keep the first one's spelling.
fn with_suffix(mut path: PathBuf, suffix: &OsStr) -> PathBuf {
    let matches = |p: &Path| {
        p.extension()
            .is_some_and(|s| s.eq_ignore_ascii_case(suffix))
    };
    if !matches(&path) {
        if path.extension().is_some_and(OsStr::is_empty) {
            path.set_extension(suffix);
        } else {
            path.add_extension(suffix);
        }
    }
    while path
        .file_stem()
        .is_some_and(|stem| matches(Path::new(stem)))
    {
        path.set_extension("");
    }
    path
}

fn save_path(
    window: &OsWindowRef,
    name: &str,
    start: Option<&Path>,
    suffix: Option<&OsStr>,
) -> Receiver<Option<PathBuf>> {
    let start = start
        .map(Path::to_owned)
        .or_else(std::env::home_dir)
        .unwrap_or_default();
    let parent = *window;
    let suffix = suffix.filter(|s| !s.is_empty()).map(OsStr::to_owned);
    let name = Path::new(name)
        .file_name()
        .map(PathBuf::from)
        .map(|path| match &suffix {
            Some(ext) => with_suffix(path, ext),
            None => path,
        });
    prompt(window, async move {
        let Some(platform) = pm_shell::launch::platform() else {
            return Ok(None);
        };
        // Only the editable stem goes in the field. The filter still
        // shows the format when the person types a name without a suffix.
        let selected = match suffix.as_deref().and_then(OsStr::to_str) {
            Some(ext) => {
                let stem = name
                    .as_deref()
                    .and_then(Path::file_stem)
                    .and_then(OsStr::to_str);
                platform.prompt_for_new_path_with_extension(&start, stem, Some(ext))
            }
            None => platform.prompt_for_new_path(&start, name.as_deref().and_then(Path::to_str)),
        };
        let Some(chosen) = selected.await?? else {
            return Ok(None);
        };
        let Some(ext) = suffix else {
            return Ok(Some(chosen));
        };
        let path = with_suffix(chosen.clone(), &ext);
        if path == chosen {
            return Ok(Some(path));
        }
        // The portal only confirmed the exact path it returned.
        let (path, exists) = platform
            .background_executor()
            .spawn(async move {
                let exists = match path.symlink_metadata() {
                    Ok(_) => true,
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
                    Err(error) => return Err(error),
                };
                Ok((path, exists))
            })
            .await?;
        if exists {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            let replace = Alert::new(
                format!("Replace “{name}”?"),
                "A file with this name already exists in the folder.",
                vec![
                    Button::new("Cancel", false).default().cancel(),
                    Button::new("Replace", true).destructive(),
                ],
            )
            .sheet(&parent);
            if replace.recv().await != Ok(Some(true)) {
                return Ok(None);
            }
        }
        Ok(Some(path))
    })
}

#[test]
fn a_save_keeps_one_copy_of_the_chosen_format() {
    for (typed, expected) in [
        ("out", "out.mp4"),
        ("out.", "out.mp4"),
        ("out.mp4", "out.mp4"),
        ("out.mp4.mp4", "out.mp4"),
        ("out.MP4.mp4.mp4", "out.MP4"),
        ("film.v2", "film.v2.mp4"),
        ("dir.mp4/film.v2.mp4", "dir.mp4/film.v2.mp4"),
    ] {
        assert_eq!(
            with_suffix(typed.into(), OsStr::new("mp4")),
            Path::new(expected)
        );
    }
}

pub fn export_destination_in(
    window: &OsWindowRef,
    folder: bool,
    name: &str,
    directory: Option<&Path>,
) -> Receiver<Option<PathBuf>> {
    if let Some(path) = super::review_destination(name) {
        return answer(Some(path));
    }
    if !folder {
        return save_path(window, name, directory, Path::new(name).extension());
    }
    let mut opts = options(true, false, &[], "Export");
    opts.start = directory.map(Path::to_owned);
    let name = Path::new(name).file_name().map(|s| s.to_owned());
    open(window, opts, move |paths| Some(first(paths)?.join(name?)))
}
pub fn ext_open_dialog(
    window: &OsWindowRef,
    files: bool,
    folders: bool,
    multiple: bool,
    _show_hidden: bool,
    extensions: &[String],
    title: Option<&str>,
    message: Option<&str>,
    default_path: Option<&Path>,
) -> Receiver<Option<Vec<PathBuf>>> {
    if !files && !folders {
        return answer(None);
    }
    let mut opts = options(folders, multiple, &[], title.or(message).unwrap_or("Open"));
    opts.files = files;
    opts.start = default_path.map(Path::to_owned);
    opts.extensions = extensions.iter().cloned().map(Into::into).collect();
    open(window, opts, std::convert::identity)
}
pub fn ext_save_dialog(
    window: &OsWindowRef,
    _title: Option<&str>,
    _message: Option<&str>,
    default_path: Option<&Path>,
    default_name: Option<&str>,
    extensions: &[String],
) -> Receiver<Option<PathBuf>> {
    let mut name = PathBuf::from(default_name.unwrap_or("Untitled"));
    if name.extension().is_none()
        && let Some(ext) = extensions.first()
        && !ext.contains('/')
    {
        name.set_extension(ext);
    }
    save_path(window, &name.to_string_lossy(), default_path, None)
}
