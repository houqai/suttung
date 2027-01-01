//! Calendar times, time zones, languages and kinds of characters. The user always has American English.
use super::languages::{self, Language, LANGUAGES};
use super::system::{copy_or_size, wide};
use super::{fail, input, output, str_a, str_w,Bool, UNIX_EPOCH};
use super::{ERROR_INSUFFICIENT_BUFFER, ERROR_INVALID_PARAMETER};
use crate::modules::api;
use std::ffi::{c_char, c_int, c_long};

const ENGLISH: u32 = 0x409;
const UTF8: u32 = 65001;

api! {
    GetSystemTime GetLocalTime GetSystemTimePreciseAsFileTime FileTimeToSystemTime SystemTimeToFileTime CompareFileTime
    FileTimeToLocalFileTime LocalFileTimeToFileTime SystemTimeToTzSpecificLocalTime TzSpecificLocalTimeToSystemTime
    GetTimeZoneInformation GetDynamicTimeZoneInformation
    FileTimeToDosDateTime DosDateTimeToFileTime EnumCalendarInfoA EnumCalendarInfoExEx GetCalendarInfoEx EnumDateFormatsExEx EnumTimeFormatsEx GetDateFormatA GetTimeFormatA
    GetDateFormatW GetDateFormatEx GetTimeFormatW GetTimeFormatEx GetNumberFormatW GetNumberFormatEx
    GetCurrencyFormatW GetCurrencyFormatEx
    GetACP GetOEMCP GetCPInfo GetCPInfoExW IsValidCodePage AreFileApisANSI
    GetThreadLocale SetThreadLocale GetUserDefaultLCID GetSystemDefaultLCID GetUserDefaultLangID GetSystemDefaultLangID
    GetUserDefaultUILanguage GetSystemDefaultUILanguage GetUserDefaultLocaleName GetSystemDefaultLocaleName
    GetUserPreferredUILanguages GetThreadPreferredUILanguages GetProcessPreferredUILanguages GetSystemPreferredUILanguages
    GetUserGeoID GetGeoInfoA GetGeoInfoW IsValidLocale IsValidLocaleName
    EnumSystemLocalesA EnumSystemLocalesW EnumSystemLocalesEx
    LCIDToLocaleName LocaleNameToLCID ResolveLocaleName ConvertDefaultLocale GetLocaleInfoEx
    GetStringTypeA GetStringTypeW GetStringTypeExA GetStringTypeExW LCMapStringA LCMapStringW LCMapStringEx FoldStringW
    CompareStringOrdinal CompareStringEx FindStringOrdinal
    FindNLSStringEx lstrcmpA lstrcmpiA lstrcmpiW lstrcpyA lstrcpyW lstrcpynA lstrcpynW lstrcatA lstrcatW
}

// --- Times ---

/// Year, month, day of the week, day, hour, minute, second, milliseconds.
type SystemTime = [u16; 8];

const DAY: i64 = 86_400_000;
const MS: u64 = 10_000;

/// The day since 1970 for a date, by the Gregorian calendar.
fn days(year: i64, month: i64, day: i64) -> i64 {
    // Years start in March, so that the leap day is the last one.
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let of_era = year.rem_euclid(400);
    let of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    era * 146_097 + of_era * 365 + of_era / 4 - of_era / 100 + of_year - 719_468
}
fn to_calendar(time: u64) -> SystemTime {
    let ms = (time / MS) as i64 - (UNIX_EPOCH / MS) as i64;
    let (day, rest) = (ms.div_euclid(DAY), ms.rem_euclid(DAY));
    let shifted = day + 719_468;
    let (era, of_era) = (shifted.div_euclid(146_097), shifted.rem_euclid(146_097));
    let year_of_era = (of_era - of_era / 1460 + of_era / 36_524 - of_era / 146_096) / 365;
    let of_year = of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let m = (5 * of_year + 2) / 153;
    let month = if m < 10 { m + 3 } else { m - 9 };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    let date = of_year - (153 * m + 2) / 5 + 1;
    let weekday = (day + 4).rem_euclid(7);
    let clock = [rest / 3_600_000, rest / 60_000 % 60, rest / 1000 % 60, rest % 1000];
    [year, month, weekday, date, clock[0], clock[1], clock[2], clock[3]].map(|v| v as u16)
}
fn from_calendar(t: &SystemTime) -> Option<u64> {
    let [year, month, _, day, hour, minute, second, ms] = t.map(i64::from);
    let valid = (1601..=30827).contains(&year) && (1..=12).contains(&month) && (1..=31).contains(&day);
    if !valid || hour > 23 || minute > 59 || second > 59 || ms > 999 {
        return None;
    }
    let ms = days(year, month, day) * DAY + ((hour * 60 + minute) * 60 + second) * 1000 + ms;
    Some((ms + (UNIX_EPOCH / MS) as i64) as u64 * MS)
}

#[repr(C)]
struct Tm {
    fields: [c_int; 9],
    offset: c_long,
    zone: *const c_char,
}
extern "C" {
    fn localtime_r(t: *const i64, out: *mut Tm) -> *mut Tm;
}
/// How far local time is ahead of UTC at a time, and whether that is summer time.
fn local_offset(time: u64) -> (i64, bool, String) {
    let seconds = (time as i64 - UNIX_EPOCH as i64).div_euclid(10_000_000);
    let mut tm = Tm { fields: [0; 9], offset: 0, zone: std::ptr::null() };
    unsafe {
        localtime_r(&seconds, &mut tm);
        let zone = if tm.zone.is_null() { String::new() } else { super::str_a(tm.zone) };
        (tm.offset as i64 * 10_000_000, tm.fields[8] > 0, zone)
    }
}
fn to_local(time: u64) -> u64 {
    time.wrapping_add_signed(local_offset(time).0)
}
fn to_utc(local: u64) -> u64 {
    let guess = local.wrapping_add_signed(-local_offset(local).0);
    local.wrapping_add_signed(-local_offset(guess).0)
}
fn now() -> u64 {
    super::file_time(std::time::SystemTime::now())
}
unsafe extern "win64" fn GetSystemTime(out: *mut SystemTime) {
    *out = to_calendar(now())
}
unsafe extern "win64" fn GetLocalTime(out: *mut SystemTime) {
    *out = to_calendar(to_local(now()))
}
unsafe extern "win64" fn GetSystemTimePreciseAsFileTime(out: *mut u64) {
    out.write_unaligned(now())
}
unsafe extern "win64" fn FileTimeToSystemTime(time: *const u64, out: *mut SystemTime) -> Bool {
    let time = time.read_unaligned();
    if time >> 63 != 0 {
        return fail(ERROR_INVALID_PARAMETER, 0);
    }
    *out = to_calendar(time);
    1
}
unsafe extern "win64" fn SystemTimeToFileTime(time: *const SystemTime, out: *mut u64) -> Bool {
    let Some(time) = from_calendar(&*time) else { return fail(ERROR_INVALID_PARAMETER, 0) };
    out.write_unaligned(time);
    1
}
unsafe extern "win64" fn CompareFileTime(a: *const u64, b: *const u64) -> i32 {
    a.read_unaligned().cmp(&b.read_unaligned()) as i32
}
unsafe extern "win64" fn FileTimeToLocalFileTime(time: *const u64, out: *mut u64) -> Bool {
    out.write_unaligned(to_local(time.read_unaligned()));
    1
}
unsafe extern "win64" fn LocalFileTimeToFileTime(time: *const u64, out: *mut u64) -> Bool {
    out.write_unaligned(to_utc(time.read_unaligned()));
    1
}
/// Always uses the zone of the user.
unsafe extern "win64" fn SystemTimeToTzSpecificLocalTime(_zone: usize, time: *const SystemTime, out: *mut SystemTime) -> Bool {
    let Some(time) = from_calendar(&*time) else { return fail(ERROR_INVALID_PARAMETER, 0) };
    *out = to_calendar(to_local(time));
    1
}
unsafe extern "win64" fn TzSpecificLocalTimeToSystemTime(_zone: usize, time: *const SystemTime, out: *mut SystemTime) -> Bool {
    let Some(time) = from_calendar(&*time) else { return fail(ERROR_INVALID_PARAMETER, 0) };
    *out = to_calendar(to_utc(time));
    1
}
/// The present offset counts for the whole year, so there are no rules for summer time.
unsafe extern "win64" fn GetTimeZoneInformation(out: *mut u8) -> u32 {
    const SIZE: usize = 172;
    const STANDARD_NAME: usize = 4;
    const DAYLIGHT_NAME: usize = 88;
    const UNKNOWN: u32 = 0;
    let (offset, _, name) = local_offset(now());
    std::ptr::write_bytes(out, 0, SIZE);
    (out as *mut i32).write_unaligned((-offset / 600_000_000) as i32);
    let name = wide(&name);
    for at in [STANDARD_NAME, DAYLIGHT_NAME] {
        std::ptr::copy_nonoverlapping(name.as_ptr(), out.add(at) as *mut u16, name.len().min(31));
    }
    UNKNOWN
}
/// The same, followed by the name of a key in the registry and a flag.
unsafe extern "win64" fn GetDynamicTimeZoneInformation(out: *mut u8) -> u32 {
    const START: usize = 172;
    const REST: usize = 260;
    std::ptr::write_bytes(out.add(START), 0, REST);
    GetTimeZoneInformation(out)
}

/// Writes text with its NUL and returns the length of both. With no room, returns the needed one.
unsafe fn write_text(text: &str, out: *mut u16, room: i32) -> i32 {
    output(&[wide(text), vec![0]].concat(), out, room)
}
/// Replaces runs of the same letter, such as "yyyy", and leaves out the quotes.
fn fill(format: &str, value: impl Fn(char, usize) -> Option<String>) -> String {
    let (mut out, mut quoted) = (String::new(), false);
    let mut chars = format.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\'' {
            quoted = !quoted;
            continue;
        }
        let mut n = 1;
        while !quoted && c.is_ascii_alphabetic() && chars.next_if_eq(&c).is_some() {
            n += 1;
        }
        match if quoted { None } else { value(c, n) } {
            Some(text) => out.push_str(&text),
            None => out.extend(std::iter::repeat_n(c, n)),
        }
    }
    out
}
unsafe fn given_or_now(time: *const SystemTime) -> SystemTime {
    if time.is_null() { to_calendar(to_local(now())) } else { *time }
}
unsafe fn format_date(flags: u32, time: *const SystemTime, format: *const u16, out: *mut u16, room: i32) -> i32 {
    const LONG: u32 = 2;
    const MONTHS: [&str; 12] = [
        "January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November",
        "December",
    ];
    const WEEKDAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
    let [year, month, _, day, ..] = given_or_now(time);
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return fail(ERROR_INVALID_PARAMETER, 0);
    }
    let weekday = (days(year.into(), month.into(), day.into()) + 4).rem_euclid(7) as usize;
    let format = match format.is_null() {
        false => str_w(format),
        true if flags & LONG != 0 => "dddd, MMMM d, yyyy".into(),
        true => "M/d/yyyy".into(),
    };
    let named = |list: &[&str], i: usize, n: usize| Some(if n == 3 { list[i][..3].to_owned() } else { list[i].to_owned() });
    let text = fill(&format, |c, n| match (c, n) {
        ('d', 1 | 2) => Some(format!("{day:0n$}")),
        ('d', _) => named(&WEEKDAYS, weekday, n),
        ('M', 1 | 2) => Some(format!("{month:0n$}")),
        ('M', _) => named(&MONTHS, month as usize - 1, n),
        ('y', 1 | 2) => Some(format!("{:0n$}", year % 100)),
        ('y', _) => Some(format!("{year:04}")),
        _ => None,
    });
    write_text(&text, out, room)
}
unsafe fn format_time(flags: u32, time: *const SystemTime, format: *const u16, out: *mut u16, room: i32) -> i32 {
    const NO_SECONDS: u32 = 2;
    let [.., hour, minute, second, _] = given_or_now(time);
    let format = match format.is_null() {
        false => str_w(format),
        true if flags & NO_SECONDS != 0 => "h:mm tt".into(),
        true => "h:mm:ss tt".into(),
    };
    let text = fill(&format, |c, n| match c {
        'h' => Some(format!("{:0n$}", (hour + 11) % 12 + 1)),
        'H' => Some(format!("{hour:0n$}")),
        'm' => Some(format!("{minute:0n$}")),
        's' => Some(format!("{second:0n$}")),
        't' => Some(if hour < 12 { "AM" } else { "PM" }[..n.min(2)].to_owned()),
        _ => None,
    });
    write_text(&text, out, room)
}
unsafe extern "win64" fn GetDateFormatW(
    _locale: u32, flags: u32, time: *const SystemTime, format: *const u16, out: *mut u16, room: i32,
) -> i32 {
    format_date(flags, time, format, out, room)
}
type Format = unsafe fn(u32, *const SystemTime, *const u16, *mut u16, i32) -> i32;
unsafe fn format_a(f: Format, flags: u32, time: *const SystemTime, format: *const i8, out: *mut u8, room: i32) -> i32 {
    let format: Option<Vec<u16>> = (!format.is_null()).then(|| str_a(format).encode_utf16().chain([0]).collect());
    let mut text = [0u16; 512];
    let format = format.as_ref().map_or(std::ptr::null(), |f| f.as_ptr());
    if f(flags, time, format, text.as_mut_ptr(), text.len() as i32) == 0 {
        return 0;
    }
    let text = format!("{}\0", str_w(text.as_ptr()));
    output(text.as_bytes(), out, room)
}
unsafe extern "win64" fn GetDateFormatA(
    _locale: u32, flags: u32, time: *const SystemTime, format: *const i8, out: *mut u8, room: i32,
) -> i32 {
    format_a(format_date, flags, time, format, out, room)
}
unsafe extern "win64" fn GetTimeFormatA(
    _locale: u32, flags: u32, time: *const SystemTime, format: *const i8, out: *mut u8, room: i32,
) -> i32 {
    format_a(format_time, flags, time, format, out, room)
}
/// Two seconds, minutes and hours in one number, and days, months and years since 1980 in another.
unsafe extern "win64" fn FileTimeToDosDateTime(time: *const u64, date: *mut u16, clock: *mut u16) -> Bool {
    let [year, month, _, day, hour, minute, second, _] = to_calendar(time.read_unaligned());
    if !(1980..=2107).contains(&year) {
        return fail(ERROR_INVALID_PARAMETER, 0);
    }
    *date = (year - 1980) << 9 | month << 5 | day;
    *clock = hour << 11 | minute << 5 | second / 2;
    1
}
unsafe extern "win64" fn DosDateTimeToFileTime(date: u16, clock: u16, out: *mut u64) -> Bool {
    let time = [(date >> 9) + 1980, date >> 5 & 15, 0, date & 31, clock >> 11, clock >> 5 & 63, (clock & 31) * 2, 0];
    let Some(time) = from_calendar(&time) else { return fail(ERROR_INVALID_PARAMETER, 0) };
    out.write_unaligned(time);
    1
}
/// The number of the only calendar, the Gregorian one.
const GREGORIAN: u32 = 1;
/// What programs can ask about it. Most of that is in the data of the language too, with other numbers.
fn calendar_info(what: u32) -> Option<&'static str> {
    const TWO_LETTERS: [&str; 7] = ["Mo", "Tu", "We", "Th", "Fr", "Sa", "Su"];
    let same = match what {
        1 => return Some("1"),
        2 => return Some("Gregorian Calendar"),
        3 => return Some("0"),
        4 => return Some("A.D."),
        5 => 0x1f,                     // short date
        6 => 0x20,                     // long date
        7..=20 => 0x2a + (what - 7),   // days, then short ones
        21..=32 => 0x38 + (what - 21), // months
        34..=45 => 0x44 + (what - 34), // short ones
        33 | 46 => return Some(""),    // a 13th month
        47 => 0x1006,                  // year and month
        48 => return Some("2049"),     // the last year that two digits can mean
        49..=55 => return Some(TWO_LETTERS[what as usize - 49]),
        56 => 0x78, // month and day
        57 => return Some("AD"),
        _ => return fail(ERROR_INVALID_PARAMETER, None),
    };
    super::system::locale_info(same)
}
unsafe extern "win64" fn EnumCalendarInfoA(
    f: unsafe extern "win64" fn(*const i8) -> Bool, _locale: u32, _calendar: u32, what: u32,
) -> Bool {
    let Some(text) = calendar_info(what) else { return 0 };
    f(format!("{text}\0").as_ptr().cast());
    1
}
unsafe extern "win64" fn EnumCalendarInfoExEx(
    f: unsafe extern "win64" fn(*const u16, u32, usize, usize) -> Bool, _locale: usize, _calendar: u32, _: usize, what: u32,
    argument: usize,
) -> Bool {
    let Some(text) = calendar_info(what) else { return 0 };
    f([wide(text), vec![0]].concat().as_ptr(), GREGORIAN, 0, argument);
    1
}
/// Gives out a text, or a number if the flag for that is set.
unsafe extern "win64" fn GetCalendarInfoEx(
    _locale: usize, _calendar: u32, _: usize, what: u32, out: *mut u16, room: i32, number: *mut u32,
) -> i32 {
    const RETURN_NUMBER: u32 = 0x2000_0000;
    let Some(text) = calendar_info(what & 0xffff) else { return 0 };
    if what & RETURN_NUMBER == 0 {
        return write_text(text, out, room);
    }
    let Ok(value) = text.parse() else { return fail(ERROR_INVALID_PARAMETER, 0) };
    if number.is_null() {
        return fail(ERROR_INVALID_PARAMETER, 0);
    }
    number.write_unaligned(value);
    2 // units of two bytes
}
unsafe extern "win64" fn EnumDateFormatsExEx(
    f: unsafe extern "win64" fn(*const u16, u32, usize) -> Bool, _locale: usize, flags: u32, argument: usize,
) -> Bool {
    let formats: &[&str] = match flags & 0x1f {
        2 => &["dddd, MMMM d, yyyy", "MMMM d, yyyy", "dddd, d MMMM, yyyy", "d MMMM, yyyy"],
        8 => &["MMMM yyyy"],
        0x10 => &["MMMM d"],
        _ => &["M/d/yyyy", "M/d/yy", "MM/dd/yy", "MM/dd/yyyy", "yy/MM/dd", "yyyy-MM-dd", "dd-MMM-yy"],
    };
    // The program can stop early.
    let _ = formats.iter().all(|text| f([wide(text), vec![0]].concat().as_ptr(), GREGORIAN, argument) != 0);
    1
}
unsafe extern "win64" fn EnumTimeFormatsEx(
    f: unsafe extern "win64" fn(*const u16, usize) -> Bool, _locale: usize, flags: u32, argument: usize,
) -> Bool {
    const NO_SECONDS: u32 = 2;
    let formats: &[&str] = match flags & NO_SECONDS {
        0 => &["h:mm:ss tt", "hh:mm:ss tt", "H:mm:ss", "HH:mm:ss"],
        _ => &["h:mm tt", "hh:mm tt", "H:mm", "HH:mm"],
    };
    let _ = formats.iter().all(|text| f([wide(text), vec![0]].concat().as_ptr(), argument) != 0);
    1
}
unsafe extern "win64" fn GetDateFormatEx(
    _locale: usize, flags: u32, time: *const SystemTime, format: *const u16, out: *mut u16, room: i32, _calendar: usize,
) -> i32 {
    format_date(flags, time, format, out, room)
}
unsafe extern "win64" fn GetTimeFormatW(
    _locale: u32, flags: u32, time: *const SystemTime, format: *const u16, out: *mut u16, room: i32,
) -> i32 {
    format_time(flags, time, format, out, room)
}
unsafe extern "win64" fn GetTimeFormatEx(
    _locale: usize, flags: u32, time: *const SystemTime, format: *const u16, out: *mut u16, room: i32,
) -> i32 {
    format_time(flags, time, format, out, room)
}
/// "-1234.5" becomes "-1,234.50".
fn group_digits(number: &str) -> String {
    let (sign, number) = number.strip_prefix('-').map_or(("", number), |n| ("-", n));
    let (whole, part) = number.split_once('.').unwrap_or((number, ""));
    let mut out = String::from(sign);
    for (i, c) in whole.chars().enumerate() {
        if i > 0 && (whole.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    format!("{out}.{part:0<2.2}")
}
unsafe extern "win64" fn GetNumberFormatW(
    _locale: u32, flags: u32, number: *const u16, format: usize, out: *mut u16, room: i32,
) -> i32 {
    GetNumberFormatEx(0, flags, number, format, out, room)
}
unsafe extern "win64" fn GetNumberFormatEx(
    _locale: usize, _flags: u32, number: *const u16, _format: usize, out: *mut u16, room: i32,
) -> i32 {
    write_text(&group_digits(&str_w(number)), out, room)
}
unsafe extern "win64" fn GetCurrencyFormatW(
    _locale: u32, flags: u32, number: *const u16, format: usize, out: *mut u16, room: i32,
) -> i32 {
    GetCurrencyFormatEx(0, flags, number, format, out, room)
}
unsafe extern "win64" fn GetCurrencyFormatEx(
    _locale: usize, _flags: u32, number: *const u16, _format: usize, out: *mut u16, room: i32,
) -> i32 {
    write_text(&format!("${}", group_digits(&str_w(number))), out, room)
}

// --- Languages ---

unsafe extern "win64" fn GetACP() -> u32 {
    UTF8
}
unsafe extern "win64" fn GetOEMCP() -> u32 {
    UTF8
}
/// The longest character has 4 bytes. There are no lead bytes in the old sense.
unsafe extern "win64" fn GetCPInfo(page: u32, out: *mut u8) -> Bool {
    const SIZE: usize = 20;
    std::ptr::write_bytes(out, 0, SIZE);
    if !matches!(page, 0..=3) && !languages::is_known(page) {
        return fail(ERROR_INVALID_PARAMETER, 0);
    }
    let (longest, lead_bytes) = languages::shape(page);
    (out as *mut u32).write_unaligned(longest);
    *out.add(4) = b'?';
    std::ptr::copy_nonoverlapping(lead_bytes.as_ptr(), out.add(6), lead_bytes.len());
    1
}
unsafe extern "win64" fn GetCPInfoExW(page: u32, _flags: u32, out: *mut u8) -> Bool {
    if GetCPInfo(page, out) == 0 {
        return 0;
    }
    let page = if matches!(page, 0..=3) { UTF8 } else { page };
    let name = if page == UTF8 { "65001 (UTF-8)\0".to_owned() } else { format!("{page}\0") };
    (out.add(18) as *mut u16).write_unaligned(b'?'.into());
    (out.add(20) as *mut u32).write_unaligned(page);
    name.encode_utf16().enumerate().for_each(|(i, c)| (out.add(24) as *mut u16).add(i).write_unaligned(c));
    1
}
unsafe extern "win64" fn IsValidCodePage(page: u32) -> Bool {
    languages::is_known(page) as Bool
}
unsafe extern "win64" fn AreFileApisANSI() -> Bool {
    1
}
unsafe extern "win64" fn GetThreadLocale() -> u32 {
    ENGLISH
}
unsafe extern "win64" fn SetThreadLocale(_locale: u32) -> Bool {
    1
}
unsafe extern "win64" fn GetUserDefaultLCID() -> u32 {
    ENGLISH
}
unsafe extern "win64" fn GetSystemDefaultLCID() -> u32 {
    ENGLISH
}
unsafe extern "win64" fn GetUserDefaultLangID() -> u16 {
    ENGLISH as u16
}
unsafe extern "win64" fn GetSystemDefaultLangID() -> u16 {
    ENGLISH as u16
}
unsafe extern "win64" fn GetUserDefaultUILanguage() -> u16 {
    ENGLISH as u16
}
unsafe extern "win64" fn GetSystemDefaultUILanguage() -> u16 {
    ENGLISH as u16
}
unsafe extern "win64" fn GetUserDefaultLocaleName(out: *mut u16, room: i32) -> i32 {
    write_text("en-US", out, room)
}
unsafe extern "win64" fn GetSystemDefaultLocaleName(out: *mut u16, room: i32) -> i32 {
    write_text("en-US", out, room)
}
/// A list of texts, each with a NUL, and one more NUL at the end.
unsafe extern "win64" fn GetUserPreferredUILanguages(flags: u32, count: *mut u32, out: *mut u16, room: *mut u32) -> Bool {
    const AS_NUMBERS: u32 = 4;
    let list = wide(if flags & AS_NUMBERS != 0 { "0409\0\0" } else { "en-US\0\0" });
    *count = 1;
    let had = std::mem::replace(&mut *room, list.len() as u32);
    if out.is_null() {
        return 1;
    }
    if (had as usize) < list.len() {
        return fail(ERROR_INSUFFICIENT_BUFFER, 0);
    }
    std::ptr::copy_nonoverlapping(list.as_ptr(), out, list.len());
    1
}
/// Threads and processes have no list of their own. Those of the user and the system are added only on request.
unsafe extern "win64" fn GetThreadPreferredUILanguages(flags: u32, count: *mut u32, out: *mut u16, room: *mut u32) -> Bool {
    const MERGE_USER: u32 = 0x10;
    const MERGE_SYSTEM: u32 = 0x20;
    if flags & (MERGE_USER | MERGE_SYSTEM) != 0 {
        return GetUserPreferredUILanguages(flags, count, out, room);
    }
    *count = 0;
    let had = std::mem::replace(&mut *room, 2);
    if out.is_null() {
        return 1;
    }
    if had < 2 {
        return fail(ERROR_INSUFFICIENT_BUFFER, 0);
    }
    std::ptr::write_bytes(out, 0, 2);
    1
}
unsafe extern "win64" fn GetProcessPreferredUILanguages(flags: u32, count: *mut u32, out: *mut u16, room: *mut u32) -> Bool {
    const WHICH: u32 = !0x30;
    GetThreadPreferredUILanguages(flags & WHICH, count, out, room)
}
unsafe extern "win64" fn GetSystemPreferredUILanguages(flags: u32, count: *mut u32, out: *mut u16, room: *mut u32) -> Bool {
    GetUserPreferredUILanguages(flags, count, out, room)
}
unsafe extern "win64" fn GetUserGeoID(_class: u32) -> i32 {
    244 // the United States
}
unsafe extern "win64" fn GetGeoInfoW(_place: i32, what: u32, out: *mut u16, room: i32, _language: u16) -> i32 {
    match what {
        4 => write_text("US", out, room),
        5 => write_text("USA", out, room),
        8 => write_text("United States", out, room),
        _ => fail(ERROR_INVALID_PARAMETER, 0),
    }
}
unsafe extern "win64" fn GetGeoInfoA(place: i32, what: u32, out: *mut u8, room: i32, language: u16) -> i32 {
    let mut text = [0u16; 32];
    let len = GetGeoInfoW(place, what, text.as_mut_ptr(), text.len() as i32, language);
    if len == 0 {
        return 0;
    }
    output(String::from_utf16_lossy(&text[..len as usize]).as_bytes(), out, room)
}
unsafe extern "win64" fn IsValidLocale(locale: u32, _flags: u32) -> Bool {
    LANGUAGES.iter().any(|l| l.number == locale) as Bool
}
unsafe extern "win64" fn IsValidLocaleName(name: *const u16) -> Bool {
    (!name.is_null() && is_language(&str_w(name))) as Bool
}
/// These functions go on until the program returns 0.
unsafe extern "win64" fn EnumSystemLocalesA(f: unsafe extern "win64" fn(*const i8) -> Bool, _flags: u32) -> Bool {
    let _ = LANGUAGES.iter().all(|l| f(format!("{:08x}\0", l.number).as_ptr().cast()) != 0);
    1
}
unsafe extern "win64" fn EnumSystemLocalesW(f: unsafe extern "win64" fn(*const u16) -> Bool, _flags: u32) -> Bool {
    let _ = LANGUAGES.iter().all(|l| f(wide(&format!("{:08x}\0", l.number)).as_ptr()) != 0);
    1
}
unsafe extern "win64" fn FoldStringW(_flags: u32, text: *const u16, len: i32, out: *mut u16, room: i32) -> i32 {
    let Some(units) = input(text, len) else { return fail(ERROR_INVALID_PARAMETER, 0) };
    output(units, out, room)
}
unsafe extern "win64" fn EnumSystemLocalesEx(
    f: unsafe extern "win64" fn(*const u16, u32, usize) -> Bool, _flags: u32, argument: usize, _reserved: usize,
) -> Bool {
    const WINDOWS_AND_SPECIFIC: u32 = 0x21;
    let _ = LANGUAGES.iter().all(|l| f(wide(&format!("{}\0", l.name)).as_ptr(), WINDOWS_AND_SPECIFIC, argument) != 0);
    1
}
/// The first language whose name starts with this one, for names without a country such as "ja".
fn without_country(name: &str) -> Option<&'static Language> {
    LANGUAGES.iter().find(|l| l.name.split('-').next().is_some_and(|short| short.eq_ignore_ascii_case(name)))
}
fn is_language(name: &str) -> bool {
    languages::by_name(name).is_some() || without_country(name).is_some()
}
/// The number without a country.
const NEUTRAL: u32 = 0x3ff;
const INVARIANT: u32 = 0x7f;

unsafe extern "win64" fn LCIDToLocaleName(locale: u32, out: *mut u16, room: i32, _flags: u32) -> i32 {
    if locale == INVARIANT {
        return write_text("", out, room);
    }
    if let Some(language) = languages::by_number(locale) {
        return write_text(language.name, out, room);
    }
    let Some(language) = LANGUAGES.iter().find(|l| l.number & NEUTRAL == locale) else { return fail(ERROR_INVALID_PARAMETER, 0) };
    write_text(language.name.split('-').next().unwrap(), out, room)
}
unsafe extern "win64" fn LocaleNameToLCID(name: *const u16, _flags: u32) -> u32 {
    if name.is_null() {
        return ENGLISH;
    }
    let name = str_w(name);
    if name.is_empty() {
        return INVARIANT;
    }
    let found = languages::by_name(&name).map(|l| l.number).or_else(|| Some(without_country(&name)?.number & NEUTRAL));
    found.unwrap_or_else(|| fail(ERROR_INVALID_PARAMETER, 0))
}
/// The nearest language that exists.
unsafe extern "win64" fn ResolveLocaleName(name: *const u16, out: *mut u16, room: i32) -> i32 {
    let name = if name.is_null() { "en-US".to_owned() } else { str_w(name) };
    let short = name.split(['-', '_']).next().unwrap();
    let found = languages::by_name(&name).or_else(|| without_country(short));
    write_text(found.map_or("", |l| l.name), out, room)
}
unsafe extern "win64" fn ConvertDefaultLocale(locale: u32) -> u32 {
    match locale {
        0 | 0x400 | 0x800 | 0x1000 => ENGLISH,
        _ => locale,
    }
}
unsafe extern "win64" fn GetLocaleInfoEx(locale: *const u16, what: u32, out: *mut u16, room: i32) -> i32 {
    let name = if locale.is_null() { "en-US".to_owned() } else { str_w(locale) };
    let exact = languages::by_name(&name);
    let neutral = exact.is_none() && without_country(&name).is_some();
    // Languages that are not in the list look like that of the user.
    let language = exact.or_else(|| without_country(&name)).unwrap_or(languages::USER);
    let short = language.name.split('-').next().unwrap();
    // Resource managers follow the parent chain from en-US to en and then to the invariant locale.
    match what & !0x8000_0000 {
        0x5c if neutral => write_text(short, out, room),
        0x5c if name.is_empty() => write_text("", out, room),
        0x6d => write_text(if neutral || name.is_empty() { "" } else { short }, out, room),
        0x71 => write_text(if neutral { "1" } else { "0" }, out, room),
        0x2000_0071 | 0x2000_0001 => {
            if room == 0 { return 2 }
            if room < 2 || out.is_null() { return fail(ERROR_INSUFFICIENT_BUFFER, 0) }
            let number = if neutral { language.number & NEUTRAL } else if name.is_empty() { INVARIANT } else { language.number };
            out.cast::<u32>().write_unaligned(if what & 0xffff == 1 { number } else { neutral as u32 });
            2
        }
        _ => super::system::GetLocaleInfoW(language.number, what, out, room),
    }
}

// --- Characters ---

/// The CT_CTYPE1 bits of a character.
fn kind_of(unit: u16) -> u16 {
    const DEFINED: u16 = 0x200;
    let Some(c) = char::from_u32(unit.into()) else { return DEFINED };
    [
        (c.is_uppercase(), 1),
        (c.is_lowercase(), 2),
        (c.is_ascii_digit(), 4),
        (c.is_whitespace(), 8),
        (c.is_ascii_punctuation(), 0x10),
        (c.is_control(), 0x20),
        (matches!(c, ' ' | '\t' | '\u{a0}'), 0x40),
        (c.is_ascii_hexdigit(), 0x80),
        (c.is_alphabetic(), 0x100),
    ]
    .iter()
    .fold(DEFINED, |all, (is, bit)| if *is { all | bit } else { all })
}
unsafe extern "win64" fn GetStringTypeW(what: u32, text: *const u16, len: i32, out: *mut u16) -> Bool {
    const CTYPE1: u32 = 1;
    let Some(text) = input(text, len) else { return fail(ERROR_INVALID_PARAMETER, 0) };
    for (i, unit) in text.iter().enumerate() {
        *out.add(i) = if what == CTYPE1 { kind_of(*unit) } else { 0 };
    }
    1
}
/// One answer for each byte. Those of longer characters are only known to be defined.
unsafe extern "win64" fn GetStringTypeA(_locale: u32, what: u32, text: *const u8, len: i32, out: *mut u16) -> Bool {
    let Some(text) = input(text, len) else { return fail(ERROR_INVALID_PARAMETER, 0) };
    let units: Vec<u16> = text.iter().map(|b| if b.is_ascii() { u16::from(*b) } else { 0xfffd }).collect();
    GetStringTypeW(what, units.as_ptr(), units.len() as i32, out)
}
unsafe extern "win64" fn GetStringTypeExA(locale: u32, what: u32, text: *const u8, len: i32, out: *mut u16) -> Bool {
    GetStringTypeA(locale, what, text, len, out)
}
unsafe extern "win64" fn GetStringTypeExW(_locale: u32, what: u32, text: *const u16, len: i32, out: *mut u16) -> Bool {
    GetStringTypeW(what, text, len, out)
}
unsafe extern "win64" fn LCMapStringW(_locale: u32, flags: u32, text: *const u16, len: i32, out: *mut u16, room: i32) -> i32 {
    const LOWERCASE: u32 = 0x100;
    const UPPERCASE: u32 = 0x200;
    const SORT_KEY: u32 = 0x400;
    let Some(text) = input(text, len) else { return fail(ERROR_INVALID_PARAMETER, 0) };
    let single = |mut chars: Box<dyn Iterator<Item = char>>, old: u16| match (chars.next(), chars.next()) {
        (Some(c), None) if c.len_utf16() == 1 => c as u16,
        _ => old,
    };
    let mapped = text.iter().map(|unit| match char::from_u32((*unit).into()) {
        Some(c) if flags & LOWERCASE != 0 => single(Box::new(c.to_lowercase()), *unit),
        Some(c) if flags & UPPERCASE != 0 => single(Box::new(c.to_uppercase()), *unit),
        _ => *unit,
    });
    if flags & SORT_KEY != 0 {
        // The key is a row of bytes with a NUL at the end, and `room` counts bytes.
        let key: Vec<u8> = mapped.flat_map(u16::to_be_bytes).chain([0]).collect();
        return output(&key, out as *mut u8, room);
    }
    output(&mapped.collect::<Vec<_>>(), out, room)
}
unsafe extern "win64" fn LCMapStringA(_locale: u32, flags: u32, text: *const u8, len: i32, out: *mut u8, room: i32) -> i32 {
    const LOWERCASE: u32 = 0x100;
    const UPPERCASE: u32 = 0x200;
    const SORT_KEY: u32 = 0x400;
    let Some(text) = input(text, len) else { return fail(ERROR_INVALID_PARAMETER, 0) };
    let mut text = text.to_vec();
    match flags {
        f if f & LOWERCASE != 0 => text.make_ascii_lowercase(),
        f if f & UPPERCASE != 0 => text.make_ascii_uppercase(),
        _ => {}
    }
    if flags & SORT_KEY != 0 {
        text.push(0);
    }
    output(&text, out, room)
}
unsafe extern "win64" fn LCMapStringEx(
    _locale: usize, flags: u32, text: *const u16, len: i32, out: *mut u16, room: i32, _version: usize, _reserved: usize,
    _handle: usize,
) -> i32 {
    LCMapStringW(ENGLISH, flags, text, len, out, room)
}
unsafe extern "win64" fn CompareStringOrdinal(a: *const u16, a_len: i32, b: *const u16, b_len: i32, ignore_case: Bool) -> i32 {
    super::system::CompareStringW(ENGLISH, (ignore_case != 0) as u32, a, a_len, b, b_len)
}
unsafe extern "win64" fn FindStringOrdinal(
    flags: u32, text: *const u16, len: i32, value: *const u16, n: i32, ignore_case: Bool,
) -> i32 {
    if text.is_null() || value.is_null() || len < -1 || n < -1 { return fail(ERROR_INVALID_PARAMETER, -1) }
    let units = |p, size| {
        let s = input(p, size).unwrap_or_default();
        if size == -1 { &s[..s.len() - 1] } else { s }
    };
    let (text, value) = (units(text, len), units(value, n));
    if value.is_empty() || value.len() > text.len() { return fail(0, -1) }
    // Case mapping must preserve indices in UTF-16, even for unpaired surrogates.
    let fold = |unit: &u16| {
        if ignore_case != 0 {
            if let Some(c) = char::from_u32(*unit as u32) {
                let mut upper = c.to_uppercase();
                if let (Some(one), None) = (upper.next(), upper.next()) {
                    return one as u32;
                }
            }
        }
        *unit as u32
    };
    let matches = |s: &[u16]| s.iter().map(fold).eq(value.iter().map(fold));
    let mut parts = text.windows(value.len());
    let index = match flags {
        0x10_0000 => matches(parts.next().unwrap()).then_some(0),
        0x20_0000 => matches(parts.next_back().unwrap()).then_some(text.len() - value.len()),
        0x40_0000 => parts.position(matches),
        0x80_0000 => parts.rposition(matches),
        _ => return fail(1004, -1),
    };
    fail(0, index.map_or(-1, |i| i as i32))
}
unsafe extern "win64" fn FindNLSStringEx(
    _locale: usize, flags: u32, text: *const u16, len: i32, value: *const u16, n: i32,
    found: *mut i32, _version: usize, _reserved: usize, _sort: usize,
) -> i32 {
    type Raw = *const std::ffi::c_void;
    #[repr(C)]
    struct Range { start: isize, len: isize }
    extern "C" {
        fn CFStringCreateWithCharacters(allocator: Raw, text: *const u16, len: isize) -> Raw;
        fn CFStringFindWithOptions(s: Raw, part: Raw, range: Range, options: usize, result: *mut Range) -> bool;
    }
    let (Some(a), Some(b)) = (input(text, len), input(value, n)) else { return fail(ERROR_INVALID_PARAMETER, -1) };
    let mut options = match flags & 0xf0_0000 {
        0x10_0000 => 8, 0x20_0000 => 8 | 4, 0x40_0000 => 0, 0x80_0000 => 4,
        _ => return fail(1004, -1),
    };
    if flags & 1 != 0 { options |= 1 }
    if flags & 2 != 0 { options |= 128 }
    if flags & 0x2_0000 != 0 { options |= 256 }
    let count = a.len() as isize - (len == -1) as isize;
    let s = CFStringCreateWithCharacters(std::ptr::null(), text, count);
    let part = CFStringCreateWithCharacters(std::ptr::null(), value, b.len() as isize - (n == -1) as isize);
    let mut result = Range { start: 0, len: 0 };
    let ok = CFStringFindWithOptions(s, part, Range { start: 0, len: count }, options, &mut result);
    crate::cocoa::CFRelease(part);
    crate::cocoa::CFRelease(s);
    if !ok { return fail(0, -1) }
    if !found.is_null() { *found = result.len as i32 }
    fail(0, result.start as i32)
}
unsafe extern "win64" fn CompareStringEx(
    _locale: usize, flags: u32, a: *const u16, a_len: i32, b: *const u16, b_len: i32, _version: usize, _reserved: usize,
    _argument: isize,
) -> i32 {
    super::system::CompareStringW(ENGLISH, flags, a, a_len, b, b_len)
}
unsafe extern "win64" fn lstrcmpA(a: *const u8, b: *const u8) -> i32 {
    super::system::CompareStringA(ENGLISH, 0, a, -1, b, -1) - 2
}
unsafe extern "win64" fn lstrcmpiA(a: *const u8, b: *const u8) -> i32 {
    super::system::CompareStringA(ENGLISH, 1, a, -1, b, -1) - 2
}
unsafe extern "win64" fn lstrcmpiW(a: *const u16, b: *const u16) -> i32 {
    super::system::CompareStringW(ENGLISH, 1, a, -1, b, -1) - 2
}
unsafe extern "win64" fn lstrcpyA(out: *mut u8, text: *const u8) -> *mut u8 {
    let text = input(text, -1).unwrap_or(&[0]);
    std::ptr::copy(text.as_ptr(), out, text.len());
    out
}
unsafe extern "win64" fn lstrcpyW(out: *mut u16, text: *const u16) -> *mut u16 {
    let text = input(text, -1).unwrap_or(&[0]);
    std::ptr::copy(text.as_ptr(), out, text.len());
    out
}
/// `room` includes the NUL.
unsafe extern "win64" fn lstrcpynA(out: *mut u8, text: *const u8, room: i32) -> *mut u8 {
    if room > 0 {
        let text = input(text, -1).unwrap_or(&[0]);
        let len = (text.len() - 1).min(room as usize - 1);
        copy_or_size(&text[..len].to_vec(), out, room as u32);
    }
    out
}
/// `room` includes the NUL.
unsafe extern "win64" fn lstrcpynW(out: *mut u16, text: *const u16, room: i32) -> *mut u16 {
    if room > 0 {
        let text = input(text, -1).unwrap_or(&[0]);
        let len = (text.len() - 1).min(room as usize - 1);
        copy_or_size(&text[..len].to_vec(), out, room as u32);
    }
    out
}
unsafe extern "win64" fn lstrcatA(out: *mut u8, text: *const u8) -> *mut u8 {
    lstrcpyA(out.add(super::lstrlenA(out) as usize), text);
    out
}
unsafe extern "win64" fn lstrcatW(out: *mut u16, text: *const u16) -> *mut u16 {
    lstrcpyW(out.add(super::lstrlenW(out) as usize), text);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calendar() {
        let leap = UNIX_EPOCH + 951_827_696_123 * MS;
        assert_eq!(to_calendar(leap), [2000, 2, 2, 29, 12, 34, 56, 123]);
        for time in [0, UNIX_EPOCH, leap, leap + 86_400_000 * MS] {
            assert_eq!(from_calendar(&to_calendar(time)), Some(time));
        }
        assert_eq!(to_calendar(0), [1601, 1, 1, 1, 0, 0, 0, 0]);
        assert_eq!(from_calendar(&[2000, 13, 0, 1, 0, 0, 0, 0]), None);
    }

    #[test]
    fn numbers() {
        assert_eq!(group_digits("-1234567.5"), "-1,234,567.50");
        assert_eq!(group_digits("12"), "12.00");
        assert_eq!(fill("d 'day' MMM", |c, n| Some(format!("{c}{n}")).filter(|_| c != ' ')), "d1 day M3");
    }
}
