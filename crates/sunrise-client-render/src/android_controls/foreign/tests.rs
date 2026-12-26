use super::*;
use std::io::Write as _;

fn near(a: f32, b: f32) -> bool {
    (a - b).abs() < 2e-3
}

fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("sunrise-foreign-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn button<'a>(converted: &'a Converted, label: &str) -> &'a CustomButton {
    converted
        .settings
        .custom_buttons
        .iter()
        .find(|b| b.custom_label == label)
        .unwrap_or_else(|| panic!("no button {label}"))
}

/// A controlmap as MojoLauncher writes it now: Android key codes (W 51, Space 62).
const MOJO: &str = r#"{"version": 9, "scaledAt": 100.0,
  "mControlDataList": [
    {"name": "W", "keycodes": [51, 0, 0, 0],
     "dynamicX": "${margin} * 2 + ${width}", "dynamicY": "${bottom} - ${margin} * 3 - ${height} * 2",
     "width": 50.0, "height": 50.0, "opacity": 1.0, "bgColor": 1291845632, "strokeColor": -1,
     "strokeWidth": 1.0, "cornerRadius": 20.0, "isSwipeable": true,
     "displayInGame": true, "displayInMenu": false},
    {"name": "Jump", "keycodes": [62, 0, 0, 0],
     "dynamicX": "${right} - ${margin}", "dynamicY": "${bottom} - ${margin}",
     "width": 60.0, "height": 60.0, "opacity": 0.8, "bgColor": 1291845632, "strokeColor": -1,
     "cornerRadius": 100.0, "passThruEnabled": true, "displayInMenu": false},
    {"name": "Keyboard", "keycodes": [-1, 0, 0, 0],
     "dynamicX": "0.45 * ${screen_width}", "dynamicY": "${margin}", "width": 80.0, "height": 30.0},
    {"name": "Hide", "keycodes": [-2, 0, 0, 0], "dynamicX": "0", "dynamicY": "0"}],
  "mDrawerDataList": [], "mJoystickDataList": []}"#;

#[test]
fn every_key_the_tables_give_is_one_the_game_has() {
    let keys = (0i64..400)
        .filter_map(glfw_key)
        .chain((0i64..200).filter_map(android_key));
    for key in keys {
        assert!(CustomButton::valid_token(&key), "{key}");
    }
    for name in [
        "GLFW_KEY_W",
        "GLFW_KEY_7",
        "GLFW_KEY_SPACE",
        "GLFW_KEY_LEFT_SHIFT",
        "GLFW_KEY_F24",
        "GLFW_KEY_KP_7",
        "GLFW_KEY_KP_ADD",
        "GLFW_KEY_GRAVE_ACCENT",
    ] {
        let key = glfw_named(name).unwrap_or_else(|| panic!("{name}"));
        assert!(CustomButton::valid_token(&key), "{name}: {key}");
    }
    assert_eq!(glfw_named("GLFW_KEY_F25"), None);
    assert_eq!(glfw_named("GLFW_MOD_SHIFT"), None);
    assert_eq!(glfw_key(87).as_deref(), Some("key.keyboard.w"));
    assert_eq!(android_key(51).as_deref(), Some("key.keyboard.w"));
    assert_eq!(android_key(62).as_deref(), Some("key.keyboard.space"));
    assert_eq!(
        android_key(113).as_deref(),
        Some("key.keyboard.left.control")
    );
}

#[test]
fn a_mojo_layout_keeps_its_buttons_where_they_were() {
    let converted = convert(MOJO.as_bytes(), "Mojo layout").unwrap();
    assert_eq!(converted.source, Source::Mojo);
    assert_eq!(converted.name, "Mojo layout");
    assert_eq!(converted.settings.control_style, ControlStyle::GoyControl);
    assert_eq!(converted.settings.custom_buttons.len(), 3);
    // Show/hide the controls has nothing to do here.
    assert_eq!(converted.left_out, 1);
    // No joystick: the WASD buttons walk.
    assert_eq!(
        converted.settings.button_visibility[Control::Move as usize],
        2
    );

    let aspect = SCREEN[0] / SCREEN[1];
    let w = button(&converted, "W");
    assert_eq!(w.key, "key.keyboard.w");
    let place = w.layouts[0];
    // 50 dp at 2.75 is 137.5 px; it sits at x 147.5, y 652.5.
    let [x, y, fw, fh] = place.rect(aspect);
    assert!(near(x, 147.5 / 2400.0), "{x}");
    assert!(near(y, 652.5 / 1080.0), "{y}");
    assert!(near(fw, 137.5 / 2400.0), "{fw}");
    assert!(near(fh, 137.5 / 1080.0), "{fh}");
    assert!(place.visible_in_game && !place.visible_in_menu);
    assert!(place.swipeable && place.use_goy_style);
    assert_eq!(place.button_color, 0x4D00_0000);
    assert_eq!(place.stroke_color, 0xFFFF_FFFF);
    assert_eq!(place.shape, 0);

    let jump = button(&converted, "JUMP");
    assert_eq!(jump.key, "key.keyboard.space");
    let place = jump.layouts[0];
    assert!(
        place.center[0] > 0.95 && place.center[1] > 0.9,
        "{:?}",
        place.center
    );
    assert_eq!(place.shape, 2, "all round is a circle");
    assert!(place.passthrough);
    assert!(near(place.opacity, 0.8));

    let keyboard = button(&converted, "KEYBOARD");
    assert_eq!(keyboard.key, "mouse.keyboard");
    assert!(keyboard.layouts[0].visible_in_menu);
}

#[test]
fn a_pojav_layout_opens_its_drawers_and_moves_the_stick() {
    let layout = r#"{"version": 8, "scaledAt": 100,
      "mControlDataList": [
        {"name": "Sneak", "keycodes": [340, 0, 0, 0], "dynamicX": "${margin}",
         "dynamicY": "${margin}", "width": 50, "height": 50, "isToggle": true}],
      "mDrawerDataList": [
        {"properties": {"name": "Hotbar", "keycodes": [0, 0, 0, 0], "dynamicX": "px(100)",
                        "dynamicY": "${margin}", "width": 40, "height": 40},
         "orientation": "RIGHT",
         "buttonProperties": [{"name": "1", "keycodes": [49, 0, 0, 0]},
                              {"name": "2", "keycodes": [50, 0, 0, 0]}]}],
      "mJoystickDataList": [
        {"dynamicX": "${margin}", "dynamicY": "${bottom} - ${margin}", "width": 160, "height": 160}]}"#;
    let converted = convert(layout.as_bytes(), "pvp").unwrap();
    assert_eq!(converted.source, Source::Pojav);
    assert_eq!(converted.left_out, 0);
    let sneak = button(&converted, "SNEAK");
    assert_eq!(sneak.key, "key.keyboard.left.shift");
    assert!(sneak.layouts[0].toggleable);
    let one = button(&converted, "1").layouts[0];
    let two = button(&converted, "2").layouts[0];
    assert_eq!(button(&converted, "1").key, "key.keyboard.1");
    // Out of the drawer to its right (x 275 px, 110 px wide), a step of 115 px each.
    assert!(
        near(one.center[0], (390.0 + 55.0) / 2400.0),
        "{:?}",
        one.center
    );
    assert!(
        near(two.center[0], (505.0 + 55.0) / 2400.0),
        "{:?}",
        two.center
    );
    assert!(near(one.center[1], two.center[1]));

    assert_eq!(
        converted.settings.button_visibility[Control::Move as usize],
        1
    );
    let stick = converted.settings.layouts[0][Control::Move as usize];
    assert!(
        near(stick.center[0], (5.0 + 220.0) / 2400.0),
        "{:?}",
        stick.center
    );
    assert!(near(
        stick.center[1],
        (1080.0 - 440.0 - 5.0 + 220.0) / 1080.0
    ));
    // Its ring is three quarters of the square; it starts where the thumb lands.
    assert!(near(stick.size, 0.75 * 440.0 / 1080.0));
    assert!(converted.settings.dynamic_joystick);
    // A tap on the world uses, a hold breaks, as in Pojav; the layout keeps out of a cutout whole.
    assert!(converted.settings.crosshair_gestures && converted.settings.fit_cutout);
}

#[test]
fn a_first_version_controlmap_holds_its_keys_and_px() {
    let layout = r#"{"mControlDataList": [
        {"name": "Sprint", "keycode": 341, "holdShift": true, "x": 100, "y": 200,
         "width": 120, "height": 120, "transparency": 40, "isRound": true}]}"#;
    let converted = convert(layout.as_bytes(), "old").unwrap();
    let sprint = button(&converted, "SPRINT");
    // Shift held, then the key.
    assert_eq!(sprint.key, "key.keyboard.left.shift");
    assert_eq!(sprint.second_key, "key.keyboard.left.control");
    let place = sprint.layouts[0];
    assert!(near(place.opacity, 0.6));
    assert_eq!(place.button_color, 0x4D00_0000);
    assert!(near(place.center[0], 160.0 / 2400.0));
    assert!(near(place.center[1], 260.0 / 1080.0));
}

#[test]
fn a_zalith_layout_keeps_its_styles_and_leaves_out_what_has_no_match() {
    let layout = r#"{"info": {"name": {"default": "PvP", "matchQueue": []}},
      "layers": [
        {"name": "main", "uuid": "a1", "hide": false, "visibilityType": "in_game",
         "normalButtons": [
           {"text": {"default": "Jump"}, "position": {"x": 9500, "y": 9000},
            "buttonSize": {"type": "percentage", "widthDp": 50, "heightDp": 50,
                           "widthPercentage": 1400, "heightPercentage": 1400,
                           "widthReference": "screen_height", "heightReference": "screen_height"},
            "buttonStyle": "s1", "visibilityType": "always",
            "clickEvents": [{"type": "key", "key": "GLFW_KEY_SPACE"}]},
           {"text": {"default": "Attack"}, "position": {"x": 9500, "y": 6500},
            "buttonSize": {"type": "dp", "widthDp": 56, "heightDp": 56},
            "clickEvents": [{"type": "launcher_event", "key": "GLFW_MOUSE_BUTTON_LEFT"}],
            "isSwipple": true, "isPenetrable": true},
           {"text": {"default": "Hi"}, "position": {"x": 0, "y": 0},
            "buttonSize": {"type": "dp", "widthDp": 40, "heightDp": 40},
            "clickEvents": [{"type": "send_text", "key": "hi"}]}],
         "joystickButtons": [{"uuid": "j", "position": {"x": 500, "y": 9000},
                              "sizeType": "percentage", "sizePercentage": 3000}]},
        {"name": "build", "uuid": "b2", "hide": true,
         "normalButtons": [{"text": {"default": "Place"}, "position": {"x": 1, "y": 1},
                            "buttonSize": {"type": "dp", "widthDp": 40, "heightDp": 40},
                            "clickEvents": [{"type": "launcher_event", "key": "GLFW_MOUSE_BUTTON_RIGHT"}]}]}],
      "styles": [{"name": "Round", "uuid": "s1", "commonStyle": true,
                  "lightStyle": {"alpha": 0.9, "backgroundColor": 2147483648,
                                 "pressedBackgroundColor": 3012069512, "borderWidth": 1,
                                 "borderColor": 4294967295,
                                 "borderRadius": {"topStart": 100, "topEnd": 100,
                                                  "bottomEnd": 100, "bottomStart": 100}}}],
      "editorVersion": 12}"#;
    let converted = convert(layout.as_bytes(), "file").unwrap();
    assert_eq!(converted.source, Source::Zalith);
    assert_eq!(converted.name, "PvP");
    assert_eq!(converted.settings.custom_buttons.len(), 2);
    // The chat line, and the hidden layer's button.
    assert_eq!(converted.left_out, 2);

    let jump = button(&converted, "Jump");
    assert_eq!(jump.key, "key.keyboard.space");
    let place = jump.layouts[0];
    // The layer shows only in game.
    assert!(place.visible_in_game && !place.visible_in_menu);
    assert!(near(place.opacity, 0.9));
    assert_eq!(place.button_color, 0x8000_0000);
    assert_eq!(place.stroke_color, 0xFFFF_FFFF);
    assert_eq!(place.on_click_color, 3_012_069_512);
    assert_eq!(place.shape, 2);
    // 14 % of the height square, at 95 % and 90 % of the room left.
    let side = 0.14 * 1080.0;
    assert!(near(
        place.center[0],
        ((2400.0 - side) * 0.95 + side / 2.0) / 2400.0
    ));
    assert!(near(
        place.center[1],
        ((1080.0 - side) * 0.9 + side / 2.0) / 1080.0
    ));

    let attack = button(&converted, "Attack");
    assert_eq!(attack.key, "key.mouse.left");
    assert!(attack.layouts[0].swipeable && attack.layouts[0].passthrough);
    assert_eq!(attack.layouts[0].button_color, 0x8000_0000);

    assert_eq!(
        converted.settings.button_visibility[Control::Move as usize],
        1
    );
    let stick = converted.settings.layouts[0][Control::Move as usize];
    let side = 0.3 * 1080.0;
    assert!(near(
        stick.center[0],
        ((2400.0 - side) * 0.05 + side / 2.0) / 2400.0
    ));
    assert!(near(stick.size, 0.3));
    // Zalith's stick stays where it is, and its world only turns the camera.
    assert!(!converted.settings.dynamic_joystick);
    assert!(!converted.settings.crosshair_gestures);
}

#[test]
fn mojos_bundled_layout_shape_shows_every_button_by_its_key() {
    // As the default it ships: version 4 (GLFW keys), whole numbers, no visibility flags, no
    // joysticks, arrows for labels.
    let layout = r#"{"version": 4, "scaledAt": 100,
      "mControlDataList": [
        {"name": "▲", "keycodes": [87, 0, 0, 0], "dynamicX": "${margin} * 2 + ${width}",
         "dynamicY": "${bottom} - ${margin} * 3 - ${height} * 2", "width": 50, "height": 50,
         "opacity": 1, "bgColor": 1291845632, "strokeColor": -1, "strokeWidth": 0,
         "cornerRadius": 0, "isDynamicBtn": false, "isHideable": true},
        {"name": "GUI", "keycodes": [-2, 0, 0, 0], "dynamicX": "${margin}",
         "dynamicY": "${margin}", "width": 50, "height": 50}],
      "mDrawerDataList": []}"#;
    let converted = convert(layout.as_bytes(), "default").unwrap();
    assert_eq!(converted.source, Source::Pojav);
    assert_eq!(converted.left_out, 1);
    let up = &converted.settings.custom_buttons[0];
    assert_eq!(up.key, "key.keyboard.w");
    assert_eq!(
        up.custom_label, "W",
        "the arrow gives way to the key's short name"
    );
    assert!(up.layouts[0].visible_in_game && up.layouts[0].visible_in_menu);
    let keys = |key: &str| vec![key.to_owned()];
    // #1370: the D-pad's middle button showed "Left ...".
    assert_eq!(readable("◇", &keys("key.keyboard.left.shift")), "Shift");
    assert_eq!(readable(" ⬛ ", &keys("key.keyboard.space")), "Space");
    assert_eq!(readable("□", &keys("key.keyboard.right.control")), "Ctrl");
    assert_eq!(readable("▶", &keys("key.keyboard.page.down")), "Page Down");
    assert_eq!(readable("▲", &keys("key.mouse.left")), "");
    assert_eq!(readable("Jump ▲", &keys("key.keyboard.space")), "Jump ▲");
}

#[test]
fn a_zalith_style_with_corners_of_its_own_rounds_them_alike() {
    let corners =
        serde_json::json!({"topStart": 40, "topEnd": 0, "bottomEnd": 0, "bottomStart": 0});
    assert!(near(zalith_radius(&corners), 10.0));
    let even = serde_json::json!({"topStart": 40.0, "topEnd": 40.0, "bottomEnd": 40.0, "bottomStart": 40.0});
    assert!(near(zalith_radius(&even), 40.0));
    assert!(near(zalith_radius(&serde_json::json!({})), 0.0));
}

#[test]
fn older_zalith_colours_are_in_the_upper_half() {
    let style = serde_json::json!({"old": 0x8000_0000u64 << 32, "new": 0x8000_0000u64});
    assert_eq!(zalith_color(&style, "old"), Some(0x8000_0000));
    assert_eq!(zalith_color(&style, "new"), Some(0x8000_0000));
}

#[test]
fn a_layout_with_nothing_to_press_is_refused() {
    let layout = r#"{"version": 8, "mControlDataList": [{"keycodes": [-9, 0, 0, 0]}]}"#;
    assert!(convert(layout.as_bytes(), "menu").is_err());
    assert!(convert(b"{\"other\": 1}", "x").is_err());
    assert!(convert(b"not json", "x").is_err());
}

#[test]
fn the_files_it_takes_and_those_it_does_not() {
    let dir = temp("holds");
    let file = |name: &str, bytes: &[u8]| {
        let path = dir.join(name);
        std::fs::write(&path, bytes).unwrap();
        path
    };
    assert!(holds(&file("mojo.json", MOJO.as_bytes())));
    let zalith = r#"{"info": {}, "layers": [], "styles": [], "editorVersion": 12}"#;
    assert!(holds(&file("zalith.json", zalith.as_bytes())));
    // The game's own presets, any other JSON, text.
    let own = serde_json::to_vec(&Settings::default_goycontrol()).unwrap();
    assert!(!holds(&file("own.json", &own)));
    assert!(!holds(&file("list.json", b"[1, 2]")));
    assert!(!holds(&file("notes.txt", b"hello")));

    // Mojo's layouts with pictures: a zip of `layout.json` and the pictures.
    let zipped = |entries: &[(&str, &[u8])]| {
        let mut z = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for (name, data) in entries {
            z.start_file(*name, zip::write::SimpleFileOptions::default())
                .unwrap();
            z.write_all(data).unwrap();
        }
        z.finish().unwrap().into_inner()
    };
    let with_pictures = zipped(&[("layout.json", MOJO.as_bytes()), ("abc123", b"RIFF")]);
    assert!(holds(&file("pictures.json", &with_pictures)));
    assert_eq!(
        convert(&with_pictures, "pictures")
            .unwrap()
            .settings
            .custom_buttons
            .len(),
        3
    );
    let other_zip = zipped(&[("pack.mcmeta", b"{}")]);
    assert!(!holds(&file("pack.zip", &other_zip)));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn saved_it_is_a_goycontrol_preset_of_its_own() {
    let dir = temp("save");
    let converted = convert(MOJO.as_bytes(), "Mojo layout").unwrap();
    let (path, name) = converted.save(&dir).unwrap();
    assert_eq!(name, "Mojo layout");
    assert_eq!(
        path.parent(),
        Some(Settings::system_dir(&dir, ControlStyle::GoyControl).as_path())
    );
    let id = path.file_stem().unwrap().to_string_lossy().into_owned();
    let presets = Settings::list_presets(&dir, ControlStyle::GoyControl);
    assert!(
        presets
            .iter()
            .any(|p| p.id == id && p.name == "Mojo layout")
    );
    let loaded = Settings::load_preset(&dir, ControlStyle::GoyControl, &id);
    assert_eq!(loaded.custom_buttons.len(), 3);
    assert_eq!(loaded.button_visibility[Control::Move as usize], 2);
    assert_eq!(loaded.preset_description, "Imported from MojoLauncher");

    // The same layout again is a second preset.
    let (again, name) = converted.save(&dir).unwrap();
    assert_ne!(again, path);
    assert_eq!(name, "Mojo layout 2");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn positions_are_worked_out_as_the_controlmap_does() {
    let vars = [("right", 100.0), ("margin", 5.0)];
    assert_eq!(expression("${right} - ${margin}", &vars), Some(95.0));
    assert_eq!(expression("px(10) + 0.5 * 2", &[]), Some(28.5));
    assert_eq!(expression("dp(27.5)", &[]), Some(10.0));
    assert_eq!(expression("-2^2", &[]), Some(4.0));
    assert_eq!(expression("(1 + 2) * 3 % 4", &[]), Some(1.0));
    assert_eq!(expression("1e2 / 4", &[]), Some(25.0));
    assert_eq!(expression("abs(-3) + floor(2.7)", &[]), Some(5.0));
    assert_eq!(expression("2 *", &[]), None);
    assert_eq!(expression("unknown(1)", &[]), None);
    assert_eq!(expression("1 / 0", &[]), None);
}

/// Every layout in the folder STARLING_LAYOUTS converted, each dumped beside it as
/// `<file>.ours.json` (its buttons where the preset puts them), to draw and compare by hand.
#[test]
#[ignore]
fn dump_a_folder_of_layouts() {
    let Some(dir) = std::env::var_os("STARLING_LAYOUTS") else {
        return;
    };
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if !name.ends_with(".json") || name.ends_with(".ours.json") {
            continue;
        }
        let bytes = std::fs::read(&path).unwrap();
        let stem = path.file_stem().unwrap().to_string_lossy().into_owned();
        let dump = match convert(&bytes, &stem) {
            Err(e) => serde_json::json!({ "error": e }),
            Ok(c) => {
                let buttons: Vec<Value> = c
                    .settings
                    .custom_buttons
                    .iter()
                    .map(|b| {
                        let p = &b.layouts[0];
                        serde_json::json!({
                            "label": b.label(), "keys": b.active_tokens(),
                            "center": p.center, "size": p.size,
                            "w": p.width_ratio * p.size, "h": p.height_ratio * p.size,
                            "opacity": p.opacity, "fill": p.button_color, "stroke": p.stroke_color,
                            "shape": p.shape, "in_game": p.visible_in_game, "in_menu": p.visible_in_menu,
                            "toggle": p.toggleable, "swipe": p.swipeable, "pass": p.passthrough,
                        })
                    })
                    .collect();
                let mv = &c.settings.layouts[0][Control::Move as usize];
                serde_json::json!({
                    "source": c.source.name(), "name": c.name, "left_out": c.left_out,
                    "move_visible": c.settings.button_visibility[Control::Move as usize],
                    "move": { "center": mv.center, "size": mv.size },
                    "buttons": buttons,
                })
            }
        };
        std::fs::write(
            path.with_file_name(format!("{stem}.ours.json")),
            serde_json::to_string_pretty(&dump).unwrap(),
        )
        .unwrap();
    }
}

#[test]
fn mojo_scrolls_the_way_it_says_and_zalith_presses_mouse_keys() {
    // Mojo's "scroll up" turns the wheel down: the next hotbar slot.
    assert_eq!(pojav_key(-7, 4).as_deref(), Some("mouse.scroll.down"));
    assert_eq!(pojav_key(-8, 9).as_deref(), Some("mouse.scroll.up"));
    let event = |kind: &str, key: &str| serde_json::json!({"type": kind, "key": key});
    assert_eq!(
        zalith_event(&event("key", "GLFW_MOUSE_BUTTON_RIGHT")).as_deref(),
        Some("key.mouse.right")
    );
    assert_eq!(
        zalith_event(&event("key", "GLFW_KEY_E")).as_deref(),
        Some("key.keyboard.e")
    );
    assert_eq!(zalith_event(&event("send_text", "hi")), None);
}

#[test]
fn a_mojo_stick_stands_at_the_bottom_of_its_rectangle_and_stays_if_absolute() {
    let layout = r#"{"version": 9, "scaledAt": 100,
      "mControlDataList": [{"name": "E", "keycodes": [33, 0, 0, 0], "dynamicX": "${right}",
                            "dynamicY": "${margin}", "width": 50, "height": 50}],
      "mJoystickDataList": [{"dynamicX": "0", "dynamicY": "0", "width": 100, "height": 200,
                             "absolute": true}]}"#;
    let converted = convert(layout.as_bytes(), "tall").unwrap();
    let stick = converted.settings.layouts[0][Control::Move as usize];
    // 100 x 200 dp is 275 x 550 px: a 275 px stick at its bottom, its ring 206 px.
    assert!(near(stick.center[0], 137.5 / 2400.0), "{:?}", stick.center);
    assert!(
        near(stick.center[1], (550.0 - 137.5) / 1080.0),
        "{:?}",
        stick.center
    );
    assert!(near(stick.size, 0.75 * 275.0 / 1080.0));
    assert!(!converted.settings.dynamic_joystick);
}

#[test]
fn a_zalith_corner_is_a_share_of_the_shorter_side() {
    // 40 % of a 149 px button's height is 60 px, not 40 dp (110 px), a pill.
    let layout = r#"{"layers": [{"normalButtons": [
        {"text": {"default": "E"}, "position": {"x": 5000, "y": 5000}, "buttonStyle": "s",
         "buttonSize": {"type": "dp", "widthDp": 80, "heightDp": 54.2},
         "clickEvents": [{"type": "key", "key": "GLFW_KEY_E"}]}]}],
      "styles": [{"uuid": "s", "lightStyle": {"borderRadius":
         {"topStart": 40, "topEnd": 40, "bottomEnd": 40, "bottomStart": 40}}}],
      "editorVersion": 12}"#;
    let converted = convert(layout.as_bytes(), "round").unwrap();
    let place = button(&converted, "E").layouts[0];
    assert_eq!(place.shape, 0, "rounded corners, not a pill");
    assert!((place.roundness * DENSITY - 0.4 * 54.2 * DENSITY).abs() < 1.0);
}

#[test]
fn a_pressed_button_is_under_white_at_60() {
    // Mojo's 30 % black under white at 60 of 255.
    let p = pressed(0x4D00_0000);
    assert_eq!(p >> 24, 60 + 0x4D * 195 / 255);
    assert!((p & 0xFF) > 100, "{p:08X}");
    // An opaque colour keeps its alpha and lightens.
    assert_eq!(pressed(0xFF00_0000) >> 24, 0xFF);
}

#[test]
fn colours_come_in_the_order_the_controls_draw_them() {
    // Endiq's cyan borders came out yellow, a file's ARGB drawn as red in the low byte.
    assert_eq!(drawn(0xFF00_FFFF), 0xFFFF_FF00);
    assert_eq!(drawn(0x8012_3456), 0x8056_3412);
    let style = serde_json::json!({"cyan": 0xFF00_FFFFu64, "black_old": 0xFF00_0000u64 << 32});
    assert_eq!(zalith_color(&style, "cyan"), Some(0xFFFF_FF00));
    assert_eq!(zalith_color(&style, "black_old"), Some(0xFF00_0000));
    let button = serde_json::json!({"strokeColor": -16_711_681i64});
    assert_eq!(pojav_color(&button, "strokeColor"), Some(0xFFFF_FF00));
}

#[test]
fn a_controlmap_joystick_keeps_its_colours() {
    let stick = serde_json::json!({
        "bgColor": 0x80FF_0000u32, "strokeColor": -1, "strokeWidth": 3.0, "opacity": 0.5
    });
    let style = pojav_stick_style(&stick);
    assert_eq!(style.base_color, 0x8000_00FF);
    assert_eq!(style.base_stroke_color, 0xFFFF_FFFF);
    assert_eq!(style.base_stroke, 3.0);
    assert_eq!((style.base_opacity, style.stick_opacity), (0.5, 0.5));
    assert_eq!(style.stick_color, 0xFF00_0000);
}
