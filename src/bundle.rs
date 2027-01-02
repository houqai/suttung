//! macOS shows the name and the icon of an application, and knows both from its bundle. So each
//! program with windows gets a small bundle of its own, and Suttung starts again from there.
//! The bundles are in `~/Library/Caches/Suttung` and can be deleted at any time.
use crate::about::Program;
use crate::{cocoa, pe};
use std::path::Path;

mod icon;

/// Has to change when bundles look different than before.
const VERSION: u32 = 1;

/// Continues in the bundle of the program. Returns if this is already so, or if none is needed.
pub fn enter(program: &str) -> Result<(), String> {
    use std::os::unix::process::CommandExt;
    if cocoa::hidden() {
        return Ok(());
    }
    // The loader reports what is wrong with a file.
    let Ok(file) = std::fs::read(program) else { return Ok(()) };
    let Ok(pe) = pe::parse(&file) else { return Ok(()) };
    if pe.is_dll || !pe.has_windows {
        return Ok(());
    }
    let path = std::fs::canonicalize(program).map_err(|e| e.to_string())?;
    let program = Program { path: &path, file: &file, pe: &pe };
    let name = program.name();
    let home = std::env::var_os("HOME").ok_or("HOME is not set")?;
    let folder = Path::new(&home).join("Library/Caches/Suttung").join(format!("{}.app", file_name(&name)));
    let inner = folder.join("Contents/MacOS/suttung");
    let own = std::env::current_exe().map_err(|e| e.to_string())?;
    if own == inner {
        return Ok(());
    }
    fill(&folder, &inner, &own, &name, program.icon()).map_err(|e| format!("{}: {e}", folder.display()))?;
    let mut args = std::env::args_os();
    let first = args.next().unwrap_or_default();
    let mut command = std::process::Command::new(&inner);
    if let Some(libraries) = steam_overlay(|name| std::env::var(name).ok()) {
        command.env(INSERTED, libraries);
    }
    // For blocks between 32 KB and 8 MB, malloc tells macOS which pages are free and keeps them. With the small pages of
    // programs for Intel this does nothing, so what games free would stay in memory for good, which are hundreds of MB.
    // Without this part of malloc, such blocks get pages of their own, and give them back.
    const MEDIUM: &str = "MallocMediumZone";
    if std::env::var_os(MEDIUM).is_none() {
        command.env(MEDIUM, "0");
    }
    Err(command.arg0(first).args(args).exec().to_string())
}

const INSERTED: &str = "DYLD_INSERT_LIBRARIES";
/// The libraries to load first, if Steam wants its overlay in this game. Steam asks for that as in any game for macOS,
/// with a variable that macOS takes away when a script starts. There is a copy of it under another name.
/// The overlay only works if it is there before everything else, so it cannot be loaded later.
fn steam_overlay(variable: impl Fn(&str) -> Option<String>) -> Option<String> {
    if variable("SUTTUNG_STEAM_OVERLAY").is_some_and(|v| v == "0") {
        return None;
    }
    let wanted = variable("STEAM_DYLD_INSERT_LIBRARIES")?;
    let old = variable(INSERTED).unwrap_or_default();
    // macOS does not start a program if one of the libraries is missing.
    let new = wanted.split(':').filter(|l| !l.is_empty() && old.split(':').all(|o| o != *l) && Path::new(l).is_file());
    let all: Vec<&str> = old.split(':').filter(|l| !l.is_empty()).chain(new).collect();
    (!all.is_empty()).then(|| all.join(":"))
}

fn fill(folder: &Path, inner: &Path, own: &Path, name: &str, icon: Option<Vec<u8>>) -> std::io::Result<()> {
    let resources = folder.join("Contents/Resources");
    std::fs::create_dir_all(&resources)?;
    std::fs::create_dir_all(folder.join("Contents/MacOS"))?;
    // The old one may be running, so it is replaced and not changed.
    let new = inner.with_extension("new");
    let _ = std::fs::remove_file(&new);
    std::fs::hard_link(own, &new).or_else(|_| std::fs::copy(own, &new).map(drop))?;
    std::fs::rename(&new, inner)?;

    // The original icon is kept to see whether the drawn one is still right.
    let (about, original) = (folder.join("Contents/Info.plist"), resources.join("original.ico"));
    let icon = icon.unwrap_or_default();
    let text = info(name);
    let is = |path: &Path, content: &[u8]| std::fs::read(path).is_ok_and(|old| old == content);
    if is(&about, text.as_bytes()) && is(&original, &icon) {
        return Ok(());
    }
    match icon::draw(&icon) {
        Some(drawn) => std::fs::write(resources.join("icon.icns"), drawn)?,
        None => drop(std::fs::remove_file(resources.join("icon.icns"))),
    }
    std::fs::write(original, icon)?;
    std::fs::write(about, text)?;
    // macOS looks at bundles again when their time changes.
    std::fs::File::open(folder)?.set_modified(std::time::SystemTime::now())
}

fn file_name(name: &str) -> String {
    let name: String = name.chars().map(|c| if c == '/' || c == ':' || c.is_control() { '-' } else { c }).take(60).collect();
    // A dot in front would hide it.
    match name.trim_matches([' ', '.']) {
        "" => "Program".into(),
        name => name.into(),
    }
}
/// The same for the same name, and made of the letters that are allowed.
fn identifier(name: &str) -> String {
    let hash = name.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3));
    format!("suttung.program.{hash:016x}")
}
fn info(name: &str) -> String {
    let id = identifier(name);
    let name = name.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleName</key><string>{name}</string>
    <key>CFBundleDisplayName</key><string>{name}</string>
    <key>CFBundleIdentifier</key><string>{id}</string>
    <key>CFBundleVersion</key><string>{VERSION}</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleExecutable</key><string>suttung</string>
    <key>CFBundleIconFile</key><string>icon</string>
    <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlay_of_steam() {
        let own = std::env::current_exe().unwrap().to_str().unwrap().to_owned();
        let with = |steam: &str, old: &str, switch: &str| {
            steam_overlay(|name| {
                let value = match name {
                    "STEAM_DYLD_INSERT_LIBRARIES" => steam,
                    INSERTED => old,
                    _ => switch,
                };
                (!value.is_empty()).then(|| value.to_owned())
            })
        };
        assert_eq!(with("", "", ""), None);
        assert_eq!(with(&format!(":{own}:/no/such.dylib"), "", ""), Some(own.clone()));
        assert_eq!(with(&own, &format!("/a:{own}"), "1"), Some(format!("/a:{own}")));
        assert_eq!(with(&own, "", "0"), None);
        assert_eq!(with("/no/such.dylib", "", ""), None);
    }
    #[test]
    fn bundles() {
        assert_eq!(file_name("..A/B: C "), "A-B- C");
        assert_eq!(file_name("..."), "Program");
        assert!(info("A & B").contains("<string>A &amp; B</string>"));
        let folder = std::env::temp_dir().join(format!("suttung-{}.app", std::process::id()));
        let inner = folder.join("Contents/MacOS/suttung");
        for _ in 0..2 {
            fill(&folder, &inner, &std::env::current_exe().unwrap(), "Test", None).unwrap();
            assert!(inner.exists() && !folder.join("Contents/Resources/icon.icns").exists());
        }
        std::fs::remove_dir_all(folder).unwrap();
    }
}
