//! The mirror opener of the shm-a listeners: shm-b's [`block_reader`](super::block_reader) access with the
//! bridge's "an empty mirror is an absent section" rule.
//!
//! Every listener opens its mappings afresh on each read ([`copy_block`](super::block_reader::copy_block));
//! for held sections the bridge keeps the mirror's last frame, so reopening reads the same bytes an open
//! mapping would hold.

/// Opens the bridge mirrors under [`super::mapping::MIRROR_DIR`]. A missing mirror, or one the bridge has emptied
/// (length 0, its mark for a per-poll section that disappeared with the game), fails to open and to read with
/// `NotFound`, a failed open. The rule lives in [`MappedView`](super::mapping::MappedView), so
/// this is the opener every shared-memory listener uses.
pub use super::block_reader::BridgeMirrors as LiveMirrors;
