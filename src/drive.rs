//! Drive C of a program. Every game has one of its own, so that saved games, settings and other
//! files of different games stay apart.
//!
//! For games of Steam it lies in the folder that Steam makes for each of them, in the same
//! place as with Proton. For others it is named after the program:
//! `~/Library/Application Support/Suttung/games/<program>/drive_c`.
//!
//! Steam Cloud loads saved games of Windows into that folder before the game starts.
//!
//! macOS programs keep settings in `~/Library/Application Support/<studio>`. If a program that is not
//! from Steam finds its studio there, the drive gets a link to it.
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

/// The folder of the drive. Programs that a program starts find it here too, and share it.
const VARIABLE: &str = "SUTTUNG_DRIVE";
/// The home folder of the user on the drive. Proton uses this name, and so does Steam Cloud.
const PROFILE: &str = "users/steamuser";

fn support() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("HOME")?).join("Library/Application Support"))
}
/// Decides where the drive is. Called at the start, while there is only one thread.
pub fn choose(program: &Path) {
    if std::env::var_os(VARIABLE).is_some() {
        return;
    }
    let of_steam = std::env::var_os("STEAM_COMPAT_DATA_PATH").map(|folder| PathBuf::from(folder).join("pfx"));
    let of_program = || Some(support()?.join("Suttung/games").join(program.file_stem()?));
    if let Some(folder) = of_steam.or_else(of_program) {
        std::env::set_var(VARIABLE, folder.join("drive_c"));
    }
}
/// Where the drive is, even if there is nothing there yet.
pub fn place() -> Option<&'static Path> {
    static PLACE: OnceLock<Option<PathBuf>> = OnceLock::new();
    PLACE.get_or_init(|| std::path::absolute(std::env::var_os(VARIABLE)?).ok()).as_deref()
}
/// The folder of the drive, with the usual folders in it. They are made when something needs them first.
pub fn root() -> Option<&'static Path> {
    static ROOT: OnceLock<Option<&Path>> = OnceLock::new();
    *ROOT.get_or_init(|| place().filter(|root| make(root)))
}
fn make(root: &Path) -> bool {
    const USUAL: [&str; 17] = [
        "Program Files/Common Files", "Program Files (x86)/Common Files", "ProgramData", "windows/system32", "windows/Temp",
        "users/Public/Documents", "users/steamuser/AppData/Local/Temp", "users/steamuser/AppData/LocalLow",
        "users/steamuser/AppData/Roaming", "users/steamuser/Desktop", "users/steamuser/Documents", "users/steamuser/Downloads",
        "users/steamuser/Music", "users/steamuser/Pictures", "users/steamuser/Saved Games", "users/steamuser/Videos",
        "users/steamuser/Local Settings",
    ];
    /// Names of Windows XP. Steam Cloud uses these.
    const OLD_NAMES: [(&str, &str); 3] = [
        ("My Documents", "Documents"),
        ("Application Data", "AppData/Roaming"),
        ("Local Settings/Application Data", "../AppData/Local"),
    ];
    let made = USUAL.iter().try_for_each(|folder| std::fs::create_dir_all(root.join(folder))).and_then(|()| {
        OLD_NAMES.iter().try_for_each(|(old, new)| link_folder(&root.join(PROFILE).join(old), new))
    });
    if let Err(e) = &made {
        eprintln!("suttung: cannot make drive C in {}: {e}", root.display());
    }
    made.is_ok()
}
/// Makes a link to a folder. If Steam Cloud has made a folder in its place, the files of that move to the new one.
fn link_folder(link: &Path, target: &str) -> std::io::Result<()> {
    match link.symlink_metadata() {
        Ok(data) if data.is_dir() => {
            move_files(link, &link.with_file_name(target))?;
            if std::fs::read_dir(link)?.next().is_some() {
                eprintln!("suttung: {} has files that also exist in {target}", link.display());
                return Ok(());
            }
            std::fs::remove_dir(link)?;
        }
        Ok(_) => return Ok(()),
        Err(_) => {}
    }
    std::os::unix::fs::symlink(target, link)
}
/// Moves what is not in the other folder yet. The rest stays.
fn move_files(from: &Path, to: &Path) -> std::io::Result<()> {
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let (old, new) = (entry.path(), to.join(entry.file_name()));
        if new.symlink_metadata().is_err() {
            std::fs::rename(old, new)?;
        } else if entry.file_type()?.is_dir() && new.is_dir() {
            move_files(&old, &new)?;
            if std::fs::read_dir(&old)?.next().is_none() {
                std::fs::remove_dir(old)?;
            }
        }
    }
    Ok(())
}
/// A folder of the user, such as `Documents`. Nothing stands for the home folder itself.
pub fn of_user(folder: &str) -> Option<PathBuf> {
    let home = root()?.join(PROFILE);
    Some(if folder.is_empty() { home } else { home.join(folder) })
}
/// The file for a path on the drive, which has slashes and begins after `C:/`.
pub fn file(path: &str) -> Option<PathBuf> {
    let root = root()?;
    let path = path.trim_start_matches('/');
    link_settings(root, path);
    Some(root.join(path))
}

/// Links the folder of a studio in AppData to the one of macOS, if only that exists.
fn link_settings(root: &Path, path: &str) {
    /// These are not of games.
    const OTHERS: [&str; 3] = ["steam", "suttung", "temp"];
    if root.parent().is_some_and(|folder| folder.ends_with("pfx")) {
        // Steam Cloud knows this drive. With a link, it would have the same files in two places.
        return;
    }
    static SEEN: Mutex<Option<HashSet<PathBuf>>> = Mutex::new(None);
    let parts: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).take(5).collect();
    let [users, user, data, kind, studio] = parts[..] else { return };
    let is_settings = format!("{users}/{user}").eq_ignore_ascii_case(PROFILE)
        && data.eq_ignore_ascii_case("AppData")
        && ["Local", "LocalLow", "Roaming"].iter().any(|k| k.eq_ignore_ascii_case(kind));
    // Patterns for searches and dots are no names.
    if !is_settings || studio.starts_with('.') || studio.contains(['*', '?']) || OTHERS.contains(&&studio.to_ascii_lowercase()[..]) {
        return;
    }
    let place = root.join(PROFILE).join("AppData").join(kind).join(studio);
    if !SEEN.lock().unwrap().get_or_insert_default().insert(place.clone()) || place.symlink_metadata().is_ok() {
        return;
    }
    let Some(real) = support().map(|folder| folder.join(studio)).filter(|folder| folder.is_dir()) else { return };
    if let Err(e) = std::os::unix::fs::symlink(&real, &place) {
        eprintln!("suttung: cannot link {} to {}: {e}", place.display(), real.display());
    }
}
