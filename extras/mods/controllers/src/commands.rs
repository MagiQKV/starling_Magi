//! Client `/pad ...` command registered through `Hooks::register_client_commands`:
//! read-only `/pad status`, settings shortcuts (`/pad open controller|binds|radial|device`),
//! and `/pad set KEY VALUE`. Hardware simulation and synthetic input are intentionally excluded
//! from the shipping client command.
use crate::settings_ui::{Tab, View};
use crate::{RUNTIME, SHARED, SharedSnapshot};
use mod_api::{ClientHost, Command, CommandArgumentValue, RegisterClientCommandsEvent, Text};
use serde_json::json;

pub(crate) const HELP: &[&str] = &[
    "/pad status",
    "/pad open controller|binds|radial|device",
    "/pad set KEY VALUE",
];

pub(crate) fn register(event: &mut RegisterClientCommandsEvent<'_>) {
    event
        .commands
        .push(Command::new("pad").executes_client(|host, _| {
            let _ = host.chat_line(Text::literal(HELP.join(" | ")));
            Some(1)
        }));
    event.commands.push(
        Command::new("pad <args:text>").executes_client(|host, inv| {
            let raw = match inv.argument("args") {
                Some(CommandArgumentValue::String(s)) => s.as_str(),
                _ => "",
            };
            let words: Vec<&str> = raw.split_whitespace().collect();
            match run_pad_command(host, &words) {
                Ok(text) => {
                    let _ = host.chat_line(Text::literal(text));
                    Some(1)
                }
                Err(err) => {
                    let _ = host.chat_line(Text::literal(
                        json!({ "ok": false, "error": err }).to_string(),
                    ));
                    Some(0)
                }
            }
        }),
    );
}

fn run_pad_command(host: &mut dyn ClientHost, words: &[&str]) -> Result<String, String> {
    let arg = |i: usize| -> Result<&str, String> {
        words.get(i).copied().ok_or_else(|| HELP.join(" | "))
    };

    match arg(0)? {
        "status" => {
            let snap = SharedSnapshot::take(host);
            let mut rt = RUNTIME
                .lock()
                .map_err(|_| "runtime_lock_poisoned".to_owned())?;
            Ok(rt.status_json(host, &snap).to_string())
        }
        "open" => {
            let (view, tab) = match arg(1)? {
                "controller" | "general" => (View::Main, Tab::General),
                "binds" | "bindings" => (View::Main, Tab::Bindings),
                "device" => (View::Main, Tab::Device),
                "radial" => (View::Radial, Tab::Bindings),
                other => return Err(format!("unknown_open_target:{other}")),
            };
            {
                let mut sh = SHARED
                    .lock()
                    .map_err(|_| "shared_lock_poisoned".to_owned())?;
                sh.ensure_loaded(host);
                let snap = sh.settings.clone();
                sh.ui.prepare_open(&snap, view, tab);
            }
            crate::settings_ui::open_or_rebuild(host);
            Ok(json!({ "ok": true }).to_string())
        }
        "set" => {
            let key = arg(1)?;
            let val = words[2..].join(" ");
            let key = key.strip_prefix("pad.").unwrap_or(key);
            let line = format!("{key}:{val}");
            let mut sh = SHARED
                .lock()
                .map_err(|_| "shared_lock_poisoned".to_owned())?;
            sh.ensure_loaded(host);
            let mut merged = sh.settings.serialize();
            merged.push_str(&line);
            merged.push('\n');
            sh.settings = crate::gamepad::PadSettings::parse(&merged);
            if let Some(dir) = sh.config_dir.as_ref() {
                sh.settings.save(dir);
            }
            Ok(json!({ "ok": true }).to_string())
        }
        other => Err(format!("unknown_subcommand:{other}")),
    }
}
