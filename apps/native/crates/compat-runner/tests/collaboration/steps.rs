//! What a push, a pull or a receive does outside itself, one step at a time:
//! every request, before it is sent and before its answer is heard, and every
//! call of the project's window. Something else can happen at any one.
use pm_cloud_client::{
    Failed, Moved, Reply, Request, Transport,
    shared::{Cross, Mac, Open, Put, Take, Taken, Uses},
};
use pm_compat_runner::shared_mac::OpenProject;
use pm_project_history::{Restore, SavedFile};
use pm_text::project_fonts::FontsLock;
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

type Then = Box<dyn FnOnce() + Send>;
#[derive(Default)]
pub struct Steps {
    /// What happens, and how many steps from now.
    next: Mutex<Option<(usize, Then)>>,
    went: Mutex<Vec<String>>,
    pub offline: AtomicBool,
}
impl Steps {
    /// Has `then` happen at step `at` from now, the first being 1.
    pub fn at(&self, at: usize, then: impl FnOnce() + Send + 'static) {
        *self.next.lock().unwrap() = Some((at, Box::new(then)));
        self.went.lock().unwrap().clear();
    }
    /// The steps since [`Steps::at`], and whether it happened in them.
    pub fn end(&self) -> (Vec<String>, bool) {
        let happened = self.next.lock().unwrap().take().is_none();
        (std::mem::take(&mut self.went.lock().unwrap()), happened)
    }
    fn step(&self, what: impl Into<String>) {
        self.went.lock().unwrap().push(what.into());
        let mut next = self.next.lock().unwrap();
        if let Some((left, _)) = &mut *next {
            *left -= 1;
        }
        let now = next.take_if(|(left, _)| *left == 0);
        drop(next);
        if let Some((_, then)) = now {
            then();
        }
    }
}

/// The way to the server.
pub struct Line<T>(pub T, pub Arc<Steps>);
impl<T: Transport> Transport for Line<T> {
    fn send(
        &self,
        request: Request,
        watch: &mut dyn FnMut(Moved) -> bool,
    ) -> Result<Reply, Failed> {
        let lost = || self.1.offline.load(Ordering::Relaxed);
        let what = format!("{} {}", request.method, request.path.split('?').next().unwrap());
        self.1.step(what.clone());
        if lost() {
            return Err(Failed::Offline);
        }
        let answer = self.0.send(request, watch);
        self.1.step(format!("{what} answered"));
        if lost() { Err(Failed::Offline) } else { answer }
    }
}

type Said<T> = Result<T, String>;
pub struct Watched<'a>(pub &'a OpenProject, pub &'a Steps);
macro_rules! watched {
    ($($name:ident($($arg:ident: $of:ty),*) $(-> $out:ty)?;)*) => {
        impl Mac for Watched<'_> {
            fn cloud(&self) -> Option<String> {
                self.0.cloud()
            }
            $(fn $name(&self $(, $arg: $of)*) $(-> $out)? {
                self.1.step(stringify!($name));
                self.0.$name($($arg),*)
            })*
        }
    };
}
watched! {
    open() -> Said<Open>;
    pulled() -> Said<Option<pm_ext_history::ObjectId>>;
    replace(project: pm_model::Value, fonts: &FontsLock, label: &str, at: (u64, u64)) -> Said<bool>;
    cross(cross: Cross<'_>) -> Said<bool>;
    restore(restore: Restore, at: (u64, u64)) -> Said<bool>;
    save() -> Said<SavedFile>;
    write() -> Said<()>;
    save_again() -> Said<()>;
    uses(before: &serde_json::Value) -> Said<Uses>;
    fonts() -> Said<Option<FontsLock>>;
    take(take: &Take<'_>) -> Said<Taken>;
    put(put: &Put<'_>) -> Said<()>;
    extensions_changed();
    small_copy(source: &Path, going: &dyn Fn(f64) -> bool) -> Said<Option<PathBuf>>;
    take_small(copies: Vec<(String, PathBuf)>);
    files_arrived() -> Said<()>;
}
