//! Turns the text of a shader into words, and carries out the lines that start with `#`.
use super::Result;
use std::collections::HashMap;
use std::rc::Rc;

/// Where something is in the text.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Spot {
    /// The number in the list of names of files.
    pub file: u32,
    pub line: u32,
    pub column: u32,
}
/// What is wrong with a shader.
#[derive(Clone, Debug)]
pub struct Error {
    pub spot: Spot,
    pub text: String,
    /// A loop can be written out in full, and then it may work.
    pub needs_constant: bool,
}
pub fn error<T>(spot: Spot, text: impl Into<String>) -> Result<T> {
    Err(Error { spot, text: text.into(), needs_constant: false })
}

#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    Name(Rc<str>),
    /// As it is written.
    Number(Rc<str>),
    Text(Rc<str>),
    Sign(&'static str),
    End,
}
#[derive(Clone, Debug)]
pub struct Word {
    pub kind: Kind,
    pub spot: Spot,
    /// It is the first one in its line.
    is_first: bool,
    has_space: bool,
    /// The name of a macro inside of itself. It stays as it is.
    is_final: bool,
}
impl Word {
    pub fn is(&self, sign: &str) -> bool {
        matches!(&self.kind, Kind::Sign(s) if *s == sign)
    }
    pub fn name(&self) -> Option<&str> {
        match &self.kind {
            Kind::Name(name) => Some(name),
            _ => None,
        }
    }
    fn text(&self) -> String {
        match &self.kind {
            Kind::Name(t) | Kind::Number(t) => t.to_string(),
            Kind::Text(t) => format!("\"{}\"", t.replace('\\', "\\\\").replace('"', "\\\"")),
            Kind::Sign(s) => s.to_string(),
            Kind::End => String::new(),
        }
    }
}

/// Longer ones come first.
const SIGNS: [&str; 51] = [
    "<<=", ">>=", "...", "##", "++", "--", "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=", "==", "!=", "<=", ">=", "&&", "||",
    "<<", ">>", "::", "->", "#", "+", "-", "*", "/", "%", "&", "|", "^", "~", "!", "=", "<", ">", "?", ":", ";", ",", ".", "(",
    ")", "[", "]", "{", "}", "@", "\\",
];

/// Splits a text. Comments are gone afterwards, and lines that end with a backslash go on in the next one.
fn split(text: &[u8], file: u32) -> Result<Vec<Word>> {
    let mut words = Vec::new();
    let (mut i, mut line, mut start) = (0, 1, 0);
    let (mut is_first, mut has_space) = (true, false);
    let at = |i: usize| text.get(i).copied().unwrap_or(0);
    let is_letter = |c: u8| c.is_ascii_alphanumeric() || c == b'_' || c >= 0x80;
    while i < text.len() && text[i] != 0 {
        let c = text[i];
        let spot = Spot { file, line, column: (i - start + 1) as u32 };
        if c == b'\n' {
            (i, line, start, is_first) = (i + 1, line + 1, i + 1, true);
            continue;
        }
        if c == b'\\' && (at(i + 1) == b'\n' || at(i + 1) == b'\r' && at(i + 2) == b'\n') {
            i += if at(i + 1) == b'\n' { 2 } else { 3 };
            (line, start, has_space) = (line + 1, i, true);
            continue;
        }
        if c.is_ascii_whitespace() || c == 0xb || i == 0 && text.starts_with(b"\xef\xbb\xbf") {
            i += if c == 0xef { 3 } else { 1 };
            has_space = true;
            continue;
        }
        if c == b'/' && at(i + 1) == b'/' {
            while i < text.len() && text[i] != b'\n' {
                if text[i] == b'\\' && at(i + 1) == b'\n' {
                    (i, line) = (i + 1, line + 1);
                }
                i += 1;
            }
            continue;
        }
        if c == b'/' && at(i + 1) == b'*' {
            i += 2;
            while i < text.len() && !(text[i] == b'*' && at(i + 1) == b'/') {
                if text[i] == b'\n' {
                    (line, start) = (line + 1, i + 1);
                }
                i += 1;
            }
            i += 2;
            has_space = true;
            continue;
        }
        let from = i;
        let part = |from: usize, to: usize| -> Rc<str> { String::from_utf8_lossy(&text[from..to]).into() };
        let kind = if c.is_ascii_digit() || c == b'.' && at(i + 1).is_ascii_digit() {
            i = end_of_number(text, i);
            Kind::Number(part(from, i))
        } else if is_letter(c) {
            while i < text.len() && is_letter(text[i]) {
                i += 1;
            }
            Kind::Name(part(from, i))
        } else if c == b'"' || c == b'\'' {
            let mut all = Vec::new();
            i += 1;
            while i < text.len() && text[i] != c && text[i] != b'\n' {
                if text[i] == b'\\' {
                    i += 1;
                    all.push(match at(i) {
                        b'n' => b'\n',
                        b't' => b'\t',
                        b'r' => b'\r',
                        other => other,
                    });
                } else {
                    all.push(text[i]);
                }
                i += 1;
            }
            i += 1;
            Kind::Text(String::from_utf8_lossy(&all).into())
        } else {
            let Some(sign) = SIGNS.iter().find(|s| text[i..].starts_with(s.as_bytes())) else {
                return error(spot, format!("unexpected character '{}'", c as char));
            };
            i += sign.len();
            Kind::Sign(sign)
        };
        words.push(Word { kind, spot, is_first, has_space, is_final: false });
        (is_first, has_space) = (false, false);
    }
    Ok(words)
}
fn end_of_number(text: &[u8], mut i: usize) -> usize {
    let at = |i: usize| text.get(i).copied().unwrap_or(0);
    if at(i) == b'0' && at(i + 1) | 32 == b'x' {
        i += 2;
        while at(i).is_ascii_hexdigit() {
            i += 1;
        }
    } else {
        while at(i).is_ascii_digit() {
            i += 1;
        }
        // In `1.xxx` the dot belongs to the swizzle.
        if at(i) == b'.' && !(at(i + 1).is_ascii_alphabetic() && !matches!(at(i + 1) | 32, b'e' | b'f' | b'h' | b'l')) {
            i += 1;
            while at(i).is_ascii_digit() {
                i += 1;
            }
        }
        let sign = matches!(at(i + 1), b'+' | b'-') as usize;
        if at(i) | 32 == b'e' && at(i + 1 + sign).is_ascii_digit() {
            i += 1 + sign;
            while at(i).is_ascii_digit() {
                i += 1;
            }
        }
    }
    while matches!(at(i) | 32, b'u' | b'l' | b'f' | b'h') {
        i += 1;
    }
    i
}

#[derive(Clone)]
struct Macro {
    /// None without parentheses.
    parameters: Option<Vec<Rc<str>>>,
    body: Vec<Word>,
}
/// Finds the text for `#include`. It gets the name, whether that was in quotes, and the file that asks.
pub type Include<'a> = dyn FnMut(&str, bool, Option<u32>) -> Option<Vec<u8>> + 'a;

pub struct Preprocessor<'a, 'b> {
    macros: HashMap<Rc<str>, Macro>,
    pub files: Vec<String>,
    include: &'a mut Include<'b>,
    out: Vec<Word>,
    depth: u32,
}
/// Words that a macro gives are looked at again, and so are those of its parameters.
const DEEPEST: u32 = 200;

impl<'a, 'b> Preprocessor<'a, 'b> {
    pub fn new(name: &str, include: &'a mut Include<'b>) -> Self {
        Preprocessor { macros: HashMap::new(), files: vec![name.to_owned()], include, out: Vec::new(), depth: 0 }
    }
    /// A macro that the program gives.
    pub fn define(&mut self, name: &str, body: &str) -> Result<()> {
        let body = split(body.as_bytes(), 0)?;
        self.macros.insert(name.into(), Macro { parameters: None, body });
        Ok(())
    }
    /// All words of the text, with what it includes, and the names of the files. Errors come with these names too.
    pub fn run(mut self, text: &[u8]) -> std::result::Result<(Vec<Word>, Vec<String>), (Error, Vec<String>)> {
        if let Err(e) = self.file(text, 0) {
            return Err((e, self.files));
        }
        let spot = self.out.last().map_or(Spot::default(), |w| w.spot);
        self.out.push(Word { kind: Kind::End, spot, is_first: true, has_space: false, is_final: true });
        Ok((self.out, self.files))
    }
    fn file(&mut self, text: &[u8], file: u32) -> Result<()> {
        /// Whether this part is used, whether one before it was, and whether `#else` has been there.
        struct Part {
            is_used: bool,
            was_used: bool,
            has_else: bool,
        }
        let words = split(text, file)?;
        let mut parts: Vec<Part> = Vec::new();
        let mut usual: Vec<Word> = Vec::new();
        let mut i = 0;
        // `#line` moves all numbers after it.
        let (mut shift, mut place) = (0i64, file);
        while i < words.len() {
            let end = (i + 1..words.len()).find(|n| words[*n].is_first).unwrap_or(words.len());
            let line = &words[i..end];
            i = end;
            let is_used = parts.iter().all(|p| p.is_used);
            if !line[0].is("#") {
                if is_used {
                    usual.extend(line.iter().cloned().map(|mut w| {
                        w.spot.line = (i64::from(w.spot.line) + shift) as u32;
                        w.spot.file = place;
                        w
                    }));
                }
                continue;
            }
            let Some(name) = line.get(1).and_then(Word::name) else { continue };
            let (spot, rest) = (line[0].spot, &line[2..]);
            match name {
                "if" | "ifdef" | "ifndef" => {
                    let yes = is_used && match name {
                        "if" => self.condition(rest, spot)?,
                        _ => self.macros.contains_key(rest.first().and_then(Word::name).unwrap_or("")) == (name == "ifdef"),
                    };
                    parts.push(Part { is_used: yes, was_used: yes || !is_used, has_else: false });
                    continue;
                }
                "elif" | "else" | "endif" => {
                    let Some(mut part) = parts.pop() else { return error(spot, format!("unexpected #{name}")) };
                    if name == "endif" {
                        continue;
                    }
                    if part.has_else {
                        return error(spot, format!("unexpected #{name} after #else"));
                    }
                    part.is_used = !part.was_used && (name == "else" || self.condition(rest, spot)?);
                    part.was_used |= part.is_used;
                    part.has_else = name == "else";
                    parts.push(part);
                    continue;
                }
                _ if !is_used => continue,
                _ => {}
            }
            // What came before uses the macros as they were.
            self.expand_to_end(std::mem::take(&mut usual))?;
            match name {
                "define" => self.read_define(rest, spot)?,
                "undef" => {
                    self.macros.remove(rest.first().and_then(Word::name).unwrap_or(""));
                }
                "include" => self.read_include(rest, spot, file)?,
                "error" => {
                    let text: Vec<String> = rest.iter().map(Word::text).collect();
                    return error(spot, format!("user defined error: {}", text.join(" ")));
                }
                "line" => {
                    let rest = self.expand(rest.to_vec())?;
                    if let Some(Kind::Number(n)) = rest.first().map(|w| &w.kind) {
                        shift = n.parse::<i64>().unwrap_or(1) - i64::from(spot.line) - 1;
                    }
                    if let Some(Kind::Text(name)) = rest.get(1).map(|w| &w.kind) {
                        self.files.push(name.to_string());
                        place = self.files.len() as u32 - 1;
                    }
                }
                // The parser sees these as a name with a sign in front of it.
                "pragma" => {
                    let words: Vec<&str> = rest.iter().filter_map(Word::name).collect();
                    if let ["pack_matrix", order] = words[..] {
                        let kind = Kind::Name(format!("#pragma {order}").into());
                        self.out.push(Word { kind, spot, is_first: true, has_space: false, is_final: true });
                    }
                }
                _ => return error(spot, format!("invalid preprocessor command '{name}'")),
            }
        }
        if !parts.is_empty() {
            return error(words.last().map_or(Spot::default(), |w| w.spot), "#if without #endif");
        }
        self.expand_to_end(usual)
    }
    fn expand_to_end(&mut self, words: Vec<Word>) -> Result<()> {
        let words = self.expand(words)?;
        self.out.extend(words);
        Ok(())
    }
    fn read_define(&mut self, rest: &[Word], spot: Spot) -> Result<()> {
        let Some(Kind::Name(name)) = rest.first().map(|w| w.kind.clone()) else { return error(spot, "#define needs a name") };
        let mut body = 1;
        let parameters = match rest.get(1) {
            Some(w) if w.is("(") && !w.has_space => {
                let Some(end) = rest.iter().position(|w| w.is(")")) else { return error(spot, "a macro without ')'") };
                body = end + 1;
                Some(rest[2..end].iter().filter_map(|w| match &w.kind {
                    Kind::Name(n) => Some(n.clone()),
                    _ => None,
                }).collect())
            }
            _ => None,
        };
        self.macros.insert(name, Macro { parameters, body: rest[body..].to_vec() });
        Ok(())
    }
    fn read_include(&mut self, rest: &[Word], spot: Spot, from: u32) -> Result<()> {
        let rest = self.expand(rest.to_vec())?;
        let (name, is_local) = match rest.first() {
            Some(Word { kind: Kind::Text(name), .. }) => (name.to_string(), true),
            Some(w) if w.is("<") => {
                let name = rest[1..].iter().take_while(|w| !w.is(">")).map(|w| format!("{}{}", if w.has_space { " " } else { "" }, w.text()));
                (name.collect::<String>(), false)
            }
            _ => return error(spot, "#include needs a name"),
        };
        self.depth += 1;
        if self.depth > 64 {
            return error(spot, format!("'{name}' includes itself"));
        }
        let Some(text) = (self.include)(&name, is_local, Some(from)) else {
            return error(spot, format!("failed to open source file: '{name}'"));
        };
        self.files.push(name);
        self.file(&text, self.files.len() as u32 - 1)?;
        self.depth -= 1;
        (self.include)("", false, None);
        Ok(())
    }

    /// Puts the bodies of macros in their places.
    fn expand(&mut self, words: Vec<Word>) -> Result<Vec<Word>> {
        let mut out = Vec::with_capacity(words.len());
        let mut active = Vec::new();
        self.expand_into(words, &mut active, &mut out, 0)?;
        Ok(out)
    }
    fn expand_into(&self, words: Vec<Word>, active: &mut Vec<Rc<str>>, out: &mut Vec<Word>, depth: u32) -> Result<()> {
        let mut i = 0;
        while i < words.len() {
            let word = &words[i];
            i += 1;
            let Kind::Name(name) = &word.kind else {
                out.push(word.clone());
                continue;
            };
            if depth > DEEPEST {
                return error(word.spot, "macros lie too deep in each other");
            }
            if &**name == "__LINE__" {
                out.push(Word { kind: Kind::Number(word.spot.line.to_string().into()), ..word.clone() });
                continue;
            }
            if &**name == "__FILE__" {
                out.push(Word { kind: Kind::Text(self.files[word.spot.file as usize].as_str().into()), ..word.clone() });
                continue;
            }
            let found = self.macros.get(name).filter(|_| !word.is_final);
            let Some(known) = found.filter(|_| !active.contains(name)) else {
                out.push(Word { is_final: word.is_final || found.is_some(), ..word.clone() });
                continue;
            };
            let mut body = match &known.parameters {
                None => pasted(known.body.clone()),
                Some(_) if !words.get(i).is_some_and(|w| w.is("(")) => {
                    out.push(word.clone());
                    continue;
                }
                Some(parameters) => {
                    let (arguments, end) = arguments(&words, i, word.spot)?;
                    i = end;
                    self.with_arguments(known, parameters, arguments, active, depth)?
                }
            };
            for w in &mut body {
                w.spot = word.spot;
            }
            if let Some(first) = body.first_mut() {
                (first.has_space, first.is_first) = (word.has_space, word.is_first);
            }
            // The body can end with the name of a macro whose parentheses come after this one.
            let ends_open = body.last().and_then(Word::name).is_some_and(|n| {
                self.macros.get(n).is_some_and(|m| m.parameters.is_some()) && words.get(i).is_some_and(|w| w.is("("))
            });
            if ends_open {
                body.extend_from_slice(&words[i..]);
                i = words.len();
            }
            active.push(name.clone());
            let result = self.expand_into(body, active, out, depth + 1);
            active.pop();
            result?;
        }
        Ok(())
    }
    fn with_arguments(
        &self, known: &Macro, parameters: &[Rc<str>], arguments: Vec<Vec<Word>>, active: &mut Vec<Rc<str>>, depth: u32,
    ) -> Result<Vec<Word>> {
        let of = |w: &Word| {
            let name = w.name()?;
            parameters.iter().position(|p| &**p == name)
        };
        let empty = Vec::new();
        let argument = |n: usize| arguments.get(n).unwrap_or(&empty);
        let mut body = Vec::new();
        let list = &known.body;
        let mut i = 0;
        while i < list.len() {
            let w = &list[i];
            if w.is("#") {
                if let Some(n) = list.get(i + 1).and_then(of) {
                    let text: String =
                        argument(n).iter().map(|w| format!("{}{}", if w.has_space { " " } else { "" }, w.text())).collect();
                    body.push(Word { kind: Kind::Text(text.trim().into()), ..w.clone() });
                    i += 2;
                    continue;
                }
            }
            match of(w) {
                // Next to ## a parameter stays as it was given.
                Some(n) if i > 0 && list[i - 1].is("##") || list.get(i + 1).is_some_and(|w| w.is("##")) => {
                    body.extend(argument(n).iter().cloned());
                }
                Some(n) => {
                    let from = body.len();
                    self.expand_into(argument(n).clone(), active, &mut body, depth + 1)?;
                    if let Some(first) = body.get_mut(from) {
                        first.has_space = w.has_space;
                    }
                }
                None => body.push(w.clone()),
            }
            i += 1;
        }
        Ok(pasted(body))
    }

    /// The value of the expression behind `#if`.
    fn condition(&mut self, rest: &[Word], spot: Spot) -> Result<bool> {
        let mut words = Vec::new();
        let mut i = 0;
        while i < rest.len() {
            if rest[i].name() == Some("defined") {
                let has_sign = rest.get(i + 1).is_some_and(|w| w.is("("));
                let name = rest.get(i + 1 + has_sign as usize).and_then(Word::name).unwrap_or("");
                let n = self.macros.contains_key(name) as u32;
                words.push(Word { kind: Kind::Number(n.to_string().into()), ..rest[i].clone() });
                i += if has_sign { 4 } else { 2 };
            } else {
                words.push(rest[i].clone());
                i += 1;
            }
        }
        let words = self.expand(words)?;
        let mut at = 0;
        let value = calculate(&words, &mut at, 0, spot)?;
        if at < words.len() {
            return error(spot, "syntax error in the condition of #if");
        }
        Ok(value != 0)
    }
}

/// Joins words with ## between them.
fn pasted(words: Vec<Word>) -> Vec<Word> {
    if !words.iter().any(|w| w.is("##")) {
        return words;
    }
    let mut out: Vec<Word> = Vec::new();
    let mut i = 0;
    while i < words.len() {
        if words[i].is("##") && !out.is_empty() && i + 1 < words.len() {
            let left = out.pop().unwrap();
            let text = left.text() + &words[i + 1].text();
            if let Ok(joined) = split(text.as_bytes(), left.spot.file) {
                out.extend(joined.into_iter().map(|w| Word { spot: left.spot, is_first: false, ..w }));
            }
            i += 2;
            continue;
        }
        if !words[i].is("##") {
            out.push(words[i].clone());
        }
        i += 1;
    }
    out
}
/// What is in the parentheses that begin at `i`, and where they end.
fn arguments(words: &[Word], i: usize, spot: Spot) -> Result<(Vec<Vec<Word>>, usize)> {
    let mut all = vec![Vec::new()];
    let mut depth = 0;
    for (n, w) in words.iter().enumerate().skip(i) {
        match &w.kind {
            Kind::Sign("(" | "[" | "{") => {
                depth += 1;
                if depth == 1 {
                    continue;
                }
            }
            Kind::Sign(")" | "]" | "}") => {
                depth -= 1;
                if depth == 0 {
                    return Ok((all, n + 1));
                }
            }
            Kind::Sign(",") if depth == 1 => {
                all.push(Vec::new());
                continue;
            }
            _ => {}
        }
        all.last_mut().unwrap().push(w.clone());
    }
    error(spot, "the parameters of a macro have no end")
}

/// Whole numbers as in C: 017, 0x1F, 12u.
pub fn whole_number(text: &str) -> Option<u64> {
    let text = text.trim_end_matches(['u', 'U', 'l', 'L']);
    if let Some(hex) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        return u64::from_str_radix(hex, 16).ok();
    }
    if text.len() > 1 && text.starts_with('0') { u64::from_str_radix(text, 8).ok() } else { text.parse().ok() }
}
/// How strong a sign binds. 0 for those that are not between two values.
pub fn strength(sign: &str) -> u32 {
    match sign {
        "||" => 1,
        "&&" => 2,
        "|" => 3,
        "^" => 4,
        "&" => 5,
        "==" | "!=" => 6,
        "<" | ">" | "<=" | ">=" => 7,
        "<<" | ">>" => 8,
        "+" | "-" => 9,
        "*" | "/" | "%" => 10,
        _ => 0,
    }
}
pub fn combine(sign: &str, a: i64, b: i64) -> i64 {
    match sign {
        "||" => (a != 0 || b != 0) as i64,
        "&&" => (a != 0 && b != 0) as i64,
        "|" => a | b,
        "^" => a ^ b,
        "&" => a & b,
        "==" => (a == b) as i64,
        "!=" => (a != b) as i64,
        "<" => (a < b) as i64,
        ">" => (a > b) as i64,
        "<=" => (a <= b) as i64,
        ">=" => (a >= b) as i64,
        "<<" => a.wrapping_shl(b as u32),
        ">>" => a.wrapping_shr(b as u32),
        "+" => a.wrapping_add(b),
        "-" => a.wrapping_sub(b),
        "*" => a.wrapping_mul(b),
        "/" => a.checked_div(b).unwrap_or(0),
        _ => a.checked_rem(b).unwrap_or(0),
    }
}
fn calculate(words: &[Word], at: &mut usize, least: u32, spot: Spot) -> Result<i64> {
    let Some(word) = words.get(*at) else { return error(spot, "the condition of #if is not complete") };
    *at += 1;
    let mut value = match &word.kind {
        Kind::Number(n) => match whole_number(n) {
            Some(n) => n as i64,
            None => n.trim_end_matches(['f', 'F', 'h', 'H']).parse::<f64>().unwrap_or(0.0) as i64,
        },
        Kind::Name(n) => (&**n == "true") as i64,
        Kind::Sign("(") => {
            let value = calculate(words, at, 0, spot)?;
            if !words.get(*at).is_some_and(|w| w.is(")")) {
                return error(spot, "a ')' is missing in the condition of #if");
            }
            *at += 1;
            value
        }
        Kind::Sign("!") => (calculate(words, at, 11, spot)? == 0) as i64,
        Kind::Sign("-") => -calculate(words, at, 11, spot)?,
        Kind::Sign("+") => calculate(words, at, 11, spot)?,
        Kind::Sign("~") => !calculate(words, at, 11, spot)?,
        _ => return error(spot, "syntax error in the condition of #if"),
    };
    while let Some(Kind::Sign(sign)) = words.get(*at).map(|w| &w.kind) {
        if *sign == "?" && least == 0 {
            *at += 1;
            let yes = calculate(words, at, 0, spot)?;
            *at += 1;
            let no = calculate(words, at, 0, spot)?;
            value = if value != 0 { yes } else { no };
            continue;
        }
        let strength = strength(sign);
        if strength == 0 || strength <= least {
            break;
        }
        *at += 1;
        let right = calculate(words, at, strength, spot)?;
        value = combine(sign, value, right);
    }
    Ok(value)
}

/// The words as text again, for programs that only want the preprocessor.
pub fn print(words: &[Word], files: &[String]) -> String {
    let mut out = String::new();
    let (mut line, mut file) = (1, u32::MAX);
    for w in words {
        if matches!(w.kind, Kind::End) {
            break;
        }
        if w.spot.file != file || w.spot.line < line || w.spot.line > line + 8 {
            if !out.is_empty() {
                out.push('\n');
            }
            out += &format!("#line {} \"{}\"\n", w.spot.line, files[w.spot.file as usize].replace('\\', "\\\\"));
            (line, file) = (w.spot.line, w.spot.file);
        }
        while line < w.spot.line {
            out.push('\n');
            line += 1;
        }
        if w.has_space || !w.is_first && !out.ends_with(['\n', ' ']) && matches!(w.kind, Kind::Name(_) | Kind::Number(_)) {
            out.push(' ');
        }
        out += &w.text();
    }
    out.push('\n');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(text: &str) -> String {
        let mut include = |name: &str, _: bool, _: Option<u32>| (name == "a.h").then(|| b"#define FROM_A 7\n".to_vec());
        let words = Preprocessor::new("test", &mut include).run(text.as_bytes()).map_err(|(e, _)| e.text);
        match words {
            Ok((words, _)) => words.iter().map(Word::text).collect::<Vec<_>>().join(" ").trim().to_owned(),
            Err(e) => e,
        }
    }
    #[test]
    fn macros() {
        assert_eq!(run("#define A 1\n#define B(x, y) (x + y * A)\nB(2, B(3, 4))"), "( 2 + ( 3 + 4 * 1 ) * 1 )");
        assert_eq!(run("#define JOIN(a, b) a##b\n#define SHOW(a) #a\nJOIN(tex, 2) SHOW(x + 1)"), "tex2 \"x + 1\"");
        assert_eq!(run("#define f(x) x f\nf(1)(2)"), "1 f ( 2 )");
        assert_eq!(run("#define T(n) Texture2D t##n : register(t##n)\nT(3);"), "Texture2D t3 : register ( t3 ) ;");
        assert_eq!(run("#include \"a.h\"\nFROM_A"), "7");
    }
    #[test]
    fn conditions() {
        assert_eq!(run("#if defined(A) || 2 * 3 == 6 && !0\nyes\n#else\nno\n#endif"), "yes");
        assert_eq!(run("#define A 2\n#if A == 1\none\n#elif A == 2\ntwo\n#else\nmore\n#endif"), "two");
        assert_eq!(run("#ifdef X\n#if 1\na\n#else\nb\n#endif\n#else\nc\n#endif"), "c");
        assert_eq!(run("#if 1"), "#if without #endif");
    }
    #[test]
    fn numbers() {
        assert_eq!(run("1.0f 1.xxx 0x1Fu .5 2.e-3h 1.f // gone\n/* gone */ 3"), "1.0f 1 . xxx 0x1Fu .5 2.e-3h 1.f 3");
    }
}
