//! Native toolbar items authored in the toolbar v4 extension. AppKit continues
//! to own their layout, accessibility, overflow representation and glass.
use super::*;
use serde_json::Value;

pub(super) fn text<'a>(item: &'a Value, key: &str) -> Option<&'a str> {
    item[key].as_str()
}

pub(super) fn native_id(item: &Value) -> &str {
    match text(item, "kind") {
        Some("space") => SPACE,
        Some("flexibleSpace") => FLEXIBLE,
        _ => text(item, "id").unwrap_or_default(),
    }
}

pub(super) fn custom(item: &Value) -> bool {
    !text(item, "kind")
        .unwrap_or_default()
        .starts_with("builtin:")
        && !matches!(native_id(item), SPACE | FLEXIBLE)
}

pub(super) fn order(declaration: Option<&[Value]>) -> Vec<String> {
    let Some(items) = declaration else {
        return TOOLBAR_ORDER.iter().map(|id| (*id).into()).collect();
    };
    let mut order: Vec<_> = items
        .iter()
        .filter(|item| item["visible"] != false && native_id(item) != "settings")
        .map(|item| native_id(item).to_owned())
        .collect();
    // Settings is native and cannot be removed, hidden, relabelled or moved.
    order.push("settings".into());
    order
}

pub(super) fn centered(
    declaration: Option<&[Value]>,
    hidden: &std::collections::HashSet<String>,
) -> Vec<String> {
    match declaration {
        None => {
            if hidden.contains("tools") {
                vec![]
            } else {
                vec!["tools".into()]
            }
        }
        Some(items) => items
            .iter()
            .filter(|item| {
                let id = native_id(item);
                id != "settings"
                    && !matches!(id, SPACE | FLEXIBLE)
                    && item["visible"] != false
                    && !hidden.contains(&id.to_ascii_lowercase())
                    && item["centered"]
                        .as_bool()
                        .unwrap_or(item["placement"] == "center")
            })
            .map(|item| native_id(item).to_owned())
            .collect(),
    }
}

fn command(item: &Value) -> Option<Command> {
    let name = text(item, "command")?;
    if is_protected_command(name).is_some() {
        return None;
    }
    Some(Command {
        name: name.into(),
        args: item["args"].as_array().cloned().unwrap_or_default(),
        token: None,
    })
}

pub(super) fn dispatch(target: &Target, id: &str, selected: Option<usize>) {
    let declaration = target.ivars().toolbar_declaration.borrow();
    let Some(items) = declaration.as_ref() else {
        return;
    };
    let (id, row) = id
        .split_once(':')
        .map_or((id, None), |(id, row)| (id, Some(row)));
    let Some(item) = items
        .iter()
        .find(|item| native_id(item) == id && custom(item) && item["visible"] != false)
    else {
        return;
    };
    let action = if let Some(row) = row {
        item["items"]
            .as_array()
            .and_then(|items| items.iter().find(|i| text(i, "id") == Some(row)))
    } else if let Some(index) = selected {
        if item["kind"] == "toggle" {
            Some(item)
        } else {
            item["items"].as_array().and_then(|items| items.get(index))
        }
    } else {
        Some(item)
    };
    let Some(action) = action else { return };
    let disabled = target.ivars().toolbar_disabled.borrow();
    if !enabled(item, &disabled) || !enabled(action, &disabled) {
        return;
    }
    if let Some(cmd) = command(action) {
        target.send(cmd);
    }
}

fn image(item: &Value, tokens: &Tokens) -> Option<Retained<NSImage>> {
    let icon = text(item, "icon")?;
    extension_toolbar_image(icon, text(item, "label").unwrap_or(""), tokens)
}

fn caption(item: &NSToolbarItem, desc: &Value, tokens: &Tokens) {
    let label_text = text(desc, "label").unwrap_or_default();
    let label = NSString::from_str(label_text);
    item.setLabel(&label);
    item.setPaletteLabel(&label);
    item.setTitle(&label);
    item.setToolTip(Some(&NSString::from_str(
        text(desc, "tooltip").unwrap_or(label_text),
    )));
    item.setImage(image(desc, tokens).as_deref());
    item.setAutovalidates(false);
    item.setEnabled(desc["enabled"] != false);
}

pub(super) fn make(
    delegate: &ToolbarDelegate,
    id: &NSString,
    desc: &Value,
) -> Retained<NSToolbarItem> {
    let mtm = delegate.mtm();
    let target = &delegate.ivars().target;
    let tokens = &delegate.ivars().tokens;
    let kind = text(desc, "kind").unwrap_or_default();
    let item = match kind {
        "menu" => {
            let item = NSMenuToolbarItem::initWithItemIdentifier(NSMenuToolbarItem::alloc(mtm), id);
            let menu = NSMenu::new(mtm);
            menu.setAutoenablesItems(false);
            for child in desc["items"].as_array().into_iter().flatten() {
                let key = format!(
                    "{}:{}",
                    id.to_string(),
                    text(child, "id").unwrap_or_default()
                );
                let row = named_item(mtm, text(child, "label").unwrap_or_default(), &key);
                unsafe {
                    row.setTarget(Some(target));
                    row.setAction(Some(sel!(declaredToolbarMenu:)));
                }
                row.setImage(image(child, tokens).as_deref());
                row.setEnabled(child["enabled"] != false);
                row.setState(if child["selected"] == true {
                    NSControlStateValueOn
                } else {
                    NSControlStateValueOff
                });
                row.setToolTip(text(child, "tooltip").map(NSString::from_str).as_deref());
                menu.addItem(&row);
            }
            item.setMenu(&menu);
            item.setShowsIndicator(true);
            Retained::into_super(item)
        }
        "toggle" | "segmented" | "group" => {
            let children: Vec<&Value> = if kind == "toggle" {
                vec![desc]
            } else {
                desc["items"].as_array().into_iter().flatten().collect()
            };
            let labels: Vec<_> = children
                .iter()
                .map(|v| NSString::from_str(text(v, "label").unwrap_or_default()))
                .collect();
            let images: Option<Vec<_>> = children.iter().map(|v| image(v, tokens)).collect();
            let labels = NSArray::from_retained_slice(&labels);
            let mode = match kind {
                "toggle" => NSToolbarItemGroupSelectionMode::SelectAny,
                "group" => NSToolbarItemGroupSelectionMode::Momentary,
                _ => NSToolbarItemGroupSelectionMode::SelectOne,
            };
            let group = unsafe {
                if let Some(images) = images {
                    NSToolbarItemGroup::groupWithItemIdentifier_images_selectionMode_labels_target_action(
                        id, &NSArray::from_retained_slice(&images), mode, Some(&labels), Some(target), Some(sel!(declaredToolbarGroup:)), mtm,
                    )
                } else {
                    NSToolbarItemGroup::groupWithItemIdentifier_titles_selectionMode_labels_target_action(
                        id, &labels, mode, Some(&labels), Some(target), Some(sel!(declaredToolbarGroup:)), mtm,
                    )
                }
            };
            for (i, child) in children.iter().enumerate() {
                if let Some(sub) = group.subitems().iter().nth(i) {
                    sub.setAutovalidates(false);
                    sub.setEnabled(child["enabled"] != false);
                    sub.setToolTip(text(child, "tooltip").map(NSString::from_str).as_deref());
                }
                if child["selected"] == true || kind == "toggle" {
                    group.setSelected_atIndex(child["selected"] == true, i as isize);
                }
            }
            Retained::into_super(group)
        }
        _ => {
            let item = NSToolbarItem::initWithItemIdentifier(NSToolbarItem::alloc(mtm), id);
            if kind == "label" {
                let label = NSTextField::labelWithString(
                    &NSString::from_str(text(desc, "label").unwrap_or_default()),
                    mtm,
                );
                label.sizeToFit();
                item.setView(Some(&label));
                item.setBordered(false);
            } else {
                item.setBordered(true);
                unsafe {
                    item.setTarget(Some(target));
                    item.setAction(Some(sel!(declaredToolbarAct:)));
                }
            }
            item
        }
    };
    caption(&item, desc, tokens);
    item
}

fn enabled(desc: &Value, disabled: &std::collections::BTreeSet<String>) -> bool {
    desc["enabled"] != false && !text(desc, "enabledWhen").is_some_and(|cmd| disabled.contains(cmd))
}

fn selected(desc: &Value, selected_tool: &str, menu: Option<&MenuState>) -> Option<bool> {
    text(desc, "selectedWhen")
        .map(|command| {
            command == selected_tool || menu.is_some_and(|menu| menu.checked.contains(command))
        })
        .or(desc["selected"].as_bool())
}

pub(super) fn sync(host: &Host) {
    let declaration = host._target.ivars().toolbar_declaration.borrow();
    let Some(items) = declaration.as_ref() else {
        return;
    };
    let disabled = host.disabled_tools.borrow();
    *host._target.ivars().toolbar_disabled.borrow_mut() = disabled.clone();
    let tool = host.selected_tool.borrow();
    let menu_state = host.menu_state.borrow();
    for item in host._toolbar.items().iter() {
        let id = item.itemIdentifier().to_string();
        let Some(desc) = items
            .iter()
            .find(|v| native_id(v) == id && id != "settings")
        else {
            continue;
        };
        if custom(desc) || desc.get("enabled").is_some() || desc.get("enabledWhen").is_some() {
            item.setEnabled(enabled(desc, &disabled));
        }
        if let Some(group) = item.downcast_ref::<NSToolbarItemGroup>() {
            let children: Vec<&Value> = if desc["kind"] == "toggle" {
                vec![desc]
            } else {
                desc["items"].as_array().into_iter().flatten().collect()
            };
            for (i, child) in children.iter().enumerate() {
                if let Some(sub) = group.subitems().iter().nth(i) {
                    sub.setEnabled(enabled(child, &disabled));
                }
                if let Some(value) = selected(child, &tool, menu_state.as_ref()) {
                    group.setSelected_atIndex(value, i as isize);
                }
            }
        } else if let Some(menu) = item.downcast_ref::<NSMenuToolbarItem>()
            && custom(desc)
        {
            for (row, child) in menu
                .menu()
                .itemArray()
                .iter()
                .zip(desc["items"].as_array().into_iter().flatten())
            {
                row.setEnabled(enabled(child, &disabled));
                if let Some(value) = selected(child, &tool, menu_state.as_ref()) {
                    row.setState(if value {
                        NSControlStateValueOn
                    } else {
                        NSControlStateValueOff
                    });
                }
            }
        }
    }
}

#[cfg(test)]
#[test]
fn toolbar_source_order_protects_settings_and_keeps_omissions_on_override() {
    use serde_json::json;
    let fork = json!([
        {"id":"export","kind":"builtin:export"},
        {"id":"snap","kind":"button","label":"Snap","command":"timeline.toggleSnapping"},
        {"id":"tools","kind":"builtin:tools"},
        {"id":"settings","kind":"builtin:settings","visible":false}
    ]);
    let base = order(fork.as_array().map(Vec::as_slice));
    assert_eq!(base, ["export", "snap", "tools", "settings"]);
    let override_order = vec!["add".into(), "tools".into(), "export".into()];
    assert_eq!(
        resolve_toolbar_order_from_base(&base, Some(&override_order), &[], &[], &base),
        ["tools", "export", "snap", "settings"]
    );
    assert_eq!(order(None), TOOLBAR_ORDER);
}

