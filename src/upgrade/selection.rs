//! Release selection for `tokensave upgrade` (#1319).
//!
//! Stable releases are the default. A prerelease (release candidate) is only
//! installed with consent: an explicit opt-in (`upgrade_prerelease`
//! in the user config or `TOKENSAVE_UPGRADE_PRERELEASE`), or a "yes" to the
//! interactive prompt, which defaults to No. Selection never downgrades: every
//! choice must have strictly higher semver precedence than the running
//! version, so an RC installation moves to the matching stable release once it
//! is published, and never back to an older stable line.

use std::cmp::Ordering;

use crate::cloud::compare_versions;

/// How a newer prerelease may be chosen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PrereleasePolicy {
    /// Explicit opt-in (`upgrade_prerelease`): install the newest candidate.
    OptIn,
    /// Interactive run without opt-in: ask, defaulting to No.
    Ask,
    /// Non-interactive run without opt-in: stable only, never prompt.
    StableOnly,
}

/// The versions on offer, as shown to the user before asking.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Offer<'a> {
    /// The running version.
    pub current: &'a str,
    /// The newest installable stable release, newer or not.
    pub stable: Option<&'a str>,
    /// The newest installable prerelease that is newer than both of the above.
    pub candidate: &'a str,
}

/// What the upgrade should install.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Selection {
    /// Nothing newer is eligible.
    Current,
    /// A newer stable release.
    Stable(String),
    /// A newer prerelease the user opted into.
    Candidate(String),
}

/// True when `newer` has strictly higher semver precedence than `older`.
pub(super) fn precedes(older: &str, newer: &str) -> bool {
    compare_versions(older, newer) == Some(Ordering::Less)
}

/// True when `version` carries a prerelease suffix.
fn is_prerelease(version: &str) -> bool {
    let core = version.split_once('+').map_or(version, |(core, _)| core);
    core.contains('-')
}

/// Chooses what to install.
///
/// `stable` must be a stable release and `candidate` a prerelease; inputs of
/// the wrong kind are ignored so a misconfigured release cannot be installed
/// as the other kind. `ask` runs only under [`PrereleasePolicy::Ask`], and only
/// when a candidate is newer than both the running version and the stable
/// release; it returns whether the user accepted the candidate.
pub(super) fn select(
    current: &str,
    stable: Option<&str>,
    candidate: Option<&str>,
    policy: PrereleasePolicy,
    ask: impl FnOnce(&Offer<'_>) -> bool,
) -> Selection {
    let stable = stable.filter(|version| !is_prerelease(version));
    let newer_stable = stable.filter(|version| precedes(current, version));
    let fallback = || newer_stable.map_or(Selection::Current, |v| Selection::Stable(v.to_owned()));

    let Some(candidate) = candidate.filter(|version| {
        is_prerelease(version)
            && precedes(current, version)
            && stable.is_none_or(|stable| precedes(stable, version))
    }) else {
        return fallback();
    };

    let accepted = match policy {
        PrereleasePolicy::OptIn => true,
        PrereleasePolicy::StableOnly => false,
        PrereleasePolicy::Ask => ask(&Offer {
            current,
            stable,
            candidate,
        }),
    };
    if accepted {
        Selection::Candidate(candidate.to_owned())
    } else {
        fallback()
    }
}

/// Parses a prompt answer: only an explicit yes accepts; empty input,
/// end of input and anything else keep the default of No.
pub(super) fn answer_is_yes(answer: &str) -> bool {
    matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes")
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "test assertions")]
mod tests {
    use super::*;

    fn pick(
        current: &str,
        stable: Option<&str>,
        candidate: Option<&str>,
        policy: PrereleasePolicy,
        answer: bool,
    ) -> (Selection, bool) {
        let mut asked = false;
        let selection = select(current, stable, candidate, policy, |_| {
            asked = true;
            answer
        });
        (selection, asked)
    }

    fn stable(v: &str) -> Selection {
        Selection::Stable(v.to_owned())
    }

    fn rc(v: &str) -> Selection {
        Selection::Candidate(v.to_owned())
    }

    use PrereleasePolicy::{Ask, OptIn, StableOnly};

    #[test]
    fn stable_only_upgrades_without_asking() {
        assert_eq!(
            pick("7.19.0", Some("8.0.0"), None, Ask, true),
            (stable("8.0.0"), false)
        );
    }

    #[test]
    fn no_update_leaves_installation_unchanged() {
        assert_eq!(
            pick("8.0.0", Some("8.0.0"), None, OptIn, true),
            (Selection::Current, false)
        );
        assert_eq!(
            pick("8.0.0", Some("7.19.0"), Some("8.0.0-rc.3"), Ask, true),
            (Selection::Current, false),
            "an RC older than the running stable is never offered"
        );
    }

    #[test]
    fn rc_only_requires_consent() {
        assert_eq!(
            pick(
                "7.19.0",
                Some("7.19.0"),
                Some("8.0.0-rc.1"),
                StableOnly,
                true
            ),
            (Selection::Current, false),
            "non-interactive runs never prompt and never install an RC"
        );
        assert_eq!(
            pick("7.19.0", Some("7.19.0"), Some("8.0.0-rc.1"), Ask, false),
            (Selection::Current, true),
            "declining leaves the installation unchanged"
        );
        assert_eq!(
            pick("7.19.0", Some("7.19.0"), Some("8.0.0-rc.1"), Ask, true),
            (rc("8.0.0-rc.1"), true)
        );
        assert_eq!(
            pick("7.19.0", Some("7.19.0"), Some("8.0.0-rc.1"), OptIn, false),
            (rc("8.0.0-rc.1"), false)
        );
    }

    #[test]
    fn declined_rc_continues_with_stable_upgrade() {
        assert_eq!(
            pick("7.18.1", Some("7.19.0"), Some("8.0.0-rc.1"), Ask, false),
            (stable("7.19.0"), true)
        );
        assert_eq!(
            pick(
                "7.18.1",
                Some("7.19.0"),
                Some("8.0.0-rc.1"),
                StableOnly,
                true
            ),
            (stable("7.19.0"), false)
        );
    }

    #[test]
    fn rc_superseded_by_stable_is_not_offered() {
        assert_eq!(
            pick("7.19.0", Some("8.0.0"), Some("8.0.0-rc.4"), Ask, true),
            (stable("8.0.0"), false)
        );
    }

    #[test]
    fn rc_installation_moves_to_matching_stable() {
        assert_eq!(
            pick(
                "8.0.0-rc.2",
                Some("8.0.0"),
                Some("8.0.0-rc.3"),
                StableOnly,
                false
            ),
            (stable("8.0.0"), false)
        );
    }

    #[test]
    fn rc_installation_never_downgrades_to_older_stable() {
        assert_eq!(
            pick("8.0.0-rc.2", Some("7.19.0"), None, OptIn, true),
            (Selection::Current, false)
        );
        assert_eq!(
            pick(
                "8.0.0-rc.2",
                Some("7.19.0"),
                Some("8.0.0-rc.1"),
                OptIn,
                true
            ),
            (Selection::Current, false)
        );
    }

    #[test]
    fn rc_installation_needs_consent_for_newer_rc() {
        assert_eq!(
            pick(
                "8.0.0-rc.2",
                Some("7.19.0"),
                Some("8.0.0-rc.10"),
                StableOnly,
                true
            ),
            (Selection::Current, false)
        );
        assert_eq!(
            pick("8.0.0-rc.2", Some("7.19.0"), Some("8.0.0-rc.10"), Ask, true),
            (rc("8.0.0-rc.10"), true),
            "rc.10 ranks above rc.2"
        );
    }

    #[test]
    fn mislabelled_releases_are_ignored() {
        assert_eq!(
            pick("7.19.0", Some("8.0.0-rc.1"), None, OptIn, true),
            (Selection::Current, false),
            "a prerelease reported as stable is not installed"
        );
        assert_eq!(
            pick("7.19.0", None, Some("8.0.0"), OptIn, true),
            (Selection::Current, false),
            "a stable version reported as candidate is not installed as one"
        );
    }

    #[test]
    fn missing_stable_still_allows_consented_candidate() {
        assert_eq!(
            pick("7.19.0", None, Some("8.0.0-rc.1"), Ask, true),
            (rc("8.0.0-rc.1"), true)
        );
    }

    #[test]
    fn prompt_defaults_to_no() {
        for answer in ["", "\n", "n", "no", "maybe", " Y E S "] {
            assert!(!answer_is_yes(answer), "{answer:?}");
        }
        for answer in ["y", "Y", "yes", " YES\n"] {
            assert!(answer_is_yes(answer), "{answer:?}");
        }
    }
}
