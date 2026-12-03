//! The toolbar's Tools pill keeps its stable look: the tool segments are the
//! toolbar item's own view, so AppKit sizes them and the selection to the
//! toolbar's glass pill (nested in a stack, the selection shrank to the
//! control's intrinsic height and stretched). Segment widths, the two chevron
//! segments (Select, Shape) and the laid-out size are pinned; the Shape
//! segment keeps one symbol whichever shape is chosen. Runs on the main
//! thread; the window stands far off screen.
#[cfg(target_os = "macos")]
fn main() {
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};

    let mtm = MainThreadMarker::new().expect("runs on the main thread (harness = false)");
    NSApplication::sharedApplication(mtm).setActivationPolicy(NSApplicationActivationPolicy::Prohibited);
    let g = pm_shell::tools_geometry(mtm);
    println!("toolbar_tools: {g:?}");
    assert!(g.segments_are_item_view, "the tool segments must be the Tools item's own view");
    // Select and Shape: 34 pt and a 12 pt chevron; Anchor, Pen, Text: 34 pt.
    assert_eq!(g.segment_widths, [46., 34., 46., 34., 34.]);
    assert_eq!(g.menu_segments, [true, false, true, false, false]);
    assert!(g.border_shape_capsule);
    assert!(g.shape_symbol_fixed, "the Shape segment's symbol changed with the shape");
    assert_eq!(g.control_size, PINNED_SIZE, "the Tools pill's laid-out size changed");
    println!("toolbar_tools: ok");
}
/// The Tools control's laid-out size in a unified toolbar, in points.
#[cfg(target_os = "macos")]
const PINNED_SIZE: (f64, f64) = (222., 36.);
#[cfg(not(target_os = "macos"))]
fn main() {}
