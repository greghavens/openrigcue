//! The hotkey runtime against a service state, driven by fake controller and keyboard event streams (no
//! device, socket or file outside a temporary directory is used).

use std::sync::Arc;

use openrigcue_config::settings::{Binding, Configuration};
use openrigcue_effects::accessories::dispatcher::Accessories;
use openrigcue_effects::shakers::SampleBank;
use openrigcue_sources::api::{JoystickEvents, JoystickInputs};
use openrigcue_sources::derive::Dispatcher;

use super::keyboard::{KeyEvent, KeyboardHotkeys, KEY_DOWN, KEY_UP};
use super::*;
use crate::games::GameSetup;
use crate::motion::testing::OfflineHost;
use crate::motion::MotionHandle;
use crate::profile::{MainLoop, MainLoopHandle};
use crate::runtime::OutputMode;
use crate::shakers::{ShakersHandle, SilentBeep};
use crate::state::{OriginalPlatform, ServiceState};
use crate::store::ConfigStore;
use crate::telemetry::TelemetryHandle;

const WHEEL: &str = "Fanatec Wheel";
const CTRL: u16 = 29;
const SHIFT: u16 = 42;

struct Rig {
    ctx: ApiContext,
    inputs: JoystickInputs,
    events: JoystickEvents,
    buttons: ButtonHotkeys,
    keys: KeyboardHotkeys,
    _tmp: tempfile::TempDir,
}

fn rig(platform: OriginalPlatform) -> Rig {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(tmp.path().join("export")).unwrap();
    let state = ServiceState::new(ConfigStore::in_memory(Configuration::first_run()), platform);
    let motion = MotionHandle::for_settings(state.config.read().settings(), Box::new(OfflineHost::default()));
    let shakers = ShakersHandle::new(&state, SampleBank::synthesized(), Box::new(SilentBeep), false);
    let setup = GameSetup::discover(tmp.path(), &Default::default());
    let inputs = JoystickInputs::default();
    let ctx = ApiContext {
        state,
        telemetry: TelemetryHandle::new(Dispatcher::new(Vec::new())),
        motion,
        shakers,
        accessories: Arc::new(Accessories::new(std::time::Instant::now())),
        compensation: crate::compensation::VrCompensation::new(None, tmp.path().join("rig-pose")),
        main_loop: MainLoopHandle::new(MainLoop::new(setup, tmp.path().join("proc"))),
        srs_install: None,
        host_ip: "127.0.0.1".into(),
        remote_control_url: None,
        voice: crate::voice::Voice::off(),
        ui: Arc::new(crate::api::ui_state::UiServices::off()),
        joystick: crate::joystick::JoystickService::offline(),
        hotkeys: Hotkeys::new(inputs.clone(), tmp.path()),
    };
    let events = inputs.events();
    inputs.connect(WHEEL);
    Rig { ctx, inputs, events, buttons: ButtonHotkeys::default(), keys: KeyboardHotkeys::default(), _tmp: tmp }
}

impl Rig {
    fn bind(&self, action: &str, keys: &str, buttons: &str) {
        self.ctx.state.config.write().update(|c| {
            c.settings.shortcuts.bindings.insert(action.into(), Binding { keys: keys.into(), buttons: buttons.into() });
        });
    }

    /// One controller pass over what the fake controller sent since the previous one.
    fn pass(&mut self) {
        let events = self.events.take();
        axis_pass(&self.ctx, &mut self.buttons, &events);
    }

    fn click(&mut self, button: u32) {
        self.inputs.button_event(WHEEL, button, true);
        self.pass();
        self.inputs.button_event(WHEEL, button, false);
        self.pass();
    }

    fn key(&mut self, code: u16, value: i32) {
        key_pass(&self.ctx, &mut self.keys, KeyEvent { code, value });
    }

    /// Presses the keys in order, then releases them in reverse order.
    fn combo(&mut self, codes: &[u16]) {
        for code in codes {
            self.key(*code, KEY_DOWN);
        }
        for code in codes.iter().rev() {
            self.key(*code, KEY_UP);
        }
    }

    fn switches(&self) -> crate::runtime::Switches {
        self.ctx.state.controls.read().switches
    }
}

/// A controller button bound to `motion_box_switch` toggles motion once per press, from a fake event stream
/// through the joystick inputs; the gamepad table follows the button.
#[test]
fn controller_button_toggles_motion() {
    let mut r = rig(OriginalPlatform::Windows);
    r.bind("motion_box_switch", "", &format!("{WHEEL}^BTN_3"));
    r.pass();
    assert!(r.switches().motion);
    r.inputs.button_event(WHEEL, 3, true);
    r.pass();
    assert!(!r.switches().motion);
    assert_eq!(r.ctx.hotkeys.captured_button(WHEEL).as_deref(), Some("BTN_3"));
    r.inputs.button_event(WHEEL, 3, false);
    r.pass();
    assert!(!r.switches().motion, "a release does nothing");
    assert_eq!(r.ctx.hotkeys.captured_button(WHEEL), None);
    r.click(3);
    assert!(r.switches().motion);
}

/// The default keyboard bindings under the Windows rules: ctrl+shift+f1 cycles the wind, f5 the shakers,
/// f3 motion, f4 the LEDs, f11 the belt.
#[test]
fn default_keyboard_bindings() {
    let mut r = rig(OriginalPlatform::Windows);
    r.combo(&[CTRL, SHIFT, 59]);
    assert_eq!(r.switches().wind, OutputMode::AlwaysOn);
    r.combo(&[CTRL, SHIFT, 59]);
    assert_eq!(r.switches().wind, OutputMode::Off);
    r.combo(&[CTRL, SHIFT, 63]);
    assert!(!r.switches().shakers);
    r.combo(&[CTRL, SHIFT, 61]);
    assert!(!r.switches().motion);
    r.combo(&[CTRL, SHIFT, 62]);
    assert_eq!(r.switches().led, OutputMode::AlwaysOn);
    r.combo(&[CTRL, SHIFT, 87]);
    assert!(r.switches().belt);
}
