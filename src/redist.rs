//! The DLLs of Visual C++, such as msvcp140.dll. Many programs expect that they are installed.
//!
//! They are not part of Suttung. But Steam downloads the installer of Microsoft along with games
//! that need it. This is a program with archives inside: the first ones contain others, and
//! those contain the DLLs. The installer itself never runs.
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;

const INSTALLER: &str = "Steamworks Shared/_CommonRedist/vcredist/2022/VC_redist.x64.exe";
/// What follows the names of DLLs for this processor in the archives.
const SUFFIX: &str = ".dll_amd64";

/// The folder with the DLLs that have been unpacked.
pub fn folder() -> Option<&'static Path> {
    static FOLDER: OnceLock<Option<PathBuf>> = OnceLock::new();
    let find = || {
        let support = PathBuf::from(std::env::var_os("HOME")?).join("Library/Application Support");
        Some(std::fs::canonicalize(support).ok()?.join("Suttung/visual-c++"))
    };
    FOLDER.get_or_init(find).as_deref()
}

fn belongs(name: &str) -> bool {
    const FAMILIES: [&str; 6] = ["vcruntime140", "msvcp140", "concrt140", "vccorlib140", "vcomp140", "mfc140"];
    name.ends_with(".dll") && FAMILIES.iter().any(|f| name.starts_with(f))
}

/// The file of a DLL. `name` must be in lower case. The first time, this unpacks all of them.
pub fn find(name: &str, program: &Path) -> Option<PathBuf> {
    static UNPACKED: OnceLock<()> = OnceLock::new();
    if !belongs(name) {
        return None;
    }
    let folder = folder()?;
    if !folder.exists() {
        UNPACKED.get_or_init(|| {
            let games = program.ancestors().find(|p| p.ends_with("steamapps/common"));
            let installer = games.map(|p| p.join(INSTALLER)).filter(|p| p.exists());
            if let Some(Err(e)) = installer.map(|i| unpack(&i, folder)) {
                eprintln!("suttung: the DLLs of Visual C++ cannot be unpacked: {e}");
            }
        });
    }
    Some(folder.join(name)).filter(|f| f.exists())
}

/// The archives inside of a file, by their headers.
fn archives(file: &[u8]) -> Vec<&[u8]> {
    const MAGIC: &[u8] = b"MSCF\0\0\0\0";
    let mut found = Vec::new();
    let mut at = 0;
    while let Some(next) = file[at..].windows(MAGIC.len()).position(|w| w == MAGIC) {
        let start = at + next;
        let size = file.get(start + 8..start + 12).map_or(0, |b| u32::from_le_bytes(b.try_into().unwrap()) as usize);
        match file.get(start..start + size) {
            Some(archive) if size > MAGIC.len() => {
                found.push(archive);
                at = start + size;
            }
            _ => at = start + MAGIC.len(),
        }
    }
    found
}

/// The folder appears when everything is in it, because other programs may start meanwhile.
fn unpack(installer: &Path, folder: &Path) -> std::io::Result<()> {
    let work = folder.with_extension(std::process::id().to_string());
    let result = (|| {
        let done = work.join("done");
        std::fs::create_dir_all(&done)?;
        let mut count = 0;
        let extract = |archive: &Path, into: &Path| -> std::io::Result<Vec<PathBuf>> {
            std::fs::create_dir_all(into)?;
            // It knows this kind of archives. For the outer ones it may complain about signatures.
            Command::new("/usr/bin/bsdtar").arg("-xf").arg(archive).arg("-C").arg(into)
                .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status()?;
            Ok(std::fs::read_dir(into)?.flatten().map(|f| f.path()).filter(|p| p.is_file()).collect())
        };
        for archive in archives(&std::fs::read(installer)?) {
            count += 1;
            let outer = work.join(format!("{count}.cab"));
            std::fs::write(&outer, archive)?;
            for (i, inner) in extract(&outer, &work.join(count.to_string()))?.into_iter().enumerate() {
                if !std::fs::read(&inner)?.starts_with(b"MSCF") {
                    continue;
                }
                for file in extract(&inner, &work.join(format!("{count}-{i}")))? {
                    let name = file.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
                    if let Some(name) = name.strip_suffix(SUFFIX) {
                        std::fs::rename(&file, done.join(format!("{name}.dll")))?;
                    }
                }
            }
        }
        if std::fs::read_dir(&done)?.next().is_none() {
            return Err(std::io::Error::other("nothing found in the installer"));
        }
        // If another program was faster, its folder is as good.
        std::fs::rename(&done, folder).or_else(|e| if folder.exists() { Ok(()) } else { Err(e) })
    })();
    let _ = std::fs::remove_dir_all(&work);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn archives_inside() {
        let mut file = b"program MSCF\0\0\0\0\xff\xff\xff\xff".to_vec();
        let archive = b"MSCF\0\0\0\0\x10\0\0\0data";
        file.extend(archive);
        file.extend(b"between");
        file.extend(archive);
        assert_eq!(archives(&file), [archive, archive]);
        assert!(archives(b"MSCF\0\0\0\0").is_empty());
    }
    #[test]
    fn names() {
        assert!(belongs("vcruntime140_1.dll") && belongs("msvcp140.dll") && belongs("mfc140u.dll"));
        assert!(!belongs("vcruntime140") && !belongs("msvcp120.dll") && !belongs("kernel32.dll"));
    }
}
