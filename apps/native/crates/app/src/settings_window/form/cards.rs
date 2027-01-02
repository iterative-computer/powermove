//! Settings › Interface: what a card shows, and its menu. A card is a group
//! (`settingsLayout: "interface"`) of buttons: the first chooses it, the
//! others are its menu, by their `menu` metadata (`action`, `version`,
//! `delete`). Every press is that button's click.
use super::{disabled, label, metadata};
use pm_surface::{Id, Node, Surface};
#[cfg(not(target_os = "macos"))]
use serde_json::{Value, json};

/// What a card shows.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Card {
    pub(super) name: String,
    pub(super) detail: String,
    pub(super) picture: Option<String>,
    pub(super) on: bool,
    pub(super) disabled: bool,
    pub(super) choose: Id,
    pub(super) menu: Vec<Item>,
}
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Item {
    pub(super) title: String,
    pub(super) kind: String,
    pub(super) press: Id,
}
impl Card {
    pub(super) fn read(surface: &Surface, node: &Node) -> Option<Self> {
        let meta = metadata(node);
        let mut buttons = node.children.iter().filter_map(|id| surface.node(*id));
        let choose = buttons.next()?;
        let menu = buttons.map(|button| Item {
            title: label(button).to_owned(),
            kind: metadata(button)["menu"].as_str().unwrap_or_default().to_owned(),
            press: button.id,
        });
        Some(Self {
            name: label(node).to_owned(),
            detail: meta["detail"].as_str().unwrap_or_default().to_owned(),
            picture: meta["picture"].as_str().map(str::to_owned),
            on: meta["on"] == true,
            disabled: disabled(choose),
            choose: choose.id,
            menu: menu.collect(),
        })
    }
}

/// A card's menu as a drawn pop-up's options, each with the button it
/// presses: the versions in a menu of their own, a rule before Delete.
#[cfg(not(target_os = "macos"))]
pub(super) fn options(menu: &[Item]) -> Vec<Value> {
    let mut options: Vec<Value> = vec![];
    for item in menu {
        let entry = json!({"label": item.title, "press": item.press});
        match item.kind.as_str() {
            "version" => match options.last_mut().filter(|last| last["children"].is_array()) {
                Some(earlier) => earlier["children"].as_array_mut().unwrap().push(entry),
                None => options.push(json!({"label": "Earlier Versions", "children": [entry]})),
            },
            kind => {
                if kind == "delete" && !options.is_empty() {
                    options.push(json!({"separator": true}));
                }
                options.push(entry);
            }
        }
    }
    options
}

/// The option a pop-up names by its place: parents and rules counted.
#[cfg(not(target_os = "macos"))]
pub(super) fn chosen(options: &[Value], index: usize) -> Option<Value> {
    fn walk(options: &[Value], left: &mut usize) -> Option<Value> {
        for option in options {
            if *left == 0 {
                return Some(option.clone());
            }
            *left -= 1;
            let children = option["children"].as_array().map_or(&[][..], Vec::as_slice);
            if let Some(found) = walk(children, left) {
                return Some(found);
            }
        }
        None
    }
    walk(options, &mut { index })
}

#[cfg(all(test, not(target_os = "macos")))]
mod tests {
    use super::*;

    #[test]
    fn a_cards_menu_has_its_versions_in_one_and_delete_apart() {
        let item = |title: &str, kind: &str, press| Item { title: title.into(), kind: kind.into(), press };
        let menu = [
            item("Rename…", "action", 1),
            item("Today", "version", 2),
            item("Yesterday", "version", 3),
            item("Delete…", "delete", 4),
        ];
        let options = options(&menu);
        let press = |i| chosen(&options, i).map(|o| o["press"].as_u64());
        let got: Vec<_> = (0..7).map(press).collect();
        let want = [Some(Some(1)), Some(None), Some(Some(2)), Some(Some(3)), Some(None), Some(Some(4)), None];
        assert_eq!(got, want);
        assert!(super::options(&menu[3..])[0]["press"] == 4, "no rule before the only one");
    }
}
