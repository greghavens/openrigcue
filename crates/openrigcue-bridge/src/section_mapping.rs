//! A read-only named mapping: create/open, then map the exact
//! requested read-only view. Kept separate so failure cleanup is testable with
//! owned fake handles, without creating a Windows mapping.

use std::io;

pub(crate) trait ReadOnlyApi {
    type Section;
    type View;
    fn create_read_only(&mut self, name: &str, size: usize) -> io::Result<Self::Section>;
    fn map_read(&mut self, section: &Self::Section, size: usize) -> io::Result<Self::View>;
    fn copy(&mut self, view: &Self::View) -> Vec<u8>;
}

pub(crate) struct ReadOnlyMapping<S, V> {
    // Unmap the view before closing its section handle.
    pub(crate) view: V,
    pub(crate) section: S,
}

pub(crate) fn open<A: ReadOnlyApi>(
    api: &mut A,
    name: &str,
    size: usize,
) -> io::Result<ReadOnlyMapping<A::Section, A::View>> {
    let section = api.create_read_only(name, size)?;
    let view = api.map_read(&section, size)?;
    Ok(ReadOnlyMapping { view, section })
}

pub(crate) fn copy_once<A: ReadOnlyApi>(api: &mut A, name: &str, size: usize) -> io::Result<Vec<u8>> {
    let mapping = open(api, name, size)?;
    let bytes = api.copy(&mapping.view);
    drop(mapping);
    Ok(bytes)
}
