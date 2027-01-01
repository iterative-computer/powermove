//! GPUI owns the portal connection and the parent window identifier.
use super::answer;
use crate::alert::{Alert, Button};
use async_channel::Receiver;
use gpui::{PathPromptOptions, SharedString};
use pm_shell::{OsWindow, OsWindowRef};
use std::{
    cell::RefCell,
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
    open(window, options(false, false, types, message), first)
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
    let start = start
        .map(Path::to_owned)
        .or_else(std::env::home_dir)
        .unwrap_or_default();
    let name = Path::new(name)
        .file_name()
        .and_then(|s| s.to_str())
        .map(str::to_owned);
    prompt(window, async move {
        let Some(platform) = pm_shell::launch::platform() else {
            return Ok(None);
        };
        platform
            .prompt_for_new_path(&start, name.as_deref())
            .await?
    })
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
        return paths_named_in(window, true, name, directory);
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
    paths_named_in(window, true, &name.to_string_lossy(), default_path)
}
