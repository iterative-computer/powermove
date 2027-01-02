//! SVG drag target, aligned with the actual composition frame.
use pm_environment::here;
use crate::gizmo::ViewFrame;
use gpui::{prelude::*, *};
use pm_design::{Elevation, Text, Tokens};
use pm_shell::kit::Recipes;

pub(crate) fn filename(paths: &ExternalPaths) -> Option<String> {
    paths
        .paths()
        .iter()
        .find(|path| pm_builtins::media_import::is_svg_path(path))
        .and_then(|path| path.file_name())
        .map(|name| name.to_string_lossy().into_owned())
}

pub(crate) fn project_filename(drag: &crate::v4_view::PanelDrag) -> Option<&str> {
    (drag.panel == pm_builtins::PROJECT_PANEL
        && pm_builtins::media_import::is_svg_path(std::path::Path::new(drag.label.as_ref())))
    .then_some(drag.label.as_ref())
}

pub(crate) fn overlay(
    frame: impl FnOnce() -> Option<ViewFrame>,
    viewer: Bounds<Pixels>,
    tokens: &Tokens,
    window: &Window,
    cx: &App,
) -> Option<AnyElement> {
    let pointer = window.mouse_position();
    if !viewer.contains(&pointer) {
        return None;
    }
    let drag = &cx.active_drag()?.value;
    let name = if let Some(paths) = drag.downcast_ref::<ExternalPaths>() {
        filename(paths)?
    } else {
        project_filename(drag.downcast_ref::<crate::v4_view::PanelDrag>()?)?.to_owned()
    };
    let frame = frame()?;
    let offset = frame.origin - viewer.origin;
    let flat = if drag.is::<ExternalPaths>() {
        crate::platform::drop_option_held(window)
    } else {
        window.modifiers().alt
    };
    let title = if flat {
        format!("Drop to add {name} as a flat image")
    } else {
        format!("Drop to add {name} as editable shapes")
    };
    let subtitle = if flat {
        here!("Release ⌥ to add it as editable shapes", "Release Alt to add it as editable shapes")
    } else {
        here!("Hold ⌥ to add it as a flat image instead", "Hold Alt to add it as a flat image instead")
    };
    Some(
        div()
            .debug_selector(|| "svg-drop-target".into())
            .absolute()
            .left(offset.x)
            .top(offset.y)
            .w(px((frame.size[0] * frame.scale) as f32))
            .h(px((frame.size[1] * frame.scale) as f32))
            .border(px(tokens.metrics.border))
            .border_color(rgb(tokens.colors.accent))
            .border_dashed()
            .flex()
            .justify_center()
            .items_start()
            .p(px(tokens.space.xl))
            .overflow_hidden()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(tokens.space.xs))
                    .max_w_full()
                    .px(px(tokens.space.xl))
                    .py(px(tokens.space.lg))
                    .bg(rgb(tokens.colors.floating))
                    .corner(tokens, tokens.radius.lg)
                    .elevated(tokens, Elevation::Menu)
                    .child(
                        div()
                            .max_w_full()
                            .truncate()
                            .text_role(tokens, Text::Title)
                            .text_color(rgb(tokens.colors.text))
                            .child(title),
                    )
                    .child(
                        div()
                            .max_w_full()
                            .truncate()
                            .text_role(tokens, Text::Caption)
                            .text_color(rgb(tokens.colors.muted))
                            .child(subtitle),
                    ),
            )
            .into_any_element(),
    )
}
