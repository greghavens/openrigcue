//! Window titles from the X server (pure-Rust X11 client, no C libraries).
//!
//! Proton games render through XWayland on Wayland desktops, so their windows are listed by the X server's window
//! manager in `_NET_CLIENT_LIST` on both X11 and Wayland sessions. Native Wayland windows are not visible here.
//!
//! Two things differ where no desktop window manager runs, as in a gamescope session (Game Mode):
//! - gamescope keeps no `_NET_CLIENT_LIST`; its clients are the root window's own children, and the viewable
//!   ones are listed then;
//! - such a session runs one X server for Steam and another for the games (`STEAM_GAME_DISPLAY_0`), and a user
//!   service has no `$DISPLAY` at all, so the user's other local X servers are listed after `$DISPLAY`'s.

use std::collections::BTreeMap;
use std::path::Path;

use x11rb::connection::Connection;
use x11rb::protocol::xproto::{Atom, AtomEnum, ClientMessageEvent, ConnectionExt, EventMask, MapState, Window};
use x11rb::rust_connection::RustConnection;

use super::snapshot::WindowTitles;

/// Longest title read, in 32-bit units.
const TITLE_LENGTH: u32 = 1024;

/// Where the local X servers have their sockets (`X<display number>`).
const SOCKET_DIR: &str = "/tmp/.X11-unix";

struct Session {
    connection: RustConnection,
    root: Window,
    client_list: Atom,
    net_wm_name: Atom,
    utf8_string: Atom,
    active_window: Atom,
    supported: Atom,
}

/// The first matching window is absent, or its activation request failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowActivationError {
    /// No matching title is available, including when the X server cannot be enumerated.
    NoWindow,
    /// The window manager lacks activation support, or the X request failed.
    Failed,
}

/// Titles of the top-level windows on `$DISPLAY`, then on the user's other local X servers. Reconnects on the next call after any failure; a server that cannot be reached
/// or read contributes no titles and does not stop the others.
#[derive(Default)]
pub struct X11WindowTitles {
    /// The session on `$DISPLAY`.
    session: Option<Session>,
    others: OtherServers<Session>,
}

impl X11WindowTitles {
    /// Ask the EWMH window manager to activate the first case-insensitive title match on `$DISPLAY`.
    /// Success means the request was submitted; the window manager can refuse focus.
    pub fn activate(&mut self, title: &str) -> Result<(), WindowActivationError> {
        if self.session.is_none() {
            self.session = connect(None);
        }
        let Some(windows) = self.session.as_ref().and_then(windows_of) else {
            self.session = None;
            return Err(WindowActivationError::NoWindow);
        };
        let session = self.session.as_ref().expect("read the connected window list");
        let result =
            activate_matching(windows.into_iter().map(|window| (window, session.title(window))), title, |window| {
                request_activation(session, window)
            });
        if result == Err(WindowActivationError::Failed) {
            self.session = None;
        }
        result
    }
}

fn activate_matching(
    windows: impl IntoIterator<Item = (Window, String)>,
    title: &str,
    activate: impl FnOnce(Window) -> Result<(), WindowActivationError>,
) -> Result<(), WindowActivationError> {
    let wanted = title.to_uppercase();
    let window = windows
        .into_iter()
        .find_map(|(window, title)| title.to_uppercase().contains(&wanted).then_some(window))
        .ok_or(WindowActivationError::NoWindow)?;
    activate(window)
}

fn activation_event(window: Window, active_window: Atom) -> ClientMessageEvent {
    // This application has no native X11 toplevel or X11 user-event timestamp.
    ClientMessageEvent::new(32, window, active_window, [1, x11rb::CURRENT_TIME, 0, 0, 0])
}

fn request_activation(session: &Session, window: Window) -> Result<(), WindowActivationError> {
    let request = || -> Option<()> {
        let supported = session
            .connection
            .get_property(false, session.root, session.supported, AtomEnum::ATOM, 0, u32::MAX)
            .ok()?
            .reply()
            .ok()?;
        if !supported.value32()?.any(|atom| atom == session.active_window) {
            return None;
        }
        session
            .connection
            .send_event(
                false,
                session.root,
                EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY,
                activation_event(window, session.active_window),
            )
            .ok()?
            .check()
            .ok()?;
        session.connection.flush().ok()
    };
    request().ok_or(WindowActivationError::Failed)
}

impl WindowTitles for X11WindowTitles {
    fn titles(&mut self) -> Vec<String> {
        if self.session.is_none() {
            self.session = connect(None);
        }
        let titles = self.session.as_ref().and_then(titles_of);
        if titles.is_none() {
            self.session = None;
        }
        let mut titles = titles.unwrap_or_default();
        // `$DISPLAY`'s server is only left out of the others while its own session answers.
        let preferred = self.session.as_ref().and_then(|_| local_display(std::env::var("DISPLAY").ok().as_deref()));
        let others = other_displays(preferred, local_servers(Path::new(SOCKET_DIR), own_user()));
        titles.extend(self.others.titles(&others, |display| connect(Some(&format!(":{display}")))));
        titles
    }
}

/// What the window list needs from one X server.
trait Server {
    /// The root's `_NET_CLIENT_LIST`: `Some(None)` when the property does not exist, `None` when it could not be
    /// read as a window list.
    fn client_list(&self) -> Option<Option<Vec<Window>>>;
    /// The root window's children, bottom-most first.
    fn root_children(&self) -> Option<Vec<Window>>;
    /// The window is mapped and so are its ancestors. A window that no longer exists is not viewable.
    fn viewable(&self, window: Window) -> bool;
    fn title(&self, window: Window) -> String;
}

impl Server for Session {
    fn client_list(&self) -> Option<Option<Vec<Window>>> {
        let reply = self
            .connection
            .get_property(false, self.root, self.client_list, AtomEnum::WINDOW, 0, u32::MAX)
            .ok()?
            .reply()
            .ok()?;
        if reply.type_ == x11rb::NONE {
            return Some(None);
        }
        let listed = reply.value32()?.collect();
        Some(Some(listed))
    }

    fn root_children(&self) -> Option<Vec<Window>> {
        Some(self.connection.query_tree(self.root).ok()?.reply().ok()?.children)
    }

    fn viewable(&self, window: Window) -> bool {
        self.connection
            .get_window_attributes(window)
            .ok()
            .and_then(|cookie| cookie.reply().ok())
            .is_some_and(|attributes| attributes.map_state == MapState::VIEWABLE)
    }

    fn title(&self, window: Window) -> String {
        let property = |name: Atom, kind: Atom| {
            let reply = self.connection.get_property(false, window, name, kind, 0, TITLE_LENGTH).ok()?.reply().ok()?;
            (!reply.value.is_empty()).then_some(reply.value)
        };
        if let Some(utf8) = property(self.net_wm_name, self.utf8_string) {
            return String::from_utf8_lossy(&utf8).into_owned();
        }
        property(AtomEnum::WM_NAME.into(), AtomEnum::STRING.into())
            .map(|latin1| latin1.into_iter().map(char::from).collect())
            .unwrap_or_default()
    }
}

/// The top-level windows of a server: the window manager's client list where one is kept, exactly as listed;
/// otherwise the root's viewable children (no reparenting window manager stands between the root and its clients
/// on such a server). `None` when the server could not be asked.
fn windows_of(server: &impl Server) -> Option<Vec<Window>> {
    match server.client_list()? {
        Some(listed) => Some(listed),
        None => Some(server.root_children()?.into_iter().filter(|window| server.viewable(*window)).collect()),
    }
}

fn titles_of<S: Server>(server: &S) -> Option<Vec<String>> {
    Some(windows_of(server)?.into_iter().map(|window| server.title(window)).collect())
}

/// Sessions on the user's other X servers, kept between calls, by display number.
struct OtherServers<S> {
    sessions: BTreeMap<u32, S>,
}

impl<S> Default for OtherServers<S> {
    fn default() -> Self {
        OtherServers { sessions: BTreeMap::new() }
    }
}

impl<S: Server> OtherServers<S> {
    /// The titles on `displays`, in that order. A display without a session is connected to; one that cannot be
    /// connected to or read is skipped and tried again on the next call; sessions of displays no longer named
    /// are closed.
    fn titles(&mut self, displays: &[u32], connect: impl Fn(u32) -> Option<S>) -> Vec<String> {
        self.sessions.retain(|display, _| displays.contains(display));
        let mut titles = Vec::new();
        for display in displays {
            if !self.sessions.contains_key(display) {
                if let Some(session) = connect(*display) {
                    self.sessions.insert(*display, session);
                }
            }
            match self.sessions.get(display).and_then(titles_of) {
                Some(found) => titles.extend(found),
                None => {
                    self.sessions.remove(display);
                }
            }
        }
        titles
    }
}

/// The number of a local display name (`:1`, `:0.0`, `unix:0`); `None` for a remote or malformed one.
fn local_display(display: Option<&str>) -> Option<u32> {
    let (host, rest) = display?.rsplit_once(':')?;
    if !(host.is_empty() || host == "unix") {
        return None;
    }
    rest.split('.').next()?.parse().ok()
}

/// This process's user, as the owner of its `/proc` entry.
fn own_user() -> Option<u32> {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata("/proc/self").ok().map(|metadata| metadata.uid())
}

/// Display numbers of the X servers whose socket `X<n>` in `sockets` belongs to `user`, ascending. A folder or
/// entry that cannot be read names no server.
fn local_servers(sockets: &Path, user: Option<u32>) -> Vec<u32> {
    use std::os::unix::fs::{FileTypeExt, MetadataExt};
    let (Some(user), Ok(entries)) = (user, std::fs::read_dir(sockets)) else {
        return Vec::new();
    };
    let mut servers: Vec<u32> = entries
        .flatten()
        .filter(|entry| {
            entry.metadata().is_ok_and(|metadata| metadata.file_type().is_socket() && metadata.uid() == user)
        })
        .filter_map(|entry| entry.file_name().to_str()?.strip_prefix('X')?.parse().ok())
        .collect();
    servers.sort_unstable();
    servers.dedup();
    servers
}

/// The servers listed after the preferred display's.
fn other_displays(preferred: Option<u32>, servers: Vec<u32>) -> Vec<u32> {
    servers.into_iter().filter(|display| Some(*display) != preferred).collect()
}

/// A session on `display` (`None`: `$DISPLAY`).
fn connect(display: Option<&str>) -> Option<Session> {
    let (connection, screen) = x11rb::connect(display).ok()?;
    let root = connection.setup().roots.get(screen)?.root;
    let atom = |name: &[u8]| Some(connection.intern_atom(false, name).ok()?.reply().ok()?.atom);
    let client_list = atom(b"_NET_CLIENT_LIST")?;
    let net_wm_name = atom(b"_NET_WM_NAME")?;
    let utf8_string = atom(b"UTF8_STRING")?;
    let active_window = atom(b"_NET_ACTIVE_WINDOW")?;
    let supported = atom(b"_NET_SUPPORTED")?;
    Some(Session { connection, root, client_list, net_wm_name, utf8_string, active_window, supported })
}
