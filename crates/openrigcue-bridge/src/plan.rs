//! What one bridge run mirrors and relays, derived from the catalog.
//!
//! The bridge creates and holds no section on its own: which sections exist because the application
//! made them (kept or dropped by its listeners) is decided by OpenRigCue, which runs
//! the listeners and their game detection, and sent over the control connection ([`crate::control`]).

use crate::catalog::{self, ExportSpec, ListenerSpec, PipeSpec};

/// A section to mirror into a Linux file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MirrorTarget {
    pub name: String,
    /// View sizes to try, largest first. Several listeners can read the same name with different structure
    /// sizes (`$pcars2$`, `$rFactorShared$`); the largest view the section allows is mirrored.
    pub sizes: Vec<usize>,
    pub ready_event: Option<&'static str>,
}

impl MirrorTarget {
    /// A target for a single view size.
    pub fn sized(name: &str, size: usize) -> MirrorTarget {
        MirrorTarget { name: name.to_owned(), sizes: vec![size], ready_event: None }
    }

    /// Adds a view size, keeping the sizes largest first.
    pub fn add_size(&mut self, size: usize) {
        if !self.sizes.contains(&size) {
            self.sizes.push(size);
            self.sizes.sort_unstable_by(|a, b| b.cmp(a));
        }
    }
}

/// Everything one run does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    pub mirrors: Vec<MirrorTarget>,
    pub pipes: Vec<PipeSpec>,
    pub exports: Vec<ExportSpec>,
}

impl Plan {
    /// The plan of every run: every section any listener reads is watched (a listener reads whatever section
    /// exists), both always-served pipes are served and both exports published.
    pub fn watch_all() -> Plan {
        Plan {
            mirrors: merge_sections(catalog::LISTENERS),
            pipes: catalog::IMPORT_TIME_PIPES.to_vec(),
            exports: catalog::EXPORTS.to_vec(),
        }
    }
}

/// Names of every section any listener reads, in catalog order.
pub fn every_section_name() -> Vec<&'static str> {
    let mut names: Vec<&'static str> = Vec::new();
    for spec in catalog::LISTENERS.iter().flat_map(|l| l.sections) {
        if !names.contains(&spec.name) {
            names.push(spec.name);
        }
    }
    names
}

/// One target per distinct name, in catalog order, collecting every size it is read with.
fn merge_sections(listeners: &[ListenerSpec]) -> Vec<MirrorTarget> {
    let mut targets: Vec<MirrorTarget> = Vec::new();
    for spec in listeners.iter().flat_map(|l| l.sections) {
        match targets.iter_mut().find(|t| t.name == spec.name) {
            Some(target) => {
                target.add_size(spec.size);
                target.ready_event = target.ready_event.or(spec.ready_event);
            }
            None => targets.push(MirrorTarget {
                name: spec.name.to_owned(),
                sizes: vec![spec.size],
                ready_event: spec.ready_event,
            }),
        }
    }
    targets
}
