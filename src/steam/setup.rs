//! `suttung steam`: makes the Steam of this Mac start Windows games with Suttung.
//!
//! Steam can start games with a "compatibility tool", which is how Proton works in Linux. The
//! Steam for macOS has the same code, but it is off. It turns on if the file `steam_dev.cfg`
//! says that the platform is Linux, and an environment variable tells where to look for tools.
//! No file of Valve is changed. In the settings, each game needs a line that names its tool.
//! Steam writes them when it ends, so it must not run while they are changed.
use super::library;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

/// The folder of the tool.
const FOLDER: &str = "suttung";
/// The name of the tool in the settings. Only for tools with "proton" in this name, Steam Cloud
/// knows where Windows has its folders for saved games. People see "Suttung".
const TOOL: &str = "suttung-proton";
/// The name of the tool in the past.
const OLD_TOOL: &str = "suttung";
const PLATFORM: &str = "@sSteamCmdForcePlatformType linux\n";

type Result<T> = std::result::Result<T, String>;

/// Read only game switches, never shell commands or arbitrary environment variables.
fn setting(line: &str) -> Option<(&str, &str)> {
    let (key, value) = line.split_once('=')?;
    let valid = match key {
        "GUNNLOD_RAYS" | "SUTTUNG_RETINA" | "SUTTUNG_SOFTWARE_CURSOR" | "SUTTUNG_STEAM_OVERLAY" => value == "0",
        "GUNNLOD_HUD" | "GUNNLOD_TIMES" | "GUNNLOD_KEEP_RAYS" | "SUTTUNG_MISSING" | "SUTTUNG_TLS" | "SUTTUNG_SOUND" |
        "SUTTUNG_WATCH" | "SUTTUNG_FIELDS" | "GUNNLOD_DUMP" | "GUNNLOD_FRAMES" | "MTL_DEBUG_LAYER" => value == "1",
        "SUTTUNG_TRACE" => !value.is_empty() && value.len() <= 512 &&
            value.bytes().all(|b| b.is_ascii_alphanumeric() || b"_:+*,.".contains(&b)),
        _ => false,
    };
    valid.then_some((key, value))
}

/// Games launched by an already running Steam should see the latest choices too.
pub fn preferences() {
    let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else { return };
    let file = home.join("Library/Application Support/Suttung/launcher.conf");
    let mut enabled = Vec::new();
    if let Ok(text) = std::fs::read_to_string(file) {
        for (key, value) in text.lines().filter_map(setting) {
            if std::env::var_os(key).is_some() {
                continue;
            }
            if key == "GUNNLOD_FRAMES" {
                let folder = home.join("Library/Logs/Suttung/Frames").join(std::process::id().to_string());
                if std::fs::create_dir_all(&folder).is_err() {
                    eprintln!("suttung: cannot create the frame folder");
                    continue;
                }
                std::env::set_var(key, folder);
            } else {
                std::env::set_var(key, value);
            }
            enabled.push(key.to_owned());
        }
    }
    eprintln!("suttung: version {} switches {}", env!("CARGO_PKG_VERSION"), enabled.join(","));
}

/// `games` are numbers or addresses of games in the store. Those that Steam knows about already
/// and that only exist for Windows are added on their own.
pub fn run(games: &[String]) -> Result<()> {
    let home = PathBuf::from(std::env::var_os("HOME").ok_or("there is no home folder")?);
    let support = home.join("Library/Application Support");
    let steam = support.join("Steam");
    let client = steam.join("Steam.AppBundle/Steam/Contents/MacOS");
    let settings = steam.join("config/config.vdf");
    if !client.exists() || !settings.exists() {
        return Err("start Steam once and log in before this".into());
    }
    let wanted = games.iter().map(|g| number(g).ok_or(format!("{g} is not a game of Steam"))).collect::<Result<BTreeSet<_>>>()?;

    let tools = support.join("Suttung/compatibilitytools.d");
    if is_running() {
        println!("Steam is running. Quit it, and it starts again with Suttung.");
        while is_running() {
            std::thread::sleep(Duration::from_millis(500));
        }
    }

    // Steam must not look for tools between this and the change of the settings: the name may be new.
    install(&tools.join(FOLDER)).map_err(|e| format!("the tool cannot be installed: {e}"))?;
    let read = |path: &Path| std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()));
    let text = read(&settings)?;
    let mut all = library::windows_only(&steam.join("appcache/appinfo"));
    let known = all.len();
    all.extend(wanted);
    let new = with_tools(&text, &all).ok_or("the settings of Steam have an unknown form")?;
    let write = |path: &Path, text: &str| std::fs::write(path, text).map_err(|e| format!("{}: {e}", path.display()));
    if new != text {
        let copy = settings.with_extension("vdf.before-suttung");
        if !copy.exists() {
            write(&copy, &text)?;
        }
        // Either the old or the new file is there, whatever happens.
        let other = settings.with_extension("vdf.new");
        write(&other, &new)?;
        std::fs::rename(&other, &settings).map_err(|e| e.to_string())?;
    }
    write(&client.join("steam_dev.cfg"), PLATFORM)?;
    println!("{known} games in the lists of Steam exist only for Windows. They start with Suttung.");

    let started = Command::new("/usr/bin/open")
        .arg("--env")
        .arg(format!("STEAM_EXTRA_COMPAT_TOOLS_PATHS={}", tools.display()))
        .args(["-a", "Steam"])
        .status();
    match started {
        Ok(status) if status.success() => Ok(()),
        _ => Err("Steam does not start".into()),
    }
}
/// Takes back what `run` has changed, except for the lines that name the tool: without them
/// Steam would delete installed games.
pub fn remove() -> Result<()> {
    let home = PathBuf::from(std::env::var_os("HOME").ok_or("there is no home folder")?);
    let support = home.join("Library/Application Support");
    let config = support.join("Steam/Steam.AppBundle/Steam/Contents/MacOS/steam_dev.cfg");
    if std::fs::read_to_string(&config).is_ok_and(|t| t == PLATFORM) {
        std::fs::remove_file(&config).map_err(|e| e.to_string())?;
    }
    let tool = support.join("Suttung/compatibilitytools.d").join(FOLDER);
    if tool.exists() {
        std::fs::remove_dir_all(&tool).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// The number of a game, which may be a part of an address like `.../app/480/Spacewar/`.
fn number(text: &str) -> Option<u32> {
    let text = text.split_once("/app/").map_or(text, |(_, rest)| rest);
    text.split(['/', '?']).next()?.parse().ok().filter(|n| *n > 0)
}
fn is_running() -> bool {
    let found = Command::new("/usr/bin/pgrep").args(["-x", "steam_osx"]).output();
    found.is_ok_and(|o| o.status.success())
}

fn install(folder: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::create_dir_all(folder)?;
    std::fs::write(folder.join("compatibilitytool.vdf"), format!(r#""compatibilitytools"
{{
    "compat_tools"
    {{
        "{TOOL}"
        {{
            "install_path" "."
            "display_name" "Suttung"
            "from_oslist" "windows"
            "to_oslist" "linux"
        }}
    }}
}}
"#))?;
    std::fs::write(folder.join("toolmanifest.vdf"), r#""manifest"
{
    "version" "2"
    "commandline" "/run %verb%"
    "use_sessions" "1"
}
"#)?;
    let run = folder.join("run");
    std::fs::write(&run, include_str!("run.sh"))?;
    std::fs::set_permissions(&run, std::fs::Permissions::from_mode(0o755))?;
    // The program may be in use, and macOS stops programs whose file changes. So the new one
    // takes the place of the old one.
    let (new, old) = (folder.join("suttung.new"), folder.join("suttung"));
    let own = std::env::current_exe()?;
    if own != old {
        std::fs::copy(own, &new)?;
        std::fs::rename(new, old)?;
    }
    Ok(())
}

// --- The settings of Steam ---

/// The pieces of a text file of Valve, with the place where each starts and ends.
fn pieces(text: &str) -> Option<Vec<(String, usize, usize)>> {
    let bytes = text.as_bytes();
    let (mut all, mut at) = (Vec::new(), 0);
    while at < bytes.len() {
        let start = at;
        match bytes[at] {
            b'"' => {
                at += 1;
                while *bytes.get(at)? != b'"' {
                    at += if bytes[at] == b'\\' { 2 } else { 1 };
                }
                at += 1;
                all.push((text.get(start..at)?.to_string(), start, at));
            }
            b'{' | b'}' => {
                at += 1;
                all.push((text[start..at].to_string(), start, at));
            }
            c if c.is_ascii_whitespace() => at += 1,
            _ => return None,
        }
    }
    Some(all)
}
/// Finds a block by its path. Returns where its content starts and ends.
fn block(text: &str, path: &[&str]) -> Option<(usize, usize)> {
    let all = pieces(text)?;
    let mut open: Vec<String> = Vec::new();
    let mut found = None;
    let (mut i, mut depth) = (0, None);
    while i < all.len() {
        let (piece, start, _) = &all[i];
        if piece == "}" {
            if depth == Some(open.len()) {
                return Some((found?, *start));
            }
            open.pop()?;
            i += 1;
            continue;
        }
        let (next, _, end) = all.get(i + 1)?;
        if next == "{" {
            open.push(piece.trim_matches('"').to_lowercase());
            if open.len() == path.len() && open.iter().zip(path).all(|(a, b)| *a == b.to_lowercase()) {
                (found, depth) = (Some(*end), Some(open.len()));
            }
        }
        i += 2;
    }
    None
}
/// Adds a line for each game. Games for which the user has chosen something keep it.
fn with_tools(text: &str, games: &BTreeSet<u32>) -> Option<String> {
    const PATH: [&str; 5] = ["InstallConfigStore", "Software", "Valve", "Steam", "CompatToolMapping"];
    const INDENT: &str = "\t\t\t\t\t";
    let entry = |n: &u32| {
        // The number is the one that Steam writes for choices of the user.
        format!("{INDENT}\"{n}\"\n{INDENT}{{\n{INDENT}\t\"name\"\t\t\"{TOOL}\"\n{INDENT}\t\"config\"\t\t\"\"\n{INDENT}\t\"priority\"\t\t\"250\"\n{INDENT}}}\n")
    };
    let Some((start, end)) = block(text, &PATH) else {
        let (start, _) = block(text, &PATH[..4])?;
        let entries: String = games.iter().map(entry).collect();
        return Some(format!(
            "{}\n\t\t\t\t\"CompatToolMapping\"\n\t\t\t\t{{\n{entries}\t\t\t\t}}{}", &text[..start], &text[start..]
        ));
    };
    let content = &renamed(&text[start..end])?;
    let chosen = chosen(content)?;
    let is_open = |n: &&u32| chosen.get(*n).is_none_or(|name| name.is_empty());
    let new: Vec<&u32> = games.iter().filter(is_open).collect();
    if new.is_empty() {
        return Some(format!("{}{content}{}", &text[..start], &text[end..]));
    }
    // An empty choice stays there from the past. The first entry for a game counts.
    let entries: String = new.into_iter().map(entry).collect();
    Some(format!("{}\n{}{}", &text[..start], entries.trim_end_matches('\n'), &format!("{content}{}", &text[end..])))
}
/// Replaces the old name of the tool.
fn renamed(content: &str) -> Option<String> {
    let (mut out, mut done) = (String::new(), 0);
    for pair in pieces(content)?.windows(2) {
        let (value, start, end) = &pair[1];
        if pair[0].0 == "\"name\"" && value.trim_matches('"') == OLD_TOOL {
            out += &format!("{}\"{TOOL}\"", &content[done..*start]);
            done = *end;
        }
    }
    Some(out + &content[done..])
}
/// The name of the tool of each game.
fn chosen(content: &str) -> Option<BTreeMap<u32, String>> {
    let all = pieces(content)?;
    let mut out = BTreeMap::new();
    let mut game = None;
    let mut i = 0;
    while i < all.len() {
        if all[i].0 == "}" {
            game = None;
            i += 1;
            continue;
        }
        let (name, value) = (all[i].0.trim_matches('"'), &all.get(i + 1)?.0);
        if value == "{" {
            game = name.parse::<u32>().ok();
        } else if let (Some(game), "name") = (game, name) {
            out.insert(game, value.trim_matches('"').to_string());
        }
        i += 2;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SETTINGS: &str = "\"InstallConfigStore\"\n{\n\t\"Software\"\n\t{\n\t\t\"Valve\"\n\t\t{\n\t\t\t\"Steam\"\n\t\t\t{\n\
        \t\t\t\t\"A\"\t\t\"with \\\" and }\"\n\t\t\t\t\"B\"\n\t\t\t\t{\n\t\t\t\t\t\"C\"\t\t\"1\"\n\t\t\t\t}\n\t\t\t}\n\t\t}\n\t}\n}\n";

    #[test]
    fn launcher_options() {
        assert_eq!(setting("GUNNLOD_RAYS=0"), Some(("GUNNLOD_RAYS", "0")));
        assert!(setting("SUTTUNG_TRACE=+GetCursorPos,+Device::*").is_some());
        for line in ["SUTTUNG_HIDDEN=1", "DYLD_INSERT_LIBRARIES=x", "SUTTUNG_TRACE=$(id)", "GUNNLOD_HUD=0"] {
            assert!(setting(line).is_none());
        }
    }
    #[test]
    fn numbers() {
        assert_eq!(number("480"), Some(480));
        assert_eq!(number("https://store.steampowered.com/app/3357650/PRAGMATA/?l=greek"), Some(3357650));
        assert_eq!(number("https://store.steampowered.com/app/480?a=b"), Some(480));
        assert_eq!(number("https://store.steampowered.com/"), None);
        assert_eq!(number("0"), None);
    }
    #[test]
    fn settings() {
        let path = ["InstallConfigStore", "Software", "Valve", "Steam", "B"];
        let (start, end) = block(SETTINGS, &path).unwrap();
        assert_eq!(SETTINGS[start..end].trim(), "\"C\"\t\t\"1\"");
        assert_eq!(block(SETTINGS, &["InstallConfigStore", "Steam"]), None);

        let mapping = ["InstallConfigStore", "Software", "Valve", "Steam", "CompatToolMapping"];
        let tools = |text: &str| block(text, &mapping).map(|(a, b)| chosen(&text[a..b]).unwrap());
        assert_eq!(tools(SETTINGS), None);
        let one = with_tools(SETTINGS, &[7, 480].into()).unwrap();
        assert_eq!(tools(&one).unwrap(), [(7, TOOL.to_string()), (480, TOOL.to_string())].into());
        // Nothing else has changed.
        assert_eq!(one.len() - SETTINGS.len(), one.split_once("\t\t\t\t\"A\"").unwrap().0.len() - SETTINGS.split_once("\t\t\t\t\"A\"").unwrap().0.len());
        assert!(one.ends_with(SETTINGS.split_once("\t\t\t\t\"A\"").unwrap().1));

        let other = one.replacen(TOOL, "proton", 1);
        let two = with_tools(&other, &[7, 9, 480].into()).unwrap();
        assert_eq!(tools(&two).unwrap(), [(7, "proton".to_string()), (9, TOOL.to_string()), (480, TOOL.to_string())].into());
        assert_eq!(with_tools(&two, &[7, 9, 480].into()).unwrap(), two);
        // The tool had another name in the past.
        let old = two.replace(TOOL, OLD_TOOL);
        assert_ne!(old, two);
        assert_eq!(with_tools(&old, &[7, 9, 480].into()).unwrap(), two);
        assert_eq!(with_tools("\"InstallConfigStore\" {", &[7].into()), None);
    }
}
