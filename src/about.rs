//! The name and the icon of a program, read from its file and from Steam.
use crate::loader::{resource_in, ResourceId};
use crate::pe::{self, Pe};
use std::path::Path;

pub struct Program<'a> {
    pub path: &'a Path,
    pub file: &'a [u8],
    pub pe: &'a Pe,
}
impl<'a> Program<'a> {
    /// The name in Steam, or the one that the program gives itself, or that of its file.
    pub fn name(&self) -> String {
        const RT_VERSION: u32 = 16;
        let own = || product_name(self.resource(RT_VERSION, None)?);
        let file = || self.path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        name_in_steam(self.path).or_else(own).unwrap_or_else(file)
    }
    /// The icon that Windows shows for the program, as an .ico file.
    pub fn icon(&self) -> Option<Vec<u8>> {
        const RT_ICON: u32 = 3;
        const RT_GROUP_ICON: u32 = 14;
        icon_file(self.resource(RT_GROUP_ICON, None)?, |id| self.resource(RT_ICON, Some(id)))
    }
    /// The bytes of a resource. Without an id it is the first one of its kind.
    pub fn resource(&self, kind: u32, id: Option<u32>) -> Option<&'a [u8]> {
        let all = self.from(self.pe.dirs[pe::DIR_RESOURCE].0)?;
        let entry = resource_in(all, &ResourceId::Number(kind), id.map(ResourceId::Number).as_ref())?;
        let number = |at: usize| Some(u32::from_le_bytes(all.get(at..at + 4)?.try_into().unwrap()) as usize);
        self.from(number(entry)?)?.get(..number(entry + 4)?)
    }
    /// The bytes from an address to the end of its section.
    fn from(&self, rva: usize) -> Option<&'a [u8]> {
        let section = self.pe.sections.iter().find(|s| (s.rva..s.rva + s.file_size).contains(&rva))?;
        self.file.get(section.file_offset..section.file_offset + section.file_size)?.get(rva - section.rva..)
    }
}

/// Returns the name of a program, and saves its icon as an .ico file if it has one.
pub fn describe(path: &Path, icon: Option<&Path>) -> Result<String, String> {
    let error = |e: std::io::Error| format!("{}: {e}", path.display());
    let file = std::fs::read(path).map_err(error)?;
    let program = Program { path, file: &file, pe: &pe::parse(&file)? };
    if let (Some(to), Some(bytes)) = (icon, program.icon()) {
        std::fs::write(to, bytes).map_err(error)?;
    }
    Ok(program.name().replace(['\n', '\r'], " "))
}

/// In a resource, the pictures of an icon have numbers. In a file, they have positions instead.
fn icon_file<'a>(group: &[u8], picture: impl Fn(u32) -> Option<&'a [u8]>) -> Option<Vec<u8>> {
    const HEADER: usize = 6;
    const IN_RESOURCE: usize = 14;
    const IN_FILE: usize = 16;
    let number = |at: usize| Some(u16::from_le_bytes(group.get(at..at + 2)?.try_into().unwrap()));
    let mut found = Vec::new();
    for i in 0..usize::from(number(4)?) {
        let at = HEADER + i * IN_RESOURCE;
        let Some(data) = picture(number(at + 12)?.into()) else { continue };
        found.push((&group[at..at + 8], data));
    }
    if found.is_empty() {
        return None;
    }
    let mut file = group[..4].to_vec();
    file.extend((found.len() as u16).to_le_bytes());
    let mut position = HEADER + found.len() * IN_FILE;
    for (about, data) in &found {
        file.extend(*about);
        file.extend((data.len() as u32).to_le_bytes());
        file.extend((position as u32).to_le_bytes());
        position += data.len();
    }
    found.iter().for_each(|(_, data)| file.extend(*data));
    Some(file)
}

/// Looks for the text `ProductName` in the information about the version. Its value follows,
/// aligned to 4 bytes.
fn product_name(version: &[u8]) -> Option<String> {
    let units: Vec<u16> = version.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    let key: Vec<u16> = "ProductName\0".encode_utf16().collect();
    let at = units.windows(key.len()).position(|w| w == key)? + key.len();
    let value: Vec<u16> = units[at.next_multiple_of(2).min(units.len())..].iter().copied().take_while(|c| *c != 0).collect();
    Some(String::from_utf16_lossy(&value).trim().to_owned()).filter(|n| !n.is_empty())
}

/// Games are in `steamapps/common`, and `steamapps` has a file about each.
fn name_in_steam(program: &Path) -> Option<String> {
    let id = std::env::var("SteamAppId").ok()?;
    let games = program.ancestors().find(|p| p.ends_with("steamapps/common"))?;
    let about = std::fs::read_to_string(games.with_file_name(format!("appmanifest_{id}.acf"))).ok()?;
    name_in(&about)
}
fn name_in(manifest: &str) -> Option<String> {
    let line = manifest.lines().find_map(|l| l.trim().strip_prefix("\"name\""))?;
    let name = line.trim().strip_prefix('"')?.strip_suffix('"')?;
    Some(name.replace("\\\"", "\"").replace("\\\\", "\\")).filter(|n| !n.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(name_in("\"AppState\"\n{\n\t\"appid\"\t\t\"1\"\n\t\"name\"\t\t\"A \\\"B\\\"\"\n}").as_deref(), Some("A \"B\""));
        let bytes = |text: &str| text.encode_utf16().flat_map(u16::to_le_bytes).collect::<Vec<u8>>();
        // The key has an even number of units, so with one in front a unit is left out for the alignment.
        assert_eq!(product_name(&bytes("ProductName\0Game\0x")).as_deref(), Some("Game"));
        assert_eq!(product_name(&bytes("xProductName\0\0Game\0x")).as_deref(), Some("Game"));
        assert_eq!(product_name(&bytes("ProductName\0")), None);
    }
    #[test]
    fn icons() {
        let mut group = vec![0, 0, 1, 0, 2, 0];
        group.extend([16, 16, 0, 0, 1, 0, 32, 0, 3, 0, 0, 0, 7, 0]);
        group.extend([32, 32, 0, 0, 1, 0, 32, 0, 9, 0, 0, 0, 8, 0]); // its picture is missing
        let file = icon_file(&group, |id| (id == 7).then_some(&[1, 2, 3][..])).unwrap();
        assert_eq!(file[..6], [0, 0, 1, 0, 1, 0]);
        assert_eq!(file[6..], [16, 16, 0, 0, 1, 0, 32, 0, 3, 0, 0, 0, 22, 0, 0, 0, 1, 2, 3]);
        assert!(icon_file(&group, |_| None).is_none());
        assert!(icon_file(&group[..10], |_| Some(&[])).is_none());
    }
}
