//! What people and agents change about the top bar, on the drawn one: a real
//! window with the bar in it, told what the editor tells it.
use super::{Host, popup, title_bar::Chrome};
use crate::{Command, native::shared::*, synthetic_click::Clicked};
use gpui::{
    Bounds, Context, Entity, FocusHandle, KeyUpEvent, Keystroke, Modifiers, Pixels, TestAppContext, VisualTestContext, Window, div,
    prelude::*, px, size,
};
use pm_design::{Accessibility, ControlStyle, ControlStyleRegistry, Scheme, Tokens, UiMountMode};
use serde_json::{Value, json};
use std::{cell::RefCell, collections::BTreeSet, rc::Rc};

struct Bare {
    host: Option<Rc<RefCell<Host>>>,
    told: Option<async_channel::Receiver<Command>>,
    back: FocusHandle,
}
impl Render for Bare {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let host = self.host.get_or_insert_with(|| {
            let tokens = Tokens::new(Scheme::Dark, Accessibility::default());
            let (host, told) = Host::install(window, tokens, cx);
            self.told = Some(told);
            host
        });
        Host::around(host, div().into_any_element(), &self.back, window, cx)
    }
}
struct Bar<'a> {
    view: Entity<Bare>,
    cx: &'a mut VisualTestContext,
}
impl<'a> Bar<'a> {
    fn open(cx: &'a mut TestAppContext, width: f32) -> Self {
        let (view, cx) =
            cx.add_window_view(|_, cx| Bare { host: None, told: None, back: cx.focus_handle() });
        let mut bar = Self { view, cx };
        bar.resize(width);
        bar.host().borrow().set_document_metadata("Film", "", false, None);
        bar.settle();
        bar
    }
    fn resize(&mut self, width: f32) {
        self.cx.simulate_resize(size(px(width), px(700.)));
        self.settle();
    }
    fn settle(&mut self) {
        self.cx.run_until_parked();
        self.cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
    }
    fn host(&mut self) -> Rc<RefCell<Host>> {
        self.view.read_with(self.cx, |bare, _| bare.host.clone().unwrap())
    }
    fn chrome<T>(&mut self, of: impl FnOnce(&Chrome) -> T) -> T {
        let chrome = self.host().borrow().chrome.clone().unwrap();
        chrome.read_with(self.cx, |chrome, _| of(chrome))
    }
    fn controls(&mut self, registry: &ControlStyleRegistry) {
        self.host().borrow_mut().apply_control_styles(registry);
        self.settle();
    }
    /// The commands sent since.
    fn heard(&mut self) -> Vec<(String, Vec<Value>)> {
        self.cx.run_until_parked();
        self.view.read_with(self.cx, |bare, _| {
            let told = bare.told.as_ref().unwrap();
            std::iter::from_fn(|| told.try_recv().ok())
                .filter(|command| command.name != "syncTabs")
                .map(|command| (command.name, command.args))
                .collect()
        })
    }
    /// Where an item stands: left, top, width, height.
    fn at(&mut self, id: &str) -> Option<[f64; 4]> {
        let all = self.host().borrow().interface_toolbar_bounds();
        all.get(id).map(|b| ["x", "y", "w", "h"].map(|side| b[side].as_f64().unwrap()))
    }
    fn place(&mut self, control: &str) -> Bounds<Pixels> {
        self.chrome(|chrome| chrome.place(control)).unwrap_or_else(|| panic!("{control} isn't there"))
    }
    fn click(&mut self, control: &str) {
        let at = self.place(control).center();
        self.cx.simulate_click(at, Modifiers::default());
        self.settle();
    }
    fn press(&mut self, keys: &str) {
        for key in keys.split(' ') {
            self.cx.simulate_keystrokes(key);
            self.cx.simulate_event(KeyUpEvent { keystroke: Keystroke::parse(key).unwrap() });
            self.settle();
        }
    }
}

fn mount(registry: &mut ControlStyleRegistry, target: &str, mode: UiMountMode, spec: Value) {
    registry.mount(target, mode, serde_json::from_value(spec).unwrap()).unwrap();
}
fn style(registry: &mut ControlStyleRegistry, target: &str, style: Value) {
    registry.set(target, serde_json::from_value::<ControlStyle>(style).unwrap()).unwrap();
}
fn group(id: &str) -> Value {
    json!({"id": id, "kind": "glass", "children": [
        {"id": format!("{id}.go"), "kind": "button", "label": "Go", "command": "demo.go", "commandArgs": [id, 2]},
        {"id": format!("{id}.more"), "kind": "menuButton", "icon": "ellipsis", "tooltip": "More",
         "options": [{"id": "a", "label": "A", "command": "demo.a"}, {"id": "b", "label": "B", "active": true}]}]})
}

#[gpui::test]
fn a_group_stands_in_each_of_the_four_places_and_goes_again(cx: &mut TestAppContext) {
    let mut bar = Bar::open(cx, 1600.);
    let stock = bar.host().borrow().interface_toolbar_bounds();
    let mut controls = ControlStyleRegistry::default();
    for (target, id) in [
        ("toolbar.leading.demo", "one"),
        ("toolbar.center", "two"),
        ("toolbar.afterAdd.demo", "three"),
        ("toolbar.trailing.demo", "four"),
    ] {
        mount(&mut controls, target, UiMountMode::Append, group(id));
    }
    bar.controls(&controls);
    let strips = ["extToolbarLeading", "extToolbarCenter", "extToolbar", "extToolbarTrailing"];
    let all = strips.map(|strip| bar.at(strip).unwrap_or_else(|| panic!("{strip} isn't there")));
    for [x, y, w, h] in all {
        assert!(x >= 0. && x + w <= 1600. && y >= 0. && y + h <= 60. && w > 60., "{x} {y} {w} {h}");
    }
    let apart = |a: [f64; 4], b: [f64; 4]| a[0] + a[2] <= b[0] || b[0] + b[2] <= a[0];
    for (i, a) in all.iter().enumerate() {
        assert!(all[i + 1..].iter().all(|b| apart(*a, *b)), "{all:?}");
    }
    let shown = bar.host().borrow().interface_toolbar_visibility();
    assert!(strips.iter().all(|strip| shown[*strip]));
    bar.heard();
    bar.click("comp-three.go");
    assert_eq!(bar.heard(), [("demo.go".to_owned(), vec![json!("three"), json!(2)])], "its arguments as written");
    bar.click("comp-four.more");
    assert!(bar.cx.update(|window, _| popup::is_open(window)), "a menu button opens a real menu");
    bar.press("escape");

    bar.controls(&ControlStyleRegistry::default());
    assert_eq!(bar.host().borrow().interface_toolbar_bounds(), stock);
}

#[gpui::test]
fn a_style_is_taken_on_and_given_back(cx: &mut TestAppContext) {
    let mut bar = Bar::open(cx, 1400.);
    let stock = bar.host().borrow().interface_toolbar_bounds();
    let mut controls = ControlStyleRegistry::default();
    style(&mut controls, "glass.toolbar", json!({"material": "flat"}));
    style(&mut controls, "toolbar.export", json!({"material": "flat", "height": 32, "paddingX": 20}));
    bar.controls(&controls);
    assert_eq!(bar.at("export").unwrap()[3], 32.);
    assert_eq!(bar.at("add").unwrap()[3], 28., "flat is as high as a control");
    assert_ne!(bar.at("tools"), Some(["x", "y", "w", "h"].map(|s| stock["tools"][s].as_f64().unwrap())));
    controls.reset(Some("toolbar.export")).unwrap();
    bar.controls(&controls);
    assert_eq!(bar.at("export").unwrap()[3], 28., "the bar's is left");
    style(&mut controls, "glass.toolbar", json!({"material": "liquidGlass", "glassTint": "#3355CC"}));
    bar.controls(&controls);
    let size = |of: &Value| ["w", "h"].map(|side| of[side].as_f64().unwrap());
    let now = bar.host().borrow().interface_toolbar_bounds();
    for id in ["add", "export", "tools"] {
        assert_eq!(size(&now[id]), size(&stock[id]), "glass takes the capsule's place");
    }
    style(&mut controls, "toolbar.add", json!({"hidden": true}));
    style(&mut controls, "toolbar.title", json!({"hidden": true}));
    bar.controls(&controls);
    let shown = bar.host().borrow().interface_toolbar_visibility();
    assert!(!shown["add"] && !shown["title"] && shown["settings"]);
    assert!(bar.at("home").is_none(), "Home is part of the title");
    bar.controls(&ControlStyleRegistry::default());
    assert_eq!(bar.host().borrow().interface_toolbar_bounds(), stock);
}

#[gpui::test]
fn a_disabled_control_does_nothing_and_a_switch_follows_its_panel(cx: &mut TestAppContext) {
    let mut bar = Bar::open(cx, 1400.);
    let mut controls = ControlStyleRegistry::default();
    mount(&mut controls, "toolbar.trailing.demo", UiMountMode::Append, json!({"id": "views", "kind": "row", "children": [
        {"id": "views.i", "kind": "toggle", "label": "Inspector", "stateKey": "panels.inspector", "command": "togglePanel", "commandArgs": ["inspector"]},
        {"id": "views.s", "kind": "toggle", "label": "Snap", "command": "demo.snap"},
        {"id": "views.off", "kind": "button", "label": "Off", "command": "demo.off", "style": {"disabled": true}}]}));
    bar.controls(&controls);
    bar.heard();
    bar.click("comp-views.i");
    bar.click("comp-views.s");
    assert_eq!(
        bar.heard(),
        [("togglePanel".to_owned(), vec![json!("inspector")]), ("demo.snap".to_owned(), vec![])]
    );
    let values = bar.chrome(|chrome| chrome.mounts.values.borrow().clone());
    assert_eq!(Value::Object(values), json!({"views.s": true}), "the panel says what its switch shows");
    bar.host().borrow_mut().set_open_panels(BTreeSet::from(["inspector".to_owned()]));
    bar.settle();
    assert!(bar.chrome(|chrome| chrome.place("comp-views.off")).is_none(), "nothing to press");
    style(&mut controls, "toolbar.export", json!({"disabled": true}));
    bar.controls(&controls);
    bar.click("shell.toolbar.export");
    assert_eq!(bar.heard(), []);
}

#[gpui::test]
fn the_keyboard_reaches_what_is_mounted(cx: &mut TestAppContext) {
    let mut bar = Bar::open(cx, 1400.);
    let mut controls = ControlStyleRegistry::default();
    mount(&mut controls, "toolbar.add", UiMountMode::Replace, json!({"id": "mine", "kind": "row", "children": [
        {"id": "mine.go", "kind": "button", "label": "Go", "command": "demo.go"},
        {"id": "mine.pick", "kind": "select", "label": "Pick", "value": "a", "command": "demo.pick",
         "options": [{"id": "a", "label": "A"}, {"id": "b", "label": "B"}]},
        {"id": "mine.level", "kind": "slider", "label": "Level", "value": 0.5, "command": "demo.level"}]}));
    bar.controls(&controls);
    bar.heard();
    assert!(bar.chrome(|chrome| chrome.place("shell.toolbar.add")).is_none(), "its place is taken");
    bar.host().borrow().focus_toolbar(false);
    bar.settle();
    let on = |bar: &mut Bar| {
        let chrome = bar.host().borrow().chrome.clone().unwrap();
        bar.cx.update(|window, cx| chrome.read(cx).focused_id(window))
    };
    for _ in 0..40 {
        if on(&mut bar).as_deref() == Some("comp-mine.go") {
            break;
        }
        bar.press("right");
    }
    assert_eq!(on(&mut bar).as_deref(), Some("comp-mine.go"));
    bar.press("enter");
    assert_eq!(bar.heard(), [("demo.go".to_owned(), vec![])]);
    bar.press("right down down enter");
    assert_eq!(bar.heard(), [("demo.pick".to_owned(), vec![json!({"value": "b"})])]);
    bar.press("right up");
    assert_eq!(on(&mut bar).as_deref(), Some("comp-mine.level"));
    assert_eq!(bar.heard(), [("demo.level".to_owned(), vec![json!({"value": 0.55})])]);
}

#[gpui::test]
fn a_narrow_bar_has_what_is_mounted_in_its_menu(cx: &mut TestAppContext) {
    let mut bar = Bar::open(cx, 1400.);
    let mut controls = ControlStyleRegistry::default();
    mount(&mut controls, "toolbar.trailing.demo", UiMountMode::Append, group("demo"));
    bar.controls(&controls);
    assert!(bar.at("extToolbarTrailing").is_some());
    bar.resize(520.);
    assert!(bar.at("extToolbarTrailing").is_none());
    let menu = bar.chrome(|chrome| chrome.menu_of("shell.toolbar.more")).unwrap();
    let go = menu.iter().find(|row| row.label == "Go").expect("its button is a row");
    assert_eq!(command_and_args(&go.command), ("demo.go".into(), vec![json!("demo"), json!(2)]));
    let more = menu.iter().find(|row| row.label == "More").expect("its menu is a submenu");
    assert_eq!(more.children.iter().map(|row| (row.enabled, row.checked)).collect::<Vec<_>>(), [(true, false), (false, true)]);
    bar.resize(1400.);
    assert!(bar.at("extToolbarTrailing").is_some());
}

#[gpui::test]
fn an_agents_click_is_a_press_but_for_menus_and_the_persons_own(cx: &mut TestAppContext) {
    let mut bar = Bar::open(cx, 1400.);
    let mut controls = ControlStyleRegistry::default();
    mount(&mut controls, "toolbar.trailing.demo", UiMountMode::Append, json!({"id": "two", "kind": "row", "children": [
        {"id": "two.go", "kind": "button", "label": "Go", "command": "demo.go"},
        {"id": "two.share", "kind": "button", "label": "Send Link", "command": "reviewLink"}]}));
    bar.controls(&controls);
    bar.heard();
    let click = |bar: &mut Bar, control: &str| {
        let (host, at) = (bar.host(), bar.place(control).center());
        bar.cx.update(|window, cx| Host::click_toolbar(&host, at.x.into(), at.y.into(), window, cx))
    };
    let pressed = |name: &str| Clicked::Control { kind: "button", name: name.into(), segment: None };
    assert_eq!(click(&mut bar, "comp-two.go"), pressed("Go"));
    assert_eq!(click(&mut bar, "comp-two.share"), Clicked::Persons("Send Link".into()));
    assert_eq!(click(&mut bar, "shell.toolbar.add"), Clicked::Menu("Add".into()));
    assert_eq!(bar.heard(), [("demo.go".to_owned(), vec![])]);
    let host = bar.host();
    assert_eq!(bar.cx.update(|window, cx| Host::click_toolbar(&host, 400., 2., window, cx)), Clicked::Nothing);
}
