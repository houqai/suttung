//! printf formatting with Windows rules: `long` is 32 bits, `%p` is 16 hex digits, and so on.
//!
//! The option for MSVCRT compatibility (0x08: "1.#INF", F and N as size modifiers) is ignored.
//!
//! Text is handled as 16-bit units. For narrow functions each unit holds one byte.
use crate::ucrt::{c, narrow_units, wide_units};
use std::ffi::c_char;

/// Options passed by the inline functions in stdio.h.
pub const LEGACY_VSPRINTF: u64 = 0x01;
pub const STANDARD_SNPRINTF: u64 = 0x02;
const LEGACY_WIDE_SPECIFIERS: u64 = 0x04;
const THREE_DIGIT_EXPONENTS: u64 = 0x10;
const STANDARD_ROUNDING: u64 = 0x20;
/// Not from Windows: arguments may have numbers, as in `%2$s`. Each one takes a slot, so its place is known.
pub const POSITIONS: u64 = 1 << 63;

/// The arguments of the program: a pointer to slots of 8 bytes, or of 4 bytes in programs of 32 bits.
pub struct VaList(pub *const u64);
impl VaList {
    /// The argument with a number, which starts at 1, or the next one.
    unsafe fn take(&mut self, position: Option<usize>) -> u64 {
        match position {
            Some(n) if narrow::is_on() => (self.0 as *const u32).add(n - 1).read_unaligned().into(),
            Some(n) => self.0.add(n - 1).read_unaligned(),
            None => self.next(),
        }
    }
    /// The same for 64 bits, which are two slots in programs of 32 bits. Numbers of arguments do not work with that.
    unsafe fn take_wide(&mut self, position: Option<usize>) -> u64 {
        let low = self.take(position);
        if narrow::is_on() { low | self.take(position.map(|n| n + 1)) << 32 } else { low }
    }
    /// The next pointer or number of up to 32 bits.
    pub unsafe fn next(&mut self) -> u64 {
        if narrow::is_on() {
            let at = self.0 as *const u32;
            self.0 = at.add(1) as *const u64;
            return at.read_unaligned().into();
        }
        let v = self.0.read_unaligned();
        self.0 = self.0.add(1);
        v
    }
}

#[derive(Default)]
struct Spec {
    left: bool,
    plus: bool,
    space: bool,
    alt: bool,
    zero: bool,
    width: usize,
    precision: Option<usize>,
}

impl Spec {
    /// Pads `prefix + body`. Zeros go between the two.
    fn emit(&self, out: &mut Vec<u16>, prefix: &str, body: &[u16], zero_pad: bool) {
        let pad = self.width.saturating_sub(prefix.len() + body.len());
        let spaces = |out: &mut Vec<u16>| out.extend(std::iter::repeat_n(b' ' as u16, pad));
        if !self.left && !zero_pad {
            spaces(out);
        }
        out.extend(prefix.bytes().map(u16::from));
        if !self.left && zero_pad {
            out.extend(std::iter::repeat_n(b'0' as u16, pad));
        }
        out.extend_from_slice(body);
        if self.left {
            spaces(out);
        }
    }

    fn sign(&self, negative: bool) -> &'static str {
        match (negative, self.plus, self.space) {
            (true, ..) => "-",
            (_, true, _) => "+",
            (_, _, true) => " ",
            _ => "",
        }
    }

    fn integer(&self, out: &mut Vec<u16>, prefix: &str, mut digits: String) {
        if self.precision == Some(0) && digits == "0" {
            digits.clear();
        }
        if let Some(p) = self.precision {
            digits.insert_str(0, &"0".repeat(p.saturating_sub(digits.len())));
        }
        self.emit(out, prefix, &ascii(&digits), self.zero && self.precision.is_none());
    }

    unsafe fn float(&self, out: &mut Vec<u16>, options: u64, conv: u8, value: f64) {
        let sign = self.sign(value.is_sign_negative());
        if !value.is_finite() {
            const QUIET: u64 = 1 << 51;
            let bits = value.to_bits();
            let text = if value.is_infinite() {
                "inf"
            } else if bits & QUIET == 0 {
                "nan(snan)"
            } else if bits == 0xfff8 << 48 {
                "nan(ind)" // the result of an invalid operation, such as 0/0
            } else {
                "nan"
            };
            let text = if conv.is_ascii_uppercase() { text.to_uppercase() } else { text.into() };
            return self.emit(out, sign, &ascii(&text), false);
        }

        let half_even = options & STANDARD_ROUNDING != 0;
        let mut prefix = String::from(sign);
        let text = if conv.eq_ignore_ascii_case(&b'a') {
            prefix += "0x"; // goes before zero padding
            hex_float(value.abs(), self.precision.unwrap_or(13), self.alt, half_even)
        } else {
            let mut text = decimal_float(value.abs(), conv, self.precision.unwrap_or(6), self.alt, half_even);
            if options & THREE_DIGIT_EXPONENTS != 0 {
                if let Some(e) = text.find(['e', 'E']) {
                    let digits = text.len() - e - 2;
                    text.insert_str(e + 2, &"0".repeat(3usize.saturating_sub(digits)));
                }
            }
            text
        };
        if conv == b'A' {
            return self.emit(out, &prefix.to_uppercase(), &ascii(&text.to_uppercase()), self.zero);
        }
        self.emit(out, &prefix, &ascii(&text), self.zero);
    }
}

/// Mantissa and exponent of %a, without the "0x".
fn hex_float(value: f64, precision: usize, alt: bool, half_even: bool) -> String {
    const FRACTION_BITS: usize = 52;
    let bits = value.to_bits();
    let fraction = bits & ((1 << FRACTION_BITS) - 1);
    let (mut mantissa, exponent) = match (bits >> FRACTION_BITS) as i64 {
        0 if fraction == 0 => (0, 0),
        0 => (fraction, -1022),
        e => (fraction | 1 << FRACTION_BITS, e - 1023),
    };
    let digits = precision.min(FRACTION_BITS / 4);
    let dropped = FRACTION_BITS - digits * 4;
    if dropped > 0 {
        let rest = mantissa & ((1 << dropped) - 1);
        let half = 1 << (dropped - 1);
        mantissa >>= dropped;
        if rest > half || (rest == half && (!half_even || mantissa & 1 == 1)) {
            mantissa += 1;
        }
    }
    let mut text = format!("{:x}", mantissa >> (digits * 4));
    if precision > 0 || alt {
        text.push('.');
    }
    if digits > 0 {
        text += &format!("{:0digits$x}", mantissa & ((1 << (digits * 4)) - 1));
    }
    text += &"0".repeat(precision - digits);
    text + &format!("p{exponent:+}")
}

unsafe fn host_format(value: f64, conv: u8, precision: usize, alt: bool) -> String {
    // The flag '-' does nothing without a width, so it stands for "no flag".
    let format = [b'%', if alt { b'#' } else { b'-' }, b'.', b'*', conv, 0];
    let format = format.as_ptr() as *const c_char;
    let precision = precision as i32;
    let len = c::snprintf(std::ptr::null_mut(), 0, format, precision, value).max(0) as usize;
    let mut buf = vec![0u8; len + 1];
    c::snprintf(buf.as_mut_ptr() as *mut c_char, buf.len(), format, precision, value);
    buf.pop();
    String::from_utf8(buf).unwrap_or_default()
}

/// %e, %f and %g. macOS rounds an exact half to the even digit, Windows rounds it up.
unsafe fn decimal_float(value: f64, conv: u8, precision: usize, alt: bool, half_even: bool) -> String {
    let general = conv.eq_ignore_ascii_case(&b'g');
    if half_even || value == 0.0 || !half_rounds_down(value, conv, precision) {
        let text = host_format(value, conv, precision, alt);
        // macOS keeps zeros that %g must drop, if it had to round an exact half: "1.00e+08".
        let (mantissa, exponent) = text.split_at(text.find(['e', 'E']).unwrap_or(text.len()));
        if general && !alt && mantissa.contains('.') {
            return format!("{}{exponent}", mantissa.trim_end_matches('0').trim_end_matches('.'));
        }
        return text;
    }
    // The last digit is even, so adding one never carries. '#' keeps that digit in %g.
    let mut text = host_format(value, conv, precision, alt || general).into_bytes();
    let end = text.iter().position(|b| matches!(b, b'e' | b'E')).unwrap_or(text.len());
    if let Some(last) = text[..end].iter().rposition(u8::is_ascii_digit) {
        text[last] += 1;
        if general && !alt && text.get(last + 1) == Some(&b'.') {
            text.remove(last + 1);
        }
    }
    String::from_utf8(text).unwrap_or_default()
}

/// Is the value exactly halfway between two results, with an even digit below?
unsafe fn half_rounds_down(value: f64, conv: u8, precision: usize) -> bool {
    // No double has more significant digits than this.
    const MAX_DIGITS: usize = 767;
    let exact = host_format(value, b'e', MAX_DIGITS, false);
    let (mantissa, exponent) = exact.split_once('e').unwrap_or((&exact, "0"));
    // Index of the first dropped significant digit.
    let dropped = match conv.to_ascii_lowercase() {
        b'f' => exponent.parse().unwrap_or(0i64) + precision as i64 + 1,
        b'g' => precision.max(1) as i64,
        _ => precision as i64 + 1,
    };
    let Ok(dropped) = usize::try_from(dropped) else { return false };
    if dropped >= MAX_DIGITS {
        return false;
    }
    let digits: Vec<u8> = mantissa.bytes().filter(u8::is_ascii_digit).collect();
    digits[dropped] == b'5'
        && digits[dropped + 1..].iter().all(|&b| b == b'0')
        && (dropped == 0 || digits[dropped - 1] % 2 == 0)
}

fn ascii(s: &str) -> Vec<u16> {
    s.bytes().map(u16::from).collect()
}

/// Reads a string argument, converted to the units of the output.
unsafe fn string(p: u64, wide_arg: bool, wide_out: bool, limit: Option<usize>) -> Vec<u16> {
    let limit = limit.unwrap_or(usize::MAX);
    if p == 0 {
        return ascii("(null)").into_iter().take(limit).collect();
    }
    if wide_arg {
        let p = p as *const u16;
        let len = (0..limit).take_while(|&i| *p.add(i) != 0).count();
        let text = std::slice::from_raw_parts(p, len);
        if wide_out {
            return text.to_vec();
        }
        // The precision counts output bytes, and never splits a character.
        let mut out = Vec::new();
        for ch in char::decode_utf16(text.iter().copied()) {
            let units = narrow_units(ch.unwrap_or(char::REPLACEMENT_CHARACTER));
            if out.len() + units.len() > limit {
                break;
            }
            out.extend(units);
        }
        out
    } else {
        let p = p as *const u8;
        let len = (0..limit).take_while(|&i| *p.add(i) != 0).count();
        let text = std::slice::from_raw_parts(p, len);
        if wide_out {
            wide_units(text)
        } else {
            text.iter().map(|&b| b.into()).collect()
        }
    }
}

/// Returns None for a malformed format, which Windows treats as an invalid parameter.
pub unsafe fn format(options: u64, fmt: &[u16], wide: bool, mut args: VaList) -> Option<Vec<u16>> {
    let mut out = Vec::new();
    let mut i = 0;
    // Characters outside ASCII never match a specifier.
    let at = |i: usize| fmt.get(i).map_or(0, |&u| u8::try_from(u).unwrap_or(0xff));

    while i < fmt.len() {
        if at(i) != b'%' {
            out.push(fmt[i]);
            i += 1;
            continue;
        }
        i += 1;
        if at(i) == b'%' {
            out.push(b'%' as u16);
            i += 1;
            continue;
        }

        // The number of an argument, if there is one at this place.
        let position = |i: &mut usize| {
            let len = (*i..fmt.len()).take_while(|&i| at(i).is_ascii_digit()).count();
            if options & POSITIONS == 0 || at(*i + len) != b'$' {
                return None;
            }
            let digits = (*i..*i + len).map(|i| at(i) as char).collect::<String>();
            let n = digits.parse().ok().filter(|n| (1..=100).contains(n))?;
            *i += len + 1;
            Some(n)
        };
        let value_at = position(&mut i);

        let mut spec = Spec::default();
        loop {
            match at(i) {
                b'-' => spec.left = true,
                b'+' => spec.plus = true,
                b' ' => spec.space = true,
                b'#' => spec.alt = true,
                b'0' => spec.zero = true,
                _ => break,
            }
            i += 1;
        }
        let number = |i: &mut usize| {
            let mut n = 0usize;
            while at(*i).is_ascii_digit() {
                n = n.saturating_mul(10).saturating_add((at(*i) - b'0') as usize);
                *i += 1;
            }
            (n <= i32::MAX as usize).then_some(n)
        };
        if at(i) == b'*' {
            i += 1;
            let w = args.take(position(&mut i)) as i32;
            spec.left |= w < 0;
            spec.width = w.unsigned_abs() as usize;
        }
        // A number after the asterisk replaces it.
        if spec.width == 0 || at(i).is_ascii_digit() {
            spec.width = number(&mut i)?;
        }
        if at(i) == b'.' {
            i += 1;
            spec.precision = if at(i) == b'*' {
                i += 1;
                usize::try_from(args.take(position(&mut i)) as i32).ok()
            } else {
                Some(number(&mut i)?)
            };
        }

        // Size in bits for integers; `short`/`long` select the character type.
        let (mut bits, mut short, mut long, mut natural) = (32, false, false, false);
        loop {
            match (at(i), at(i + 1), at(i + 2)) {
                (b'I', b'6', b'4') => (bits, i) = (64, i + 3),
                (b'I', b'3', b'2') => (bits, i) = (32, i + 3),
                (b'l', b'l', _) => (bits, i) = (64, i + 2),
                (b'h', b'h', _) => (bits, short, i) = (8, true, i + 2),
                (b'I' | b'z' | b't', ..) => (bits, i) = (usize::BITS / if narrow::is_on() { 2 } else { 1 }, i + 1),
                (b'j', ..) => (bits, i) = (64, i + 1),
                (b'h', ..) => (bits, short, i) = (16, true, i + 1),
                (b'l' | b'w', ..) => (long, i) = (true, i + 1),
                (b'T', ..) => (natural, i) = (true, i + 1), // the width of the function
                (b'L', ..) => i += 1,                       // long double is double
                _ => break,
            }
        }

        let conv = at(i);
        i += 1;
        // With legacy specifiers %s means "same width as the function"; in standard C it is narrow.
        let wide_default = match conv {
            _ if natural => wide,
            b's' | b'c' => wide && options & LEGACY_WIDE_SPECIFIERS != 0,
            b'Z' => !(wide && options & LEGACY_WIDE_SPECIFIERS != 0),
            _ => !wide, // %S and %C are the opposite width
        };
        let wide_arg = long || (!short && wide_default);

        match conv {
            b'd' | b'i' => {
                let v = if bits == 64 { args.take_wide(value_at) } else { args.take(value_at) };
                let v = (v as i64) << (64 - bits) >> (64 - bits);
                spec.integer(&mut out, spec.sign(v < 0), v.unsigned_abs().to_string());
            }
            b'u' | b'o' | b'x' | b'X' => {
                let v = if bits == 64 { args.take_wide(value_at) } else { args.take(value_at) };
                let v = v << (64 - bits) >> (64 - bits);
                let (prefix, mut digits) = match conv {
                    b'u' => ("", v.to_string()),
                    b'o' => ("", format!("{v:o}")),
                    b'x' => ("0x", format!("{v:x}")),
                    _ => ("0X", format!("{v:X}")),
                };
                if conv == b'o' && spec.alt {
                    if v == 0 {
                        spec.precision = spec.precision.filter(|&p| p > 0);
                    } else if spec.precision.is_none_or(|p| p <= digits.len()) {
                        digits.insert(0, '0');
                    }
                }
                spec.integer(&mut out, if spec.alt && v != 0 { prefix } else { "" }, digits);
            }
            b'p' => {
                let digits = format!("{:01$X}", args.take(value_at), if narrow::is_on() { 8 } else { 16 });
                spec.emit(&mut out, "", &ascii(&digits), false);
            }
            b'e' | b'E' | b'f' | b'F' | b'g' | b'G' | b'a' | b'A' => {
                spec.float(&mut out, options, conv, f64::from_bits(args.take_wide(value_at)));
            }
            b'c' | b'C' => {
                let v = args.take(value_at);
                let units = match (wide_arg, wide) {
                    (true, true) => vec![v as u16],
                    (true, false) => narrow_units(char::from_u32(v as u16 as u32).unwrap_or('?')),
                    (false, true) => wide_units(&[v as u8]),
                    (false, false) => vec![v as u8 as u16],
                };
                spec.emit(&mut out, "", &units, false);
            }
            b's' | b'S' => {
                let text = string(args.take(value_at), wide_arg, wide, spec.precision);
                spec.emit(&mut out, "", &text, false);
            }
            b'Z' => {
                // ANSI_STRING or UNICODE_STRING: a length in bytes, then a pointer at offset 8.
                let p = args.take(value_at) as *const u16;
                let (len, text) = if p.is_null() { (0, 0) } else { (*p as usize, *(p.add(4) as *const u64)) };
                let len = if wide_arg { len / 2 } else { len };
                let limit = if text == 0 { None } else { Some(len.min(spec.precision.unwrap_or(len))) };
                let text = string(text, wide_arg, wide, limit);
                spec.emit(&mut out, "", &text, false);
            }
            _ => return None, // includes %n, which Windows disables by default
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn print(options: u64, fmt: &str, value: f64) -> String {
        let args = [value.to_bits()];
        let out = unsafe { format(options, &ascii(fmt), false, VaList(args.as_ptr())) };
        String::from_utf16(&out.unwrap()).unwrap()
    }

    #[test]
    fn halves_round_up_unless_standard() {
        for (fmt, value, up, even) in [
            ("%.0f", 2.5, "3", "2"),
            ("%.0f", 0.5, "1", "0"),
            ("%.0f", 1.5, "2", "2"),
            ("%.2f", 0.125, "0.13", "0.12"),
            ("%.2f", 1.005, "1.00", "1.00"), // slightly below the half
            ("%.0e", 25.0, "3e+01", "2e+01"),
            ("%.3g", 100.5, "101", "100"),
            ("%.3g", 100500000.0, "1.01e+08", "1e+08"),
            ("%.1a", 1.03125, "0x1.1p+0", "0x1.0p+0"),
        ] {
            assert_eq!(print(0, fmt, value), up, "{fmt} {value}");
            assert_eq!(print(STANDARD_ROUNDING, fmt, value), even, "{fmt} {value}");
        }
    }
}
