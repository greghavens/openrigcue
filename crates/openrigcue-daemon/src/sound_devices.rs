//! The sound half of the device monitor and the shaker sound-card notifications: the "Default Soundcard" warning
//! (the shaker card is the system's default output, so game sound would go to the shakers) and the surround
//! warning (the card has fewer channels than the speaker layout needs).
//!
//! The device-change check runs on its own thread, woken by a udev watcher for the `sound` subsystem: the card
//! list is the driver list (the output devices the Hardware page offers,
//! [`crate::shakers::list_soundcards`]), card hot-plug comes from udev's netlink broadcasts, the default output is
//! the PipeWire/PulseAudio default sink (`pactl`), and the channel count (the speaker
//! format the device is configured for) is the channel count of the sound server's
//! sink for the device. Also the "Fix for me" routines on the sound server
//! ([`set_soundcard_surround`], [`set_soundcard_default`]).

use std::io::BufRead;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use openrigcue_effects::shakers::profiles::surround_shortfall;

use crate::notifications::NotificationKind;
use crate::shakers::ShakersHandle;
use crate::state::{ServiceEvent, ServiceState};

/// Poll period without the event monitor.
pub const POLL_PERIOD: Duration = Duration::from_millis(1500);
/// After a wake-up, the pass waits until no further event arrives for this long.
pub const EVENT_QUIET: Duration = Duration::from_millis(300);
/// How long a pass waits for the card list to change after an event.
pub const EVENT_SETTLE: Duration = Duration::from_secs(1);
/// The card list re-read period while settling.
pub const EVENT_POLL: Duration = Duration::from_millis(200);

/// Title of the default-device notification.
pub const DEFAULT_CARD_TITLE: &str = "Shakers - Default Sound Device";
/// Text of the default-device notification.
pub const DEFAULT_CARD_MESSAGE: &str = "The sound device selected for the shakers is also the system default. Select a separate output for game audio so it does not play through the shakers.";

/// A raised-until-cleared flag that a waiting thread can block on.
#[derive(Debug, Default)]
pub struct AudioEvent {
    raised: Mutex<bool>,
    wake: Condvar,
}

impl AudioEvent {
    /// Raises the flag and wakes the waiters.
    pub fn set(&self) {
        *self.raised.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = true;
        self.wake.notify_all();
    }

    /// Whether the flag is raised, waiting up to `timeout` for it.
    pub fn wait(&self, timeout: Duration) -> bool {
        let raised = self.raised.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let (raised, _) =
            self.wake.wait_timeout_while(raised, timeout, |r| !*r).unwrap_or_else(std::sync::PoisonError::into_inner);
        *raised
    }

    /// Lowers the flag.
    pub fn clear(&self) {
        *self.raised.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = false;
    }
}

/// Whether a udev monitor message reports a sound card being added or removed: subsystem `sound`, action `add` or
/// `remove`, device node `.../controlC<n>` (the card's control node; PCM and other nodes of the card are
/// ignored).
///
/// The message is in udev's
/// netlink format (`libudev\0`, magic 0xfeedcafe big-endian, native-endian offset and length of the
/// `KEY=VALUE\0` properties).
pub fn is_sound_card_change(message: &[u8]) -> bool {
    const PREFIX: &[u8] = b"libudev\0";
    const MAGIC: u32 = 0xfeed_cafe;
    let word = |at: usize| message.get(at..at + 4).map(|b| [b[0], b[1], b[2], b[3]]);
    if !message.starts_with(PREFIX) || word(8).map(u32::from_be_bytes) != Some(MAGIC) {
        return false;
    }
    let (Some(offset), Some(length)) = (word(16).map(u32::from_ne_bytes), word(20).map(u32::from_ne_bytes)) else {
        return false;
    };
    let Some(properties) = message.get(offset as usize..(offset as usize).saturating_add(length as usize)) else {
        return false;
    };
    let value = |key: &[u8]| {
        properties.split(|b| *b == 0).find_map(|entry| entry.strip_prefix(key).and_then(|rest| rest.strip_prefix(b"=")))
    };
    let node = value(b"DEVNAME").unwrap_or_default();
    let node_name = node.rsplit(|b| *b == b'/').next().unwrap_or_default();
    value(b"SUBSYSTEM") == Some(b"sound")
        && matches!(value(b"ACTION"), Some(b"add" | b"remove"))
        && node_name.starts_with(b"controlC")
}

/// Watches udev's netlink broadcasts and sets `event` on every sound card added or removed.
#[cfg(target_os = "linux")]
pub fn watch_udev(event: Arc<AudioEvent>, stop: Arc<AtomicBool>) -> std::io::Result<JoinHandle<()>> {
    use std::os::fd::AsRawFd;

    use nix::sys::socket::{
        bind, recv, setsockopt, socket, sockopt, AddressFamily, MsgFlags, NetlinkAddr, SockFlag, SockProtocol, SockType,
    };
    use nix::sys::time::{TimeVal, TimeValLike};

    /// Multicast group of udevd's processed events (libudev's `UDEV_MONITOR_UDEV`).
    const UDEV_GROUP: u32 = 2;
    let fd =
        socket(AddressFamily::Netlink, SockType::Datagram, SockFlag::SOCK_CLOEXEC, SockProtocol::NetlinkKObjectUEvent)?;
    bind(fd.as_raw_fd(), &NetlinkAddr::new(0, UDEV_GROUP))?;
    setsockopt(&fd, sockopt::ReceiveTimeout, &TimeVal::seconds(1))?;
    std::thread::Builder::new().name("usb_monitor_sound".into()).spawn(move || {
        let mut buffer = vec![0u8; 16 * 1024];
        while !stop.load(Ordering::SeqCst) {
            match recv(fd.as_raw_fd(), &mut buffer, MsgFlags::empty()) {
                Ok(n) if is_sound_card_change(&buffer[..n]) => {
                    tracing::info!("usb_device_monitor linux: audio card event");
                    event.set();
                }
                Ok(_) | Err(nix::errno::Errno::EAGAIN | nix::errno::Errno::EINTR) => {}
                Err(error) => {
                    tracing::debug!(%error, "usb_device_monitor linux audio watch loop failed");
                    std::thread::sleep(Duration::from_secs(1));
                }
            }
        }
    })
}

/// Whether a line of `pactl subscribe` (run with `LC_ALL=C`) reports a change of the default output or of an
/// output's presence: `Event 'change' on server #<n>` (the default sink changed) and `Event 'new'`/`'remove'` on a
/// sink. Sink `change` events (volume, mute) and every other facility are ignored.
///
/// These are the sound server's notices of a changed default output device and of a changed device state.
pub fn is_default_output_event(line: &str) -> bool {
    let Some(rest) = line.trim().strip_prefix("Event '") else { return false };
    let Some((kind, target)) = rest.split_once("' on ") else { return false };
    match kind {
        "change" => target.starts_with("server #") || target == "server",
        "new" | "remove" => target.starts_with("sink #"),
        _ => false,
    }
}

/// Sets `event` for every default-output event among `lines` (until they end).
pub fn watch_server_events(lines: impl BufRead, event: &AudioEvent) {
    for line in lines.lines().map_while(Result::ok) {
        if is_default_output_event(&line) {
            tracing::debug!(%line, "usb_device_monitor linux: default output event");
            event.set();
        }
    }
}

/// How often a lost sound server is looked for again.
pub const SERVER_RETRY: Duration = Duration::from_secs(1);
/// A subscription that ends younger than this never worked; making the next one is not a restoration.
pub const SERVER_SETTLED: Duration = Duration::from_secs(2);

/// A running `pactl subscribe` whose default-output events set the audio event, so that default device
/// and surround configuration changes wake the audio scan.
///
/// `pactl subscribe` ends with its sound server
/// (a PipeWire or PulseAudio restart), so the watcher sets the audio event when the subscription ends, looks
/// for the server every [`SERVER_RETRY`] and subscribes again once it answers; `restored` then runs, because
/// every stream of the previous server is gone even when the outputs come back under the same names. It does
/// not run after a subscription that ended younger than [`SERVER_SETTLED`] (a server that was never there, or
/// one that refuses subscriptions): the audio event alone lets the device pass compare the card list.
pub struct ServerEvents {
    stop: Arc<AtomicBool>,
    child: Arc<Mutex<Option<Child>>>,
    reader: Mutex<Option<JoinHandle<()>>>,
}

/// Has the kernel end `command`'s process (SIGTERM) when the thread that starts it ends, so also when the
/// application exits without stopping it: `pactl` keeps running after its output is closed, and one left over
/// keeps the AppImage it was started from mounted.
#[allow(unsafe_code)]
fn ends_with_starter(command: &mut Command) {
    use std::os::unix::process::CommandExt;
    let parent = rustix::process::getpid();
    // SAFETY: the closure runs in the forked child before exec and only makes system calls (no allocation, no
    // lock).
    unsafe {
        command.pre_exec(move || {
            rustix::process::set_parent_process_death_signal(Some(rustix::process::Signal::TERM))?;
            // The application may have ended before the signal was asked for.
            if rustix::process::getppid() != Some(parent) {
                return Err(rustix::io::Errno::SRCH.into());
            }
            Ok(())
        });
    }
}

/// Starts `pactl subscribe`. It ends when the calling thread ends ([`ends_with_starter`]), so only the watcher's
/// own thread starts it.
fn subscribe(pactl: &Path) -> std::io::Result<(Child, std::process::ChildStdout)> {
    let mut command = Command::new(pactl);
    command.arg("subscribe").env("LC_ALL", "C").stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    ends_with_starter(&mut command);
    let mut child = command.spawn()?;
    match child.stdout.take() {
        Some(stdout) => Ok((child, stdout)),
        None => {
            let _ = child.kill();
            let _ = child.wait();
            Err(std::io::Error::other("pactl subscribe has no output"))
        }
    }
}

/// Whether the sound server answers (`pactl info`), waiting at most two seconds for it.
fn server_answers(pactl: &Path, stop: &AtomicBool) -> bool {
    let mut command = Command::new(pactl);
    command.arg("info").env("LC_ALL", "C").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    ends_with_starter(&mut command);
    let Ok(mut child) = command.spawn() else { return false };
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) if Instant::now() < deadline && !stop.load(Ordering::SeqCst) => {
                std::thread::sleep(Duration::from_millis(20));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
        }
    }
}

fn lock_child(child: &Mutex<Option<Child>>) -> std::sync::MutexGuard<'_, Option<Child>> {
    child.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl ServerEvents {
    pub fn start(pactl: &Path, event: Arc<AudioEvent>) -> std::io::Result<ServerEvents> {
        ServerEvents::start_with(pactl, event, SERVER_RETRY, SERVER_SETTLED, Box::new(|| {}))
    }

    /// [`ServerEvents::start`] looking for a lost server every `retry` and running `restored` each time a
    /// subscription that lasted `settled` is made again.
    pub fn start_with(
        pactl: &Path,
        event: Arc<AudioEvent>,
        retry: Duration,
        settled: Duration,
        restored: Box<dyn Fn() + Send>,
    ) -> std::io::Result<ServerEvents> {
        let stop = Arc::new(AtomicBool::new(false));
        let child = Arc::new(Mutex::new(None));
        let (flag, slot, pactl) = (Arc::clone(&stop), Arc::clone(&child), pactl.to_path_buf());
        // The watcher's thread starts every `pactl` (they end with the thread that starts them); the first
        // start's result is sent back here.
        let (started, first) = std::sync::mpsc::channel();
        let spawned = std::thread::Builder::new().name("usb_monitor_default_output".into()).spawn(move || {
            let mut stdout = match subscribe(&pactl) {
                Ok((first, stdout)) => {
                    *lock_child(&slot) = Some(first);
                    let _ = started.send(Ok(()));
                    stdout
                }
                Err(error) => {
                    let _ = started.send(Err(error));
                    return;
                }
            };
            loop {
                let subscribed = Instant::now();
                watch_server_events(std::io::BufReader::new(stdout), &event);
                let worked = subscribed.elapsed() >= settled;
                if let Some(mut ended) = lock_child(&slot).take() {
                    let _ = ended.kill();
                    let _ = ended.wait();
                }
                if flag.load(Ordering::SeqCst) {
                    return;
                }
                tracing::warn!("usb_device_monitor linux: sound server events ended; waiting for the sound server");
                event.set();
                stdout = loop {
                    let waited = Instant::now();
                    while waited.elapsed() < retry {
                        if flag.load(Ordering::SeqCst) {
                            return;
                        }
                        std::thread::sleep(retry.saturating_sub(waited.elapsed()).min(Duration::from_millis(50)));
                    }
                    if flag.load(Ordering::SeqCst) {
                        return;
                    }
                    if !server_answers(&pactl, &flag) {
                        continue;
                    }
                    let Ok((mut next, stdout)) = subscribe(&pactl) else { continue };
                    let mut slot = lock_child(&slot);
                    // `stop` kills the child it finds under this lock; one made after that is ended here.
                    if flag.load(Ordering::SeqCst) {
                        let _ = next.kill();
                        let _ = next.wait();
                        return;
                    }
                    *slot = Some(next);
                    break stdout;
                };
                if worked {
                    tracing::info!("usb_device_monitor linux: sound server events restored");
                    restored();
                }
                event.set();
            }
        });
        let reader = spawned?;
        match first.recv() {
            Ok(Ok(())) => Ok(ServerEvents { stop, child, reader: Mutex::new(Some(reader)) }),
            Ok(Err(error)) => {
                let _ = reader.join();
                Err(error)
            }
            Err(_) => {
                let _ = reader.join();
                Err(std::io::Error::other("the sound server watcher ended before pactl started"))
            }
        }
    }

    /// Ends `pactl subscribe` (closing its output ends the reader) and joins the reader.
    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(mut child) = lock_child(&self.child).take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        if let Some(reader) = self.reader.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take() {
            let _ = reader.join();
        }
    }
}

impl Drop for ServerEvents {
    fn drop(&mut self) {
        self.stop();
    }
}

/// The id of card `number` (`/sys/class/sound/card<n>/id`).
fn card_id(sys_class_sound: &Path, number: u32) -> Option<String> {
    let id = std::fs::read_to_string(sys_class_sound.join(format!("card{number}")).join("id")).ok()?;
    Some(id.trim().to_owned())
}

/// The number of the card whose id is `id` (the `card<n>` of `/sys/class/sound` holding it).
fn card_number(sys_class_sound: &Path, id: &str) -> Option<u32> {
    std::fs::read_dir(sys_class_sound).ok()?.filter_map(Result::ok).find_map(|entry| {
        let number = entry.file_name().to_str()?.strip_prefix("card")?.parse().ok()?;
        (card_id(sys_class_sound, number).as_deref() == Some(id)).then_some(number)
    })
}

/// Which card an output device name (as the Hardware page lists it) plays on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeviceCard {
    /// `default`, `sysdefault`, `pulse`, `pipewire`: whatever the system's default output is.
    SystemDefault,
    /// A card by its id (`CARD=<id>`, or the id of `hw:<n>`).
    Card(String),
    Unknown,
}

/// The card of an ALSA device name: `surround51:CARD=Device,DEV=0` → `Device`, `plughw:1,0` → the id of card 1.
pub fn device_card(name: &str, sys_class_sound: &Path) -> DeviceCard {
    let (prefix, rest) = name.split_once(':').unwrap_or((name, ""));
    if rest.is_empty() && matches!(prefix, "default" | "sysdefault" | "pulse" | "pipewire") {
        return DeviceCard::SystemDefault;
    }
    let card = rest
        .split(',')
        .find_map(|part| part.strip_prefix("CARD="))
        .or_else(|| rest.split(',').next().filter(|p| !p.contains('=')));
    match card {
        Some(card) if !card.is_empty() => match card.parse::<u32>() {
            Ok(number) => card_id(sys_class_sound, number).map_or(DeviceCard::Unknown, DeviceCard::Card),
            Err(_) => DeviceCard::Card(card.to_owned()),
        },
        _ => DeviceCard::Unknown,
    }
}

/// The PCM device number of an ALSA device name: `DEV=<n>`, or the second field of `hw:<card>,<n>`.
fn device_number(name: &str) -> Option<u32> {
    let (_, rest) = name.split_once(':')?;
    rest.split(',').find_map(|part| part.strip_prefix("DEV=")).or_else(|| rest.split(',').nth(1))?.parse().ok()
}

/// The sound server's output a device name plays through.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SinkTarget {
    /// The default sink (`default`, `pipewire`, ...).
    Default,
    /// The sink of ALSA card `card` (and PCM device `device` when the name gives one).
    Card { card: u32, device: Option<u32> },
    /// Stable PulseAudio/PipeWire sink name, not the shared ALSA card.
    Named(String),
}

/// The sink a device name plays through; `None` when the name tells no card.
pub fn sink_target(name: &str, sys_class_sound: &Path) -> Option<SinkTarget> {
    if let Some(name) = openrigcue_effects::shakers::output::pulse_sink(name) {
        return Some(SinkTarget::Named(name.into()));
    }
    match device_card(name, sys_class_sound) {
        DeviceCard::SystemDefault => Some(SinkTarget::Default),
        DeviceCard::Card(id) => {
            let card = card_number(sys_class_sound, &id)?;
            Some(SinkTarget::Card { card, device: device_number(name) })
        }
        DeviceCard::Unknown => None,
    }
}

/// A sink's (or card's) ALSA card number in its `pactl -f json` properties.
fn alsa_card(properties: &serde_json::Value) -> Option<u32> {
    ["alsa.card", "api.alsa.card"].iter().find_map(|key| properties.get(*key)?.as_str()?.trim().parse().ok())
}

/// A sink's ALSA PCM device number in its `pactl -f json` properties.
fn alsa_device(properties: &serde_json::Value) -> Option<u32> {
    ["alsa.device", "api.alsa.pcm.device"].iter().find_map(|key| properties.get(*key)?.as_str()?.trim().parse().ok())
}

/// The ALSA card number of sink `default_sink` in the JSON sink list of `pactl -f json list sinks`.
pub fn default_sink_card(default_sink: &str, sinks_json: &str) -> Option<u32> {
    let sinks: serde_json::Value = serde_json::from_str(sinks_json).ok()?;
    let sink = sinks.as_array()?.iter().find(|s| s.get("name").and_then(|n| n.as_str()) == Some(default_sink))?;
    alsa_card(sink.get("properties")?)
}

/// The sink of `target` in the JSON sink list of `pactl -f json list sinks`: the default sink by name, or the
/// first sink on the card (and PCM device, when given).
fn find_sink<'a>(
    target: &SinkTarget,
    default_sink: Option<&str>,
    sinks: &'a serde_json::Value,
) -> Option<&'a serde_json::Value> {
    let sinks = sinks.as_array()?;
    match target {
        SinkTarget::Default => {
            let name = default_sink?;
            sinks.iter().find(|s| s.get("name").and_then(|n| n.as_str()) == Some(name))
        }
        SinkTarget::Card { card, device } => sinks.iter().find(|s| {
            let Some(properties) = s.get("properties") else { return false };
            alsa_card(properties) == Some(*card) && device.is_none_or(|d| alsa_device(properties) == Some(d))
        }),
        SinkTarget::Named(name) => sinks.iter().find(|s| s["name"].as_str() == Some(name)),
    }
}

/// A sink's channel count: the entries of its `channel_map`, else the `<n>ch` of its `sample_specification`.
fn sink_channel_count(sink: &serde_json::Value) -> Option<u16> {
    if let Some(map) = sink.get("channel_map").and_then(|m| m.as_str()).filter(|m| !m.trim().is_empty()) {
        return u16::try_from(map.split(',').count()).ok();
    }
    let spec = sink.get("sample_specification")?.as_str()?;
    spec.split_whitespace().find_map(|part| part.strip_suffix("ch")?.parse().ok())
}

/// The channel count of `target`'s sink in `pactl -f json list sinks` output.
pub fn sink_channels(target: &SinkTarget, default_sink: Option<&str>, sinks_json: &str) -> Option<u16> {
    let sinks: serde_json::Value = serde_json::from_str(sinks_json).ok()?;
    sink_channel_count(find_sink(target, default_sink, &sinks)?)
}

/// The name of `target`'s sink in `pactl -f json list sinks` output.
pub fn sink_name(target: &SinkTarget, default_sink: Option<&str>, sinks_json: &str) -> Option<String> {
    let sinks: serde_json::Value = serde_json::from_str(sinks_json).ok()?;
    Some(find_sink(target, default_sink, &sinks)?.get("name")?.as_str()?.to_owned())
}

/// The profiles of a card in `pactl -f json list cards` output, in the order pactl lists them (the speaker
/// configurations the speaker setup lists).
#[derive(Debug, Default)]
struct Profiles(Vec<(String, Profile)>);

#[derive(Debug, serde::Deserialize)]
struct Profile {
    #[serde(default)]
    description: String,
    #[serde(default = "available_by_default")]
    available: bool,
}

fn available_by_default() -> bool {
    true
}

impl<'de> serde::Deserialize<'de> for Profiles {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Profiles, D::Error> {
        struct InOrder;
        impl<'de> serde::de::Visitor<'de> for InOrder {
            type Value = Profiles;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a map of card profiles")
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<Profiles, A::Error> {
                let mut profiles = Vec::new();
                while let Some(entry) = map.next_entry::<String, Profile>()? {
                    profiles.push(entry);
                }
                Ok(Profiles(profiles))
            }
        }
        deserializer.deserialize_map(InOrder)
    }
}

#[derive(Debug, serde::Deserialize)]
struct Card {
    name: String,
    #[serde(default)]
    properties: serde_json::Value,
    #[serde(default)]
    profiles: Profiles,
    /// The profile in use, e.g. `output:analog-stereo+input:analog-stereo`.
    #[serde(default)]
    active_profile: Option<String>,
}

/// The surround fix's choice in the speaker setup: the card (by the sound server's name) of ALSA card
/// `number` and its first available profile whose name contains `5.1`,
/// in `pactl -f json list cards` output.
pub fn surround_profile(number: u32, cards_json: &str) -> Option<(String, String)> {
    let cards: Vec<Card> = serde_json::from_str(cards_json).ok()?;
    let card = cards.into_iter().find(|c| alsa_card(&c.properties) == Some(number))?;
    let surround = || card.profiles.0.iter().filter(|(_, p)| p.available && p.description.contains("5.1"));
    // The speaker setup should change the playback side only. A card profile names both sides, and the
    // output-only 5.1 profile is listed first: taking it would switch the card's microphone off.
    let input =
        card.active_profile.as_deref().and_then(|active| active.split('+').find(|side| side.starts_with("input:")));
    let keeps_input = |name: &str| input.is_some_and(|input| name.split('+').any(|side| side == input));
    let (profile, _) = surround().find(|(name, _)| keeps_input(name)).or_else(|| surround().next())?;
    Some((card.name.clone(), profile.clone()))
}

/// The sound server: PipeWire/PulseAudio through `pactl`
/// (default playback device, the speaker configuration of each device).
pub trait SoundServer: Send {
    /// `pactl get-default-sink`.
    fn default_sink(&mut self) -> Option<String>;
    /// `pactl -f json list sinks`.
    fn sinks(&mut self) -> Option<String>;
    /// `pactl -f json list cards`.
    fn cards(&mut self) -> Option<String>;
    /// `pactl <args>` (`set-card-profile`, `set-default-sink`).
    fn command(&mut self, args: &[&str]) -> Result<(), String>;
}

/// The PipeWire/PulseAudio server, through `pactl`.
pub struct Pactl {
    pactl: PathBuf,
}

impl Pactl {
    pub fn new(pactl: PathBuf) -> Pactl {
        Pactl { pactl }
    }

    fn output(&self, args: &[&str]) -> Result<String, String> {
        let output = Command::new(&self.pactl)
            .args(args)
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .stderr(Stdio::piped())
            .output()
            .map_err(|e| e.to_string())?;
        if output.status.success() {
            Ok(String::from_utf8_lossy(&output.stdout).into_owned())
        } else {
            Err(String::from_utf8_lossy(&output.stderr).trim().to_owned())
        }
    }
}

impl SoundServer for Pactl {
    fn default_sink(&mut self) -> Option<String> {
        self.output(&["get-default-sink"]).ok().map(|sink| sink.trim().to_owned())
    }

    fn sinks(&mut self) -> Option<String> {
        self.output(&["-f", "json", "list", "sinks"]).ok()
    }

    fn cards(&mut self) -> Option<String> {
        self.output(&["-f", "json", "list", "cards"]).ok()
    }

    fn command(&mut self, args: &[&str]) -> Result<(), String> {
        self.output(args).map(drop)
    }
}

/// No sound server (no `pactl`).
pub struct NoSoundServer;

impl SoundServer for NoSoundServer {
    fn default_sink(&mut self) -> Option<String> {
        None
    }

    fn sinks(&mut self) -> Option<String> {
        None
    }

    fn cards(&mut self) -> Option<String> {
        None
    }

    fn command(&mut self, _: &[&str]) -> Result<(), String> {
        Err("no sound server (pactl not found)".into())
    }
}

/// A change of the shown notifications.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Notice {
    /// Raise a red notification of this kind with a title and message.
    Raise { kind: NotificationKind, title: String, message: String },
    /// Withdraw the notifications of this kind.
    Withdraw(NotificationKind),
}

/// What one check reads.
#[derive(Debug, Clone)]
pub struct CheckInput<'a> {
    /// `SHAKEBOX.soundcard`.
    pub sound_card: &'a str,
    /// `SHAKEBOX.profile`.
    pub profile: &'a str,
    /// `SHAKEBOX.default_soundcard` as a boolean.
    pub check_default: bool,
    /// `SHAKEBOX.check_surround` as a boolean.
    pub check_surround: bool,
    /// Whether the selected card plays on the system's default output.
    pub selected_is_default: bool,
    /// The default output.
    pub default_output: Option<String>,
    /// The selected card's channel count, or why there is none.
    pub channels: Result<u16, String>,
}

/// What the checks remember between passes (the previous default output, channel count, sound card and
/// profile).
#[derive(Debug, Clone)]
pub struct DeviceChecks {
    /// `None` before the first pass (equal to no device).
    previous_default: Option<Option<String>>,
    /// `-1` before the first pass.
    previous_channels: i64,
    previous_sound_card: String,
    previous_profile: String,
}

impl Default for DeviceChecks {
    fn default() -> Self {
        DeviceChecks {
            previous_default: None,
            previous_channels: -1,
            previous_sound_card: String::new(),
            previous_profile: String::new(),
        }
    }
}

impl DeviceChecks {
    /// The notification part of one device pass (run while a sound card is selected).
    ///
    /// Default check: when the default output or the selected card changed, the notification is raised if the
    /// selected card is the default and withdrawn otherwise. Surround check: when the channel count or the
    /// profile changed, a profile without requirement withdraws it, one whose minimum the card meets withdraws
    /// it, otherwise it is raised naming the requirement. A channel count that cannot be read ends the checks
    /// with the error. [`DeviceChecks::remember`] follows.
    pub fn check(&self, input: &CheckInput<'_>) -> (Vec<Notice>, Option<String>) {
        let mut notices = Vec::new();
        let error = self.checks(input, &mut notices).err();
        (notices, error)
    }

    /// The end of the pass, after the checks: the default output and the channel count are remembered,
    /// each from a fresh read (a channel read that fails
    /// keeps the old value), then `SHAKEBOX.soundcard` and `SHAKEBOX.profile` as the configuration holds them
    /// now.
    pub fn remember(
        &mut self,
        default_output: Option<String>,
        channels: Result<u16, String>,
        card: &str,
        profile: &str,
    ) {
        self.previous_default = Some(default_output);
        if let Ok(channels) = channels {
            self.previous_channels = i64::from(channels);
        }
        card.clone_into(&mut self.previous_sound_card);
        profile.clone_into(&mut self.previous_profile);
    }

    fn checks(&self, input: &CheckInput<'_>, notices: &mut Vec<Notice>) -> Result<(), String> {
        if input.check_default {
            let default_changed = self.previous_default.as_ref() != Some(&input.default_output);
            if default_changed || input.sound_card != self.previous_sound_card {
                tracing::debug!(selected_is_default = input.selected_is_default, "defaultsoundcard state changed");
                notices.push(if input.selected_is_default {
                    Notice::Raise {
                        kind: NotificationKind::DefaultSoundCard,
                        title: DEFAULT_CARD_TITLE.into(),
                        message: DEFAULT_CARD_MESSAGE.into(),
                    }
                } else {
                    Notice::Withdraw(NotificationKind::DefaultSoundCard)
                });
            } else {
                tracing::debug!("defaultsoundcard check: no change detected, skipping notification update");
            }
        }
        if input.check_surround {
            let channels = input.channels.clone()?;
            if i64::from(channels) == self.previous_channels && input.profile == self.previous_profile {
                tracing::debug!("surround check: no change detected, skipping notification update");
                return Ok(());
            }
            notices.push(match surround_shortfall(input.profile, channels) {
                Some(requirement) => {
                    let suffix = if requirement.suggest_stereo { " or switch to a 2-channel profile such as \"2 Speakers - Front Left / Right\"." } else { "." };
                    Notice::Raise {
                        kind: NotificationKind::SurroundRequired {
                            profile: input.profile.to_owned(),
                            label: requirement.label.to_owned(),
                            suggest_stereo: requirement.suggest_stereo,
                        },
                        title: format!("Shakers - {} Required", requirement.label),
                        message: format!(
                            "The \"{}\" profile needs your sound device set to {} in the system sound settings. Click \"Fix automatically\" to have that done for you{suffix}",
                            input.profile, requirement.label
                        ),
                    }
                }
                _ => Notice::Withdraw(NotificationKind::surround()),
            });
        }
        Ok(())
    }
}

/// The driver list.
pub type SoundcardList = Arc<dyn Fn() -> Vec<String> + Send + Sync>;
/// The channel count a device is opened with when the sound server does not tell its configuration.
pub type OfferedChannels = Box<dyn Fn(&str) -> Result<u16, String> + Send>;

/// Where the monitor reads the system.
pub struct DeviceSources {
    pub sys_class_sound: PathBuf,
    pub server: Box<dyn SoundServer>,
    /// `pactl`, for the default-output events of the event-driven scan.
    pub pactl: Option<PathBuf>,
    /// The driver list: `'None'` and the output devices ([`crate::shakers::list_soundcards`]).
    pub soundcards: SoundcardList,
    /// The channel count of a device the sound server has no sink for
    /// ([`openrigcue_effects::shakers::output::offered_channels`]).
    pub offered_channels: OfferedChannels,
}

impl DeviceSources {
    /// `/sys/class/sound`, `pactl` from `PATH`, the output devices of the default audio host.
    pub fn system() -> DeviceSources {
        let sys = PathBuf::from("/sys/class/sound");
        let path = std::env::var_os("PATH").unwrap_or_default();
        let pactl = crate::voice::find_program(&["pactl"], &path);
        let server: Box<dyn SoundServer> = match &pactl {
            Some(pactl) => Box::new(Pactl::new(pactl.clone())),
            None => Box::new(NoSoundServer),
        };
        DeviceSources {
            sys_class_sound: sys,
            server,
            pactl,
            soundcards: Arc::new(crate::shakers::list_soundcards),
            offered_channels: Box::new(|name| {
                openrigcue_effects::shakers::output::offered_channels(name, crate::shakers::MIXER_RATE)
                    .map_err(|e| e.to_string())
            }),
        }
    }

    /// The default output device: the card id of the default sink; `None` when there is no default output on an
    /// ALSA card, or it cannot be told.
    pub fn default_card(&mut self) -> Option<String> {
        let sink = self.server.default_sink()?;
        let sinks = self.server.sinks()?;
        let number = default_sink_card(&sink, &sinks)?;
        card_id(&self.sys_class_sound, number)
    }

    /// The channel count `sound_card` is configured for: the channels of the sound server's sink for it (the
    /// speaker setup of the device in the system's sound settings); `None` when the server has no sink for it.
    pub fn configured_channels(&mut self, sound_card: &str) -> Option<u16> {
        let target = sink_target(sound_card, &self.sys_class_sound)?;
        let default = match target {
            SinkTarget::Default => self.server.default_sink(),
            SinkTarget::Card { .. } | SinkTarget::Named(_) => None,
        };
        sink_channels(&target, default.as_deref(), &self.server.sinks()?)
    }
}

/// The channel count of `sound_card`: the card is looked up in the driver list `soundcards`, then the
/// channel count the device is configured for is read, whether or not
/// the shakers are initialised. A card that is not in the list is an error naming the card and the list.
pub fn get_sound_channels(sound_card: &str, soundcards: &[String], sources: &mut DeviceSources) -> Result<u16, String> {
    if sound_card == "None" || !soundcards.iter().any(|card| card == sound_card) {
        use openrigcue_model::native_value::LegacyValue;
        use openrigcue_model::python_repr::{repr, repr_str};

        // The error text lists the cards afresh, after the lookup, as
        // [index, name] rows, including [0, 'None'].
        let listed = (sources.soundcards)()
            .into_iter()
            .enumerate()
            .map(|(index, name)| LegacyValue::List(vec![LegacyValue::Int(index as i64), LegacyValue::Str(name)]))
            .collect();
        return Err(format!(
            "get_sound_channels: soundcard {} not found in FMOD driver list {}",
            repr_str(sound_card),
            repr(&LegacyValue::List(listed)),
        ));
    }
    let channels = match sources.configured_channels(sound_card) {
        Some(channels) => Ok(channels),
        None => (sources.offered_channels)(sound_card),
    };
    tracing::debug!(result = ?channels, "get_sound_channels result");
    channels
}

/// "Fix for me" of the surround notification: gives the device its first speaker configuration naming `5.1`.
/// On the sound server: the card
/// of `sound_card` gets its first available profile whose name contains `5.1` (`pactl set-card-profile`).
pub fn set_soundcard_surround(sound_card: &str, sources: &mut DeviceSources) -> Result<(), String> {
    let card = match sink_target(sound_card, &sources.sys_class_sound) {
        Some(SinkTarget::Card { card, .. }) => Some(card),
        Some(SinkTarget::Default) => {
            let sink = sources.server.default_sink();
            sink.zip(sources.server.sinks()).and_then(|(sink, sinks)| default_sink_card(&sink, &sinks))
        }
        Some(SinkTarget::Named(name)) => sources.server.sinks().and_then(|sinks| default_sink_card(&name, &sinks)),
        None => None,
    };
    let card = card.ok_or_else(|| format!("OpenRigCue cannot find the sound card of {sound_card:?}"))?;
    let cards = sources.server.cards().ok_or("Sound is taking too much time to respond")?;
    let (name, profile) =
        surround_profile(card, &cards).ok_or_else(|| format!("no 5.1 configuration for {sound_card:?}"))?;
    sources.server.command(&["set-card-profile", &name, &profile])
}

/// "Fix for me" of the default-device notification (with the
/// card chosen in "Set Soundcard as Default"): makes the device the default playback device. On the sound server:
/// its sink becomes the default sink (`pactl set-default-sink`).
pub fn set_soundcard_default(sound_card: &str, sources: &mut DeviceSources) -> Result<(), String> {
    let target = sink_target(sound_card, &sources.sys_class_sound)
        .filter(|target| *target != SinkTarget::Default)
        .ok_or_else(|| format!("OpenRigCue cannot find the sound card of {sound_card:?}"))?;
    let sinks = sources.server.sinks().ok_or("Sound is taking too much time to respond")?;
    let sink = sink_name(&target, None, &sinks).ok_or_else(|| format!("no output of {sound_card:?}"))?;
    sources.server.command(&["set-default-sink", &sink])
}

/// The running device check thread and the watchers that wake it.
pub struct DeviceMonitor {
    stop: Arc<AtomicBool>,
    handle: JoinHandle<()>,
    /// The udev watcher (card hot-plug).
    card_watcher: Option<JoinHandle<()>>,
    /// `pactl subscribe` (default output changes).
    server_events: Option<ServerEvents>,
}

impl DeviceMonitor {
    /// Only the sound-server subscription helper is stopped; the hardware loops are untouched.
    pub fn stop_native_helper(&self) {
        if let Some(events) = &self.server_events {
            events.stop();
        }
    }

    /// Starts the thread when `SHAKEBOX.auto_refresh_soundcard` is on. Under
    /// `CUSTOM_FEATURES.enable_event_driven_device_scan` the udev watcher (card hot-plug) and `pactl subscribe`
    /// (default output changes) wake it; without the udev watcher it
    /// polls every 1.5 s.
    pub fn start(
        state: ServiceState,
        shakers: ShakersHandle,
        sources: DeviceSources,
    ) -> std::io::Result<Option<DeviceMonitor>> {
        let (enabled, event_driven) = {
            let config = state.config.read();
            let settings = config.settings();
            (settings.shakers.auto_refresh_sound_card, settings.features.event_driven_device_scan)
        };
        if !enabled {
            return Ok(None);
        }
        let stop = Arc::new(AtomicBool::new(false));
        // One reselection per event: a lost output, a renamed output and a returned sound server raise this
        // flag and the next pass asks for the reload once (see `card_list_pass`).
        let reselect = Arc::new(AtomicBool::new(false));
        shakers.lock().set_device_monitor(Some(Arc::clone(&reselect)));
        let mut card_watcher = None;
        let mut server_events = None;
        let event = if event_driven {
            let event = Arc::new(AudioEvent::default());
            match watch_udev(Arc::clone(&event), Arc::clone(&stop)) {
                Ok(watcher) => {
                    card_watcher = Some(watcher);
                    tracing::debug!("check_device_changed: event-driven audio scan enabled");
                    server_events = sources.pactl.as_deref().and_then(|pactl| {
                        // A restarted sound server has none of the previous streams, also when its
                        // outputs return under the names the card list already holds.
                        let reopen = Arc::clone(&reselect);
                        let restored = Box::new(move || reopen.store(true, Ordering::SeqCst));
                        match ServerEvents::start_with(
                            pactl,
                            Arc::clone(&event),
                            SERVER_RETRY,
                            SERVER_SETTLED,
                            restored,
                        ) {
                            Ok(events) => Some(events),
                            Err(error) => {
                                tracing::warn!(%error, "no default output events (pactl subscribe)");
                                None
                            }
                        }
                    });
                    // The first check comes once the application has loaded ([`ShakersHandle::app_loaded`]).
                    shakers.lock().set_device_event(Some(Arc::clone(&event)));
                    if shakers.lock().is_app_loaded() {
                        event.set();
                    }
                    Some(event)
                }
                Err(error) => {
                    tracing::warn!(%error, "no sound device event monitor; polling every 1.5 s");
                    None
                }
            }
        } else {
            None
        };
        let flag = Arc::clone(&stop);
        let spawned = std::thread::Builder::new().name("check_device_changed".into()).spawn(move || {
            run(&state, &shakers, sources, event.as_deref(), &reselect, &flag);
            shakers.lock().set_device_monitor(None);
        });
        match spawned {
            Ok(handle) => Ok(Some(DeviceMonitor { stop, handle, card_watcher, server_events })),
            Err(error) => {
                stop.store(true, Ordering::SeqCst);
                if let Some(events) = server_events {
                    events.stop();
                }
                if let Some(watcher) = card_watcher {
                    let _ = watcher.join();
                }
                Err(error)
            }
        }
    }

    /// Stops the check thread and its watchers and waits for all of them.
    pub fn stop(self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(events) = self.server_events {
            events.stop();
        }
        let _ = self.handle.join();
        if let Some(watcher) = self.card_watcher {
            let _ = watcher.join();
        }
    }
}

/// Waits for the next pass. Event-driven: waits for the audio event
/// with no timeout, clears it, then keeps waiting [`EVENT_QUIET`] and clearing for as
/// long as events keep coming. Otherwise sleeps [`POLL_PERIOD`]. Returns `false` when stopped.
fn wait_for_pass(event: Option<&AudioEvent>, stop: &AtomicBool) -> bool {
    let Some(event) = event else {
        std::thread::sleep(POLL_PERIOD);
        tracing::debug!("check_device_changed: woke up from 1.5s poll (event monitor disabled)");
        return !stop.load(Ordering::SeqCst);
    };
    // An unbounded wait, in slices so that the monitor can be stopped.
    loop {
        if stop.load(Ordering::SeqCst) {
            return false;
        }
        if event.wait(Duration::from_millis(500)) {
            break;
        }
    }
    event.clear();
    tracing::debug!("check_device_changed: woke up from OS audio event");
    while event.wait(EVENT_QUIET) {
        event.clear();
        if stop.load(Ordering::SeqCst) {
            return false;
        }
    }
    !stop.load(Ordering::SeqCst)
}

/// Re-reads the card list every [`EVENT_POLL`] until it differs from `cards` or [`EVENT_SETTLE`] has passed.
/// The wait also ends when a reselection is pending (`reselect`, see [`card_list_pass`]).
fn settle(current: &mut Vec<String>, cards: &[String], list: &dyn Fn() -> Vec<String>, reselect: &AtomicBool) {
    let deadline = Instant::now() + EVENT_SETTLE;
    while current.as_slice() == cards && Instant::now() < deadline && !reselect.load(Ordering::SeqCst) {
        std::thread::sleep(EVENT_POLL);
        *current = list();
    }
}

/// The card-list part of a pass: the list is read; after an event
/// the pass waits up to [`EVENT_SETTLE`] for it to change; a changed list asks the UI to reload it.
/// After an event with no change, the list is read again
/// (the audio host enumerates its devices afresh on every listing, so this is a
/// plain re-read) and, under the Windows rules,
/// the pass settles once more. Returns the list the next pass compares with.
///
/// `reselect`: the open output was lost, the selected output was renamed or the sound server came back
/// ([`DeviceMonitor`]'s reselection flag, taken here). The pass then asks for the reload at once and once,
/// whether or not the list differs: the list comparison alone would ask a second time for the same event when
/// it does differ (a second failed `set_soundcard` and its message), and not at all when it does not. A flag
/// raised while the pass is settling ends the settling.
fn card_list_pass(
    cards: &[String],
    event_driven: bool,
    windows: bool,
    reselect: &AtomicBool,
    list: &dyn Fn() -> Vec<String>,
    refresh: &mut dyn FnMut(),
) -> Vec<String> {
    let mut current = list();
    let reselected = |current: &[String], refresh: &mut dyn FnMut()| {
        let asked = reselect.swap(false, Ordering::SeqCst);
        if asked {
            tracing::debug!(from = ?cards, to = ?current, "soundcard reselection requested");
            refresh();
        }
        asked
    };
    if reselected(&current, refresh) {
        return current;
    }
    if event_driven {
        settle(&mut current, cards, list, reselect);
        if reselected(&current, refresh) {
            return current;
        }
    }
    if current.as_slice() != cards {
        tracing::debug!(from = ?cards, to = ?current, "soundcard list changed");
        refresh();
    } else if event_driven {
        current = list();
        if windows && current.as_slice() == cards {
            settle(&mut current, cards, list, reselect);
        }
        if reselected(&current, refresh) {
            return current;
        }
        if current.as_slice() != cards {
            tracing::debug!(from = ?cards, to = ?current, "soundcard list changed after FMOD cache refresh");
            refresh();
        } else {
            tracing::debug!(cards = ?current, "audio device event received, but FMOD soundcard list did not change");
        }
    }
    current
}

fn run(
    state: &ServiceState,
    shakers: &ShakersHandle,
    mut sources: DeviceSources,
    event: Option<&AudioEvent>,
    reselect: &AtomicBool,
    stop: &AtomicBool,
) {
    let soundcards = Arc::clone(&sources.soundcards);
    let list = move || soundcards();
    let mut cards = list();
    let mut checks = DeviceChecks::default();
    let mut selected = None;
    follow_selected_output(state, sources.server.as_mut(), &mut selected);
    while wait_for_pass(event, stop) {
        let mut refresh = || shakers.request_soundcard_refresh();
        if follow_selected_output(state, sources.server.as_mut(), &mut selected) {
            reselect.store(true, Ordering::SeqCst);
        }
        cards = card_list_pass(&cards, event.is_some(), state.platform.is_windows(), reselect, &list, &mut refresh);
        if device_pass(state, shakers, &mut sources, &mut checks) {
            // The channel count read at the end of the pass lists the cards again.
            cards = list();
        }
    }
}

/// The selected sound-server output as the monitor last saw it: its sink and the outputs present with it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectedOutput {
    sink: String,
    present: Vec<String>,
}

/// The device part of a sound-server sink name: `alsa_output.<device>.<profile>` without the profile.
fn sink_device(name: &str) -> Option<&str> {
    name.rsplit_once('.').map(|(device, _)| device).filter(|device| device.contains('.'))
}

/// The names of the sinks in `pactl -f json list sinks` output.
fn sink_names(sinks_json: &str) -> Option<Vec<String>> {
    let sinks: serde_json::Value = serde_json::from_str(sinks_json).ok()?;
    Some(sinks.as_array()?.iter().filter_map(|sink| sink["name"].as_str().map(str::to_owned)).collect())
}

/// The sink a vanished selection became.
/// The sound server names a sink after its card profile, so the same change (the surround "Fix for me",
/// [`set_soundcard_surround`], or the system's sound settings) removes the selected sink and adds another one
/// for the same device. That one is the answer when it is the only new output of the device; an output that
/// was already there next to the selection is another connector and is never taken.
pub fn renamed_output(seen: &SelectedOutput, now: &[String]) -> Option<String> {
    if now.contains(&seen.sink) {
        return None;
    }
    let device = sink_device(&seen.sink)?;
    let mut new = now.iter().filter(|name| sink_device(name) == Some(device) && !seen.present.contains(name));
    let renamed = new.next()?;
    new.next().is_none().then(|| renamed.clone())
}

/// Keeps `SHAKEBOX.soundcard` on the selected output across a sink rename ([`renamed_output`]): the new name
/// is stored in memory and in the settings file, as selecting it in the dropdown does. Returns whether the
/// selection moved; the caller asks the UI to load the card list again, which opens it.
fn follow_selected_output(
    state: &ServiceState,
    server: &mut dyn SoundServer,
    selected: &mut Option<SelectedOutput>,
) -> bool {
    let sound_card = state.config.read().settings().shakers.sound_card.clone();
    let Some(sink) = openrigcue_effects::shakers::output::pulse_sink(&sound_card) else {
        *selected = None;
        return false;
    };
    let Some(now) = server.sinks().as_deref().and_then(sink_names) else { return false };
    if now.iter().any(|name| name == sink) {
        *selected = Some(SelectedOutput { sink: sink.to_owned(), present: now });
        return false;
    }
    let Some(renamed) = selected.as_ref().filter(|seen| seen.sink == sink).and_then(|seen| renamed_output(seen, &now))
    else {
        return false;
    };
    let value = openrigcue_model::native_value::LegacyValue::Str(format!("pulse:{renamed}"));
    if let Err(error) = state.config.write().write_native_setting("SHAKEBOX", "soundcard", &value) {
        tracing::error!(%error, "cannot keep the shaker sound device selected after its output was renamed");
        return false;
    }
    tracing::info!(from = %sink, to = %renamed, "the selected shaker output was reconfigured; following it");
    *selected = Some(SelectedOutput { sink: renamed, present: now });
    true
}

/// The notification part of a pass (run under the Windows rules, with a sound card selected, once the
/// application has loaded), on the service's settings, the driver list and the sound server; whether it ran.
fn device_pass(
    state: &ServiceState,
    shakers: &ShakersHandle,
    sources: &mut DeviceSources,
    checks: &mut DeviceChecks,
) -> bool {
    let (sound_card, profile, check_default, check_surround) = {
        let config = state.config.read();
        let s = &config.settings().shakers;
        (s.sound_card.clone(), s.speaker_layout.clone(), s.use_default_sound_card, s.check_surround)
    };
    if !state.platform.is_windows() || sound_card == "None" || !shakers.lock().is_app_loaded() {
        return false;
    }
    // The default output device is read only for the default check.
    let named = openrigcue_effects::shakers::output::pulse_sink(&sound_card);
    let default_output = if !check_default {
        None
    } else if named.is_some() {
        sources.server.default_sink()
    } else {
        sources.default_card()
    };
    let selected_is_default = if let Some(named) = named {
        default_output.as_deref() == Some(named)
    } else {
        match device_card(&sound_card, &sources.sys_class_sound) {
            DeviceCard::SystemDefault => true,
            DeviceCard::Card(id) => default_output.as_deref() == Some(id.as_str()),
            DeviceCard::Unknown => false,
        }
    };
    if check_default {
        tracing::debug!(current_default = ?default_output, selected_soundcard = %sound_card, "defaultsoundcard check");
    }
    let channels = get_sound_channels(&sound_card, &(sources.soundcards)(), sources);
    let input = CheckInput {
        sound_card: &sound_card,
        profile: &profile,
        check_default,
        check_surround,
        selected_is_default,
        default_output,
        channels,
    };
    let (notices, error) = checks.check(&input);
    if let Some(error) = error {
        tracing::error!(%error, "Error during check_surround");
    }
    if apply(state, notices) {
        state.announce(ServiceEvent::Notifications);
    }
    let default_now = if named.is_some() { sources.server.default_sink() } else { sources.default_card() };
    let card_for_channels = state.config.read().settings().shakers.sound_card.clone();
    let channels_now = get_sound_channels(&card_for_channels, &(sources.soundcards)(), sources);
    let (card_now, profile_now) = {
        let config = state.config.read();
        let s = &config.settings().shakers;
        (s.sound_card.clone(), s.speaker_layout.clone())
    };
    checks.remember(default_now, channels_now, &card_now, &profile_now);
    true
}

/// Applies the notices to the shown notifications; whether anything changed.
fn apply(state: &ServiceState, notices: Vec<Notice>) -> bool {
    let mut notifications = state.notifications.write();
    let mut changed = false;
    for notice in notices {
        changed |= match notice {
            Notice::Raise { kind, title, message } => {
                tracing::info!(?kind, "sending create_notification");
                notifications.raise_device(kind, &title, message)
            }
            Notice::Withdraw(kind) => {
                tracing::info!(?kind, "sending destroy_notification");
                notifications.withdraw(&kind)
            }
        };
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sys(cards: &[(u32, &str)]) -> tempfile::TempDir {
        let tmp = tempfile::tempdir().unwrap();
        for (n, id) in cards {
            let dir = tmp.path().join(format!("card{n}"));
            std::fs::create_dir(&dir).unwrap();
            std::fs::write(dir.join("id"), format!("{id}\n")).unwrap();
        }
        std::fs::create_dir(tmp.path().join("controlC0")).unwrap();
        tmp
    }

    #[test]
    fn cards_and_device_names() {
        let tmp = sys(&[(10, "Ten"), (4, "X4"), (0, "Audio")]);
        assert_eq!(card_number(tmp.path(), "X4"), Some(4));
        assert_eq!(card_number(tmp.path(), "Nope"), None);
        assert_eq!(
            sink_target("surround51:CARD=X4,DEV=0", tmp.path()),
            Some(SinkTarget::Card { card: 4, device: Some(0) })
        );
        assert_eq!(sink_target("plughw:4,1", tmp.path()), Some(SinkTarget::Card { card: 4, device: Some(1) }));
        assert_eq!(sink_target("hw:CARD=Ten", tmp.path()), Some(SinkTarget::Card { card: 10, device: None }));
        assert_eq!(sink_target("pipewire", tmp.path()), Some(SinkTarget::Default));
        assert_eq!(sink_target("hw:CARD=Nope,DEV=0", tmp.path()), None);
        assert_eq!(sink_target("CM106 Like Sound Device Analog Surround 5.1", tmp.path()), None);
        assert_eq!(device_card("surround51:CARD=X4,DEV=0", tmp.path()), DeviceCard::Card("X4".into()));
        assert_eq!(device_card("hw:CARD=Audio,DEV=1", tmp.path()), DeviceCard::Card("Audio".into()));
        assert_eq!(device_card("plughw:4,0", tmp.path()), DeviceCard::Card("X4".into()));
        assert_eq!(device_card("hw:7", tmp.path()), DeviceCard::Unknown);
        assert_eq!(device_card("default", tmp.path()), DeviceCard::SystemDefault);
        assert_eq!(device_card("pipewire", tmp.path()), DeviceCard::SystemDefault);
        assert_eq!(device_card("CM106 Like Sound Device Analog Surround 5.1", tmp.path()), DeviceCard::Unknown);
    }

    #[test]
    fn default_sink_from_pactl_json() {
        let json = r#"[{"name":"alsa_output.usb-Generic.HiFi__Speaker__sink","properties":{"alsa.card":"0","device.api":"alsa"}},
                      {"name":"alsa_output.usb-Creative_X4.analog-stereo","properties":{"api.alsa.card":"4"}},
                      {"name":"bluez_output.00_11","properties":{"device.api":"bluez5"}}]"#;
        assert_eq!(default_sink_card("alsa_output.usb-Creative_X4.analog-stereo", json), Some(4));
        assert_eq!(default_sink_card("alsa_output.usb-Generic.HiFi__Speaker__sink", json), Some(0));
        assert_eq!(default_sink_card("bluez_output.00_11", json), None);
        assert_eq!(default_sink_card("missing", json), None);
        assert_eq!(default_sink_card("x", "not json"), None);
    }

    const SINKS: &str = r#"[
        {"name":"alsa_output.usb-Generic.analog-stereo","properties":{"alsa.card":"0","alsa.device":"0"},
         "sample_specification":"s16le 2ch 48000Hz","channel_map":"front-left,front-right"},
        {"name":"alsa_output.usb-X4.hdmi","properties":{"alsa.card":"4","alsa.device":"3"},
         "sample_specification":"s32le 8ch 48000Hz","channel_map":""},
        {"name":"alsa_output.usb-X4.analog-surround-51","properties":{"api.alsa.card":"4","alsa.device":"0"},
         "channel_map":"front-left,front-right,rear-left,rear-right,front-center,lfe"}]"#;

    /// A sound server answering from fixed `pactl` outputs and recording its commands.
    struct FakeServer {
        default_sink: Option<String>,
        sinks: String,
        cards: String,
        default_reads: Arc<std::sync::atomic::AtomicUsize>,
        commands: Arc<Mutex<Vec<Vec<String>>>>,
    }

    impl FakeServer {
        fn new(default_sink: &str) -> FakeServer {
            FakeServer {
                default_sink: Some(default_sink.into()),
                sinks: SINKS.into(),
                cards: String::new(),
                default_reads: Arc::default(),
                commands: Arc::default(),
            }
        }
    }

    impl SoundServer for FakeServer {
        fn default_sink(&mut self) -> Option<String> {
            self.default_reads.fetch_add(1, Ordering::SeqCst);
            self.default_sink.clone()
        }
        fn sinks(&mut self) -> Option<String> {
            Some(self.sinks.clone())
        }
        fn cards(&mut self) -> Option<String> {
            Some(self.cards.clone())
        }
        fn command(&mut self, args: &[&str]) -> Result<(), String> {
            self.commands.lock().unwrap().push(args.iter().map(|a| (*a).to_owned()).collect());
            Ok(())
        }
    }

    fn sources(sys: &Path, server: FakeServer, cards: &[&str]) -> DeviceSources {
        let cards: Vec<String> = cards.iter().map(|c| (*c).to_owned()).collect();
        DeviceSources {
            sys_class_sound: sys.to_path_buf(),
            server: Box::new(server),
            pactl: None,
            soundcards: Arc::new(move || cards.clone()),
            offered_channels: Box::new(|_| Ok(6)),
        }
    }

    /// "Fix for me": the surround fix gives the card its first available `5.1` configuration in the order the
    /// server lists them; the default fix makes the chosen device's sink the default one.
    #[test]
    fn fix_for_me_routines() {
        let tmp = sys(&[(0, "Generic"), (4, "X4")]);
        let mut server = FakeServer::new("alsa_output.usb-Generic.analog-stereo");
        server.cards = r#"[
            {"name":"alsa_card.usb-Generic","properties":{"alsa.card":"0"},"profiles":{"output:analog-stereo":{"description":"Analog Stereo Output"}}},
            {"name":"alsa_card.usb-X4","properties":{"api.alsa.card":"4"},"profiles":{
                "output:analog-stereo":{"description":"Analog Stereo Output","available":true},
                "output:z-surround-51":{"description":"Analog Surround 5.1 Output","available":false},
                "output:y-surround-51":{"description":"Digital Surround 5.1 (HDMI) Output","available":true},
                "output:a-surround-51":{"description":"Analog Surround 5.1 Output","available":true}}}]"#
            .into();
        let commands = Arc::clone(&server.commands);
        let mut s = sources(tmp.path(), server, &["None"]);
        set_soundcard_surround("surround51:CARD=X4,DEV=0", &mut s).unwrap();
        assert!(set_soundcard_surround("hw:CARD=Generic,DEV=0", &mut s).is_err(), "no 5.1 configuration");
        set_soundcard_default("hw:CARD=X4,DEV=0", &mut s).unwrap();
        assert!(set_soundcard_default("pipewire", &mut s).is_err());
        assert_eq!(
            *commands.lock().unwrap(),
            [
                vec!["set-card-profile", "alsa_card.usb-X4", "output:y-surround-51"],
                vec!["set-default-sink", "alsa_output.usb-X4.analog-surround-51"],
            ]
        );
    }
}
