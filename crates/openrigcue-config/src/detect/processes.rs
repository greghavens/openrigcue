//! Running process names from `/proc`.

use std::collections::HashMap;
use std::fs;
use std::path::Path;

/// Name recorded for a process whose executable name is not valid UTF-8.
const UNDECODABLE_NAME: &str = "-1";

/// Executable base name → pid of every readable process.
///
/// The name is the base name of `argv[0]` from `/proc/<pid>/cmdline`, which for a Wine or Proton process is its
/// Windows executable path (`C:\…\Game.exe`), split at both `/` and `\`. Processes with an empty command line
/// (kernel threads, zombies) use `/proc/<pid>/comm`. When several processes share a name the highest pid wins.
pub fn running_processes(proc_root: &Path) -> HashMap<String, u32> {
    let Ok(entries) = fs::read_dir(proc_root) else {
        return HashMap::new();
    };
    let mut pids: Vec<u32> = entries.flatten().filter_map(|entry| entry.file_name().to_str()?.parse().ok()).collect();
    pids.sort_unstable();
    pids.into_iter().filter_map(|pid| Some((process_name(&proc_root.join(pid.to_string()))?, pid))).collect()
}

fn process_name(process_dir: &Path) -> Option<String> {
    let cmdline = fs::read(process_dir.join("cmdline")).ok()?;
    let program = cmdline.split(|byte| *byte == 0).next().unwrap_or_default();
    let raw = if program.is_empty() {
        let comm = fs::read(process_dir.join("comm")).ok()?;
        comm.strip_suffix(b"\n").map(<[u8]>::to_vec).unwrap_or(comm)
    } else {
        program.to_vec()
    };
    let base = raw.rsplit(|byte| *byte == b'/' || *byte == b'\\').next().unwrap_or_default();
    Some(String::from_utf8(base.to_vec()).unwrap_or_else(|_| UNDECODABLE_NAME.to_owned()))
}
