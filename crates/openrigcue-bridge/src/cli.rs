//! Command line of `openrigcue-bridge.exe`.

use clap::Parser;

/// Mirrors the prefix's named shared memory into /dev/shm/openrigcue and relays the named pipes to openrigcue.
/// Runs inside the game's Wine/Proton prefix.
#[derive(Debug, Parser, PartialEq, Eq)]
#[command(name = "openrigcue-bridge", version)]
pub struct Options {
    /// Program to start, normally the game; the bridge exits when it and everything it started have exited.
    /// Without a program the bridge runs until interrupted.
    #[arg(last = true)]
    pub command: Vec<String>,
}
