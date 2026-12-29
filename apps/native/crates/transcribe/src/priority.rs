//! The scheduling class (QoS) of a job's threads. A new thread starts at the
//! default class whatever started it, so the threads of a quiet background
//! job take its class themselves, and all of them rise the moment someone
//! starts to wait for it, whatever they are in the middle of.
use std::{
    cell::RefCell,
    sync::{Arc, Mutex},
};

/// A scheduling class, lowest first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Class {
    /// Efficiency cores.
    Background,
    Utility,
    Default,
    /// Someone waits for it.
    Waited,
}

/// One job's class and the threads in it now.
pub struct Job(Mutex<(Class, Vec<Member>)>);
struct Member {
    thread: sys::Thread,
    /// The class it took itself.
    own: Class,
    /// Raised above that by [`Job::set`].
    raised: Option<sys::Raised>,
}
impl Member {
    fn settle(&mut self, class: Class) {
        if let Some(raised) = self.raised.take() {
            sys::end(raised);
        }
        if class > self.own {
            self.raised = sys::raise(self.thread, class);
        }
    }
}
thread_local! {
    static JOB: RefCell<Option<Arc<Job>>> = const { RefCell::new(None) };
}
impl Job {
    pub fn new(class: Class) -> Arc<Self> {
        Arc::new(Self(Mutex::new((class, vec![]))))
    }
    /// Gives the job, and every thread in it, `class`.
    pub fn set(&self, class: Class) {
        let mut job = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if job.0 != class {
            job.0 = class;
            job.1.iter_mut().for_each(|m| m.settle(class));
        }
    }
    /// The calling thread works for the job until the guard drops.
    pub fn enter(self: &Arc<Self>) -> Entered {
        let mut job = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let own = job.0;
        adopt(own);
        job.1.push(Member { thread: sys::this(), own, raised: None });
        Entered(Some((self.clone(), JOB.replace(Some(self.clone())))))
    }
}
/// The calling thread's place in a job.
pub struct Entered(Option<(Arc<Job>, Option<Arc<Job>>)>);
impl Drop for Entered {
    fn drop(&mut self) {
        let Some((job, before)) = self.0.take() else { return };
        JOB.set(before);
        let mut job = job.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(i) = job.1.iter().rposition(|m| m.thread == sys::this()) {
            job.1.remove(i).settle(Class::Background);
        }
    }
}
/// What the calling thread works for, for the threads it starts.
#[derive(Clone)]
pub enum Here {
    Job(Arc<Job>),
    Class(Class),
}
pub fn here() -> Here {
    JOB.with_borrow(|job| job.clone()).map_or_else(|| Here::Class(sys::current()), Here::Job)
}
impl Here {
    #[must_use]
    pub fn enter(&self) -> Entered {
        match self {
            Self::Job(job) => job.enter(),
            Self::Class(class) => {
                adopt(*class);
                Entered(None)
            }
        }
    }
}
/// Gives the calling thread `class`.
pub fn adopt(class: Class) {
    sys::adopt(class);
}

#[cfg(target_os = "macos")]
mod sys {
    use super::Class;
    use libc::qos_class_t::{self, *};
    #[derive(Clone, Copy, PartialEq)]
    pub struct Thread(libc::pthread_t);
    pub struct Raised(*mut libc::c_void);
    // SAFETY: names of a thread and of an override, which any thread may use.
    unsafe impl Send for Thread {}
    unsafe impl Send for Raised {}
    unsafe extern "C" {
        fn pthread_override_qos_class_start_np(thread: libc::pthread_t, class: qos_class_t, relative: i32) -> *mut libc::c_void;
        fn pthread_override_qos_class_end_np(raised: *mut libc::c_void) -> i32;
    }
    fn qos(class: Class) -> qos_class_t {
        match class {
            Class::Background => QOS_CLASS_BACKGROUND,
            Class::Utility => QOS_CLASS_UTILITY,
            Class::Default => QOS_CLASS_DEFAULT,
            Class::Waited => QOS_CLASS_USER_INITIATED,
        }
    }
    pub fn this() -> Thread {
        // SAFETY: no arguments, never fails.
        Thread(unsafe { libc::pthread_self() })
    }
    pub fn current() -> Class {
        let mut class = QOS_CLASS_DEFAULT;
        // SAFETY: writes the calling thread's class to the local above.
        unsafe { libc::pthread_get_qos_class_np(libc::pthread_self(), &mut class, std::ptr::null_mut()) };
        match class {
            QOS_CLASS_BACKGROUND => Class::Background,
            QOS_CLASS_UTILITY => Class::Utility,
            QOS_CLASS_USER_INITIATED | QOS_CLASS_USER_INTERACTIVE => Class::Waited,
            _ => Class::Default,
        }
    }
    pub fn adopt(class: Class) {
        // SAFETY: sets the calling thread's class; no pointers involved.
        unsafe { libc::pthread_set_qos_class_self_np(qos(class), 0) };
    }
    pub fn raise(thread: Thread, class: Class) -> Option<Raised> {
        // SAFETY: a thread leaves its job (under the job's lock) before it
        // ends, so it is alive here.
        let raised = unsafe { pthread_override_qos_class_start_np(thread.0, qos(class), 0) };
        (!raised.is_null()).then_some(Raised(raised))
    }
    pub fn end(raised: Raised) {
        // SAFETY: made by `raise` and ended once.
        unsafe { pthread_override_qos_class_end_np(raised.0) };
    }
}
#[cfg(not(target_os = "macos"))]
mod sys {
    use super::Class;
    #[derive(Clone, Copy, PartialEq)]
    pub struct Thread(std::thread::ThreadId);
    pub struct Raised;
    pub fn this() -> Thread {
        Thread(std::thread::current().id())
    }
    pub fn current() -> Class {
        Class::Default
    }
    pub fn adopt(_: Class) {}
    pub fn raise(_: Thread, _: Class) -> Option<Raised> {
        None
    }
    pub fn end(_: Raised) {}
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;

    /// The class the calling thread runs at now, raised or not.
    fn effective() -> libc::qos_class_t {
        unsafe extern "C" {
            fn qos_class_self() -> libc::qos_class_t;
        }
        // SAFETY: no arguments.
        unsafe { qos_class_self() }
    }
    #[test]
    fn every_thread_of_a_job_rises_while_it_works_and_falls_back() {
        let job = Job::new(Class::Utility);
        let (ready, started) = channel();
        let (go, wait) = channel::<()>();
        let worker = {
            let job = job.clone();
            std::thread::spawn(move || {
                let _in = job.enter();
                let here = here();
                std::thread::scope(|s| {
                    s.spawn(move || {
                        let _in = here.enter();
                        assert_eq!(sys::current(), Class::Utility);
                        ready.send(()).unwrap();
                        wait.recv().unwrap();
                        job.0.lock().unwrap().1.iter().filter(|m| m.raised.is_some()).count()
                    })
                    .join()
                    .unwrap()
                })
            })
        };
        started.recv().unwrap();
        job.set(Class::Waited);
        go.send(()).unwrap();
        assert_eq!(worker.join().unwrap(), 2, "the job's thread and the one it started");
        assert!(job.0.lock().unwrap().1.is_empty(), "both left");
        let _in = job.enter();
        assert_eq!(effective() as u32, libc::qos_class_t::QOS_CLASS_USER_INITIATED as u32);
    }
}
