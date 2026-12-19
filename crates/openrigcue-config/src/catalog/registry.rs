//! Application registries the configuration schema is built from: shaker, motion, rumble and
//! haptic effect lists, the iFlag table, motion models and manufacturers, installer languages and
//! the built-in shaker layout names. Data: `data/app_tables.toml`.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use serde::Deserialize;

/// Effect category used to filter sliders.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub enum EffectCategory {
    Common,
    Racing,
    Flight,
}

/// A shaker (bass-shaker) effect (`shaker_effect` table).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ShakerEffectInfo {
    pub id: String,
    pub label: String,
    /// The slider index; `cannon_firing` and `missile_firing` share 11.
    pub index: u32,
    pub category: EffectCategory,
    /// Triggered by a shortcut rather than by telemetry.
    pub shortcut: bool,
}

/// A per-speaker effect entry of a shaker layout (`shaker_channel_effect` table).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ChannelEffectInfo {
    pub id: String,
    pub name: String,
    pub parent: String,
    pub visible: bool,
}

/// A motion effect (`motion_effect` table).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct MotionEffectInfo {
    pub id: String,
    pub label: String,
    /// Whether the effect has a "max telemetry" range slider.
    pub allow_max: bool,
    pub category: EffectCategory,
    pub shortcut: bool,
    /// Whether IntelliTune calibrates it.
    pub intellitune: bool,
}

/// A SIM3D rumble or HapticR effect (`rumble_effect` and `haptic_effect` tables).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct GroupedEffectInfo {
    pub id: String,
    pub group: String,
    pub label: String,
}

/// An iFlag code (`flag` table).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct FlagInfo {
    pub code: u32,
    pub group: String,
    pub name: String,
    pub description: String,
}

/// A motion platform model and its manufacturer.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct MotionModelInfo {
    pub name: String,
    pub manufacturer: String,
}

/// A motion manufacturer (`motion_manufacturer` table).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ManufacturerInfo {
    pub name: String,
    pub default_refresh_rate: u32,
    /// Registered only on Windows.
    pub windows_only: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Registry {
    /// Names of the built-in shaker layouts.
    pub builtin_shaker_layouts: Vec<String>,
    /// Shaker speaker channels (`channels`).
    pub channels: Vec<String>,
    /// NSIS installer language id → UI language.
    pub installer_languages: BTreeMap<String, String>,
    #[serde(rename = "shaker_effect")]
    pub shaker_effects: Vec<ShakerEffectInfo>,
    #[serde(rename = "shaker_channel_effect")]
    pub shaker_channel_effects: Vec<ChannelEffectInfo>,
    #[serde(rename = "motion_effect")]
    pub motion_effects: Vec<MotionEffectInfo>,
    #[serde(rename = "rumble_effect")]
    pub rumble_effects: Vec<GroupedEffectInfo>,
    #[serde(rename = "haptic_effect")]
    pub haptic_effects: Vec<GroupedEffectInfo>,
    #[serde(rename = "flag")]
    pub flags: Vec<FlagInfo>,
    #[serde(rename = "motion_model", default)]
    pub motion_models: Vec<MotionModelInfo>,
    #[serde(rename = "motion_manufacturer")]
    pub motion_manufacturers: Vec<ManufacturerInfo>,
}

impl Registry {
    pub fn builtin() -> &'static Registry {
        static REGISTRY: OnceLock<Registry> = OnceLock::new();
        REGISTRY.get_or_init(|| {
            let mut registry: Registry =
                toml::from_str(include_str!("../../data/app_tables.toml")).expect("data/app_tables.toml is valid");
            registry.motion_models = openrigcue_model::motion_models::motion_models()
                .iter()
                .map(|model| MotionModelInfo {
                    name: model.key.clone(),
                    manufacturer: model.fields["manufacturer"].as_str().expect("model manufacturer is text").into(),
                })
                .collect();
            registry
        })
    }

    /// The manufacturer of a motion model.
    pub fn manufacturer_of(&self, model: &str) -> Option<&str> {
        self.motion_models.iter().find(|m| m.name == model).map(|m| m.manufacturer.as_str())
    }

    /// The manufacturer entry `name` as registered on the given platform.
    pub fn manufacturer(&self, name: &str, windows: bool) -> Option<&ManufacturerInfo> {
        self.motion_manufacturers.iter().find(|m| m.name == name && (windows || !m.windows_only))
    }

    /// Names of the iFlag entries whose group is not `none`, in table order: the keys of a tune's
    /// `iflag` switches.
    pub fn switchable_flag_names(&self) -> impl Iterator<Item = &str> {
        self.flags.iter().filter(|f| f.group != "none").map(|f| f.name.as_str())
    }
}
