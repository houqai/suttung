//! The DLLs of Visual C++, such as msvcp140.dll and msvcr100.dll. Many programs expect that they
//! are installed.
//!
//! They are not part of Suttung. But Steam downloads the installers of Microsoft along with games
//! that need them. Each installer is a program with archives inside: the first ones contain others,
//! and those contain the DLLs. The installer itself never runs.
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;

const COMMON_REDIST: &str = "Steamworks Shared/_CommonRedist/vcredist";

struct Series {
    subdir: &'static str,
    families: &'static [&'static str],
    installers: &'static [&'static str],
    local: &'static [&'static str],
}
const SERIES: [Series; 4] = [
    Series {
        subdir: "",
        families: &["vcruntime140", "msvcp140", "concrt140", "vccorlib140", "vcomp140", "mfc140", "mfcm140", "vcamp140"],
        installers: &["2022/VC_redist.x64.exe", "2019/VC_redist.x64.exe"],
        local: &[],
    },
    Series {
        subdir: "2010",
        families: &["msvcr100", "msvcp100", "atl100", "mfc100", "mfcm100", "vcomp100"],
        installers: &["2010/vcredist_x64.exe"],
        local: &["dependencies/vcredist_x64.exe"],
    },
    Series {
        subdir: "2012",
        families: &["msvcr110", "msvcp110", "atl110", "mfc110", "mfcm110", "vcomp110", "vccorlib110", "vcamp110"],
        installers: &["2012/vcredist_x64.exe"],
        local: &["dependencies/vcredist_x64_2012.exe"],
    },
    Series {
        subdir: "2013",
        families: &["msvcr120", "msvcp120", "atl120", "mfc120", "mfcm120", "vcomp120", "vccorlib120", "vcamp120"],
        installers: &["2013/vcredist_x64.exe"],
        local: &[],
    },
];

/// The folder with the DLLs that have been unpacked.
pub fn folder() -> Option<&'static Path> {
    static FOLDER: OnceLock<Option<PathBuf>> = OnceLock::new();
    let find = || {
        let support = PathBuf::from(std::env::var_os("HOME")?).join("Library/Application Support");
        // Imports can be resolved before anything has created the user's profile.
        let root = std::fs::canonicalize(&support).or_else(|_| std::path::absolute(support)).ok()?;
        Some(root.join("Suttung/visual-c++"))
    };
    FOLDER.get_or_init(find).as_deref()
}

fn series_for(name: &str) -> Option<usize> {
    if !name.ends_with(".dll") || name.contains(['/', '\\']) {
        return None;
    }
    SERIES.iter().position(|s| s.families.iter().any(|f| name.starts_with(f)))
}

static ROOTS: OnceLock<Vec<PathBuf>> = OnceLock::new();

/// Steam and the game can change the environment before loading their first native plugin.
pub fn prepare() {
    let _ = folder();
    let mut roots = Vec::new();
    if let Some(steam) = std::env::var_os("STEAM_COMPAT_CLIENT_INSTALL_PATH") {
        roots.push(PathBuf::from(steam).join("steamapps/common").join(COMMON_REDIST));
    }
    if let Some(home) = std::env::var_os("HOME") {
        roots.push(PathBuf::from(home).join("Library/Application Support/Steam/steamapps/common").join(COMMON_REDIST));
    }
    let _ = ROOTS.set(roots);
}

fn find_installer(series: &Series, program: &Path) -> Option<PathBuf> {
    let local = program.ancestors().find(|p| p.ends_with("steamapps/common")).map(|p| p.join(COMMON_REDIST));
    for root in local.iter().chain(ROOTS.get().into_iter().flatten()) {
        for rel in series.installers {
            let path = root.join(rel);
            if path.exists() {
                return Some(path);
            }
        }
    }
    // Games made with Unreal may bring the newest one in the folder of the engine.
    const UNREAL: &str = "Engine/Extras/Redist/en-us/vc_redist.x64.exe";
    if series.subdir.is_empty() {
        if let Some(path) = program.ancestors().skip(1).take(5).map(|p| p.join(UNREAL)).find(|p| p.exists()) {
            return Some(path);
        }
    }
    if let Some(dir) = program.parent() {
        for rel in series.local {
            let path = dir.join(rel);
            if path.exists() {
                return Some(path);
            }
        }
    }
    None
}

/// The file of a DLL. `name` must be in lower case. The first time, this unpacks all of its series.
pub fn find(name: &str, program: &Path) -> Option<PathBuf> {
    static UNPACKED: [OnceLock<()>; SERIES.len()] = [const { OnceLock::new() }; SERIES.len()];
    let Some(index) = series_for(name) else {
        // The installer of DirectX is in a folder beside those of Visual C++.
        let local = program.ancestors().find(|p| p.ends_with("steamapps/common")).map(|p| p.join(COMMON_REDIST));
        let roots = local.into_iter().chain(ROOTS.get().into_iter().flatten().cloned());
        return crate::directx::find(name, folder()?, roots.map(|r| r.with_file_name("DirectX").join("Jun2010")));
    };
    let series = &SERIES[index];
    let root = folder()?;
    let target = if series.subdir.is_empty() { root.to_path_buf() } else { root.join(series.subdir) };
    let dll = target.join(name);
    // A previous installation may have only part of this series.
    if !dll.is_file() {
        UNPACKED[index].get_or_init(|| {
            let installer = find_installer(series, program);
            if std::env::var_os("SUTTUNG_MISSING").is_some() {
                eprintln!("suttung: redist requested {name}, installer found {}", installer.is_some());
            }
            if let Some(Err(e)) = installer.map(|i| unpack(&i, &target)) {
                eprintln!("suttung: the DLLs of Visual C++ cannot be unpacked: {e}");
            }
        });
    }
    dll.is_file().then_some(dll)
}

/// The version of the newest series, if its DLLs are there or can be unpacked.
pub fn version(program: &Path) -> Option<[u32; 4]> {
    let file = std::fs::read(find("vcruntime140.dll", program)?).ok()?;
    file_version(&file)
}
/// Reads VS_FIXEDFILEINFO, which starts with a number of its own.
fn file_version(file: &[u8]) -> Option<[u32; 4]> {
    const SIGNATURE: [u8; 4] = 0xfeef_04bdu32.to_le_bytes();
    let at = file.windows(4).rposition(|w| w == SIGNATURE)?;
    let word = |i: usize| Some(u32::from_le_bytes(file.get(at + i..at + i + 4)?.try_into().ok()?));
    let (high, low) = (word(8)?, word(12)?);
    Some([high >> 16, high & 0xffff, low >> 16, low & 0xffff])
}

fn dll_name(raw: &str) -> Option<String> {
    let lower = raw.to_ascii_lowercase();
    if let Some(stem) = lower.strip_suffix(".dll_amd64") {
        return Some(format!("{stem}.dll"));
    }
    if let Some(stem) = lower.strip_prefix("f_central_").and_then(|s| s.strip_suffix("_x64")) {
        return Some(format!("{stem}.dll"));
    }
    None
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
    let parent = folder.parent().unwrap_or(folder);
    std::fs::create_dir_all(parent)?;
    let series = folder.file_name().unwrap().to_string_lossy();
    let work = parent.join(format!(".visual-c++.{}.{series}", std::process::id()));
    std::fs::create_dir(&work)?;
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
                    let name = file.file_name().unwrap_or_default().to_string_lossy();
                    if let Some(dll) = dll_name(&name) {
                        std::fs::rename(&file, done.join(dll))?;
                    }
                }
            }
        }
        if std::fs::read_dir(&done)?.next().is_none() {
            return Err(std::io::Error::other("nothing found in the installer"));
        }
        // A concurrent installation of an older series can create the parent folder first.
        match std::fs::rename(&done, folder) {
            Ok(()) => return Ok(()),
            Err(e) if !folder.is_dir() => return Err(e),
            Err(_) => {}
        }
        for entry in std::fs::read_dir(&done)? {
            let entry = entry?;
            std::fs::rename(entry.path(), folder.join(entry.file_name()))?;
        }
        Ok(())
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
        assert!(series_for("vcruntime140_1.dll").is_some() && series_for("msvcp140.dll").is_some());
        assert!(series_for("mfc100u.dll").is_some() && series_for("msvcr100.dll").is_some());
        assert!(series_for("msvcr110.dll").is_some() && series_for("msvcr120.dll").is_some());
        assert!(series_for("vcruntime140").is_none() && series_for("kernel32.dll").is_none());
        assert_eq!(dll_name("msvcp140.dll_amd64").as_deref(), Some("msvcp140.dll"));
        assert_eq!(dll_name("F_CENTRAL_mfc100u_x64").as_deref(), Some("mfc100u.dll"));
        assert_eq!(dll_name("F_CENTRAL_msvcr100_x86"), None);
    }
}
