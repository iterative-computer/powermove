//! Recovery choices belong to the explicit open that produced them. MCP never
//! accepts or discards interrupted work just because another client connected.
use crate::{Error, Result};
use pm_kernel::journal::LostWork;
use pm_kernel::session::{RecoveryDecision, RecoveryResult};
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// One line for the agent: what an unclean stop left and what each choice does.
fn summary(kind: &str, work: &LostWork) -> String {
    let changes = match work.changes {
        1 => "1 change".to_owned(),
        n => format!("{n} changes"),
    };
    let when = match (work.from, work.until) {
        (Some(from), Some(until)) => format!(" made {} to {}", utc(from), utc(until)),
        (_, Some(until)) => format!(" last made {}", utc(until)),
        _ => String::new(),
    };
    let last = match work.steps.as_slice() {
        [] => String::new(),
        steps => format!(" (last steps: {})", steps.join(", ")),
    };
    let choices = if kind == "from_other_file" {
        "recover keeps them; discard leaves them with their original file"
    } else {
        "recover reopens with them; open_as_copy puts them in a new project; discard drops them"
    };
    format!(
        "The project was not closed cleanly (its host stopped). Its journal holds {changes}{when}{last} that were never saved: {choices}."
    )
}

/// Seconds since the epoch as UTC ISO 8601.
pub fn utc(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rest = secs % 86_400;
    // Civil date from days since 1970-01-01 (proleptic Gregorian).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rest / 3600,
        rest / 60 % 60,
        rest % 60
    )
}

#[derive(Default)]
pub(crate) struct PendingOpens(BTreeMap<String, Value>);
impl PendingOpens {
    /// `work`: what the interrupted session holds ([`pm_kernel::journal::pending_work`]),
    /// so the offer says what Recover brings back and from when.
    pub fn required(
        &mut self,
        project: &str,
        ticket: String,
        recovery: RecoveryResult,
        work: Option<LostWork>,
    ) -> Value {
        self.0.retain(|_, v| v["projectId"] != project);
        let mut lost = None;
        let (kind, truncated, reason, source_name) = match recovery {
            RecoveryResult::Recovered { truncated } => ("recoverable", truncated, None, None),
            RecoveryResult::OfferCopy { truncated, .. } => ("copy", truncated, None, None),
            RecoveryResult::Unrecoverable { reason, lost: work } => {
                lost = Some(json!({"changes": work.changes, "steps": work.steps,
                    "from": work.from, "until": work.until}));
                ("unrecoverable", false, Some(reason), None)
            }
            RecoveryResult::FromOtherFile { name, truncated } => (
                "from_other_file",
                truncated,
                Some("Declining leaves the unsaved changes with their original file.".into()),
                Some(name),
            ),
            RecoveryResult::None => ("none", false, None, None),
        };
        let choices = match kind {
            "unrecoverable" => json!(["open_saved_version"]),
            // Match the native Recover / Leave Them prompt. This work may
            // belong to a different file, so neither a copy nor destruction
            // is offered; the kernel leaves its journal untouched on decline.
            "from_other_file" => json!(["recover", "discard"]),
            _ => json!(["recover", "open_as_copy", "discard"]),
        };
        let mut value = json!({"projectId":project,"recoveryRequired":true,"ticket":ticket,
            "recovery":{"kind":kind,"truncated":truncated,"reason":reason,"choices":choices}});
        if let Some(name) = source_name {
            value["recovery"]["sourceName"] = json!(name);
        }
        if let Some(lost) = lost {
            value["recovery"]["lost"] = lost;
        } else if let Some(work) = work.filter(|w| w.changes > 0 || !w.steps.is_empty()) {
            value["recovery"]["work"] = json!({"changes": work.changes, "steps": work.steps,
                "from": work.from.map(utc), "until": work.until.map(utc)});
            value["recovery"]["summary"] = json!(summary(kind, &work));
        }
        self.0.insert(ticket, value.clone());
        value
    }
    /// `choice` with the ticket of this project's pending offer, when there is
    /// one: an agent may name only the decision. `None`: no offer is pending
    /// here (it expired, or another host made it), so open the project again.
    pub fn resolve(&self, project: &str, choice: &Value) -> Option<Value> {
        let ticket = match choice["ticket"].as_str() {
            Some(ticket) => self.0.get(ticket).filter(|v| v["projectId"] == project)?,
            None => self.0.values().find(|v| v["projectId"] == project)?,
        }["ticket"]
            .clone();
        let mut choice = choice.clone();
        choice["ticket"] = ticket;
        Some(choice)
    }
    pub fn list(&self) -> Value {
        json!(self.0.values().collect::<Vec<_>>())
    }
    pub fn take(&mut self, project: &str, choice: &Value) -> Result<(String, RecoveryDecision)> {
        let ticket = choice["ticket"]
            .as_str()
            .ok_or_else(|| Error::invalid("Recovery ticket is required"))?;
        let pending = self
            .0
            .get(ticket)
            .filter(|v| v["projectId"] == project)
            .ok_or_else(|| {
                Error::invalid(
                    "Recovery choice expired or belongs to another project; open the project again",
                )
            })?;
        let name = choice["decision"].as_str().unwrap_or("");
        if !pending["recovery"]["choices"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == name)
        {
            return Err(Error::invalid(
                "This recovery decision is not available; use one of the returned choices",
            ));
        }
        let decision = match name {
            "recover" => RecoveryDecision::Recover,
            "open_as_copy" => RecoveryDecision::OpenAsCopy,
            "discard" => RecoveryDecision::Discard,
            "open_saved_version" => RecoveryDecision::OpenSavedVersion,
            _ => unreachable!(),
        };
        self.0.remove(ticket);
        Ok((ticket.into(), decision))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_decision_without_a_ticket_takes_the_projects_pending_offer() {
        let mut pending = PendingOpens::default();
        let offer = pending.required(
            "P1",
            "t1".into(),
            RecoveryResult::Recovered { truncated: false },
            None,
        );
        let choice = pending
            .resolve("P1", &json!({"decision":"recover"}))
            .unwrap();
        assert_eq!(choice["ticket"], offer["ticket"]);
        // A stale ticket, or another project's, is no offer here.
        assert!(
            pending
                .resolve("P1", &json!({"ticket":"old","decision":"recover"}))
                .is_none()
        );
        assert!(
            pending
                .resolve("P2", &json!({"decision":"recover"}))
                .is_none()
        );
        assert_eq!(
            pending.take("P1", &choice).unwrap(),
            ("t1".into(), RecoveryDecision::Recover)
        );
        assert!(
            pending
                .resolve("P1", &json!({"decision":"recover"}))
                .is_none()
        );
    }

    #[test]
    fn a_recoverable_offer_says_what_it_holds_and_from_when() {
        let mut pending = PendingOpens::default();
        let work = LostWork {
            changes: 3,
            steps: vec!["Agent · Tighten".into(), "Agent · Captions".into()],
            from: Some(1_796_283_461),
            until: Some(1_796_283_762),
        };
        let offer = pending.required(
            "P1",
            "t".into(),
            RecoveryResult::Recovered { truncated: false },
            Some(work),
        );
        let r = &offer["recovery"];
        assert_eq!(r["work"]["changes"], 3);
        assert_eq!(r["work"]["from"], "2026-12-03T07:37:41Z");
        assert_eq!(r["work"]["until"], "2026-12-03T07:42:42Z");
        let summary = r["summary"].as_str().unwrap();
        assert!(summary.contains("3 changes made 2026-12-03T07:37:41Z to 2026-12-03T07:42:42Z"));
        assert!(summary.contains("Agent · Captions") && summary.contains("open_as_copy"));
        // Nothing recorded: no claim about work.
        let empty = pending.required(
            "P2",
            "u".into(),
            RecoveryResult::Recovered { truncated: false },
            Some(LostWork::default()),
        );
        assert!(empty["recovery"].get("summary").is_none());
        assert_eq!(utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(utc(951_782_400), "2000-02-29T00:00:00Z");
    }

    #[test]
    fn another_files_recovery_keeps_its_name_and_offers_only_recover_or_leave() {
        let mut pending = PendingOpens::default();
        let offer = pending.required(
            "restored",
            "ticket".into(),
            RecoveryResult::FromOtherFile {
                name: "original.pmv".into(),
                truncated: true,
            },
            None,
        );
        assert_eq!(offer["recovery"]["kind"], "from_other_file");
        assert_eq!(offer["recovery"]["sourceName"], "original.pmv");
        assert_eq!(offer["recovery"]["truncated"], true);
        assert_eq!(offer["recovery"]["choices"], json!(["recover", "discard"]));
        for decision in ["open_as_copy", "open_saved_version"] {
            assert!(
                pending
                    .take("restored", &json!({"ticket":"ticket","decision":decision}))
                    .is_err()
            );
        }
        assert_eq!(
            pending
                .take("restored", &json!({"ticket":"ticket","decision":"discard"}))
                .unwrap(),
            ("ticket".into(), RecoveryDecision::Discard),
        );
        assert_eq!(pending.list(), json!([]));
    }
}
