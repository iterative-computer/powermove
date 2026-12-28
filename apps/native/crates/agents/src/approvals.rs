//! Run-scoped authority. No decision is persisted across a run boundary.
use crate::{Access, ApprovalMode};
use serde_json::{Value, json};
use std::collections::BTreeSet;
#[derive(Clone, Debug)]
pub struct Authority {
    pub access: Access,
    pub approval: ApprovalMode,
    computer_consent: bool,
}
impl Authority {
    pub fn new(
        access: Access,
        approval: ApprovalMode,
        fresh_computer_consent: bool,
    ) -> Result<Self, String> {
        if access == Access::Computer && !fresh_computer_consent {
            return Err("Computer access requires fresh approval for this run.".into());
        }
        Ok(Self {
            access,
            approval,
            computer_consent: fresh_computer_consent,
        })
    }
    pub fn computer_allowed(&self) -> bool {
        self.access == Access::Computer && self.computer_consent
    }
    /// Project permission requests reaching stdio still ask the user. In Auto,
    /// Claude Code's classifier may settle them before they reach this client.
    pub fn claude_asks(&self) -> bool {
        self.access == Access::Project
    }
}
#[derive(Default)]
pub struct Approvals {
    allowed_runs: BTreeSet<String>,
}
impl Approvals {
    pub fn allowed(&self, run: &str) -> bool {
        self.allowed_runs.contains(run)
    }
    pub fn decide(&mut self, run: &str, answers: &[String]) -> (bool, String) {
        let chosen: Vec<_> = answers
            .iter()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .collect();
        if chosen.contains(&"Allow for this run") {
            self.allowed_runs.insert(run.into());
        }
        if chosen.contains(&"Allow once") || chosen.contains(&"Allow for this run") {
            return (true, String::new());
        }
        let note = chosen
            .into_iter()
            .filter(|s| *s != "Deny")
            .collect::<Vec<_>>()
            .join(", ");
        (
            false,
            if note.is_empty() {
                "The user declined. Do not retry it; continue inside the sandbox or explain what they need to do themselves.".into()
            } else {
                format!("The user declined and said: {note}")
            },
        )
    }
    pub fn close(&mut self, run: &str) {
        self.allowed_runs.remove(run);
    }
}
pub fn question_card(item_id: &str, title: &str, detail: &str, reason: &str) -> Value {
    let decision = |question: String| {
        json!({"kind":"question","itemId":item_id,"transport":"reply","blocking":true,"questions":[{"id":"decision","header":"Approval needed","question":question,"options":[{"label":"Allow once","description":""},{"label":"Allow for this run","description":"Don’t ask again until this run ends"},{"label":"Deny","description":""}],"allowOther":true,"secret":false}]})
    };
    let clipped: String = detail.chars().take(2000).collect();
    let longest = clipped.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(3.max(longest + 1));
    let suffix = if detail.chars().count() > 2000 {
        "…"
    } else {
        ""
    };
    let reason = if reason.is_empty() {
        String::new()
    } else {
        format!("\n\n{}", reason.chars().take(600).collect::<String>())
    };
    // A question that says it all has no command or path to quote.
    if detail.trim().is_empty() {
        return decision(format!("{title}{reason}"));
    }
    decision(format!(
        "{title}\n\n{fence}\n{clipped}{suffix}\n{fence}{reason}"
    ))
}

/// What "Allow for this run" remembers of a question: its first line. The
/// lines after it say what this one change is.
pub fn kind(title: &str) -> &str {
    title.lines().next().unwrap_or_default()
}

#[cfg(test)]
mod card_tests {
    use super::*;

    #[test]
    fn a_question_with_nothing_to_quote_draws_no_empty_code_block() {
        let text = |title, detail, reason| {
            question_card("i", title, detail, reason)["questions"][0]["question"]
                .as_str()
                .unwrap()
                .to_owned()
        };
        assert_eq!(text("Save this?\n\nA glow", "", ""), "Save this?\n\nA glow");
        assert_eq!(text("Run this command?", "ls", ""), "Run this command?\n\n```\nls\n```");
        assert_eq!(kind("Save this?\n\nA glow"), "Save this?");
    }
}
