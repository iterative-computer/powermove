//! Checks the product headlessly through what ships: the MCP session, the
//! kernel, the key resolver, the compat runtime and the service crates.
//! `tests/acceptance.rs` runs every case.
mod closure_mcp;
mod curve_oracle;
mod e2e {
    pub mod checks;
}
mod fixture;
mod headless;
mod keyboard;
mod main_reference;
mod mcp_cases;
mod pro;
mod runtime {
    pub mod native_compat;
    pub mod portable;
    pub mod source_mcp;
    pub mod v8;
}
mod scenarios;

use e2e::checks;
use runtime::{native_compat, portable, source_mcp, v8};

pub use main_reference::record;
pub type Check = Result<(), String>;

pub struct Case {
    pub id: String,
    pub run: Box<dyn Fn() -> Check + Send + Sync>,
}
impl Case {
    fn new(id: impl Into<String>, run: impl Fn() -> Check + Send + Sync + 'static) -> Self {
        Self {
            id: id.into(),
            run: Box::new(run),
        }
    }
}

/// Each case is a function; its id is its path.
macro_rules! functions {
    ($($module:ident { $($case:ident),+ $(,)? })+) => {
        vec![$($(Case::new(
            concat!(stringify!($module), "::", stringify!($case)),
            $module::$case,
        ),)+)+]
    };
}
pub fn cases() -> Vec<Case> {
    let mut cases = functions! {
        scenarios {
            list_projects, create_project, open_project, start_session, finish_session,
            select_layers, rollback, library, portable, journal, atomic, interleaved, locked,
            disconnect, unavailable, selection_transient, work, markers, strips, keys, groups,
            properties, slip, split, actor_history, engine_hook, surface_hook,
            composition_settings, mask, text, easing, fractional_rate, saved_projects,
        }
        mcp_cases { union, timeline, layout, manage, validate_effect }
        closure_mcp {
            video, video_refusals, slip, strips, list_media, manage_media, scene, captions, lint,
            simplify,
        }
        headless { session_gates, reading_refreshes_the_baseline, packed_save, utf16_ingress }
        curve_oracle { set, replace }
        pro { ripple_delete, ripple_trim, roll, slide, source, links, shuttle }
        checks {
            revision_recovery, selection_preserves_redo, strip_move_and_library, speed_double,
            speed_half, speed_undo_redo, video_split_continuity, video_slip_bounds,
            video_trim_bounds, keyframe_drag_values, markers_persist, live_drag_commit,
            live_drag_cancel, authored_fractional_rates, portable_opaque_data, portable_redo_tail,
            library_trash_retains_work, media_folder_undo, media_delete_lock, caption_srt,
            caption_vtt, capture_preserves_document, capture_rejects_stale,
            capture_failure_preserves_edits, surface_stable_ids, surface_unknown_ids,
            mcp_tool_contract, pending_tools_are_explicit,
        }
        portable {
            entry, storage, tasks, archive, proxy, cache, raster, remote, surface, store_view,
        }
        source_mcp { fork }
        native_compat { storage, history, edits, pixels }
        v8 { reload, stop }
    };
    for id in v8::PROBES {
        cases.push(Case::new(format!("compat::{id}"), || v8::probe(id)));
    }
    cases.extend(main_reference::cases());
    cases
}
