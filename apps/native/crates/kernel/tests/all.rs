//! Most of the kernel's integration tests, linked once. As a program each, every
//! file linked the whole engine again on every kernel change.
//!
//!   cargo test -p pm-kernel --test all                 all of them
//!   cargo test -p pm-kernel --test all navigation::    one file's
//!
//! A new file needs a line here. Give it a `[[test]]` of its own in Cargo.toml
//! instead when it starts its own executable again, measures time, needs a lot of
//! memory, or changes something the whole process shares.
mod common;
mod pro_fixture;

mod actor;
mod backlog;
mod clean_save;
mod commands_animation;
mod commands_captions;
mod commands_extension;
mod commands_layers;
mod commands_ported;
mod commands_project;
mod commands_shader;
mod document_store;
mod draft;
mod follow_up;
mod frame_fit;
mod layer_listing;
mod library;
mod library_media;
mod library_roundtrip;
mod lifecycle_recovery;
mod main_current;
mod media_admission;
mod media_archive;
mod memory_metadata;
mod native_keys;
mod navigation;
mod open_keeps_edit_time;
mod pathless_keys;
mod pro_actor;
mod pro_editing;
mod pro_main_reference;
mod pro_source;
mod pro_timing;
mod pro_transport;
mod project_io;
mod recovery_chain;
mod release_precomp;
mod save_as_beside_partial;
mod save_backups;
mod scene3d;
mod selection_history;
mod slice3;
mod state_document;
mod trace_replay;
mod transactions;
mod ts_writer_parity;
mod undo_inflight;
mod undo_open_composition;
mod unit_links;

/// A file listed neither here nor in Cargo.toml would never run.
#[test]
fn every_test_file_is_listed() {
    let manifest = include_str!("../Cargo.toml");
    let here = include_str!("all.rs");
    for entry in std::fs::read_dir(common::crate_dir().join("tests")).unwrap() {
        let file = entry.unwrap().file_name().into_string().unwrap();
        let Some(name) = file.strip_suffix(".rs") else {
            continue;
        };
        assert!(
            here.contains(&format!("\nmod {name};\n"))
                || manifest.contains(&format!("[[test]]\nname = \"{name}\"\n")),
            "list tests/{file} in tests/all.rs"
        );
    }
}
