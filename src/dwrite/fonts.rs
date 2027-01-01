//! A collection groups Core Text descriptors by family. Opening a face is lazy.
//! Besides the collection of the system there are those of fonts that a program brings along, see `files`.
use super::files::FontFile;
use super::glyphs::{GetGlyphRunOutline, GetRecommendedRenderingMode};
use super::*;
use std::collections::BTreeMap;
use std::ptr::null;
use std::sync::Arc;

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
    fn CTFontCreateWithFontDescriptor(descriptor: Raw, size: f64, matrix: Raw) -> Raw;
    fn CTFontManagerCreateFontDescriptorsFromData(data: Raw) -> Raw;
    fn CFDataCreate(allocator: Raw, bytes: *const u8, len: isize) -> Raw;
    fn CFRetain(object: Raw) -> Raw;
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

pub(super) struct Member {
    name: String,
    style: String,
    weight: u32,
    italic: u32,
    stretch: u32,
    /// Only for fonts that are not those of the system.
    brought: Option<Brought>,
}
struct Brought { descriptor: Owned, file: Ref<FontFile>, index: u32 }
pub(super) struct Family { name: String, pub(super) members: Vec<Member> }
type Families = Arc<Vec<Family>>;

/// The family of a font, and what is known about it without opening it.
unsafe fn describe(descriptor: Raw) -> (String, Member) {
    let attribute = |key| Owned(CTFontDescriptorCopyAttribute(descriptor, key)).text();
    let style = attribute(kCTFontStyleNameAttribute);
    let s = style.to_ascii_lowercase().replace(' ', "");
    let weights = [("black", 900), ("heavy", 900), ("extrabold", 800), ("semibold", 600),
        ("demi", 600), ("bold", 700), ("medium", 500), ("thin", 100), ("ultralight", 200), ("light", 300)];
    let weight = weights.iter().find(|(part, _)| s.contains(part)).map_or(400, |w| w.1);
    let italic = if s.contains("italic") { 2 } else if s.contains("oblique") { 1 } else { 0 };
    let stretch = if s.contains("condensed") { 3 } else if s.contains("expanded") { 7 } else { 5 };
    let name = attribute(kCTFontNameAttribute);
    (attribute(kCTFontFamilyNameAttribute), Member { name, style, weight, italic, stretch, brought: None })
}
fn families() -> &'static Families {
    static ALL: OnceLock<Families> = OnceLock::new();
    ALL.get_or_init(|| unsafe {
        let fonts = Owned(CTFontCollectionCreateFromAvailableFonts(null()));
        if fonts.0.is_null() { return Families::default() }
        let descriptors = Owned(CTFontCollectionCreateMatchingFontDescriptors(fonts.0));
        if descriptors.0.is_null() { return Families::default() }
        let mut map = BTreeMap::<String, Vec<Member>>::new();
        for i in 0..CFArrayGetCount(descriptors.0) {
            let (family, member) = describe(CFArrayGetValueAtIndex(descriptors.0, i));
            if family.is_empty() || family.starts_with('.') || member.name.is_empty() { continue }
            map.entry(family).or_default().push(member);
        }
        Arc::new(map.into_iter().map(|(name, members)| Family { name, members }).collect())
    })
}
/// The fonts in the bytes of a file. There are none if it is not a font.
pub(super) unsafe fn from_file(file: &Ref<FontFile>, data: &[u8]) -> Vec<Family> {
    let data = Owned(CFDataCreate(null(), data.as_ptr(), data.len() as isize));
    let descriptors = Owned(CTFontManagerCreateFontDescriptorsFromData(data.0));
    let mut all = Vec::new();
    if descriptors.0.is_null() { return all }
    for i in 0..CFArrayGetCount(descriptors.0) {
        let descriptor = Owned(CFRetain(CFArrayGetValueAtIndex(descriptors.0, i)));
        let (name, mut member) = describe(descriptor.0);
        member.brought = Some(Brought { descriptor, file: file.clone(), index: i as u32 });
        merge(&mut all, vec![Family { name, members: vec![member] }]);
    }
    all
}
pub(super) fn merge(all: &mut Vec<Family>, more: Vec<Family>) {
    for family in more {
        match all.iter_mut().find(|f| f.name == family.name) {
            Some(same) => same.members.extend(family.members),
            None => all.push(family),
        }
    }
}
fn find(families: &[Family], name: &str) -> Option<usize> {
    let name = name.to_lowercase();
    families.iter().position(|f| f.name.to_lowercase() == name)
}
fn best(family: &Family, weight: u32, stretch: u32, style: u32) -> usize {
    let score = |m: &Member| (m.stretch.abs_diff(stretch), (m.italic == 0) != (style == 0),
        m.italic != style, m.weight.abs_diff(weight));
    family.members.iter().enumerate().min_by_key(|(_, m)| score(m)).unwrap().0
}
fn open(name: &str, size: f64) -> Owned {
    let s = Owned::string(&name.encode_utf16().collect::<Vec<_>>());
    unsafe { Owned(CTFontCreateWithName(s.0, size, null())) }
}
impl Member {
    fn open(&self, size: f64) -> Owned {
        match &self.brought {
            Some(b) => unsafe { Owned(CTFontCreateWithFontDescriptor(b.descriptor.0, size, null())) },
            None => open(&self.name, size),
        }
    }
}
pub(super) fn sized(family: &str, weight: u32, stretch: u32, style: u32, size: f32) -> Owned {
    let name = match family.to_ascii_lowercase().as_str() {
        "segoe ui" | "calibri" => "Helvetica Neue",
        "consolas" => "Menlo",
        _ => family,
    };
    let family = find(families(), name).map(|f| &families()[f]);
    let ps = family.map(|f| &f.members[best(f, weight, stretch, style)].name);
    open(ps.map_or(name, String::as_str), size as f64)
}

struct Collection(Families);
impl Class for Collection {
    fn interfaces(&self) -> &'static [Interface] {
        const ID: Guid = guid(0xa84cee02, 0x3eea, 0x4eee, 0xa827_87c1a02a0fcc);
        gunnlod::interfaces!(Collection, "IDWriteFontCollection"; [ID] {
            FamilyCount FamilyAt FindFamily FontOfFace
        })
    }
}
pub(super) unsafe fn collection(out: *mut usize) -> u32 {
    static SYSTEM: OnceLock<Ref<Collection>> = OnceLock::new();
    if out.is_null() { return E_POINTER }
    SYSTEM.get_or_init(|| Ref::new(Collection(families().clone()))).give_to(out);
    S_OK
}
pub(super) unsafe fn give_collection(families: Families, out: *mut usize) {
    Ref::new(Collection(families)).give_to(out);
}
pub(super) unsafe extern "win64" fn GetSystemFontCollection(_: This<Factory>, out: *mut usize, _: i32) -> u32 {
    collection(out)
}
unsafe extern "win64" fn FamilyCount(this: This<Collection>) -> u32 { this.0.len() as u32 }
unsafe extern "win64" fn FamilyAt(this: This<Collection>, i: u32, out: *mut usize) -> u32 {
    if out.is_null() { return E_POINTER }
    *out = 0;
    if i as usize >= this.0.len() { return E_INVALIDARG }
    Ref::new(Group { all: this.0.clone(), at: i as usize }).give_to(out);
    S_OK
}
unsafe extern "win64" fn FontOfFace(this: This<Collection>, face: This<Face>, out: *mut usize) -> u32 {
    const NO_FONT: u32 = 0x8898_5002;
    if out.is_null() { return E_POINTER }
    *out = 0;
    let Some(face) = face.get() else { return E_INVALIDARG };
    if !Arc::ptr_eq(&face.0.group.all, &this.0) { return NO_FONT }
    face.0.give_to(out);
    S_OK
}
unsafe extern "win64" fn FindFamily(this: This<Collection>, name: *const u16, index: *mut u32, found: *mut i32) -> u32 {
    if name.is_null() || index.is_null() || found.is_null() { return E_POINTER }
    let result = find(&this.0, &str_w(name));
    *index = result.map_or(u32::MAX, |i| i as u32);
    *found = result.is_some() as i32;
    S_OK
}

struct Names(String);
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
    copy(&this.0, out, room)
}

struct Group { all: Families, at: usize }
impl Group {
    fn family(&self) -> &Family { &self.all[self.at] }
}
impl Class for Group {
    fn interfaces(&self) -> &'static [Interface] {
        const ID: Guid = guid(0xda20d8ef, 0x812a, 0x4c43, 0x9802_62ec4abd7add);
        const FONT_LIST: Guid = guid(0x1a0d8438, 0x1d97, 0x4ec1, 0xaef9_a2fb86ed6acb);
        gunnlod::interfaces!(Group, "IDWriteFontFamily"; [ID, FONT_LIST] {
            CollectionOf FontCount FontAt FamilyNames FirstMatching "GetMatchingFonts"
        })
    }
}
unsafe extern "win64" fn CollectionOf(this: This<Group>, out: *mut usize) -> u32 {
    if Arc::ptr_eq(&this.all, families()) { return collection(out) }
    if out.is_null() { return E_POINTER }
    give_collection(this.all.clone(), out);
    S_OK
}
unsafe extern "win64" fn FontCount(this: This<Group>) -> u32 { this.family().members.len() as u32 }
unsafe extern "win64" fn FamilyNames(this: This<Group>, out: *mut usize) -> u32 {
    if out.is_null() { return E_POINTER }
    Ref::new(Names(this.family().name.clone())).give_to(out);
    S_OK
}
unsafe extern "win64" fn FontAt(this: This<Group>, i: u32, out: *mut usize) -> u32 {
    if out.is_null() { return E_POINTER }
    *out = 0;
    if i as usize >= this.family().members.len() { return E_INVALIDARG }
    let Some(font) = Font::open(this.object(), i as usize) else { return E_FAIL };
    Ref::new(font).give_to(out);
    S_OK
}
unsafe extern "win64" fn FirstMatching(this: This<Group>, weight: u32, stretch: u32, style: u32, out: *mut usize) -> u32 {
    FontAt(this, best(this.family(), weight, stretch, style) as u32, out)
}

pub(super) struct Font { group: Ref<Group>, member: usize, pub(super) native: Owned }
impl Font {
    fn open(group: Ref<Group>, member: usize) -> Option<Font> {
        let probe = group.family().members[member].open(12.0);
        if probe.0.is_null() { return None }
        // At this size all distances returned by Core Text are in design units.
        let native = group.family().members[member].open(unsafe { CTFontGetUnitsPerEm(probe.0) } as f64);
        (!native.0.is_null()).then_some(Font { group, member, native })
    }
    fn member(&self) -> &Member { &self.group.family().members[self.member] }
    pub(super) fn units(&self) -> f64 { f64::from(unsafe { CTFontGetUnitsPerEm(self.native.0) }) }
    /// In units of the design.
    pub(super) fn advance(&self, glyph: u16) -> f64 {
        const HORIZONTAL: u32 = 1;
        unsafe { CTFontGetAdvancesForGlyphs(self.native.0, HORIZONTAL, &glyph, std::ptr::null_mut(), 1) }
    }
}
/// The face with this number in its file.
pub(super) unsafe fn give_face(all: Families, index: u32, out: *mut usize) -> bool {
    let is_it = |m: &Member| m.brought.as_ref().is_some_and(|b| b.index == index);
    let places = all.iter().enumerate().find_map(|(f, family)| Some((f, family.members.iter().position(is_it)?)));
    let Some((at, member)) = places else { return false };
    let Some(font) = Font::open(Ref::new(Group { all, at }), member) else { return false };
    Ref::new(Face(Ref::new(font))).give_to(out);
    true
}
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
unsafe extern "win64" fn Weight(this: This<Font>) -> u32 { this.member().weight }
unsafe extern "win64" fn Stretch(this: This<Font>) -> u32 { this.member().stretch }
unsafe extern "win64" fn Style(this: This<Font>) -> u32 { this.member().italic }
unsafe extern "win64" fn Zero(_: usize) -> u32 { 0 }
unsafe extern "win64" fn FaceNames(this: This<Font>, out: *mut usize) -> u32 {
    if out.is_null() { return E_POINTER }
    Ref::new(Names(this.member().style.clone())).give_to(out);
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
pub(super) struct Face(pub(super) Ref<Font>);
impl Class for Face {
    fn interfaces(&self) -> &'static [Interface] {
        const ID: Guid = guid(0x5f49804d, 0x7024, 0x4d43, 0xbfa9_d25984f53849);
        gunnlod::interfaces!(Face, "IDWriteFontFace"; [ID] {
            FaceType GetFiles FaceIndex Zero Zero FaceMetrics GlyphCount GlyphMetrics GlyphIndices GetTable ReleaseTable
            GetGlyphRunOutline GetRecommendedRenderingMode PixelMetrics PixelGlyphMetrics
        })
    }
}
/// The fonts of the system have no file that the program could read.
unsafe extern "win64" fn GetFiles(this: This<Face>, count: *mut u32, out: *mut usize) -> u32 {
    if count.is_null() { return E_POINTER }
    let Some(brought) = &this.0.member().brought else {
        gunnlod::once("DirectWrite: the files of the system's fonts are not supported".into());
        return E_NOTIMPL;
    };
    if !out.is_null() {
        if *count == 0 { return E_INVALIDARG }
        brought.file.give_to(out);
    }
    *count = 1;
    S_OK
}
unsafe extern "win64" fn FaceIndex(this: This<Face>) -> u32 {
    this.0.member().brought.as_ref().map_or(0, |b| b.index)
}
/// Rounds a distance of the design to whole pixels, as GDI has them.
fn to_pixels(font: &Font, size: f32, scale: f32) -> impl Fn(f64) -> f64 {
    let pixels = f64::from(size * scale) / font.units();
    move |distance| if pixels > 0.0 { (distance * pixels).round() / pixels } else { distance }
}
unsafe extern "win64" fn PixelMetrics(
    this: This<Face>, size: f32, scale: f32, _matrix: usize, out: *mut [i16; 10],
) -> u32 {
    if out.is_null() { return E_POINTER }
    let mut metrics = [0; 10];
    Metrics(com::from_address(this.0.address()), &mut metrics);
    let round = to_pixels(&this.0, size, scale);
    for distance in &mut metrics[1..] { *distance = round(f64::from(*distance)).round() as i16 }
    *out = metrics;
    S_OK
}
unsafe extern "win64" fn PixelGlyphMetrics(
    this: This<Face>, size: f32, scale: f32, _matrix: usize, _natural: i32, ids: *const u16, n: u32,
    out: *mut [i32; 7], sideways: i32,
) -> u32 {
    let result = GlyphMetrics(this, ids, n, out, sideways);
    if result != S_OK { return result }
    let round = to_pixels(&this.0, size, scale);
    for i in 0..n as usize {
        let metrics = &mut *out.add(i);
        let advance = round(f64::from(metrics[1])).round() as i32;
        // The ink stays as wide as it is.
        metrics[2] += advance - metrics[1];
        metrics[1] = advance;
    }
    S_OK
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
