//! The UI mount: the UI application (`openrigcue_ui::app::MyApp`) runs in this program, on its own threads, and
//! reaches the service through direct function calls.
//! The page, its websocket and the static files are served at `/`.

use std::sync::{Arc, OnceLock};

use openrigcue_model::native_value::LegacyValue;

use axum::body::{to_bytes, Bytes};
use axum::http::header;
use axum::Router;
use openrigcue_ui::backend::{Backend, Failure, HardwareNotification, HardwareNotificationState, Method};
use openrigcue_ui::host::UiHost;
use serde_json::Value;

use super::ApiContext;

/// The service API as the UI calls it.
struct DaemonBackend {
    context: ApiContext,
    runtime: Runtime,
    ui: Arc<super::ui_state::UiServices>,
}

/// The runtime the calls run on: the server's, or (outside one) a runtime of the backend's own.
enum Runtime {
    Handle(tokio::runtime::Handle),
    Own(OnceLock<tokio::runtime::Runtime>),
}

impl Runtime {
    fn block_on<F: std::future::Future>(&self, future: F) -> Option<F::Output> {
        match self {
            Runtime::Handle(handle) => Some(handle.block_on(future)),
            Runtime::Own(cell) => {
                let runtime = match cell.get() {
                    Some(runtime) => runtime,
                    None => {
                        let runtime =
                            tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().ok()?;
                        let _ = cell.set(runtime);
                        cell.get()?
                    }
                };
                Some(runtime.block_on(future))
            }
        }
    }
}

impl DaemonBackend {
    fn assign_native_field(
        tune: &mut openrigcue_model::native_value::LegacyValue,
        path: &[&str],
        value: openrigcue_model::native_value::LegacyValue,
    ) -> Result<(), Failure> {
        let (key, tail) =
            path.split_first().ok_or_else(|| Failure { status: 500, detail: "ValueError: empty tune path".into() })?;
        if tail.is_empty() {
            return tune
                .assign_item(key, value)
                .map_err(|detail| Failure { status: 500, detail: format!("TypeError: {detail}") });
        }
        // Read the intermediate parent through `item_owned` so a live profile Object alias keeps the same
        // child handle; the error class is that of a failed key lookup on the tune.
        let mut parent = tune.item_owned(key).map_err(|detail| Failure {
            status: 500,
            detail: format!("{}: {detail}", if tune.resolved().as_dict().is_some() { "KeyError" } else { "TypeError" }),
        })?;
        Self::assign_native_field(&mut parent, tail, value)?;
        tune.assign_item(key, parent).map_err(|detail| Failure { status: 500, detail: format!("TypeError: {detail}") })
    }

    fn send(&self, method: Method, path: &str, body: Bytes) -> Result<Value, Failure> {
        let (status, _, bytes) = self.raw(method, path, body)?;
        let value: Value =
            if bytes.is_empty() { Value::Null } else { serde_json::from_slice(&bytes).unwrap_or(Value::Null) };
        if status.is_success() {
            Ok(value)
        } else {
            // A failure the service wrote as a sentence with values reaches the UI in the selected language;
            // every other detail is passed as it is (the UI looks a fixed text up where it shows one).
            let detail = match value.get("sentence").and_then(Value::as_str) {
                Some(sentence) => self.ui.translate_sentence(sentence),
                None => value
                    .get("detail")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .unwrap_or_else(|| String::from_utf8_lossy(&bytes).into_owned()),
            };
            Err(Failure { status: status.as_u16(), detail })
        }
    }

    /// One in-process call: status, `Content-Disposition` file name and body.
    fn raw(
        &self,
        method: Method,
        path: &str,
        body: Bytes,
    ) -> Result<(axum::http::StatusCode, String, Vec<u8>), Failure> {
        let context = self.context.clone();
        let response = self
            .runtime
            .block_on(async move {
                let response = super::direct::call(context, method, path, body).await;
                let status = response.status();
                let file_name = response
                    .headers()
                    .get(header::CONTENT_DISPOSITION)
                    .and_then(|v| v.to_str().ok())
                    .and_then(|v| v.split_once("filename=\"").map(|(_, rest)| rest.trim_end_matches('"').to_owned()))
                    .unwrap_or_default();
                let bytes = to_bytes(response.into_body(), usize::MAX)
                    .await
                    .map_err(|e| Failure { status: 500, detail: e.to_string() })?;
                Ok::<_, Failure>((status, file_name, bytes.to_vec()))
            })
            .ok_or_else(|| Failure { status: 500, detail: "no runtime".to_owned() })??;
        Ok(response)
    }
}

impl Backend for DaemonBackend {
    fn telemetry_all_channels(&self) -> bool {
        self.context.telemetry.shows_all_channels()
    }

    fn assign_telemetry_plot(&self, channel: &str) -> Result<(), Failure> {
        self.context.state.controls.write().telemetry.plot_channel = Some(channel.into());
        Ok(())
    }

    fn clear_telemetry_history(&self) -> Result<(), Failure> {
        self.context.telemetry.clear_history();
        Ok(())
    }

    fn set_telemetry_reset(&self, reset: bool) -> Result<(), Failure> {
        self.context.state.controls.write().telemetry.reset_min_max = reset;
        Ok(())
    }

    fn reset_telemetry(&self) -> Result<(), Failure> {
        self.context.telemetry.reset_extremes();
        self.set_telemetry_reset(true)
    }

    fn hardware_parameter(&self, name: &str) -> Result<LegacyValue, Failure> {
        match name {
            "intellibox_model" => Ok(self.context.accessories.intellibox_model().into()),
            "intellibox_version" => Ok(self.context.accessories.intellibox_version().into()),
            "belt_model" | "belt_version" | "belt_sn" => {
                let identity = self.context.accessories.belt_identity();
                Ok(match (name, identity) {
                    ("belt_model", Some(identity)) => identity.model.into(),
                    ("belt_version", Some(identity)) => identity.version.into(),
                    ("belt_sn", Some(identity)) => identity.serial.into(),
                    ("belt_model" | "belt_sn", None) => "".into(),
                    _ => (-1).into(),
                })
            }
            "motion_warning" => Ok(self.context.state.motion.read().warning.clone().into()),
            "motion_error" => Ok(self.context.state.motion.read().error.into()),
            "axis_assignment_status" => {
                Ok(self.context.state.motion.read().assignment.as_ref().is_some_and(|a| a.status).into())
            }
            _ => openrigcue_ui::backend::hardware_parameter_from_backend(self, name),
        }
    }

    fn native_tune(&self) -> Result<openrigcue_model::native_value::LegacyValue, Failure> {
        Ok(self.context.state.profile.read().native_tune())
    }

    fn test_shaker_effect(&self, key: &str, current: &LegacyValue, test: &LegacyValue) -> Result<(), Failure> {
        let effect = openrigcue_effects::shakers::Effect::ALL
            .into_iter()
            .find(|effect| effect.key() == key)
            .ok_or_else(|| Failure {
                status: 500,
                detail: format!("KeyError: {}", openrigcue_model::python_repr::repr_str(key)),
            })?;
        // The listener producers use strings; the service represents
        // 'none' with Option::None. No extra session/soundcard read belongs here.
        let listener = |value: &LegacyValue| match value {
            LegacyValue::Str(value) if value == "none" => Ok(None),
            LegacyValue::Str(value) => Ok(Some(value.clone())),
            _ => Err(Failure { status: 500, detail: "TypeError: listener_running is not a string".into() }),
        };
        crate::shakers::test_effect_with_listeners(
            &self.context.state,
            &self.context.shakers,
            effect,
            listener(current)?,
            listener(test)?,
        )
        .map_err(|error| Failure { status: 500, detail: error.detail() })
    }

    fn test_shaker_speaker(&self, name: &str) -> Result<(), Failure> {
        use openrigcue_effects::shakers::Speaker;
        let speaker = match name {
            "FL" => Speaker::FrontLeft,
            "FR" => Speaker::FrontRight,
            "CE" => Speaker::Center,
            "SUB" => Speaker::Sub,
            "RL" => Speaker::RearLeft,
            "RR" => Speaker::RearRight,
            _ => return Err(Failure { status: 500, detail: format!("KeyError: {name:?}") }),
        };
        crate::shakers::test_sound(&self.context.state, &self.context.shakers, speaker)
            .map_err(|error| Failure { status: 500, detail: format!("{}: {}", error.class, error.message) })
    }

    fn intellitune_samples(&self) -> Result<openrigcue_model::native_value::LegacyValue, Failure> {
        Ok(openrigcue_model::native_value::LegacyValue::Dict(
            self.context.telemetry.intellitune_snapshot().native_values().clone(),
        ))
    }

    fn clear_intellitune_samples(&self) -> Result<(), Failure> {
        self.context.telemetry.take_intellitune();
        Ok(())
    }

    fn set_intellitune_capture(&self, capture: bool) -> Result<(), Failure> {
        self.context.state.controls.write().telemetry.intellitune_capture = capture;
        Ok(())
    }

    fn telemetry_history(&self) -> Result<openrigcue_model::native_value::LegacyValue, Failure> {
        Ok(openrigcue_model::native_value::LegacyValue::List(
            self.context.telemetry.history_snapshot().into_iter().collect(),
        ))
    }

    fn accessory_status(&self, name: &str) -> Result<openrigcue_model::native_value::LegacyValue, Failure> {
        use openrigcue_effects::accessories::port_scan::Device;
        if name == "iflag_firmware" {
            return Ok(self.context.accessories.iflag_version());
        }
        if name == "hud" {
            return Ok(self.context.accessories.hud.status().text().into());
        }
        let (key, port) = name.strip_suffix("_port").map_or((name, false), |key| (key, true));
        let device = match key {
            "intellibox" => Device::Intellibox,
            "belt" => Device::Belt,
            "hapticr" => Device::HaptiCr,
            "sim3d" => Device::Sim3d,
            "iflag" => Device::IFlag,
            "compensation" => Device::MotionCompensation,
            _ => return Err(Failure { status: 500, detail: format!("KeyError: {name:?}") }),
        };
        Ok(openrigcue_model::native_value::LegacyValue::Str(if port {
            self.context.accessories.connection_port(device)
        } else {
            self.context.accessories.connection_status(device)
        }))
    }

    fn control_value(&self, path: &[&str]) -> Result<openrigcue_model::native_value::LegacyValue, Failure> {
        use openrigcue_model::native_value::LegacyValue;
        if path == ["tests", "belt_homing"] {
            return Ok(LegacyValue::Int(
                crate::accessories::homing_code(self.context.accessories.belt_homing()).into(),
            ));
        }
        let controls = self.context.state.controls.read();
        if path == ["tests", "belt_test_value"] {
            return Ok(controls.belt_test_value());
        }
        if let ["tests", "motion_sliders", key] = path {
            return controls
                .motion_test_value(key)
                .ok_or_else(|| Failure { status: 500, detail: format!("KeyError: {key:?}") });
        }
        let value = match path {
            ["tests", "motion_test"] => i64::from(controls.tests.motion_test),
            ["tests", "iflag_test"] => i64::from(controls.tests.iflag_test),
            ["tests", "haptic_test"] => controls.tests.haptic_test,
            ["tests", "belt_test"] => i64::from(controls.tests.belt_test),
            ["switches", "belt"] => i64::from(controls.switches.belt),
            ["switches", "motion"] => i64::from(controls.switches.motion),
            ["switches", "shakers"] => i64::from(controls.switches.shakers),
            ["switches", "compensation"] => i64::from(controls.switches.compensation),
            ["switches", "sim3d"] => i64::from(controls.switches.sim3d),
            ["switches", "hud"] => i64::from(controls.switches.hud),
            ["switches", "iflag"] => i64::from(controls.switches.iflag),
            ["switches", "haptic"] => i64::from(controls.switches.haptic),
            ["switches", "wind"] => controls.switches.wind.code(),
            ["switches", "wind_center"] => controls.switches.wind_center.code(),
            ["switches", "led"] => controls.switches.led.code(),
            ["switches", "tach"] => controls.switches.tach.code(),
            ["telemetry", "capture"] => return Ok(LegacyValue::Bool(controls.telemetry.capture)),
            ["telemetry", "reset_min_max"] => return Ok(LegacyValue::Bool(controls.telemetry.reset_min_max)),
            ["telemetry", "export"] => return Ok(LegacyValue::Bool(controls.telemetry.export)),
            ["profile_edit"] => return Ok(LegacyValue::Bool(controls.profile_edit.is_some())),
            _ => return Err(Failure { status: 500, detail: format!("KeyError: {path:?}") }),
        };
        Ok(LegacyValue::Int(value))
    }

    fn assign_motion_test_value(
        &self,
        key: &str,
        value: &openrigcue_model::native_value::LegacyValue,
        projection: f64,
    ) -> Result<(), Failure> {
        self.context
            .state
            .controls
            .write()
            .assign_motion_test_value(key, value.clone(), projection)
            .map_err(|detail| Failure { status: 500, detail })
    }

    fn assign_belt_test_value(
        &self,
        value: &openrigcue_model::native_value::LegacyValue,
        projection: f64,
    ) -> Result<(), Failure> {
        self.context.state.controls.write().assign_belt_test_value(value.clone(), projection);
        Ok(())
    }

    fn assign_yaw_limit(&self, key: &str, value: i64) -> Result<(), Failure> {
        super::ui_state::assign_yaw_limit(&self.context, key, value).map_err(|detail| Failure { status: 500, detail })
    }

    fn request_yaw_center(&self) -> Result<(), Failure> {
        self.context.motion.driver_settings().yaw_shared.update(|state| state.homing_requested = true);
        Ok(())
    }

    fn active_profile_game(&self) -> Result<String, Failure> {
        Ok(self.context.state.profile.read().game.clone())
    }

    fn active_profile_vehicle(&self) -> Result<LegacyValue, Failure> {
        Ok(self.context.state.profile.read().vehicle.native_value())
    }

    fn soundcard_refresh_requested(&self) -> Result<bool, Failure> {
        Ok(self.context.shakers.soundcard_refresh_requested())
    }

    fn game_value(&self) -> Result<openrigcue_model::native_value::LegacyValue, Failure> {
        Ok(openrigcue_model::native_value::LegacyValue::Str(self.context.state.session.read().game_key().to_owned()))
    }

    fn game_name_value(&self, game: &LegacyValue) -> Result<LegacyValue, Failure> {
        let key = openrigcue_ui::backend::game_catalog_key(game)?;
        openrigcue_config::catalog::Catalog::builtin()
            .game(key)
            .map(|game| LegacyValue::Str(game.name.clone()))
            .ok_or_else(|| Failure {
                status: 500,
                detail: format!("KeyError: {}", openrigcue_model::python_repr::repr(game)),
            })
    }

    fn session_value(&self, parameter: &str) -> Result<LegacyValue, Failure> {
        let session = self.context.state.session.read();
        match parameter {
            "listener_running" => Ok(session.listener_key().into()),
            "vehicle_name" => Ok(session.vehicle_value()),
            _ => Err(Failure {
                status: 500,
                detail: format!("KeyError: {}", openrigcue_model::python_repr::repr_str(parameter)),
            }),
        }
    }

    fn previous_vehicle_value(&self) -> Result<LegacyValue, Failure> {
        Ok(self.context.main_loop.previous_vehicle_value())
    }

    fn update_thanos_pending(&self, secondary: bool, replace: bool, entries: &[(String, i64)]) -> Result<(), Failure> {
        super::ui_state::publish_thanos_pending(&self.context, secondary, replace, entries);
        Ok(())
    }

    fn apply_all_tunes(&self, spike: bool, value: &mut dyn FnMut() -> Result<i64, String>) -> Result<(), Failure> {
        super::ui_state::apply_all_tunes_native(&self.context, spike, value)
            .map_err(|detail| Failure { status: 500, detail })
    }

    fn motion_parameter(&self, name: &str) -> Result<openrigcue_model::native_value::LegacyValue, Failure> {
        use openrigcue_devices::motion::{thanos::protocol::FieldValue, LinkStatus};
        use openrigcue_model::native_value::LegacyValue;
        match name {
            "actuators_position" => {
                use openrigcue_model::native_value::Dict;
                let view = self.context.state.motion.read();
                let mut positions = Dict::new();
                let keys = ["front_left", "front_right", "rear_left", "rear_right"];
                if let Some(travel) = view.travel {
                    for (key, value) in keys.into_iter().zip([
                        travel.front_left,
                        travel.front_right,
                        travel.rear_left,
                        travel.rear_right,
                    ]) {
                        positions.insert(key, LegacyValue::Float(value));
                    }
                } else {
                    let corners = view.actuators.as_ref().map_or([0; 4], |positions| {
                        [positions.front_left, positions.front_right, positions.rear_left, positions.rear_right]
                    });
                    for (key, value) in keys.into_iter().zip(corners) {
                        positions.insert(key, LegacyValue::Int(value));
                    }
                }
                if let Some(actuators) = &view.actuators {
                    for (index, value) in actuators.motors.into_iter().enumerate() {
                        positions.insert(format!("m{index}"), LegacyValue::Int(value));
                    }
                }
                Ok(LegacyValue::Dict(positions))
            }
            "actuators" => {
                use openrigcue_model::native_value::{Dict, Key};
                let assignment = self.context.state.motion.read().assignment.clone();
                let mut actuators = Dict::new();
                for actuator in assignment.into_iter().flat_map(|assignment| assignment.actuators) {
                    let key = i64::try_from(actuator.key)
                        .map_err(|_| Failure { status: 500, detail: "unsupported actuator-view key width".into() })?;
                    let mut fields = Dict::new();
                    fields.insert("axis", LegacyValue::Str(actuator.axis));
                    fields.insert("com_port", LegacyValue::Str(actuator.com_port));
                    fields.insert("sn", LegacyValue::Str(actuator.sn));
                    actuators.insert(Key::Int(key), LegacyValue::Dict(fields));
                }
                Ok(LegacyValue::Dict(actuators))
            }
            "prs200_snc6_tl_com_port" => {
                Ok(LegacyValue::Str(self.context.motion.driver_settings().prs200_tl_port.get()))
            }
            "motion_status" => Ok(LegacyValue::Str(
                match self.context.motion.link_state().status {
                    LinkStatus::Connected => "Connected",
                    LinkStatus::NotConnected => "Not connected",
                    LinkStatus::NotConnectedAfterWriteError => "Not Connected",
                }
                .into(),
            )),
            "motion_com_port" => {
                use openrigcue_model::native_value::{Dict, Key};
                let mut ports = Dict::new();
                for (slot, port) in self.context.motion.link_state().ports {
                    let slot = i64::try_from(slot)
                        .map_err(|_| Failure { status: 500, detail: "unsupported motion-port key width".into() })?;
                    ports.insert(Key::Int(slot), LegacyValue::Str(port));
                }
                Ok(LegacyValue::Dict(ports))
            }
            "thanos_controller" => {
                Ok(LegacyValue::Str(self.context.motion.driver_settings().thanos_shared.get().controller.controller))
            }
            "thanos_firmware" => {
                Ok(LegacyValue::Str(self.context.motion.driver_settings().thanos_shared.get().controller.firmware))
            }
            name @ ("thanos_config" | "thanos_config2") => {
                let controller = self.context.motion.driver_settings().thanos_shared.get().controller;
                let config =
                    if name == "thanos_config" { &controller.main_config } else { &controller.secondary_config };
                Ok(LegacyValue::Dict(
                    config
                        .entries()
                        .iter()
                        .map(|(field, value)| {
                            (
                                field.name().into(),
                                match value {
                                    FieldValue::Int(value) => LegacyValue::Int(*value),
                                    FieldValue::Text(value) => LegacyValue::Str(value.clone()),
                                },
                            )
                        })
                        .collect(),
                ))
            }
            "Yaw VR" => {
                use openrigcue_model::native_value::Dict;
                let shared = self.context.motion.driver_settings().yaw_shared.get();
                let mut values = Dict::new();
                values.insert("centered", LegacyValue::Bool(shared.centered));
                values.insert("device_model", LegacyValue::Str(shared.device_model));
                if let Some(limits) = shared.limits {
                    for (key, value) in [
                        ("power", limits.power),
                        ("pitch_fwd_limit", limits.pitch_forward),
                        ("pitch_bwd_limit", limits.pitch_backward),
                        ("roll_limit", limits.roll),
                        ("yaw_limit", limits.yaw),
                        ("yaw_limit_enabled", limits.yaw_limit_enabled),
                        ("vibration_enabled", limits.vibration_enabled),
                    ] {
                        values.insert(key, LegacyValue::Int(value));
                    }
                }
                Ok(LegacyValue::Dict(values))
            }
            "yaw_limit_enabled" => self
                .context
                .motion
                .driver_settings()
                .yaw_shared
                .get()
                .limits
                .map(|limits| LegacyValue::Int(limits.yaw_limit_enabled))
                .ok_or_else(|| Failure { status: 500, detail: "KeyError: 'yaw_limit_enabled'".into() }),
            _ => Err(Failure { status: 500, detail: format!("KeyError: {name:?}") }),
        }
    }

    fn motion_sensor_value(&self, key: &str) -> Result<openrigcue_model::native_value::LegacyValue, Failure> {
        self.context.accessories.motion_sensor_value(key).ok_or_else(|| Failure {
            status: 500,
            detail: format!("KeyError: {}", openrigcue_model::python_repr::repr_str(key)),
        })
    }

    fn native_config_section(&self, section: &str, _keys: &[&str]) -> Result<LegacyValue, Failure> {
        Ok(self
            .context
            .state
            .config
            .read()
            .settings()
            .native_snapshot()
            .get(section)
            .cloned()
            .unwrap_or_else(|| LegacyValue::Dict(Default::default())))
    }

    fn native_setting(&self, section: &str, key: &str) -> Result<openrigcue_model::native_value::LegacyValue, Failure> {
        // The live rooted settings tree: section and key reads return the same
        // section/value handles across revisions, so a page that keeps one
        // settings alias sees accepted assignments through it.
        // `item_owned` retains child identity and holds no
        // lock after it returns.
        let section_value = self
            .context
            .state
            .config
            .read()
            .native_settings_tree()
            .item_owned(section)
            .map_err(|detail| Failure { status: 500, detail: format!("KeyError: {detail}") })?;
        section_value.item_owned(key).map_err(|detail| Failure {
            status: 500,
            detail: format!(
                "{}: {detail}",
                if section_value.resolved().as_dict().is_some() { "KeyError" } else { "TypeError" }
            ),
        })
    }

    fn assign_mc_value(
        &self,
        effect: &str,
        field: &str,
        value: &openrigcue_model::native_value::LegacyValue,
    ) -> Result<(), Failure> {
        use openrigcue_model::native_value::LegacyValue;
        let mut store = self.context.state.config.write();
        let mut root = LegacyValue::Dict(store.settings().native_snapshot());
        Self::assign_native_field(&mut root, &["MOTION_COMPENSATION", effect, field], value.clone())?;
        let LegacyValue::Dict(raw) = root else { unreachable!("settings root remains a dictionary") };
        store.update(|configuration| configuration.settings.edit_native(|settings| *settings = raw));
        Ok(())
    }

    fn confirm_game_port(
        &self,
        entry: &str,
        port: i64,
        forwarding: &openrigcue_model::native_value::LegacyValue,
    ) -> Result<bool, Failure> {
        self.runtime
            .block_on(super::routes::confirm_game_port(&self.context, entry, port, forwarding.clone(), false))
            .ok_or_else(|| Failure { status: 500, detail: "no runtime".into() })?
            .map_err(|error| Failure { status: error.status.as_u16(), detail: error.detail })
    }

    fn assign_motion_setting(
        &self,
        key: &str,
        value: &openrigcue_model::native_value::LegacyValue,
    ) -> Result<(), Failure> {
        self.assign_setting_value("MOTIONBOX", key, value)
    }

    fn assign_setting_value(
        &self,
        section_name: &str,
        key: &str,
        value: &openrigcue_model::native_value::LegacyValue,
    ) -> Result<(), Failure> {
        use openrigcue_model::native_value::LegacyValue;
        let mut store = self.context.state.config.write();
        let settings = LegacyValue::Dict(store.settings().native_snapshot());
        let mut section = settings
            .item(section_name)
            .map_err(|detail| Failure { status: 500, detail: format!("KeyError: {detail}") })?
            .clone();
        section
            .assign_item(key, value.clone())
            .map_err(|detail| Failure { status: 500, detail: format!("TypeError: {detail}") })?;
        store.update(|configuration| {
            configuration.settings.edit_native(|raw| {
                raw.insert(section_name, section);
            })
        });
        Ok(())
    }

    fn reload_led_colors(&self) -> Result<(), Failure> {
        use openrigcue_model::native_value::{Dict, LegacyValue};
        // The LED model: `LED.model`, `RGB` when the section or key is missing. This is an explicit callback hook;
        // ordinary settings assignments must leave the cached named colours untouched.
        let settings = self.context.state.config.read().settings().native_snapshot();
        let empty = LegacyValue::Dict(Dict::new());
        let led = settings.get("LED").unwrap_or(&empty);
        let fields = led.as_dict().ok_or_else(|| Failure {
            status: 500,
            detail: format!("AttributeError: '{}' object has no attribute 'get'", led.type_name()),
        })?;
        let default = LegacyValue::from("RGB");
        let model = fields.get("model").unwrap_or(&default);
        self.context.accessories.load_hex_colors(model.as_str().unwrap_or(""));
        Ok(())
    }

    fn assign_shaker_value(
        &self,
        table: &str,
        key: &str,
        value: &openrigcue_model::native_value::LegacyValue,
    ) -> Result<(), Failure> {
        self.assign_tune_value(&[table, key], value)?;
        self.context
            .shakers
            .load_channel_groups(&self.context.state)
            .map_err(|error| Failure { status: 500, detail: format!("{}: {}", error.class, error.message) })
    }

    fn assign_tune_value(
        &self,
        path: &[&str],
        value: &openrigcue_model::native_value::LegacyValue,
    ) -> Result<(), Failure> {
        let mut profile = self.context.state.profile.write();
        let mut tune = profile.native_tune();
        Self::assign_native_field(&mut tune, path, value.clone())?;
        profile.replace_native_tune(tune);
        profile.generation += 1;
        Ok(())
    }

    fn location_value(&self) -> openrigcue_model::native_value::LegacyValue {
        self.context.state.session.read().location_value()
    }

    fn clear_profile_edit(&self) -> Result<bool, Failure> {
        self.runtime
            .block_on(super::ui_state::clear_edit_native(&self.context))
            .ok_or_else(|| Failure { status: 500, detail: "no runtime".into() })?
            .map_err(|error| Failure { status: error.status.as_u16(), detail: error.detail })
    }

    fn begin_profile_edit(
        &self,
        game: &str,
        vehicle: &openrigcue_model::native_value::LegacyValue,
    ) -> Result<(), Failure> {
        self.runtime
            .block_on(super::ui_state::begin_edit_native(&self.context, game.to_owned(), vehicle.clone()))
            .ok_or_else(|| Failure { status: 500, detail: "no runtime".into() })?
            .map_err(|error| Failure { status: error.status.as_u16(), detail: error.detail })
    }

    fn save_profile(&self, vehicle: Option<&str>) -> Result<(), Failure> {
        let game = self.context.state.session.read().game_key().to_owned();
        let profile = self.context.state.profile.snapshot();
        let target = match vehicle {
            Some(vehicle) if !vehicle.is_empty() => openrigcue_config::profiles::SaveTarget::Vehicle(vehicle.into()),
            _ => openrigcue_config::profiles::SaveTarget::Game,
        };
        super::routes::save_profile_target(&self.context, &game, target, profile)
            .map(|_| ())
            .map_err(|error| Failure { status: error.status.as_u16(), detail: error.detail })
    }

    fn store_shaker_effects(&self) -> Result<(), Failure> {
        super::ui_state::store_shaker_effects(&self.context)
            .map_err(|error| Failure { status: error.status.as_u16(), detail: error.detail })
    }

    fn confirm_profile_import(&self, file: &openrigcue_config::profiles::ProfileFile) -> Result<(), Failure> {
        self.runtime
            .block_on(super::routes::confirm_profile_import(&self.context, file))
            .ok_or_else(|| Failure { status: 500, detail: "no runtime".into() })?
            .map(|_| ())
            .map_err(|error| Failure { status: error.status.as_u16(), detail: error.detail })
    }

    fn profile_row(&self, game: &str) -> Result<Option<openrigcue_model::native_value::LegacyValue>, Failure> {
        self.context
            .state
            .config
            .read()
            .profile_row(game)
            .map_err(|error| Failure { status: 500, detail: error.native_detail() })
    }

    fn profile_export_at(
        &self,
        game: &str,
        vehicle: &openrigcue_model::native_value::LegacyValue,
        location: Option<&openrigcue_model::native_value::LegacyValue>,
    ) -> Result<(Vec<u8>, String), Failure> {
        use openrigcue_config::profiles::{export_native_profile_from_lookup, ExportMetadata, ProfileError};
        let store = self.context.state.config.read();
        let settings = store.settings();
        let meta = ExportMetadata {
            motion_model: &settings.motion.model,
            shaker_layout: &settings.shakers.speaker_layout,
            builtin_layouts: &openrigcue_config::catalog::registry::Registry::builtin().builtin_shaker_layouts,
        };
        let (name, bytes) = export_native_profile_from_lookup(
            |key| store.profile_row(key).map_err(|error| ProfileError::Native(error.native_detail())),
            openrigcue_config::catalog::Catalog::builtin(),
            game,
            vehicle,
            location,
            &meta,
        )
        .map_err(|error| Failure { status: 500, detail: error.to_string() })?;
        Ok((bytes, name))
    }

    fn metadata_keys(&self, table: &str) -> Result<openrigcue_ui::backend::MetadataKeys, Failure> {
        let keys = self
            .context
            .state
            .config
            .read()
            .metadata_keys(table)
            .map_err(|error| Failure { status: 500, detail: error.native_detail() })?;
        Ok(Box::new(keys.map(|key| key.map_err(|error| Failure { status: 500, detail: error.native_detail() }))))
    }

    fn shaker_effects(&self) -> Result<openrigcue_model::native_value::LegacyValue, Failure> {
        Ok(self.context.state.shaker_layout.read().value.clone())
    }

    fn apply_shaker_soundcard(&self) -> Result<(), Failure> {
        self.context
            .shakers
            .set_soundcard(&self.context.state)
            .map_err(|error| Failure { status: 409, detail: self.ui.translate_sentence(&error.message()) })
    }

    fn confirm_shaker_levels(
        &self,
        speaker: Option<&str>,
        levels: &openrigcue_model::native_value::LegacyValue,
    ) -> Result<(), Failure> {
        crate::shaker_layout::confirm_levels(&self.context.state, speaker, levels)
            .map_err(|detail| Failure { status: 500, detail })?;
        let settings = crate::shakers::shaker_settings(&self.context.state);
        let mut shakers = self.context.shakers.lock();
        shakers.system.update_settings(settings);
        shakers
            .system
            .reload_levels()
            .map_err(|error| Failure { status: 500, detail: format!("{}: {}", error.class, error.message) })
    }

    fn load_shaker_effects(&self) -> Result<(), Failure> {
        crate::shaker_layout::load(&self.context.state).map_err(|detail| Failure { status: 500, detail })
    }

    fn assign_shaker_profile(&self, name: &str) -> Result<Value, Failure> {
        crate::shaker_layout::assign_profile(&self.context.state, name)
            .map_err(|detail| Failure { status: 500, detail })
    }

    fn copy_shaker_profile(&self, source: &str, name: &str) -> Result<(), Failure> {
        crate::shaker_layout::copy(&self.context.state, source, name).map_err(|detail| Failure { status: 500, detail })
    }

    fn delete_shaker_profile(&self, name: &str) -> Result<(), Failure> {
        crate::shaker_layout::remove(&self.context.state, name).map_err(|detail| Failure { status: 500, detail })
    }

    fn recheck_shakers_surround(&self) -> Result<(), Failure> {
        self.context.shakers.trigger_surround_recheck(&self.context.state);
        Ok(())
    }

    fn launcher_flag(&self, key: &str) -> Result<Option<openrigcue_model::native_value::LegacyValue>, Failure> {
        self.context
            .state
            .config
            .read()
            .launcher_flag(key)
            .map_err(|error| Failure { status: 500, detail: error.to_string() })
    }

    fn write_launcher_flag(&self, key: &str, enabled: bool) -> Result<(), Failure> {
        self.context
            .state
            .config
            .write()
            .write_launcher_flag(key, enabled)
            .map_err(|error| Failure { status: 500, detail: error.to_string() })?;
        self.context.state.announce(crate::state::ServiceEvent::Settings);
        Ok(())
    }

    fn metadata_row(
        &self,
        table: &str,
        key: &str,
    ) -> Result<Option<openrigcue_config::import::value::LegacyValue>, Failure> {
        self.context
            .state
            .config
            .read()
            .metadata_row(table, key)
            .map_err(|error| Failure { status: 500, detail: error.native_detail() })
    }

    fn metadata_contains(&self, table: &str, key: &str) -> Result<bool, Failure> {
        self.context
            .state
            .config
            .read()
            .metadata_contains(table, key)
            .map_err(|error| Failure { status: 500, detail: error.native_detail() })
    }

    fn metadata_rows(&self, table: &str) -> Result<openrigcue_ui::backend::MetadataRows, Failure> {
        let rows = self
            .context
            .state
            .config
            .read()
            .metadata_rows(table)
            .map_err(|error| Failure { status: 500, detail: error.native_detail() })?;
        Ok(Box::new(rows.map(|row| row.map_err(|error| Failure { status: 500, detail: error.native_detail() }))))
    }

    fn assign_app_setting(&self, key: &str, value: Value) -> Result<Value, Failure> {
        use openrigcue_model::native_value::LegacyValue;
        if !matches!(
            key,
            "window_width"
                | "window_height"
                | "pixel_ratio"
                | "startup_page"
                | "x_button_exit"
                | "start_minimized"
                | "voice_notifications"
                | "shift_sound"
                | "log_level"
                | "measurement_unit"
                | "theme"
        ) {
            return Err(Failure { status: 400, detail: "unknown App setting".into() });
        }
        let mut store = self.context.state.config.write();
        let mut raw = store.settings().native_snapshot();
        let app = raw.get_mut("APP").ok_or_else(|| Failure { status: 500, detail: "KeyError: 'APP'".into() })?;
        app.assign_item(key, LegacyValue::from(value.clone()))
            .map_err(|error| Failure { status: 500, detail: format!("TypeError: {error}") })?;
        store.update(|config| {
            config.settings.edit_native(|raw| {
                raw.get_mut("APP")
                    .expect("validated APP")
                    .assign_item(key, LegacyValue::from(value))
                    .expect("validated parent");
            })
        });
        let view = store.settings().ui_view().map_err(|error| Failure { status: 500, detail: error.to_string() });
        drop(store);
        if key == "log_level" {
            super::ui_state::apply_log_level(&self.context);
        }
        self.context.state.announce(crate::state::ServiceEvent::Settings);
        view
    }

    fn close_opened_files(&self) {
        self.context.state.config.write().close_opened_files();
    }

    fn capture_window_geometry(&self) {
        self.ui.capture_window_geometry(&self.context.state);
    }

    fn synchronize_profile(&self) -> Result<(), Failure> {
        self.context
            .main_loop
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .synchronize_profile(&self.context)
            .map_err(|e| Failure { status: 500, detail: e.to_string() })
    }

    fn profile_reload_needed(&self) -> Result<Option<bool>, Failure> {
        Ok(Some(
            self.context
                .main_loop
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .profile_reload_needed(&self.context),
        ))
    }

    fn load_current_profile(&self) -> Result<(), Failure> {
        self.context
            .main_loop
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .load_current_profile(&self.context)
            .map_err(|error| Failure { status: 500, detail: error.to_string() })
    }

    fn hardware_notification(&self, notification: HardwareNotification) -> Result<(), Failure> {
        let mut notifications = self.context.state.notifications.write();
        let before = notifications.clone();
        match notification {
            HardwareNotification::YawVr { needs_center } => notifications.yaw_vr_widget(needs_center),
            HardwareNotification::IflagFirmware => notifications.iflag_firmware_widget(),
            HardwareNotification::Belt { needs_calibration } => notifications.belt_widget(needs_calibration),
        }
        if *notifications != before {
            self.context.state.announce(crate::state::ServiceEvent::Notifications);
        }
        Ok(())
    }

    fn hardware_notification_state(&self) -> HardwareNotificationState {
        self.context.state.notifications.read().hardware_widget_state()
    }

    fn finish_main_loop(&self) -> Result<(), Failure> {
        self.context
            .main_loop
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .finish_ui_pass(&self.context)
            .map_err(|e| Failure { status: 500, detail: e.to_string() })
    }

    fn remember_actual_vehicle(&self) -> Result<(), Failure> {
        self.context
            .main_loop
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remember_actual_vehicle(&self.context);
        Ok(())
    }

    fn check_game_config(&self) -> Result<(), Failure> {
        self.context
            .main_loop
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .check_current_game_config(&self.context)
            .map_err(|error| Failure { status: 500, detail: error.to_string() })
    }

    fn assign_belt_switch(&self, enabled: bool) -> Result<(), Failure> {
        self.context.state.controls.write().switches.belt = enabled;
        Ok(())
    }

    fn clear_remembered_vehicle(&self) -> Result<(), Failure> {
        self.context.main_loop.lock().unwrap_or_else(std::sync::PoisonError::into_inner).forget_vehicle();
        Ok(())
    }

    fn remember_profile_inputs(&self) -> Result<(), Failure> {
        self.context
            .main_loop
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remember_profile_inputs(&self.context);
        Ok(())
    }

    fn ui_actions(&self) -> Vec<String> {
        self.context.hotkeys.ui_actions()
    }

    fn clear_ui_actions(&self) {
        // Recenter belongs to the VR compensation actions, alongside the axis actions.
        if self.context.hotkeys.ui_actions().iter().any(|a| a == "motion_compensation_recenter") {
            let raw = crate::compensation::RawSources {
                accessories: &self.context.accessories,
                yaw_vr: &self.context.motion.driver_settings().yaw_shared,
            };
            crate::compensation::run_shortcut(
                &self.context.state,
                raw,
                &self.context.compensation,
                "motion_compensation_recenter",
            );
        }
        self.context.hotkeys.clear_ui_actions();
    }

    fn call(&self, method: Method, path: &str, body: Option<Value>) -> Result<Value, Failure> {
        let body = match body {
            Some(value) => Bytes::from(serde_json::to_vec(&value).unwrap_or_default()),
            None => Bytes::new(),
        };
        self.send(method, path, body)
    }

    fn upload(&self, path: &str, bytes: Vec<u8>) -> Result<Value, Failure> {
        self.send(Method::Post, path, Bytes::from(bytes))
    }

    fn fetch(&self, path: &str) -> Result<(Vec<u8>, String), Failure> {
        let (status, file_name, bytes) = self.raw(Method::Get, path, Bytes::new())?;
        if status.is_success() {
            Ok((bytes, file_name))
        } else {
            Err(Failure { status: status.as_u16(), detail: String::from_utf8_lossy(&bytes).into_owned() })
        }
    }

    fn translate(&self, text: &str) -> String {
        self.ui.translate(text)
    }

    fn excluded_strings(&self) -> Vec<String> {
        crate::i18n::excluded_strings()
    }
}

/// The UI routes: the page and websocket at `/`, the style sheet. Constructing the host starts the app;
/// its main loop does not depend on a page request or a connected browser.
pub fn router(context: ApiContext, stop: openrigcue_ui::host::ServerStop) -> (Router, UiHost) {
    let runtime = match tokio::runtime::Handle::try_current() {
        Ok(handle) => Runtime::Handle(handle),
        Err(_) => Runtime::Own(OnceLock::new()),
    };
    let backend = DaemonBackend { runtime, ui: context.ui.clone(), context };
    let host = UiHost::with_server_stop(move || openrigcue_ui::app::MyApp::new(Arc::new(backend)), stop);
    (openrigcue_ui::router(host.clone()), host)
}

#[cfg(test)]
mod tests {
    use openrigcue_ui::backend::BackendExt;
    use openrigcue_ui::host::UiApp;

    use super::*;

    /// An independent plain copy of a stored value for a fixture to edit before installing it: every `Object` alias
    /// is read through `resolved()` and copied, so an edit never reaches the live profile or a later iteration's
    /// copy (as the plain values these fixtures were written for behaved).
    fn detached(value: &LegacyValue) -> LegacyValue {
        match value.resolved() {
            LegacyValue::Dict(dict) => {
                LegacyValue::Dict(dict.iter().map(|(key, value)| (key.clone(), detached(value))).collect())
            }
            LegacyValue::List(items) => LegacyValue::List(items.iter().map(detached).collect()),
            LegacyValue::Tuple(items) => LegacyValue::Tuple(items.iter().map(detached).collect()),
            other => other,
        }
    }

    /// The daemon's backend on the harness's service, with a runtime of its own.
    fn harness_backend(h: &super::super::tests::Harness) -> Arc<DaemonBackend> {
        Arc::new(DaemonBackend {
            runtime: Runtime::Own(OnceLock::new()),
            ui: h.context.ui.clone(),
            context: h.context.clone(),
        })
    }

    /// The app on `backend` after the first page load (the interface mounted, the start threads taken), with
    /// `screen` open.
    fn mounted_app(backend: Arc<DaemonBackend>, screen: openrigcue_ui::ui::Screen) -> openrigcue_ui::app::MyApp {
        let mut app = openrigcue_ui::app::MyApp::new(backend);
        let body = app.gui.create("body", "BODY");
        let root = app.main(body);
        app.gui.set_root(root);
        openrigcue_ui::remi::gui::dispatch(&mut app, body, "onload", &Default::default());
        drop(app.take_threads());
        assert!(app.ui.mounted, "the interface is mounted at the first page load");
        openrigcue_ui::ui::navigate(&mut app, screen);
        app
    }

    #[test]
    fn joystick_shortcut_editor_captures_and_confirms_through_the_same_store() {
        use openrigcue_ui::ui::dialogs::Dialog;
        let h = super::super::tests::harness();
        let backend = harness_backend(&h);
        let mut app = mounted_app(backend.clone(), openrigcue_ui::ui::Screen::Joystick);
        assert!(openrigcue_ui::ui::screens::main(&app).contains("data-arg=\"Joystick:@header:0\""), "Shortcuts");
        // Without stored bindings the editor opens with empty fields and the capture runs.
        openrigcue_ui::ui::dispatch(&mut app, "action", "Joystick:@header:0", "").unwrap();
        assert!(h.context.hotkeys.capturing(), "the editor starts the service's capture");
        let Some(Dialog::Shortcut(editor)) = &app.ui.dialog else { panic!("the shortcut editor is open") };
        assert_eq!(editor.actions[editor.selected].0, "joystick_switch");
        assert_eq!((editor.keys.as_str(), editor.joystick.as_str()), ("", "None"));
        openrigcue_ui::ui::dispatch(&mut app, "dialog-close", "", "").unwrap();
        assert!(!h.context.hotkeys.capturing(), "closing the editor ends the capture");
        assert!(app.ui.dialog.is_none());
        backend.assign_setting_value("SHORTCUTS", "joystick_switch_keys", &"old".into()).unwrap();
        backend.assign_setting_value("SHORTCUTS", "joystick_switch_btns", &"".into()).unwrap();
        openrigcue_ui::ui::dispatch(&mut app, "action", "Joystick:@header:0", "").unwrap();
        assert!(h.context.hotkeys.capturing());
        let Some(Dialog::Shortcut(editor)) = app.ui.dialog.as_mut() else { panic!("the shortcut editor is open") };
        assert_eq!(editor.keys, "old", "the stored binding shows");
        // A captured combination fills the keyboard field.
        editor.keys = "ctrl+alt+j".into();
        openrigcue_ui::ui::dispatch(&mut app, "dialog-field", "joystick", "0").unwrap();
        openrigcue_ui::ui::dispatch(&mut app, "dialog-ok", "", "").unwrap();
        assert_eq!(backend.native_setting("SHORTCUTS", "joystick_switch_keys").unwrap(), "ctrl+alt+j".into());
        assert_eq!(backend.native_setting("SHORTCUTS", "joystick_switch_btns").unwrap(), "".into());
        assert!(!h.context.hotkeys.capturing(), "confirming ends the capture");
        assert!(app.ui.dialog.is_none());
        drop(app.take_threads());
    }

    /// f2: the interface action `act` as the browser sends it.
    fn f2_act(app: &mut openrigcue_ui::app::MyApp, act: &str, arg: &str, value: &str) -> Result<(), String> {
        openrigcue_ui::ui::dispatch(app, act, arg, value)
    }

    /// f2: a stored `MOTION_COMPENSATION` value.
    fn f2_mc(h: &super::super::tests::Harness, path: &[&str]) -> LegacyValue {
        let raw = h.context.state.config.read().settings().native_snapshot();
        let section = raw.get("MOTION_COMPENSATION").unwrap().clone();
        path.iter().fold(section, |value, key| value.item_owned(key).unwrap())
    }

    #[test]
    fn mc_selects_store_their_codes_without_control_io_and_keep_parent_failures() {
        use std::sync::mpsc;
        use std::time::Duration;
        let h = super::super::tests::harness();
        let backend = harness_backend(&h);
        let mut app = mounted_app(backend.clone(), openrigcue_ui::ui::Screen::Compensation);
        let key = "Motion Compensation";
        f2_act(&mut app, "set", &format!("{key}:installation_mode"), "0").unwrap();
        assert_eq!(f2_mc(&h, &["installation"]), LegacyValue::Str("H".into()));
        f2_act(&mut app, "set", &format!("{key}:installation_mode"), "1").unwrap();
        assert_eq!(f2_mc(&h, &["installation"]), LegacyValue::Str("V".into()));
        assert!(f2_act(&mut app, "set", &format!("{key}:installation_mode"), "7").unwrap_err().starts_with("KeyError"));
        backend
            .assign_setting_value(
                "MOTIONBOX",
                "model",
                &LegacyValue::Str(
                    openrigcue_ui::catalog::models()
                        .iter()
                        .find(|model| model.enable_intellicomp)
                        .unwrap()
                        .name
                        .clone(),
                ),
            )
            .unwrap();
        assert_eq!(f2_mc(&h, &["installation"]), LegacyValue::Str("V".into()));
        f2_act(&mut app, "set", &format!("{key}:sensor_type"), "0").unwrap();
        assert_eq!(f2_mc(&h, &["type"]), LegacyValue::Str("W".into()));
        assert!(openrigcue_ui::ui::screens::main(&app).contains("<option value=\"0\" selected>WITMotion</option>"));
        let loop_guard = h.context.main_loop.lock().unwrap();
        let imu_guard = h.context.accessories.imu.lock().unwrap();
        let (send, receive) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            send.send(f2_act(&mut app, "set", "Motion Compensation:sensor_type", "1")).unwrap();
            app
        });
        let independent = receive.recv_timeout(Duration::from_secs(2));
        drop(imu_guard);
        drop(loop_guard);
        let mut app = worker.join().unwrap();
        independent.expect("the sensor choice waited for control/device locks").unwrap();
        assert_eq!(f2_mc(&h, &["type"]), LegacyValue::Str("V".into()));
        assert!(openrigcue_ui::ui::screens::main(&app).contains("<option value=\"1\" selected>IntelliComp"));
        // Calibration is offered only for the WITMotion sensor.
        let html = openrigcue_ui::ui::screens::main(&app);
        for axis in ["roll", "pitch"] {
            assert!(!html.contains(&format!("data-arg=\"{key}:{axis}:0\"")), "{axis}");
        }
        h.context.state.config.write().update(|configuration| {
            configuration.settings.edit_native(|raw| raw.insert("MOTION_COMPENSATION", LegacyValue::None));
        });
        assert_eq!(
            f2_act(&mut app, "set", &format!("{key}:installation_mode"), "0").unwrap_err(),
            "TypeError: 'NoneType' object does not support item assignment"
        );
        assert_eq!(
            h.context.state.config.read().settings().native_snapshot().get("MOTION_COMPENSATION"),
            Some(&LegacyValue::None)
        );
        drop(app.take_threads());
    }

    /// Lifts the stand-by lock of the tuning screens (`allow_edit_emulator` of the custom features), so their
    /// writes reach the service without a running game.
    fn f7_unlock(backend: &DaemonBackend) {
        backend.assign_setting_value("CUSTOM_FEATURES", "allow_edit_emulator", &LegacyValue::Bool(true)).unwrap();
    }

    /// Opens `screen` and returns its body, which shows the element `id`.
    fn f7_html_with(app: &mut openrigcue_ui::app::MyApp, screen: openrigcue_ui::ui::Screen, id: &str) -> String {
        openrigcue_ui::ui::navigate(app, screen);
        let html = openrigcue_ui::ui::screens::main(app);
        assert!(html.contains(&format!("id=\"{id}\"")), "no element {id} on {screen:?}");
        html
    }

    /// The opening tag of the element `id` in `html`.
    fn f7_tag<'a>(html: &'a str, id: &str) -> &'a str {
        let at = html.find(&format!("id=\"{id}\"")).unwrap_or_else(|| panic!("no element {id}"));
        let start = html[..at].rfind('<').unwrap();
        &html[start..at + html[at..].find('>').unwrap()]
    }

    /// The attribute `name` of the element `id` in `html`.
    fn f7_attr(html: &str, id: &str, name: &str) -> Option<String> {
        let tag = f7_tag(html, id);
        let at = tag.find(&format!(" {name}=\""))? + name.len() + 3;
        Some(tag[at..at + tag[at..].find('"')?].to_owned())
    }

    /// Whether the checkbox `id` in `html` is checked.
    fn f7_checked(html: &str, id: &str) -> bool {
        f7_tag(html, id).contains(" checked")
    }

    /// The stored native value at `path` of the loaded tune.
    fn f7_tune(h: &super::super::tests::Harness, path: &[&str]) -> LegacyValue {
        let mut value = h.context.state.profile.read().native_tune();
        for key in path {
            value = value.item_owned(key).unwrap();
        }
        value
    }

    /// Installs `initial` as the loaded tune with `value` at `path` (one or two keys deep).
    fn f7_with(h: &super::super::tests::Harness, initial: &LegacyValue, path: &[&str], value: LegacyValue) {
        let mut raw = initial.clone();
        match path {
            [key] => {
                raw.as_dict_mut().unwrap().insert(*key, value);
            }
            [table, key] => raw.as_dict_mut().unwrap().get_mut(table).unwrap().assign_item(key, value).unwrap(),
            _ => unreachable!("one or two keys"),
        }
        h.context.state.profile.write().replace_native_tune(raw);
    }

    /// Equal values of the same kind (a float compared by its bits, so NaN equals NaN).
    fn f7_same(a: &LegacyValue, b: &LegacyValue) -> bool {
        match (a.resolved(), b.resolved()) {
            (LegacyValue::Float(x), LegacyValue::Float(y)) => x.to_bits() == y.to_bits(),
            (x, y) => x == y,
        }
    }

    /// Stored values that are no plain number, as a profile file can hold them.
    fn f7_malformed() -> Vec<LegacyValue> {
        vec![
            LegacyValue::Float(f64::NAN),
            LegacyValue::Float(f64::INFINITY),
            LegacyValue::Float(f64::NEG_INFINITY),
            LegacyValue::Bytes(b"37.0".to_vec()),
            LegacyValue::Tuple(vec![]),
            LegacyValue::None,
        ]
    }

    /// Tuning → Wind: the default maximum speed is stored in km/h as a whole number, shown and entered in mph
    /// when the App settings measure in miles (215 mph is stored as 346 km/h, 347 km/h shows as 215 mph); a text
    /// that is no finite number is refused; a value that is no plain number shows the minimum and stays stored.
    /// The fan power ranges store whole ends kept on their side of each other, and the ejection seat 1 / 0.
    #[test]
    fn wind_writes_convert_the_speed_unit_and_keep_whole_fan_ranges() {
        use openrigcue_ui::ui::{dispatch as ui_act, Screen};
        let h = super::super::tests::harness();
        let backend = harness_backend(&h);
        f7_unlock(&backend);
        let mut app = mounted_app(backend, Screen::Wind);
        let initial = detached(&h.context.state.profile.read().native_tune());
        let speed = "c-wind-default_max_speed";
        f7_html_with(&mut app, Screen::Wind, speed);
        ui_act(&mut app, "set", "Wind:default_max_speed", "347").unwrap();
        assert_eq!(f7_tune(&h, &["default_max_speed_kmh"]), LegacyValue::Int(347));
        assert_eq!(f7_attr(&openrigcue_ui::ui::screens::main(&app), speed, "value").as_deref(), Some("347"));
        for refused in ["NaN", "inf", ""] {
            let error = ui_act(&mut app, "set", "Wind:default_max_speed", refused).unwrap_err();
            assert!(error.starts_with("ValueError:"), "{refused}: {error}");
            assert_eq!(f7_tune(&h, &["default_max_speed_kmh"]), LegacyValue::Int(347));
        }
        for stored in f7_malformed() {
            f7_with(&h, &initial, &["default_max_speed_kmh"], stored.clone());
            app.refresh_docs();
            let html = openrigcue_ui::ui::screens::main(&app);
            assert_eq!(f7_attr(&html, speed, "value").as_deref(), Some("0"), "{stored:?}");
            assert!(f7_same(&f7_tune(&h, &["default_max_speed_kmh"]), &stored), "{stored:?} stays stored");
        }
        f7_with(&h, &initial, &["default_max_speed_kmh"], LegacyValue::Int(347));
        h.context.state.config.write().update(|configuration| {
            configuration.settings.app.speed_unit = openrigcue_config::settings::MeasurementUnit::MilesPerHour;
        });
        app.refresh_docs();
        assert!(!openrigcue_ui::ui::screens::wind::kmh(&app));
        let html = f7_html_with(&mut app, Screen::Wind, speed);
        assert_eq!(f7_attr(&html, speed, "value").as_deref(), Some("215"));
        ui_act(&mut app, "set", "Wind:default_max_speed", "215").unwrap();
        assert_eq!(f7_tune(&h, &["default_max_speed_kmh"]), LegacyValue::Int(346));

        for (row, prefix) in [("fan_power_perc", "power_wind"), ("fan_power_center_perc", "power_center_wind")] {
            let id = format!("c-wind-{row}");
            f7_html_with(&mut app, Screen::Wind, &id);
            let low = format!("Wind:{row}");
            let high = format!("Wind:{row}:high");
            let ends = || {
                (
                    f7_tune(&h, &[&format!("{prefix}_min_speed_perc")]),
                    f7_tune(&h, &[&format!("{prefix}_max_speed_perc")]),
                )
            };
            ui_act(&mut app, "set", &low, "0").unwrap();
            ui_act(&mut app, "set", &high, "78").unwrap();
            ui_act(&mut app, "set", &low, "1.4").unwrap();
            assert_eq!(ends(), (LegacyValue::Int(1), LegacyValue::Int(78)), "{row}");
            ui_act(&mut app, "set", &low, "90").unwrap();
            assert_eq!(ends(), (LegacyValue::Int(78), LegacyValue::Int(78)), "{row}: the low end stays below");
            ui_act(&mut app, "set", &low, "1").unwrap();
            ui_act(&mut app, "set", &high, "0").unwrap();
            assert_eq!(ends(), (LegacyValue::Int(1), LegacyValue::Int(1)), "{row}: the high end stays above");
            ui_act(&mut app, "set", &high, "78").unwrap();
            let html = openrigcue_ui::ui::screens::main(&app);
            assert_eq!(f7_attr(&html, &id, "value").as_deref(), Some("1"), "{row}");
            assert_eq!(f7_attr(&html, &format!("{id}-high"), "value").as_deref(), Some("78"), "{row}");
        }
        // The ejection seat is offered for games other than racing games.
        let flight = openrigcue_config::catalog::Catalog::builtin()
            .games()
            .iter()
            .find(|game| game.kind == openrigcue_config::catalog::GameKind::Flying)
            .unwrap();
        h.context.telemetry.publish_game_value(&h.context.state, Some(flight.id.clone()));
        openrigcue_ui::ui::tick(&mut app);
        assert!(!app.ui.session.racing);
        let ejection = "c-wind-ejection_seat";
        f7_html_with(&mut app, Screen::Wind, ejection);
        ui_act(&mut app, "set", "Wind:ejection_seat", "1").unwrap();
        assert_eq!(f7_tune(&h, &["enable_ejection_seat"]), LegacyValue::Int(1));
        assert!(f7_checked(&openrigcue_ui::ui::screens::main(&app), ejection));
        ui_act(&mut app, "set", "Wind:ejection_seat", "0").unwrap();
        assert_eq!(f7_tune(&h, &["enable_ejection_seat"]), LegacyValue::Int(0));
        f7_with(&h, &initial, &["enable_ejection_seat"], LegacyValue::Tuple(vec![]));
        app.refresh_docs();
        assert!(!f7_checked(&f7_html_with(&mut app, Screen::Wind, ejection), ejection), "a tuple shows off");
        drop(app.take_threads());
    }

    /// Tuning → Profiles → Export Profile: the profile in use is offered for download as
    /// `<game>_<track>.srs`, the track taken as stored (`None`, an empty or "0" text are kept; a value equal to 0
    /// leaves it out), with the shown vehicle (an empty name kept) in the file; the per-game Export of the list
    /// leaves the track out. Each export is a new download. The port setting is made a number here so the
    /// download stops before a browser would open, with the error that names it.
    #[test]
    fn export_of_the_profile_in_use_names_the_file_with_the_track() {
        use openrigcue_ui::ui::{dispatch as ui_act, Screen};
        let h = super::super::tests::harness();
        let backend = harness_backend(&h);
        backend.assign_setting_value("APP", "webui_port", &LegacyValue::Int(0)).unwrap();
        let mut app = mounted_app(backend.clone(), Screen::Profiles);
        let newest = |app: &openrigcue_ui::app::MyApp| {
            let number = |id: &str| id.trim_start_matches("orc-download-").parse::<usize>().unwrap();
            app.downloads.iter().max_by_key(|(id, _)| number(id)).map(|(_, file)| file.clone()).unwrap()
        };
        let export = |app: &mut openrigcue_ui::app::MyApp, act: &str, arg: &str| {
            assert_eq!(
                ui_act(app, act, arg, ""),
                Err("TypeError: can only concatenate str (not \"int\") to str".into()),
                "the browser is not opened"
            );
            newest(app)
        };
        h.context.state.session.write().game = Some("ac".into());
        h.context.state.session.write().set_location_value("Track".into(), Some("Track".into()));
        assert_eq!(export(&mut app, "profile-export-current", "").0, "ac_Track.srs");
        for (location, name) in [
            (LegacyValue::None, "ac_None.srs"),
            ("".into(), "ac_.srs"),
            ("0".into(), "ac_0.srs"),
            (LegacyValue::Bool(false), "ac.srs"),
        ] {
            h.context.state.session.write().set_location_value(location, None);
            assert_eq!(export(&mut app, "profile-export-current", "").0, name);
        }
        h.context.state.session.write().set_location_value("Track".into(), Some("Track".into()));
        assert_eq!(export(&mut app, "profile-export", "ac").0, "ac.srs", "the list's Export omits the track");
        assert_eq!(backend.profile_export("ac", &LegacyValue::Int(0)).unwrap().1, "ac.srs");
        h.context.state.session.write().set_vehicle_value("".into(), Some("".into()));
        let (_, bytes) = export(&mut app, "profile-export-current", "");
        assert_eq!(
            openrigcue_config::profiles::read_profile_file(&bytes).unwrap().vehicle_value(),
            &LegacyValue::Str("".into())
        );
        assert_eq!(app.downloads.len(), 7, "each export is a download of its own");
        drop(app.take_threads());
    }

    /// The opening tag of the rendered control `id` (e.g. `c-app-start_with_login`).
    fn f8_control_tag<'a>(html: &'a str, id: &str) -> &'a str {
        let start = html.find(&format!("id=\"{id}\"")).unwrap_or_else(|| panic!("no control {id}: {html}"));
        let start = html[..start].rfind('<').unwrap();
        &html[start..start + html[start..].find('>').unwrap()]
    }

    /// The `value` the rendered control `id` shows.
    fn f8_control_value(html: &str, id: &str) -> String {
        let tag = f8_control_tag(html, id);
        let start = tag.find(" value=\"").unwrap_or_else(|| panic!("no value in {tag}")) + " value=\"".len();
        tag[start..start + tag[start..].find('"').unwrap()].to_owned()
    }

    /// The UI on the service's own routes: the first page load mounts the interface, one main-loop pass loads
    /// the first-run profile, every screen of the sections is offered, and a Wind value the browser sends
    /// changes the service's tune without a profile reload.
    #[test]
    fn ui_runs_on_the_service() {
        use openrigcue_ui::ui::{Group, Screen};
        let h = super::super::tests::harness();
        let backend = harness_backend(&h);
        let mut app = mounted_app(backend.clone(), Screen::Home);
        app.main_loop_pass();
        assert!(app.ml.fatal_error.is_none(), "{:?}", app.ml.fatal_error);
        for (group, screens) in [
            (
                Group::Tuning,
                &[
                    Screen::Wind,
                    Screen::Shake,
                    Screen::Motion,
                    Screen::Belt,
                    Screen::Sim3d,
                    Screen::IFlag,
                    Screen::Led,
                    Screen::Routines,
                ][..],
            ),
            (Group::Games, &[Screen::Pc, Screen::Console, Screen::Telemetry][..]),
            (Group::Hardware, &[Screen::Hardware, Screen::Joystick, Screen::Compensation][..]),
            (Group::Settings, &[Screen::App][..]),
        ] {
            let offered = Screen::of_group(group, &app);
            for screen in screens {
                assert!(offered.contains(screen), "missing {group:?}/{screen:?}");
            }
        }
        // Wind → Speed.
        openrigcue_ui::ui::navigate(&mut app, Screen::Wind);
        let stored = backend.get("profile").unwrap()["tune"]["speed_factor"].as_f64().unwrap();
        assert_ne!(stored, 10.0);
        let shown = f8_control_value(&openrigcue_ui::ui::screens::main(&app), "c-wind-speed_factor");
        assert_eq!(shown.parse::<f64>().unwrap(), stored);
        // In stand-by the page is locked; with stand-by editing allowed the value reaches the service.
        openrigcue_ui::ui::dispatch(&mut app, "set", "Wind:speed_factor", "10").unwrap();
        assert_eq!(backend.get("profile").unwrap()["tune"]["speed_factor"].as_f64(), Some(stored));
        h.context.state.config.write().update(|c| c.settings.features.standby_tuning_editable = true);
        openrigcue_ui::ui::dispatch(&mut app, "set", "Wind:speed_factor", "10").unwrap();
        assert_eq!(backend.get("profile").unwrap()["tune"]["speed_factor"].as_f64(), Some(10.0));
        let load = backend.get("status").unwrap()["profile"]["load_generation"].clone();
        app.main_loop_pass();
        assert!(app.ml.fatal_error.is_none(), "{:?}", app.ml.fatal_error);
        assert_eq!(backend.get("status").unwrap()["profile"]["load_generation"], load);
        assert_eq!(f8_control_value(&openrigcue_ui::ui::screens::main(&app), "c-wind-speed_factor"), "10");
        assert!(!app.gui.full_html().is_empty());
        drop(app.take_threads());
    }

    /// A loaded profile with HapticR enabled: the main loop writes the missing HapticR defaults into the shared
    /// active profile (the fade range 94 – 100 and the thresholds 30 / 50 / 40), and the app's tune is the
    /// service's.
    #[test]
    fn hapticr_profile_load_writes_missing_defaults_into_the_shared_profile() {
        use openrigcue_config::profiles::{SaveTarget, Vehicle};
        use serde_json::json;

        let h = super::super::tests::harness();
        {
            let mut store = h.context.state.config.write();
            store.update(|configuration| {
                configuration.settings.app.enable_hapticr = true;
                let mut raw = configuration.profiles.resolve_native("emulator", &Vehicle::Unknown).unwrap().0;
                raw.as_dict_mut().unwrap().insert("haptic_effects", json!({"rpm_start_rumble":12,"obsolete":4}).into());
                configuration.profiles.save_native("emulator", &SaveTarget::Game, raw).unwrap();
            });
            *h.context.state.profile.write() = crate::profile::ActiveProfile::standby(&store);
        }
        let backend = harness_backend(&h);
        let mut app = mounted_app(backend.clone(), openrigcue_ui::ui::Screen::Home);
        app.main_loop_pass();
        assert!(app.ml.fatal_error.is_none(), "{:?}", app.ml.fatal_error);
        let shared = backend.get("profile").unwrap()["tune"]["haptic_effects"].clone();
        assert_eq!(shared, app.docs.tune["haptic_effects"]);
        for (key, value) in [
            ("rpm_start_fading", json!(94)),
            ("rpm_stop_fading", json!(100)),
            ("wheel_slip_min_activation", json!(30.0)),
            ("wheel_lock_min_activation", json!(50.0)),
            ("traction_loss_min_activation", json!(40.0)),
        ] {
            assert_eq!(shared[key].as_f64(), value.as_f64(), "{key}");
        }
        let native = h.context.state.profile.read().native_tune().item_owned("haptic_effects").unwrap();
        assert_eq!(native.item_owned("rpm_start_fading").unwrap(), LegacyValue::Int(94), "kept as an integer");
        assert!(openrigcue_ui::ui::Screen::HapticR.available(&app));
        drop(app.take_threads());
    }

    /// The optional screens (HapticR, Debug) are offered and drawn against the actual service contracts, and the
    /// Wind max speed shown in mph survives repeated main-loop passes without a write.
    #[test]
    fn optional_pages_and_mph_survive_repeated_service_passes() {
        use openrigcue_ui::ui::{Group, Screen};
        let h = super::super::tests::harness();
        h.context.state.config.write().update(|c| {
            c.settings.app.enable_hapticr = true;
            c.settings.app.speed_unit = openrigcue_config::settings::MeasurementUnit::MilesPerHour;
            c.settings.features.show_debug_page = true;
        });
        let backend = harness_backend(&h);
        let mut app = mounted_app(backend.clone(), Screen::Home);
        for _ in 0..3 {
            app.main_loop_pass();
            assert!(app.ml.fatal_error.is_none(), "{:?}", app.ml.fatal_error);
        }
        for (group, screen) in [(Group::Tuning, Screen::HapticR), (Group::Settings, Screen::Debug)] {
            assert!(Screen::of_group(group, &app).contains(&screen), "missing {group:?}/{screen:?}");
            openrigcue_ui::ui::navigate(&mut app, screen);
            assert_eq!(app.ui.screen, screen);
            assert!(!openrigcue_ui::ui::screens::main(&app).is_empty());
        }
        // Wind → Max Speed.
        openrigcue_ui::ui::navigate(&mut app, Screen::Wind);
        let html = openrigcue_ui::ui::screens::main(&app);
        assert!(html.contains("Mph"), "{html}");
        let shown = f8_control_value(&html, "c-wind-default_max_speed");
        let stored = backend.get("profile").unwrap()["tune"]["default_max_speed_kmh"].clone();
        assert_eq!(shown.parse::<f64>().unwrap(), (stored.as_f64().unwrap() * 0.621_371).trunc(), "shown in mph");
        app.main_loop_pass();
        assert!(app.ml.fatal_error.is_none(), "{:?}", app.ml.fatal_error);
        assert_eq!(f8_control_value(&openrigcue_ui::ui::screens::main(&app), "c-wind-default_max_speed"), shown);
        assert_eq!(backend.get("profile").unwrap()["tune"]["default_max_speed_kmh"], stored);
        drop(app.take_threads());
    }

    /// The harness on a configuration folder in a temporary directory, written once as after a first start,
    /// so the service's settings file is on disk.
    fn saved_harness() -> (super::super::tests::Harness, tempfile::TempDir) {
        use crate::state::{OriginalPlatform, ServiceState};
        let tmp = tempfile::tempdir().unwrap();
        let store = crate::store::ConfigStore::load(openrigcue_config::settings::paths::ConfigDir::at(
            tmp.path().join("config"),
        ))
        .unwrap();
        store.save().unwrap();
        let state = ServiceState::new(store, OriginalPlatform::Windows);
        let mut h = super::super::tests::harness();
        h.context.motion = crate::motion::MotionHandle::for_settings(
            state.config.read().settings(),
            Box::new(crate::motion::testing::OfflineHost::default()),
        );
        h.context.shakers = crate::shakers::ShakersHandle::new(
            &state,
            openrigcue_effects::shakers::SampleBank::synthesized(),
            Box::new(crate::shakers::SilentBeep),
            false,
        );
        h.context.joystick = crate::joystick::JoystickService::new(
            state.clone(),
            Default::default(),
            crate::runtime::Shared::new("Default".into()),
        );
        h.context.state = state;
        (h, tmp)
    }

    /// The changes of Settings → App (units, theme, startup page, log level) and a shortcut are kept in memory;
    /// the next navigation writes them all to the settings file, so quitting then loses nothing.
    #[test]
    fn settings_changes_reach_the_settings_file_at_the_next_navigation() {
        use openrigcue_config::settings::{MeasurementUnit, Settings};
        use openrigcue_ui::spec::Widget;
        use openrigcue_ui::ui::{dialogs::Dialog, dispatch, Screen, Theme};
        let (h, _tmp) = saved_harness();
        let file = h.context.state.config.read().dir().unwrap().settings_file();
        let backend = harness_backend(&h);
        let mut app = mounted_app(backend.clone(), Screen::App);
        let page = openrigcue_ui::ui::screens::app::page();
        let choice = |id: &str, value: &Value| {
            let Some(Widget::Select { options }) = page.control(id).map(|c| &c.widget) else { panic!("{id}") };
            options.iter().position(|o| &o.value == value).unwrap().to_string()
        };
        let stored = Settings::load(&file).unwrap();
        let level = [10, 20, 30, 40, 50].into_iter().find(|l| *l != stored.app.log_level).unwrap();
        let apex = Theme::ALL.iter().position(|t| *t == Theme::Apex).unwrap().to_string();
        dispatch(&mut app, "set", "App:measurement_unit", "1").unwrap();
        dispatch(&mut app, "set", "App:theme", &apex).unwrap();
        dispatch(&mut app, "set", "App:startup_page", &choice("startup_page", &serde_json::json!("Motion"))).unwrap();
        dispatch(&mut app, "set", "App:log_level", &choice("log_level", &serde_json::json!(level))).unwrap();
        openrigcue_ui::ui::shortcuts::open(&mut app, &["joystick_switch".to_owned()]).unwrap();
        let Some(Dialog::Shortcut(editor)) = app.ui.dialog.as_mut() else { panic!("the shortcut editor is open") };
        editor.keys = "ctrl+alt+k".into();
        dispatch(&mut app, "dialog-ok", "", "").unwrap();
        assert_eq!(Settings::load(&file).unwrap(), stored, "the changes are in memory only");
        dispatch(&mut app, "nav", "Tuning", "").unwrap();
        let written = Settings::load(&file).unwrap();
        assert_eq!(written.app.speed_unit, MeasurementUnit::MilesPerHour);
        assert_eq!(written.app.theme, "apex");
        assert_eq!(written.app.start_page, "Motion");
        assert_eq!(written.app.log_level, level);
        assert_eq!(written.shortcuts.bindings["joystick_switch"].keys, "ctrl+alt+k");
        drop(app.take_threads());
    }
}
