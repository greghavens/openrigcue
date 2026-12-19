use super::*;
use crate::import::configobj;
use crate::import::migrate::{migrate, LegacyLayouts, Platform};
use crate::import::shipped::ShippedData;
use crate::import::value::{parse_py_float, parse_py_int, str2bool};
use crate::tunes::ShakerLayouts;

#[test]
fn typed_integer_ui_settings_write_integral_native_text() {
    let settings = Settings::default();
    let raw = settings.native_snapshot();
    for (section, keys) in [
        ("CUSTOM_FEATURES", &["smoothing_slider_step", "dams_tl_max_auto_smoothing"][..]),
        (
            "MOTIONBOX",
            &[
                "soft_crash_factor",
                "auto_smoothing_slider",
                "gear_smoothing_min_delta",
                "overall_smoothing_map_min_slider",
                "overall_smoothing_map_max_slider",
            ][..],
        ),
        (
            "MOTION_COMPENSATION",
            &[
                "height",
                "surge_horizontal_stroke",
                "mm_distance_left_right",
                "mm_distance_front_back",
                "vertical_actuators_stroke",
                "surge_factor",
                "surge_horizontal_factor",
                "sway_factor",
                "yaw_factor",
                "roll_factor",
                "pitch_factor",
            ][..],
        ),
        ("BELT_TENSIONER", &["belt_calibration_factor", "belt_calibration_retraction"][..]),
    ] {
        for key in keys {
            let value = raw.get(section).unwrap().item(key).unwrap();
            assert!(value.as_str().and_then(parse_py_int).is_some(), "{section}.{key}: {value:?}");
        }
    }
    for (input, expected) in [
        (serde_json::json!(-0.0), "0"),
        (serde_json::json!(9007199254740993_i64), "9007199254740993"),
        (serde_json::json!(1.5), "1.5"),
        (serde_json::json!("1.0"), "1.0"),
    ] {
        let edited = settings.apply_ui_patch(&serde_json::json!({"features":{"smoothing_slider_step":input}})).unwrap();
        assert_eq!(
            edited.native_snapshot().get("CUSTOM_FEATURES").unwrap().item("smoothing_slider_step").unwrap(),
            &LegacyValue::from(expected)
        );
    }
    let original = configobj::parse("[CUSTOM_FEATURES]\nsmoothing_slider_step = 1.0\n").unwrap();
    let retained = Settings::from_legacy(&original).0;
    assert_eq!(retained.native_snapshot(), original, "native text is not a typed edit");
}

fn old_typed_integer_fixture(dir: &paths::ConfigDir) -> Vec<u8> {
    let config = Configuration::first_run();
    config.save(dir).unwrap();
    config.settings.save(&dir.old_settings_file()).unwrap();
    let text = std::fs::read_to_string(dir.settings_file()).unwrap();
    let text = text.replace("smoothing_slider_step = 1\n", "smoothing_slider_step = 1.0\n");
    std::fs::write(dir.settings_file(), text.as_bytes()).unwrap();
    std::fs::File::open(dir.old_settings_file())
        .unwrap()
        .set_times(
            std::fs::FileTimes::new()
                .set_modified(std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1)),
        )
        .unwrap();
    text.into_bytes()
}

#[test]
fn legacy_typed_integer_recovery_requires_exact_value_and_provenance() {
    let temp = tempfile::tempdir().unwrap();
    let dir = paths::ConfigDir::at(temp.path());
    let original = old_typed_integer_fixture(&dir);
    let mut settings = Settings::load_ini_only(&dir.settings_file()).unwrap();
    assert!(settings.recover_legacy_typed_integers(&dir.settings_file(), &dir.old_settings_file()));
    assert_eq!(
        settings.native_snapshot().get("CUSTOM_FEATURES").unwrap().item("smoothing_slider_step").unwrap(),
        &LegacyValue::from("1")
    );
    assert_eq!(std::fs::read(dir.settings_file()).unwrap(), original, "recovery helper is read-only");
    std::fs::write(dir.old_settings_file(), "version = 1\n[features]\nsmoothing_slider_step = 1.0\n[shortcuts]\nbindings = 17\n[leds]\nsegments = 'invalid'\n").unwrap();
    std::fs::File::open(dir.old_settings_file())
        .unwrap()
        .set_times(std::fs::FileTimes::new().set_modified(std::time::SystemTime::UNIX_EPOCH))
        .unwrap();
    let mut unrelated = Settings::load_ini_only(&dir.settings_file()).unwrap();
    assert!(unrelated.recover_legacy_typed_integers(&dir.settings_file(), &dir.old_settings_file()));
    settings.edit_native(|raw| {
        raw.get_mut("CUSTOM_FEATURES").unwrap().as_dict_mut().unwrap().insert("smoothing_slider_step", "2.0".into());
    });
    assert!(!settings.recover_legacy_typed_integers(&dir.settings_file(), &dir.old_settings_file()));
    for old in [
        "version = 2\n[features]\nsmoothing_slider_step = 1.0\n",
        "version = 1\n[features]\nsmoothing_slider_step = 1\n",
        "version = 1\n[features]\n",
    ] {
        std::fs::write(dir.old_settings_file(), old).unwrap();
        std::fs::File::open(dir.old_settings_file())
            .unwrap()
            .set_times(std::fs::FileTimes::new().set_modified(std::time::SystemTime::UNIX_EPOCH))
            .unwrap();
        let mut settings = Settings::load_ini_only(&dir.settings_file()).unwrap();
        assert!(!settings.recover_legacy_typed_integers(&dir.settings_file(), &dir.old_settings_file()), "{old}");
    }
    std::fs::write(dir.old_settings_file(), "version = 1\n[features]\nsmoothing_slider_step = 1.0\n").unwrap();
    std::fs::File::open(dir.old_settings_file())
        .unwrap()
        .set_times(
            std::fs::FileTimes::new().set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(5)),
        )
        .unwrap();
    let mut settings = Settings::load_ini_only(&dir.settings_file()).unwrap();
    assert!(
        !settings.recover_legacy_typed_integers(&dir.settings_file(), &dir.old_settings_file()),
        "newer TOML cannot identify old output"
    );
}

#[test]
fn legacy_typed_integer_start_preserves_backup_and_other_ini_bytes() {
    let temp = tempfile::tempdir().unwrap();
    let dir = paths::ConfigDir::at(temp.path());
    let original = old_typed_integer_fixture(&dir);
    let opened = Configuration::open_for(&dir, Platform::Windows).unwrap();
    assert!(opened.reset.is_none());
    let backup = dir.root().join("config.ini.before-typed-integer-recovery");
    assert_eq!(std::fs::read(&backup).unwrap(), original);
    // The repair also writes the whole-number boost thresholds the first run stored as "15.0".
    let expected = String::from_utf8(original)
        .unwrap()
        .replace("smoothing_slider_step = 1.0\n", "smoothing_slider_step = 1\n")
        .replace("boost_threshold = 15.0\n", "boost_threshold = 15\n");
    assert_eq!(std::fs::read_to_string(dir.settings_file()).unwrap(), expected);
    std::fs::write(&backup, b"earlier recovery backup").unwrap();
    Configuration::open_for(&dir, Platform::Windows).unwrap();
    assert_eq!(std::fs::read(&backup).unwrap(), b"earlier recovery backup");
}

#[test]
fn legacy_typed_integer_backup_failure_never_enters_windows_reset() {
    let temp = tempfile::tempdir().unwrap();
    let dir = paths::ConfigDir::at(temp.path());
    let original = old_typed_integer_fixture(&dir);
    let profiles = std::fs::read(dir.profiles_file()).unwrap();
    let metadata = std::fs::read(dir.metadata_file()).unwrap();
    std::fs::create_dir(dir.root().join("config.ini.before-typed-integer-recovery")).unwrap();
    assert!(Configuration::open_for(&dir, Platform::Windows).is_err());
    assert_eq!(std::fs::read(dir.settings_file()).unwrap(), original);
    assert_eq!(std::fs::read(dir.profiles_file()).unwrap(), profiles);
    assert_eq!(std::fs::read(dir.metadata_file()).unwrap(), metadata);
    assert!(!dir.root().join(RESET_FILE).exists());
}

#[test]
fn legacy_typed_integer_preflight_leaves_unrelated_parse_errors_to_startup() {
    let temp = tempfile::tempdir().unwrap();
    let dir = paths::ConfigDir::at(temp.path());
    std::fs::write(dir.settings_file(), b"[APP\ninvalid = [\n").unwrap();
    configuration::preserve_typed_integer_recovery_input(&dir).unwrap();
    std::fs::write(dir.old_settings_file(), b"version = 1\n[features]\nsmoothing_slider_step = 1.0\n").unwrap();
    configuration::preserve_typed_integer_recovery_input(&dir).unwrap();
    assert!(!dir.root().join("config.ini.before-typed-integer-recovery").exists());
}

/// The explicit defaults equal what the migration chain produces from the template on a
/// first installation (Windows branch, the default platform): every
/// section, every key.
#[test]
fn defaults_equal_migrated_template() {
    let data = ShippedData::get();
    let mut state = data.fresh_install_state();
    migrate(&mut state, &data.sources(Platform::Windows, &LegacyLayouts::Absent)).unwrap();
    let (migrated, warnings) = Settings::from_legacy(&state.config);
    let defaults = Settings::default();
    assert_eq!(migrated.app, defaults.app);
    assert_eq!(migrated.shakers, defaults.shakers);
    assert_eq!(migrated.wind, defaults.wind);
    assert_eq!(migrated.motion, defaults.motion);
    assert_eq!(migrated.dof_reality, defaults.dof_reality);
    assert_eq!(migrated.prosimu, defaults.prosimu);
    assert_eq!(migrated.yaw_vr, defaults.yaw_vr);
    assert_eq!(migrated.pt_actuator, defaults.pt_actuator);
    assert_eq!(migrated.thanos, defaults.thanos);
    assert_eq!(migrated.vnm, defaults.vnm);
    assert_eq!(migrated.simtech, defaults.simtech);
    assert_eq!(migrated.network_ports, defaults.network_ports);
    assert_eq!(migrated.features, defaults.features);
    assert_eq!(migrated.leds, defaults.leds);
    assert_eq!(migrated.compensation, defaults.compensation);
    assert_eq!(migrated.belt, defaults.belt);
    assert_eq!(migrated.hud, defaults.hud);
    assert_eq!(migrated.iflag, defaults.iflag);
    assert_eq!(migrated.sim3d, defaults.sim3d);
    assert_eq!(migrated.hapticr, defaults.hapticr);
    assert_eq!(migrated.magicbox, defaults.magicbox);
    assert_eq!(migrated.symprojects, defaults.symprojects);
    assert_eq!(migrated, defaults);
    let unexpected: Vec<_> = warnings.iter().filter(|w| !w.is_ignored_key()).collect();
    assert!(unexpected.is_empty(), "{unexpected:?}");
    let not_ported: Vec<&str> = warnings.iter().map(|w| w.location.as_str()).collect();
    assert_eq!(
        not_ported,
        [
            "APP.uuid",
            "APP.enable_cloud_backup",
            "APP.marketing_notifications",
            "APP.show_deactivate_license_button",
            "APP.config_file_version",
            "APP.first_time_installation",
            "INTELLIBOX.config_file_version",
            "APP.window_with"
        ]
    );
}

/// Reading a version-412 `config.ini`: every scalar is a
/// string, booleans in any accepted spelling, lists comma-separated.
#[test]
fn converts_a_configobj_file() {
    let text = "[APP]\nconfig_file_version = 412\nfirst_time_installation = no\nlog_level = 10\nmeasurement_unit = M\n\
        window_width = 1600\npixel_ratio = 1.25\nx_button_exit = False\nallowed_com_ports = /dev/ttyUSB1, /dev/ttyUSB2\n\
        uuid = abc\n[MOTIONBOX]\nmodel = P3\nrefresh_rate = 30\nboost_multiplier = 2.0\n[[axis_assignment]]\n0 = Pitch\n1 = Roll\n\
        [LED]\nsegment1_type = RF\nsegment1_color = 1, 2, 3\n[NETWORK_PORT]\ndirt = 20777\ngta5 = 20777\n\
        [Yaw VR]\n6dof_mode = no\n[CUSTOM_FEATURES]\n4dvideo_editor_mode = yes\ndams_rear_tl_a = 1.5\n\
        [PORT_FORWARDING]\ndirt = 192.168.1.20:20777,\n[MOTION_COMPENSATION]\ntype = W\n[[surge]]\noffset = 2.5\nenabled = True\nreverse = False\n";
    let config = configobj::parse(text).unwrap();
    let (s, warnings) = Settings::from_legacy(&config);
    assert_eq!(s.app.log_level, 10);
    assert_eq!(s.app.speed_unit, MeasurementUnit::MilesPerHour);
    assert_eq!(s.app.window_width, 1600);
    assert_eq!(s.app.device_pixel_ratio, 1.25);
    assert!(!s.app.close_button_quits);
    assert_eq!(s.app.allowed_serial_ports, ["/dev/ttyUSB1", "/dev/ttyUSB2"]);
    assert_eq!(s.motion.model, "P3");
    assert_eq!(s.motion.motor_axes["0"], "Pitch");
    assert_eq!(s.leds.segments[0].kind, SegmentKind::RpmFlag);
    assert_eq!(s.leds.segments[0].color, [1, 2, 3]);
    assert_eq!(s.leds.segments[1], LedSettings::default().segments[1], "missing keys keep defaults");
    assert_eq!(s.network_ports.get("dirt"), Some(20777));
    assert_eq!(s.network_ports.get("gta5"), Some(20777));
    assert!(!s.yaw_vr.six_dof_mode);
    assert_eq!(s.features.dams_rear_traction_loss_a, Some(1.5));
    assert_eq!(s.port_forwarding["dirt"], ["192.168.1.20:20777"]);
    assert_eq!(s.compensation.sensor, CompensationSensor::Witmotion);
    assert_eq!(s.compensation.surge, CompensationAxis { offset: 2.5, enabled: true, reverse: false });
    assert!(warnings.iter().any(|w| w.location == "APP.uuid"));
    assert!(warnings.iter().any(|w| w.location == "SHAKEBOX" && w.message.contains("section missing")));
}

#[test]
fn native_ini_keeps_raw_values_and_unknown_keys_when_another_setting_changes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.ini");
    std::fs::write(&path, "[APP]\nconfig_file_version = 412\nfirst_time_installation = no\nlog_level = invalid\nstartup_page = Wind\nunknown = 'a,b',\n[SHORTCUTS]\nz_keys = ctrl+z\na_keys = ctrl+a\n[LED]\nsegment1_color = 1, 2, 3\n").unwrap();
    let mut settings = Settings::load(&path).unwrap();
    settings.app.start_page = "Motion".into();
    settings.save(&path).unwrap();
    let raw = crate::import::configobj::parse(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let app = raw.get("APP").unwrap().as_dict().unwrap();
    assert_eq!(app.get("log_level"), Some(&"invalid".into()));
    assert_eq!(app.get("startup_page"), Some(&"Motion".into()));
    assert_eq!(app.get("unknown"), Some(&LegacyValue::List(vec!["a,b".into()])));
    assert_eq!(raw.get("SHORTCUTS").unwrap().as_dict().unwrap().str_keys(), ["z_keys", "a_keys"]);
    assert_eq!(
        app.str_keys(),
        ["config_file_version", "first_time_installation", "log_level", "startup_page", "unknown"]
    );
}

#[test]
fn stored_old_native_ini_runs_the_remaining_migrations_in_the_product() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = super::paths::ConfigDir::at(tmp.path());
    let data = ShippedData::get();
    std::fs::write(dir.settings_file(), crate::import::configobj::encode(&data.template_config).unwrap()).unwrap();
    crate::import::sqlitedict::replace_table(&dir.profiles_file(), "unnamed", &data.template_profiles).unwrap();
    let opened = Configuration::open_for(&dir, Platform::Windows).unwrap();
    assert!(opened.first_installation);
    assert_eq!(opened.configuration, Configuration::first_run());
    assert_eq!(Settings::load(&dir.settings_file()).unwrap(), opened.configuration.settings);
}

/// A different value of the same kind: booleans flip (also as yes/no text), numbers grow by
/// one, other text gets a suffix, a list's last item changes (an empty list gets one).
fn perturbed(value: &LegacyValue) -> LegacyValue {
    match value {
        LegacyValue::Bool(b) => LegacyValue::Bool(!b),
        LegacyValue::Int(i) => LegacyValue::Int(i + 1),
        LegacyValue::Float(f) => LegacyValue::Float(f + 1.0),
        LegacyValue::Str(s) => LegacyValue::Str(match (str2bool(s), parse_py_int(s), parse_py_float(s)) {
            (Some(b), _, _) => if b { "no" } else { "yes" }.to_owned(),
            (None, Some(i), _) => (i + 1).to_string(),
            (None, None, Some(f)) => (f + 1.0).to_string(),
            (None, None, None) => format!("{s}x"),
        }),
        LegacyValue::List(items) => {
            let mut items = items.clone();
            match items.last_mut() {
                Some(last) => *last = perturbed(last),
                None => items.push(LegacyValue::Str("x".into())),
            }
            LegacyValue::List(items)
        }
        _ => LegacyValue::Str("x".into()),
    }
}

/// Paths of the scalar and list entries of a section; subsections are descended into.
fn leaf_paths(dict: &Dict, prefix: &[String], out: &mut Vec<Vec<String>>) {
    for (key, value) in dict.iter() {
        let mut path = prefix.to_vec();
        path.push(key.to_text());
        match value {
            LegacyValue::Dict(sub) => leaf_paths(sub, &path, out),
            _ => out.push(path),
        }
    }
}

fn leaf_mut<'a>(config: &'a mut Dict, section: &str, path: &[String]) -> &'a mut LegacyValue {
    let mut value = config.get_mut(section).unwrap();
    for key in path {
        value = value.as_dict_mut().unwrap().get_mut(key).unwrap();
    }
    value
}

/// Every key the migration chain leaves in config.ini reaches a settings field under openrigcue's own
/// names: changing its value changes the converted settings, or the value is reported for that
/// key. Only the keys listed as unused are exempt.
#[test]
fn every_migrated_config_key_is_carried_over() {
    every_migrated_config_key_is_carried_over_on(Platform::Windows);
    every_migrated_config_key_is_carried_over_on(Platform::Linux);
}

fn every_migrated_config_key_is_carried_over_on(platform: Platform) {
    let data = ShippedData::get();
    let mut state = data.fresh_install_state();
    migrate(&mut state, &data.sources(platform, &LegacyLayouts::Absent)).unwrap();
    let (base, _) = Settings::from_legacy(&state.config);
    let mut dropped = Vec::new();
    let mut probed = 0;
    for (section_key, section) in state.config.iter() {
        let section_name = section_key.to_text();
        let mut paths = Vec::new();
        leaf_paths(section.as_dict().unwrap(), &[], &mut paths);
        for path in paths {
            if NOT_PORTED.contains(&(section_name.as_str(), path[0].as_str())) {
                continue;
            }
            let mut config = state.config.clone();
            let leaf = leaf_mut(&mut config, &section_name, &path);
            *leaf = perturbed(leaf);
            let (mut settings, warnings) = Settings::from_legacy(&config);
            let location = format!("{section_name}.{}", path[0]);
            let reported = warnings.iter().any(|w| w.location == location);
            if settings == base && !reported {
                dropped.push(format!("{section_name}.{}", path.join(".")));
            }
            settings.retain_source(&base);
            let reloaded = Settings::from_legacy(&settings.native_snapshot()).0;
            assert_eq!(reloaded, settings, "native write-back for {section_name}/{}", path.join("/"));
            probed += 1;
        }
    }
    assert!(probed > 600, "{probed} keys probed");
    assert!(dropped.is_empty(), "keys without a settings field: {dropped:?}");
}

/// Start with migration: the first start writes the first-run configuration of
/// the platform and reports the first installation; the next start reads it back and does not.
#[test]
fn first_start_writes_the_configuration() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = super::paths::ConfigDir::at(tmp.path().join("config"));
    let first = Configuration::open_for(&dir, Platform::Linux).unwrap();
    assert!(first.first_installation);
    assert_eq!(&first.configuration, crate::import::first_run_for(Platform::Linux));
    assert!(dir.settings_file().is_file() && dir.metadata_file().is_file());
    let second = Configuration::open_for(&dir, Platform::Windows).unwrap();
    assert!(!second.first_installation);
    assert_eq!(second.configuration, first.configuration, "the stored files, not the Windows first run");
}

fn stored(platform: Platform) -> (tempfile::TempDir, super::paths::ConfigDir) {
    let tmp = tempfile::tempdir().unwrap();
    let dir = super::paths::ConfigDir::at(tmp.path().join("config"));
    crate::import::first_run_for(platform).save(&dir).unwrap();
    // A completed startup has opened its cache dictionary too.
    crate::import::sqlitedict::ensure_table(&dir.metadata_file(), "cache").unwrap();
    (tmp, dir)
}

/// The start fails when the selected layout is not in the shakers table (here the
/// template `metadata.db` replaced a missing one) or `profile.db` has no `emulator`, with the corrupted-file
/// text. The Windows platform then writes `reset.txt`, deletes the files and starts again from
/// the templates; the Linux platform stops.
#[test]
fn failed_start_resets_on_windows_and_stops_on_linux() {
    for platform in [Platform::Windows, Platform::Linux] {
        let (_tmp, dir) = stored(platform);
        std::fs::remove_file(dir.metadata_file()).unwrap();
        let result = Configuration::open_for(&dir, platform);
        match platform {
            Platform::Windows => {
                let opened = result.unwrap();
                assert!(opened.first_installation);
                let expected = format!(
                    "{} file is corrupted. Please delete it and restart OpenRigCue. More info: check {} \
                     or open OpenRigCue Help from the application header. Error message: \
                     '1 Speaker - Center'",
                    dir.settings_file().display(),
                    dir.root().join("log.txt").display()
                );
                assert_eq!(opened.reset.as_deref(), Some(expected.as_str()));
                assert!(!dir.root().join(RESET_FILE).exists(), "reset_config_files deletes it");
                assert_eq!(&opened.configuration, crate::import::first_run_for(platform));
                assert_eq!(&Configuration::load_for(&dir, platform).unwrap(), crate::import::first_run_for(platform));
            }
            Platform::Linux => {
                let error = result.unwrap_err();
                assert!(
                    matches!(&error, StartFailure::MissingSpeakerLayout { layout, .. } if layout == "SRS UShake6"),
                    "{error}"
                );
                assert!(error.to_string().ends_with("Error message: 'SRS UShake6'"), "{error}");
                assert_eq!(read_shaker_layouts(&dir), ShakerLayouts::default(), "the template table was written");
                assert!(!dir.root().join(RESET_FILE).exists());
            }
        }
    }

    let (_tmp, dir) = stored(Platform::Windows);
    crate::import::sqlitedict::delete_item(&dir.profiles_file(), "unnamed", "emulator").unwrap();
    let opened = Configuration::open_for(&dir, Platform::Windows).unwrap();
    assert!(opened.reset.unwrap().ends_with("Error message: 'emulator'"));
    assert!(crate::import::sqlitedict::read_table(&dir.profiles_file(), "unnamed").unwrap().contains("emulator"));
    assert_eq!(&opened.configuration, crate::import::first_run());

    let (_tmp, dir) = stored(Platform::Linux);
    crate::import::sqlitedict::delete_item(&dir.profiles_file(), "unnamed", "emulator").unwrap();
    assert!(matches!(Configuration::open_for(&dir, Platform::Linux), Err(StartFailure::MissingEmulatorTune { .. })));
}

fn read_shaker_layouts(dir: &super::paths::ConfigDir) -> ShakerLayouts {
    Configuration::load(dir).unwrap().shaker_layouts
}

/// SRS wrote these as whole numbers and the motion code reads several back with int(), which refuses "30.0".
/// Only the two it stores as decimals keep a ".0".
#[test]
fn default_settings_write_whole_numbers_without_a_decimal_point() {
    let raw = Settings::default().native_snapshot();
    let mut decimal = Vec::new();
    for (section, fields) in raw.iter() {
        let Some(fields) = fields.as_dict() else { continue };
        for (key, value) in fields.iter() {
            let Some(text) = value.as_str() else { continue };
            let whole = text.strip_suffix(".0").is_some_and(|digits| parse_py_int(digits).is_some());
            if whole && !matches!(key.to_text().as_str(), "soft_crash_threshold" | "boost_multiplier") {
                decimal.push(format!("{}.{} = {text}", section.to_text(), key.to_text()));
            }
        }
    }
    assert!(decimal.is_empty(), "{decimal:#?}");
}
