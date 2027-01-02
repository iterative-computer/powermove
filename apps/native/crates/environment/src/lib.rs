//! Which Powermove this build is: the app everyone has, or Powermove Staging,
//! which the people who make it use against a cloud of its own.
//!
//! Decided when it is compiled (the `staging` feature), never while it runs,
//! and said here only: every name, address and folder the two must not share
//! comes from this file, and a build holds one environment's and not the
//! other's (`packaging/package.py environment` reads the finished bundle).

mod curl;
pub use curl::{MissingCurl, curl};

#[cfg(target_os = "linux")]
mod landlock;
#[cfg(target_os = "linux")]
pub use landlock::Landlock;

mod folders;
pub mod words;
pub use folders::{Folders, folders, folders_in};

/// The same file manager action in menus, notifications and document alerts.
pub const SHOW_IN_FOLDER: &str = if cfg!(target_os = "macos") {
    "Show in Finder"
} else {
    "Show in Folder"
};

pub const CHECK_PERMISSIONS: &str = if cfg!(target_os = "macos") {
    "Check its sharing and permissions in Finder."
} else {
    "Check the file’s permissions in your file manager."
};

#[cfg(not(feature = "staging"))]
mod this {
    pub const NAME: &str = "Powermove";
    /// The shipped app's identity since V1.
    pub const BUNDLE_ID: &str = "com.zellzoi.powermove";
    /// Named for the first native beta, and kept.
    pub const PROFILE_FOLDER: &str = super::PRODUCTION_PROFILE;
    pub const ORIGIN: &str = "https://cloud.trypowermove.com";
    pub const HANDLE_MAIL_DOMAIN: &str = "users.trypowermove.com";
    pub const URL_SCHEME: &str = "powermove";
    pub const MCP_NAME: &str = "powermove";
    /// What a project file shared from this app calls its cloud.
    pub const CLOUD: &str = super::PRODUCTION_CLOUD;
    /// The profile's folder of projects' histories, which say where in the
    /// cloud each is. A profile copied to the other app has none it reads.
    pub const PROJECT_HISTORY: &str = "project-history";
    /// The packager names the feed, and the bundle's signature holds it.
    pub fn may_update_from(_feed: &str) -> bool {
        true
    }
}

#[cfg(feature = "staging")]
mod this {
    pub const NAME: &str = "Powermove Staging";
    pub const BUNDLE_ID: &str = "com.powermove.staging";
    pub const PROFILE_FOLDER: &str = BUNDLE_ID;
    /// Given when it is built and nowhere in this repository. A build that
    /// wasn't given one reaches nothing, and the packager refuses it.
    pub const ORIGIN: &str = match option_env!("PM_STAGING_ORIGIN") {
        Some(origin) => origin,
        None => "https://powermove-staging.invalid",
    };
    pub const HANDLE_MAIL_DOMAIN: &str = "users.powermove-staging.invalid";
    pub const URL_SCHEME: &str = "powermove-staging";
    pub const MCP_NAME: &str = "powermove-staging";
    pub const CLOUD: &str = "staging";
    pub const PROJECT_HISTORY: &str = "project-history-staging";
    /// Only its own cloud's: the key below is shown with every request.
    pub fn may_update_from(feed: &str) -> bool {
        feed.strip_prefix(ORIGIN) == Some("/v1/updates/appcast.xml")
    }
    /// What its updates are asked for with (the cloud's `/v1/updates`).
    pub const UPDATE_KEY: &str = match option_env!("PM_STAGING_UPDATE_KEY") {
        Some(key) => key,
        None => "",
    };
}
pub use this::*;

pub const STAGING: bool = cfg!(feature = "staging");

/// The profile of the app everyone has. Staging knows it only to keep
/// everything it runs from writing there.
pub const PRODUCTION_PROFILE: &str = "com.zellzoi.powermove.native-beta";

/// The cloud of a file that is shared and names none: it is older than names.
const PRODUCTION_CLOUD: &str = "production";

/// Whether a project file is shared in another Powermove's cloud, by the one
/// it names (`pm_kernel::project_cloud`). Here it isn't shared then, and
/// can't be: that would take it from there. `pulled`: it has taken in what
/// others changed, so it is shared somewhere.
pub fn elsewhere(named: Option<&str>, pulled: bool) -> bool {
    named.or(pulled.then_some(PRODUCTION_CLOUD)).is_some_and(|cloud| cloud != CLOUD)
}

/// The rest of a link this app opens for (`powermove://` in production).
pub fn link(raw: &str) -> Option<&str> {
    raw.strip_prefix(URL_SCHEME)?.strip_prefix("://")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn nothing_is_shared_with_the_other_environment() {
        let production = !STAGING;
        for (value, theirs) in [
            (NAME, "Powermove"),
            (BUNDLE_ID, "com.zellzoi.powermove"),
            (PROFILE_FOLDER, "com.zellzoi.powermove.native-beta"),
            (ORIGIN, "https://cloud.trypowermove.com"),
            (HANDLE_MAIL_DOMAIN, "users.trypowermove.com"),
            (URL_SCHEME, "powermove"),
            (MCP_NAME, "powermove"),
        ] {
            assert_eq!(value == theirs, production, "{value}");
        }
        assert_eq!(CLOUD == "production", production);
        assert_eq!(PROJECT_HISTORY == "project-history", production);
    }
    #[test]
    fn a_shared_file_belongs_to_the_cloud_it_names() {
        assert!(!elsewhere(None, false), "shared nowhere");
        assert!(!elsewhere(Some(CLOUD), true));
        assert_eq!(elsewhere(Some("production"), false), STAGING);
        assert_eq!(elsewhere(None, true), STAGING, "from before files named one");
        assert_eq!(elsewhere(Some("staging"), false), !STAGING);
        assert!(elsewhere(Some("another"), false));
    }
    #[test]
    fn only_its_own_links_are_its() {
        assert_eq!(link(&format!("{URL_SCHEME}://auth?state=a")), Some("auth?state=a"));
        let other = if STAGING { "powermove://auth" } else { "powermove-staging://auth" };
        assert_eq!(link(other), None);
        assert_eq!(link("powermove"), None);
    }
}
