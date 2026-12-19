//! Serial port enumeration from `/dev` and sysfs, without libudev. Nothing here opens a device.

use std::fs;
use std::path::{Path, PathBuf};

use crate::discovery::{ListPortInfo, PortInfo, UsbIdentity};

mod realpath;
use realpath::realpath;

/// Device-name prefixes of serial ports, in listing order.
const DEVICE_PREFIXES: [&str; 7] = ["ttyS", "ttyUSB", "ttyXRUSB", "ttyACM", "ttyAMA", "rfcomm", "ttyAP"];

/// Where the port listing looks; replaced in tests.
pub struct Roots {
    pub dev: PathBuf,
    pub sys_class_tty: PathBuf,
    pub by_id: PathBuf,
}

impl Default for Roots {
    fn default() -> Self {
        Roots {
            dev: PathBuf::from("/dev"),
            sys_class_tty: PathBuf::from("/sys/class/tty"),
            by_id: PathBuf::from("/dev/serial/by-id"),
        }
    }
}

fn stable_alias(by_id: &Path, dev: &Path) -> Option<String> {
    let target = fs::canonicalize(dev).ok()?;
    fs::read_dir(by_id)
        .ok()?
        .flatten()
        .find(|entry| fs::canonicalize(entry.path()).ok().as_deref() == Some(target.as_path()))
        .map(|entry| entry.path().to_string_lossy().into_owned())
}

/// The device nodes matching the seven prefixes, before their sysfs entries are read.
fn port_paths(roots: &Roots) -> Vec<PathBuf> {
    DEVICE_PREFIXES
        .iter()
        .flat_map(|prefix| {
            fs::read_dir(&roots.dev)
                .into_iter()
                .flatten()
                .flatten()
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .filter(move |name| name.starts_with(prefix))
                .map(|name| roots.dev.join(name))
        })
        .collect()
}

/// Best-effort summary for diagnostic callers; scan paths use the checked result.
pub fn list_ports_in(roots: &Roots) -> Vec<PortInfo> {
    ports_with_details_in(roots).unwrap_or_default().into_iter().map(|(port, _)| port).collect()
}

pub fn list_ports() -> Vec<PortInfo> {
    list_ports_in(&Roots::default())
}

/// The first line of the file, stripped; `None` when it cannot be read.
fn read_line(path: &Path) -> std::io::Result<Option<String>> {
    let Ok(bytes) = fs::read(path) else { return Ok(None) };
    let text = String::from_utf8(bytes).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    let first = text.split(['\n', '\r']).next().unwrap_or("");
    Ok(Some(openrigcue_model::python_numeric::python_strip(first).to_owned()))
}

fn usb_id(text: Option<String>) -> std::io::Result<u16> {
    let invalid = |message| std::io::Error::new(std::io::ErrorKind::InvalidData, message);
    let text = text.ok_or_else(|| invalid("int() can't convert non-string with explicit base".to_owned()))?;
    let normalized = openrigcue_model::python_numeric::decimal_ascii(&text);
    let body = normalized.strip_prefix('+').unwrap_or(&normalized);
    let digits = body.strip_prefix("0x").or_else(|| body.strip_prefix("0X"));
    let body = digits.map(|s| s.strip_prefix('_').unwrap_or(s)).unwrap_or(body);
    if body.is_empty() || body.starts_with('_') || body.ends_with('_') || body.contains("__") {
        return Err(invalid(format!(
            "invalid literal for int() with base 16: {}",
            crate::motion::python::str_repr(&text)
        )));
    }
    u16::from_str_radix(&body.replace('_', ""), 16).map_err(|_| {
        invalid(format!("invalid literal for int() with base 16: {}", crate::motion::python::str_repr(&text)))
    })
}

/// The last component of a path, empty when there is none.
fn basename(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// One entry of the port listing: the device path and subsystem
/// from `/sys/class/tty/<name>/device`, the USB fields from the interface and device directories above it, then
/// `description` and `hwid` per subsystem.
fn try_sysfs_entry(roots: &Roots, device: &str) -> std::io::Result<(ListPortInfo, Option<String>)> {
    let name = basename(Path::new(device));
    let mut info = ListPortInfo::new(device, &name);
    let link_target = if fs::symlink_metadata(device).is_ok_and(|metadata| metadata.file_type().is_symlink()) {
        Some(realpath(Path::new(device))?.to_string_lossy().into_owned())
    } else {
        None
    };
    if let Some(target) = &link_target {
        info.hwid = Some(format!("LINK={target}"));
    }
    let link = roots.sys_class_tty.join(&name).join("device");
    let device_path = if link.exists() { Some(realpath(&link)?) } else { None };
    let subsystem = device_path.as_deref().map(|d| realpath(&d.join("subsystem"))).transpose()?.map(|s| basename(&s));
    let interface_path = match (subsystem.as_deref(), device_path.as_deref()) {
        (Some("usb-serial"), Some(d)) => d.parent().map(Path::to_path_buf),
        (Some("usb"), Some(d)) => Some(d.to_path_buf()),
        _ => None,
    };
    if let Some(interface_path) = &interface_path {
        if let Some(usb_device_path) = interface_path.parent() {
            let interfaces = read_line(&usb_device_path.join("bNumInterfaces"))?.ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "int() argument must be a string, a bytes-like object or a real number, not 'NoneType'",
                )
            })?;
            // Text that is not a number is tolerated for this field; a missing file is an error.
            let multiple_interfaces = openrigcue_model::python_numeric::integer_text(&interfaces)
                .filter(|text| !text.starts_with('-') && text.trim_start_matches('+').len() <= 4300)
                .map(|text| {
                    let digits = text.strip_prefix('+').unwrap_or(&text).trim_start_matches('0');
                    digits.len() > 1 || digits.as_bytes().first().is_some_and(|digit| *digit > b'1')
                })
                .unwrap_or(false);
            info.vid = Some(usb_id(read_line(&usb_device_path.join("idVendor"))?)?);
            info.pid = Some(usb_id(read_line(&usb_device_path.join("idProduct"))?)?);
            info.serial_number = read_line(&usb_device_path.join("serial"))?;
            info.location =
                Some(if multiple_interfaces { basename(interface_path) } else { basename(usb_device_path) });
            info.manufacturer = read_line(&usb_device_path.join("manufacturer"))?;
            info.product = read_line(&usb_device_path.join("product"))?;
            info.interface = read_line(&interface_path.join("interface"))?;
        }
    }
    match (subsystem.as_deref(), device_path.as_deref()) {
        (Some("usb" | "usb-serial"), _) => info.apply_usb_info(),
        (Some("pnp"), Some(d)) => {
            info.description = name.clone();
            info.hwid = read_line(&d.join("id"))?;
        }
        (Some("amba"), Some(d)) => {
            info.description = name.clone();
            info.hwid = Some(basename(d));
        }
        _ => {}
    }
    if let Some(target) = link_target {
        info.hwid
            .as_mut()
            .ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "unsupported operand type(s) for +=: 'NoneType' and 'str'",
                )
            })?
            .push_str(&format!(" LINK={target}"));
    }
    Ok((info, subsystem))
}

fn try_sysfs_port(roots: &Roots, device: &str) -> std::io::Result<ListPortInfo> {
    try_sysfs_entry(roots, device).map(|(details, _)| details)
}

/// The port listing as [`ListPortInfo`] entries, in the order of [`list_ports_in`].
pub fn comports_in(roots: &Roots) -> std::io::Result<Vec<ListPortInfo>> {
    ports_with_details_in(roots).map(|ports| ports.into_iter().map(|(_, details)| details).collect())
}

/// [`comports_in`] on the real system.
pub fn comports() -> Vec<ListPortInfo> {
    try_comports().unwrap_or_default()
}

pub fn try_comports() -> std::io::Result<Vec<ListPortInfo>> {
    comports_in(&Roots::default())
}

/// A scan's port nodes and metadata from the same enumeration, for motion hosts.
pub fn ports_with_details() -> std::io::Result<Vec<(PortInfo, ListPortInfo)>> {
    ports_with_details_in(&Roots::default())
}

fn ports_with_details_in(roots: &Roots) -> std::io::Result<Vec<(PortInfo, ListPortInfo)>> {
    let mut ports = Vec::new();
    for device in port_paths(roots) {
        let path = device.to_string_lossy().into_owned();
        let (details, subsystem) = try_sysfs_entry(roots, &path)?;
        if subsystem.as_deref() == Some("platform") {
            continue;
        }
        let usb = details.vid.zip(details.pid).map(|(vendor_id, product_id)| UsbIdentity {
            vendor_id,
            product_id,
            serial_number: details.serial_number.clone(),
            manufacturer: details.manufacturer.clone(),
            product: details.product.clone(),
        });
        ports.push((PortInfo { path, stable_path: stable_alias(&roots.by_id, &device), usb }, details));
    }
    Ok(ports)
}

/// Best-effort details for callers outside checked scan boundaries.
pub fn port_details(device: &str) -> ListPortInfo {
    try_sysfs_port(&Roots::default(), device)
        .unwrap_or_else(|_| ListPortInfo::new(device, &basename(Path::new(device))))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("openrigcue-ports-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Builds a fake `/dev` + `/sys` tree: a USB adapter, a real UART, a placeholder platform UART,
    /// a node without sysfs device, and an unrelated tty.
    fn fake_tree(root: &Path) -> Roots {
        let dev = root.join("dev");
        let tty = root.join("sys/class/tty");
        let bus = root.join("sys/bus");
        let usb_dev = root.join("sys/devices/usb1/1-1");
        for d in [&dev, &tty, &bus.join("usb-serial"), &bus.join("pnp"), &bus.join("platform")] {
            fs::create_dir_all(d).unwrap();
        }
        let usb_if = usb_dev.join("1-1:1.0/ttyUSB0");
        fs::create_dir_all(&usb_if).unwrap();
        fs::write(usb_dev.join("idVendor"), "1a86\n").unwrap();
        fs::write(usb_dev.join("idProduct"), "7523\n").unwrap();
        fs::write(usb_dev.join("bNumInterfaces"), "1\n").unwrap();
        fs::write(usb_dev.join("product"), "USB Serial\n").unwrap();
        symlink(bus.join("usb-serial"), usb_if.join("subsystem")).unwrap();
        let uart = root.join("sys/devices/pnp0/00:01");
        fs::create_dir_all(&uart).unwrap();
        symlink(bus.join("pnp"), uart.join("subsystem")).unwrap();
        let placeholder = root.join("sys/devices/platform/serial8250");
        fs::create_dir_all(&placeholder).unwrap();
        symlink(bus.join("platform"), placeholder.join("subsystem")).unwrap();
        for (name, device) in [
            ("ttyUSB0", Some(&usb_if)),
            ("ttyS0", Some(&uart)),
            ("ttyS1", Some(&placeholder)),
            ("rfcomm0", None),
            ("tty1", None),
        ] {
            fs::write(dev.join(name), "").unwrap();
            fs::create_dir_all(tty.join(name)).unwrap();
            if let Some(d) = device {
                symlink(d, tty.join(name).join("device")).unwrap();
            }
        }
        Roots { dev, sys_class_tty: tty, by_id: root.join("dev/serial/by-id") }
    }

    /// The port listing: name prefixes, `subsystem != "platform"` filter.
    #[test]
    fn lists_ports_like_pyserial_comports() {
        let root = scratch("list");
        let ports = list_ports_in(&fake_tree(&root));
        let names: Vec<String> =
            ports.iter().map(|p| Path::new(&p.path).file_name().unwrap().to_string_lossy().into_owned()).collect();
        assert_eq!(names, ["ttyS0", "ttyUSB0", "rfcomm0"]);
        let usb = ports[1].usb.as_ref().unwrap();
        assert_eq!((usb.vendor_id, usb.product_id), (0x1a86, 0x7523));
        assert!(ports[0].usb.is_none() && ports[2].usb.is_none());
        let _ = fs::remove_dir_all(&root);
    }
}
