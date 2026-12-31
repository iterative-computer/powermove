//! Pre-compose, as Powermove draws it.
use super::sheet_layout::native::Sheet;
use super::*;
use crate::sheets::OpenSheet;

/// Nothing: the drawn sheet keeps itself until its answer.
pub struct Kept;
pub struct PrecomposeSheet {
    pub target: Kept,
    pub result: async_channel::Receiver<Option<PrecomposeDraft>>,
}
/// Pre-compose as an owner-window sheet, from the reviewed surface's copy.
pub fn precompose_sheet(
    owner: &pm_shell::OsWindowRef,
    draft: &PrecomposeDraft,
    tokens: &pm_design::Tokens,
) -> PrecomposeSheet {
    let surface = draft.surface(DialogId("precompose".into()), WindowId("editor".into()));
    let field = |id: &str| surface.fields.iter().find(|f| f.id == id).expect("field");
    let tokens = &pm_shell::theme::window_tokens(tokens);
    let mut sheet = Sheet::new(&surface.title, tokens, true);
    sheet.text("name", &field("name").label, &draft.name, false, true);
    let leave = draft.leave && draft.can_leave;
    for (id, on) in [("leave", leave), ("move", !leave)] {
        let field = field(id);
        sheet.option(id, &field.label, on, field.enabled);
        if let Some(text) = &field.description {
            sheet.note(text, text, tokens.colors.muted);
        }
    }
    for (id, value) in [
        ("adjust", draft.adjust_duration),
        ("size", draft.size_to_selection),
        ("open", draft.open_after),
    ] {
        let field = field(id);
        sheet.toggle(id, &field.label, value, field.enabled);
    }
    sheet.button("cancel", "Cancel", true, false, true);
    sheet.button("confirm", "Pre-compose", true, true, false);
    sheet.footer(&["cancel", "confirm"], None);
    let open = OpenSheet::present((sheet, Default::default()), owner, Some("name"));
    let (done, result) = async_channel::bounded(1);
    let draft = draft.clone();
    crate::sheets::spawn(async move {
        while let Ok(action) = open.actions.recv().await {
            let answer = match action.as_str() {
                "leave" | "move" => {
                    let moves = !open.on("leave");
                    open.enable("adjust", moves);
                    open.enable("size", moves);
                    continue;
                }
                "confirm" => Some(PrecomposeDraft {
                    name: open.text("name"),
                    leave: open.on("leave"),
                    adjust_duration: open.on("adjust"),
                    size_to_selection: open.on("size"),
                    open_after: open.on("open"),
                    ..draft.clone()
                }),
                "cancel" => None,
                _ => continue,
            };
            open.close();
            let _ = done.try_send(answer);
            return;
        }
    });
    PrecomposeSheet { target: Kept, result }
}
