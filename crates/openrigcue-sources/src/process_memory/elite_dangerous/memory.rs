//! Reading the game's memory. On Linux the Proton process is found through `/proc/*/cmdline`, its module base through
//! `/proc/<pid>/maps` and its memory through `/proc/<pid>/mem`.

use std::fs::{self, File};
use std::io;
use std::os::unix::fs::FileExt;

/// Access to the game process.
pub trait ProcessAccess: Send {
    /// The process whose executable base name is `exe_name` (the dispatcher's process table) and the path of its
    /// image.
    fn find_process(&mut self, exe_name: &str) -> Option<(u32, String)>;
    /// Image of an already selected PID; failure is an empty image.
    /// Cached-PID adapters override this; older numeric adapters need not.
    fn image_path(&mut self, _pid: u32) -> Option<String> {
        None
    }
    /// Opens the process for reading.
    fn open(&mut self, pid: u32) -> io::Result<()>;
    /// Releases the process.
    fn close(&mut self);
    /// Base address of the loaded module whose path contains `module_name`.
    fn module_base(&mut self, module_name: &str) -> io::Result<Option<u64>>;
    /// Reads process memory into a zeroed buffer: whatever cannot be read stays zero.
    fn read(&mut self, address: u64, buffer: &mut [u8]);
    /// Whether a read was refused for lack of permission since the last call.
    fn take_refused(&mut self) -> bool {
        false
    }
}

/// The game error text of a memory read the system refused for lack of permission (for example the Yama
/// `kernel.yama.ptrace_scope` restriction on reading another program's memory).
pub const READ_REFUSED: &str = "reading the game's memory was refused: permission denied";

/// The `/proc` implementation.
#[derive(Default)]
pub struct ProcFs {
    open: Option<(u32, File)>,
    /// A read failed for lack of permission since the last [`ProcessAccess::take_refused`].
    refused: bool,
}

impl ProcFs {
    /// The executable named by a Wine/Proton command line: the base name of `argv[0]`, Windows or Unix
    /// separators.
    fn image_of(cmdline: &[u8]) -> Option<String> {
        let argv0 = cmdline.split(|&b| b == 0).next().filter(|a| !a.is_empty())?;
        Some(String::from_utf8_lossy(argv0).into_owned())
    }
}

/// Base name of a path written with `\` or `/`.
pub(crate) fn base_name(path: &str) -> &str {
    path.rsplit(['\\', '/']).next().unwrap_or(path)
}

/// One `/proc/<pid>/maps` line: start, end, permissions, file offset and path.
struct MapsLine<'a> {
    start: u64,
    end: u64,
    perms: &'a str,
    offset: u64,
    path: &'a str,
}

fn parse_maps_line(line: &str) -> Option<MapsLine<'_>> {
    let mut fields = line.splitn(6, ' ');
    let (start, end) = fields.next()?.split_once('-')?;
    let perms = fields.next()?;
    let offset = u64::from_str_radix(fields.next()?, 16).ok()?;
    let path = fields.nth(2).unwrap_or("").trim_start();
    Some(MapsLine {
        start: u64::from_str_radix(start, 16).ok()?,
        end: u64::from_str_radix(end, 16).ok()?,
        perms,
        offset,
        path,
    })
}

/// Base address of the loaded module whose path contains `module_name`: the header mapping (file offset 0) that the
/// image's executable code directly follows. Wine can also map the whole file as data, which is not the loaded
/// image; without a header followed by code, the lowest start among the module's lines is taken.
pub(crate) fn module_base_in_maps(maps: &str, module_name: &str) -> Option<u64> {
    let lines: Vec<MapsLine> = maps.lines().filter_map(parse_maps_line).collect();
    let is_module = |line: &MapsLine| line.path.contains(module_name);
    let loaded = lines.windows(2).find_map(|pair| {
        let (header, next) = (&pair[0], &pair[1]);
        (is_module(header) && header.offset == 0 && next.start == header.end && next.perms.contains('x'))
            .then_some(header.start)
    });
    loaded.or_else(|| lines.iter().filter(|line| is_module(line)).map(|line| line.start).min())
}

impl ProcessAccess for ProcFs {
    fn find_process(&mut self, exe_name: &str) -> Option<(u32, String)> {
        let entries = fs::read_dir("/proc").ok()?;
        let mut found: Option<(u32, String)> = None;
        for entry in entries.flatten() {
            let Some(pid) = entry.file_name().to_str().and_then(|n| n.parse::<u32>().ok()) else { continue };
            let Some(image) = fs::read(entry.path().join("cmdline")).ok().and_then(|c| Self::image_of(&c)) else {
                continue;
            };
            // The process table is keyed by base name; with several matches the last one listed wins.
            if base_name(&image) == exe_name && found.as_ref().is_none_or(|(best, _)| pid > *best) {
                found = Some((pid, image));
            }
        }
        found
    }

    fn image_path(&mut self, pid: u32) -> Option<String> {
        fs::read(format!("/proc/{pid}/cmdline")).ok().and_then(|bytes| Self::image_of(&bytes))
    }

    fn open(&mut self, pid: u32) -> io::Result<()> {
        let file = File::open(format!("/proc/{pid}/mem"))?;
        self.open = Some((pid, file));
        Ok(())
    }

    fn close(&mut self) {
        self.open = None;
    }

    fn module_base(&mut self, module_name: &str) -> io::Result<Option<u64>> {
        let pid = self.open.as_ref().map(|(pid, _)| *pid).ok_or(io::ErrorKind::NotConnected)?;
        let maps = fs::read_to_string(format!("/proc/{pid}/maps"))?;
        Ok(module_base_in_maps(&maps, module_name))
    }

    fn read(&mut self, address: u64, buffer: &mut [u8]) {
        let Some((_, file)) = &self.open else { return };
        let mut done = 0;
        while done < buffer.len() {
            match file.read_at(&mut buffer[done..], address.wrapping_add(done as u64)) {
                Ok(0) => break,
                Err(error) => {
                    if error.kind() == io::ErrorKind::PermissionDenied {
                        self.refused = true;
                    }
                    break;
                }
                Ok(n) => done += n,
            }
        }
    }

    fn take_refused(&mut self) -> bool {
        std::mem::take(&mut self.refused)
    }
}

#[cfg(test)]
mod tests {
    use super::module_base_in_maps;

    /// Elite Dangerous Odyssey under Proton: Wine maps the whole exe as data at a lower address than the loaded image.
    #[test]
    fn the_base_is_the_loaded_image_not_a_lower_data_copy_of_the_file() {
        const EXE: &str = "/games/Elite Dangerous/Products/elite-dangerous-odyssey-64/EliteDangerous64.exe";
        let maps = format!(
            "6d2f2000-6d3f0000 rw-p 00000000 00:00 0 \n\
             6d3f0000-73771000 rw-p 00000000 00:26 532823729                          {EXE}\n\
             73780000-73782000 ---p 00000000 00:00 0 \n\
             140000000-140001000 r--p 00000000 00:26 532823729                        {EXE}\n\
             140001000-144e64000 r-xp 00000000 00:00 0 \n\
             144e64000-145f2b000 r--p 00000000 00:00 0 \n\
             14640d000-146421000 r--p 062b3000 00:26 532823729                        {EXE}\n"
        );
        assert_eq!(module_base_in_maps(&maps, "EliteDangerous64.exe"), Some(0x1_4000_0000));
    }
}
