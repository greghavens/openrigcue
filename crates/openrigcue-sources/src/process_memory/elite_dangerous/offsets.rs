//! The pointer chains of the community "Elite Dangerous Horizons & Odyssey plugin – XML edition" offsets file:
//! reading the archive, parsing the XML and mapping its element names to forces.

use std::io::{Cursor, Read};

use crate::process_memory::python::int_from_str;

/// The game builds the offsets file distinguishes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EdBuild {
    Horizons,
    Odyssey,
}

/// The forces read from the game.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Force {
    Speed,
    Sway,
    Heave,
    Surge,
    Pitch,
    Roll,
    Yaw,
    SrvSpeed,
    SrvRoll,
    SrvPitch,
    SrvSurge,
    SrvSway,
    SrvYaw,
    SrvHeave,
}

impl Force {
    /// XML element name → force.
    fn from_tag(tag: &str) -> Option<Force> {
        Some(match tag {
            "Speed" => Force::Speed,
            "Sway" => Force::Sway,
            "Heave" => Force::Heave,
            "Surge" => Force::Surge,
            "Pitch" => Force::Pitch,
            "Roll" => Force::Roll,
            "Yaw" => Force::Yaw,
            "SRV_Speed" => Force::SrvSpeed,
            "SRV_Roll" => Force::SrvRoll,
            "SRV_Pitch" => Force::SrvPitch,
            "SRV_Surge" => Force::SrvSurge,
            "SRV_Sway" => Force::SrvSway,
            "SRV_Yaw" => Force::SrvYaw,
            "SRV_Heave" => Force::SrvHeave,
            _ => return None,
        })
    }
}

/// One force and its pointer chain (offsets from the module base).
pub type ForceChain = (Force, Vec<u64>);

/// Pointer chain of every force, per build, in file order. Empty when nothing is loaded.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Offsets {
    builds: Vec<(EdBuild, Vec<ForceChain>)>,
}

impl Offsets {
    pub fn is_empty(&self) -> bool {
        self.builds.is_empty()
    }

    pub(super) fn apply(&mut self, change: OffsetChange) {
        match change {
            OffsetChange::Reset => self.builds.clear(),
            OffsetChange::Build(build, chains) => match self.builds.iter_mut().find(|(key, _)| *key == build) {
                Some(entry) => entry.1 = chains,
                None => self.builds.push((build, chains)),
            },
        }
    }

    pub(super) fn chain(&self, build: EdBuild, force: Force) -> Option<&[u64]> {
        self.chains(build)?.iter().find(|(key, _)| *key == force).map(|(_, chain)| chain.as_slice())
    }

    /// The chains of `build`; `None` when the file had no such section list (the caller treats that as an error).
    pub fn chains(&self, build: EdBuild) -> Option<&[ForceChain]> {
        self.builds.iter().find(|(b, _)| *b == build).map(|(_, chains)| chains.as_slice())
    }
}

/// Loads the pointer chains: for `Horizons` then `Odyssey`, every child element of every such section of the
/// root gives `Offsets` chain entries `Offset_0 .. Offset_{n-1}` (hexadecimal). Any unexpected content
/// (unknown element, missing or malformed attribute) makes the whole result empty.
pub fn parse_offsets_xml(xml: &str) -> Offsets {
    parse_offsets_xml_with(xml, |_| {})
}

#[derive(Debug, Clone)]
pub(super) enum OffsetChange {
    Build(EdBuild, Vec<ForceChain>),
    Reset,
}

pub(super) fn parse_offsets_xml_with(xml: &str, mut publish: impl FnMut(OffsetChange)) -> Offsets {
    let Ok(document) = roxmltree::Document::parse(xml) else {
        crate::printed::line("failed to load ed offsets");
        publish(OffsetChange::Reset);
        return Offsets::default();
    };
    let root = document.root_element();
    let mut builds = Vec::new();
    for (tag, build) in [("Horizons", EdBuild::Horizons), ("Odyssey", EdBuild::Odyssey)] {
        let mut chains: Vec<ForceChain> = Vec::new();
        for section in root.children().filter(|n| n.is_element() && element_tag(n) == tag) {
            for child in section.children().filter(roxmltree::Node::is_element) {
                let Some((force, chain)) = parse_force(&child) else {
                    crate::printed::line("failed to load ed offsets");
                    publish(OffsetChange::Reset);
                    return Offsets::default();
                };
                match chains.iter_mut().find(|(f, _)| *f == force) {
                    Some(entry) => entry.1 = chain,
                    None => chains.push((force, chain)),
                }
            }
        }
        // One publication per build, once its sections are read into the local chain list;
        // a reader may see the first build without the second.
        publish(OffsetChange::Build(build, chains.clone()));
        builds.push((build, chains));
    }
    Offsets { builds }
}

/// The element's tag, written `{namespace}name` for namespaced elements.
fn element_tag(node: &roxmltree::Node) -> String {
    match node.tag_name().namespace() {
        Some(ns) => format!("{{{ns}}}{}", node.tag_name().name()),
        None => node.tag_name().name().to_owned(),
    }
}

fn parse_force(element: &roxmltree::Node) -> Option<(Force, Vec<u64>)> {
    let count = int_from_str(element.attribute("Offsets")?)?;
    let chain = (0..count.max(0))
        .map(|i| element.attribute(format!("Offset_{i}").as_str()).and_then(hex_offset))
        .collect::<Option<Vec<u64>>>()?;
    let force = Force::from_tag(&element_tag(element))?;
    Some((force, chain))
}

/// A hexadecimal offset: keep the low 64 bits used for pointer arithmetic. Hex input has no
/// digit limit; Unicode decimal digits and trailing numeric whitespace are accepted.
fn hex_offset(text: &str) -> Option<u64> {
    let normalized = openrigcue_model::python_numeric::decimal_ascii(text);
    // The separators 0x1c..0x1f are not accepted as whitespace here.
    let body = normalized.trim_end_matches(char::is_whitespace);
    let body = body.strip_prefix('_').unwrap_or(body);
    let mut value = 0_u64;
    let mut previous_digit = false;
    for c in body.chars() {
        if c == '_' && previous_digit {
            previous_digit = false;
        } else {
            let digit = c.to_digit(16)?;
            value = value.wrapping_mul(16).wrapping_add(u64::from(digit));
            previous_digit = true;
        }
    }
    previous_digit.then_some(value)
}

/// Why the downloaded archive could not be read.
#[derive(Debug, thiserror::Error)]
pub enum ArchiveError {
    #[error("offsets archive unreadable: {0}")]
    Zip(#[from] zip::result::ZipError),
    #[error("offsets archive member unreadable: {0}")]
    Io(#[from] std::io::Error),
    #[error("offsets XML is neither UTF-8 nor UTF-16")]
    Encoding,
    /// The XML is not well-formed; this is reported before any semantic check of its content.
    #[error("offsets XML unreadable: {0}")]
    Xml(#[from] roxmltree::Error),
}

/// Reads the archive: the first member (archive order) whose name ends with `.xml`, as text. `Ok(None)`
/// when there is none.
pub fn xml_from_archive(archive: &[u8]) -> Result<Option<String>, ArchiveError> {
    let mut zip = zip::ZipArchive::new(Cursor::new(archive))?;
    for index in 0..zip.len() {
        let mut member = zip.by_index(index)?;
        if !member.name().ends_with(".xml") {
            continue;
        }
        let mut bytes = Vec::new();
        member.read_to_end(&mut bytes)?;
        let xml = decode_xml(&bytes).ok_or(ArchiveError::Encoding)?;
        // The XML is parsed here. Syntax errors
        // are returned from here; pointer/attribute conversion errors are handled when the chains are loaded.
        roxmltree::Document::parse(&xml)?;
        return Ok(Some(xml));
    }
    Ok(None)
}

/// XML bytes as text: UTF-8 (optionally with BOM) or UTF-16 with BOM.
fn decode_xml(bytes: &[u8]) -> Option<String> {
    let utf16 = |body: &[u8], big_endian: bool| {
        let units = body.as_chunks::<2>().0.iter().map(|c| {
            if big_endian {
                u16::from_be_bytes([c[0], c[1]])
            } else {
                u16::from_le_bytes([c[0], c[1]])
            }
        });
        char::decode_utf16(units).collect::<Result<String, _>>().ok()
    };
    match bytes {
        [0xEF, 0xBB, 0xBF, rest @ ..] => String::from_utf8(rest.to_vec()).ok(),
        [0xFF, 0xFE, rest @ ..] => utf16(rest, false),
        [0xFE, 0xFF, rest @ ..] => utf16(rest, true),
        _ => String::from_utf8(bytes.to_vec()).ok(),
    }
}

/// Every `attachments/elitedangerous64_offsets-zip.<number>/` link of a page (ASCII digits).
pub fn attachment_links(page: &str) -> Vec<&str> {
    const PREFIX: &str = "attachments/elitedangerous64_offsets-zip.";
    let mut links = Vec::new();
    let mut from = 0;
    while let Some(found) = page[from..].find(PREFIX) {
        let start = from + found;
        let digits_start = start + PREFIX.len();
        let digits = page[digits_start..].bytes().take_while(u8::is_ascii_digit).count();
        let end = digits_start + digits;
        if digits > 0 && page[end..].starts_with('/') {
            links.push(&page[start..=end]);
            from = end + 1;
        } else {
            from = start + 1;
        }
    }
    links
}

/// The newest attachment of a page (`max` by attachment number, the first of equals), as an absolute URL.
pub fn newest_attachment(page: &str) -> Option<String> {
    let number = |link: &str| {
        link.rsplit('.').next().map(|n| n.trim_matches('/')).and_then(|n| n.parse::<u128>().ok()).unwrap_or(0)
    };
    let newest = attachment_links(page)
        .into_iter()
        .reduce(|best, link| if number(link) > number(best) { link } else { best })?;
    Some(format!("https://www.xsimulator.net/community/{newest}"))
}
