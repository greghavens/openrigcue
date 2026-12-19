//! Server start policy: the listening address, and the legacy certificate-pair check.
//! TLS with that certificate pair is not supported, so a start that finds the pair fails before serving.

use std::path::Path;

pub(crate) fn local_address(port: u16) -> std::net::SocketAddr {
    std::net::SocketAddr::from((std::net::Ipv4Addr::LOCALHOST, port))
}

pub(crate) fn imported_native_address(
    port: &openrigcue_model::native_value::LegacyValue,
) -> std::io::Result<std::net::SocketAddr> {
    let port = port
        .integer()
        .and_then(|port| u16::try_from(port).ok())
        .ok_or_else(|| std::io::Error::other("OverflowError: bind(): port must be 0-65535."))?;
    Ok(local_address(port))
}

pub(super) fn imported_native_policy(
    port: &openrigcue_model::native_value::LegacyValue,
    exists: impl FnMut(&Path) -> bool,
) -> std::io::Result<(std::net::SocketAddr, bool)> {
    let legacy_ssl = legacy_ssl_requested(exists);
    Ok((imported_native_address(port)?, legacy_ssl))
}

const CERTIFICATE: &str = "/home/srsusr/srs.local+4.pem";
const PRIVATE_KEY: &str = "/home/srsusr/srs.local+4-key.pem";

pub(super) fn legacy_ssl_requested(mut exists: impl FnMut(&Path) -> bool) -> bool {
    exists(Path::new(CERTIFICATE)) && exists(Path::new(PRIVATE_KEY))
}

pub(super) fn after_bind(legacy_ssl: bool) -> std::io::Result<()> {
    if legacy_ssl {
        Err(std::io::Error::other("AttributeError: module 'ssl' has no attribute 'wrap_socket'"))
    } else {
        Ok(())
    }
}
