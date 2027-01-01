//! `pointer!(name)` is `name as unsafe extern "win64" fn(_, _) -> _`, with as many places as the function has
//! parameters. Rust can tell the types of these on its own, but not how many there are, and only a pointer
//! can be given to code that works for every kind of function. So this looks into the source files.
use proc_macro::{Delimiter, TokenStream, TokenTree};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// The number of parameters by the name of the function, for each file that has one with this name.
type Known = HashMap<String, Vec<(PathBuf, Count)>>;
/// None for functions without a frame of their own, which take their parameters in ways that no type shows.
type Count = Option<usize>;

#[proc_macro]
pub fn pointer(input: TokenStream) -> TokenStream {
    let text = input.to_string();
    match find(input) {
        Ok(Some(count)) => typed(&text, count).parse().unwrap(),
        Ok(None) => error(&format!("`{text}` does not show its parameters")),
        Err(problem) => error(&problem),
    }
}
/// `slot!(name)` is the function for programs of 32 bits, or None if its type does not show the parameters.
#[proc_macro]
pub fn slot(input: TokenStream) -> TokenStream {
    let text = input.to_string();
    match find(input) {
        Ok(Some(count)) => format!("::narrow::Signature::slot({})", typed(&text, count)).parse().unwrap(),
        Ok(None) => "None".parse().unwrap(),
        Err(problem) => error(&problem),
    }
}
fn typed(text: &str, count: usize) -> String {
    format!("({text} as unsafe extern \"win64\" fn({}) -> _)", "_,".repeat(count))
}
fn find(input: TokenStream) -> Result<Count, String> {
    let text = input.to_string();
    // The path may name types after the function, as in `query::<Device>`.
    let path = text.split("::<").next().unwrap_or(&text).split(":: <").next().unwrap_or(&text);
    let name = path.rsplit("::").next().unwrap_or(path).trim().trim_start_matches('(').trim();
    let here = first_file(input.clone());
    static KNOWN: OnceLock<Known> = OnceLock::new();
    let known = KNOWN.get_or_init(|| {
        let mut known = Known::new();
        let root = std::env::var_os("CARGO_MANIFEST_DIR").map(PathBuf::from).unwrap_or_default();
        read_folder(&root.join("src"), &mut known);
        known
    });
    let found = known.get(name).map_or(&[][..], |v| v);
    // The one in this file, or else in the folder, is meant if there are several.
    let same_file = here.as_ref().and_then(|here| found.iter().find(|(file, _)| file.ends_with(here) || here.ends_with(file)));
    let mut near = found.iter().filter(|(file, _)| {
        let folders = here.as_ref().and_then(|h| h.parent()).zip(file.parent());
        folders.is_some_and(|(a, b)| a.ends_with(b) || b.ends_with(a))
    });
    let same_folder = near.next().filter(|_| near.next().is_none());
    match (same_file.or(same_folder), found) {
        (Some((_, n)), _) => Ok(*n),
        (None, [(_, first), rest @ ..]) if rest.iter().all(|(_, n)| n == first) => Ok(*first),
        (None, []) => Err(format!("no function `{name}` with the convention of Windows")),
        _ => Err(format!("functions with the name `{name}` have different parameters")),
    }
}
fn error(text: &str) -> TokenStream {
    format!("compile_error!({text:?})").parse().unwrap()
}
/// Where the name was written. It may be inside of a group that a macro has made.
fn first_file(input: TokenStream) -> Option<PathBuf> {
    input.into_iter().find_map(|token| match token {
        TokenTree::Group(g) if g.delimiter() != Delimiter::Brace => first_file(g.stream()),
        token => token.span().local_file(),
    })
}

fn read_folder(folder: &Path, known: &mut Known) {
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            read_folder(&path, known);
        } else if path.extension().is_some_and(|e| e == "rs") {
            let text = std::fs::read_to_string(&path).unwrap_or_default();
            for (name, count) in functions(&text) {
                known.entry(name).or_default().push((path.clone(), count));
            }
        }
    }
}
/// The names and numbers of parameters of all functions with the convention of Windows. Those that a macro makes
/// need a comment: `// parameters: 2 Name Other`, or `none` instead of the number for those without types.
fn functions(text: &str) -> Vec<(String, Count)> {
    const COMMENT: &str = "// parameters: ";
    let mut all = with_source(text);
    for line in text.lines().filter_map(|l| l.trim_start().strip_prefix(COMMENT)) {
        let mut words = line.split_whitespace();
        let count = words.next().and_then(|n| n.parse().ok());
        all.extend(words.map(|name| (name.to_owned(), count)));
    }
    all
}
fn with_source(text: &str) -> Vec<(String, Count)> {
    const START: &str = "extern \"win64\" fn ";
    text.match_indices(START).filter_map(|(at, _)| {
        let rest = &text[at + START.len()..];
        let len = rest.find(|c: char| !c.is_alphanumeric() && c != '_')?;
        // Types of the function itself come before the parameters.
        let list = &rest[len..];
        let open = if list.starts_with('<') { closing(list)? + 1 } else { 0 };
        let list = list[open..].strip_prefix('(')?;
        // The attribute is in one of the lines right before.
        let before = &text[..at];
        let is_naked = before.rfind("naked").is_some_and(|n| !before[n..].contains(['{', '}', ';']));
        (len > 0).then(|| (rest[..len].to_owned(), (!is_naked).then(|| count(list))))
    }).collect()
}
/// Where the angle bracket at the start is closed.
fn closing(text: &str) -> Option<usize> {
    let mut depth = 0;
    let mut before = ' ';
    text.char_indices().find_map(|(i, c)| {
        depth += match c {
            '<' => 1,
            '>' if before != '-' => -1,
            _ => 0,
        };
        before = c;
        (depth == 0).then_some(i)
    })
}
/// Counts the parameters up to the closing bracket: each one has a colon that is not part of `::`.
fn count(list: &str) -> usize {
    let (mut depth, mut is_waiting, mut n) = (0, true, 0);
    let mut chars = list.chars().peekable();
    let mut before = ' ';
    while let Some(c) = chars.next() {
        match c {
            '/' if chars.peek() == Some(&'/') => while chars.next().is_some_and(|c| c != '\n') {},
            '(' | '[' | '<' => depth += 1,
            ')' if depth == 0 => break,
            ')' | ']' => depth -= 1,
            '>' if before != '-' => depth -= 1,
            ',' if depth == 0 => is_waiting = true,
            c if !c.is_whitespace() && is_waiting => {
                n += 1;
                is_waiting = false;
            }
            _ => {}
        }
        before = c;
    }
    n
}

#[cfg(test)]
mod tests {
    #[test]
    fn parameters() {
        let text = "unsafe extern \"win64\" fn A(a: u32, // one, two\n b: *const (A, B), f: fn(u32, u32) -> u8,\n) -> u32 {}\n\
            extern \"win64\" fn B<T: C<D>>() {} type F = unsafe extern \"win64\" fn(usize);\n\
            #[unsafe(naked)]\npub unsafe extern \"win64\" fn C() {}";
        assert_eq!(super::functions(text), [("A".to_owned(), Some(3)), ("B".to_owned(), Some(0)), ("C".to_owned(), None)]);
    }
}
