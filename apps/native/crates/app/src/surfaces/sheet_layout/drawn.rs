//! The sheet Powermove draws itself: the same rows, named by the same
//! functions, kept as plain data. A view shows them (`sheets::view`), and what
//! the person changes is written back here before anybody hears of it.
use super::*;
use pm_kernel::error::local;
use pm_shell::avatar::Avatar;
use std::{cell::RefCell, collections::BTreeMap, rc::Rc};

/// A control by what it is and what it shows. Its look is the kit's.
#[derive(Clone, Debug, PartialEq)]
pub enum Control {
    Popup { items: Vec<String>, selected: usize },
    Switch(bool),
    /// Its title is its own.
    Radio { title: String, on: bool },
    /// The segment chosen, if one is.
    Segments { options: Vec<String>, chosen: Option<usize> },
    Colour(Option<u32>),
    Text { value: String, secure: bool },
    Number(String),
    /// Several lines on a card of their own: source text, or prose.
    Editor { value: String, lines: usize, code: bool },
    Button { title: String, symbol: Option<(&'static str, bool)>, default: bool, cancel: bool },
    /// One of several pictures by their names, `across` in a row.
    Pictures { all: Vec<(String, Avatar)>, across: usize, chosen: Option<usize> },
}
impl Control {
    /// What a field holds.
    pub fn text(&self) -> Option<&str> {
        match self {
            Self::Text { value, .. } | Self::Number(value) | Self::Editor { value, .. } => Some(value),
            _ => None,
        }
    }
    pub fn text_mut(&mut self) -> Option<&mut String> {
        match self {
            Self::Text { value, .. } | Self::Number(value) | Self::Editor { value, .. } => Some(value),
            _ => None,
        }
    }
}
/// A control in its sheet: its name for a screen reader, and whether it answers.
#[derive(Clone, Debug)]
pub struct Part {
    pub label: String,
    pub control: Control,
    pub enabled: bool,
    pub placeholder: Option<String>,
    /// How often the host set it: the view writes a value it hasn't shown yet.
    pub set: u64,
}
/// Text that can change while the sheet is open; its height is kept for
/// `reserve` too.
#[derive(Clone, Debug)]
pub struct Words {
    pub text: String,
    pub reserve: String,
    pub size: f32,
    pub rgb: u32,
    /// A colour named by `text`, and what stands before its swatch.
    pub swatch: Option<(String, u32)>,
}
/// What stands in a sheet's unit column.
#[derive(Clone, Debug)]
pub enum Unit {
    Text(String),
    /// A small button in its place (a size's link).
    Button(String),
}
#[derive(Clone, Debug, Default)]
pub struct Row {
    /// Whose row it is, before the title.
    pub picture: Option<Avatar>,
    /// Empty where the control is its own title (a radio).
    pub title: String,
    /// Under the title, by their place in `Model::words`.
    pub notes: Vec<usize>,
    /// In reading order. Two numbers have a `×` between them.
    pub controls: Vec<String>,
    /// Text in a control's place.
    pub fact: Option<String>,
    pub unit: Option<Unit>,
    /// Numbers end before the sheet's unit column, so their right edges line
    /// up whatever their unit.
    pub numeric: bool,
    /// Left out of the card while its choice doesn't apply (`show_row`).
    pub hidden: bool,
}
#[derive(Clone, Debug)]
pub enum Item {
    /// Text on the text column outside the cards. `heading`: over what follows.
    Line { words: usize, heading: bool },
    Row(Row),
    Editor(String),
    /// Code to read, each line in its colour, so many of them at a time.
    Reader { label: String, text: Vec<(String, u32)>, lines: usize },
    /// A large picture over the choice `under` it, as wide as that, and the
    /// choice `beside` both: each picture `side` large, `apart` from it.
    Pictures { large: Option<Avatar>, under: String, beside: String, side: f32, apart: f32 },
}
/// A canvas on a card of its own before the rows, over its proportions.
#[derive(Clone, Debug)]
pub struct Beside {
    /// The card's.
    pub width: f64,
    pub canvas: [f32; 2],
    pub rgb: Option<u32>,
    pub words: String,
}
/// All a sheet says and holds.
#[derive(Clone, Debug)]
pub struct Model {
    pub title: String,
    /// At the trailing end of the title's line (`title_choice`).
    pub title_control: Option<String>,
    pub beside: Option<Beside>,
    pub layout: SheetLayout,
    pub tokens: Tokens,
    pub items: Vec<Item>,
    pub words: Vec<Words>,
    pub parts: BTreeMap<String, Part>,
    /// The buttons at the trailing edge in reading order, and those at the other.
    pub footer: (Vec<String>, Vec<String>),
    /// Return is a new line in an editor: its sheet applies on Ctrl+Return.
    pub editing: bool,
    /// What is wrong with the whole of it, before the buttons.
    pub message: Option<(String, u32)>,
    /// What the owner gives the keyboard, until it has it.
    pub enter: Option<String>,
}
impl Model {
    /// The button Return presses, or Escape's.
    pub fn answer(&self, escape: bool) -> Option<&str> {
        self.parts.iter().find_map(|(id, part)| match &part.control {
            Control::Button { default, cancel, .. } if part.enabled => {
                (if escape { *cancel } else { *default }).then_some(id.as_str())
            }
            _ => None,
        })
    }
}
/// Told when the host changed something the view shows.
type Wake = Rc<dyn Fn()>;
/// The model, shared by the sheet's owner and the view that draws it.
#[derive(Clone)]
pub struct Shared(Rc<(RefCell<Model>, RefCell<Option<Wake>>)>);
impl Shared {
    pub fn read<R>(&self, read: impl FnOnce(&Model) -> R) -> R {
        read(&self.0.0.borrow())
    }
    /// From the view: what the person did.
    pub fn write<R>(&self, write: impl FnOnce(&mut Model) -> R) -> R {
        write(&mut self.0.0.borrow_mut())
    }
    /// From the host: the view shows it.
    pub fn change<R>(&self, change: impl FnOnce(&mut Model) -> R) -> R {
        let out = self.write(change);
        let wake = self.0.1.borrow().clone();
        if let Some(wake) = wake {
            wake();
        }
        out
    }
    pub fn on_change(&self, wake: impl Fn() + 'static) {
        *self.0.1.borrow_mut() = Some(Rc::new(wake));
    }
}
/// A line or a note the owner may rewrite.
#[derive(Clone)]
pub struct Label(Shared, usize);
impl Label {
    pub fn set(&self, text: &str, rgb: u32) {
        self.0.change(|m| {
            let words = &mut m.words[self.1];
            (words.text, words.rgb) = (local(text).into(), rgb);
        });
    }
}
/// A button of a sheet, for its owner to change.
#[derive(Clone)]
pub struct Push(Shared, String);
impl Push {
    pub fn enable(&self, enabled: bool) {
        self.0.change(|m| {
            if let Some(part) = m.parts.get_mut(&self.1) {
                part.enabled = enabled;
            }
        });
    }
    /// Its symbol, whether it stands on, and what it says it does.
    pub fn show(&self, symbol: &'static str, on: bool, label: &str) {
        self.0.change(|m| {
            let Some(part) = m.parts.get_mut(&self.1) else { return };
            part.label = label.into();
            if let Control::Button { symbol: shown, .. } = &mut part.control {
                *shown = Some((symbol, on));
            }
        });
    }
}

/// A sheet's rows, gathered as the caller names them. Ids are stable field
/// and action ids, never translated labels.
pub struct Sheet {
    pub model: Shared,
    pub buttons: BTreeMap<String, Push>,
}
impl Sheet {
    pub fn new(title: &str, tokens: &Tokens, wide: bool) -> Self {
        Self {
            model: Shared(Rc::new((
                RefCell::new(Model {
                    title: local(title).into(),
                    title_control: None,
                    beside: None,
                    layout: SheetLayout::resolve(tokens, wide),
                    tokens: tokens.clone(),
                    items: Vec::new(),
                    words: Vec::new(),
                    parts: BTreeMap::new(),
                    footer: Default::default(),
                    editing: false,
                    message: None,
                    enter: None,
                }),
                RefCell::new(None),
            ))),
            buttons: BTreeMap::new(),
        }
    }
    fn say(&self, text: &str, reserve: &str, size: f32, rgb: u32) -> usize {
        self.model.write(|m| {
            m.words.push(Words { text: local(text).into(), reserve: local(reserve).into(), size, rgb, swatch: None });
            m.words.len() - 1
        })
    }
    /// A choice at the trailing end of the title's line, where the sheet's
    /// whole form turns on it.
    pub fn title_choice(&mut self, id: &str, label: &str, options: &[&str], enabled: bool) {
        let options = options.iter().map(|option| (*option).into()).collect();
        self.part(id, label, Control::Segments { options, chosen: None }, enabled);
        self.model.write(|m| m.title_control = Some(id.into()));
    }
    /// A card before the cards of rows and as tall as they stand, wide enough
    /// for a canvas of `side`.
    pub fn beside(&mut self, side: f64) {
        self.model.write(|m| {
            let width = side + 2. * m.layout.pad;
            m.layout.beside = width + m.layout.pad;
            m.beside = Some(Beside { width, canvas: [0.; 2], rgb: None, words: String::new() });
        });
    }
    /// A line on the text column, outside the cards.
    pub fn line(&mut self, text: &str, size: f64, rgb: u32) -> Label {
        self.line_reserving(text, text, size, rgb)
    }
    /// A line tall enough for `reserve` too, for text that changes while the
    /// sheet is open.
    pub fn line_reserving(&mut self, text: &str, reserve: &str, size: f64, rgb: u32) -> Label {
        let words = self.say(text, reserve, size as f32, rgb);
        self.model.write(|m| m.items.push(Item::Line { words, heading: false }));
        Label(self.model.clone(), words)
    }
    /// A quiet heading over the card of rows that follows it.
    pub fn heading(&mut self, text: &str) {
        let (size, rgb) = self.model.read(|m| (m.tokens.typography.label, m.tokens.colors.secondary));
        let words = self.say(text, text, size, rgb);
        self.model.write(|m| m.items.push(Item::Line { words, heading: true }));
    }
    /// A note under the last row's title: its description, or what is wrong
    /// with its value. Its height is kept for `reserve` too.
    pub fn note(&mut self, text: &str, reserve: &str, rgb: u32) -> Label {
        let size = self.model.read(|m| m.tokens.typography.label);
        let words = self.say(text, reserve, size, rgb);
        self.model.write(|m| match m.items.last_mut() {
            Some(Item::Row(row)) => row.notes.push(words),
            _ => m.items.push(Item::Line { words, heading: false }),
        });
        Label(self.model.clone(), words)
    }
    /// A note naming a colour: `before`, a swatch of it, and `name`.
    pub fn colour_note(&mut self, before: &str, swatch: u32, name: &str, rgb: u32) {
        let Label(model, at) = self.note(name, name, rgb);
        model.write(|m| m.words[at].swatch = Some((before.into(), swatch)));
    }
    /// Somebody's picture before the last row's title.
    pub fn picture(&mut self, of: &Avatar) {
        self.model.write(|m| {
            if let Some(Item::Row(row)) = m.items.last_mut() {
                row.picture = Some(of.clone());
            }
        });
    }
    /// Code to read, `lines` tall, each line in its colour.
    pub fn reader(&mut self, _: &str, label: &str, text: &[(String, u32)], lines: usize) {
        let lines = lines.min(text.len());
        self.model.write(|m| m.items.push(Item::Reader { label: label.into(), text: text.to_vec(), lines }));
    }
    /// The Mac's sheet scrolls what follows; this one all between its title
    /// and its buttons.
    pub fn scroll_from_here(&mut self) {}
    /// A row whose control is a small button.
    pub fn press(&mut self, id: &str, label: &str, title: &str) {
        let button = Control::Button { title: local(title).into(), symbol: None, default: false, cancel: false };
        self.control(id, label, button, true);
    }
    fn part(&self, id: &str, label: &str, control: Control, enabled: bool) {
        let part = Part { label: local(label).into(), control, enabled, placeholder: None, set: 0 };
        self.model.write(|m| m.parts.insert(id.into(), part));
    }
    fn row(&self, row: Row) {
        self.model.write(|m| m.items.push(Item::Row(row)));
    }
    /// Two choices of pictures, the first beside the second and a large one
    /// over that: their ids, names and how many are in a row.
    pub fn pictures(&mut self, [beside, under]: [(&str, &str, usize); 2], [side, apart]: [f32; 2]) {
        for (id, label, across) in [beside, under] {
            self.part(id, label, Control::Pictures { all: vec![], across, chosen: None }, true);
        }
        self.model.write(|m| m.items.push(Item::Pictures { large: None, under: under.0.into(), beside: beside.0.into(), side, apart }));
    }
    /// A row that says something and has no control.
    pub fn fact(&mut self, label: &str, value: &str) {
        self.row(Row { title: local(label).into(), fact: Some(local(value).into()), ..Row::default() });
    }
    pub fn text(&mut self, id: &str, label: &str, value: &str, secure: bool, enabled: bool) {
        self.control(id, label, Control::Text { value: value.into(), secure }, enabled);
    }
    /// An editor for source text (an expression), `lines` high: a card of its
    /// own on the sheet's width, in the fixed-width face.
    pub fn editor(&mut self, id: &str, label: &str, value: &str, lines: usize) {
        self.editing(id, label, value, lines, true);
    }
    /// Several lines of prose under its title, on the sheet's width.
    pub fn prose(&mut self, id: &str, label: &str, value: &str, lines: usize) {
        self.heading(label);
        self.editing(id, label, value, lines, false);
    }
    fn editing(&self, id: &str, label: &str, value: &str, lines: usize, code: bool) {
        self.part(id, label, Control::Editor { value: value.into(), lines, code }, true);
        self.model.write(|m| m.items.push(Item::Editor(id.into())));
    }
    pub fn number(&mut self, id: &str, label: &str, value: &str, unit: &str, enabled: bool) {
        self.part(id, label, Control::Number(value.into()), enabled);
        self.numbers(label, vec![id.into()], unit);
    }
    /// Two numbers on one row, `a × b` (a size), each its own field and id.
    pub fn pair(&mut self, label: &str, sides: [(&str, &str, &str); 2], unit: &str, enabled: bool) {
        for (id, label, value) in sides {
            self.part(id, label, Control::Number(value.into()), enabled);
        }
        self.numbers(label, sides.iter().map(|side| side.0.into()).collect(), unit);
    }
    fn numbers(&self, title: &str, controls: Vec<String>, unit: &str) {
        let unit = (!unit.is_empty()).then(|| Unit::Text(unit.into()));
        self.row(Row { title: title.into(), controls, unit, numeric: true, ..Row::default() });
    }
    /// A button in the last row's unit column (a size's aspect link).
    pub fn trailing(&mut self, button: &str) {
        self.model.write(|m| {
            if let Some(Item::Row(row)) = m.items.last_mut() {
                row.unit = Some(Unit::Button(button.into()));
            }
        });
    }
    /// A colour as a swatch at the trailing edge.
    pub fn swatch(&mut self, id: &str, label: &str, rgb: Option<u32>, enabled: bool) {
        self.control(id, label, Control::Colour(rgb), enabled);
    }
    /// A radio whose title is its own: one row of a card.
    pub fn option(&mut self, id: &str, title: &str, on: bool, enabled: bool) {
        self.part(id, title, Control::Radio { title: local(title).into(), on }, enabled);
        self.row(Row { controls: vec![id.into()], ..Row::default() });
    }
    /// A radio whose title is its own.
    pub fn radio(&mut self, id: &str, title: &str, on: bool) {
        self.option(id, title, on, true);
    }
    /// A yes-or-no row: its title, and the switch at the trailing edge.
    pub fn toggle(&mut self, id: &str, label: &str, on: bool, enabled: bool) {
        self.control(id, label, Control::Switch(on), enabled);
    }
    /// A choice between a few things named in the control itself, none of them
    /// made until one is clicked.
    pub fn choice(&mut self, id: &str, label: &str, options: &[&str]) {
        let options = options.iter().map(|option| local(option).into()).collect();
        self.control(id, label, Control::Segments { options, chosen: None }, true);
    }
    pub fn popup(&mut self, id: &str, label: &str, items: Vec<String>, selected: usize, enabled: bool) {
        self.control(id, label, Control::Popup { items, selected }, enabled);
    }
    fn control(&mut self, id: &str, label: &str, control: Control, enabled: bool) {
        self.part(id, label, control, enabled);
        self.row(Row { title: local(label).into(), controls: vec![id.into()], ..Row::default() });
    }
    pub fn placeholder(&mut self, id: &str, text: &str) {
        self.model.write(|m| {
            if let Some(part) = m.parts.get_mut(id) {
                part.placeholder = Some(text.into());
            }
        });
    }
    pub fn button(&mut self, id: &str, title: &str, enabled: bool, default: bool, cancel: bool) {
        let button = Control::Button { title: local(title).into(), symbol: None, default, cancel };
        self.part(id, title, button, enabled);
        self.buttons.insert(id.into(), Push(self.model.clone(), id.into()));
    }
    /// The buttons at the trailing edge in the spec's reading order (Cancel
    /// before the default), with `leading` ones at the other. Call it last.
    pub fn footer<'a>(&self, order: &[&str], leading: impl IntoIterator<Item = &'a str>) {
        self.model.write(|m| {
            m.footer = (
                order.iter().map(|id| (*id).to_owned()).collect(),
                leading.into_iter().map(str::to_owned).collect(),
            );
        });
    }
    /// Shows or leaves out the row of `id` (a choice that applies only to
    /// another's value).
    pub fn show_row(&self, id: &str, shown: bool) {
        self.model.change(|m| {
            for item in &mut m.items {
                if let Item::Row(row) = item
                    && row.controls.iter().any(|control| control == id)
                {
                    row.hidden = !shown;
                }
            }
        });
    }
    /// A message in the buttons' line, before them, or over them where it is
    /// too long for that.
    pub fn set_footer_message(&self, text: &str, rgb: u32) {
        self.model.change(|m| m.message = (!text.is_empty()).then(|| (local(text).into(), rgb)));
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn sheet() -> Sheet {
        let mut sheet = Sheet::new("New Project", &Tokens::new(pm_design::Scheme::Light, Default::default()), false);
        sheet.text("name", "Name", "Untitled", false, true);
        sheet.note("Enter a name.", "", 0);
        sheet.pair("Size", [("width", "Width", "1920"), ("height", "Height", "1080")], "px", true);
        sheet.button("cancel", "Cancel", true, false, true);
        sheet.button("create", "Create", true, true, false);
        sheet.footer(&["cancel", "create"], None);
        sheet
    }
    #[test]
    fn rows_keep_the_order_and_the_ids_they_were_named_by() {
        let sheet = sheet();
        sheet.model.read(|m| {
            let rows: Vec<&Row> = m.items.iter().filter_map(|item| match item {
                Item::Row(row) => Some(row),
                _ => None,
            }).collect();
            assert_eq!(rows[0].controls, ["name"]);
            assert_eq!(rows[0].notes.len(), 1, "a note goes under its row");
            assert_eq!(rows[1].controls, ["width", "height"]);
            assert_eq!(m.footer.0, ["cancel", "create"]);
        });
    }
    #[test]
    fn return_and_escape_press_only_a_button_that_answers() {
        let sheet = sheet();
        assert_eq!(sheet.model.read(|m| m.answer(false).map(str::to_owned)).as_deref(), Some("create"));
        assert_eq!(sheet.model.read(|m| m.answer(true).map(str::to_owned)).as_deref(), Some("cancel"));
        sheet.model.write(|m| m.parts.get_mut("create").unwrap().enabled = false);
        assert_eq!(sheet.model.read(|m| m.answer(false).map(str::to_owned)), None);
    }
    #[test]
    fn a_row_left_out_comes_back_and_its_owner_is_told_to_look() {
        let sheet = sheet();
        let told = Rc::new(std::cell::Cell::new(0));
        let count = told.clone();
        sheet.model.on_change(move || count.set(count.get() + 1));
        let hidden = || sheet.model.read(|m| m.items.iter().filter(|item| matches!(item, Item::Row(row) if row.hidden)).count());
        sheet.show_row("height", false);
        assert_eq!(hidden(), 1);
        sheet.show_row("width", true);
        assert_eq!((hidden(), told.get()), (0, 2));
    }
}
