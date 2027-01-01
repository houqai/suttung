//! scanf parsing for narrow input.
use crate::ucrt::{c, format::VaList, wide_units};
use std::ffi::{c_char, c_void};

const SECURE: u64 = 0x01;
/// Our own: texts are stored in wide characters, unless the format says otherwise.
pub const WIDE: u64 = 1 << 63;

pub enum Source {
    /// Ends at the length limit or at NUL.
    Memory(*const u8, usize),
    File(*mut c_void),
}

pub struct Input {
    source: Source,
    consumed: usize,
    peeked: Option<Option<u8>>,
}

impl Input {
    pub fn new(source: Source) -> Self {
        Input { source, consumed: 0, peeked: None }
    }
    fn peek(&mut self) -> Option<u8> {
        if let Some(b) = self.peeked {
            return b;
        }
        let b = match &mut self.source {
            Source::Memory(_, 0) => None,
            Source::Memory(p, _) => Some(unsafe { **p }).filter(|&b| b != 0),
            Source::File(f) => u8::try_from(unsafe { c::fgetc(*f) }).ok(),
        };
        self.peeked = Some(b);
        b
    }
    fn skip(&mut self) {
        if self.peek().is_some() {
            if let Source::Memory(p, left) = &mut self.source {
                *p = unsafe { p.add(1) };
                *left -= 1;
            }
            self.consumed += 1;
            self.peeked = None;
        }
    }
    fn skip_space(&mut self) {
        while self.peek().is_some_and(is_space) {
            self.skip();
        }
    }
    /// Takes a byte if it matches and the width allows it.
    fn take(&mut self, width: &mut usize, out: &mut Vec<u8>, ok: impl Fn(u8) -> bool) -> bool {
        match self.peek() {
            Some(b) if *width > 0 && ok(b) => {
                out.push(b);
                *width -= 1;
                self.skip();
                true
            }
            _ => false,
        }
    }
}

impl Drop for Input {
    /// Gives an unused byte back to the file.
    fn drop(&mut self) {
        if let (Source::File(f), Some(Some(b))) = (&self.source, self.peeked) {
            unsafe { c::ungetc(b.into(), *f) };
        }
    }
}

fn is_space(b: u8) -> bool {
    matches!(b, b' ' | 9..=13)
}

fn integer(input: &mut Input, mut width: usize, mut base: u32) -> Option<u64> {
    let mut text = Vec::new();
    let negative = input.peek() == Some(b'-');
    input.take(&mut width, &mut text, |b| b == b'-' || b == b'+');
    text.clear();
    if (base == 0 || base == 16) && input.take(&mut width, &mut text, |b| b == b'0') {
        if input.take(&mut width, &mut Vec::new(), |b| b == b'x' || b == b'X') {
            base = 16;
        } else if base == 0 {
            base = 8;
        }
    }
    let base = if base == 0 { 10 } else { base };
    while input.take(&mut width, &mut text, |b| (b as char).is_digit(base)) {}
    if text.is_empty() {
        return None;
    }
    let v = text.iter().fold(0u64, |v, &b| {
        v.saturating_mul(base.into()).saturating_add((b as char).to_digit(base).unwrap().into())
    });
    Some(if negative { v.wrapping_neg() } else { v })
}

fn float(input: &mut Input, mut width: usize) -> Option<f64> {
    let w = &mut width;
    let mut text = Vec::new();
    input.take(w, &mut text, |b| b == b'-' || b == b'+');
    let start = text.len();
    if input.peek().is_some_and(|b| b.is_ascii_alphabetic()) {
        let mut word = |s: &str| s.bytes().all(|want| input.take(w, &mut text, |b| b.eq_ignore_ascii_case(&want)));
        if word("i") {
            // Once "infi" is read, only "infinity" is valid.
            if !word("nf") || (word("i") && !word("nity")) {
                return None;
            }
        } else if !word("nan") {
            return None;
        }
    } else {
        while input.take(w, &mut text, |b| b.is_ascii_digit()) {}
        input.take(w, &mut text, |b| b == b'.');
        while input.take(w, &mut text, |b| b.is_ascii_digit()) {}
        if text[start..].iter().any(u8::is_ascii_digit) && input.take(w, &mut text, |b| b == b'e' || b == b'E') {
            input.take(w, &mut text, |b| b == b'-' || b == b'+');
            while input.take(w, &mut text, |b| b.is_ascii_digit()) {}
        }
    }
    text.push(0);
    let p = text.as_ptr() as *const c_char;
    let mut end = std::ptr::null_mut();
    let v = unsafe { c::strtod(p, &mut end) };
    // An unfinished number such as "1e" is an error, even though "1" is valid.
    (text.len() > start + 1 && end as usize == p as usize + text.len() - 1).then_some(v)
}

/// Parses the part of `%[...]` after the bracket. Returns the set and its length.
fn char_set(fmt: &[u8]) -> Option<([bool; 256], usize)> {
    let invert = fmt.first() == Some(&b'^');
    let start = invert as usize;
    // A bracket in the first position is an ordinary member.
    let len = fmt.iter().skip(start + 1).position(|&b| b == b']')? + 1;
    let members = &fmt[start..start + len];
    let mut set = [invert; 256];
    let mut i = 0;
    while i < members.len() {
        let (from, to, step) = match members[i..] {
            [a, b'-', b, ..] => (a.min(b), a.max(b), 3),
            [a, ..] => (a, a, 1),
            [] => break,
        };
        for b in from..=to {
            set[b as usize] = !invert;
        }
        i += step;
    }
    Some((set, start + len + 1))
}

/// The result when a number cannot be read: running out of input is reported as such.
fn failed(input: &mut Input, stored: i32, converted: bool) -> i32 {
    if !converted && input.peek().is_none() { -1 } else { stored }
}

/// Returns the number of stored values, or -1 if the input ended before the first one.
pub unsafe fn scan(options: u64, input: &mut Input, fmt: &[u8], mut args: VaList) -> i32 {
    let mut stored = 0;
    let mut converted = false;
    let mut i = 0;
    let at = |i: usize| fmt.get(i).copied().unwrap_or(0);
    let ended = |stored: i32, converted: bool| if converted { stored } else { -1 };

    while i < fmt.len() {
        if is_space(at(i)) {
            input.skip_space();
            i += 1;
            continue;
        }
        if at(i) != b'%' || at(i + 1) == b'%' {
            if at(i) == b'%' {
                input.skip_space();
                i += 1;
            }
            match input.peek() {
                None => return ended(stored, converted),
                Some(b) if b != at(i) => return stored,
                _ => input.skip(),
            }
            i += 1;
            continue;
        }

        i += 1;
        let store = at(i) != b'*';
        i += !store as usize;
        let mut width = 0usize;
        while at(i).is_ascii_digit() {
            width = width.saturating_mul(10).saturating_add((at(i) - b'0') as usize);
            i += 1;
        }
        let limit = if width == 0 { usize::MAX } else { width };

        let (mut size, mut double, mut wide) = (4, false, false);
        loop {
            match (at(i), at(i + 1), at(i + 2)) {
                (b'I', b'6', b'4') => (size, i) = (8, i + 3),
                (b'I', b'3', b'2') => (size, i) = (4, i + 3),
                (b'l', b'l', _) => (size, i) = (8, i + 2),
                (b'h', b'h', _) => (size, i) = (1, i + 2),
                (b'I' | b'z' | b't', ..) => (size, i) = (if narrow::is_on() { 4 } else { 8 }, i + 1),
                (b'j', ..) => (size, i) = (8, i + 1),
                (b'h', ..) => (size, i) = (2, i + 1),
                (b'l' | b'w', ..) => (double, wide, i) = (true, true, i + 1),
                (b'L', ..) => (double, i) = (true, i + 1),
                _ => break,
            }
        }

        wide |= options & WIDE != 0 && size != 2;

        let conv = at(i);
        i += 1;
        if conv == b'n' {
            if store {
                write_int(args.next(), size, input.consumed as u64);
            }
            continue;
        }
        if !matches!(conv, b'c' | b'[') {
            input.skip_space();
        }
        if input.peek().is_none() {
            return ended(stored, converted);
        }

        match conv {
            b'd' | b'u' | b'i' | b'x' | b'X' | b'o' | b'p' => {
                let base = match conv {
                    b'd' | b'u' => 10,
                    b'i' => 0,
                    b'o' => 8,
                    _ => 16,
                };
                let Some(v) = integer(input, limit, base) else { return failed(input, stored, converted) };
                if store {
                    write_int(args.next(), if conv == b'p' { if narrow::is_on() { 4 } else { 8 } } else { size }, v);
                }
            }
            b'e' | b'E' | b'f' | b'F' | b'g' | b'G' | b'a' | b'A' => {
                let Some(v) = float(input, limit) else { return failed(input, stored, converted) };
                if store && double {
                    (args.next() as *mut f64).write_unaligned(v);
                } else if store {
                    (args.next() as *mut f32).write_unaligned(v as f32);
                }
            }
            b's' | b'c' | b'[' => {
                let mut set = [true; 256];
                let mut left = limit;
                match conv {
                    b's' => (0..=255u8).for_each(|b| set[b as usize] = !is_space(b)),
                    b'c' => left = width.max(1),
                    _ => {
                        let Some((s, len)) = char_set(&fmt[i..]) else { return stored };
                        set = s;
                        i += len;
                    }
                }
                let mut text = Vec::new();
                while input.take(&mut left, &mut text, |b| set[b as usize]) {}
                if text.is_empty() || (conv == b'c' && left > 0) {
                    return stored;
                }
                if store {
                    let target = args.next();
                    // The *_s functions pass the buffer size after each buffer.
                    let room = if options & SECURE != 0 { args.next() as u32 as usize } else { usize::MAX };
                    if !write_text(target, &text, conv != b'c', wide, room) {
                        return stored;
                    }
                }
            }
            _ => return stored,
        }
        converted = true;
        stored += store as i32;
    }
    stored
}

unsafe fn write_int(target: u64, size: usize, v: u64) {
    std::ptr::copy_nonoverlapping(v.to_le_bytes().as_ptr(), target as *mut u8, size);
}

/// Returns false, storing an empty string, when the text does not fit.
unsafe fn write_text(target: u64, text: &[u8], terminate: bool, wide: bool, room: usize) -> bool {
    let mut units: Vec<u16> = if wide { wide_units(text) } else { text.iter().map(|&b| b.into()).collect() };
    if terminate {
        units.push(0);
    }
    let fits = units.len() <= room;
    if !fits {
        units = if room > 0 { vec![0] } else { vec![] };
    }
    for (i, u) in units.into_iter().enumerate() {
        if wide {
            (target as *mut u16).add(i).write_unaligned(u);
        } else {
            (target as *mut u8).add(i).write(u as u8);
        }
    }
    fits
}
