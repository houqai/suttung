//! The system collection groups Core Text descriptors by family. Opening a face is lazy.
use super::*;
use std::collections::BTreeMap;
use std::ptr::null;

#[repr(C)]
#[derive(Default)]
struct Size { width: f64, height: f64 }
#[repr(C)]
#[derive(Default)]
struct Rect { x: f64, y: f64, size: Size }
extern "C" {
    static kCTFontFamilyNameAttribute: Raw;
    static kCTFontNameAttribute: Raw;
    static kCTFontStyleNameAttribute: Raw;
    fn CTFontCollectionCreateFromAvailableFonts(options: Raw) -> Raw;
    fn CTFontCollectionCreateMatchingFontDescriptors(collection: Raw) -> Raw;
    fn CTFontDescriptorCopyAttribute(descriptor: Raw, key: Raw) -> Raw;
    fn CTFontCreateWithName(name: Raw, size: f64, matrix: Raw) -> Raw;
    fn CTFontGetUnitsPerEm(font: Raw) -> u32;
    fn CTFontGetAscent(font: Raw) -> f64;
    fn CTFontGetDescent(font: Raw) -> f64;
    fn CTFontGetLeading(font: Raw) -> f64;
    fn CTFontGetXHeight(font: Raw) -> f64;
    fn CTFontGetCapHeight(font: Raw) -> f64;
    fn CTFontGetUnderlinePosition(font: Raw) -> f64;
    fn CTFontGetUnderlineThickness(font: Raw) -> f64;
    fn CTFontGetGlyphCount(font: Raw) -> isize;
    fn CTFontGetGlyphsForCharacters(font: Raw, text: *const u16, ids: *mut u16, n: isize) -> bool;
    fn CTFontGetAdvancesForGlyphs(font: Raw, orientation: u32, ids: *const u16, out: *mut Size, n: isize) -> f64;
    fn CTFontGetBoundingRectsForGlyphs(font: Raw, orientation: u32, ids: *const u16, out: *mut Rect, n: isize) -> Rect;
    fn CTFontCopyTable(font: Raw, tag: u32, options: u32) -> Raw;
    fn CFDataGetBytePtr(data: Raw) -> *const u8;
    fn CFDataGetLength(data: Raw) -> isize;
}

struct Member {
    name: String,
    style: String,
    weight: u32,
    italic: u32,
    stretch: u32,
}
struct Family { name: String, members: Vec<Member> }
fn families() -> &'static [Family] {
    static ALL: OnceLock<Vec<Family>> = OnceLock::new();
    ALL.get_or_init(|| unsafe {
        let fonts = Owned(CTFontCollectionCreateFromAvailableFonts(null()));
        if fonts.0.is_null() { return vec![] }
        let descriptors = Owned(CTFontCollectionCreateMatchingFontDescriptors(fonts.0));
        if descriptors.0.is_null() { return vec![] }
        let mut map = BTreeMap::<String, Vec<Member>>::new();
        for i in 0..CFArrayGetCount(descriptors.0) {
            let d = CFArrayGetValueAtIndex(descriptors.0, i);
            let attribute = |key| Owned(CTFontDescriptorCopyAttribute(d, key)).text();
            let family = attribute(kCTFontFamilyNameAttribute);
            let name = attribute(kCTFontNameAttribute);
            if family.is_empty() || family.starts_with('.') || name.is_empty() { continue }
            let style = attribute(kCTFontStyleNameAttribute);
            let s = style.to_ascii_lowercase().replace(' ', "");
            let weights = [("black", 900), ("heavy", 900), ("extrabold", 800), ("semibold", 600),
                ("demi", 600), ("bold", 700), ("medium", 500), ("thin", 100), ("ultralight", 200), ("light", 300)];
            let weight = weights.iter().find(|(part, _)| s.contains(part)).map_or(400, |w| w.1);
            let italic = if s.contains("italic") { 2 } else if s.contains("oblique") { 1 } else { 0 };
            let stretch = if s.contains("condensed") { 3 } else if s.contains("expanded") { 7 } else { 5 };
            map.entry(family).or_default().push(Member { name, style, weight, italic, stretch });
        }
        map.into_iter().map(|(name, members)| Family { name, members }).collect()
    })
}
fn find(name: &str) -> Option<usize> {
    let name = name.to_lowercase();
    families().iter().position(|f| f.name.to_lowercase() == name)
}
fn best(family: usize, weight: u32, stretch: u32, style: u32) -> usize {
    let score = |m: &Member| (m.stretch.abs_diff(stretch), (m.italic == 0) != (style == 0),
        m.italic != style, m.weight.abs_diff(weight));
    families()[family].members.iter().enumerate().min_by_key(|(_, m)| score(m)).unwrap().0
}
fn open(name: &str, size: f64) -> Owned {
    let s = Owned::string(&name.encode_utf16().collect::<Vec<_>>());
    unsafe { Owned(CTFontCreateWithName(s.0, size, null())) }
}
pub(super) fn sized(family: &str, weight: u32, stretch: u32, style: u32, size: f32) -> Owned {
    let name = match family.to_ascii_lowercase().as_str() {
        "segoe ui" | "calibri" => "Helvetica Neue",
        "consolas" => "Menlo",
        _ => family,
    };
    let ps = find(name).map(|f| &families()[f].members[best(f, weight, stretch, style)].name);
    open(ps.map_or(name, String::as_str), size as f64)
}

struct Collection;
impl Class for Collection {
    fn interfaces(&self) -> &'static [Interface] {
        const ID: Guid = guid(0xa84cee02, 0x3eea, 0x4eee, 0xa827_87c1a02a0fcc);
        gunnlod::interfaces!(Collection, "IDWriteFontCollection"; [ID] {
            FamilyCount FamilyAt FindFamily "GetFontFromFontFace"
        })
    }
}
pub(super) unsafe fn collection(out: *mut usize) -> u32 {
    static SYSTEM: OnceLock<Ref<Collection>> = OnceLock::new();
    if out.is_null() { return E_POINTER }
    SYSTEM.get_or_init(|| Ref::new(Collection)).give_to(out);
    S_OK
}
pub(super) unsafe extern "win64" fn GetSystemFontCollection(_: This<Factory>, out: *mut usize, _: i32) -> u32 {
    collection(out)
}
unsafe extern "win64" fn FamilyCount(_: This<Collection>) -> u32 { families().len() as u32 }
unsafe extern "win64" fn FamilyAt(_: This<Collection>, i: u32, out: *mut usize) -> u32 {
    if out.is_null() { return E_POINTER }
    *out = 0;
    if i as usize >= families().len() { return E_INVALIDARG }
    Ref::new(Group(i as usize)).give_to(out);
    S_OK
}
unsafe extern "win64" fn FindFamily(_: This<Collection>, name: *const u16, index: *mut u32, found: *mut i32) -> u32 {
    if name.is_null() || index.is_null() || found.is_null() { return E_POINTER }
    let result = find(&str_w(name));
    *index = result.map_or(u32::MAX, |i| i as u32);
    *found = result.is_some() as i32;
    S_OK
}

struct Names(&'static str);
impl Class for Names {
    fn interfaces(&self) -> &'static [Interface] {
        const ID: Guid = guid(0x08256209, 0x099a, 0x4b34, 0xb86d_c22b110e7771);
        gunnlod::interfaces!(Names, "IDWriteLocalizedStrings"; [ID] {
            Count FindLocale LocaleLength Locale NameLength Name
        })
    }
}
unsafe extern "win64" fn Count(_: This<Names>) -> u32 { 1 }
unsafe extern "win64" fn FindLocale(_: This<Names>, name: *const u16, index: *mut u32, found: *mut i32) -> u32 {
    if name.is_null() || index.is_null() || found.is_null() { return E_POINTER }
    *found = str_w(name).eq_ignore_ascii_case("en-us") as i32;
    *index = if *found == 0 { u32::MAX } else { 0 };
    S_OK
}
unsafe extern "win64" fn LocaleLength(_: This<Names>, i: u32, out: *mut u32) -> u32 {
    if i != 0 || out.is_null() { return E_INVALIDARG }
    *out = 5;
    S_OK
}
unsafe extern "win64" fn Locale(_: This<Names>, i: u32, out: *mut u16, room: u32) -> u32 {
    if i != 0 { return E_INVALIDARG }
    copy("en-us", out, room)
}
unsafe extern "win64" fn NameLength(this: This<Names>, i: u32, out: *mut u32) -> u32 {
    if i != 0 || out.is_null() { return E_INVALIDARG }
    *out = this.0.encode_utf16().count() as u32;
    S_OK
}
unsafe extern "win64" fn Name(this: This<Names>, i: u32, out: *mut u16, room: u32) -> u32 {
    if i != 0 { return E_INVALIDARG }
    copy(this.0, out, room)
}

struct Group(usize);
impl Class for Group {
    fn interfaces(&self) -> &'static [Interface] {
        const ID: Guid = guid(0xda20d8ef, 0x812a, 0x4c43, 0x9802_62ec4abd7add);
        const FONT_LIST: Guid = guid(0x1a0d8438, 0x1d97, 0x4ec1, 0xaef9_a2fb86ed6acb);
        gunnlod::interfaces!(Group, "IDWriteFontFamily"; [ID, FONT_LIST] {
            CollectionOf FontCount FontAt FamilyNames FirstMatching "GetMatchingFonts"
        })
    }
}
unsafe extern "win64" fn CollectionOf(_: This<Group>, out: *mut usize) -> u32 { collection(out) }
unsafe extern "win64" fn FontCount(this: This<Group>) -> u32 { families()[this.0].members.len() as u32 }
unsafe extern "win64" fn FamilyNames(this: This<Group>, out: *mut usize) -> u32 {
    if out.is_null() { return E_POINTER }
    Ref::new(Names(&families()[this.0].name)).give_to(out);
    S_OK
}
unsafe extern "win64" fn FontAt(this: This<Group>, i: u32, out: *mut usize) -> u32 {
    if out.is_null() { return E_POINTER }
    *out = 0;
    let Some(member) = families()[this.0].members.get(i as usize) else { return E_INVALIDARG };
    let probe = open(&member.name, 12.0);
    if probe.0.is_null() { return E_FAIL }
    // At this size all distances returned by Core Text are in design units.
    let em = CTFontGetUnitsPerEm(probe.0);
    let native = open(&member.name, em as f64);
    if native.0.is_null() { return E_FAIL }
    Ref::new(Font { group: this.object(), member, native }).give_to(out);
    S_OK
}
unsafe extern "win64" fn FirstMatching(this: This<Group>, weight: u32, stretch: u32, style: u32, out: *mut usize) -> u32 {
    FontAt(this, best(this.0, weight, stretch, style) as u32, out)
}

struct Font { group: Ref<Group>, member: &'static Member, native: Owned }
impl Class for Font {
    fn interfaces(&self) -> &'static [Interface] {
        const ID: Guid = guid(0xacd16696, 0x8c14, 0x4f5d, 0x877e_fe3fc1d32737);
        gunnlod::interfaces!(Font, "IDWriteFont"; [ID] {
            FamilyOf Weight Stretch Style Zero FaceNames "GetInformationalStrings" Zero Metrics HasCharacter CreateFace
        })
    }
}
unsafe extern "win64" fn FamilyOf(this: This<Font>, out: *mut usize) -> u32 {
    if out.is_null() { return E_POINTER }
    this.group.give_to(out);
    S_OK
}
unsafe extern "win64" fn Weight(this: This<Font>) -> u32 { this.member.weight }
unsafe extern "win64" fn Stretch(this: This<Font>) -> u32 { this.member.stretch }
unsafe extern "win64" fn Style(this: This<Font>) -> u32 { this.member.italic }
unsafe extern "win64" fn Zero(_: usize) -> u32 { 0 }
unsafe extern "win64" fn FaceNames(this: This<Font>, out: *mut usize) -> u32 {
    if out.is_null() { return E_POINTER }
    Ref::new(Names(&this.member.style)).give_to(out);
    S_OK
}
unsafe extern "win64" fn Metrics(this: This<Font>, out: *mut [i16; 10]) {
    let font = this.native.0;
    let x = CTFontGetXHeight(font);
    let thickness = CTFontGetUnderlineThickness(font).round() as i16;
    *out = [CTFontGetUnitsPerEm(font) as i16, CTFontGetAscent(font).round() as i16,
        CTFontGetDescent(font).round() as i16, CTFontGetLeading(font).round() as i16,
        CTFontGetCapHeight(font).round() as i16, x.round() as i16,
        CTFontGetUnderlinePosition(font).round() as i16, thickness, (x / 2.0).round() as i16, thickness];
}
unsafe fn glyph(font: Raw, code: u32) -> u16 {
    let Some(c) = char::from_u32(code) else { return 0 };
    let mut chars = [0; 2];
    let mut ids = [0; 2];
    let text = c.encode_utf16(&mut chars);
    CTFontGetGlyphsForCharacters(font, text.as_ptr(), ids.as_mut_ptr(), text.len() as isize);
    ids[0]
}
unsafe extern "win64" fn HasCharacter(this: This<Font>, code: u32, out: *mut i32) -> u32 {
    if out.is_null() { return E_POINTER }
    *out = (glyph(this.native.0, code) != 0) as i32;
    S_OK
}
unsafe extern "win64" fn CreateFace(this: This<Font>, out: *mut usize) -> u32 {
    if out.is_null() { return E_POINTER }
    Ref::new(Face(this.object())).give_to(out);
    S_OK
}
struct Face(Ref<Font>);
impl Class for Face {
    fn interfaces(&self) -> &'static [Interface] {
        const ID: Guid = guid(0x5f49804d, 0x7024, 0x4d43, 0xbfa9_d25984f53849);
        gunnlod::interfaces!(Face, "IDWriteFontFace"; [ID] {
            FaceType "GetFiles" Zero Zero Zero FaceMetrics GlyphCount GlyphMetrics GlyphIndices GetTable ReleaseTable
            "GetGlyphRunOutline" "GetRecommendedRenderingMode" "GetGdiCompatibleMetrics" "GetGdiCompatibleGlyphMetrics"
        })
    }
}
unsafe extern "win64" fn FaceType(this: This<Face>) -> u32 {
    let cff = Owned(CTFontCopyTable(this.0.native.0, u32::from_be_bytes(*b"CFF "), 0));
    if cff.0.is_null() { 1 } else { 0 }
}
unsafe extern "win64" fn FaceMetrics(this: This<Face>, out: *mut [i16; 10]) {
    Metrics(com::from_address(this.0.address()), out)
}
unsafe extern "win64" fn GlyphCount(this: This<Face>) -> u16 {
    CTFontGetGlyphCount(this.0.native.0).min(65535) as u16
}
unsafe extern "win64" fn GlyphIndices(this: This<Face>, codes: *const u32, n: u32, ids: *mut u16) -> u32 {
    if codes.is_null() || ids.is_null() { return E_POINTER }
    for i in 0..n as usize {
        *ids.add(i) = glyph(this.0.native.0, *codes.add(i));
    }
    S_OK
}
unsafe extern "win64" fn GlyphMetrics(
    this: This<Face>, ids: *const u16, n: u32, out: *mut [i32; 7], sideways: i32,
) -> u32 {
    if ids.is_null() || out.is_null() { return E_POINTER }
    if sideways != 0 { return E_NOTIMPL }
    let font = this.0.native.0;
    let ascent = CTFontGetAscent(font).round() as i32;
    let descent = CTFontGetDescent(font).round() as i32;
    for i in 0..n as usize {
        let mut rect = Rect::default();
        CTFontGetBoundingRectsForGlyphs(font, 1, ids.add(i), &mut rect, 1);
        let advance = CTFontGetAdvancesForGlyphs(font, 1, ids.add(i), std::ptr::null_mut(), 1).round() as i32;
        *out.add(i) = [rect.x.round() as i32, advance, advance - (rect.x + rect.size.width).round() as i32,
            ascent - (rect.y + rect.size.height).round() as i32, ascent + descent, descent + rect.y.round() as i32, ascent];
    }
    S_OK
}
unsafe extern "win64" fn GetTable(
    this: This<Face>, tag: u32, data: *mut Raw, size: *mut u32, context: *mut Raw, exists: *mut i32,
) -> u32 {
    if data.is_null() || size.is_null() || context.is_null() || exists.is_null() { return E_POINTER }
    // DirectWrite puts the first character of a table tag in the low byte.
    let table = CTFontCopyTable(this.0.native.0, tag.swap_bytes(), 0);
    *context = table;
    *exists = (!table.is_null()) as i32;
    *data = if table.is_null() { null() } else { CFDataGetBytePtr(table).cast() };
    *size = if table.is_null() { 0 } else { CFDataGetLength(table) as u32 };
    S_OK
}
unsafe extern "win64" fn ReleaseTable(_: This<Face>, context: Raw) { drop(Owned(context)) }
