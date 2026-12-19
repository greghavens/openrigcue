//! Where mirrors and relay sockets live, on the Linux side and as seen from inside Wine.

use std::path::{Path, PathBuf};

/// Linux directory that holds the mirrors; identical to `openrigcue_sources::shared_memory::mapping::MIRROR_DIR`.
pub const MIRROR_DIR: &str = "/dev/shm/openrigcue";

/// File name of the mirror of a Windows section name: `\` and `/` become `_`.
pub fn mirror_file_name(windows_name: &str) -> String {
    windows_name.chars().map(|c| if c == '\\' || c == '/' { '_' } else { c }).collect()
}

/// A Linux absolute path as Wine sees it through its `Z:` drive (`Z:\` is `/`).
pub fn wine_path(unix_path: &str) -> String {
    format!("Z:{}", unix_path.replace('/', "\\"))
}

/// A program path given on the bridge's command line as Windows understands it: Proton hands the game over as
/// a Linux absolute path, which Wine resolves only through `Z:`.
pub fn program_path(arg: &str) -> String {
    if arg.starts_with('/') {
        wine_path(arg)
    } else {
        arg.to_owned()
    }
}

/// Linux path of the Unix socket that receives the relay of pipe `name`: `$XDG_RUNTIME_DIR/openrigcue/pipe-<name>`.
pub fn relay_socket_path(runtime_dir: &Path, pipe_name: &str) -> PathBuf {
    runtime_dir.join("openrigcue").join(format!("pipe-{pipe_name}"))
}
