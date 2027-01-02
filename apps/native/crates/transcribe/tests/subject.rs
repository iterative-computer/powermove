//! Subjects found by the real network. Ignored by default: it needs the
//! runtime folder (`PM_TRANSCRIBE_RUNTIME`), the model (`PM_SUBJECT_MODEL`) and
//! pictures of 1024 × 1024 as raw RGB (`PM_SUBJECT_IN`), one after another.
//! The mattes go to `PM_SUBJECT_OUT`.
#![cfg(not(target_os = "macos"))]
use pm_transcribe::{
    runtime::Runtime,
    subject::{SIDE, Subject},
};
use std::{cell::RefCell, io::Write, path::PathBuf, time::Instant};

#[test]
#[ignore = "needs PM_TRANSCRIBE_RUNTIME, PM_SUBJECT_MODEL, PM_SUBJECT_IN and PM_SUBJECT_OUT"]
fn mattes() {
    let path = |name| PathBuf::from(std::env::var_os(name).unwrap_or_else(|| panic!("set {name}")));
    let runtime = Runtime::load(&path("PM_TRANSCRIBE_RUNTIME")).unwrap();
    let mut subject = Subject::new(&runtime, &path("PM_SUBJECT_MODEL"), Box::new(|| Box::new(())));
    let bytes = std::fs::read(path("PM_SUBJECT_IN")).unwrap();
    let mut out = std::fs::File::create(path("PM_SUBJECT_OUT")).unwrap();
    for picture in bytes.chunks_exact(SIDE * SIDE * 3) {
        let planar: Vec<f32> =
            (0..3).flat_map(|c| picture.iter().skip(c).step_by(3)).map(|&v| f32::from(v) / 255.0).collect();
        let (since, steps) = (Instant::now(), RefCell::new(vec![]));
        let found = subject.look(&planar, &|share| {
            steps.borrow_mut().push((share, since.elapsed().as_secs_f64()));
            false
        });
        let found = found.unwrap().unwrap();
        println!("{:.3} s, processor: {:?}, {} steps", since.elapsed().as_secs_f64(), found.slow, steps.borrow().len());
        if let Some(path) = std::env::var_os("PM_SUBJECT_STEPS") {
            std::fs::write(path, steps.borrow().iter().map(|(a, b)| format!("{a} {b}\n")).collect::<String>()).unwrap();
        }
        out.write_all(&found.mask).unwrap();
    }
    // A raised hand stops it.
    assert!(subject.look(&vec![0.5; SIDE * SIDE * 3], &|_| true).unwrap().is_none());
}
