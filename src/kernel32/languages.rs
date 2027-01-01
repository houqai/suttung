//! The languages that programs can ask about, and the old code pages.
//!
//! The user always has American English and UTF-8. But programs also name other languages: the runtime of C++
//! looks for "japanese" among all languages of Windows, and ends the program if it is not there. And old files
//! have texts in code pages such as 932. macOS converts those.
use std::ffi::c_void;

pub struct Language {
    pub name: &'static str,
    /// LCID
    pub number: u32,
    pub language: &'static str,
    pub country: &'static str,
    /// The names with three letters: that of Windows, and those of ISO 639 and ISO 3166.
    pub windows: &'static str,
    pub iso_language: &'static str,
    pub iso_country: &'static str,
    pub code_page: &'static str,
    /// The code page of the console.
    pub old_code_page: &'static str,
    pub decimal: &'static str,
    pub thousands: &'static str,
}
#[rustfmt::skip]
const fn language(
    name: &'static str, number: u32, [language, country]: [&'static str; 2],
    [windows, iso_language, iso_country]: [&'static str; 3], [code_page, old_code_page]: [&'static str; 2],
    [decimal, thousands]: [&'static str; 2],
) -> Language {
    Language { name, number, language, country, windows, iso_language, iso_country, code_page, old_code_page, decimal, thousands }
}
/// The first one is that of the user.
pub static LANGUAGES: [Language; 43] = [
    language("en-US", 0x409, ["English", "United States"], ["ENU", "eng", "USA"], ["65001", "65001"], [".", ","]),
    language("ar-SA", 0x401, ["Arabic", "Saudi Arabia"], ["ARA", "ara", "SAU"], ["1256", "720"], [".", ","]),
    language("bg-BG", 0x402, ["Bulgarian", "Bulgaria"], ["BGR", "bul", "BGR"], ["1251", "866"], [",", "\u{a0}"]),
    language("ca-ES", 0x403, ["Catalan", "Spain"], ["CAT", "cat", "ESP"], ["1252", "850"], [",", "."]),
    language("zh-TW", 0x404, ["Chinese", "Taiwan"], ["CHT", "zho", "TWN"], ["950", "950"], [".", ","]),
    language("cs-CZ", 0x405, ["Czech", "Czechia"], ["CSY", "ces", "CZE"], ["1250", "852"], [",", "\u{a0}"]),
    language("da-DK", 0x406, ["Danish", "Denmark"], ["DAN", "dan", "DNK"], ["1252", "850"], [",", "."]),
    language("de-DE", 0x407, ["German", "Germany"], ["DEU", "deu", "DEU"], ["1252", "850"], [",", "."]),
    language("el-GR", 0x408, ["Greek", "Greece"], ["ELL", "ell", "GRC"], ["1253", "737"], [",", "."]),
    language("es-ES", 0xc0a, ["Spanish", "Spain"], ["ESN", "spa", "ESP"], ["1252", "850"], [",", "."]),
    language("fi-FI", 0x40b, ["Finnish", "Finland"], ["FIN", "fin", "FIN"], ["1252", "850"], [",", "\u{a0}"]),
    language("fr-FR", 0x40c, ["French", "France"], ["FRA", "fra", "FRA"], ["1252", "850"], [",", "\u{202f}"]),
    language("he-IL", 0x40d, ["Hebrew", "Israel"], ["HEB", "heb", "ISR"], ["1255", "862"], [".", ","]),
    language("hu-HU", 0x40e, ["Hungarian", "Hungary"], ["HUN", "hun", "HUN"], ["1250", "852"], [",", "\u{a0}"]),
    language("it-IT", 0x410, ["Italian", "Italy"], ["ITA", "ita", "ITA"], ["1252", "850"], [",", "."]),
    language("ja-JP", 0x411, ["Japanese", "Japan"], ["JPN", "jpn", "JPN"], ["932", "932"], [".", ","]),
    language("ko-KR", 0x412, ["Korean", "Korea"], ["KOR", "kor", "KOR"], ["949", "949"], [".", ","]),
    language("nl-NL", 0x413, ["Dutch", "Netherlands"], ["NLD", "nld", "NLD"], ["1252", "850"], [",", "."]),
    language("nb-NO", 0x414, ["Norwegian Bokm\u{e5}l", "Norway"], ["NOR", "nob", "NOR"], ["1252", "850"], [",", "\u{a0}"]),
    language("pl-PL", 0x415, ["Polish", "Poland"], ["PLK", "pol", "POL"], ["1250", "852"], [",", "\u{a0}"]),
    language("pt-BR", 0x416, ["Portuguese", "Brazil"], ["PTB", "por", "BRA"], ["1252", "850"], [",", "."]),
    language("ro-RO", 0x418, ["Romanian", "Romania"], ["ROM", "ron", "ROU"], ["1250", "852"], [",", "."]),
    language("ru-RU", 0x419, ["Russian", "Russia"], ["RUS", "rus", "RUS"], ["1251", "866"], [",", "\u{a0}"]),
    language("hr-HR", 0x41a, ["Croatian", "Croatia"], ["HRV", "hrv", "HRV"], ["1250", "852"], [",", "."]),
    language("sk-SK", 0x41b, ["Slovak", "Slovakia"], ["SKY", "slk", "SVK"], ["1250", "852"], [",", "\u{a0}"]),
    language("sv-SE", 0x41d, ["Swedish", "Sweden"], ["SVE", "swe", "SWE"], ["1252", "850"], [",", "\u{a0}"]),
    language("th-TH", 0x41e, ["Thai", "Thailand"], ["THA", "tha", "THA"], ["874", "874"], [".", ","]),
    language("tr-TR", 0x41f, ["Turkish", "T\u{fc}rkiye"], ["TRK", "tur", "TUR"], ["1254", "857"], [",", "."]),
    language("id-ID", 0x421, ["Indonesian", "Indonesia"], ["IND", "ind", "IDN"], ["1252", "850"], [",", "."]),
    language("uk-UA", 0x422, ["Ukrainian", "Ukraine"], ["UKR", "ukr", "UKR"], ["1251", "866"], [",", "\u{a0}"]),
    language("sl-SI", 0x424, ["Slovenian", "Slovenia"], ["SLV", "slv", "SVN"], ["1250", "852"], [",", "."]),
    language("et-EE", 0x425, ["Estonian", "Estonia"], ["ETI", "est", "EST"], ["1257", "775"], [",", "\u{a0}"]),
    language("lv-LV", 0x426, ["Latvian", "Latvia"], ["LVI", "lav", "LVA"], ["1257", "775"], [",", "\u{a0}"]),
    language("lt-LT", 0x427, ["Lithuanian", "Lithuania"], ["LTH", "lit", "LTU"], ["1257", "775"], [",", "\u{a0}"]),
    language("vi-VN", 0x42a, ["Vietnamese", "Vietnam"], ["VIT", "vie", "VNM"], ["1258", "1258"], [",", "."]),
    language("zh-CN", 0x804, ["Chinese", "China"], ["CHS", "zho", "CHN"], ["936", "936"], [".", ","]),
    language("de-CH", 0x807, ["German", "Switzerland"], ["DES", "deu", "CHE"], ["1252", "850"], [".", "\u{2019}"]),
    language("en-GB", 0x809, ["English", "United Kingdom"], ["ENG", "eng", "GBR"], ["1252", "850"], [".", ","]),
    language("es-MX", 0x80a, ["Spanish", "Mexico"], ["ESM", "spa", "MEX"], ["1252", "850"], [".", ","]),
    language("pt-PT", 0x816, ["Portuguese", "Portugal"], ["PTG", "por", "PRT"], ["1252", "850"], [",", "\u{a0}"]),
    language("zh-HK", 0xc04, ["Chinese", "Hong Kong SAR"], ["ZHH", "zho", "HKG"], ["950", "950"], [".", ","]),
    language("en-AU", 0xc09, ["English", "Australia"], ["ENA", "eng", "AUS"], ["1252", "850"], [".", ","]),
    language("en-CA", 0x1009, ["English", "Canada"], ["ENC", "eng", "CAN"], ["1252", "850"], [".", ","]),
];
pub const USER: &Language = &LANGUAGES[0];

/// The whole name has to fit: "ja-JP", in any case, and also with "_".
pub fn by_name(name: &str) -> Option<&'static Language> {
    let name = name.replace('_', "-");
    LANGUAGES.iter().find(|l| l.name.eq_ignore_ascii_case(&name))
}
/// The numbers 0, 0x400, 0x800 and 0x1000 stand for the user, for the computer and for a language without a number.
pub fn by_number(number: u32) -> Option<&'static Language> {
    match number & 0xfffff {
        0 | 0x400 | 0x800 | 0x1000 => Some(USER),
        n => LANGUAGES.iter().find(|l| l.number == n),
    }
}
impl Language {
    /// What differs between languages. None stands for the answer that American English has.
    pub fn about(&self, what: u32) -> Option<String> {
        if self.number == USER.number {
            return None;
        }
        let (short, place) = self.name.split_once('-')?;
        Some(match what & !0x8000_0000 {
            0x01 | 0x09 => format!("{:04x}", self.number),
            0x02 | 0x72 | 0x73 => format!("{} ({})", self.language, self.country),
            0x03 => self.windows.into(),
            0x04 | 0x1001 => self.language.into(),
            0x06 | 0x08 | 0x1002 => self.country.into(),
            0x07 | 0x68 => self.iso_country.into(),
            0x0b => self.old_code_page.into(),
            0x1004 => self.code_page.into(),
            0x0e | 0x16 => self.decimal.into(),
            0x0f | 0x17 => self.thousands.into(),
            0x59 => short.into(),
            0x5a => place.into(),
            0x5c => self.name.into(),
            0x5d | 0x67 => self.iso_language.into(),
            0x6d => short.into(),
            _ => return None,
        })
    }
}

// --- Code pages ---

type Raw = *const c_void;
#[repr(C)]
#[derive(Clone, Copy)]
struct Range {
    start: isize,
    len: isize,
}
#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFStringConvertWindowsCodepageToEncoding(page: u32) -> u32;
    fn CFStringIsEncodingAvailable(encoding: u32) -> u8;
    fn CFStringCreateWithBytes(allocator: Raw, bytes: *const u8, len: isize, encoding: u32, external: u8) -> Raw;
    fn CFStringCreateWithCharacters(allocator: Raw, text: *const u16, len: isize) -> Raw;
    fn CFStringGetLength(s: Raw) -> isize;
    fn CFStringGetCharacters(s: Raw, range: Range, out: *mut u16);
    fn CFStringGetBytes(
        s: Raw, range: Range, encoding: u32, loss: u8, external: u8, out: *mut u8, room: isize, used: *mut isize,
    ) -> isize;
    fn CFRelease(s: Raw);
}
const UTF8: u32 = 65001;
/// The code pages that are not UTF-8 here. 0, 1 and 3 are those of the user, and 2 is for Macs.
fn encoding(page: u32) -> Option<u32> {
    if matches!(page, 0 | 1 | 3 | UTF8) {
        return None;
    }
    unsafe {
        const INVALID: u32 = u32::MAX;
        // These two are not known by their numbers.
        const LATIN_1: u32 = 0x201;
        let encoding = if page == 28591 { LATIN_1 } else { CFStringConvertWindowsCodepageToEncoding(page) };
        (encoding != INVALID && CFStringIsEncodingAvailable(encoding) != 0).then_some(encoding)
    }
}
/// Texts of 16 or 32 bits have no code page for these functions.
pub fn is_known(page: u32) -> bool {
    page == UTF8 || (!matches!(page, 0..=3 | 1200 | 1201 | 12000 | 12001) && encoding(page).is_some())
}
/// How many bytes the longest character has, and the ranges of bytes that start one with two bytes.
pub fn shape(page: u32) -> (u32, &'static [u8]) {
    match page {
        0 | 1 | 3 | UTF8 | 54936 => (4, &[]),
        932 => (2, &[0x81, 0x9f, 0xe0, 0xfc]),
        936 | 949 | 950 => (2, &[0x81, 0xfe]),
        1361 => (2, &[0x84, 0xd3, 0xd8, 0xde, 0xe0, 0xf9]),
        _ => (1, &[]),
    }
}
pub fn is_lead_byte(page: u32, byte: u8) -> bool {
    shape(page).1.chunks(2).any(|r| (r[0]..=r[1]).contains(&byte))
}

/// Text of a code page. None if it is UTF-8, which the caller knows best, or ASCII, which is the same everywhere.
/// The error is for bytes that are no characters, if `is_strict`.
pub fn decode(page: u32, text: &[u8], is_strict: bool) -> Option<Result<Vec<u16>, ()>> {
    let encoding = encoding(page)?;
    if text.is_ascii() {
        return None;
    }
    let convert = |bytes: &[u8]| unsafe {
        let s = CFStringCreateWithBytes(std::ptr::null(), bytes.as_ptr(), bytes.len() as isize, encoding, 0);
        if s.is_null() {
            return None;
        }
        let len = CFStringGetLength(s);
        let mut units = vec![0; len as usize];
        CFStringGetCharacters(s, Range { start: 0, len }, units.as_mut_ptr());
        CFRelease(s);
        Some(units)
    };
    if let Some(units) = convert(text) {
        return Some(Ok(units));
    }
    if is_strict {
        return Some(Err(()));
    }
    // One character after the other, so that only the wrong ones are lost.
    const REPLACEMENT: u16 = 0x30fb; // what Windows takes for Japanese
    let (mut units, mut rest) = (Vec::new(), text);
    while let Some(first) = rest.first() {
        let len = if is_lead_byte(page, *first) { rest.len().min(2) } else { 1 };
        let unknown = if page == 932 { REPLACEMENT } else if len == 1 { (*first).into() } else { b'?'.into() };
        units.extend(convert(&rest[..len]).unwrap_or_else(|| vec![unknown]));
        rest = &rest[len..];
    }
    Some(Ok(units))
}
/// The other way round, with `loss` for characters that the code page does not have. Also tells whether there were any.
pub fn encode(page: u32, text: &[u16], loss: u8) -> Option<(Vec<u8>, bool)> {
    let encoding = encoding(page)?;
    if text.iter().all(|u| *u < 0x80) {
        return None;
    }
    unsafe {
        let s = CFStringCreateWithCharacters(std::ptr::null(), text.as_ptr(), text.len() as isize);
        if s.is_null() {
            return None;
        }
        let all = Range { start: 0, len: text.len() as isize };
        let mut out = vec![0; text.len() * 4];
        let mut used = 0;
        // Without a byte for losses it stops at the first one.
        let done = CFStringGetBytes(s, all, encoding, 0, 0, out.as_mut_ptr(), out.len() as isize, &mut used);
        let is_lossy = done != all.len;
        if is_lossy {
            CFStringGetBytes(s, all, encoding, loss.max(1), 0, out.as_mut_ptr(), out.len() as isize, &mut used);
        }
        CFRelease(s);
        out.truncate(used as usize);
        Some((out, is_lossy))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_pages() {
        let text: Vec<u16> = "日本 a".encode_utf16().collect();
        let japanese = [0x93, 0xfa, 0x96, 0x7b, b' ', b'a'];
        assert_eq!(decode(932, &japanese, true), Some(Ok(text.clone())));
        assert_eq!(encode(932, &text, b'?'), Some((japanese.to_vec(), false)));
        assert_eq!(encode(1252, &[0xe9, 0x65e5], b'?'), Some((vec![0xe9, b'?'], true)));
        assert_eq!(decode(1252, &[0xe9], true), Some(Ok(vec![0xe9])));
        assert!(decode(UTF8, &[0xe9], true).is_none() && decode(932, b"abc", true).is_none());
        assert!(is_known(932) && is_known(1252) && is_known(UTF8) && !is_known(1200) && !is_known(4711));
    }

    #[test]
    fn languages_have_numbers_of_their_own() {
        for (i, one) in LANGUAGES.iter().enumerate() {
            assert!(LANGUAGES[..i].iter().all(|l| l.number != one.number && l.name != one.name));
            assert!(is_known(one.code_page.parse().unwrap()), "{}", one.code_page);
        }
        assert_eq!(by_name("JA_jp").unwrap().about(0x1001).unwrap(), "Japanese");
    }
}
