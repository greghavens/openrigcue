//! Construction of every registered listener with the configured ports and options.
//! Each factory reads its listener's settings either when the listener is loaded or when its worker runs;
//! PMR reads on each retry, while War Thunder reads once at worker entry.

use std::path::Path;

use openrigcue_config::patch::{SteamLibraries, SteamPlugin};
use openrigcue_config::settings::{JoystickProfiles, Settings};
use openrigcue_sources::api::joystick::JoystickAssignment;
use openrigcue_sources::api::{ApiDecoder, JoystickInputs, JoystickOptions, JoystickProfile, JoystickSource};
use openrigcue_sources::derive::Listener;
use openrigcue_sources::process_memory::elite_dangerous::{EliteDangerous, EliteSettings};
use openrigcue_sources::process_memory::simconnect::aircraft::Simulator;
use openrigcue_sources::process_memory::simconnect::{AttitudeInversion, FlightSimSettings, FlightSimulator};
use openrigcue_sources::process_memory::{
    bus_sim::BusSim, dynamic_cab::DynamicCab, farming_simulator::FarmingSimulator, no_limits2::NoLimits2,
    vracer::VRacer, war_thunder::WarThunder,
};
use openrigcue_sources::shared_memory::assetto_corsa::{AcGame, AssettoCorsa};
use openrigcue_sources::shared_memory::iracing::{Iracing, IracingOptions};
use openrigcue_sources::shared_memory::piboso::{self, Piboso};
use openrigcue_sources::shared_memory::raceroom::{RaceRoom, R3E_DATA_FILE};
use openrigcue_sources::shared_memory::rfactor1::{RfactorOne, RfactorOneVariant};
use openrigcue_sources::shared_memory::simbin::{SimBin, SimBinTitle};
use openrigcue_sources::shared_memory::{
    assetto_corsa_evo::AssettoCorsaEvo, automobilista2::Automobilista2, falcon_bms::FalconBms, il2_cliffs::Il2Cliffs,
    project_cars::ProjectCars, project_cars2::ProjectCars2, rfactor2::Rfactor2, space_monkey::SpaceMonkey,
    trackmania::TrackMania, trucksim::TruckSim, warplanes::Warplanes,
};
use openrigcue_sources::udp_flight::{
    aces_high::AcesHighDecoder, aerofly::AeroflyDecoder, condor::CondorDecoder, dcs::DcsDecoder,
    fly_inside::FlyInsideDecoder, il2::Il2Source, silent_wings::SilentWingsDecoder, xplane::XPlaneOptions,
    xplane::XPlaneSource, Decoder, PolledUdpSource,
};
use openrigcue_sources::udp_racing::codemasters::{dirt::DirtSource, f1_classic::F1ClassicSource, grid::GridSource};
use openrigcue_sources::udp_racing::codemasters::{tdusc::TduscSource, wrc::WrcSource};
use openrigcue_sources::udp_racing::ea_f1::season2018::F1Season2018Source;
use openrigcue_sources::udp_racing::ea_f1::seasons::{F1SeasonSource, Season};
use openrigcue_sources::udp_racing::forward::Forwarder;
use openrigcue_sources::udp_racing::gran_turismo::{GranTurismo, GranTurismoSettings, GranTurismoSource};
use openrigcue_sources::udp_racing::project_motor_racing::{NetworkPortsReader, PmRacingSettings, PmRacingSource};
use openrigcue_sources::udp_racing::socket::ImportedPort;
use openrigcue_sources::udp_racing::{
    assetto_corsa_udp::AssettoCorsaUdpSource, beamng::BeamNgSource, drift_physics::DriftPhysicsSource,
    epic_roller_coasters::EpicRollerCoastersSource, forza::ForzaSource, gtav::GtavSource, hyperstorm::HyperStormSource,
    iron_rebellion::IronRebellionSource, kartkraft::KartKraftSource, live_for_speed::LiveForSpeedSource,
    motogp::MotoGpSource, project_cars::ProjectCarsSource, project_cars2::ProjectCars2Source, rbr::RbrSource,
    red_rover::RedRoverSource, the_crew::TheCrewSource, touring_karts::TouringKartsSource, vector36::Vector36Source,
    wrc2023::Wrc2023Source, wreckfest2::Wreckfest2Source,
};

use super::sources::ForwardingVRacer;
use super::{GameListener, GameSource, SourceContext, SourceOutputs};
use crate::runtime::Shared;

/// What building the listeners reads besides the settings.
pub struct ListenerInputs<'a> {
    pub settings: &'a Settings,
    /// The documents folder: Elite Dangerous keeps its offsets archive there.
    pub documents: &'a Path,
    /// The runtime directory the pipe listeners (DynamicCab, Farming Simulator) bind their relay sockets below
    /// ([`ServiceOptions::runtime_dir`](crate::ServiceOptions::runtime_dir)).
    pub runtime_dir: &'a Path,
    /// Steam libraries, where RaceRoom's `r3e-data.json` is looked for.
    pub steam: Option<&'a SteamLibraries>,
    /// Controller states the joystick listener maps.
    pub joystick_inputs: JoystickInputs,
    pub joystick_runtime: Option<openrigcue_sources::api::joystick::JoystickRuntimeReader>,
    /// Live settings read by game workers at their own session boundaries.
    pub network_ports_reader: Option<NetworkPortsReader>,
    pub pause_reader: Option<openrigcue_sources::shared_memory::NativePauseReader>,
    pub game_reader: Option<openrigcue_sources::shared_memory::NativeGameReader>,
    pub iracing_dams_reader: Option<openrigcue_sources::shared_memory::iracing::NativeDamsReader>,
    pub xplane_lateral_reader: Option<openrigcue_sources::udp_flight::xplane::NativeLateralReader>,
    pub console_reader: Option<openrigcue_sources::udp_racing::gran_turismo::NativeConsoleReader>,
    pub windows_reader: Option<openrigcue_sources::shared_memory::NativeWindowsReader>,
    pub context: Shared<SourceContext>,
    pub outputs: Shared<SourceOutputs>,
}

pub fn network_ports_reader(config: Shared<crate::store::ConfigStore>) -> NetworkPortsReader {
    std::sync::Arc::new(move || {
        config
            .read()
            .settings()
            .native_snapshot()
            .get("NETWORK_PORT")
            .and_then(|value| value.as_dict())
            .cloned()
            .unwrap_or_default()
    })
}

/// The required APP pause value at a channel read, after releasing the config lock.
pub fn pause_reader(config: Shared<crate::store::ConfigStore>) -> openrigcue_sources::shared_memory::NativePauseReader {
    std::sync::Arc::new(move || {
        config
            .read()
            .settings()
            .native_snapshot()
            .get("APP")?
            .as_dict()?
            .get("pause_telemetry_when_not_playing")
            .cloned()
    })
}

pub fn iracing_dams_reader(
    config: Shared<crate::store::ConfigStore>,
) -> openrigcue_sources::shared_memory::iracing::NativeDamsReader {
    std::sync::Arc::new(move || {
        config.read().settings().native_snapshot().get("CUSTOM_FEATURES")?.as_dict()?.get("dams_front_tl_mode").cloned()
    })
}

pub fn xplane_lateral_reader(
    config: Shared<crate::store::ConfigStore>,
) -> openrigcue_sources::udp_flight::xplane::NativeLateralReader {
    std::sync::Arc::new(move || {
        config
            .read()
            .settings()
            .native_snapshot()
            .get("CUSTOM_FEATURES")?
            .as_dict()?
            .get("rollback_xplane_latg")
            .cloned()
    })
}

pub fn console_reader(
    config: Shared<crate::store::ConfigStore>,
) -> openrigcue_sources::udp_racing::gran_turismo::NativeConsoleReader {
    std::sync::Arc::new(move || {
        config.read().settings().native_snapshot().get("APP")?.as_dict()?.get("playstation_ip").cloned()
    })
}

pub fn windows_reader(
    snapshot: Shared<openrigcue_config::detect::SystemSnapshot>,
) -> openrigcue_sources::shared_memory::NativeWindowsReader {
    std::sync::Arc::new(move || snapshot.read().windows.clone())
}

pub fn motion_model_reader(
    config: Shared<crate::store::ConfigStore>,
) -> openrigcue_sources::process_memory::simconnect::NativeModelReader {
    std::sync::Arc::new(move || {
        config.read().settings().native_snapshot().get("MOTIONBOX")?.as_dict()?.get("model").cloned()
    })
}

pub fn elite_pid_reader(
    snapshot: Shared<openrigcue_config::detect::SystemSnapshot>,
) -> openrigcue_sources::process_memory::elite_dangerous::NativePidReader {
    std::sync::Arc::new(move || {
        snapshot.read().processes.get(openrigcue_sources::process_memory::elite_dangerous::PROCESS_NAME).copied()
    })
}

/// Ordinary forwarding string lists are read from current settings independently
/// of the main dispatcher, including after that thread has ended.
pub fn forwarding_reader(
    config: Shared<crate::store::ConfigStore>,
) -> openrigcue_sources::udp_racing::forward::ForwardingEntriesReader {
    std::sync::Arc::new(move |key| config.read().settings().port_forwarding.get(key).cloned())
}

impl ListenerInputs<'_> {
    fn pmracing(&self) -> PmRacingSource {
        match &self.network_ports_reader {
            Some(reader) => PmRacingSource::with_live_network_ports(reader.clone()),
            None => PmRacingSource::new(PmRacingSettings {
                network_ports: self
                    .settings
                    .native_snapshot()
                    .get("NETWORK_PORT")
                    .and_then(|value| value.as_dict())
                    .cloned()
                    .unwrap_or_default(),
            }),
        }
    }

    fn acudp_listener_with<T>(&self, build: impl FnOnce(NetworkPortsReader) -> T) -> Option<T> {
        let reader = self.network_ports_reader.clone().unwrap_or_else(|| {
            let ports = self
                .settings
                .native_snapshot()
                .get("NETWORK_PORT")
                .and_then(|value| value.as_dict())
                .cloned()
                .unwrap_or_default();
            std::sync::Arc::new(move || ports.clone())
        });
        Some(build(reader))
    }

    fn probe_listener(&self, key: &str) -> Option<Box<dyn Listener>> {
        #[cfg(test)]
        tests::note_port_key(key);
        let raw = self.settings.native_snapshot();
        let port = raw
            .get("NETWORK_PORT")
            .and_then(|section| section.as_dict())
            .and_then(|section| section.get(key))
            .and_then(ImportedPort::from_native);
        let Some(port) = port else {
            tracing::warn!(key, "listener not imported: configured network port missing or invalid");
            return None;
        };
        Some(match key {
            "grid" => self.wrap(GridSource::from_imported_port(port)),
            "f1" => self.wrap(F1ClassicSource::from_imported_port(port)),
            _ => return None,
        })
    }

    /// Construct a season from its load-time port, before its receiver starts.
    fn season_listener_with<T>(&self, season: Season, build: impl FnOnce(Season, ImportedPort) -> T) -> Option<T> {
        let key = season.id();
        #[cfg(test)]
        tests::note_port_key(key);
        let raw = self.settings.native_snapshot();
        let port = raw
            .get("NETWORK_PORT")
            .and_then(|section| section.as_dict())
            .and_then(|section| section.get(key))
            .and_then(ImportedPort::from_native);
        let Some(port) = port else {
            tracing::warn!(key, "listener not imported: configured network port missing or invalid");
            return None;
        };
        Some(build(season, port))
    }

    fn season_2018_listener_with<T>(&self, build: impl FnOnce(ImportedPort) -> T) -> Option<T> {
        #[cfg(test)]
        tests::note_port_key("f12018");
        let raw = self.settings.native_snapshot();
        let port = raw.get("NETWORK_PORT")?.as_dict()?.get("f12018").and_then(ImportedPort::from_native)?;
        Some(build(port))
    }

    fn il2_listener_with<T>(&self, build: impl FnOnce(ImportedPort) -> T) -> Option<T> {
        #[cfg(test)]
        tests::note_port_key("il2");
        let raw = self.settings.native_snapshot();
        let port = raw.get("NETWORK_PORT")?.as_dict()?.get("il2").and_then(ImportedPort::from_native)?;
        Some(build(port))
    }

    fn xplane_listener_with<T>(&self, build: impl FnOnce(ImportedPort, XPlaneOptions) -> T) -> Option<T> {
        #[cfg(test)]
        tests::note_port_key("xplane");
        let raw = self.settings.native_snapshot();
        let port = raw.get("NETWORK_PORT")?.as_dict()?.get("xplane").and_then(ImportedPort::from_native)?;
        Some(build(port, self.xplane_import_options()?))
    }

    fn vracer_listener_with<T>(&self, build: impl FnOnce(ImportedPort) -> T) -> Option<T> {
        #[cfg(test)]
        tests::note_port_key("vracer");
        let raw = self.settings.native_snapshot();
        let port = raw.get("NETWORK_PORT")?.as_dict()?.get("vracer").and_then(ImportedPort::from_native)?;
        Some(build(port))
    }

    fn nl2_listener_with<T>(&self, build: impl FnOnce(ImportedPort) -> T) -> Option<T> {
        #[cfg(test)]
        tests::note_port_key("nl2");
        let raw = self.settings.native_snapshot();
        let port = raw.get("NETWORK_PORT")?.as_dict()?.get("nl2").and_then(ImportedPort::from_native)?;
        Some(build(port))
    }

    fn bussim_listener_with<T>(&self, build: impl FnOnce(String) -> T) -> Option<T> {
        #[cfg(test)]
        tests::note_port_key("bussim");
        let raw = self.settings.native_snapshot();
        let port = raw.get("NETWORK_PORT")?.as_dict()?.get("bussim")?.py_str()?;
        Some(build(port))
    }

    fn warthunder_listener_with<T>(&self, build: impl FnOnce(NetworkPortsReader) -> T) -> T {
        #[cfg(test)]
        tests::note_port_key("warthunder");
        let reader = self.network_ports_reader.clone().unwrap_or_else(|| {
            let ports = self
                .settings
                .native_snapshot()
                .get("NETWORK_PORT")
                .and_then(|value| value.as_dict())
                .cloned()
                .unwrap_or_default();
            std::sync::Arc::new(move || ports.clone())
        });
        build(reader)
    }

    fn dashboard_listener_with<T>(&self, key: &str, build: impl FnOnce(ImportedPort) -> T) -> Option<T> {
        debug_assert!(matches!(key, "forza" | "beamng"));
        #[cfg(test)]
        tests::note_port_key(key);
        let raw = self.settings.native_snapshot();
        let port = raw.get("NETWORK_PORT")?.as_dict()?.get(key).and_then(ImportedPort::from_native)?;
        Some(build(port))
    }

    fn gran_turismo_listener_with<T>(&self, key: &str, build: impl FnOnce(ImportedPort) -> T) -> Option<T> {
        debug_assert!(matches!(key, "gt7" | "gtsport"));
        #[cfg(test)]
        tests::note_port_key(key);
        let raw = self.settings.native_snapshot();
        let port = raw.get("NETWORK_PORT")?.as_dict()?.get(key).and_then(ImportedPort::from_native)?;
        Some(build(port))
    }

    fn project_cars_listener_with<T>(&self, key: &str, build: impl FnOnce(ImportedPort) -> T) -> Option<T> {
        debug_assert!(matches!(key, "projectcarsudp" | "projectcars2udp"));
        #[cfg(test)]
        tests::note_port_key(key);
        let raw = self.settings.native_snapshot();
        let port = raw.get("NETWORK_PORT")?.as_dict()?.get(key).and_then(ImportedPort::from_native)?;
        Some(build(port))
    }

    fn error_set_listener_with<T>(&self, key: &str, build: impl FnOnce(ImportedPort) -> T) -> Option<T> {
        debug_assert!(matches!(key, "wrc2023" | "kartkraft"));
        #[cfg(test)]
        tests::note_port_key(key);
        let raw = self.settings.native_snapshot();
        let port = raw.get("NETWORK_PORT")?.as_dict()?.get(key).and_then(ImportedPort::from_native)?;
        Some(build(port))
    }

    fn simple_listener(&self, key: &str) -> Option<Box<dyn Listener>> {
        #[cfg(test)]
        tests::note_port_key(key);
        let raw = self.settings.native_snapshot();
        let port = raw.get("NETWORK_PORT")?.as_dict()?.get(key).and_then(ImportedPort::from_native)?;
        match key {
            "ironrebellion" => Some(self.wrap(IronRebellionSource::from_imported_port(port))),
            "thecrew" => Some(self.wrap(TheCrewSource::from_imported_port(port))),
            "gtav" => Some(self.wrap(GtavSource::from_imported_port(port))),
            _ => None,
        }
    }

    fn compact_listener(&self, key: &str) -> Option<Box<dyn Listener>> {
        #[cfg(test)]
        tests::note_port_key(key);
        let raw = self.settings.native_snapshot();
        let port = raw.get("NETWORK_PORT")?.as_dict()?.get(key).and_then(ImportedPort::from_native)?;
        match key {
            "driftphysicscrew" => Some(self.wrap(DriftPhysicsSource::from_imported_port(port))),
            "hyperstorm" => Some(self.wrap(HyperStormSource::from_imported_port(port))),
            "vector36" => Some(self.wrap(Vector36Source::from_imported_port(port))),
            _ => None,
        }
    }

    fn text_stream_listener(&self, key: &str) -> Option<Box<dyn Listener>> {
        #[cfg(test)]
        tests::note_port_key(key);
        let raw = self.settings.native_snapshot();
        let port = raw.get("NETWORK_PORT")?.as_dict()?.get(key).and_then(ImportedPort::from_native)?;
        match key {
            "redrover" => Some(self.wrap(RedRoverSource::from_imported_port(port))),
            "epic" => Some(self.wrap(EpicRollerCoastersSource::from_imported_port(port))),
            _ => None,
        }
    }

    fn rbr_listener(&self) -> Option<Box<dyn Listener>> {
        #[cfg(test)]
        tests::note_port_key("rbr");
        let raw = self.settings.native_snapshot();
        let port = raw.get("NETWORK_PORT")?.as_dict()?.get("rbr").and_then(ImportedPort::from_native)?;
        Some(self.wrap(RbrSource::from_imported_port(port)))
    }

    fn final_poll_listener(&self, key: &str) -> Option<Box<dyn Listener>> {
        #[cfg(test)]
        tests::note_port_key(key);
        let raw = self.settings.native_snapshot();
        let port = raw.get("NETWORK_PORT")?.as_dict()?.get(key).and_then(ImportedPort::from_native)?;
        match key {
            "motogp" => Some(self.wrap(MotoGpSource::from_imported_port(port))),
            "touringkarts" => Some(self.wrap(TouringKartsSource::from_imported_port(port))),
            _ => None,
        }
    }

    fn wreckfest_listener(&self) -> Option<Box<dyn Listener>> {
        #[cfg(test)]
        tests::note_port_key("wreckfest2");
        let raw = self.settings.native_snapshot();
        let port = raw.get("NETWORK_PORT")?.as_dict()?.get("wreckfest2").and_then(ImportedPort::from_native)?;
        Some(self.wrap(self.wreckfest(port)))
    }

    fn wreckfest(&self, port: ImportedPort) -> Wreckfest2Source {
        let mut source = Wreckfest2Source::from_imported_port(port, self.pause());
        source.set_pause_reader(self.native_pause_reader());
        source
    }

    fn lfs_listener(&self) -> Option<Box<dyn Listener>> {
        #[cfg(test)]
        tests::note_port_key("lfs");
        let raw = self.settings.native_snapshot();
        let port = raw.get("NETWORK_PORT")?.as_dict()?.get("lfs").and_then(ImportedPort::from_native)?;
        Some(self.wrap(LiveForSpeedSource::from_imported_port(port)))
    }

    fn remaining_codemasters_listener(&self, key: &str) -> Option<Box<dyn Listener>> {
        #[cfg(test)]
        tests::note_port_key(key);
        let raw = self.settings.native_snapshot();
        let port = raw.get("NETWORK_PORT")?.as_dict()?.get(key).and_then(ImportedPort::from_native)?;
        match key {
            "dirt" => Some(self.wrap(DirtSource::from_imported_port(port))),
            "wrc" => Some(self.wrap(WrcSource::from_imported_port(port))),
            "tdusc" => Some(self.wrap(TduscSource::from_imported_port(port))),
            _ => None,
        }
    }

    fn quiet_flight_listener<D: Decoder + Default>(&self) -> Option<Box<dyn Listener>>
    where
        PolledUdpSource<D>: GameSource + 'static,
    {
        debug_assert!(matches!(D::ID, "condor" | "silentwings" | "aeroflyfs2"));
        #[cfg(test)]
        tests::note_port_key(D::ID);
        let raw = self.settings.native_snapshot();
        let port = raw.get("NETWORK_PORT")?.as_dict()?.get(D::ID).and_then(ImportedPort::from_native)?;
        Some(self.wrap(PolledUdpSource::from_imported_port(D::default(), port)))
    }

    fn text_flight_listener<D: Decoder + Default>(&self) -> Option<Box<dyn Listener>>
    where
        PolledUdpSource<D>: GameSource + 'static,
    {
        debug_assert!(matches!(D::ID, "aceshigh" | "flyinside"));
        #[cfg(test)]
        tests::note_port_key(D::ID);
        let raw = self.settings.native_snapshot();
        let port = raw.get("NETWORK_PORT")?.as_dict()?.get(D::ID).and_then(ImportedPort::from_native)?;
        Some(self.wrap(PolledUdpSource::from_imported_port(D::default(), port)))
    }

    fn diagnostic_flight_listener<D: Decoder + Default>(&self) -> Option<Box<dyn Listener>>
    where
        PolledUdpSource<D>: GameSource + 'static,
    {
        debug_assert!(matches!(D::ID, "dcs" | "api"));
        #[cfg(test)]
        tests::note_port_key(D::ID);
        let raw = self.settings.native_snapshot();
        let port = raw.get("NETWORK_PORT")?.as_dict()?.get(D::ID).and_then(ImportedPort::from_native)?;
        Some(self.wrap(PolledUdpSource::from_imported_port(D::default(), port)))
    }

    fn pause(&self) -> bool {
        self.settings.app.pause_telemetry_when_not_playing
    }

    fn native_pause_reader(&self) -> openrigcue_sources::shared_memory::NativePauseReader {
        self.pause_reader.clone().unwrap_or_else(|| {
            let value = self
                .settings
                .native_snapshot()
                .get("APP")
                .and_then(|app| app.as_dict())
                .and_then(|app| app.get("pause_telemetry_when_not_playing"))
                .cloned();
            std::sync::Arc::new(move || value.clone())
        })
    }

    fn rfactor2(&self) -> Rfactor2 {
        let mut source = Rfactor2::new(self.pause());
        source.set_pause_reader(self.native_pause_reader());
        source
    }

    fn iracing(&self) -> Iracing {
        let mut source = Iracing::new(IracingOptions::default());
        source.set_pause_reader(self.native_pause_reader());
        source.set_dams_reader(self.iracing_dams_reader.clone().unwrap_or_else(|| {
            let value = self
                .settings
                .native_snapshot()
                .get("CUSTOM_FEATURES")
                .and_then(|section| section.as_dict())
                .and_then(|section| section.get("dams_front_tl_mode"))
                .cloned();
            std::sync::Arc::new(move || value.clone())
        }));
        source
    }

    fn xplane_import_options(&self) -> Option<XPlaneOptions> {
        let raw = self.settings.native_snapshot();
        let features = raw.get("CUSTOM_FEATURES")?.as_dict()?;
        // These load-time comparisons are exact equality with 'yes', not the lenient boolean parse.
        let invert_yaw = features.get("xplane_invert_yaw")?.as_str() == Some("yes");
        let invert_roll = features.get("xplane_invert_roll")?.as_str() == Some("yes");
        let invert_pitch = features.get("xplane_invert_pitch")?.as_str() == Some("yes");
        Some(XPlaneOptions {
            invert_pitch,
            invert_roll,
            invert_yaw,
            lateral_g_from_local_ax: self.settings.features.rollback_xplane_lateral_g,
        })
    }

    fn xplane(&self, port: ImportedPort, options: XPlaneOptions) -> XPlaneSource {
        let mut source = XPlaneSource::from_imported_port(port, options);
        source.set_lateral_reader(self.xplane_lateral_reader.clone().unwrap_or_else(|| {
            let value = self
                .settings
                .native_snapshot()
                .get("CUSTOM_FEATURES")
                .and_then(|section| section.as_dict())
                .and_then(|section| section.get("rollback_xplane_latg"))
                .cloned();
            std::sync::Arc::new(move || value.clone())
        }));
        source
    }

    fn native_game_reader(&self) -> openrigcue_sources::shared_memory::NativeGameReader {
        self.game_reader.clone().unwrap_or_else(|| {
            let context = self.context.clone();
            std::sync::Arc::new(move || context.read().game_running.clone().unwrap_or_else(|| "none".to_owned()))
        })
    }

    fn falcon(&self) -> FalconBms {
        let context = self.context.clone();
        let mut source = FalconBms::new(Box::new(move || context.read().window_titles.clone()));
        if let Some(reader) = &self.windows_reader {
            source.set_windows_reader(reader.clone());
        }
        source
    }

    fn space_monkey(&self) -> SpaceMonkey {
        let mut source = SpaceMonkey::new();
        if let Some(reader) = &self.windows_reader {
            source.set_windows_reader(reader.clone());
        }
        source
    }

    fn assetto_corsa(&self) -> AssettoCorsa {
        let mut source = AssettoCorsa::new(AcGame::AssettoCorsa, self.pause());
        source.set_native_readers(self.native_game_reader(), self.native_pause_reader());
        source
    }

    fn assetto_corsa_evo(&self) -> AssettoCorsaEvo {
        let mut source = AssettoCorsaEvo::new(self.pause());
        source.set_native_readers(self.native_game_reader(), self.native_pause_reader());
        source
    }

    fn project_cars(&self) -> ProjectCars {
        let mut source = ProjectCars::new(self.pause());
        source.set_pause_reader(self.native_pause_reader());
        source
    }

    fn project_cars2(&self) -> ProjectCars2 {
        let mut source = ProjectCars2::new(self.pause());
        source.set_pause_reader(self.native_pause_reader());
        source
    }

    fn automobilista2(&self) -> Automobilista2 {
        let mut source = Automobilista2::new(self.pause());
        source.set_pause_reader(self.native_pause_reader());
        source
    }

    /// Whether the configured motion platform is a Yaw VR one (Elite Dangerous and MSFS let their yaw through).
    fn yaw_vr_platform(&self) -> bool {
        openrigcue_devices::motion::motion_model(&self.settings.motion.model, false)
            .is_some_and(|model| model.manufacturer == "Yaw VR")
    }

    fn elite_listener_with<T>(&self, build: impl FnOnce(EliteSettings) -> T) -> Option<T> {
        let raw = self.settings.native_snapshot();
        // Only the manufacturer's lookup has a local fallback in this module.
        let yaw_vr = raw
            .get("MOTIONBOX")
            .and_then(|section| section.as_dict())
            .and_then(|section| section.get("model"))
            .and_then(|value| value.as_str())
            .and_then(|name| openrigcue_devices::motion::motion_model(name, false))
            .is_some_and(|model| model.manufacturer == "Yaw VR");
        let features = raw.get("CUSTOM_FEATURES")?.as_dict()?;
        let invert_yaw = features.get("ed_invert_yaw")?.as_str() == Some("yes");
        let invert_roll = features.get("ed_invert_roll")?.as_str() == Some("yes");
        let invert_pitch = features.get("ed_invert_pitch")?.as_str() == Some("yes");
        let check_updates = openrigcue_model::native_value::str2bool(&features.get("check_ed_updates")?.py_str()?)?;
        Some(build(EliteSettings {
            check_updates,
            invert_yaw,
            invert_roll,
            invert_pitch,
            yaw_vr,
            documents_dir: self.documents.to_path_buf(),
        }))
    }

    fn flight_simulator_with<T>(
        &self,
        simulator: Simulator,
        build: impl FnOnce(FlightSimSettings, ImportedPort) -> T,
    ) -> Option<T> {
        let key = if simulator == Simulator::Prepar3d { "p3d" } else { "fsx" };
        #[cfg(test)]
        tests::note_port_key(key);
        let raw = self.settings.native_snapshot();
        let port = raw.get("NETWORK_PORT")?.as_dict()?.get(key).and_then(ImportedPort::from_native)?;
        // All three listeners use p3d_invert_* and require each key when loaded.
        // The value is compared directly with 'yes'; other accepted bool strings do not invert.
        let features = raw.get("CUSTOM_FEATURES")?.as_dict()?;
        let yaw = features.get("p3d_invert_yaw")?.as_str() == Some("yes");
        let roll = features.get("p3d_invert_roll")?.as_str() == Some("yes");
        let pitch = features.get("p3d_invert_pitch")?.as_str() == Some("yes");
        let settings = FlightSimSettings {
            simulator,
            port: match port {
                ImportedPort::Valid(port) => port,
                ImportedPort::OutOfRange => 0,
            },
            inversion: AttitudeInversion { yaw, roll, pitch },
            yaw_vr: self.yaw_vr_platform(),
        };
        Some(build(settings, port))
    }

    fn wrap(&self, source: impl GameSource + 'static) -> Box<dyn Listener> {
        Box::new(GameListener::new(source, self.context.clone(), self.outputs.clone()))
    }
}

/// Every registered listener, in registration order (the first 19 registered on every platform, then
/// the Windows ones), each with its load-time configuration reads.
pub fn build_listeners(inputs: &ListenerInputs<'_>) -> Vec<Box<dyn Listener>> {
    build_listeners_with_model_reader(inputs, None)
}

/// The service variant: MSFS resolves the current motion model at each menu-camera getter.
pub fn build_listeners_with_model_reader(
    inputs: &ListenerInputs<'_>,
    model_reader: Option<openrigcue_sources::process_memory::simconnect::NativeModelReader>,
) -> Vec<Box<dyn Listener>> {
    build_listeners_with_native_readers(inputs, model_reader, None)
}

/// The listeners in load order (the common ones, then the
/// Windows ones), by listener id. The second entry is the `NETWORK_PORT` key the listener converts
/// to an integer when loaded (the bus simulator only reads it as text), `None` for a listener
/// that reads no port while it is loaded.
const IMPORT_ORDER: &[(&str, Option<&str>)] = &[
    ("f1", Some("f1")),
    ("forza", Some("forza")),
    ("f12018", Some("f12018")),
    ("api", Some("api")),
    ("f12019", Some("f12019")),
    ("f12020", Some("f12020")),
    ("f12021", Some("f12021")),
    ("f12022", Some("f12022")),
    ("f12023", Some("f12023")),
    ("f12024", Some("f12024")),
    ("f12025", Some("f12025")),
    ("grid", Some("grid")),
    ("joy", None),
    ("acudp", None),
    ("projectcarsudp", Some("projectcarsudp")),
    ("projectcars2udp", Some("projectcars2udp")),
    ("gt7", Some("gt7")),
    ("gtsport", Some("gtsport")),
    ("ironrebellion", Some("ironrebellion")),
    ("ac", None),
    ("acevo", None),
    ("projectcars2", None),
    ("projectcars", None),
    ("iracing", None),
    ("dirt", Some("dirt")),
    ("rfpro", None),
    ("rf1", None),
    ("rf2", None),
    ("rre", None),
    ("xplane", Some("xplane")),
    ("nl2", Some("nl2")),
    ("epic", Some("epic")),
    ("trucksim", None),
    ("gpbikes", None),
    ("mxbikes", None),
    ("kart", None),
    ("wrs", None),
    ("warthunder", None),
    ("dcs", Some("dcs")),
    ("rbr", Some("rbr")),
    ("motogp", Some("motogp")),
    ("lfs", Some("lfs")),
    ("beamng", Some("beamng")),
    ("ccd", None),
    ("gtr", None),
    ("gtr2", None),
    ("gtl", None),
    ("race07", None),
    ("kartkraft", Some("kartkraft")),
    ("ed", None),
    ("p3d", Some("p3d")),
    ("condor", Some("condor")),
    ("touringkarts", Some("touringkarts")),
    ("il2", Some("il2")),
    ("il2cliffs", None),
    ("fsx", Some("fsx")),
    ("fs2k", Some("fsx")),
    ("flyinside", Some("flyinside")),
    ("silentwings", Some("silentwings")),
    ("automobilista2", None),
    ("thecrew", Some("thecrew")),
    ("gtav", Some("gtav")),
    ("vracer", Some("vracer")),
    ("aeroflyfs2", Some("aeroflyfs2")),
    ("bussim", Some("bussim")),
    ("driftphysicscrew", Some("driftphysicscrew")),
    ("hyperstorm", Some("hyperstorm")),
    ("vector36", Some("vector36")),
    ("trackmania", None),
    ("spacemonkey", None),
    ("falconbms", None),
    ("redrover", Some("redrover")),
    ("aceshigh", Some("aceshigh")),
    ("fs", None),
    ("warplanes", None),
    ("wrc", Some("wrc")),
    ("wrc2023", Some("wrc2023")),
    ("wreckfest2", Some("wreckfest2")),
    ("pmracing", None),
    ("tdusc", Some("tdusc")),
];

/// Why loading the listeners failed: the first listener, in load order, that
/// could not take its port.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportFailure {
    pub listener: &'static str,
    pub key: &'static str,
    /// The error's text: a missing key, a value that is no integer, or a value of the wrong kind.
    pub text: String,
}

/// The outcome of loading the listeners at start-up.
pub struct ImportedListeners {
    /// The registered listeners. Empty when loading failed: nothing is
    /// registered and the telemetry main loop is never started.
    pub registered: Vec<Box<dyn Listener>>,
    /// The listeners loaded before the failing one. Their load-time threads run (the F1 receivers
    /// keep their ports and forward), but nothing dispatches them.
    pub detached: Vec<Box<dyn Listener>>,
    pub failure: Option<ImportFailure>,
}

/// The error text when a port value is not an integer.
fn int_error(value: &openrigcue_model::native_value::LegacyValue) -> Option<String> {
    use openrigcue_model::native_value::LegacyValue;
    if ImportedPort::from_native(value).is_some() {
        return None;
    }
    Some(match value {
        LegacyValue::Str(_) | LegacyValue::Bytes(_) => {
            let shown: String = openrigcue_model::python_repr::repr(value).chars().take(200).collect();
            format!("invalid literal for int() with base 10: {shown}")
        }
        LegacyValue::Float(number) if number.is_nan() => "cannot convert float NaN to integer".to_owned(),
        LegacyValue::Float(_) => "cannot convert float infinity to integer".to_owned(),
        other => format!(
            "int() argument must be a string, a bytes-like object or a real number, not '{}'",
            other.type_name()
        ),
    })
}

impl ListenerInputs<'_> {
    /// The first listener, in load order, that fails on its port.
    pub fn import_failure(&self) -> Option<ImportFailure> {
        let raw = self.settings.native_snapshot();
        let ports = raw.get("NETWORK_PORT").and_then(|section| section.as_dict());
        IMPORT_ORDER.iter().find_map(|&(listener, key)| {
            let key = key?;
            let text = match ports.map(|ports| ports.get(key)) {
                None => Some("'NETWORK_PORT'".to_owned()),
                Some(None) => Some(format!("'{key}'")),
                Some(Some(_)) if key == "bussim" => None,
                Some(Some(value)) => int_error(value),
            };
            text.map(|text| ImportFailure { listener, key, text })
        })
    }
}

/// Loads the listeners at start-up: when a
/// listener fails on its port, the whole load fails with it. The caller
/// only logs; the application goes on without registered listeners and without the telemetry main loop,
/// while the listeners loaded before the failing one stay loaded.
///
/// The later listeners are built and released again here: their sockets are
/// bound for that moment.
pub fn import_listeners(
    inputs: &ListenerInputs<'_>,
    model_reader: Option<openrigcue_sources::process_memory::simconnect::NativeModelReader>,
    pid_reader: Option<openrigcue_sources::process_memory::elite_dangerous::NativePidReader>,
) -> ImportedListeners {
    let failure = inputs.import_failure();
    let listeners = build_listeners_with_native_readers(inputs, model_reader, pid_reader);
    let Some(failure) = failure else {
        return ImportedListeners { registered: listeners, detached: Vec::new(), failure: None };
    };
    let position = |id: &str| IMPORT_ORDER.iter().position(|(listener, _)| *listener == id);
    let failed_at = position(failure.listener).unwrap_or(0);
    // The input device loops start after the listeners and so never start here: the joystick listener's mapping
    // thread would run without any input pass, which leaves nothing to observe. It is not kept.
    let detached = listeners
        .into_iter()
        .filter(|listener| listener.id() != "joy" && position(listener.id()).is_some_and(|at| at < failed_at))
        .collect();
    ImportedListeners { registered: Vec::new(), detached, failure: Some(failure) }
}

/// The process scanner and current settings lookups, used at the point each consumer needs them.
pub fn build_listeners_with_native_readers(
    inputs: &ListenerInputs<'_>,
    model_reader: Option<openrigcue_sources::process_memory::simconnect::NativeModelReader>,
    pid_reader: Option<openrigcue_sources::process_memory::elite_dangerous::NativePidReader>,
) -> Vec<Box<dyn Listener>> {
    let i = inputs;
    let mut listeners = vec![
        i.probe_listener("grid"),
        i.probe_listener("f1"),
        i.season_2018_listener_with(|port| i.wrap(F1Season2018Source::from_imported_port(port))),
    ];
    for (season, _, _) in SEASONS {
        listeners.push(
            i.season_listener_with(season, |season, port| i.wrap(F1SeasonSource::from_imported_port(season, port))),
        );
    }
    listeners.extend([
        i.dashboard_listener_with("forza", |port| i.wrap(ForzaSource::from_imported_port(port))),
        i.gran_turismo_listener_with("gt7", |port| i.wrap(gran_turismo(i, GranTurismo::Gt7, port))),
        i.gran_turismo_listener_with("gtsport", |port| i.wrap(gran_turismo(i, GranTurismo::Sport, port))),
        i.diagnostic_flight_listener::<ApiDecoder>(),
        Some(i.wrap({
            let mut source =
                JoystickSource::new(JoystickProfile::default(), JoystickOptions::default(), i.joystick_inputs.clone());
            if let Some(reader) = &i.joystick_runtime {
                source.set_runtime_reader(reader.clone());
            }
            source
        })),
        i.acudp_listener_with(|reader| i.wrap(AssettoCorsaUdpSource::with_live_network_ports(reader))),
        i.project_cars_listener_with("projectcarsudp", |port| i.wrap(ProjectCarsSource::from_imported_port(port))),
        i.project_cars_listener_with("projectcars2udp", |port| i.wrap(ProjectCars2Source::from_imported_port(port))),
        i.simple_listener("ironrebellion"),
        Some(i.wrap(i.iracing())),
        Some(i.wrap(i.project_cars())),
        Some(i.wrap(i.project_cars2())),
        Some(i.wrap(i.automobilista2())),
        i.simple_listener("thecrew"),
        i.simple_listener("gtav"),
        i.vracer_listener_with(|port| i.wrap(vracer(port))),
        i.bussim_listener_with(|port| i.wrap(BusSim::from_port_text(port))),
        i.compact_listener("driftphysicscrew"),
        i.compact_listener("hyperstorm"),
        i.compact_listener("vector36"),
        Some(i.wrap(TrackMania::new())),
        Some(i.wrap(i.space_monkey())),
        Some(i.wrap(i.falcon())),
        i.text_stream_listener("redrover"),
        i.quiet_flight_listener::<AeroflyDecoder>(),
        i.remaining_codemasters_listener("dirt"),
        i.remaining_codemasters_listener("tdusc"),
        Some(i.wrap(RfactorOne::new(RfactorOneVariant::Rf1))),
        Some(i.wrap(RfactorOne::new(RfactorOneVariant::Rfpro))),
        Some(i.wrap(i.rfactor2())),
        i.xplane_listener_with(|port, options| i.wrap(i.xplane(port, options))),
        i.diagnostic_flight_listener::<DcsDecoder>(),
        i.il2_listener_with(|port| i.wrap(Il2Source::from_imported_port(port))),
        Some(i.wrap(Il2Cliffs::new())),
        i.nl2_listener_with(|port| i.wrap(NoLimits2::from_imported_port(port))),
        i.text_stream_listener("epic"),
        Some(i.warthunder_listener_with(|reader| i.wrap(WarThunder::with_live_network_ports(reader)))),
        Some(i.wrap(TruckSim::new())),
        Some(i.wrap(Piboso::new(&piboso::KART_RACING_PRO))),
        Some(i.wrap(Piboso::new(&piboso::GP_BIKES))),
        Some(i.wrap(Piboso::new(&piboso::MX_BIKES))),
        Some(i.wrap(raceroom(i))),
        Some(i.wrap(i.assetto_corsa())),
        Some(i.wrap(i.assetto_corsa_evo())),
        Some(i.wrap(Piboso::new(&piboso::WORLD_RACING_SERIES))),
        i.remaining_codemasters_listener("wrc"),
        i.error_set_listener_with("wrc2023", |port| i.wrap(Wrc2023Source::from_imported_port(port))),
        i.wreckfest_listener(),
        Some(i.wrap(i.pmracing())),
        i.rbr_listener(),
        i.final_poll_listener("motogp"),
        i.lfs_listener(),
        i.dashboard_listener_with("beamng", |port| i.wrap(BeamNgSource::from_imported_port(port))),
        Some(i.wrap(DynamicCab::with_runtime_dir(i.runtime_dir))),
        Some(i.wrap(SimBin::new(SimBinTitle::Gtr))),
        Some(i.wrap(SimBin::new(SimBinTitle::Gtr2))),
        Some(i.wrap(SimBin::new(SimBinTitle::GtLegends))),
        Some(i.wrap(SimBin::new(SimBinTitle::Race07))),
        i.error_set_listener_with("kartkraft", |port| i.wrap(KartKraftSource::from_imported_port(port))),
        i.elite_listener_with(|settings| {
            let mut source = EliteDangerous::new(settings);
            if let Some(reader) = pid_reader {
                source.set_pid_reader(reader);
            }
            i.wrap(source)
        }),
        i.flight_simulator_with(Simulator::Prepar3d, |settings, port| {
            i.wrap(FlightSimulator::from_imported_port(settings, port))
        }),
        i.flight_simulator_with(Simulator::Fsx, |settings, port| {
            i.wrap(FlightSimulator::from_imported_port(settings, port))
        }),
        i.flight_simulator_with(Simulator::Msfs, |settings, port| {
            let mut source = FlightSimulator::from_imported_port(settings, port);
            if let Some(reader) = model_reader {
                source.set_model_reader(reader);
            }
            i.wrap(source)
        }),
        i.quiet_flight_listener::<CondorDecoder>(),
        i.text_flight_listener::<FlyInsideDecoder>(),
        i.quiet_flight_listener::<SilentWingsDecoder>(),
        i.text_flight_listener::<AcesHighDecoder>(),
        Some(i.wrap(FarmingSimulator::with_runtime_dir(i.runtime_dir))),
        i.final_poll_listener("touringkarts"),
        Some(i.wrap(Warplanes::new())),
    ]);
    listeners.into_iter().flatten().collect()
}

/// The EA F1 seasons 2019–2025: listener id (also the `NETWORK_PORT` key) and default port.
const SEASONS: [(Season, &str, u16); 7] = [
    (Season::Y2019, "f12019", 20780),
    (Season::Y2020, "f12020", 20782),
    (Season::Y2021, "f12021", 20783),
    (Season::Y2022, "f12022", 20784),
    (Season::Y2023, "f12023", 20785),
    (Season::Y2024, "f12024", 20786),
    (Season::Y2025, "f12025", 20787),
];

fn gran_turismo(i: &ListenerInputs<'_>, game: GranTurismo, port: ImportedPort) -> GranTurismoSource {
    let mut source = GranTurismoSource::from_imported_port(
        game,
        GranTurismoSettings {
            bind_port: game.default_bind_port(),
            playstation_ip: i.settings.app.playstation_address.clone(),
        },
        port,
    );
    source.set_console_reader(i.console_reader.clone().unwrap_or_else(|| {
        let value = i
            .settings
            .native_snapshot()
            .get("APP")
            .and_then(|app| app.as_dict())
            .and_then(|app| app.get("playstation_ip"))
            .cloned();
        std::sync::Arc::new(move || value.clone())
    }));
    source
}

/// V-Racer hands every datagram to UDP forwarding (the running listener's `PORT_FORWARDING` targets).
fn vracer(port: ImportedPort) -> ForwardingVRacer {
    let forwarder = Forwarder::default();
    let mut source = VRacer::from_imported_port(port);
    source.set_forwarder(Box::new(move |datagram| forwarder.forward(datagram)));
    ForwardingVRacer { source }
}

/// The RaceRoom listener reads the car table on its own thread from the plugin folder of the first
/// Steam library holding the game, even when that folder lacks the file.
fn raceroom(i: &ListenerInputs<'_>) -> RaceRoom {
    let steam = i.steam.cloned();
    let mut source = RaceRoom::with_car_loader(i.pause(), move || {
        steam.as_ref().and_then(|libraries| SteamPlugin { location: R3E_DATA_FILE }.plugin_dir(libraries))
    });
    source.set_pause_reader(i.native_pause_reader());
    source
}

/// The joystick profile as the joystick listener reads it. Entries that can never act
/// are left out; an entry with a non-integer trigger is reported and left out.
pub fn joystick_profile(profiles: &JoystickProfiles, name: &str) -> JoystickProfile {
    let mut assignments = Vec::new();
    for (key, entry) in profiles.profile(name).into_iter().flatten() {
        match JoystickAssignment::from_stored(
            key,
            &entry.joystick,
            &entry.kind,
            &entry.trigger,
            &entry.mode,
            entry.invert_axis,
        ) {
            Ok(Some(assignment)) => assignments.push(assignment),
            Ok(None) => {}
            Err(error) => tracing::warn!(profile = name, ?error, "joystick profile entry ignored"),
        }
    }
    JoystickProfile { name: name.to_owned(), assignments }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    thread_local! {
        /// The `NETWORK_PORT` keys looked up on this thread, so a test can check it configured every one.
        static PORT_KEYS: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    }

    pub(super) fn note_port_key(key: &str) {
        PORT_KEYS.with(|keys| keys.borrow_mut().push(key.to_owned()));
    }

    /// Settings that keep the listeners off the real game ports: several listeners bind their socket when
    /// constructed (`il2`, the F1 seasons), and a running service or game may own
    /// those ports. Every `NETWORK_PORT` entry is 0 (an ephemeral loopback or wildcard port), and the Elite
    /// Dangerous update thread stays off.
    fn isolated_settings() -> Settings {
        let mut settings = Settings::default();
        settings.features.check_elite_dangerous_updates = false;
        let keys: Vec<String> = settings.network_ports.iter().map(|(key, _)| key.to_owned()).collect();
        for key in keys {
            settings.network_ports.set(&key, 0);
        }
        settings
    }

    /// The listeners of [`build_listeners`] on [`isolated_settings`], with the documents folder and the pipe
    /// relay's runtime directory in `tmp` (never the real `$XDG_RUNTIME_DIR`). Fails when a listener looked up a
    /// port that is not configured, since it would have bound its default game port.
    fn isolated_listeners(tmp: &Path) -> Vec<Box<dyn Listener>> {
        let settings = isolated_settings();
        PORT_KEYS.with(|keys| keys.borrow_mut().clear());
        let listeners = build_listeners(&ListenerInputs {
            settings: &settings,
            documents: tmp,
            runtime_dir: tmp,
            steam: None,
            joystick_inputs: JoystickInputs::default(),
            joystick_runtime: None,
            network_ports_reader: None,
            pause_reader: None,
            game_reader: None,
            iracing_dams_reader: None,
            xplane_lateral_reader: None,
            console_reader: None,
            windows_reader: None,
            context: Shared::default(),
            outputs: Shared::default(),
        });
        let unset: Vec<String> = PORT_KEYS
            .with(|keys| keys.take())
            .into_iter()
            .filter(|key| settings.network_ports.get(key) != Some(0))
            .collect();
        assert!(unset.is_empty(), "listeners on their default ports: {unset:?}");
        listeners
    }

    /// The registered listeners: 80 listener ids, each once, in registration order.
    #[test]
    fn every_registered_listener_once() {
        let tmp = tempfile::tempdir().unwrap();
        let listeners = isolated_listeners(tmp.path());
        // The DynamicCab and Farming Simulator pipe servers start with their listeners, on the relay sockets below the runtime dir.
        for pipe in ["DynamicCabPipe", "FMTelemetry"] {
            let socket = openrigcue_sources::process_memory::pipe_relay::relay_socket_path_in(tmp.path(), pipe);
            assert!(socket.exists(), "{}", socket.display());
        }
        let ids: Vec<&str> = listeners.iter().map(|l| l.id()).collect();
        assert_eq!(ids.len(), 80);
        let mut unique = ids.clone();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(unique.len(), 80, "duplicate ids in {ids:?}");
        assert_eq!(
            &ids[..19],
            &[
                "grid",
                "f1",
                "f12018",
                "f12019",
                "f12020",
                "f12021",
                "f12022",
                "f12023",
                "f12024",
                "f12025",
                "forza",
                "gt7",
                "gtsport",
                "api",
                "joy",
                "acudp",
                "projectcarsudp",
                "projectcars2udp",
                "ironrebellion",
            ]
        );
        for id in ["iracing", "dirt", "rf2", "xplane", "fs2k", "fs", "warplanes", "ccd", "ed", "wrs", "acevo"] {
            assert!(ids.contains(&id), "{id} missing");
        }
    }

    /// `import_listeners` on isolated settings after `change` to the raw `NETWORK_PORT` section.
    fn imported_after(tmp: &Path, change: impl FnOnce(&mut openrigcue_model::native_value::Dict)) -> ImportedListeners {
        let mut settings = isolated_settings();
        settings.edit_native(|raw| {
            change(raw.get_mut("NETWORK_PORT").and_then(|section| section.as_dict_mut()).unwrap());
        });
        import_listeners(
            &ListenerInputs {
                settings: &settings,
                documents: tmp,
                runtime_dir: tmp,
                steam: None,
                joystick_inputs: JoystickInputs::default(),
                joystick_runtime: None,
                network_ports_reader: None,
                pause_reader: None,
                game_reader: None,
                iracing_dams_reader: None,
                xplane_lateral_reader: None,
                console_reader: None,
                windows_reader: None,
                context: Shared::default(),
                outputs: Shared::default(),
            },
            None,
            None,
        )
    }

    /// Valid ports: the load completes and every listener is registered.
    #[test]
    fn native_valid_ports_register_every_listener() {
        let tmp = tempfile::tempdir().unwrap();
        let imported = imported_after(tmp.path(), |_| {});
        assert_eq!(imported.failure, None);
        assert_eq!(imported.registered.len(), 80);
        assert!(imported.detached.is_empty());
    }

    /// The joystick listener reads the selected profile: the stored entries become assignments.
    #[test]
    fn joystick_profile_from_store() {
        // The Linux first run assigns the magicbox pedals to `Default` (Windows' is empty).
        let profiles = openrigcue_config::import::first_run_for(openrigcue_config::import::migrate::Platform::Linux)
            .joysticks
            .clone();
        let profile = joystick_profile(&profiles, "Default");
        assert_eq!(profile.name, "Default");
        assert_eq!(profile.assignments.len(), 3);
        assert!(joystick_profile(&profiles, "missing").assignments.is_empty());
    }
}
