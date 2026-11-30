//! Profiles: more than one independent copy of the application on one computer.
//!
//! Buying needs a different party from selling, and the application will not
//! buy its own listings. To try both sides on one machine, a second copy can
//! be started with `--profile <name>` (or `EVRLIGHT_PROFILE=<name>`), or from
//! Settings in a copy that is already running. A profile shares nothing with
//! the main copy or with other profiles:
//!
//! * its own settings, database and built-in Lightning node folder, because
//!   the application identifier (which decides those folders) gets a suffix;
//! * its own entries in the OS credential store (seed, Nostr identity, ...),
//!   because the service name gets a suffix;
//! * its own "already running" check, so it starts alongside the main copy.
//!
//! Without either, nothing changes: same identifier, same folders, same
//! credential entries as before profiles existed.

/// Service name under which secrets are filed in the OS credential store.
const KEYCHAIN_SERVICE: &str = "EvrLight Desktop (testnet)";

pub const ENV: &str = "EVRLIGHT_PROFILE";

/// A profile name: 1 to 20 lowercase letters, digits or hyphens, starting
/// with a letter. Strict because it becomes part of folder names.
pub fn parse(value: Option<&str>) -> Result<Option<String>, String> {
    let Some(raw) = value.map(str::trim).filter(|v| !v.is_empty()) else { return Ok(None) };
    let ok = raw.len() <= 20
        && raw.starts_with(|c: char| c.is_ascii_lowercase())
        && raw.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
    if !ok {
        return Err(format!(
            "A profile name must be 1 to 20 lowercase letters, digits or hyphens, starting with a letter (got \"{}\").",
            raw.chars().take(40).collect::<String>()
        ));
    }
    Ok(Some(raw.to_string()))
}

pub fn from_env() -> Result<Option<String>, String> {
    parse(std::env::var(ENV).ok().as_deref())
}

/// The command-line argument that names a profile.
pub const ARG: &str = "--profile";

/// `--profile <name>` or `--profile=<name>` among the program's arguments.
/// Asking for a profile without naming one is an error, not the main copy:
/// opening the wrong copy would open the wrong wallet's data.
pub fn from_args<I: IntoIterator<Item = String>>(args: I) -> Result<Option<String>, String> {
    let named = |value: Option<String>| -> Result<Option<String>, String> {
        match value.as_deref().map(str::trim).filter(|v| !v.is_empty()) {
            Some(v) => parse(Some(v)),
            None => Err(format!("{ARG} needs a name, for example {ARG} buyer.")),
        }
    };
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        if arg == ARG {
            return named(args.next());
        }
        if let Some(value) = arg.strip_prefix("--profile=") {
            return named(Some(value.to_string()));
        }
    }
    Ok(None)
}

/// The profile this process was started as: the argument if there is one,
/// otherwise the environment variable.
pub fn current() -> Result<Option<String>, String> {
    match from_args(std::env::args().skip(1))? {
        Some(profile) => Ok(Some(profile)),
        None => from_env(),
    }
}

pub fn identifier(base: &str, profile: Option<&str>) -> String {
    match profile {
        Some(name) => format!("{base}.profile-{name}"),
        None => base.to_string(),
    }
}

pub fn keychain_service(profile: Option<&str>) -> String {
    match profile {
        Some(name) => format!("{KEYCHAIN_SERVICE} [profile {name}]"),
        None => KEYCHAIN_SERVICE.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_profile_changes_nothing() {
        assert_eq!(parse(None).unwrap(), None);
        assert_eq!(parse(Some("")).unwrap(), None);
        assert_eq!(parse(Some("   ")).unwrap(), None);
        // Existing installations keep their folders and their stored secrets.
        assert_eq!(identifier("org.evrlight.desktop.testnet", None), "org.evrlight.desktop.testnet");
        assert_eq!(keychain_service(None), "EvrLight Desktop (testnet)");
    }

    #[test]
    fn a_profile_is_separate_from_the_main_copy_and_from_other_profiles() {
        let buyer = parse(Some(" buyer ")).unwrap();
        assert_eq!(buyer.as_deref(), Some("buyer"));
        let id = identifier("org.evrlight.desktop.testnet", buyer.as_deref());
        assert_eq!(id, "org.evrlight.desktop.testnet.profile-buyer");
        assert_ne!(id, identifier("org.evrlight.desktop.testnet", Some("buyer2")));
        let service = keychain_service(buyer.as_deref());
        assert_eq!(service, "EvrLight Desktop (testnet) [profile buyer]");
        assert_ne!(service, keychain_service(None));
        assert_ne!(service, keychain_service(Some("buyer2")));
    }

    #[test]
    fn a_profile_can_be_named_on_the_command_line() {
        let args = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(from_args(args(&[])).unwrap(), None);
        assert_eq!(from_args(args(&["--something-else", "buyer"])).unwrap(), None);
        assert_eq!(from_args(args(&["--profile", "buyer"])).unwrap().as_deref(), Some("buyer"));
        assert_eq!(from_args(args(&["--profile=buyer"])).unwrap().as_deref(), Some("buyer"));
        assert_eq!(from_args(args(&["--flag", "--profile", "test-2", "more"])).unwrap().as_deref(), Some("test-2"));
        // Asked for but not named, or badly named: refused rather than opening the main copy.
        for bad in [&["--profile"][..], &["--profile", ""], &["--profile", "  "], &["--profile="], &["--profile", "../x"], &["--profile=Buyer"]] {
            assert!(from_args(args(bad)).is_err(), "{bad:?} should be refused");
        }
    }

    #[test]
    fn names_that_could_escape_a_folder_or_collide_are_refused() {
        for bad in ["Buyer", "../x", "a/b", "a\\b", "a b", "1buyer", "-x", "a.b", "buyer!", "abcdefghijklmnopqrstu", "caf\u{e9}"] {
            assert!(parse(Some(bad)).is_err(), "{bad:?} should be refused");
        }
        for good in ["buyer", "b", "test-2", "abcdefghijklmnopqrst"] {
            assert!(parse(Some(good)).is_ok(), "{good:?} should be accepted");
        }
        // The error does not echo an arbitrarily long value.
        assert!(parse(Some(&"X".repeat(500))).unwrap_err().len() < 200);
    }
}
