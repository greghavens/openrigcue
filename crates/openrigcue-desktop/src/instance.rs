//! Cross-process activation for the Linux desktop window. The second launcher
//! exits after its request; the running instance raises its window or opens it again.

use std::sync::Arc;
const NAME: &str = "org.openrigcue.Application";
const PATH: &str = "/OpenRigCue";
const INTERFACE: &str = "org.openrigcue.Application";

pub struct Instance {
    _connection: zbus::blocking::Connection,
}
struct Application {
    activate: Arc<dyn Fn() + Send + Sync>,
    close_window: Arc<dyn Fn() + Send + Sync>,
    major: String,
}

#[zbus::interface(name = "org.openrigcue.Application")]
impl Application {
    fn activate(&self) {
        (self.activate)();
    }

    /// Version-scoped close request. Only this application's registered window
    /// can receive it.
    fn close_window(&self, major: &str) -> bool {
        if major != self.major {
            return false;
        }
        (self.close_window)();
        true
    }
}

impl Instance {
    /// Register after initial window creation. Requests before there is a window
    /// find no service rather than creating a window in a headless instance.
    pub fn register(
        activate: Arc<dyn Fn() + Send + Sync>,
        close_window: Arc<dyn Fn() + Send + Sync>,
    ) -> zbus::Result<Self> {
        let connection = zbus::blocking::connection::Builder::session()?
            .name(NAME)?
            .serve_at(PATH, Application { activate, close_window, major: env!("CARGO_PKG_VERSION_MAJOR").into() })?
            .build()?;
        Ok(Self { _connection: connection })
    }

    pub fn activate_existing() -> zbus::Result<()> {
        let connection = zbus::blocking::Connection::session()?;
        match zbus::blocking::Proxy::new(&connection, NAME, PATH, INTERFACE)?.call("Activate", &()) {
            Err(zbus::Error::MethodError(name, _, _))
                if matches!(
                    name.as_str(),
                    "org.freedesktop.DBus.Error.ServiceUnknown" | "org.freedesktop.DBus.Error.NameHasNoOwner"
                ) =>
            {
                Ok(())
            }
            result => result,
        }
    }

    /// The caller catches all lookup/close errors before service initialization.
    /// An older endpoint may lack this method.
    pub fn close_existing_major(major: &str) -> zbus::Result<bool> {
        let connection = zbus::blocking::Connection::session()?;
        zbus::blocking::Proxy::new(&connection, NAME, PATH, INTERFACE)?.call("CloseWindow", &(major,))
    }
}
