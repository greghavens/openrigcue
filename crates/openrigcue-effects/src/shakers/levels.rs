//! Channel-group levels: profile matrix x speaker volume x effect level, and the engine fade.

use super::layout::{Effect, Group, PerGroup, PerSpeaker, Speaker, GROUP_COUNT};
use super::profiles::SpeakerProfile;
use super::tuning::{DspError, NativeEngineSettings, ShakerTuning};

/// The output level of every channel group on every speaker (linear gain, unclamped).
#[derive(Debug, Clone, PartialEq)]
pub struct GroupLevels {
    levels: PerGroup<PerSpeaker>,
    present: PerGroup<bool>,
}

impl GroupLevels {
    /// For each group and speaker:
    /// `profile / 10 * (volume / 2.0 * 20 / 100) * effect_level`, where
    /// `effect_level = level * enabled / 2.0 * 20 / 100` (`enabled` as 0 or 1). With `focus` set (the effect test),
    /// groups of other effects get `effect_level = 0`. An unreadable level/switch
    /// ([`super::tuning::EffectTuning::level`] `None`) gives `effect_level = 1` normally and 0
    /// in the effect test. Nothing is clamped.
    pub fn compute(profile: &SpeakerProfile, tuning: &ShakerTuning, focus: Option<Effect>) -> GroupLevels {
        let mut levels = Self::empty();
        let _ = levels.rebuild(profile, tuning, focus);
        levels
    }

    pub(super) fn empty() -> Self {
        Self { levels: [[0.0; 6]; GROUP_COUNT], present: [false; GROUP_COUNT] }
    }

    /// The published mix levels are cleared first, then each complete row is published in build order.
    /// The caller commits new sample/DSP groups only after this entire calculation succeeds.
    pub(super) fn rebuild(
        &mut self,
        profile: &SpeakerProfile,
        tuning: &ShakerTuning,
        focus: Option<Effect>,
    ) -> Result<(), DspError> {
        *self = Self::empty();
        for group in Group::ALL {
            self.publish_group(profile, tuning, focus, group)?;
        }
        Ok(())
    }

    pub(super) fn publish_group(
        &mut self,
        profile: &SpeakerProfile,
        tuning: &ShakerTuning,
        focus: Option<Effect>,
        group: Group,
    ) -> Result<(), DspError> {
        let effect = group.effect();
        let effect_level = match focus {
            None => effect_gain(tuning, effect).unwrap_or(UNREADABLE_LEVEL_GAIN),
            Some(f) if f == effect => effect_gain(tuning, effect).unwrap_or(0.0),
            Some(_) => 0.0,
        };
        let row = if let Some(bases) = &tuning.native_group_bases {
            bases[group.index()].as_ref().map_err(Clone::clone)?.map(|base| base * effect_level)
        } else {
            Speaker::ALL.map(|speaker| {
                profile.level(group, speaker) / 10.0 * slider_gain(tuning.volume[speaker.index()]) * effect_level
            })
        };
        self.levels[group.index()] = row;
        self.present[group.index()] = true;
        Ok(())
    }

    /// Levels of one group, indexed by [`Speaker::index`].
    pub fn of(&self, group: Group) -> PerSpeaker {
        self.levels[group.index()]
    }

    /// Required row lookup; absent rows remain distinct from published zero levels.
    pub fn required_of(&self, group: Group) -> Result<PerSpeaker, DspError> {
        self.present[group.index()]
            .then_some(self.levels[group.index()])
            .ok_or_else(|| DspError { class: "KeyError", message: format!("'{}'", group.key()) })
    }
}

/// A 0..20 slider as a gain: `value / 2.0 * 20 / 100` (10 -> 1.0).
fn slider_gain(value: f64) -> f64 {
    value / 2.0 * 20.0 / 100.0
}

/// The effect level used when an effect's level or switch is unreadable outside the effect test.
const UNREADABLE_LEVEL_GAIN: f64 = 1.0;

/// An effect's level times its switch (0 or 1), as a gain; `None` when the entries are unreadable.
fn effect_gain(tuning: &ShakerTuning, effect: Effect) -> Option<f64> {
    if let Some(gains) = &tuning.native_effect_gains {
        return gains[effect.index()];
    }
    let level = tuning.effect(effect).level?;
    Some(slider_gain(if level.enabled { level.slider } else { 0.0 }))
}

/// Level of the speaker-test group: the speaker's volume / 20.0 on the tested speaker only.
pub fn speaker_test_levels(tuning: &ShakerTuning, speaker: Speaker) -> PerSpeaker {
    let mut levels = [0.0; 6];
    levels[speaker.index()] = tuning.volume[speaker.index()] / 20.0;
    levels
}

pub(super) fn required_speaker_test_levels(tuning: &ShakerTuning, speaker: Speaker) -> Result<PerSpeaker, DspError> {
    let Some(native) = &tuning.native_speaker_test else {
        return Ok(speaker_test_levels(tuning, speaker));
    };
    let volumes = native.as_ref().as_ref().map_err(Clone::clone)?;
    let mut levels = [0.0; 6];
    levels[speaker.index()] = volumes[speaker.index()];
    Ok(levels)
}

/// The engine fade: with the engine
/// DSP switch on, the engine level is cut above `cutoff` % of max rpm and reduced (by a product)
/// between `fade` and `cutoff` %. `None` on a division by zero
/// (`max_rpm == 0` with the switch on).
pub fn engine_fade(enabled: bool, volume: f64, rpm: f64, max_rpm: f64, fade: f64, cutoff: f64) -> Option<f64> {
    if !enabled {
        return Some(volume);
    }
    if max_rpm == 0.0 {
        return None;
    }
    let perc = rpm / max_rpm;
    let faded = if perc * 100.0 < fade {
        volume
    } else if perc * 100.0 > cutoff {
        0.0
    } else {
        let v = volume - (perc - fade / 100.0) * (cutoff / 100.0 - fade / 100.0) * 100.0;
        if v < 0.0 {
            0.0
        } else {
            v
        }
    };
    Some(faded)
}

/// The engine fade on raw values: both required endpoints are read before the flag/percentage branches.
/// The steps on the raw operands: `flag == 1`, `perc * 100 < start`,
/// `perc * 100 > end`, then `start / 100` and `end / 100` (exact any-width integer division,
/// an overflow error beyond the float range) before the float arithmetic.
pub(super) fn native_engine_levels(
    settings: &NativeEngineSettings,
    levels: Result<PerSpeaker, DspError>,
    rpm: f64,
    max_rpm: f64,
) -> Result<PerSpeaker, DspError> {
    use openrigcue_model::native_value::LegacyValue;
    use openrigcue_model::python_compare::native_equal_checked;
    let native = DspError::from_native;
    let flag = settings.flag.as_ref().map_err(Clone::clone)?;
    let levels = levels?;
    let start = settings.fade_start.as_ref().map_err(Clone::clone)?;
    let end = settings.fade_end.as_ref().map_err(Clone::clone)?;
    if !native_equal_checked(flag, &LegacyValue::Int(1)).map_err(native)? {
        return Ok(levels);
    }
    if max_rpm == 0.0 {
        return Err(DspError { class: "ZeroDivisionError", message: "float division by zero".into() });
    }
    let percentage = rpm / max_rpm;
    let scaled = LegacyValue::Float(percentage * 100.0);
    if scaled.py_lt(start).map_err(native)? {
        return Ok(levels);
    }
    if scaled.py_gt(end).map_err(native)? {
        return Ok([0.0; 6]);
    }
    let hundredth =
        |value: &LegacyValue| value.py_truediv(&LegacyValue::Int(100)).and_then(|v| v.py_as_double()).map_err(native);
    let start = hundredth(start)?;
    let end = hundredth(end)?;
    Ok(levels.map(|volume| {
        let result = volume - (percentage - start) * (end - start) * 100.0;
        if result < 0.0 {
            0.0
        } else {
            result
        }
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn center() -> SpeakerProfile {
        SpeakerProfile::built_in("1 Speaker - Center").unwrap()
    }

    #[test]
    fn load_channel_groups_default_sliders() {
        // engine CE = 8 -> 8/10 * 1.0 * 1.0.
        let l = GroupLevels::compute(&center(), &ShakerTuning::default(), None);
        assert_eq!(l.of(Group::Engine)[Speaker::Center.index()], 0.8);
        // road_bump CE = 8, effect level 6 -> 0.8 * 0.6.
        assert!((l.of(Group::RoadBump)[Speaker::Center.index()] - 0.48).abs() < 1e-12);
        assert_eq!(l.of(Group::Engine)[Speaker::FrontLeft.index()], 0.0);
    }
}
