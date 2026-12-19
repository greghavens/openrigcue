//! SDL2 joystick enumeration and polling.
//! Polling runs on the joystick polling worker; tests use an in-memory backend and never initialize SDL.

mod ffi;

use std::collections::BTreeMap;

use super::{ControllerView, JoystickEvent, JoystickInputs};

#[derive(Debug, Clone)]
struct Device {
    guid: String,
    name: String,
    instance: i32,
    handle: usize,
    axes: i32,
    initial: BTreeMap<u32, i32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Event {
    Added { index: i32 },
    Removed { instance: i32 },
    Axis { instance: i32, index: u32, value: i32 },
    Hat { instance: i32, index: u32 },
    Button { instance: i32, index: u32, pressed: bool },
    Other { instance: i32 },
}

trait Backend {
    fn devices(&mut self) -> Result<Vec<Device>, String>;
    fn event(&mut self) -> Option<Event>;
    fn axis(&self, device: &Device, index: u32) -> i32;
}

/// An SDL joystick session. Construct, update and drop it on the joystick polling worker.
/// SDL initialization is deliberately absent from library/symbol inspection tests.
pub struct SdlJoysticks(Driver<ffi::Backend>);

impl SdlJoysticks {
    pub fn open(inputs: JoystickInputs) -> Result<Self, String> {
        let mut backend = ffi::Backend::load()?;
        backend.initialize();
        Ok(Self(Driver::new(backend, inputs)))
    }

    pub fn update(&mut self) -> Result<(), String> {
        self.0.update()
    }
}

struct Driver<B> {
    backend: B,
    inputs: JoystickInputs,
    devices: Vec<Device>,
}

impl<B: Backend> Driver<B> {
    fn new(backend: B, inputs: JoystickInputs) -> Self {
        // A session starts with an empty registry. SDL's initial Added events
        // cause enumeration during update, as do subsequent hotplug events.
        let driver = Self { backend, inputs, devices: Vec::new() };
        driver.publish(BTreeMap::new(), BTreeMap::new(), Vec::new());
        driver
    }

    fn reload(&mut self) -> Result<(), String> {
        let mut devices: Vec<Device> = Vec::new();
        for device in self.backend.devices()? {
            // A device whose GUID is already listed replaces that entry in place,
            // so the entry keeps the position of the first device with that GUID.
            if let Some(previous) = devices.iter_mut().find(|entry| entry.guid == device.guid) {
                *previous = device;
            } else {
                devices.push(device);
            }
        }
        self.devices = devices;
        Ok(())
    }

    fn update(&mut self) -> Result<(), String> {
        let mut frame: BTreeMap<String, ControllerView> = BTreeMap::new();
        let mut last_axes = BTreeMap::new();
        let mut events = Vec::new();
        while let Some(event) = self.backend.event() {
            match event {
                Event::Added { index } => {
                    self.reload()?;
                    let controller = usize::try_from(index)
                        .ok()
                        .and_then(|index| self.devices.get(index))
                        .map(|device| device.name.clone())
                        .unwrap_or_default();
                    events.push(JoystickEvent::Added { controller });
                    continue;
                }
                Event::Removed { instance } => {
                    let controller = self
                        .devices
                        .iter()
                        .find(|device| device.instance == instance)
                        .map(|device| device.name.clone())
                        .unwrap_or_default();
                    self.reload()?;
                    events.push(JoystickEvent::Removed { controller });
                    continue;
                }
                _ => {}
            }
            let instance = match event {
                Event::Axis { instance, .. }
                | Event::Hat { instance, .. }
                | Event::Button { instance, .. }
                | Event::Other { instance } => instance,
                Event::Added { .. } | Event::Removed { .. } => unreachable!(),
            };
            let Some(device) = self.devices.iter().find(|device| device.instance == instance) else {
                self.reload()?;
                continue;
            };
            let controller = device.name.clone();
            events.push(match event {
                Event::Axis { index, value, .. } => {
                    // The controller's last axis state holds this axis alone; earlier axes are dropped.
                    last_axes.insert(controller.clone(), BTreeMap::from([(index, value)]));
                    JoystickEvent::Axis { controller, index, value }
                }
                Event::Hat { index, .. } => JoystickEvent::Hat { controller, index },
                Event::Button { index, pressed, .. } => {
                    frame.entry(controller.clone()).or_default().buttons.insert(index, pressed);
                    JoystickEvent::Button { controller, index, pressed }
                }
                Event::Other { .. } => JoystickEvent::Other { controller },
                _ => unreachable!(),
            });
        }
        // Every axis is polled after draining events. Current values
        // can therefore differ from the value an earlier motion event left in `last_axes`.
        for device in &self.devices {
            for index in 0..device.axes {
                frame
                    .entry(device.name.clone())
                    .or_default()
                    .axes
                    .insert(index as u32, self.backend.axis(device, index as u32));
            }
        }
        self.publish(frame, last_axes, events);
        Ok(())
    }

    fn publish(
        &self,
        frame: BTreeMap<String, ControllerView>,
        last_axes: BTreeMap<String, BTreeMap<u32, i32>>,
        events: Vec<JoystickEvent>,
    ) {
        let mut state = self.inputs.lock();
        state.devices = self.devices.iter().map(|device| device.name.clone()).collect();
        state.native_joysticks = Some(
            self.devices
                .iter()
                .map(|device| {
                    (
                        device.guid.clone(),
                        serde_json::json!({
                            "name": device.name, "joystick": device.handle, "num_axis": device.axes,
                            "index": device.instance, "initial_axis_value": device.initial
                        }),
                    )
                })
                .collect(),
        );
        state.controllers = frame;
        state.last_axes.extend(last_axes);
        // Motion/recorder readers inspect the latest shared pass, while the
        // shortcut worker consumes the complete ordered event stream.
        state.readers.retain(|reader| reader.strong_count() != 0);
        for event in events {
            state.publish(event);
        }
    }
}
