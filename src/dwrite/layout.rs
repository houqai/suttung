//! Core Text chooses line breaks and shapes each line, including fallback fonts.
use super::*;
use std::ptr::null;

extern "C" {
    static kCTFontAttributeName: Raw;
    fn CFAttributedStringCreateMutable(allocator: Raw, size: isize) -> Raw;
    fn CFAttributedStringReplaceString(s: Raw, range: Range, text: Raw);
    fn CFAttributedStringSetAttribute(s: Raw, range: Range, key: Raw, value: Raw);
    fn CTTypesetterCreateWithAttributedString(s: Raw) -> Raw;
    fn CTTypesetterSuggestLineBreak(typesetter: Raw, start: isize, width: f64) -> isize;
    fn CTTypesetterSuggestClusterBreak(typesetter: Raw, start: isize, width: f64) -> isize;
    fn CTTypesetterCreateLine(typesetter: Raw, range: Range) -> Raw;
    fn CTLineGetTypographicBounds(line: Raw, ascent: *mut f64, descent: *mut f64, leading: *mut f64) -> f64;
    fn CTLineGetTrailingWhitespaceWidth(line: Raw) -> f64;
    fn CTFontGetAscent(font: Raw) -> f64;
    fn CTFontGetDescent(font: Raw) -> f64;
    fn CTFontGetLeading(font: Raw) -> f64;
}

#[derive(Clone)]
struct Style {
    family: String, locale: String, weight: u32, style: u32, stretch: u32, size: f32,
    alignment: u32, paragraph: u32, wrap: u32, reading: u32, flow: u32, tab: f32,
    spacing: u32, height: f32, baseline: f32, width_limit: f32, height_limit: f32,
}
pub(super) struct Text {
    style: Mutex<Style>,
    text: Option<Vec<u16>>,
}
impl Class for Text {
    fn interfaces(&self) -> &'static [Interface] {
        const FORMAT: Guid = guid(0x9c906818, 0x31d7, 0x4fd3, 0xa151_7c5e225db55a);
        const LAYOUT: Guid = guid(0x53737037, 0x6d14, 0x410b, 0x9bfe_0b182bb70961);
        // IDWriteTextLayout inherits all the format methods, in the same slots.
        macro_rules! methods {
            ($name:literal, [$($id:ident),*], $($extra:tt)*) => {
                gunnlod::interfaces!(Text, $name; [$($id),*] {
                    SetAlignment SetParagraph SetWrap SetReading SetFlow SetTab "SetTrimming" SetSpacing
                    Alignment Paragraph Wrap Reading Flow Tab "GetTrimming" Spacing
                    Collection FamilyLength Family Weight FontStyle Stretch Size LocaleLength Locale
                    $($extra)*
                })
            }
        }
        if self.text.is_none() {
            methods!("IDWriteTextFormat", [FORMAT],)
        } else {
            methods!("IDWriteTextLayout", [LAYOUT, FORMAT],
                SetWidth SetHeight "SetFontCollection" "SetFontFamilyName" "SetFontWeight" "SetFontStyle"
                "SetFontStretch" "SetFontSize" "SetUnderline" "SetStrikethrough" "SetDrawingEffect"
                "SetInlineObject" "SetTypography" "SetLocaleName" Width Height
                "GetFontCollection" "GetFontFamilyNameLength" "GetFontFamilyName" "GetFontWeight" "GetFontStyle"
                "GetFontStretch" "GetFontSize" "GetUnderline" "GetStrikethrough" "GetDrawingEffect" "GetInlineObject"
                "GetTypography" "GetLocaleNameLength" "GetLocaleName" "Draw" Lines Metrics "GetOverhangMetrics"
                "GetClusterMetrics" "DetermineMinWidth" "HitTestPoint" "HitTestTextPosition" "HitTestTextRange"
            )
        }
    }
}
pub(super) unsafe extern "win64" fn CreateTextFormat(
    _: This<Factory>, family: *const u16, _collection: usize, weight: u32, style: u32, stretch: u32, size: f32,
    locale: *const u16, out: *mut usize,
) -> u32 {
    if out.is_null() { return E_POINTER }
    *out = 0;
    if family.is_null() || locale.is_null() || !size.is_finite() || size <= 0.0 || style > 2 || stretch > 9 {
        return E_INVALIDARG;
    }
    let style = Style {
        family: str_w(family), locale: str_w(locale), weight, style, stretch, size,
        alignment: 0, paragraph: 0, wrap: 0, reading: 0, flow: 0, tab: size * 4.0,
        spacing: 0, height: 0.0, baseline: 0.0, width_limit: 0.0, height_limit: 0.0,
    };
    Ref::new(Text { style: Mutex::new(style), text: None }).give_to(out);
    S_OK
}
pub(super) unsafe extern "win64" fn CreateTextLayout(
    _: This<Factory>, text: *const u16, len: u32, format: This<Text>, width: f32, height: f32, out: *mut usize,
) -> u32 {
    if out.is_null() { return E_POINTER }
    *out = 0;
    let Some(format) = format.get() else { return E_INVALIDARG };
    if text.is_null() || !(width >= 0.0 && height >= 0.0) { return E_INVALIDARG }
    let mut style = format.style.lock().unwrap().clone();
    style.width_limit = width;
    style.height_limit = height;
    let text = Some(std::slice::from_raw_parts(text, len as usize).to_vec());
    Ref::new(Text { style: Mutex::new(style), text }).give_to(out);
    S_OK
}
pub(super) unsafe extern "win64" fn GdiLayout(
    this: This<Factory>, text: *const u16, len: u32, format: This<Text>, width: f32, height: f32,
    scale: f32, _transform: Raw, _natural: i32, out: *mut usize,
) -> u32 {
    if scale <= 0.0 { return E_INVALIDARG }
    CreateTextLayout(this, text, len, format, width, height, out)
}

macro_rules! property {
    ($get:ident, $set:ident, $field:ident, $ty:ty, $range:expr) => {
        unsafe extern "win64" fn $get(this: This<Text>) -> $ty { this.style.lock().unwrap().$field }
        unsafe extern "win64" fn $set(this: This<Text>, value: $ty) -> u32 {
            if !($range).contains(&value) { return E_INVALIDARG }
            this.style.lock().unwrap().$field = value;
            S_OK
        }
    }
}
// parameters: 1 Alignment Paragraph Wrap Reading Flow Tab Width Height
// parameters: 2 SetAlignment SetParagraph SetWrap SetReading SetFlow SetTab SetWidth SetHeight
property!(Alignment, SetAlignment, alignment, u32, 0..=3);
property!(Paragraph, SetParagraph, paragraph, u32, 0..=2);
property!(Wrap, SetWrap, wrap, u32, 0..=4);
property!(Reading, SetReading, reading, u32, 0..=1);
property!(Flow, SetFlow, flow, u32, 0..=0);
property!(Tab, SetTab, tab, f32, f32::MIN_POSITIVE..=f32::MAX);
property!(Width, SetWidth, width_limit, f32, 0.0..=f32::MAX);
property!(Height, SetHeight, height_limit, f32, 0.0..=f32::MAX);
unsafe extern "win64" fn SetSpacing(this: This<Text>, method: u32, height: f32, baseline: f32) -> u32 {
    if method > 1 || height < 0.0 { return E_INVALIDARG }
    let mut s = this.style.lock().unwrap();
    (s.spacing, s.height, s.baseline) = (method, height, baseline);
    S_OK
}
unsafe extern "win64" fn Spacing(this: This<Text>, method: *mut u32, height: *mut f32, baseline: *mut f32) -> u32 {
    if method.is_null() || height.is_null() || baseline.is_null() { return E_POINTER }
    let s = this.style.lock().unwrap();
    (*method, *height, *baseline) = (s.spacing, s.height, s.baseline);
    S_OK
}
unsafe extern "win64" fn Collection(_: This<Text>, out: *mut usize) -> u32 { fonts::collection(out) }
unsafe extern "win64" fn Weight(this: This<Text>) -> u32 { this.style.lock().unwrap().weight }
unsafe extern "win64" fn FontStyle(this: This<Text>) -> u32 { this.style.lock().unwrap().style }
unsafe extern "win64" fn Stretch(this: This<Text>) -> u32 { this.style.lock().unwrap().stretch }
unsafe extern "win64" fn Size(this: This<Text>) -> f32 { this.style.lock().unwrap().size }
unsafe extern "win64" fn FamilyLength(this: This<Text>) -> u32 {
    this.style.lock().unwrap().family.encode_utf16().count() as u32
}
unsafe extern "win64" fn Family(this: This<Text>, out: *mut u16, room: u32) -> u32 {
    copy(&this.style.lock().unwrap().family, out, room)
}
unsafe extern "win64" fn LocaleLength(this: This<Text>) -> u32 {
    this.style.lock().unwrap().locale.encode_utf16().count() as u32
}
unsafe extern "win64" fn Locale(this: This<Text>, out: *mut u16, room: u32) -> u32 {
    copy(&this.style.lock().unwrap().locale, out, room)
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct Line { length: u32, spaces: u32, newline: u32, height: f32, baseline: f32, trimmed: i32 }
narrow::same!(Line);
#[repr(C)]
#[derive(Default)]
struct Bounds {
    left: f32, top: f32, width: f32, full: f32, height: f32, max_width: f32, max_height: f32, depth: u32, lines: u32,
}
narrow::same!(Bounds);

unsafe fn measure(this: This<Text>) -> Option<(Bounds, Vec<Line>)> {
    let s = this.style.lock().unwrap().clone();
    let text = this.text.as_ref()?;
    let font = fonts::sized(&s.family, s.weight, s.stretch, s.style, s.size);
    if font.0.is_null() { return None }
    let string = Owned::string(text);
    let rich = Owned(CFAttributedStringCreateMutable(null(), 0));
    CFAttributedStringReplaceString(rich.0, Range { start: 0, len: 0 }, string.0);
    let all = Range { start: 0, len: text.len() as isize };
    CFAttributedStringSetAttribute(rich.0, all, kCTFontAttributeName, font.0);
    let typesetter = Owned(CTTypesetterCreateWithAttributedString(rich.0));
    if typesetter.0.is_null() { return None }
    let mut bounds = Bounds { max_width: s.width_limit, max_height: s.height_limit, depth: 1, ..Bounds::default() };
    let mut lines = Vec::new();
    let mut start = 0;
    loop {
        let mut ascent = CTFontGetAscent(font.0);
        let mut descent = CTFontGetDescent(font.0);
        let mut leading = CTFontGetLeading(font.0);
        let mut line = Line::default();
        if start < text.len() {
            let width = if s.wrap == 1 { f64::MAX } else { s.width_limit as f64 };
            let next = if s.wrap == 4 { CTTypesetterSuggestClusterBreak } else { CTTypesetterSuggestLineBreak };
            let len = next(typesetter.0, start as isize, width).max(1) as usize;
            let mut end = (start + len).min(text.len());
            // Even at zero width, do not split a surrogate pair or CRLF.
            if end < text.len() && ((0xdc00..=0xdfff).contains(&text[end]) || (text[end-1] == 13 && text[end] == 10)) {
                end += 1;
            }
            let range = Range { start: start as isize, len: (end - start) as isize };
            let native = Owned(CTTypesetterCreateLine(typesetter.0, range));
            if native.0.is_null() { return None }
            let full = CTLineGetTypographicBounds(native.0, &mut ascent, &mut descent, &mut leading);
            bounds.full = bounds.full.max(full as f32);
            bounds.width = bounds.width.max((full - CTLineGetTrailingWhitespaceWidth(native.0)) as f32);
            let part = &text[start..end];
            line.length = part.len() as u32;
            line.newline = if part.ends_with(&[13, 10]) { 2 } else { matches!(part.last(), Some(10 | 13)) as u32 };
            line.spaces = part.iter().rev().take_while(|&&c| matches!(c, 9 | 10 | 13 | 32)).count() as u32;
            start = end;
        }
        if s.spacing == 1 {
            (line.height, line.baseline) = (s.height, s.baseline);
        } else {
            line.height = (ascent + descent + leading) as f32;
            line.baseline = ascent as f32;
        }
        bounds.height += line.height;
        lines.push(line);
        if start == text.len() && line.newline == 0 { break }
    }
    bounds.lines = lines.len() as u32;
    let extra = s.width_limit - bounds.width;
    bounds.left = match s.alignment { 2 => extra / 2.0, a if a ^ s.reading == 1 => extra, _ => 0.0 };
    let extra = s.height_limit - bounds.height;
    bounds.top = match s.paragraph { 1 => extra, 2 => extra / 2.0, _ => 0.0 };
    Some((bounds, lines))
}
unsafe extern "win64" fn Metrics(this: This<Text>, out: *mut Bounds) -> u32 {
    if out.is_null() { return E_POINTER }
    let Some((bounds, _)) = measure(this) else { return E_FAIL };
    *out = bounds;
    S_OK
}
unsafe extern "win64" fn Lines(this: This<Text>, out: *mut Line, room: u32, count: *mut u32) -> u32 {
    if count.is_null() || (room != 0 && out.is_null()) { return E_POINTER }
    let Some((bounds, lines)) = measure(this) else { return E_FAIL };
    *count = bounds.lines;
    for (i, line) in lines.into_iter().take(room as usize).enumerate() { *out.add(i) = line }
    if room < *count { SMALL_BUFFER } else { S_OK }
}
