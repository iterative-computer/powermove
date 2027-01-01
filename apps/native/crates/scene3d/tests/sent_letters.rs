#![cfg(target_os = "linux")]

use pm_scene3d::{code, letters};
use std::sync::Arc;

#[test]
fn a_sent_folder_cannot_reuse_local_letters_or_another_folders_answers() {
    let source = "text('O', {font: 'Inter', bevel: 0})";
    let build = || code::build(source, Default::default());
    let local = build().unwrap();
    let outlines = letters::outlines(&local.letters[0]).unwrap();
    assert_eq!(outlines[0][0].holes.len(), 1);
    letters::outlines_from(Arc::new(move |_| Ok(outlines.clone())));
    let sent = build().unwrap();
    assert!(!Arc::ptr_eq(&local, &sent));
    assert_eq!(local.bounds(), sent.bounds());
    letters::outlines_from(Arc::new(|_| Err("not in this folder".into())));
    assert!(build().unwrap_err().to_string().contains("not in this folder"));
}
