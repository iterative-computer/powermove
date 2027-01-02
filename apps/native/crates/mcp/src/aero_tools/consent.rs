//! What Aero asks before a change that needs the person's yes, in the words
//! of someone who doesn't know its tools.
//!
//! The first line is the question and names the kind of change: "Allow for
//! this run" covers later ones with the same first line. What this one does
//! follows after a blank line.
use pm_environment::here;
use serde_json::Value;
use std::path::Path;

const LOCAL: &str = here!("It’s saved on this Mac only. Nothing is shared online.");

/// Words the agent wrote, as plain text on one line.
fn plain(value: &Value, max: usize) -> String {
    let text = value.as_str().unwrap_or_default();
    let text: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .filter(|c| !matches!(c, '*' | '_' | '`' | '[' | ']' | '<' | '>' | '#' | '|' | '\\'))
        .collect();
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() > max {
        format!("{}…", line.chars().take(max).collect::<String>().trim_end())
    } else {
        line
    }
}

/// An extension's own name, from the draft Aero wrote.
fn name(staging: Option<&Path>, id: &Value) -> String {
    let written = staging
        .zip(id.as_str().filter(|id| !id.contains(['/', '\\']) && *id != ".."))
        .and_then(|(staging, id)| std::fs::read(staging.join(id).join("manifest.json")).ok())
        .and_then(|raw| serde_json::from_slice::<Value>(&raw).ok())
        .map(|manifest| plain(&manifest["name"], 80))
        .filter(|name| !name.is_empty());
    written.unwrap_or_else(|| {
        plain(&Value::String(id.as_str().unwrap_or_default().replace(['-', '_'], " ")), 80)
    })
}

fn join(question: &str, body: &[String]) -> String {
    let mut out = question.to_owned();
    for line in body.iter().filter(|line| !line.is_empty()) {
        out.push_str("\n\n");
        out.push_str(line);
    }
    out
}

/// The question for `tool`'s `op`. `staging` holds the extensions Aero is
/// writing.
pub(super) fn question(tool: &str, op: &str, args: &Value, staging: Option<&Path>) -> String {
    let named = |key: &str| {
        let name = name(staging, &args[key]);
        if name.is_empty() { name } else { format!("**{name}**") }
    };
    match (tool, op) {
        ("extension", "publish" | "remove") => {
            let changes = args["extensions"].as_array().map_or(&[][..], Vec::as_slice);
            let removed = |change: &&Value| change["action"] == "removed";
            let mut body: Vec<String> = changes
                .iter()
                .map(|change| {
                    let summary = plain(&change["summary"], 240);
                    let name = name(staging, &change["id"]);
                    let name = if removed(&change) && !changes.iter().all(|c| removed(&c)) {
                        format!("Remove {name}")
                    } else {
                        name
                    };
                    if summary.is_empty() {
                        format!("**{name}**")
                    } else {
                        format!("**{name}**: {summary}")
                    }
                })
                .collect();
            if op == "remove" || (!changes.is_empty() && changes.iter().all(|c| removed(&c))) {
                return join("Remove this from Powermove?", &body);
            }
            body.push(LOCAL.into());
            // A removal never rides on a yes given for saving.
            let question = if changes.iter().any(|c| removed(&c)) {
                "Save and remove these in Powermove?"
            } else {
                "Save this to Powermove?"
            };
            join(question, &body)
        }
        ("extension", "store_install") => {
            let (slug, handle) = (plain(&args["slug"], 80), plain(&args["handle"], 80));
            let from = if slug.is_empty() {
                slug
            } else if handle.is_empty() {
                format!("**{slug}**")
            } else {
                format!("**{slug}** by {}", handle.trim_start_matches('@'))
            };
            join("Install this from the Store?", &[from])
        }
        ("extension", "store_update") => join("Update this from the Store?", &[named("localId")]),
        ("extension", "store_uninstall") => join("Uninstall this?", &[named("localId")]),
        ("extension", "store_publish_prepare") => join(
            "Check whether this is ready for the Store?",
            &[named("localId"), "Nothing is uploaded yet.".into()],
        ),
        ("extension", "store_publish") => join(
            "Publish this on the Store for everyone?",
            &[named("localId"), "Anyone will be able to find and install it.".into()],
        ),
        ("panel", "begin" | "build") => {
            let title = plain(&args["title"], 80);
            let title = if title.is_empty() { title } else { format!("**{title}**") };
            join("Let Aero build a panel for you?", &[title])
        }
        ("panel", "interact" | "pointer") => join(
            "Let Aero click and type in your panels?",
            &["Only inside Powermove. What it changes can be undone.".into()],
        ),
        ("panel", "set_layout") => {
            let layout = plain(&args["name"], 80);
            let body = if layout.is_empty() {
                String::new()
            } else {
                format!("Adds a layout called **{layout}** and opens it. Your others stay.")
            };
            join("Let Aero arrange your panels?", &[body])
        }
        ("project", "push") => "Push this project to everyone it’s shared with?".into(),
        ("project", "library") => "Sync your Library now?".into(),
        ("undo", "extension") => join(
            "Undo something Aero saved to Powermove?",
            &["It goes back to how it was before that change.".into()],
        ),
        _ => "Let Aero make this change?".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn asks(tool: &str, op: &str) -> bool {
        pm_agents::aero::permission(pm_agents::Access::Project, tool, op)
            == pm_agents::aero::Permission::Approve
    }

    /// Everything that needs a yes has a question of its own, without the
    /// tool's name in it ("Allow Aero to extension publish?").
    #[test]
    fn every_change_that_needs_a_yes_is_asked_in_plain_words() {
        let asked: Vec<_> = super::super::ROUTES
            .iter()
            .filter(|(tool, op, _)| asks(tool, op))
            .chain([&("undo", "extension", "")])
            .collect();
        assert!(asked.len() >= 12, "{asked:?}");
        for (tool, op, _) in asked {
            let text = question(tool, op, &json!({}), None);
            assert!(text.ends_with(['?', '.']) && !text.contains("****"), "{tool} {op}: {text}");
            assert_ne!(text, question("", "", &json!({}), None), "{tool} {op} has no words");
            let lower = text.to_lowercase();
            for jargon in ["extension", "set_layout", "store_", "pointer", "staged"] {
                assert!(!lower.contains(jargon), "{tool} {op}: {text}");
            }
        }
    }

    #[test]
    fn saving_what_aero_made_names_it_and_says_it_stays_here() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("glow-pass")).unwrap();
        std::fs::write(dir.path().join("glow-pass/manifest.json"), r#"{"name":"Soft Screen"}"#)
            .unwrap();
        let change = |id: &str, action: &str, summary: &str| json!({"id":id,"action":action,"summary":summary});
        let ask = |changes: Value| {
            question("extension", "publish", &json!({"extensions":changes}), Some(dir.path()))
        };
        assert_eq!(
            ask(json!([change("glow-pass", "created", "Adds a soft\n\n# glow")])),
            format!("Save this to Powermove?\n\n**Soft Screen**: Adds a soft glow\n\n{LOCAL}")
        );
        // The draft can't be read: its id stands in.
        assert!(ask(json!([change("light-leak", "updated", "")])).contains("**light leak**"));
        assert!(ask(json!([change("../glow-pass", "updated", "")])).starts_with("Save this"));
        // The first line is what "Allow for this run" remembers: saving
        // never covers a removal.
        let first = |text: String| text.lines().next().unwrap().to_owned();
        let saves = first(ask(json!([change("a", "created", "x")])));
        let removes = first(ask(json!([change("a", "removed", "x")])));
        let both = first(ask(json!([change("a", "created", "x"), change("b", "removed", "y")])));
        assert!(saves != removes && saves != both && removes != both);
        // Sharing online never reads like saving.
        assert_ne!(first(question("extension", "store_publish", &json!({"localId":"a"}), None)), saves);
    }
}
