use crate::game::native_entity_refs::tests::with_client_game;
use mod_api::{
    Hooks, ModEntry, Registrar, RegistrationContext, SettingAccessError, SettingKey, SettingSpec,
    SettingValue,
};
use std::collections::BTreeMap;
use std::fs;
use std::sync::{
    Arc, Mutex, OnceLock,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};
use sunrise_gameplay_common::game::native_hooks::mod_settings::{
    ModSettingsGameExt as _, registered_setting_keys,
};
use sunrise_gameplay_common::game::test_fixtures::run_fresh_cases;
use sunrise_mod_package::mod_list::{Installed, NativePage, NativeSetting, NativeSettingValue};
use sunrise_world::native_load_context::{DataLoadOrigin, LoadContext, LoadInputs, LoopSide};

struct RegisteredMod {
    toggle: OnceLock<SettingKey>,
    range: OnceLock<SettingKey>,
    choice: OnceLock<SettingKey>,
    color: OnceLock<SettingKey>,
    seen: Arc<Mutex<Vec<(String, SettingValue)>>>,
    panic_on_change: Arc<AtomicBool>,
}

impl RegisteredMod {
    fn new() -> Self {
        Self {
            toggle: OnceLock::new(),
            range: OnceLock::new(),
            choice: OnceLock::new(),
            color: OnceLock::new(),
            seen: Arc::new(Mutex::new(Vec::new())),
            panic_on_change: Arc::new(AtomicBool::new(false)),
        }
    }
}

#[mod_api::__subscriptions]
impl Hooks for RegisteredMod {
    fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
        let _ = self.toggle.set(
            r.register_setting(SettingSpec::toggle("on", "test.on", false))
                .unwrap(),
        );
        let _ = self.choice.set(
            r.register_setting(SettingSpec::choice("mode", "test.mode", ["a", "b", "c"], 0))
                .unwrap(),
        );
        let _ = self.range.set(
            r.register_setting(SettingSpec::range(
                "scale",
                "test.scale",
                -2.0,
                2.0,
                0.5,
                0.0,
            ))
            .unwrap(),
        );
        r.show_setting_when_choice("scale", "mode", 1).unwrap();
        let _ = self.color.set(
            r.register_setting(SettingSpec::color("tint", "test.tint", 0x11_2233))
                .unwrap(),
        );
    }

    fn setting_changed(
        &self,
        host: &dyn mod_api::Host,
        event: &mut mod_api::SettingChangedEvent<'_>,
    ) {
        if self.panic_on_change.load(Ordering::Relaxed) {
            panic!("simulated setting_changed failure");
        }
        let _ = host;
        self.seen
            .lock()
            .unwrap()
            .push((event.key.to_owned(), event.value));
    }
}

struct OtherMod {
    toggle: OnceLock<SettingKey>,
    calls: Arc<AtomicUsize>,
}

#[mod_api::__subscriptions]
impl Hooks for OtherMod {
    fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
        let _ = self.toggle.set(
            r.register_setting(SettingSpec::toggle("on", "other.on", true))
                .unwrap(),
        );
    }

    fn setting_changed(&self, _: &dyn mod_api::Host, _: &mut mod_api::SettingChangedEvent<'_>) {
        self.calls.fetch_add(1, Ordering::Relaxed);
    }
}

#[test]
#[ignore = "daily"]
fn single_owner_reads_writes_reloads_exact_f64_and_contains_callback_panics() {
    if run_fresh_cases(
        "game::native_hooks::mod_settings_tests::single_owner_reads_writes_reloads_exact_f64_and_contains_callback_panics",
        "SUNRISE_NATIVE_SETTINGS_CHILD",
        &["client"],
    ) {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("settings");
    fs::create_dir_all(root.join("alpha")).unwrap();
    fs::write(root.join("alpha/on"), "true").unwrap();

    let alpha = RegisteredMod::new();
    let alpha_seen = alpha.seen.clone();
    let alpha_panic = alpha.panic_on_change.clone();
    let beta_calls = Arc::new(AtomicUsize::new(0));
    let beta = OtherMod {
        toggle: OnceLock::new(),
        calls: beta_calls.clone(),
    };

    let mods: mod_api::Mods = vec![
        ModEntry::new("alpha", Box::new(alpha)),
        ModEntry::new("beta", Box::new(beta)),
    ]
    .into();

    mod_platform::testing::with_mods(mods.clone(), || {
        mod_platform::__private::part_tests::install_parts_fixture(&mods).unwrap();
        let alpha_on = mod_api::__private::setting_key_by_name("alpha", "on").unwrap();
        let alpha_scale = mod_api::__private::setting_key_by_name("alpha", "scale").unwrap();
        let alpha_mode = mod_api::__private::setting_key_by_name("alpha", "mode").unwrap();
        let alpha_tint = mod_api::__private::setting_key_by_name("alpha", "tint").unwrap();
        let beta_on = mod_api::__private::setting_key_by_name("beta", "on").unwrap();
        let foreign = mod_api::__private::setting_key("ghost", 999);

        with_client_game(|game| {
            game.with_here(|game, lp| {
                game.client.settings.mods.installed = vec![Installed {
                    id: "alpha".into(),
                    title: "Alpha".into(),
                    description: String::new(),
                    problem: None,
                    dev: false,
                    native: Some(NativePage {
                        settings: vec![NativeSetting {
                            key: "on".into(),
                            label: "test.on".into(),
                            tooltip: None,
                            value: NativeSettingValue::Toggle(false),
                            category: None,
                            visible_when: None,
                        }],
                        ..Default::default()
                    }),
                }];
                fn ui_setting_index(game: &crate::game::ClientGame<'_>, key: &str) -> usize {
                    game.client.settings.mods.installed[0]
                        .native
                        .as_ref()
                        .unwrap()
                        .settings
                        .iter()
                        .position(|setting| setting.key == key)
                        .unwrap()
                }
                fn ui_row<'a>(
                    game: &'a crate::game::ClientGame<'_>,
                    key: &str,
                ) -> &'a NativeSettingValue {
                    &game.client.settings.mods.installed[0]
                        .native
                        .as_ref()
                        .unwrap()
                        .settings[ui_setting_index(game, key)]
                    .value
                }
                fn ui_row_mut<'a>(
                    game: &'a mut crate::game::ClientGame<'_>,
                    key: &str,
                ) -> &'a mut NativeSettingValue {
                    let index = ui_setting_index(game, key);
                    &mut game.client.settings.mods.installed[0]
                        .native
                        .as_mut()
                        .unwrap()
                        .settings[index]
                        .value
                }
                // First capture establishes the persisted baseline without notifying.
                let load = LoadContext::new_with_registered(
                    DataLoadOrigin::ClientPreload,
                    Arc::new(LoadInputs::new(BTreeMap::new(), root.clone())),
                    [],
                    registered_setting_keys(),
                );
                game.common.loop_context = Arc::new(load.captured_loop_context(LoopSide::Client));
                game.sync_native_settings_from_loop_context(lp);
                let registered_settings = game.native_page_settings("alpha");
                game.client.settings.mods.installed[0]
                    .native
                    .as_mut()
                    .unwrap()
                    .settings = registered_settings;
                assert_eq!(*ui_row(game, "on"), NativeSettingValue::Toggle(true));
                assert_eq!(game.setting_bool(alpha_on), Ok(true));
                assert_eq!(game.setting_f64(alpha_scale), Ok(0.0));
                assert_eq!(game.setting_choice(alpha_mode), Ok(0));
                assert_eq!(game.setting_color(alpha_tint), Ok(0x11_2233));
                assert_eq!(game.setting_bool(beta_on), Ok(true));
                let registered_page = game.native_page_settings("alpha");
                let registered_scale = registered_page
                    .iter()
                    .find(|setting| setting.key == "scale")
                    .unwrap();
                assert_eq!(
                    registered_scale.visible_when,
                    Some(sunrise_client::mod_list::SettingVisibility {
                        choice_setting: "mode".into(),
                        choice_index: 1,
                    })
                );
                assert!(alpha_seen.lock().unwrap().is_empty());

                // Unknown key and wrong-kind reads return typed errors.
                assert_eq!(game.setting(foreign), Err(SettingAccessError::UnknownKey));
                assert_eq!(
                    game.setting_f64(alpha_on),
                    Err(SettingAccessError::WrongKind)
                );

                // Options > Mods sends its clicked row through the same persist-and-notify path.
                ui_row_mut(game, "on").click();
                let on_index = ui_setting_index(game, "on");
                game.native_setting_event(lp, 0, on_index);
                assert_eq!(game.setting_bool(alpha_on), Ok(false));
                let on_file = root.join("alpha/on");
                assert_eq!(fs::read_to_string(&on_file).unwrap(), "false");
                assert_eq!(
                    *alpha_seen.lock().unwrap(),
                    vec![("on".to_owned(), SettingValue::Toggle(false))]
                );
                assert_eq!(beta_calls.load(Ordering::Relaxed), 0);

                // A failed UI write restores the widget and does not notify. A typed no-op
                // also leaves the value and notification count alone.
                fs::remove_file(&on_file).unwrap();
                fs::create_dir(&on_file).unwrap();
                ui_row_mut(game, "on").click();
                let on_index = ui_setting_index(game, "on");
                game.native_setting_event(lp, 0, on_index);
                assert_eq!(*ui_row(game, "on"), NativeSettingValue::Toggle(false));
                assert_eq!(game.setting_bool(alpha_on), Ok(false));
                fs::remove_dir(&on_file).unwrap();
                fs::write(&on_file, "false").unwrap();
                assert_eq!(
                    game.set_setting(lp, alpha_on, SettingValue::Toggle(false)),
                    Ok(false)
                );
                assert_eq!(alpha_seen.lock().unwrap().len(), 1);

                // Exact comparison distinguishes the two zeroes, as OptionInstance.set does.
                assert_eq!(
                    game.set_setting(lp, alpha_scale, SettingValue::Range(-0.0)),
                    Ok(true)
                );
                assert_eq!(
                    game.setting_f64(alpha_scale).unwrap().to_bits(),
                    (-0.0f64).to_bits()
                );
                assert!(matches!(
                    ui_row(game, "scale"),
                    NativeSettingValue::Range { value, .. }
                        if value.to_bits() == (-0.0f64).to_bits()
                ));
                assert_eq!(alpha_seen.lock().unwrap().len(), 2);

                // Invalid kind or out-of-range write refuses without changing live state.
                assert_eq!(
                    game.set_setting(lp, alpha_scale, SettingValue::Range(99.0)),
                    Err(SettingAccessError::InvalidValue)
                );
                assert_eq!(
                    game.set_setting(lp, alpha_scale, SettingValue::Toggle(true)),
                    Err(SettingAccessError::WrongKind)
                );
                assert_eq!(
                    game.setting_f64(alpha_scale).unwrap().to_bits(),
                    (-0.0f64).to_bits()
                );

                // External disk edit is ignored until reload or Options > Mods refresh,
                // then picked up from a single LoopContext snapshot and each changed key is
                // notified once, in registration order.
                alpha_seen.lock().unwrap().clear();
                fs::write(root.join("alpha/on"), "true").unwrap();
                fs::write(root.join("alpha/mode"), "1").unwrap();
                assert_eq!(game.setting_bool(alpha_on), Ok(false));
                let reload = LoadContext::new_with_registered(
                    DataLoadOrigin::ClientPreload,
                    Arc::new(LoadInputs::new(BTreeMap::new(), root.clone())),
                    [],
                    registered_setting_keys(),
                );
                game.common.loop_context = Arc::new(reload.captured_loop_context(LoopSide::Client));
                game.sync_native_settings_from_loop_context(lp);
                assert_eq!(game.setting_bool(alpha_on), Ok(true));
                assert_eq!(game.setting_choice(alpha_mode), Ok(1));
                assert_eq!(
                    *alpha_seen.lock().unwrap(),
                    vec![
                        ("on".to_owned(), SettingValue::Toggle(true)),
                        ("mode".to_owned(), SettingValue::Choice(1)),
                    ]
                );

                // A non-default dependent value survives an Options close/reopen while its
                // controlling choice keeps the row hidden, then remains available when shown.
                assert_eq!(
                    game.set_setting(lp, alpha_scale, SettingValue::Range(0.5)),
                    Ok(true)
                );
                assert_eq!(
                    game.set_setting(lp, alpha_mode, SettingValue::Choice(0)),
                    Ok(true)
                );
                let reopen = LoadContext::new_with_registered(
                    DataLoadOrigin::ClientPreload,
                    Arc::new(LoadInputs::new(BTreeMap::new(), root.clone())),
                    [],
                    registered_setting_keys(),
                );
                game.common.loop_context = Arc::new(reopen.captured_loop_context(LoopSide::Client));
                game.sync_native_settings_from_loop_context(lp);
                assert_eq!(game.setting_choice(alpha_mode), Ok(0));
                assert_eq!(game.setting_f64(alpha_scale), Ok(0.5));
                let reopened_page = game.native_page_settings("alpha");
                let reopened_mode = reopened_page
                    .iter()
                    .find(|setting| setting.key == "mode")
                    .unwrap();
                assert!(matches!(
                    &reopened_mode.value,
                    NativeSettingValue::Choice { index: 0, .. }
                ));
                let reopened_scale = reopened_page
                    .iter()
                    .find(|setting| setting.key == "scale")
                    .unwrap();
                assert_eq!(
                    reopened_scale.value,
                    NativeSettingValue::Range {
                        min: -2.0,
                        max: 2.0,
                        step: 0.5,
                        value: 0.5,
                    }
                );
                assert_eq!(
                    game.set_setting(lp, alpha_mode, SettingValue::Choice(1)),
                    Ok(true)
                );
                let shown_scale = game
                    .native_page_settings("alpha")
                    .into_iter()
                    .find(|setting| setting.key == "scale")
                    .unwrap();
                assert_eq!(shown_scale.value, reopened_scale.value);

                // A single-owner page refresh notifies the same way.
                alpha_seen.lock().unwrap().clear();
                fs::write(root.join("alpha/on"), "false").unwrap();
                fs::write(root.join("alpha/mode"), "0").unwrap();
                game.refresh_native_settings_owner(lp, &root, "alpha");
                assert_eq!(game.setting_bool(alpha_on), Ok(false));
                assert_eq!(game.setting_choice(alpha_mode), Ok(0));
                assert_eq!(
                    *alpha_seen.lock().unwrap(),
                    vec![
                        ("on".to_owned(), SettingValue::Toggle(false)),
                        ("mode".to_owned(), SettingValue::Choice(0)),
                    ]
                );

                // A panic disables only alpha's setting_changed callback. Its live write stands,
                // and beta continues to receive its own changes through the shared dispatch.
                assert_eq!(
                    game.set_setting(lp, alpha_on, SettingValue::Toggle(true)),
                    Ok(true)
                );
                let seen_before_panic = alpha_seen.lock().unwrap().len();
                let _ = mod_api::__private::take_hook_panics();
                alpha_panic.store(true, Ordering::Relaxed);
                assert_eq!(
                    game.set_setting(lp, alpha_on, SettingValue::Toggle(false)),
                    Ok(true)
                );
                assert_eq!(game.setting_bool(alpha_on), Ok(false));
                assert_eq!(fs::read_to_string(&on_file).unwrap(), "false");
                let notices = mod_api::__private::take_hook_panics();
                assert!(
                    notices
                        .iter()
                        .any(|n| n.mod_id == "alpha" && n.hook == "setting_changed")
                );

                alpha_panic.store(false, Ordering::Relaxed);
                assert_eq!(
                    game.set_setting(lp, alpha_on, SettingValue::Toggle(true)),
                    Ok(true)
                );
                assert_eq!(*ui_row(game, "on"), NativeSettingValue::Toggle(true));
                assert_eq!(alpha_seen.lock().unwrap().len(), seen_before_panic);
                assert_eq!(
                    game.set_setting(lp, beta_on, SettingValue::Toggle(false)),
                    Ok(true)
                );
                assert_eq!(beta_calls.load(Ordering::Relaxed), 1);
            })
        });
    });
}

#[test]
#[ignore = "daily"]
fn start_mods_lists_builtin_mod_row_with_settings_and_config_screen() {
    if run_fresh_cases(
        "game::native_hooks::mod_settings_tests::start_mods_lists_builtin_mod_row_with_settings_and_config_screen",
        "SUNRISE_BUILTIN_MODS_SCREEN_CHILD",
        &["client"],
    ) {
        return;
    }
    struct BuiltinWithConfig;
    #[mod_api::__subscriptions]
    impl Hooks for BuiltinWithConfig {
        fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
            r.register_setting(SettingSpec::toggle(
                "enabled",
                "sunrise_probe.enabled",
                true,
            ))
            .unwrap();
            r.register_config_screen(Arc::new(|_: &dyn mod_api::ClientHost| true))
                .unwrap();
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let pkg_dir = dir
        .path()
        .join(sunrise_mod_package::mod_list::NATIVE_DIR)
        .join("sunrise_probe");
    fs::create_dir_all(&pkg_dir).unwrap();
    fs::write(
        pkg_dir.join("sunrise-mod.toml"),
        "id='sunrise_probe'\nname='Alpha Probe'\nversion='0.1.0'\nside='client'\nbuiltin=true\n",
    )
    .unwrap();
    const BUILTIN: &[mod_api::__private::native::BuiltMod] =
        &[mod_api::__private::native::BuiltMod {
            id: "sunrise_probe",
            version: "0.1.0",
            side: mod_api::Side::Client,
        }];
    let runtime = Arc::new(
        sunrise_mod_package::runtime::Runtime::load_with_builtins(
            &dir.path().join("sunrise-client"),
            &[],
            BUILTIN,
        )
        .unwrap(),
    );
    let mods: mod_api::Mods =
        vec![ModEntry::new("sunrise_probe", Box::new(BuiltinWithConfig))].into();
    mod_platform::testing::with_mods(mods.clone(), || {
        mod_platform::__private::part_tests::install_parts_fixture(&mods).unwrap();
        with_client_game(|game| {
            game.common.mods.native = runtime.clone();
            game.start_mods();
            assert_eq!(game.client.settings.mods.title_count(), 0);
            let index = game
                .client
                .settings
                .mods
                .installed
                .iter()
                .position(|row| row.id == "sunrise_probe")
                .expect("start_mods lists loaded built-in mods via side_list_native_mods");
            let row = &game.client.settings.mods.installed[index];
            let page = row.native.as_ref().expect("built-in row has NativePage");
            assert_eq!(page.settings.len(), 1);
            assert_eq!(page.settings[0].key, "enabled");
            assert!(page.own_screen);
            assert!(game.client.settings.mods.info["sunrise_probe"].builtin);

            let mut screen = sunrise_client_render::mods_screen::ModsScreen::new(
                427,
                240,
                false,
                &game.client.settings.mods,
            );
            let measure = sunrise_client_render::screen_draw::Measure(&game.client.gui.atlas.font);
            // Alpha Probe sorts first alphabetically before Minecraft (no Bundled header).
            let list_x = 26.0;
            let first_row_y = 48.0;
            screen.click(&measure, list_x, first_row_y);
            // Config button is the third panel button.
            let draws = screen.draw(&measure, (0, 0), 0, 0);
            assert!(!draws.is_empty());
            let mut config_action = None;
            for x in (160..420).step_by(8) {
                let (action, sound) = screen.click(&measure, f64::from(x), 188.0);
                if matches!(
                    action,
                    sunrise_client_render::mods_screen::Action::Config(_)
                ) {
                    assert!(sound);
                    config_action = Some(action);
                    break;
                }
            }
            assert_eq!(
                config_action,
                Some(sunrise_client_render::mods_screen::Action::Config(index))
            );
        });
    });
}
