//! Files with images: what kinds there are, and reading them.
use super::pixels::{Order, Pixels};
use super::*;
use std::ffi::c_void;

type Raw = *const c_void;
#[repr(C)]
struct Area {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}
#[link(name = "ImageIO", kind = "framework")]
extern "C" {
    static kCGImagePropertyDPIWidth: Raw;
    static kCGImagePropertyDPIHeight: Raw;
    fn CGImageSourceCreateWithData(data: Raw, options: Raw) -> Raw;
    fn CGImageSourceGetCount(source: Raw) -> usize;
    fn CGImageSourceCreateImageAtIndex(source: Raw, index: usize, options: Raw) -> Raw;
    fn CGImageSourceCopyPropertiesAtIndex(source: Raw, index: usize, options: Raw) -> Raw;
    fn CFDictionaryGetValue(dictionary: Raw, key: Raw) -> Raw;
    fn CFNumberGetValue(number: Raw, kind: isize, out: *mut f64) -> bool;
    fn CFDataCreate(allocator: Raw, bytes: *const u8, len: isize) -> Raw;
    fn CFRelease(object: Raw);
    fn CGImageGetWidth(image: Raw) -> usize;
    fn CGImageGetHeight(image: Raw) -> usize;
    fn CGImageGetAlphaInfo(image: Raw) -> u32;
    fn CGColorSpaceCreateDeviceRGB() -> Raw;
    fn CGBitmapContextCreate(data: *mut u8, w: usize, h: usize, bits: usize, stride: usize, space: Raw, info: u32) -> Raw;
    fn CGContextDrawImage(context: Raw, area: Area, image: Raw);
}
/// Something of Core Foundation that is ours. Never null.
struct Owned(Raw);
impl Owned {
    fn new(raw: Raw) -> Option<Owned> {
        (!raw.is_null()).then_some(Owned(raw))
    }
}
impl Drop for Owned {
    fn drop(&mut self) {
        unsafe { CFRelease(self.0) }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Format {
    Png,
    Jpeg,
    Bmp,
    Icon,
    Gif,
    Tiff,
}
impl Format {
    pub const ALL: [Format; 6] = [Format::Png, Format::Jpeg, Format::Bmp, Format::Icon, Format::Gif, Format::Tiff];
    fn of(file: &[u8]) -> Option<Format> {
        let starts: [(&[u8], Format); 7] = [
            (b"\x89PNG", Format::Png),
            (b"\xff\xd8\xff", Format::Jpeg),
            (b"BM", Format::Bmp),
            (b"\0\0\x01\0", Format::Icon),
            (b"GIF8", Format::Gif),
            (b"II*\0", Format::Tiff),
            (b"MM\0*", Format::Tiff),
        ];
        starts.into_iter().find(|(start, _)| file.starts_with(start)).map(|(_, format)| format)
    }
    /// The class of the decoder in Windows. WPF knows some of them.
    pub fn class(self) -> Guid {
        match self {
            Format::Png => guid(0x389ea17b, 0x5078, 0x4cde, 0xb6ef_25c15175c751),
            Format::Jpeg => guid(0x9456a480, 0xe88b, 0x43ea, 0x9e73_0b2d9b71b1ca),
            Format::Bmp => guid(0x6b462062, 0x7cbf, 0x400d, 0x9fdb_813dd10f2778),
            Format::Icon => guid(0xc61bfcdf, 0x2e0f, 0x4aad, 0xa8d7_e06bafebcdfe),
            Format::Gif => guid(0x381dda3c, 0x9ce9, 0x4834, 0xa23e_1f98f8fc52be),
            Format::Tiff => guid(0xb54e85d9, 0xfe23, 0x499f, 0x8b88_6acea713752b),
        }
    }
    fn container(self) -> Guid {
        match self {
            Format::Png => guid(0x1b7cfaf4, 0x713f, 0x473c, 0xbbcd_6137425faeaf),
            Format::Jpeg => guid(0x19e4a5aa, 0x5662, 0x4fc5, 0xa0c0_1758028e1057),
            Format::Bmp => guid(0x0af1d87e, 0xfcfe, 0x4188, 0xbdeb_a7906471cbe3),
            Format::Icon => guid(0xa3a860c4, 0x338f, 0x4c17, 0x919a_fba4b5628f21),
            Format::Gif => guid(0x1f8a5601, 0x7d4d, 0x4cbd, 0x9c82_1bc8d4eeb9a5),
            Format::Tiff => guid(0x163bcc30, 0xe2e9, 0x4f0b, 0x961d_a3e9fdb788a3),
        }
    }
    /// The name, the types for the web, and the endings of files.
    fn texts(self) -> [&'static str; 3] {
        match self {
            Format::Png => ["PNG Decoder", "image/png", ".png"],
            Format::Jpeg => ["JPEG Decoder", "image/jpeg,image/jpe,image/jpg", ".jpeg,.jpe,.jpg,.jfif,.exif"],
            Format::Bmp => ["BMP Decoder", "image/bmp", ".bmp,.dib,.rle"],
            Format::Icon => ["ICO Decoder", "image/ico,image/x-icon", ".ico,.icon"],
            Format::Gif => ["GIF Decoder", "image/gif", ".gif"],
            Format::Tiff => ["TIFF Decoder", "image/tiff,image/tif", ".tiff,.tif"],
        }
    }
}

/// An open file. Its images are only unpacked when they are asked for.
pub struct Decoder {
    format: Format,
    source: Owned,
    count: usize,
}
unsafe impl Send for Decoder {}
unsafe impl Sync for Decoder {}
impl Decoder {
    pub fn new(file: &[u8]) -> Result<Decoder, u32> {
        let format = Format::of(file).ok_or(UNKNOWN_IMAGE)?;
        unsafe {
            let data = Owned::new(CFDataCreate(std::ptr::null(), file.as_ptr(), file.len() as isize)).ok_or(BAD_IMAGE)?;
            let source = Owned::new(CGImageSourceCreateWithData(data.0, std::ptr::null())).ok_or(BAD_IMAGE)?;
            let count = CGImageSourceGetCount(source.0);
            if count == 0 { Err(BAD_IMAGE) } else { Ok(Decoder { format, source, count }) }
        }
    }
    fn dpi(&self, index: usize) -> [f64; 2] {
        const DOUBLE: isize = 13;
        let mut dpi = [96.0; 2];
        unsafe {
            let Some(all) = Owned::new(CGImageSourceCopyPropertiesAtIndex(self.source.0, index, std::ptr::null())) else {
                return dpi;
            };
            for (key, out) in [kCGImagePropertyDPIWidth, kCGImagePropertyDPIHeight].into_iter().zip(&mut dpi) {
                let number = CFDictionaryGetValue(all.0, key);
                let mut value = 0.0;
                if !number.is_null() && CFNumberGetValue(number, DOUBLE, &mut value) && value > 0.0 {
                    *out = value;
                }
            }
        }
        dpi
    }
    fn frame(&self, index: usize) -> Result<Pixels, u32> {
        const PREMULTIPLIED_FIRST_LITTLE_ENDIAN: u32 = 2 | 2 << 12;
        unsafe {
            let image = Owned::new(CGImageSourceCreateImageAtIndex(self.source.0, index, std::ptr::null())).ok_or(BAD_IMAGE)?;
            let (width, height) = (CGImageGetWidth(image.0), CGImageGetHeight(image.0));
            let mut pixels = Pixels::in_order(width as u32, height as u32, Order::PremultipliedBgra)?;
            let space = Owned::new(CGColorSpaceCreateDeviceRGB()).ok_or(BAD_IMAGE)?;
            let info = PREMULTIPLIED_FIRST_LITTLE_ENDIAN;
            let context = CGBitmapContextCreate(pixels.data(), width, height, 8, pixels.stride(), space.0, info);
            let context = Owned::new(context).ok_or(BAD_IMAGE)?;
            CGContextDrawImage(context.0, Area { x: 0.0, y: 0.0, width: width as f64, height: height as f64 }, image.0);
            drop(context);
            pixels.dpi = self.dpi(index);
            // None, or skipped as the first or the last byte.
            let is_opaque = matches!(CGImageGetAlphaInfo(image.0), 0 | 5 | 6);
            pixels.in_other_order(if is_opaque { Order::Bgr32 } else { Order::Bgra })
        }
    }
}
impl Class for Decoder {
    fn interfaces(&self) -> &'static [Interface] {
        const ID: Guid = guid(0x9edde9e7, 0x8dee, 0x47ea, 0x99df_e6faf2ed44bf);
        interfaces!(Decoder, "IWICBitmapDecoder"; [ID] {
            QueryCapability Initialize GetContainerFormat GetDecoderInfo CopyPalette NoMetadata NoPreview GetColorContexts
            NoThumbnail GetFrameCount GetFrame
        })
    }
}
unsafe extern "win64" fn QueryCapability(_: This<Decoder>, _stream: usize, out: *mut u32) -> u32 {
    const CAN_DECODE_ALL_IMAGES: u32 = 2;
    *out = CAN_DECODE_ALL_IMAGES;
    S_OK
}
/// Those that we give out have a file already.
unsafe extern "win64" fn Initialize(_: This<Decoder>, _stream: usize, _options: u32) -> u32 {
    WRONG_STATE
}
unsafe extern "win64" fn GetContainerFormat(this: This<Decoder>, out: *mut Guid) -> u32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    *out = this.format.container();
    S_OK
}
unsafe extern "win64" fn GetDecoderInfo(this: This<Decoder>, out: *mut usize) -> u32 {
    hand(Ok(Info(this.format)), out)
}
unsafe extern "win64" fn CopyPalette(_: This<Decoder>, _palette: usize) -> u32 {
    NO_PALETTE
}
unsafe extern "win64" fn NoPreview(this: usize, out: *mut usize) -> u32 {
    NoMetadata(this, out)
}
unsafe extern "win64" fn GetFrameCount(this: This<Decoder>, out: *mut u32) -> u32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    *out = this.count as u32;
    S_OK
}
unsafe extern "win64" fn GetFrame(this: This<Decoder>, index: u32, out: *mut usize) -> u32 {
    const NO_FRAME: u32 = 0x8898_2f62;
    if index as usize >= this.count {
        return hand::<Picture>(Err(NO_FRAME), out);
    }
    hand(this.frame(index as usize).map(|p| Picture::new(Kind::Frame, Some(p))), out)
}

/// What there is to know about a decoder.
pub struct Info(pub Format);
impl Class for Info {
    fn interfaces(&self) -> &'static [Interface] {
        const COMPONENT: Guid = guid(0x23bc3f0a, 0x698b, 0x4357, 0x886b_f24d50671334);
        const CODEC: Guid = guid(0xe87a44c4, 0xb76e, 0x4c47, 0x8b09_298eb12a2714);
        const DECODER: Guid = guid(0xd8cd007f, 0xd08f, 0x4191, 0x9bfc_236ea7f0e4b5);
        interfaces!(Info, "IWICBitmapDecoderInfo"; [DECODER, CODEC, COMPONENT] {
            GetComponentType GetCLSID GetSigningStatus GetAuthor GetVendorGUID GetVersion GetVersion GetFriendlyName
            InfoContainerFormat "GetPixelFormats" GetVersion GetAuthor GetAuthor GetMimeTypes GetFileExtensions
            Supports No IsLossless Supports "MatchesMimeType" "GetPatterns" "MatchesPattern" "CreateInstance"
        })
    }
}
/// The length counts the zero at the end. Without room only that is given out.
unsafe fn give_text(text: &str, room: u32, out: *mut u16, len: *mut u32) -> u32 {
    let units: Vec<u16> = text.encode_utf16().chain([0]).collect();
    if !len.is_null() {
        *len = units.len() as u32;
    }
    if out.is_null() || room == 0 {
        return if len.is_null() { E_INVALIDARG } else { S_OK };
    }
    if (room as usize) < units.len() {
        const SMALL_BUFFER: u32 = 0x8898_2f8c;
        return SMALL_BUFFER;
    }
    std::ptr::copy_nonoverlapping(units.as_ptr(), out, units.len());
    S_OK
}
unsafe extern "win64" fn GetComponentType(_: This<Info>, out: *mut u32) -> u32 {
    const DECODER: u32 = 1;
    *out = DECODER;
    S_OK
}
unsafe extern "win64" fn GetCLSID(this: This<Info>, out: *mut Guid) -> u32 {
    *out = this.0.class();
    S_OK
}
unsafe extern "win64" fn GetSigningStatus(_: This<Info>, out: *mut u32) -> u32 {
    const SIGNED: u32 = 1;
    *out = SIGNED;
    S_OK
}
unsafe extern "win64" fn GetVendorGUID(_: This<Info>, out: *mut Guid) -> u32 {
    *out = guid(0xf0e749ca, 0xedef, 0x4589, 0xa73a_ee0e626a2a2b); // GUID_VendorMicrosoft
    S_OK
}
unsafe extern "win64" fn GetAuthor(_: This<Info>, room: u32, out: *mut u16, len: *mut u32) -> u32 {
    give_text("Suttung", room, out, len)
}
unsafe extern "win64" fn GetVersion(_: This<Info>, room: u32, out: *mut u16, len: *mut u32) -> u32 {
    give_text("1.0.0.0", room, out, len)
}
unsafe extern "win64" fn GetFriendlyName(this: This<Info>, room: u32, out: *mut u16, len: *mut u32) -> u32 {
    give_text(this.0.texts()[0], room, out, len)
}
unsafe extern "win64" fn GetMimeTypes(this: This<Info>, room: u32, out: *mut u16, len: *mut u32) -> u32 {
    give_text(this.0.texts()[1], room, out, len)
}
unsafe extern "win64" fn GetFileExtensions(this: This<Info>, room: u32, out: *mut u16, len: *mut u32) -> u32 {
    give_text(this.0.texts()[2], room, out, len)
}
unsafe extern "win64" fn InfoContainerFormat(this: This<Info>, out: *mut Guid) -> u32 {
    *out = this.0.container();
    S_OK
}
/// Several images in one file, which may be an animation.
unsafe extern "win64" fn Supports(this: This<Info>, out: *mut i32) -> u32 {
    *out = matches!(this.0, Format::Gif | Format::Tiff | Format::Icon) as i32;
    S_OK
}
unsafe extern "win64" fn No(_: This<Info>, out: *mut i32) -> u32 {
    *out = 0;
    S_OK
}
unsafe extern "win64" fn IsLossless(this: This<Info>, out: *mut i32) -> u32 {
    *out = (this.0 != Format::Jpeg) as i32;
    S_OK
}
