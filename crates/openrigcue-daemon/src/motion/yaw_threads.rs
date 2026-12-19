//! The two background threads of the Yaw VR driver: discovery (UDP broadcast, fills the device list) and
//! feedback (UDP reports: battery, motion-compensation yaw, link loss).
//!
//! Both start with the service, feedback first, then discovery, and are never stopped.
//! Discovery loops for the whole run, but only broadcasts while the selected model's manufacturer
//! is Yaw VR, pausing 5 s after each round. Feedback binds `[Yaw VR] udp_port` once and reads it for the whole
//! run; when the bind fails the thread ends with the error.
//!
//! Start-up also creates the zeroed `YawVRGEFile` block for the whole run
//! ([`open_game_engine_export`]); the feedback thread fills it.

use std::io;
use std::sync::Arc;
use std::thread::JoinHandle;

use openrigcue_devices::motion::yaw_vr::export::GameEngineExport;
use openrigcue_devices::motion::yaw_vr::{net, YawShared, YawVrSettings};
use openrigcue_devices::motion::{motion_model, LiveSettings};

use super::drivers::DriverSettings;

/// Manufacturer whose models the discovery serves.
const YAW_VR: &str = "Yaw VR";

/// The discovery's check: the selected model's manufacturer is Yaw VR.
pub fn yaw_vr_selected(model: &str) -> bool {
    motion_model(model, false).is_some_and(|m| m.manufacturer == YAW_VR)
}

/// Creates the zeroed `YawVRGEFile` block in the
/// bridge's mirror directory `dir`, for the whole run. `None` without a directory, or when the file cannot be
/// created (logged; the Yaw VR driver works without it).
pub fn open_game_engine_export(dir: Option<&std::path::Path>) -> Option<Arc<GameEngineExport>> {
    let dir = dir?;
    match GameEngineExport::create(GameEngineExport::path_in(dir)) {
        Ok(export) => Some(Arc::new(export)),
        Err(error) => {
            tracing::warn!(%error, "cannot create the YawVRGEFile export");
            None
        }
    }
}

/// Starts the threads' bodies. The default runs the driver's real sockets; tests use fakes. `Err` only when a
/// thread cannot be created.
pub trait YawNet {
    /// Feedback: binds the feedback port on its thread, then reads it for the whole run.
    fn feedback(
        &mut self,
        settings: LiveSettings<YawVrSettings>,
        shared: LiveSettings<YawShared>,
        selected: Box<dyn Fn() -> bool + Send>,
    ) -> io::Result<JoinHandle<()>>;
    /// Discovery: a discovery round every 5 s while `selected()`, for the whole run.
    fn discovery(
        &mut self,
        settings: LiveSettings<YawVrSettings>,
        shared: LiveSettings<YawShared>,
        selected: Box<dyn Fn() -> bool + Send>,
    ) -> io::Result<JoinHandle<()>>;
}

/// The Yaw VR driver's own threads ([`net::start_read_response`], [`net::start_call_devices`]); the feedback thread
/// stores each report in the `YawVRGEFile` block when there is one.
#[derive(Debug, Default)]
pub struct SystemYawNet {
    export: Option<Arc<GameEngineExport>>,
}

impl SystemYawNet {
    pub fn with_export(export: Option<Arc<GameEngineExport>>) -> SystemYawNet {
        SystemYawNet { export }
    }
}

impl YawNet for SystemYawNet {
    fn feedback(
        &mut self,
        settings: LiveSettings<YawVrSettings>,
        shared: LiveSettings<YawShared>,
        selected: Box<dyn Fn() -> bool + Send>,
    ) -> io::Result<JoinHandle<()>> {
        net::start_read_response(settings, shared, self.export.clone(), selected)
    }

    fn discovery(
        &mut self,
        settings: LiveSettings<YawVrSettings>,
        shared: LiveSettings<YawShared>,
        selected: Box<dyn Fn() -> bool + Send>,
    ) -> io::Result<JoinHandle<()>> {
        net::start_call_devices(settings, shared, selected)
    }
}

/// Starts the feedback thread, then the discovery thread; both run for
/// the whole process (without a stop). `selected` is the manufacturer check both make.
/// A feedback thread whose port cannot be bound ends with the error on its own thread.
pub(super) fn start(
    net: &mut impl YawNet,
    drivers: &DriverSettings,
    selected: impl Fn() -> bool + Clone + Send + 'static,
) -> io::Result<Vec<JoinHandle<()>>> {
    Ok(vec![
        net.feedback(drivers.yaw_vr.clone(), drivers.yaw_shared.clone(), Box::new(selected.clone()))?,
        net.discovery(drivers.yaw_vr.clone(), drivers.yaw_shared.clone(), Box::new(selected))?,
    ])
}
