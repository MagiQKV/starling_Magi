//! Which Sunrise release this build is (docs/versioning.md). Not Minecraft's version: that is
//! [`crate::version`], generated from the game's own files.

/// The release's version (`0.2.3`, no `v`): release.yml builds every release with `SUNRISE_VERSION`
/// set from its tag, so there are no version-bump commits. None for a build from source.
pub const RELEASE: Option<&str> = match option_env!("SUNRISE_VERSION") {
    Some(version) if !version.is_empty() => Some(version),
    _ => None,
};

/// [`RELEASE`], or this crate's Cargo.toml version for a build from source: what `--version`, user
/// agents and reports say.
pub const VERSION: &str = match RELEASE {
    Some(version) => version,
    None => env!("CARGO_PKG_VERSION"),
};

/// A nightly's date and commit (`2026-10-28 0c02067` or `<mc> <date> <commit>`).
pub const NIGHTLY: Option<&str> = match option_env!("SUNRISE_NIGHTLY") {
    Some(nightly) if !nightly.is_empty() => Some(nightly),
    _ => None,
};

/// How a Nightly or Dev build names itself where players read it.
pub fn nightly_label() -> Option<String> {
    NIGHTLY.map(|nightly| label_for(RELEASE, nightly))
}

/// A Nightly or Dev build's version as the launcher installs it.
pub fn nightly_version() -> Option<String> {
    NIGHTLY.map(|nightly| version_for(RELEASE, nightly))
}

/// Which build of nightly-build.yml this is: `Dev` for `dev` or `dev-*`, else `Nightly`.
fn kind(release: Option<&str>) -> &'static str {
    if release.is_some_and(|version| version == "dev" || version.starts_with("dev-")) {
        "Dev"
    } else {
        "Nightly"
    }
}

fn is_version_part(part: &str) -> bool {
    match part.as_bytes() {
        [b'0'] => true,
        [b'1'..=b'9', rest @ ..] => rest.iter().all(u8::is_ascii_digit),
        _ => false,
    }
}

fn is_game_version(text: &str) -> bool {
    let mut parts = text.split('.');
    let (Some(major), Some(minor)) = (parts.next(), parts.next()) else {
        return false;
    };
    let patch = parts.next();
    parts.next().is_none()
        && is_version_part(major)
        && is_version_part(minor)
        && patch.is_none_or(is_version_part)
}

fn game_from_release(release: Option<&str>) -> Option<&str> {
    let rest = release.and_then(|r| {
        r.strip_prefix("nightly-")
            .or_else(|| r.strip_prefix("dev-"))
    })?;
    let seg = rest.split_once('-').map_or(rest, |(head, _)| head);
    is_game_version(seg).then_some(seg)
}

enum NightlyParts<'a> {
    Versioned {
        game: &'a str,
        date: &'a str,
        commit: &'a str,
    },
    Dated {
        date: &'a str,
        commit: &'a str,
    },
    Raw(&'a str),
}

fn parse_nightly<'a>(release: Option<&'a str>, nightly: &'a str) -> NightlyParts<'a> {
    let mut parts = nightly.split(' ');
    match (parts.next(), parts.next(), parts.next(), parts.next()) {
        (Some(game), Some(date), Some(commit), None) if is_game_version(game) => {
            NightlyParts::Versioned { game, date, commit }
        }
        (Some(date), Some(commit), None, None) => match game_from_release(release) {
            Some(game) => NightlyParts::Versioned { game, date, commit },
            None => NightlyParts::Dated { date, commit },
        },
        _ => NightlyParts::Raw(nightly),
    }
}

#[cfg(test)]
fn label(kind: &str, nightly: &str) -> String {
    format_label(kind, None, nightly)
}

fn label_for(release: Option<&str>, nightly: &str) -> String {
    format_label(kind(release), release, nightly)
}

fn format_label(kind: &str, release: Option<&str>, nightly: &str) -> String {
    match parse_nightly(release, nightly) {
        NightlyParts::Versioned { game, date, commit } => {
            format!("{kind} {game} {date} · {commit}")
        }
        NightlyParts::Dated { date, commit } => format!("{kind} {date} · {commit}"),
        NightlyParts::Raw(raw) => format!("{kind} {raw}"),
    }
}

fn version_for(release: Option<&str>, nightly: &str) -> String {
    let prefix = kind(release).to_ascii_lowercase(); // java-string: launcher build label, ASCII-only
    match parse_nightly(release, nightly) {
        NightlyParts::Versioned { game, date, commit } => {
            format!("{prefix}-{game}-{date}-{commit}")
        }
        NightlyParts::Dated { date, commit } => format!("{prefix}-{date}-{commit}"),
        NightlyParts::Raw(raw) => format!("{prefix}-{}", raw.replace(' ', "-")),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_nightly_names_its_date_and_commit() {
        assert_eq!(
            super::label("Nightly", "2026-10-28 0c02067"),
            "Nightly 2026-10-28 · 0c02067"
        );
        assert_eq!(super::label("Nightly", "2026-10-28"), "Nightly 2026-10-28");
        assert_eq!(super::nightly_label().is_some(), super::NIGHTLY.is_some());
        assert_eq!(super::nightly_version().is_some(), super::NIGHTLY.is_some());
    }

    #[test]
    fn a_dev_build_names_itself_dev() {
        assert_eq!(super::kind(Some("dev")), "Dev");
        assert_eq!(super::kind(Some("dev-2026-11-13")), "Dev");
        assert_eq!(super::kind(Some("nightly-2026-11-13")), "Nightly");
        assert_eq!(super::kind(None), "Nightly");
        assert_eq!(
            super::label(super::kind(Some("dev-2026-11-13")), "2026-11-13 0c02067"),
            "Dev 2026-11-13 · 0c02067"
        );
    }

    #[test]
    fn recognizes_game_versions() {
        for valid in ["26.3", "26.4", "26.4.1", "26.0", "26.4.0"] {
            assert!(super::is_game_version(valid), "{valid}");
        }
        for invalid in [
            "026.4",
            "26.04",
            "26",
            "26.",
            ".4",
            "26..4",
            "26.4.",
            "26.4.1.2",
            "2026-12-20",
            "",
            "26.4a",
        ] {
            assert!(!super::is_game_version(invalid), "{invalid}");
        }
    }

    #[test]
    fn extracts_game_version_from_release() {
        assert_eq!(
            super::game_from_release(Some("nightly-26.4-2026-12-20")),
            Some("26.4")
        );
        assert_eq!(
            super::game_from_release(Some("nightly-26.4.1")),
            Some("26.4.1")
        );
        assert_eq!(
            super::game_from_release(Some("dev-26.4-2026-12-20-0c02067")),
            Some("26.4")
        );
        assert_eq!(
            super::game_from_release(Some("dev-26.3-2026-12-20")),
            Some("26.3")
        );
        assert_eq!(super::game_from_release(Some("dev-2026-11-13")), None);
        assert_eq!(super::game_from_release(Some("nightly-2026-10-28")), None);
        assert_eq!(super::game_from_release(Some("dev")), None);
        assert_eq!(super::game_from_release(None), None);
    }

    #[test]
    fn legacy_nightly_and_dev_builds_omit_game_version() {
        assert_eq!(
            super::label_for(None, "2026-10-28 0c02067"),
            "Nightly 2026-10-28 · 0c02067"
        );
        assert_eq!(
            super::version_for(None, "2026-10-28 0c02067"),
            "nightly-2026-10-28-0c02067"
        );
        assert_eq!(
            super::label_for(Some("nightly-2026-10-28"), "2026-10-28 0c02067"),
            "Nightly 2026-10-28 · 0c02067"
        );
        assert_eq!(
            super::version_for(Some("nightly-2026-10-28"), "2026-10-28 0c02067"),
            "nightly-2026-10-28-0c02067"
        );
        assert_eq!(
            super::label_for(Some("dev-2026-11-13"), "2026-11-13 0c02067"),
            "Dev 2026-11-13 · 0c02067"
        );
        assert_eq!(
            super::version_for(Some("dev-2026-11-13"), "2026-11-13 0c02067"),
            "dev-2026-11-13-0c02067"
        );
        assert_eq!(
            super::version_for(Some("nightly-2026-10-28"), "2026-10-28"),
            "nightly-2026-10-28"
        );
    }

    #[test]
    fn versioned_three_part_nightly_and_dev_builds() {
        for game in ["26.3", "26.4", "26.4.1"] {
            let nightly = format!("{game} 2026-12-20 0c02067");
            assert_eq!(
                super::label("Nightly", &nightly),
                format!("Nightly {game} 2026-12-20 · 0c02067")
            );
            assert_eq!(
                super::label_for(None, &nightly),
                format!("Nightly {game} 2026-12-20 · 0c02067")
            );
            assert_eq!(
                super::version_for(None, &nightly),
                format!("nightly-{game}-2026-12-20-0c02067")
            );
            assert_eq!(
                super::label_for(Some("dev"), &nightly),
                format!("Dev {game} 2026-12-20 · 0c02067")
            );
            assert_eq!(
                super::version_for(Some("dev"), &nightly),
                format!("dev-{game}-2026-12-20-0c02067")
            );
        }
    }

    #[test]
    fn versioned_release_prefixes_two_part_nightly_without_doubling() {
        assert_eq!(
            super::label_for(Some("nightly-26.4-2026-12-20"), "2026-12-20 0c02067"),
            "Nightly 26.4 2026-12-20 · 0c02067"
        );
        assert_eq!(
            super::version_for(Some("nightly-26.4-2026-12-20"), "2026-12-20 0c02067"),
            "nightly-26.4-2026-12-20-0c02067"
        );
        assert_eq!(
            super::label_for(Some("nightly-26.4.1"), "2026-12-20 0c02067"),
            "Nightly 26.4.1 2026-12-20 · 0c02067"
        );
        assert_eq!(
            super::version_for(Some("nightly-26.4.1"), "2026-12-20 0c02067"),
            "nightly-26.4.1-2026-12-20-0c02067"
        );
        assert_eq!(
            super::label_for(Some("dev-26.4.1-2026-12-20-0c02067"), "2026-12-20 0c02067"),
            "Dev 26.4.1 2026-12-20 · 0c02067"
        );
        assert_eq!(
            super::version_for(Some("dev-26.4.1-2026-12-20-0c02067"), "2026-12-20 0c02067"),
            "dev-26.4.1-2026-12-20-0c02067"
        );
        assert_eq!(
            super::label_for(Some("nightly-26.4-2026-12-20"), "26.4 2026-12-20 0c02067"),
            "Nightly 26.4 2026-12-20 · 0c02067"
        );
        assert_eq!(
            super::version_for(Some("nightly-26.4-2026-12-20"), "26.4 2026-12-20 0c02067"),
            "nightly-26.4-2026-12-20-0c02067"
        );
        assert_eq!(
            super::label_for(Some("dev-26.4.1-2026-12-20"), "26.4.1 2026-12-20 0c02067"),
            "Dev 26.4.1 2026-12-20 · 0c02067"
        );
        assert_eq!(
            super::version_for(Some("dev-26.4.1-2026-12-20"), "26.4.1 2026-12-20 0c02067"),
            "dev-26.4.1-2026-12-20-0c02067"
        );
    }

    #[test]
    fn non_version_three_part_nightly_falls_back_to_raw() {
        assert_eq!(
            super::label_for(None, "foo 2026-12-20 0c02067"),
            "Nightly foo 2026-12-20 0c02067"
        );
        assert_eq!(
            super::version_for(None, "foo 2026-12-20 0c02067"),
            "nightly-foo-2026-12-20-0c02067"
        );
    }

    #[test]
    fn the_version_is_the_release_or_the_crate() {
        assert_eq!(
            super::RELEASE,
            option_env!("SUNRISE_VERSION").filter(|v| !v.is_empty())
        );
        assert_eq!(
            super::VERSION,
            super::RELEASE.unwrap_or(env!("CARGO_PKG_VERSION"))
        );
        assert!(!super::VERSION.starts_with('v'));
    }
}
