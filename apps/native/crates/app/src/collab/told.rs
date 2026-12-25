//! How something the person decides comes back to the agent that prepared it
//! (`ask_person`). The sheets carry a [`Told`] through whatever they do; one
//! says "done" where it worked, and letting go of the last one says the rest:
//! the person closed it, or why it failed. So no way out of a sheet can leave
//! the agent waiting, and none but success says so.
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    sync::{Arc, Condvar, Mutex},
    time::{Duration, Instant},
};

/// How long an answer nobody came back for is kept.
const KEPT: Duration = Duration::from_secs(600);

#[derive(Clone, Debug, PartialEq)]
enum Answer {
    Done(Value),
    Declined,
    Failed(String),
}
#[derive(Default)]
struct State {
    /// What the sheet asks, in words.
    asked: String,
    /// Why it isn't on screen yet, or what goes on since.
    why: Option<String>,
    /// The person sees it: nothing else takes its place.
    shown: bool,
    /// Another was asked for before anyone saw it.
    replaced: bool,
    /// What went wrong when the person pressed.
    trouble: Option<String>,
    answer: Option<(Answer, Instant)>,
}
#[derive(Default)]
struct Slot {
    state: Mutex<State>,
    answered: Condvar,
}
impl Slot {
    fn answer(&self, answer: Answer) {
        let mut state = self.state.lock().unwrap();
        if state.answer.is_none() {
            state.answer = Some((answer, Instant::now()));
            self.answered.notify_all();
        }
    }
}

/// Dropped with the last [`Told`] of a request.
struct Last(Arc<Slot>);
impl Drop for Last {
    fn drop(&mut self) {
        let trouble = self.0.state.lock().unwrap().trouble.take();
        self.0.answer(trouble.map_or(Answer::Declined, Answer::Failed));
    }
}
/// Who hears how it went; nobody, for what the person started.
#[derive(Clone, Default)]
pub struct Told(Option<Arc<Last>>);
impl Told {
    /// An agent asked for it.
    pub fn agent(&self) -> bool {
        self.0.is_some()
    }
    fn state(&self, change: impl FnOnce(&mut State)) {
        if let Some(last) = &self.0 {
            change(&mut last.0.state.lock().unwrap());
        }
    }
    pub fn asks(&self, what: String) {
        self.state(|state| state.asked = what);
    }
    pub fn shown(&self) {
        self.state(|state| (state.shown, state.why) = (true, None));
    }
    pub fn waits(&self, why: &str) {
        self.state(|state| state.why = Some(why.to_owned()));
    }
    pub fn replaced(&self) -> bool {
        self.0.as_ref().is_some_and(|last| last.0.state.lock().unwrap().replaced)
    }
    /// It happened.
    pub fn done(&self, what: Value) {
        if let Some(last) = &self.0 {
            last.0.answer(Answer::Done(what));
        }
    }
    /// It didn't work. The sheet may stay for another try, so this is the
    /// answer only once everyone lets go.
    pub fn failed(&self, why: &str) {
        self.state(|state| state.trouble = Some(why.to_owned()));
    }
}

/// What agents wait for, one for each project.
#[derive(Default)]
pub struct Asks(Mutex<BTreeMap<String, (Value, Arc<Slot>)>>);
impl Asks {
    /// Opens the sheet for `request`, or goes on waiting for the one that is
    /// open for the same, for at most `long`.
    pub fn ask(
        &self,
        project: &str,
        request: &Value,
        long: Duration,
        open: impl FnOnce(Told),
    ) -> Result<Value, String> {
        let slot = {
            let mut asks = self.0.lock().unwrap();
            let known = asks.get(project).cloned();
            match known.filter(|(of, slot)| goes_on(of == request, slot)) {
                Some((of, slot)) if of == *request => slot,
                Some((_, slot)) => {
                    let state = slot.state.lock().unwrap();
                    let why = "The person still has this one open. Wait for their answer to it first.";
                    return Ok(json!({"status": "waiting", "asked": state.asked, "why": why}));
                }
                None => {
                    let slot = Arc::<Slot>::default();
                    asks.insert(project.to_owned(), (request.clone(), slot.clone()));
                    drop(asks);
                    open(Told(Some(Arc::new(Last(slot.clone())))));
                    slot
                }
            }
        };
        let state = slot.state.lock().unwrap();
        let (state, _) = slot.answered.wait_timeout_while(state, long, |state| state.answer.is_none()).unwrap();
        let asked = state.asked.clone();
        let Some((answer, _)) = state.answer.clone() else {
            let mut said = json!({"status": "waiting", "asked": asked});
            if let Some(why) = &state.why {
                said["why"] = json!(why);
            }
            return Ok(said);
        };
        drop(state);
        // Heard once: the same asked for again is asked again.
        let mut asks = self.0.lock().unwrap();
        if asks.get(project).is_some_and(|(_, now)| Arc::ptr_eq(now, &slot)) {
            asks.remove(project);
        }
        match answer {
            Answer::Done(what) => Ok(json!({"status": "done", "asked": asked, "result": what})),
            Answer::Declined => Ok(json!({"status": "declined", "asked": asked})),
            Answer::Failed(why) => Err(why),
        }
    }
}
/// Whether a new request has to do with one already there.
fn goes_on(same: bool, slot: &Slot) -> bool {
    let mut state = slot.state.lock().unwrap();
    match &state.answer {
        Some((_, at)) => same && at.elapsed() < KEPT,
        None if same || state.shown => true,
        None => {
            state.replaced = true;
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    const SOON: Duration = Duration::from_millis(1);

    #[test]
    fn done_declined_and_waiting() {
        let (asks, kept) = (Asks::default(), RefCell::new(None));
        let (team, open) = (json!({"do": "newWorkspace", "name": "Studio"}), |told: Told| {
            told.asks("Make “Studio”".into());
            told.waits("Not in front.");
            assert!(kept.borrow_mut().replace(told).is_none(), "one sheet");
        });
        let said = asks.ask("p", &team, SOON, open).unwrap();
        assert_eq!(said, json!({"status": "waiting", "asked": "Make “Studio”", "why": "Not in front."}));
        kept.borrow().as_ref().unwrap().shown();
        // The same again waits for the same sheet; another has to wait.
        assert_eq!(asks.ask("p", &team, SOON, open).unwrap(), json!({"status": "waiting", "asked": "Make “Studio”"}));
        let other = asks.ask("p", &json!({"do": "leaveWorkspace"}), SOON, |_| panic!("over an open sheet")).unwrap();
        assert_eq!((&other["status"], &other["asked"]), (&json!("waiting"), &json!("Make “Studio”")));
        // Another project has a window of its own.
        assert_eq!(asks.ask("q", &team, SOON, drop).unwrap()["status"], "declined");
        kept.take().unwrap().done(json!({"id": "1"}));
        let done = asks.ask("p", &team, SOON, |_| panic!("opened twice")).unwrap();
        assert_eq!((&done["status"], &done["result"]["id"]), (&json!("done"), &json!("1")));
        // Heard: from here it would be another.
        assert_eq!(asks.ask("p", &team, SOON, drop).unwrap()["status"], "declined");
    }
    #[test]
    fn what_fails_can_be_tried_again_until_the_person_leaves() {
        let asks = Asks::default();
        let request = json!({"do": "invite"});
        let failed = asks.ask("p", &request, SOON, |told| told.failed("Nobody has this handle."));
        assert_eq!(failed.unwrap_err(), "Nobody has this handle.");
        let done = asks.ask("p", &request, SOON, |told| {
            told.failed("Nobody has this handle.");
            told.done(Value::Null);
        });
        assert_eq!(done.unwrap()["status"], "done");
    }
    #[test]
    fn one_nobody_saw_gives_way() {
        let (asks, kept) = (Asks::default(), RefCell::new(None));
        let waiting = asks.ask("p", &json!(1), SOON, |told| drop(kept.replace(Some(told)))).unwrap();
        assert_eq!(waiting["status"], "waiting");
        assert_eq!(asks.ask("p", &json!(2), SOON, |told| told.done(json!(2))).unwrap()["result"], 2);
        assert!(kept.borrow().as_ref().unwrap().replaced());
    }
    #[test]
    fn a_press_while_it_waits_is_heard_at_once() {
        let asks = Asks::default();
        let done = asks.ask("p", &json!(1), Duration::from_secs(60), |told| {
            std::thread::spawn(move || told.done(json!("pressed")));
        });
        assert_eq!(done.unwrap()["result"], "pressed");
    }
}
