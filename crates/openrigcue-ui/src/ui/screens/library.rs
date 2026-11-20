//! The profile button of a tuning page (Motion, Shakers, Belt, SIM3D, HapticR), as SRS's Cloud Tune button: a
//! pop-up over the page lists that page's profiles for the current game and vehicle from the library on this
//! computer (it never contacts the network), with a search. Import sets the page's values from one, closes
//! the pop-up and says so; Save keeps them after asking.

use openrigcue_config::catalog::registry::Registry;
use openrigcue_config::synced_profiles::{Category, Entry, FileState, Target, Vehicle};
use openrigcue_model::native_value::LegacyValue;
use openrigcue_model::python_compare::native_equal;

use super::super::components;
use super::super::html::{esc, icon, t, tr};
use super::super::notices;
use super::super::{Region, Screen};
use super::reload;
use super::tuning::{self, Dialog};
use crate::app::MyApp;
use crate::backend::{native_bool, native_int, native_int_as_float, native_int_float};

/// The tuning categories the library holds.
const CATEGORIES: [Category; 5] =
    [Category::Shakers, Category::Belt, Category::Rumble, Category::Haptic, Category::Motion];

/// The index of a category, as [`open`] stores it (0: none).
pub fn category_index(category: Category) -> usize {
    CATEGORIES.iter().position(|c| *c == category).map_or(0, |i| i + 1)
}

/// The category of the page whose profiles the pop-up lists.
fn selected_category(app: &MyApp) -> Option<Category> {
    app.ui.tuning.library_category.checked_sub(1).and_then(|i| CATEGORIES.get(i)).copied()
}

/// The screen a category's controls are on.
fn screen_of(category: Category) -> Screen {
    match category {
        Category::Motion => Screen::Motion,
        Category::Shakers => Screen::Shake,
        Category::Belt => Screen::Belt,
        Category::Rumble => Screen::Sim3d,
        Category::Haptic => Screen::HapticR,
    }
}

/// The category of a page with a profile button.
pub fn page_category(screen: Screen) -> Option<Category> {
    CATEGORIES.into_iter().find(|category| screen_of(*category) == screen)
}

/// A page's profile button, at the right of its header as SRS has it.
pub fn page_button(app: &MyApp, screen: Screen) -> String {
    match page_category(screen) {
        Some(_) => format!(
            "<button type=\"button\" class=\"quiet profile-button\" data-act=\"library\" data-arg=\"open:{}\" title=\"{label}\" aria-label=\"{label}\">{}</button>",
            esc(screen.key()),
            icon("profile"),
            label = t(app, "Professional Tuned Profile"),
        ),
        None => String::new(),
    }
}

fn vehicle_text(app: &MyApp, vehicle: Option<&Vehicle>) -> String {
    match vehicle {
        Some(Vehicle::Named(name)) => name.clone(),
        Some(all) => tr(app, all.label()),
        None => tr(app, "Unavailable"),
    }
}

fn state_text(app: &MyApp, state: &FileState) -> String {
    match state {
        FileState::Invalid(message) => message.clone(),
        fixed => tr(app, fixed.label()),
    }
}

/// Reads the library.
fn read_library(app: &mut MyApp) {
    match app.backend.cached_profiles() {
        Ok(entries) => {
            app.ui.tuning.library = entries;
            app.ui.tuning.library_error = None;
        }
        Err(failure) => {
            app.ui.tuning.library = Vec::new();
            app.ui.tuning.library_error = Some(failure.detail);
        }
    }
}

/// Whether an entry is for the current game and vehicle.
fn compatible(app: &MyApp, entry: &Entry) -> bool {
    app.backend.game_value().ok().as_ref().and_then(LegacyValue::as_str) == Some(entry.target.game.as_str())
        && match &entry.target.vehicle {
            Vehicle::Game(_) => true,
            Vehicle::Named(name) => {
                app.backend.session_value("vehicle_name").ok().as_ref().and_then(LegacyValue::as_str) == Some(name)
            }
        }
}

/// Whether a vehicle is selected (SRS then shows the Type column).
fn vehicle_selected(app: &MyApp) -> bool {
    app.backend.session_value("vehicle_name").is_ok_and(|vehicle| !native_equal(&vehicle, &LegacyValue::Int(0)))
}

/// The entries the pop-up lists: the page's, for the current game and vehicle, that the search keeps, with
/// their index in the library.
fn shown(app: &MyApp) -> Vec<(usize, &Entry)> {
    let category = selected_category(app);
    let needle = app.ui.tuning.library_filter.trim().to_lowercase();
    app.ui
        .tuning
        .library
        .iter()
        .enumerate()
        .filter(|(_, entry)| Some(entry.target.page) == category && compatible(app, entry))
        .filter(|(_, entry)| {
            needle.is_empty()
                || [entry.author.as_str(), entry.description.as_str()].join(" ").to_lowercase().contains(&needle)
        })
        .collect()
}

/// Opens the pop-up of a page's profiles over the page.
pub fn open(app: &mut MyApp, category: Category) {
    app.ui.tuning.library_category = category_index(category);
    app.ui.tuning.library_filter.clear();
    read_library(app);
    tuning::open_dialog(app, Dialog::Library);
}

/// The pop-up: a search, then the table of SRS's Cloud Tune window (Alias, Description, Type when a vehicle is
/// selected, Import, Likes, Downloads) in SRS's order, and Close.
pub fn list_dialog(app: &MyApp) -> String {
    let search = components::field(
        &format!("<label for=\"library-filter\">{}</label>", t(app, "Search")),
        &format!(
            "<input id=\"library-filter\" class=\"field-input\" type=\"search\" value=\"{}\" data-act=\"library\" data-arg=\"filter\" data-live data-autofocus autocomplete=\"off\">",
            esc(&app.ui.tuning.library_filter)
        ),
        "",
    );
    let typed = vehicle_selected(app);
    let mut rows = String::new();
    for (index, entry) in shown(app) {
        let ready = entry.state == FileState::Ready;
        // SRS's Type is the listing's own; a record synced before it was stored shows its vehicle.
        let kind = if !typed {
            String::new()
        } else if entry.kind.is_empty() {
            format!("<td translate=\"no\">{}</td>", esc(&vehicle_text(app, Some(&entry.target.vehicle))))
        } else {
            format!("<td translate=\"no\">{}</td>", esc(&entry.kind))
        };
        let count = |value: Option<u64>| value.map_or_else(|| "—".to_owned(), |n| n.to_string());
        let hint = if ready { String::new() } else { format!(" title=\"{}\"", esc(&state_text(app, &entry.state))) };
        rows.push_str(&format!(
            "<tr class=\"profile-row\"><td translate=\"no\">{}</td><td translate=\"no\">{}</td>{kind}<td><button type=\"button\" data-act=\"library\" data-arg=\"import:{index}\"{hint}{}>{}</button></td><td class=\"count\">{}</td><td class=\"count\">{}</td></tr>",
            esc(&entry.author),
            esc(&entry.description),
            if ready { "" } else { " disabled" },
            t(app, "Import"),
            count(entry.likes),
            count(entry.downloads)
        ));
    }
    let list = if rows.is_empty() {
        let text = match &app.ui.tuning.library_error {
            Some(error) => esc(error),
            None => t(app, "No downloaded profiles here yet. Sync your library first; browsing never contacts SRS."),
        };
        format!("<p class=\"dialog-text\">{text}</p>")
    } else {
        let mut heads = vec!["Alias", "Description"];
        if typed {
            heads.push("Type");
        }
        heads.extend(["Import", "Likes", "Downloads"]);
        let heads: String = heads.iter().map(|head| format!("<th scope=\"col\">{}</th>", t(app, head))).collect();
        format!(
            "<table class=\"data-table library-table\"><thead><tr>{heads}</tr></thead><tbody>{rows}</tbody></table>"
        )
    };
    super::super::dialogs::frame(app, &t(app, "Downloaded Profiles"), &format!("{search}{list}"), None)
}

/// An action of the profile button or its pop-up: `open:<screen>`, `filter` (the search text), `import:<index>`.
pub fn act(app: &mut MyApp, arg: &str, value: &str) -> Result<(), String> {
    match arg.split_once(':').unwrap_or((arg, "")) {
        ("open", screen) => {
            let category = Screen::from_key(screen)
                .and_then(page_category)
                .ok_or_else(|| format!("no profiles for {screen:?}"))?;
            open(app, category);
        }
        ("filter", _) => {
            app.ui.tuning.library_filter = value.to_owned();
            super::super::refresh(app, &[Region::Dialog]);
        }
        ("import", index) => {
            let entry = index
                .parse::<usize>()
                .ok()
                .and_then(|i| app.ui.tuning.library.get(i))
                .cloned()
                .ok_or_else(|| format!("no downloaded profile {index:?}"))?;
            import(app, &entry);
        }
        _ => return Err(format!("no profile action {arg:?}")),
    }
    Ok(())
}

/// A failure shown as a warning.
fn warn(app: &mut MyApp, error: &str) {
    let message = tr(app, error);
    notices::warning(app, "Downloaded Profiles", &message);
}

/// Import: the page's values are set from the profile (Save keeps them), the pop-up closes and says so.
pub fn import(app: &mut MyApp, entry: &Entry) {
    let result = (|| -> Result<(), String> {
        let (entry, tune) = app.backend.cached_profile(&entry.id).map_err(|e| e.detail)?;
        if !matches_context(&*app.backend, &entry.target)? {
            return Err("The active game or vehicle changed; select the profile again.".into());
        }
        if !screen_of(entry.target.page).available(app) {
            return Err("This tuning category is disabled for the current setup.".into());
        }
        apply_to_current(app, entry.target.page, &tune)
    })();
    match result {
        Ok(()) => {
            app.ui.tuning.library_applied = true;
            super::super::dialogs::close(app);
            notices::alert(app, "Success", "Profile imported successfully!", "green");
            super::super::refresh(app, &[Region::Main, Region::Save]);
        }
        Err(error) => warn(app, &error),
    }
}

/// Whether the profile in use is the target's game and vehicle with its controls loaded; an error while
/// they are still loading.
pub fn matches_context(backend: &dyn crate::backend::Backend, target: &Target) -> Result<bool, String> {
    if backend.game_value().map_err(|e| e.detail)?.as_str() != Some(&target.game) {
        return Ok(false);
    }
    if backend.active_profile_game().map_err(|e| e.detail)? != target.game {
        return Err("The selected game’s tuning controls are still loading. Try again after they refresh.".into());
    }
    let current_vehicle = backend.session_value("vehicle_name").map_err(|e| e.detail)?;
    let loaded_vehicle = backend.active_profile_vehicle().map_err(|e| e.detail)?;
    let normalized = openrigcue_config::profiles::Vehicle::from_native(&current_vehicle).native_value();
    if !native_equal(&loaded_vehicle, &normalized) {
        return Err("The selected vehicle’s tuning controls are still loading. Try again after they refresh.".into());
    }
    if let Vehicle::Named(expected) = &target.vehicle {
        return Ok(current_vehicle.as_str() == Some(expected));
    }
    Ok(true)
}

/// What a switch shows for a stored value: its boolean, off when it has none.
fn switch_shown(app: &MyApp, path: &[&str]) -> bool {
    reload::stored(app, path).ok().and_then(|value| native_bool(&value).ok()).unwrap_or(false)
}

/// A downloaded switch value set on a switch: a boolean word, which is written (as `write` makes it) when the
/// switch shows the other state; anything else is an error.
fn switch_value(app: &MyApp, path: &[&str], value: Result<LegacyValue, String>) -> Result<Option<bool>, String> {
    let on = native_bool(&value?)?;
    Ok((switch_shown(app, path) != on).then_some(on))
}

/// Writes a category's values from a downloaded tune into the current tune, each through its control: a
/// slider rounds to its step within its range, a spin box keeps within its range, a range orders and limits
/// its ends, a switch takes only a boolean word. A value the control cannot take leaves the control as it was,
/// or takes the control's default.
pub fn apply_to_current(app: &mut MyApp, category: Category, tune: &LegacyValue) -> Result<(), String> {
    use reload::{as_number, field, range, slider};
    let effect = crate::slider::SliderScale::new(0.0, 20.0, 1.0);
    let percent = crate::slider::SliderScale::new(0.0, 100.0, 1.0);
    match category {
        Category::Shakers => {
            for item in &Registry::builtin().shaker_effects {
                let key = item.id.as_str();
                let value = field(tune, &["shaker_effects", key])
                    .and_then(|value| slider(effect, &value))
                    .or_else(|_| slider(effect, &0.into()))?;
                reload::put_shaker(app, "shaker_effects", key, as_number(value))?;
                if let Ok(Some(on)) = switch_value(app, &["shaker_switch", key], field(tune, &["shaker_switch", key])) {
                    app.set_shaker_value_checked("shaker_switch", key, &LegacyValue::Bool(on))?;
                }
            }
        }
        Category::Belt => {
            let page = super::belt::page();
            for (row, key, is_switch) in reload::BELT_ROWS {
                let result = (|| -> Result<(), String> {
                    if is_switch {
                        if let Some(on) = switch_value(app, &[key], field(tune, &[key]))? {
                            app.set_tune_native_checked(&[key], &LegacyValue::Int(i64::from(on)))?;
                        }
                        Ok(())
                    } else {
                        let Some(crate::spec::Widget::Slider { scale }) = page.control(row).map(|c| c.widget.clone())
                        else {
                            return Ok(());
                        };
                        let value = slider(scale, &field(tune, &[key])?)?;
                        reload::put(app, &[key], LegacyValue::Int(value.trunc() as i64))
                    }
                })();
                if let Err(error) = result {
                    tracing::debug!(%error, row, "belt value of the downloaded profile");
                }
            }
        }
        Category::Rumble | Category::Haptic => {
            let (effects_key, switch_key, effects, start) = if category == Category::Rumble {
                ("rumble_effects", "rumble_switch", &Registry::builtin().rumble_effects, "rpm_start_rumble")
            } else {
                ("haptic_effects", "haptic_switch", &Registry::builtin().haptic_effects, "rpm_start_haptic")
            };
            for item in effects {
                let key = item.id.as_str();
                let value = field(tune, &[effects_key, key])
                    .and_then(|value| slider(effect, &value))
                    .or_else(|_| slider(effect, &10.into()))?;
                reload::put(app, &[effects_key, key], LegacyValue::Int(value.trunc() as i64))?;
                let on = match switch_value(app, &[switch_key, key], field(tune, &[switch_key, key])) {
                    Ok(on) => on,
                    Err(_) => (!switch_shown(app, &[switch_key, key])).then_some(true),
                };
                if let Some(on) = on {
                    app.set_tune_native_checked(&[switch_key, key], &LegacyValue::Bool(on))?;
                }
            }
            let fade = (|| {
                let low = native_int_float(&field(tune, &[effects_key, "rpm_start_fading"])?)?;
                let high = native_int_as_float(&field(tune, &[effects_key, "rpm_stop_fading"])?)?;
                range(FADE, &LegacyValue::Float(low), &LegacyValue::Float(high))
            })();
            let (low, high) = match fade {
                Ok(fade) => fade,
                Err(_) => range(FADE, &LegacyValue::Float(70.0), &LegacyValue::Float(95.0))?,
            };
            reload::put(app, &[effects_key, "rpm_start_fading"], LegacyValue::Int(low.trunc() as i64))?;
            reload::put(app, &[effects_key, "rpm_stop_fading"], LegacyValue::Int(high.trunc() as i64))?;
            for (source, key) in [
                (start, "rpm_start_rumble"),
                ("wheel_slip_min_activation", "wheel_slip_min_activation"),
                ("wheel_lock_min_activation", "wheel_lock_min_activation"),
                ("traction_loss_min_activation", "traction_loss_min_activation"),
            ] {
                let value = field(tune, &[effects_key, source])
                    .and_then(|value| native_int_float(&value))
                    .and_then(|value| slider(percent, &LegacyValue::Float(value)))
                    .or_else(|_| slider(percent, &0.into()))?;
                reload::put(app, &[effects_key, key], as_number(value))?;
            }
        }
        Category::Motion => apply_motion(app, tune)?,
    }
    Ok(())
}

/// The RPM fade range of SIM3D and HapticR (0 to 100 %, whole steps).
const FADE: crate::slider::RangeScale = crate::slider::RangeScale::new(0.0, 100.0, 1.0);

/// The motion values of a downloaded tune, each through its control (see [`apply_to_current`]): the axis
/// types (a row without a usable type, or without the current maximum of its type, is hidden), each effect's
/// strength, Max Telemetry and switch, Enhanced G-Forces, gear smoothing, the belt tensioner (50 without a
/// value), the traction loss thresholds (the front one the rear one's without a value), the platform rows (Max
/// Horizontal 100 without a value), the smoothing rows (20 for none or 0, except 0 on DOF Reality platforms) and
/// the vertical actuators (100 without a value). Values the rows require stop the rows after them.
fn apply_motion(app: &mut MyApp, tune: &LegacyValue) -> Result<(), String> {
    use reload::{as_number, field, slider, spin};
    let percent = crate::slider::SliderScale::new(0.0, 100.0, 1.0);
    let mut rate = std::collections::BTreeMap::new();
    for axis in ["roll", "pitch"] {
        let row = format!("{axis}_type");
        if field(tune, &["motion_effects", &row]).is_ok() {
            rate.insert(axis, reload::axis_type(app, axis, Some(tune))?);
        } else {
            app.ui.tuning.motion_hidden.insert(row);
        }
    }
    for effect in &Registry::builtin().motion_effects {
        let key = effect.id.as_str();
        if let Ok(value) = field(tune, &["motion_effects", key])
            .and_then(|value| slider(crate::slider::SliderScale::new(0.0, 20.0, 1.0), &value))
        {
            reload::put(app, &["motion_effects", key], as_number(value))?;
        }
        let source_key = if rate.get(key) == Some(&true) { format!("{key}_rate") } else { key.to_owned() };
        if let Some(max) = field(tune, &["max_telemetry_vars", &source_key])
            .ok()
            .and_then(|max| spin(&max, super::motion::MAX_TELEMETRY_RANGE))
        {
            // The box writes the maximum of the type the axis now follows.
            let stored_key = super::motion::max_key(app, key);
            reload::put(app, &["max_telemetry_vars", &stored_key], LegacyValue::Int(max))?;
        }
        if let Ok(Some(on)) = switch_value(app, &["motion_switch", key], field(tune, &["motion_switch", key])) {
            app.set_tune_native_checked(&["motion_switch", key], &LegacyValue::Bool(on))?;
        }
    }
    let gforces = LegacyValue::Int(native_int(&field(tune, &["motion_enhanced_gforces"])?)?);
    if let Some(on) = switch_value(app, &["motion_enhanced_gforces"], Ok(gforces))? {
        app.set_tune_native_checked(&["motion_enhanced_gforces"], &LegacyValue::Int(i64::from(on)))?;
    }
    let gear = slider(percent, &field(tune, &["gear_smoothing_factor"])?)?;
    reload::put(app, &["gear_smoothing_factor"], LegacyValue::Int(gear.trunc() as i64))?;
    let tensioner = field(tune, &["motion_belt_tensioner"])
        .and_then(|value| slider(percent, &value))
        .or_else(|_| slider(percent, &50.into()))?;
    reload::put(app, &["motion_belt_tensioner"], LegacyValue::Int(tensioner.trunc() as i64))?;
    let activation = |value: &LegacyValue| spin(value, super::motion::ACTIVATION_RANGE);
    let rear = field(tune, &["min_traction_loss_activation"])?;
    if let Some(value) = activation(&rear) {
        reload::put(app, &["min_traction_loss_activation"], LegacyValue::Int(value))?;
    }
    let front = field(tune, &["min_traction_loss_front_activation"]).unwrap_or(rear);
    if let Some(value) = activation(&front) {
        reload::put(app, &["min_traction_loss_front_activation"], LegacyValue::Int(value))?;
    }
    let power = slider(percent, &field(tune, &["motion_max_power"])?)?;
    reload::put(app, &["motion_max_power"], as_number(power))?;
    let horizontal = field(tune, &["motion_max_horizontal"])
        .and_then(|value| slider(percent, &value))
        .or_else(|_| slider(percent, &100.into()))?;
    reload::put(app, &["motion_max_horizontal"], as_number(horizontal))?;
    let smoothing = slider(percent, &field(tune, &["motion_smoothing_factor"])?)?;
    reload::put(app, &["motion_smoothing_factor"], as_number(smoothing))?;
    let boost = slider(crate::slider::SliderScale::new(1.0, 100.0, 1.0), &field(tune, &["motion_boost_factor"])?)?;
    reload::put(app, &["motion_boost_factor"], as_number(boost))?;
    let axis_scale = crate::slider::SliderScale::new(0.0, 100.0, super::motion::smoothing_step(app));
    for axis in ["surge", "sway", "traction_loss", "traction_loss_front", "roll", "heave", "pitch", "yaw"] {
        let value = (|| -> Result<f64, String> {
            let mut value = field(tune, &["motion_effect_smoothing_factor", axis])?;
            if native_equal(&value, &LegacyValue::Int(0)) && !dof_reality(app)? {
                value = LegacyValue::Int(20);
            }
            slider(axis_scale, &value)
        })();
        let value = match value {
            Ok(value) => value,
            Err(_) => slider(axis_scale, &LegacyValue::Int(if dof_reality(app)? { 0 } else { 20 }))?,
        };
        reload::put(app, &["motion_effect_smoothing_factor", axis], LegacyValue::Int(value.trunc() as i64))?;
    }
    for axis in ["surge", "sway", "traction_loss", "traction_loss_front"] {
        let key = format!("motion_main_actuators_{axis}");
        let value =
            field(tune, &[&key]).and_then(|value| slider(percent, &value)).or_else(|_| slider(percent, &100.into()))?;
        reload::put(app, &[&key], LegacyValue::Int(value.trunc() as i64))?;
    }
    Ok(())
}

/// Whether the motion platform is a DOF Reality one (its model must be known).
fn dof_reality(app: &MyApp) -> Result<bool, String> {
    Ok(crate::catalog::current_model(&*app.backend)?.manufacturer == "DOF REALITY")
}

#[cfg(test)]
#[path = "library_tests.rs"]
mod tests;
