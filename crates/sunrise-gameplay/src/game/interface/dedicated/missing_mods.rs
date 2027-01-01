//! A dedicated server's check before it opens a world saved with mods that are not loaded now
//! (#3856): opening it would remove those mods' blocks, and what they hold, for good. The server
//! refuses, one log line per mod and a last one naming the switch, unless `--allowMissingMods` or
//! `server.toml`'s `[missing_mods] allow = true` says to open it anyway (off by default).

use super::{Result, log};
use sunrise_server_files::missing_mods::MissingMods as Settings;
use sunrise_sim::save::level_mods;

/// An intentional refusal to open a world without its saved mods, not a crash.
#[derive(Debug)]
struct MissingModsRefusal(pub String);

impl std::fmt::Display for MissingModsRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for MissingModsRefusal {}

/// Whether this error is the already-explained, intentional world refusal.
pub fn is_missing_mods_refusal(error: &(dyn std::error::Error + 'static)) -> bool {
    error.is::<MissingModsRefusal>()
}

/// The section in `server.toml`'s text; the default (refuse) without it.
fn parse(text: &str) -> std::result::Result<Settings, String> {
    let mut table = toml::from_str::<toml::Table>(text).map_err(|e| e.to_string())?;
    match table.remove("missing_mods") {
        Some(section) => section
            .try_into::<Settings>()
            .map_err(|e| format!("[missing_mods]: {e}")),
        None => Ok(Settings::default()),
    }
}

/// Whether `server.toml` allows opening a world with missing mods. A section that does not read
/// stops the start.
fn allowed_by_server_toml() -> Result<bool> {
    match std::fs::read_to_string("server.toml") {
        Ok(text) => Ok(parse(&text).map_err(|e| format!("server.toml: {e}"))?.allow),
        Err(why) if why.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(why) => Err(format!("server.toml: {why}").into()),
    }
}

/// The dedicated server does not load client language layers. Use Sunrise's
/// bundled English for its own missing-mod diagnostics.
pub(super) fn in_english<R>(f: impl FnOnce() -> R) -> R {
    use sunrise_game_data::lang;
    lang::scoped(lang::Language::load(&[], lang::DEFAULT), f).0
}

impl crate::game::ServerGame<'_> {
    /// Refuses to open the world in `dir` while a mod it was saved with is missing and no
    /// `mod_mismatch` listener resolved it, unless `flag` (`--allowMissingMods`) or `server.toml`
    /// allows it; then the same list is a warning and the world opens.
    pub fn check_missing_mods(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        dir: &std::path::Path,
        flag: bool,
    ) -> Result<()> {
        let allowed = flag || allowed_by_server_toml()?;
        let missing = self.ask_missing_mods(lp, dir);
        if missing.is_empty() {
            return Ok(());
        }
        if allowed {
            let (lines, allowed) = in_english(|| {
                let lines: Vec<String> = missing.iter().map(level_mods::describe).collect();
                let allowed = sunrise_game_data::lang::tr(
                    "sunrise.missing_mods.server.allowed",
                    &[&level_mods::ALLOW_FLAG],
                );
                (lines, allowed)
            });
            for line in &lines {
                log("WARN", line);
            }
            log("WARN", &allowed);
            return Ok(());
        }
        level_mods::forget_answer();
        let mut lines = in_english(|| level_mods::refusal_lines(&missing));
        let last = lines.pop().unwrap_or_default();
        let heading = in_english(|| sunrise_game_data::lang::get("sunrise.missing_mods.title"));
        log("ERROR", &heading);
        for line in &lines {
            log("ERROR", line);
        }
        for line in last.lines() {
            log("ERROR", line);
        }
        Err(MissingModsRefusal(last).into())
    }
}

use sunrise_gameplay_common::game::native_hooks::mod_mismatch::GameHooks as _;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_mods_refuse_unless_allowed() {
        assert_eq!(parse("").unwrap(), Settings { allow: false });
        assert_eq!(
            parse("[entities]\nvillager_lobotomize = true\n").unwrap(),
            Settings { allow: false }
        );
        assert_eq!(
            parse("[missing_mods]\n").unwrap(),
            Settings { allow: false }
        );
        assert_eq!(
            parse("[missing_mods]\nallow = true\n").unwrap(),
            Settings { allow: true }
        );
        assert!(parse("[missing_mods]\nallow = \"yes\"\n").is_err());
        assert!(parse("[missing_mods]\nopen = true\n").is_err());
    }
}
