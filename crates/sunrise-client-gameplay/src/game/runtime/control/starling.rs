//! Starling's part of control.rs, out of Sunrise's file (tools/starling/move_out.py): what Starling
//! adds there lives here, so a sync with Sunrise meets only the `mod` line.
#![allow(clippy::wildcard_imports)]

#[allow(unused_imports)]
use super::*;

/// `sunrise-ctl account ...`: Starling's Microsoft account (`accounts`). The status never holds
/// a token: the name, the device code the player types at the link, the game files' progress.
pub(super) fn account_control(words: &[&str]) -> Result<Option<Value>> {
    use sunrise_client::accounts::{self, Files, State};
    if words[0] != "account" {
        return Ok(None);
    }
    match words.get(1).copied() {
        Some("sign-in") => accounts::sign_in(),
        Some("cancel") => accounts::cancel(),
        Some("sign-out") => accounts::sign_out()?,
        Some("files") => accounts::download_files(),
        Some("stop-files") => accounts::cancel_download(),
        Some("status") => {}
        _ => return Err("account status|sign-in|cancel|sign-out|files|stop-files".into()),
    }
    let mut out = match accounts::state() {
        State::Offline => json!({ "state": "offline" }),
        State::OfflineProfile(name) => json!({ "state": "offline", "name": name }),
        State::Resuming => json!({ "state": "resuming" }),
        State::Starting => json!({ "state": "starting" }),
        State::Progress(stage) => json!({ "state": "progress", "stage": stage.key() }),
        State::Code { code, link } => json!({ "state": "code", "code": code, "link": link }),
        State::SignedIn(account) => {
            json!({ "state": "signed-in", "name": account.name, "uuid": account.uuid })
        }
        State::Failed(reason) => json!({ "state": "failed", "reason": reason }),
    };
    out["in_game"] = accounts::in_game().into();
    out["online"] = sunrise_client::auth::current().is_some().into();
    out["files"] = match accounts::files() {
        Files::Missing => json!({ "state": "missing" }),
        Files::Checking => json!({ "state": "checking" }),
        Files::Downloading(p) => json!({
            "state": "downloading",
            "files": p.files,
            "files_total": p.files_total,
            "bytes": p.bytes,
            "bytes_total": p.bytes_total,
        }),
        Files::Ready => json!({ "state": "ready", "root": accounts::files_root() }),
        Files::Failed(reason) => json!({ "state": "failed", "reason": reason }),
    };
    Ok(Some(out))
}

impl crate::game::ClientGame<'_> {
    /// A key the phone presses (the back key, the touch controls' keys, the close button), as the
    /// control socket's `key KEY down` goes (`touch_keys_flush`): every screen, prompt and editor
    /// takes it as a typed key, then the mods' mappings hear it.
    pub(in crate::game) fn control_key_down(&mut self, key: KeyCode) -> Result<()> {
        self.client.touch.pending_keys.push((key, "down"));
        Ok(())
    }
    /// The release of a key `control_key_down` pressed.
    pub(in crate::game) fn control_key_up(&mut self, key: KeyCode) {
        self.client.touch.pending_keys.push((key, "up"));
    }
    /// A press and its release (the back key, the close button, an on-screen keyboard's key).
    pub(in crate::game) fn control_key_tap(&mut self, key: KeyCode) {
        self.client.touch.pending_keys.push((key, "tap"));
    }
    /// The keys the touch controls pressed since the last frame, through the control socket's
    /// `key` command: the screen's key handling, the debug keys, the screenshot shortcut and the
    /// key mappings, then the mods' (`socket_key_input`). The touch code that presses them has no
    /// event loop, which a screen's key needs, so they wait for the touch frame. Sending them only
    /// to the mods (`socket_key_input`, as the second Sunrise sync left it) reached no screen: the
    /// chat bar's keys, the close button's Escape and the key buttons did nothing (29/11).
    pub(in crate::game) fn touch_keys_flush(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        event_loop: &dyn EventLoopCtl,
    ) {
        if self.client.touch.pending_keys.is_empty() {
            return;
        }
        let (reply, _answers) = std::sync::mpsc::channel();
        for (key, action) in std::mem::take(&mut self.client.touch.pending_keys) {
            let Some(name) = sunrise_client::keybinds::key_name(key) else {
                continue;
            };
            if let Err(error) =
                self.control_command(lp, &format!("key {name} {action}"), &reply, event_loop)
            {
                log::debug!("Starling: the touch key {name} {action}: {error}");
            }
        }
    }
}
