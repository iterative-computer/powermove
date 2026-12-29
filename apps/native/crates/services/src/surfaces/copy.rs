//! Non-visual copy projections from Opus's surface specs at ce36cb6fc/78294c4c9.
//! These are strings/facts only; native hosts own controls, tokens and focus.

#[derive(Debug, Clone, Copy)]
pub enum AuthError {
    Browser,
    EmailRejected,
    EmailBlocked,
    NotOnStaging,
    Offline,
    RateLimited,
    OldClient,
    ReturnLink,
    WrongCode,
    ExpiredCode,
    CheckCode,
    InvalidHandle,
    HandleTaken,
    HandleReserved,
    SaveHandle,
}

pub fn auth_error(error: AuthError, provider: &str, handle: &str) -> String {
    match error {
        AuthError::Browser => format!("Couldn’t open {provider}. Try again."),
        // One line each in the sign-in sheet's column.
        AuthError::EmailRejected => "Couldn’t send a code to this address.".into(),
        // The registry's own words (apps/cloud, routes/auth-email.ts).
        AuthError::EmailBlocked => "We can’t email this address: an earlier email came back or was marked as spam. Sign in with Google, or write to hello@iterative.computer.".into(),
        AuthError::NotOnStaging => "This address isn’t on the staging list.".into(),
        // No answer at all: offline, or Powermove itself is down.
        AuthError::Offline => "Can’t reach Powermove. Try again in a moment.".into(),
        AuthError::RateLimited => "Too many tries. Wait a minute, then try again.".into(),
        AuthError::OldClient => "Update Powermove to sign in.".into(),
        AuthError::ReturnLink => "Couldn’t finish signing in. Try again.".into(),
        AuthError::WrongCode => "That code didn’t match. Try again.".into(),
        AuthError::ExpiredCode => "That code has expired. Send a new one.".into(),
        AuthError::CheckCode => "Couldn’t check the code. Try again.".into(),
        AuthError::InvalidHandle => {
            "Use 2 to 39 characters, starting with a letter or number.".into()
        }
        AuthError::HandleTaken => format!("@{handle} is taken. Try another."),
        AuthError::HandleReserved => format!("@{handle} is reserved. Try another."),
        AuthError::SaveHandle => "Couldn’t save your handle. Try again.".into(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Confirmation {
    pub message: String,
    pub informative: String,
    pub buttons: Vec<String>,
    pub default: usize,
    pub destructive: Option<usize>,
}

pub fn delete_account() -> Confirmation {
    Confirmation {
        message: "Delete your Powermove account?".into(),
        informative: "Any Aerolite subscription is cancelled right away. Your published extensions stay on the Store under your handle. This can’t be undone.".into(),
        buttons: vec!["Cancel".into(), "Delete Account".into()],
        default: 0,
        destructive: Some(1),
    }
}

/// Deleting the account takes along `workspaces` others are in, whose only
/// owner the person is.
pub fn delete_account_with(workspaces: &[String]) -> Confirmation {
    let one = workspaces.len() == 1;
    let names: Vec<_> = workspaces.iter().map(|name| format!("“{name}”")).collect();
    let names = match names.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
        _ => names.concat(),
    };
    Confirmation {
        message: format!("Delete {names} too?"),
        informative: format!(
            "Others are in {}, and you’re the only owner. Deleting {} removes {} projects and extensions from the cloud for everyone. To keep {}, cancel and make someone else an owner first.",
            if one { "it" } else { "them" },
            if one { "it" } else { "them" },
            if one { "its" } else { "their" },
            if one { "it" } else { "them" },
        ),
        buttons: vec![
            "Cancel".into(),
            if one { "Delete Account and Workspace" } else { "Delete Account and Workspaces" }.into(),
        ],
        default: 0,
        destructive: Some(1),
    }
}

/// Delete Account refused: Powermove Cloud couldn't cancel the Aerolite
/// subscription in Stripe (`api:billing_unavailable`), so the account stays.
pub fn delete_account_failed(error: &str) -> Option<&'static str> {
    (error == "api:billing_unavailable").then_some(
        "Your account wasn’t deleted because your Aerolite subscription couldn’t be cancelled. Try again in a few minutes.",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auth_errors_use_opus_copy() {
        assert_eq!(
            auth_error(AuthError::ExpiredCode, "", ""),
            "That code has expired. Send a new one."
        );
        assert_eq!(
            auth_error(AuthError::HandleTaken, "", "abc"),
            "@abc is taken. Try another."
        );
    }

    #[test]
    fn destructive_confirmation_defaults_match_opus() {
        let delete = delete_account();
        assert_eq!(delete.buttons[delete.default], "Cancel");
        assert!(
            delete
                .informative
                .starts_with("Any Aerolite subscription is cancelled right away."),
            "{}",
            delete.informative
        );
        assert!(
            delete_account_failed("api:billing_unavailable")
                .unwrap()
                .contains("wasn’t deleted")
        );
        assert_eq!(delete_account_failed("api:unknown"), None);
        let all = delete_account_with(&["Studio".into(), "Nord".into(), "Reels".into()]);
        assert_eq!(all.message, "Delete “Studio”, “Nord” and “Reels” too?");
        let one = delete_account_with(&["Studio".into()]);
        assert_eq!((&*one.message, &*one.buttons[one.default]), ("Delete “Studio” too?", "Cancel"));
        assert_ne!(Some(delete.default), delete.destructive);
    }
}
