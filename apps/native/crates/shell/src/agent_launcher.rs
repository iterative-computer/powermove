//! Event-driven toolbar agent status. Idle never schedules animation frames.
use pm_environment::here;
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Task {
    pub id: String,
    pub title: String,
    pub step: String,
    pub started_at: u64,
    pub attention: bool,
    pub running: bool,
}
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Snapshot {
    pub tasks: Vec<Task>,
    pub panel_open: bool,
    pub revision: u64,
    pub active_thread: String,
}
impl Snapshot {
    /// The newest run and the number of other running threads.
    pub fn run_summary(&self) -> Option<(&Task, usize)> {
        let mut running = self.tasks.iter().filter(|task| task.running);
        let mut newest = running.next()?;
        let mut others = 0;
        for task in running {
            if task.started_at > newest.started_at {
                newest = task;
            }
            others += 1;
        }
        Some((newest, others))
    }
}

/// Show the launcher in a project workspace when the Agent panel is out of view.
pub(crate) fn show_agent_button(has_project: bool, panel_visible: bool) -> bool {
    has_project && !panel_visible
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tone {
    #[default]
    Idle,
    Working,
    Done,
    Attention,
}
#[derive(Clone, Debug, Default)]
pub struct Launcher {
    pub snapshot: Snapshot,
    pub unseen: bool,
    pub receiving_at: Option<u64>,
    pub done_at: Option<u64>,
    seen_attention: Vec<String>,
    initialized: bool,
}
impl Launcher {
    pub fn update(&mut self, next: Snapshot, now: u64) {
        if self.snapshot.active_thread != next.active_thread {
            self.unseen = false;
            self.done_at = None;
        } else if self.snapshot.tasks.iter().any(|old| {
            old.running
                && (next.active_thread.is_empty() || old.id == next.active_thread)
                && !next.tasks.iter().any(|t| t.id == old.id && t.running)
        }) {
            self.done_at = Some(now);
            self.unseen = !next.panel_open;
        }
        if ((next.revision != self.snapshot.revision
            && next.active_thread == self.snapshot.active_thread
            && (self.initialized || next.tasks.iter().any(|t| t.running)))
            || (self.snapshot.panel_open && !next.tasks.is_empty()))
            && !next.panel_open
        {
            self.receiving_at = Some(now);
        }
        self.seen_attention
            .retain(|id| next.tasks.iter().any(|t| t.id == *id && t.attention));
        if next.panel_open {
            for task in next.tasks.iter().filter(|t| t.attention) {
                if !self.seen_attention.contains(&task.id) {
                    self.seen_attention.push(task.id.clone());
                }
            }
            self.unseen = false;
            self.receiving_at = None;
        }
        self.initialized = true;
        self.snapshot = next;
    }
    pub fn tone(&self) -> Tone {
        if self.snapshot.tasks.iter().any(|t| t.attention) {
            Tone::Attention
        } else if self.unseen {
            Tone::Done
        } else if self.running_count() > 0 {
            Tone::Working
        } else {
            Tone::Idle
        }
    }
    pub(crate) fn toolbar_tone(&self, presence_visible: bool) -> Tone {
        if !presence_visible && self.running_count() == 0 && self.tone() == Tone::Attention {
            Tone::Attention
        } else {
            Tone::Idle
        }
    }
    #[cfg(test)]
    fn attention_unseen(&self) -> bool {
        self.snapshot
            .tasks
            .iter()
            .any(|t| t.attention && !self.seen_attention.contains(&t.id))
    }
    pub fn tooltip(&self, now: u64) -> String {
        let label = match self.tone() {
            Tone::Idle => here!("Ask the agent (⌘⇧K)", "Ask the agent (Ctrl+Shift+K)"),
            Tone::Working => "Agent is working",
            Tone::Done => "Agent finished · Unseen",
            Tone::Attention => "Agent needs your answer",
        };
        let mut s = label.to_owned();
        if let Some(t) = self.snapshot.tasks.iter().find(|t| t.running) {
            s += &format!(", running {}", elapsed(now.saturating_sub(t.started_at)));
        }
        if self.running_count() > 1 {
            s += &format!(", {} tasks running", self.running_count());
        }
        s
    }
    pub fn running_count(&self) -> usize {
        self.snapshot.tasks.iter().filter(|t| t.running).count()
    }
    pub fn popover_rows(&self, now: u64) -> Vec<(String, String, String)> {
        self.snapshot
            .tasks
            .iter()
            .filter(|t| t.running)
            .map(|t| {
                (
                    t.id.clone(),
                    if t.title.is_empty() {
                        "New thread".into()
                    } else {
                        t.title.clone()
                    },
                    format!(
                        "{} · {}",
                        if t.step.is_empty() {
                            "Working…"
                        } else {
                            &t.step
                        },
                        elapsed(now.saturating_sub(t.started_at))
                    ),
                )
            })
            .collect()
    }
}
pub fn elapsed(ms: u64) -> String {
    let s = ms / 1000;
    if s < 60 {
        format!("{s}s")
    } else {
        format!("{}m {}s", s / 60, s % 60)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn task(id: &str) -> Task {
        Task {
            id: id.into(),
            title: format!("Task {id}"),
            started_at: 1000,
            running: true,
            ..Default::default()
        }
    }

    #[test]
    fn the_agent_button_is_scoped_to_where_it_adds_a_way_in() {
        assert!(!show_agent_button(false, false), "Home or an empty window");
        assert!(!show_agent_button(false, true), "Home with an Agent popover");
        assert!(show_agent_button(true, false), "closed or hidden Agent tab");
        assert!(!show_agent_button(true, true), "visible Agent tab or popover");
    }

    #[test]
    fn pm546_launcher_stays_a_glyph_during_the_run_and_undo_window() {
        let mut launcher = Launcher::default();
        launcher.update(
            Snapshot {
                tasks: vec![task("one")],
                ..Default::default()
            },
            1_000,
        );
        assert_eq!(launcher.popover_rows(20_000).len(), 1);
        assert_eq!(launcher.toolbar_tone(true), Tone::Idle);
        assert_eq!(launcher.toolbar_tone(false), Tone::Idle);

        launcher.update(
            Snapshot {
                tasks: vec![Task {
                    attention: true,
                    ..Default::default()
                }],
                ..Default::default()
            },
            20_000,
        );
        assert_eq!(launcher.toolbar_tone(true), Tone::Idle);
        assert_eq!(launcher.toolbar_tone(false), Tone::Attention);
    }

    #[test]
    fn pm546_newest_running_task_drives_presence_even_when_another_is_selected() {
        let snapshot = Snapshot {
            active_thread: "selected".into(),
            tasks: vec![
                task("selected"),
                Task {
                    started_at: 3_000,
                    ..task("newest")
                },
                Task {
                    started_at: 4_000,
                    running: false,
                    attention: true,
                    ..task("not running")
                },
            ],
            ..Default::default()
        };
        let (newest, others) = snapshot.run_summary().unwrap();
        assert_eq!(newest.id, "newest");
        assert_eq!(others, 1);
        let launcher = Launcher {
            snapshot,
            ..Default::default()
        };
        assert_eq!(
            launcher
                .popover_rows(20_000)
                .into_iter()
                .map(|(id, _, _)| id)
                .collect::<Vec<_>>(),
            ["selected", "newest"]
        );
    }

    #[test]
    fn restored_idle_history_is_not_news() {
        let mut launcher = Launcher::default();
        launcher.update(
            Snapshot {
                revision: 50,
                ..Default::default()
            },
            1000,
        );
        assert_eq!(launcher.receiving_at, None);
    }
    #[test]
    fn running_and_multi_task() {
        let mut l = Launcher::default();
        l.update(
            Snapshot {
                tasks: vec![task("a"), task("b")],
                ..Default::default()
            },
            1000,
        );
        assert_eq!(l.tone(), Tone::Working);
        assert!(l.tooltip(81000).contains("running 1m 20s, 2 tasks running"));
    }
    #[test]
    fn done_unseen_then_seen_stops() {
        let mut l = Launcher::default();
        l.update(
            Snapshot {
                tasks: vec![task("a")],
                ..Default::default()
            },
            1000,
        );
        l.update(Snapshot::default(), 2000);
        assert_eq!(l.tone(), Tone::Done);
        assert!(l.unseen);
        l.update(
            Snapshot {
                panel_open: true,
                ..Default::default()
            },
            2200,
        );
        assert_eq!(l.tone(), Tone::Idle);
    }
    #[test]
    fn current_completion_is_news_while_background_work_continues() {
        let mut l = Launcher::default();
        l.update(
            Snapshot {
                active_thread: "a".into(),
                tasks: vec![task("a"), task("b")],
                ..Default::default()
            },
            1000,
        );
        l.update(
            Snapshot {
                active_thread: "a".into(),
                tasks: vec![task("b")],
                ..Default::default()
            },
            2000,
        );
        assert_eq!(l.tone(), Tone::Done);
        assert!(l.unseen);
        assert_eq!(l.running_count(), 1);
        assert_eq!(l.popover_rows(81000)[0].0, "b");
    }
    #[test]
    fn background_completion_keeps_current_progress_visible() {
        let mut l = Launcher::default();
        l.update(
            Snapshot {
                active_thread: "a".into(),
                tasks: vec![task("a"), task("b")],
                ..Default::default()
            },
            1000,
        );
        l.update(
            Snapshot {
                active_thread: "a".into(),
                tasks: vec![task("a")],
                ..Default::default()
            },
            2000,
        );
        assert_eq!(l.tone(), Tone::Working);
        assert!(!l.unseen);
    }
    #[test]
    fn switching_threads_does_not_invent_completion_news() {
        let mut l = Launcher::default();
        l.update(
            Snapshot {
                active_thread: "a".into(),
                tasks: vec![task("a")],
                ..Default::default()
            },
            1000,
        );
        l.update(
            Snapshot {
                active_thread: "b".into(),
                tasks: vec![task("b")],
                revision: 1,
                ..Default::default()
            },
            2000,
        );
        assert_eq!(l.tone(), Tone::Working);
        assert!(!l.unseen);
        assert_eq!(l.done_at, None);
        assert_eq!(l.receiving_at, None);
    }
    #[test]
    fn attention_pulse_stops_when_seen() {
        let mut l = Launcher::default();
        let mut t = task("a");
        t.attention = true;
        l.update(
            Snapshot {
                tasks: vec![t],
                ..Default::default()
            },
            0,
        );
        assert_eq!(l.tone(), Tone::Attention);
        let mut s = l.snapshot.clone();
        s.panel_open = true;
        l.update(s, 1000);
        let mut closed = l.snapshot.clone();
        closed.panel_open = false;
        l.update(closed, 1100);
        assert!(!l.attention_unseen());
    }
    #[test]
    fn consent_without_a_run_does_not_drive_frames() {
        let mut l = Launcher::default();
        l.update(
            Snapshot {
                tasks: vec![Task {
                    attention: true,
                    ..Default::default()
                }],
                ..Default::default()
            },
            0,
        );
        assert_eq!(l.tone(), Tone::Attention);
        assert_eq!(l.running_count(), 0);
        assert!(l.popover_rows(1000).is_empty());
    }
    #[test]
    fn popover_contents_and_receiving() {
        let mut l = Launcher::default();
        l.update(
            Snapshot {
                tasks: vec![task("a")],
                revision: 1,
                ..Default::default()
            },
            1000,
        );
        assert_eq!(
            l.popover_rows(81000),
            vec![("a".into(), "Task a".into(), "Working… · 1m 20s".into())]
        );
        assert_eq!(l.receiving_at, Some(1000));
        l.update(
            Snapshot {
                panel_open: true,
                ..Default::default()
            },
            2000,
        );
        assert_eq!(l.receiving_at, None);
    }
}
