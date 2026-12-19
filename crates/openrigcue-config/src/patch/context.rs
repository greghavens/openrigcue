//! Which Wine/Proton prefix a game's files live in.
//!
//! On Windows every game shares one user account. On Linux each Proton game has its
//! own prefix (`steamapps/compatdata/<appid>/pfx`), and non-Steam games use whatever prefix their launcher created,
//! so a module is pointed at the first candidate prefix in which the game is installed.

use super::env::{ModulePorts, PatchEnvironment, PortLookup};
use super::games::Patcher;
use super::prefix::WinePrefix;
use super::steam::SteamLibraries;

/// Everything the patch modules read, with every candidate prefix instead of one.
pub struct PatchContext<'a> {
    /// Candidate prefixes in search order, normally [`super::candidate_prefixes`]: the Proton prefixes of
    /// every Steam library, then the Wine prefixes of other launchers.
    pub prefixes: &'a [WinePrefix],
    pub steam: Option<&'a SteamLibraries>,
    /// The templates and plugin files.
    pub library: &'a super::library::Library,
    pub ports: &'a dyn PortLookup,
    pub loaded_ports: &'a ModulePorts,
}

impl<'a> PatchContext<'a> {
    fn environment(&self, prefix: Option<&'a WinePrefix>) -> PatchEnvironment<'a> {
        PatchEnvironment {
            prefix,
            steam: self.steam,
            library: self.library,
            ports: self.ports,
            loaded_ports: self.loaded_ports,
        }
    }

    /// The environment a module runs in: the first prefix in which [`Patcher::installed`] holds, or no prefix
    /// when the game is installed in none (its `installed()` and `patched()` are then false, its `patch()` fails).
    /// A module that finds its game through Steam ([`Patcher::locates_through_steam`]) always runs in the first
    /// prefix, whose `C:` drive is the fallback drive root.
    pub fn environment_for(&self, patcher: &Patcher) -> PatchEnvironment<'a> {
        if patcher.locates_through_steam() {
            return self.environment(self.prefixes.first());
        }
        let prefix = self.prefixes.iter().find(|prefix| patcher.installed(&self.environment(Some(prefix))));
        self.environment(prefix)
    }
}
