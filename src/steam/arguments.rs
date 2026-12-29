//! The arguments of a game, as its makers have written them for Windows.
//!
//! In Linux, Steam starts everything through a shell. There a backslash takes away the meaning of the
//! character after it, so `/c=..\ /x` arrives as one argument with a space, and without the backslash.
//! What Steam knows about the game has the original.
use super::library;
use std::path::{Path, PathBuf};

/// `args` starts with the program.
pub fn restore(args: &mut Vec<String>) {
    let number = |name: &str| std::env::var(name).ok()?.parse().ok();
    let (Some(game), Some(home)) = (number("SteamAppId"), std::env::var_os("HOME")) else { return };
    let told = std::env::var_os("STEAM_COMPAT_CLIENT_INSTALL_PATH").map(PathBuf::from);
    let folders = told.into_iter().chain([Path::new(&home).join("Library/Application Support/Steam")]);
    let Some(folder) = folders.map(|f| f.join("appcache/appinfo")).find(|f| f.is_dir()) else { return };
    let known = library::arguments(&folder, game);
    if let Some(new) = args.get(1..).and_then(|received| original(received, &known)) {
        args.splice(1.., new);
    }
}
/// The arguments for Windows, if they are known. The user may have added some at the end.
fn original(received: &[String], known: &[String]) -> Option<Vec<String>> {
    let fits = known.iter().filter_map(|text| {
        let list = split_like_shell(text)?;
        received.starts_with(&list).then_some((text, list.len()))
    });
    let (text, len) = fits.max_by_key(|(_, len)| *len)?;
    let mut new = split_like_windows(text);
    new.extend_from_slice(&received[len..]);
    Some(new)
}

/// None if a quote has no end.
fn split_like_shell(text: &str) -> Option<Vec<String>> {
    let (mut all, mut now) = (Vec::new(), None::<String>);
    let mut quote = None;
    let mut letters = text.chars().peekable();
    while let Some(c) = letters.next() {
        match (c, quote) {
            (' ' | '\t' | '\n', None) => all.extend(now.take()),
            ('"' | '\'', None) => {
                quote = Some(c);
                now.get_or_insert_default();
            }
            (c, Some(q)) if c == q => quote = None,
            ('\\', None) => now.get_or_insert_default().push(letters.next()?),
            ('\\', Some('"')) if letters.peek().is_some_and(|n| "\"\\$`".contains(*n)) => {
                now.get_or_insert_default().push(letters.next()?);
            }
            _ => now.get_or_insert_default().push(c),
        }
    }
    all.extend(now);
    quote.is_none().then_some(all)
}
/// Backslashes only mean something in front of a quote.
fn split_like_windows(text: &str) -> Vec<String> {
    let (mut all, mut now) = (Vec::new(), None::<String>);
    let (mut is_quoted, mut backslashes) = (false, 0);
    for c in text.chars() {
        match c {
            '\\' => backslashes += 1,
            '"' => {
                let now = now.get_or_insert_default();
                now.extend(std::iter::repeat_n('\\', backslashes / 2));
                if backslashes % 2 == 1 { now.push('"') } else { is_quoted = !is_quoted }
                backslashes = 0;
            }
            _ => {
                if backslashes > 0 {
                    now.get_or_insert_default().extend(std::iter::repeat_n('\\', backslashes));
                    backslashes = 0;
                }
                if !is_quoted && (c == ' ' || c == '\t') {
                    all.extend(now.take());
                } else {
                    now.get_or_insert_default().push(c);
                }
            }
        }
    }
    if backslashes > 0 {
        now.get_or_insert_default().extend(std::iter::repeat_n('\\', backslashes));
    }
    all.extend(now);
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(items: &[&str]) -> Vec<String> {
        items.iter().map(|i| i.to_string()).collect()
    }
    #[test]
    fn splitting() {
        assert_eq!(split_like_shell(r#"/c=..\ /x "a b" 'c\d' e\\f"#), Some(list(&["/c=.. /x", "a b", r"c\d", r"e\f"])));
        assert_eq!(split_like_shell("\"a"), None);
        assert_eq!(split_like_windows(r#"/c=..\ /x  "a b" c\"d "e\\" f\\g"#), list(&[r"/c=..\", "/x", "a b", "c\"d", r"e\", r"f\\g"]));
        assert_eq!(split_like_windows(r"a\"), list(&[r"a\"]));
    }
    #[test]
    fn restoring() {
        let known = list(&["", r"/c=..\ /x", r"/c=..\ /x /y", "\"broken"]);
        assert_eq!(original(&list(&["/c=.. /x", "/y", "-mine"]), &known), Some(list(&[r"/c=..\", "/x", "/y", "-mine"])));
        assert_eq!(original(&list(&["/c=.. /x", "-mine"]), &known), Some(list(&[r"/c=..\", "/x", "-mine"])));
        assert_eq!(original(&list(&["-mine"]), &known), Some(list(&["-mine"])));
        assert_eq!(original(&list(&["-mine"]), &[]), None);
    }
}
