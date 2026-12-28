//! A script that runs while it is still being written. The writer hands in
//! the text so far; the script's thread runs each statement once it is whole
//! and type-checks. When the finished script arrives it is adopted (only the
//! rest runs) or dropped (the run ends as a stopped one, for its host to
//! take back).
use crate::checker::Diagnostic;
use std::{
    sync::{
        Arc, Condvar, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

/// Type-checks the script's text so far.
pub type LiveCheck = Box<dyn Fn(&str) -> Result<Vec<Diagnostic>, String> + Send + Sync>;

/// When a script's time is up. A live one's clock starts at its adoption.
/// It stands still while the person is asked something ([`Clock::hold`]).
#[derive(Debug)]
pub struct Clock(Mutex<Time>);
#[derive(Debug)]
struct Time {
    deadline: Instant,
    held: Option<Instant>,
}
impl Clock {
    pub fn new(wall: Duration) -> Arc<Self> {
        Arc::new(Self(Mutex::new(Time { deadline: Instant::now() + wall, held: None })))
    }
    /// Starts it again: `wall` from now.
    pub(crate) fn restart(&self, wall: Duration) {
        let mut time = self.0.lock().unwrap();
        time.deadline = Instant::now() + wall;
        time.held = time.held.map(|_| Instant::now());
    }
    pub fn deadline(&self) -> Instant {
        let time = self.0.lock().unwrap();
        time.deadline + time.held.map_or(Duration::ZERO, |since| since.elapsed())
    }
    /// Runs `wait` without any of the script's time passing.
    pub fn hold<T>(&self, wait: impl FnOnce() -> T) -> T {
        struct Held<'a>(&'a Clock);
        impl Drop for Held<'_> {
            fn drop(&mut self) {
                let mut time = self.0.0.lock().unwrap();
                if let Some(since) = time.held.take() {
                    time.deadline += since.elapsed();
                }
            }
        }
        self.0.lock().unwrap().held.get_or_insert_with(Instant::now);
        let _held = Held(self);
        wait()
    }
}
/// The longest a script may stay unfinished before it is given up.
const WRITING: Duration = Duration::from_secs(30 * 60);
/// How often a waiting script looks at whether it was stopped.
const LOOK: Duration = Duration::from_millis(20);

#[derive(Clone, Copy, PartialEq)]
enum Phase {
    /// The model is still writing it.
    Writing,
    /// The finished script arrived and is being checked: nothing new starts.
    Arrived,
    Adopted,
    Dropped,
}
struct Text {
    text: String,
    /// How much of the text has run (or is running).
    ran: usize,
    phase: Phase,
}
pub struct Live {
    text: Mutex<Text>,
    changed: Condvar,
    check: OnceLock<LiveCheck>,
    pub(crate) clock: Arc<Clock>,
}
/// What the script's thread does next.
pub(crate) enum Step {
    /// The text grew.
    More(String),
    /// The whole script is here: run it from `ran`.
    Rest { text: String, ran: usize },
    Ended,
}
impl Default for Live {
    fn default() -> Self {
        Self {
            text: Mutex::new(Text { text: String::new(), ran: 0, phase: Phase::Writing }),
            changed: Condvar::new(),
            check: OnceLock::new(),
            clock: Clock::new(WRITING),
        }
    }
}
impl Live {
    /// The script's text so far.
    pub fn write(&self, text: &str) {
        let mut held = self.text.lock().unwrap();
        if held.phase == Phase::Writing && text.len() > held.text.len() {
            text.clone_into(&mut held.text);
            self.changed.notify_all();
        }
    }
    /// The check its statements must pass; set before it runs.
    pub fn set_check(&self, check: LiveCheck) {
        let _ = self.check.set(check);
    }
    /// The finished script arrived. True when it continues what already ran
    /// and passes the check; it is then finished with [`Self::adopt`].
    /// Otherwise the run is dropped.
    pub fn arrived(&self, source: &str) -> bool {
        {
            let mut held = self.text.lock().unwrap();
            if held.phase != Phase::Writing
                || held.ran == 0
                || !source.starts_with(&held.text[..held.ran])
            {
                drop(held);
                self.drop_run();
                return false;
            }
            held.phase = Phase::Arrived;
        }
        let clean = self
            .check
            .get()
            .is_some_and(|check| check(source).is_ok_and(|found| found.is_empty()));
        if !clean {
            self.drop_run();
        }
        clean
    }
    /// Runs the rest of the finished script, within `wall` from now.
    pub fn adopt(&self, source: &str, wall: Duration) -> bool {
        let mut held = self.text.lock().unwrap();
        if held.phase != Phase::Arrived {
            return false;
        }
        self.clock.restart(wall);
        source.clone_into(&mut held.text);
        held.phase = Phase::Adopted;
        self.changed.notify_all();
        true
    }
    /// Ends the run: what it did is taken back.
    pub fn drop_run(&self) {
        let mut held = self.text.lock().unwrap();
        if held.phase != Phase::Adopted {
            held.phase = Phase::Dropped;
            self.changed.notify_all();
        }
    }
    pub fn dropped(&self) -> bool {
        self.text.lock().unwrap().phase == Phase::Dropped
    }
    /// The clock its time is counted on.
    pub fn clock(&self) -> Arc<Clock> {
        self.clock.clone()
    }
    /// When an adopted script's time is up.
    pub fn deadline(&self) -> Option<Instant> {
        (self.text.lock().unwrap().phase == Phase::Adopted).then(|| self.clock.deadline())
    }
    /// Waits for the finished script: true once it is adopted, false when
    /// the run ended (`stop` is polled).
    pub fn wait_adopted(&self, stop: &dyn Fn() -> bool) -> bool {
        while !stop() {
            let held = self.text.lock().unwrap();
            match held.phase {
                Phase::Adopted => return true,
                Phase::Dropped => return false,
                Phase::Writing | Phase::Arrived => {
                    drop(self.changed.wait_timeout(held, LOOK).unwrap());
                }
            }
        }
        false
    }
    /// Waits until the text is longer than `seen` bytes, or finished.
    pub(crate) fn next(&self, seen: usize, stopped: &AtomicBool) -> Step {
        let mut held = self.text.lock().unwrap();
        loop {
            if stopped.load(Ordering::Acquire) {
                return Step::Ended;
            }
            match held.phase {
                Phase::Writing if held.text.len() > seen => return Step::More(held.text.clone()),
                Phase::Adopted => {
                    return Step::Rest { text: held.text.clone(), ran: held.ran };
                }
                Phase::Dropped => return Step::Ended,
                Phase::Writing | Phase::Arrived => {}
            }
            held = self.changed.wait_timeout(held, LOOK).unwrap().0;
        }
    }
    /// Takes the text up to `end` to run now, unless the finished script
    /// arrived meanwhile.
    pub(crate) fn take(&self, end: usize) -> bool {
        let mut held = self.text.lock().unwrap();
        let writing = held.phase == Phase::Writing;
        if writing {
            held.ran = end;
        }
        writing
    }
    /// Where the statements that can run now end, from `ran`.
    pub(crate) fn ready(&self, text: &str, ran: usize) -> Ready {
        let mut ends = statement_ends(text, ran);
        while let Some(&end) = ends.last() {
            let Some(Ok(found)) = self.check.get().map(|check| check(&text[..end])) else {
                return Ready::Never;
            };
            let Some(first) = found.iter().map(|d| d.line).min() else {
                return Ready::To(end);
            };
            if found.iter().any(|d| !UNDECLARED.contains(&d.code)) {
                return Ready::Never;
            }
            // A name declared further on: what comes before it can run.
            ends.pop();
            ends.retain(|&end| line_at(text, end) < first);
        }
        Ready::NotYet
    }
}
pub(crate) enum Ready {
    To(usize),
    NotYet,
    /// The script will not pass its check: nothing more of it runs early.
    Never,
}
/// "Cannot find name", in the checker's variants: a function or constant
/// the rest of the script may still declare.
const UNDECLARED: [u32; 4] = [2304, 2503, 2552, 18004];

fn line_at(text: &str, end: usize) -> u32 {
    1 + text[..end].bytes().filter(|&b| b == b'\n').count() as u32
}

const HEAD: &str = "async function __main() {";

/// Where the whole statements of a script's top level end in `text`, from
/// `from` (itself a statement's end). The last statement counts only when
/// nothing written after it could still belong to it.
fn statement_ends(text: &str, from: usize) -> Vec<usize> {
    let rest = &text[from..];
    for cut in crate::compiler::top_level_cuts(rest).into_iter().rev().take(8) {
        let body = &rest[..cut];
        if let Some(ends) = parsed_ends(body) {
            return ends.into_iter().map(|end| from + end).collect();
        }
    }
    vec![]
}
fn parsed_ends(body: &str) -> Option<Vec<usize>> {
    use oxc_ast::ast::Statement;
    use oxc_span::GetSpan;
    let wrapped = format!("{HEAD}{body}\n}}");
    crate::compiler::parse("script.ts", &wrapped, || {
        let allocator = oxc_allocator::Allocator::default();
        let parsed =
            oxc_parser::Parser::new(&allocator, &wrapped, oxc_span::SourceType::ts()).parse();
        let refused = || crate::Error::JavaScript(String::new());
        if !parsed.diagnostics.is_empty() {
            return Err(refused());
        }
        let [Statement::FunctionDeclaration(main)] = parsed.program.body.as_slice() else {
            return Err(refused());
        };
        let statements = &main.body.as_ref().ok_or_else(refused)?.statements;
        let mut ends: Vec<usize> = statements
            .iter()
            .map(|s| s.span().end as usize - HEAD.len())
            .collect();
        if let Some(last) = statements.last()
            && !finished(last, &wrapped)
        {
            ends.pop();
        }
        Ok(ends)
    })
    .ok()
}
/// Whether text after `statement` can no longer be part of it.
fn finished(statement: &oxc_ast::ast::Statement, source: &str) -> bool {
    use oxc_ast::ast::Statement as S;
    use oxc_span::GetSpan;
    match statement {
        S::BlockStatement(_) | S::ClassDeclaration(_) => true,
        // Without a body it is an overload of the next one.
        S::FunctionDeclaration(s) => s.body.is_some(),
        S::ForStatement(s) => finished(&s.body, source),
        S::ForInStatement(s) => finished(&s.body, source),
        S::ForOfStatement(s) => finished(&s.body, source),
        S::WhileStatement(s) => finished(&s.body, source),
        S::TryStatement(s) => s.finalizer.is_some(),
        // An `else` may follow.
        S::IfStatement(s) => s.alternate.as_ref().is_some_and(|other| finished(other, source)),
        S::LabeledStatement(_) | S::SwitchStatement(_) => false,
        S::TSInterfaceDeclaration(_) | S::TSEnumDeclaration(_) => true,
        _ => source[..statement.span().end as usize].ends_with(';'),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn whole(text: &str) -> Vec<&str> {
        let mut from = 0;
        statement_ends(text, 0)
            .into_iter()
            .map(|end| {
                let part = text[from..end].trim();
                from = end;
                part
            })
            .collect()
    }

    #[test]
    fn only_whole_statements_are_cut_off_a_growing_script() {
        assert_eq!(whole("const a = 1"), Vec::<&str>::new());
        assert_eq!(whole("const a = 1;"), ["const a = 1;"]);
        // Without a semicolon a statement ends where the next one starts.
        assert_eq!(whole("const a = pm.x()\n"), Vec::<&str>::new());
        assert_eq!(whole("const a = pm.x()\n  .y()\nconst b = 2\n"), ["const a = pm.x()\n  .y()"]);
        assert_eq!(whole("const a = { b: 1, c: [2, 3"), Vec::<&str>::new());
        assert_eq!(whole("a(`x;${b}`);\nc('it;"), ["a(`x;${b}`);"]);
        // An else, a catch's finally: the statement may go on.
        assert_eq!(whole("if (a) { b(); }\n"), Vec::<&str>::new());
        assert_eq!(whole("if (a) { b(); } else { c(); }\n"), ["if (a) { b(); } else { c(); }"]);
        assert_eq!(whole("try { a(); } catch { b(); }\n"), Vec::<&str>::new());
        assert_eq!(
            whole("for (const x of [1, 2]) { await pm.y(x); }\nfoo("),
            ["for (const x of [1, 2]) { await pm.y(x); }"]
        );
        assert_eq!(whole("function f() { return 1; }\nf"), ["function f() { return 1; }"]);
        assert_eq!(whole("type A = { b: number };\n// so; far\nlet"), ["type A = { b: number };"]);
        assert_eq!(whole("return 1;"), ["return 1;"]);
    }

    #[test]
    fn every_prefix_of_a_script_cuts_where_the_whole_script_does() {
        let source = "const W = 1920, H = 1080;\nconst mk = (n: number) => { return { n }; }\nfor (let i = 0; i < 3; i++) {\n  mk(i);\n}\nif (W > 3) mk(1)\nelse mk(2)\nconst t = `a;${mk(1)}\n}`\nlet s = 'x;y' /* ; } */\ndo { s += 'q' } while (s.length < 9)\nreturn { s, t }\n";
        let all = parsed_ends(source).unwrap();
        for at in (0..source.len()).filter(|&at| source.is_char_boundary(at)) {
            for end in statement_ends(&source[..at], 0) {
                assert!(all.contains(&end), "{:?}", &source[..end]);
            }
        }
    }

    use crate::{ScriptApi, ScriptFailure, ScriptLimits, ScriptRun};
    use std::sync::atomic::AtomicUsize;

    /// Feeds `parts` to a live run, each once the calls made so far are
    /// `done`, then ends it with `end`; its calls and its outcome.
    fn written(
        parts: &[(&str, usize)],
        end: impl FnOnce(&Live, &str) + Send,
    ) -> (Vec<String>, ScriptRun) {
        let live = Arc::new(Live::default());
        let stop: Option<crate::StopCheck> = None;
        live.set_check(Box::new(move |text| {
            let wrapped = format!("{HEAD}{text}\n}}");
            let declared = "declare function add(name: string): number; declare function text(...a: unknown[]): void;";
            crate::type_check_with(declared, &wrapped, Duration::from_secs(60), stop.clone())
        }));
        let api = ScriptApi {
            library: "globalThis.add = (n) => JSON.parse(__call('add', JSON.stringify(n)));".into(),
            tools: vec!["add".into()],
        };
        let made = AtomicUsize::new(0);
        let mut calls = vec![];
        let run = std::thread::scope(|scope| {
            scope.spawn(|| {
                let mut text = String::new();
                for (part, done) in parts {
                    text.push_str(part);
                    live.write(&text);
                    let from = Instant::now();
                    while made.load(Ordering::Acquire) < *done {
                        assert!(from.elapsed() < Duration::from_secs(90), "{text}");
                        std::thread::sleep(Duration::from_millis(2));
                    }
                }
                end(&live, &text);
            });
            let mut call = |_: &str, args: serde_json::Value| {
                calls.push(args.as_str().unwrap().to_owned());
                made.fetch_add(1, Ordering::AcqRel);
                Ok(serde_json::json!(calls.len()))
            };
            crate::run_live(live.clone(), &api, &ScriptLimits::default(), &mut call, None, None)
        });
        (calls, run)
    }
    fn adopt(live: &Live, source: &str) {
        assert!(live.arrived(source));
        assert!(live.adopt(source, Duration::from_secs(60)));
    }

    #[test]
    fn statements_run_as_they_are_written_in_one_scope() {
        let (calls, run) = written(
            &[
                ("const a = add('one');\nlet n = 0", 1),
                (";\nconst later = () => use(a);\nadd('two');", 1),
                ("\nfunction use(x: number) { n += x; return n; }\nclass K { static v = 5 }\n", 2),
                ("for (const x of ['three', 'four']) { add(await x); }\nadd('fi", 4),
            ],
            |live, text| adopt(live, &format!("{text}ve');\nlater();\ntext('n', n);\nreturn {{ n, k: K.v }};")),
        );
        assert_eq!(run.failure, None);
        assert_eq!(calls, ["one", "two", "three", "four", "five"]);
        assert_eq!(run.value.as_deref(), Some(r#"{"n":1,"k":5}"#));
        assert_eq!(run.logs, ["n 1"]);
        assert_eq!(run.trace.len(), 5);
    }

    #[test]
    fn a_returned_script_waits_for_its_adoption() {
        let (calls, run) = written(&[("add('one');\nif (true) { return { ok: 1 }; }\n", 1)], |live, text| {
            adopt(live, &format!("{text}add('never');"));
        });
        assert_eq!((calls.len(), run.failure), (1, None));
        assert_eq!(run.value.as_deref(), Some(r#"{"ok":1}"#));
    }

    #[test]
    fn an_error_names_the_authors_line() {
        let (_, run) = written(&[("add('one');\nadd('two');\n", 2)], |live, text| {
            adopt(live, &format!("{text}\nconst o = JSON.parse('null');\no.x;"));
        });
        assert!(
            matches!(run.failure, Some(ScriptFailure::Threw { line: Some(5), .. })),
            "{:?}",
            run.failure
        );
    }

    #[test]
    fn a_script_that_changed_or_fails_its_check_is_dropped() {
        for finished in ["add('other');", "add('one');\nadd(2);"] {
            let (calls, run) = written(&[("add('one');", 1)], |live, _| {
                assert!(!live.arrived(finished));
                assert!(!live.adopt(finished, Duration::from_secs(1)));
            });
            assert_eq!((calls.len(), run.failure), (1, Some(ScriptFailure::Stopped)));
        }
        // A statement that will never pass its check runs nothing after it.
        let (calls, run) = written(
            &[("add('one');", 1), ("\nadd(2);\nadd('three');\n", 1)],
            |live, _| {
                std::thread::sleep(Duration::from_millis(300));
                live.drop_run();
            },
        );
        assert_eq!((calls.len(), run.failure), (1, Some(ScriptFailure::Stopped)));
    }

    #[test]
    fn dropping_a_run_stops_the_statement_it_is_in() {
        let (_, run) = written(&[("add('one');\nwhile (true) {}\n", 1)], |live, _| {
            std::thread::sleep(Duration::from_millis(200));
            live.drop_run();
        });
        assert_eq!(run.failure, Some(ScriptFailure::Stopped));
    }
}
