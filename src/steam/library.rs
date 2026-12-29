//! What Steam knows about games: the files `appcache/appinfo/appinfo_<n>.vdf`.
//!
//! Such a file has a header of 11 numbers, an index with 80 bytes for each game, the names of
//! all fields, and the fields of the games as trees.
use std::collections::BTreeSet;
use std::path::Path;

/// The games that exist for Windows, but not for macOS.
pub fn windows_only(folder: &Path) -> BTreeSet<u32> {
    let mut found = BTreeSet::new();
    for file in files(folder) {
        read(&file, |game, fields| if fields.is_windows_only() { found.insert(game); });
    }
    found
}
/// The arguments that the game has in each of the ways to start it.
pub fn arguments(folder: &Path, wanted: u32) -> Vec<String> {
    let mut found = Vec::new();
    for file in files(folder) {
        read(&file, |game, fields| if game == wanted { found.append(&mut fields.arguments); });
    }
    found
}
fn files(folder: &Path) -> impl Iterator<Item = Vec<u8>> {
    let files = std::fs::read_dir(folder).into_iter().flatten().flatten();
    let files = files.map(|f| f.path()).filter(|p| p.extension().is_some_and(|e| e == "vdf"));
    files.filter_map(|p| std::fs::read(p).ok())
}

fn number(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(at..at.checked_add(4)?)?.try_into().ok()?))
}
/// Calls a function for each game.
fn read(file: &[u8], mut f: impl FnMut(u32, &mut Fields)) -> Option<()> {
    const MAGIC: u32 = 0x0756_442a;
    const HEADER: usize = 44;
    const ENTRY: usize = 80;
    let header = |n: usize| number(file, n * 4);
    if header(0)? != MAGIC {
        return None;
    }
    let (count, index_size) = (header(4)? as usize, header(5)? as usize);
    let names_size = header(7)? as usize;
    if index_size != count.checked_mul(ENTRY)? {
        return None;
    }
    let names_start = HEADER + index_size;
    let data = file.get(names_start.checked_add(names_size)?..)?;
    let names: Vec<&[u8]> = file[names_start..].get(..names_size)?.split(|b| *b == 0).collect();
    for i in 0..count {
        let entry = HEADER + i * ENTRY;
        let (game, start, size) = (number(file, entry)?, number(file, entry + 4)? as usize, number(file, entry + 8)? as usize);
        // A checksum comes first. Some games have no data yet.
        const CHECKSUM: usize = 20;
        let Some(tree) = data.get(start..).and_then(|d| d.get(..size)?.get(CHECKSUM..)) else { continue };
        let mut game_fields = Fields { names: &names, bytes: tree, at: 0, kind: None, systems: None, arguments: Vec::new() };
        if game_fields.tree(&mut Vec::new()).is_some() {
            f(game, &mut game_fields);
        }
    }
    Some(())
}

struct Fields<'a> {
    names: &'a [&'a [u8]],
    bytes: &'a [u8],
    at: usize,
    /// "Game", "Demo", "Tool" and so on.
    kind: Option<String>,
    /// Like "windows,macos". Old games for Windows have none.
    systems: Option<String>,
    arguments: Vec<String>,
}
impl<'a> Fields<'a> {
    fn is_windows_only(&self) -> bool {
        let is_game = self.kind.as_ref().is_some_and(|k| matches!(&k.to_lowercase()[..], "game" | "demo" | "beta"));
        let systems = self.systems.as_deref().unwrap_or("windows");
        is_game && systems.contains("windows") && !systems.contains("macos")
    }
    fn text(&mut self) -> Option<String> {
        let rest = self.bytes.get(self.at..)?;
        let len = rest.iter().position(|b| *b == 0)?;
        self.at += len + 1;
        Some(String::from_utf8_lossy(&rest[..len]).into_owned())
    }
    /// Reads fields up to the end of a group, or of everything.
    fn tree(&mut self, path: &mut Vec<&'a [u8]>) -> Option<()> {
        const GROUP: u8 = 0;
        const TEXT: u8 = 1;
        const END: u8 = 8;
        const DEEPEST: usize = 64;
        while let Some(kind) = self.bytes.get(self.at) {
            self.at += 1;
            if *kind == END {
                break;
            }
            let name = *self.names.get(number(self.bytes, self.at)? as usize)?;
            self.at += 4;
            match *kind {
                GROUP => {
                    path.push(name);
                    if path.len() > DEEPEST {
                        return None;
                    }
                    self.tree(path)?;
                    path.pop();
                }
                TEXT => {
                    let text = self.text()?;
                    if path.last().is_some_and(|p| *p == b"common") {
                        match name {
                            b"type" => self.kind = Some(text),
                            b"oslist" => self.systems = Some(text),
                            _ => {}
                        }
                    } else if name == b"arguments" {
                        self.arguments.push(text);
                    }
                }
                2..=4 | 6 => self.at += 4, // whole numbers, fractions, pointers and colors
                7 | 10 => self.at += 8,
                _ => return None,
            }
        }
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Makes a file with one tree for each game.
    fn file(games: &[(u32, &str, Option<&str>)]) -> Vec<u8> {
        const NAMES: &[u8] = b"appinfo\0common\0type\0oslist\0id\0";
        let (mut index, mut data) = (Vec::new(), Vec::new());
        for (game, kind, systems) in games {
            let start = data.len();
            data.extend([0xaa; 20]);
            data.extend([0, 0, 0, 0, 0, 2, 4, 0, 0, 0, 9, 9, 9, 9, 0, 1, 0, 0, 0, 1, 2, 0, 0, 0]);
            data.extend(kind.bytes().chain([0]));
            if let Some(systems) = systems {
                data.extend([1, 3, 0, 0, 0]);
                data.extend(systems.bytes().chain([0]));
            }
            data.extend([8, 8, 8]);
            let mut entry = [0u8; 80];
            for (i, n) in [*game, start as u32, (data.len() - start) as u32].into_iter().enumerate() {
                entry[i * 4..][..4].copy_from_slice(&n.to_le_bytes());
            }
            index.extend(entry);
        }
        let header = [0x0756_442a, 1, 0, 256, games.len() as u32, index.len() as u32, 5, NAMES.len() as u32, 0, 0, 0];
        header.iter().flat_map(|n: &u32| n.to_le_bytes()).chain(index).chain(NAMES.iter().copied()).chain(data).collect()
    }
    /// Prints how many games the Steam of this Mac has: cargo test real -- --ignored --nocapture
    #[test]
    #[ignore = "needs Steam"]
    fn real() {
        let home = std::path::PathBuf::from(std::env::var_os("HOME").unwrap());
        let found = windows_only(&home.join("Library/Application Support/Steam/appcache/appinfo"));
        println!("{} games", found.len());
        assert!(!found.is_empty());
    }
    #[test]
    fn lists() {
        let good = file(&[
            (10, "Game", Some("windows")), (20, "game", Some("windows,macos")), (30, "Demo", None),
            (40, "Tool", Some("windows")), (50, "Game", Some("macos")), (60, "game", Some("windows,linux")),
        ]);
        let mut found = Vec::new();
        read(&good, |game, fields| if fields.is_windows_only() { found.push(game) }).unwrap();
        assert_eq!(found, [10, 30, 60]);
        // Broken files must not stop anything.
        for len in 0..good.len() {
            read(&good[..len], |_, _| {});
        }
        assert_eq!(read(b"something else", |_, _| {}), None);
    }
}
