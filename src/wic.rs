//! windowscodecs.dll, the Windows Imaging Component: reading images with ImageIO of macOS, and
//! changing their format and size. Everything is done at once and kept in memory. Writing images,
//! palettes and metadata do not exist.
#![allow(non_snake_case)]
mod codec;
mod pixels;

use crate::kernel32::{files, str_w, unix_path};
use crate::modules::Handle;
use codec::{Decoder, Format as Codec, Info};
use gunnlod::com::{self, guid, Class, Guid, Interface, Ref, This, E_INVALIDARG, E_POINTER, S_OK};
use gunnlod::interfaces;
use pixels::Pixels;
use std::sync::{Mutex, OnceLock};

const WRONG_STATE: u32 = 0x8898_2f04;
const NOT_INITIALIZED: u32 = 0x8898_2f0c;
const UNKNOWN_IMAGE: u32 = 0x8898_2f50;
const BAD_IMAGE: u32 = 0x8898_2f60;
const NO_THUMBNAIL: u32 = 0x8898_2f44;
const NO_PALETTE: u32 = 0x8898_2f45;
const UNSUPPORTED_FORMAT: u32 = 0x8898_2f80;
const UNSUPPORTED: u32 = 0x8898_2f81;

pub const FACTORIES: [Guid; 2] = [
    guid(0xcacaf262, 0x9370, 0x4615, 0xa13b_9f5539da4c0a),
    guid(0x317d06e8, 0x5f24, 0x433d, 0xbdf7_79ce68d8abc2),
];

/// Gives out an object. Its first interface is the main one.
unsafe fn hand<T: Class>(object: Result<T, u32>, out: *mut usize) -> u32 {
    if out.is_null() {
        return E_POINTER;
    }
    *out = 0;
    match object {
        Ok(object) => {
            Ref::new(object).give_to(out);
            S_OK
        }
        Err(code) => code,
    }
}
fn code(result: Result<(), u32>) -> u32 {
    result.err().unwrap_or(S_OK)
}

// --- Functions of the DLL ---

/// Calls the method with this number of any object. Languages without COM use it.
#[unsafe(naked)]
unsafe extern "win64" fn method<const N: usize>() {
    std::arch::naked_asm!("mov rax, [rcx]", "jmp [rax + 8 * {n}]", n = const N)
}
macro_rules! proxies {
    ($($interface:literal { $($name:literal $number:literal)* })*) => {
        [$($((concat!("IWIC", $interface, "_", $name, "_Proxy"), method::<$number> as unsafe extern "win64" fn())),*),*]
    };
}
static PROXIES: &[(&str, unsafe extern "win64" fn())] = &proxies! {
    "ImagingFactory" {
        "CreateDecoderFromStream" 4 "CreateDecoderFromFileHandle" 5 "CreateComponentInfo" 6 "CreateEncoder" 8
        "CreatePalette" 9 "CreateFormatConverter" 10 "CreateBitmapScaler" 11 "CreateBitmapClipper" 12
        "CreateBitmapFlipRotator" 13 "CreateStream" 14 "CreateBitmap" 17 "CreateBitmapFromSource" 18
        "CreateBitmapFromMemory" 20 "CreateBitmapFromHBITMAP" 21 "CreateBitmapFromHICON" 22
        "CreateFastMetadataEncoderFromDecoder" 24 "CreateFastMetadataEncoderFromFrameDecode" 25
        "CreateQueryWriter" 26 "CreateQueryWriterFromReader" 27
    }
    "BitmapSource" { "GetSize" 3 "GetPixelFormat" 4 "GetResolution" 5 "CopyPalette" 6 "CopyPixels" 7 }
    "BitmapFrameDecode" { "GetMetadataQueryReader" 8 "GetColorContexts" 9 "GetThumbnail" 10 }
    "FormatConverter" { "Initialize" 8 }
    "BitmapScaler" { "Initialize" 8 }
    "BitmapClipper" { "Initialize" 8 }
    "BitmapFlipRotator" { "Initialize" 8 }
    "Bitmap" { "Lock" 8 "SetPalette" 9 "SetResolution" 10 }
    "BitmapLock" { "GetStride" 4 "GetDataPointer_STA" 5 }
    "BitmapDecoder" {
        "GetDecoderInfo" 6 "CopyPalette" 7 "GetMetadataQueryReader" 8 "GetPreview" 9 "GetColorContexts" 10
        "GetThumbnail" 11 "GetFrameCount" 12 "GetFrame" 13
    }
    "ComponentInfo" { "GetCLSID" 4 "GetAuthor" 6 "GetVersion" 8 "GetSpecVersion" 9 "GetFriendlyName" 10 }
    "BitmapCodecInfo" {
        "GetContainerFormat" 11 "GetDeviceManufacturer" 14 "GetDeviceModels" 15 "GetMimeTypes" 16
        "GetFileExtensions" 17 "DoesSupportAnimation" 18 "DoesSupportLossless" 20 "DoesSupportMultiframe" 21
    }
};
crate::modules::api! { lookup_functions: WICCreateImagingFactory_Proxy WICConvertBitmapSource }
pub fn lookup(name: &str) -> Option<usize> {
    if name == "*" {
        crate::modules::list(&PROXIES.iter().map(|p| p.0).collect::<Vec<_>>());
    }
    let proxy = PROXIES.iter().find(|p| p.0 == name).map(|p| p.1 as usize);
    proxy.or_else(|| lookup_functions(name))
}

unsafe extern "win64" fn WICCreateImagingFactory_Proxy(_version: u32, out: *mut usize) -> u32 {
    hand(Ok(Factory), out)
}
pub unsafe fn create_factory(interface: *const Guid, out: *mut usize) -> u32 {
    com::query(com::from_address::<Factory>(Ref::new(Factory).address()), interface, out)
}
unsafe extern "win64" fn WICConvertBitmapSource(format: *const Guid, source: usize, out: *mut usize) -> u32 {
    hand(Pixels::from_source(source).and_then(|p| Ok(Picture::new(Kind::Converter, Some(p.converted(&*format)?)))), out)
}

struct Factory;
impl Class for Factory {
    fn interfaces(&self) -> &'static [Interface] {
        const ID: Guid = guid(0xec5ec8a9, 0xc395, 0x4314, 0x9c77_54d7a935ff70);
        interfaces!(Factory, "IWICImagingFactory"; [ID] {
            CreateDecoderFromFilename CreateDecoderFromStream CreateDecoderFromFileHandle CreateComponentInfo "CreateDecoder"
            CreateEncoder "CreatePalette" CreateFormatConverter CreateBitmapScaler CreateBitmapClipper CreateBitmapFlipRotator
            "CreateStream" "CreateColorContext" "CreateColorTransformer" CreateBitmap CreateBitmapFromSource
            CreateBitmapFromSourceRect CreateBitmapFromMemory "CreateBitmapFromHBITMAP" "CreateBitmapFromHICON"
            "CreateComponentEnumerator" "CreateFastMetadataEncoderFromDecoder" "CreateFastMetadataEncoderFromFrameDecode"
            "CreateQueryWriter" "CreateQueryWriterFromReader"
        })
    }
}
unsafe extern "win64" fn CreateDecoderFromFilename(
    _: This<Factory>, name: *const u16, _vendor: usize, _access: u32, _options: u32, out: *mut usize,
) -> u32 {
    const NOT_FOUND: u32 = 0x8007_0002;
    if name.is_null() {
        return E_INVALIDARG;
    }
    let file = unix_path(&str_w(name)).and_then(|p| std::fs::read(&*p.to_string_lossy()).ok());
    hand(file.ok_or(NOT_FOUND).and_then(|f| Decoder::new(&f)), out)
}
unsafe extern "win64" fn CreateDecoderFromStream(
    _: This<Factory>, stream: usize, _vendor: usize, _options: u32, out: *mut usize,
) -> u32 {
    hand(read_stream(stream).and_then(|f| Decoder::new(&f)), out)
}
unsafe extern "win64" fn CreateDecoderFromFileHandle(
    _: This<Factory>, file: Handle, _vendor: usize, _options: u32, out: *mut usize,
) -> u32 {
    let file = files::path_of(file).and_then(|p| std::fs::read(p).ok());
    hand(file.ok_or(E_INVALIDARG).and_then(|f| Decoder::new(&f)), out)
}
/// The whole contents of an IStream.
unsafe fn read_stream(stream: usize) -> Result<Vec<u8>, u32> {
    if stream == 0 {
        return Err(E_INVALIDARG);
    }
    let methods = *(stream as *const *const usize);
    let read: unsafe extern "win64" fn(usize, *mut u8, u32, *mut u32) -> u32 = std::mem::transmute(*methods.add(3));
    let seek: unsafe extern "win64" fn(usize, i64, u32, *mut u64) -> u32 = std::mem::transmute(*methods.add(5));
    let mut place = 0;
    let _ = seek(stream, 0, 0, &mut place); // some can only be read once, from the start
    let mut all = Vec::new();
    let mut part = vec![0; 0x1_0000];
    loop {
        let mut count = 0;
        let result = read(stream, part.as_mut_ptr(), part.len() as u32, &mut count);
        if result as i32 <= -1 {
            return Err(result);
        }
        if count == 0 {
            return Ok(all);
        }
        all.extend(&part[..(count as usize).min(part.len())]);
    }
}
unsafe extern "win64" fn CreateComponentInfo(_: This<Factory>, class: *const Guid, out: *mut usize) -> u32 {
    let codec = Codec::ALL.into_iter().find(|c| c.class() == *class);
    hand(codec.map(Info).ok_or(UNSUPPORTED), out)
}
unsafe extern "win64" fn CreateEncoder(_: This<Factory>, _container: usize, _vendor: usize, out: *mut usize) -> u32 {
    const NO_COMPONENT: u32 = 0x8898_2f50;
    if !out.is_null() {
        *out = 0;
    }
    NO_COMPONENT
}
unsafe extern "win64" fn CreateFormatConverter(_: This<Factory>, out: *mut usize) -> u32 {
    hand(Ok(Picture::new(Kind::Converter, None)), out)
}
unsafe extern "win64" fn CreateBitmapScaler(_: This<Factory>, out: *mut usize) -> u32 {
    hand(Ok(Picture::new(Kind::Scaler, None)), out)
}
unsafe extern "win64" fn CreateBitmapClipper(_: This<Factory>, out: *mut usize) -> u32 {
    hand(Ok(Picture::new(Kind::Clipper, None)), out)
}
unsafe extern "win64" fn CreateBitmapFlipRotator(_: This<Factory>, out: *mut usize) -> u32 {
    hand(Ok(Picture::new(Kind::FlipRotator, None)), out)
}
unsafe extern "win64" fn CreateBitmap(
    _: This<Factory>, width: u32, height: u32, format: *const Guid, _cache: u32, out: *mut usize,
) -> u32 {
    hand(Pixels::new(width, height, &*format).map(|p| Picture::new(Kind::Bitmap, Some(p))), out)
}
unsafe extern "win64" fn CreateBitmapFromSource(_: This<Factory>, source: usize, _cache: u32, out: *mut usize) -> u32 {
    hand(Pixels::from_source(source).map(|p| Picture::new(Kind::Bitmap, Some(p))), out)
}
unsafe extern "win64" fn CreateBitmapFromSourceRect(
    _: This<Factory>, source: usize, x: u32, y: u32, width: u32, height: u32, out: *mut usize,
) -> u32 {
    let part = Pixels::from_source(source).and_then(|p| p.part([x, y, width, height]));
    hand(part.map(|p| Picture::new(Kind::Bitmap, Some(p))), out)
}
unsafe extern "win64" fn CreateBitmapFromMemory(
    _: This<Factory>, width: u32, height: u32, format: *const Guid, stride: u32, size: u32, data: *const u8, out: *mut usize,
) -> u32 {
    if data.is_null() {
        return E_INVALIDARG;
    }
    let pixels = Pixels::new(width, height, &*format).and_then(|p| {
        let row = p.stride();
        let needed = (height as usize - 1) * stride as usize + row;
        if (stride as usize) < row || (size as usize) < needed {
            return Err(E_INVALIDARG);
        }
        for y in 0..height as usize {
            std::ptr::copy_nonoverlapping(data.add(y * stride as usize), p.data().add(y * row), row);
        }
        Ok(p)
    });
    hand(pixels.map(|p| Picture::new(Kind::Bitmap, Some(p))), out)
}

// --- Everything that has pixels ---

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Frame,
    Bitmap,
    Converter,
    Scaler,
    Clipper,
    FlipRotator,
}
/// Has no pixels until `Initialize` for those that are made from another picture.
pub(crate) struct Picture {
    kind: Kind,
    pixels: OnceLock<Pixels>,
    dpi: Mutex<[f64; 2]>,
}
impl Picture {
    fn new(kind: Kind, pixels: Option<Pixels>) -> Picture {
        let dpi = Mutex::new(pixels.as_ref().map_or([96.0; 2], |p| p.dpi));
        let place = OnceLock::new();
        if let Some(pixels) = pixels {
            let _ = place.set(pixels);
        }
        Picture { kind, pixels: place, dpi }
    }
    fn pixels(&self) -> Result<&Pixels, u32> {
        self.pixels.get().ok_or(NOT_INITIALIZED)
    }
    unsafe fn fill(&self, source: usize, change: impl FnOnce(Pixels) -> Result<Pixels, u32>) -> u32 {
        code(Pixels::from_source(source).and_then(change).and_then(|pixels| {
            *self.dpi.lock().unwrap() = pixels.dpi;
            self.pixels.set(pixels).map_err(|_| WRONG_STATE)
        }))
    }
}
impl Class for Picture {
    fn interfaces(&self) -> &'static [Interface] {
        const SOURCE: Guid = guid(0x00000120, 0xa8f2, 0x4877, 0xba0a_fd2b6645fb94);
        const FRAME: Guid = guid(0x3b16811b, 0x6a43, 0x4ec9, 0xa813_3d930c13b940);
        const BITMAP: Guid = guid(0x00000121, 0xa8f2, 0x4877, 0xba0a_fd2b6645fb94);
        const CONVERTER: Guid = guid(0x00000301, 0xa8f2, 0x4877, 0xba0a_fd2b6645fb94);
        const SCALER: Guid = guid(0x00000302, 0xa8f2, 0x4877, 0xba0a_fd2b6645fb94);
        const CLIPPER: Guid = guid(0xe4fbcf03, 0x223d, 0x4e81, 0x9333_d635556dd1b5);
        const FLIP_ROTATOR: Guid = guid(0x5009834f, 0x2d6a, 0x41ce, 0x9e1b_17c5aff7a782);
        macro_rules! picture {
            ($name:literal, $id:ident, $($own:tt)*) => {
                interfaces!(Picture, $name; [$id, SOURCE] { GetSize GetPixelFormat GetResolution CopyPalette CopyPixels $($own)* })
            };
        }
        match self.kind {
            Kind::Frame => picture!("IWICBitmapFrameDecode", FRAME, NoMetadata GetColorContexts NoThumbnail),
            Kind::Bitmap => picture!("IWICBitmap", BITMAP, Lock "SetPalette" SetResolution),
            Kind::Converter => picture!("IWICFormatConverter", CONVERTER, InitializeConverter CanConvert),
            Kind::Scaler => picture!("IWICBitmapScaler", SCALER, InitializeScaler),
            Kind::Clipper => picture!("IWICBitmapClipper", CLIPPER, InitializeClipper),
            Kind::FlipRotator => picture!("IWICBitmapFlipRotator", FLIP_ROTATOR, InitializeFlipRotator),
        }
    }
}
unsafe extern "win64" fn GetSize(this: This<Picture>, width: *mut u32, height: *mut u32) -> u32 {
    if width.is_null() || height.is_null() {
        return E_INVALIDARG;
    }
    code(this.pixels().map(|p| (*width, *height) = (p.width, p.height)))
}
unsafe extern "win64" fn GetPixelFormat(this: This<Picture>, out: *mut Guid) -> u32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    code(this.pixels().map(|p| *out = p.format()))
}
unsafe extern "win64" fn GetResolution(this: This<Picture>, x: *mut f64, y: *mut f64) -> u32 {
    if x.is_null() || y.is_null() {
        return E_INVALIDARG;
    }
    [*x, *y] = *this.dpi.lock().unwrap();
    S_OK
}
unsafe extern "win64" fn SetResolution(this: This<Picture>, x: f64, y: f64) -> u32 {
    *this.dpi.lock().unwrap() = [x, y];
    S_OK
}
unsafe extern "win64" fn CopyPalette(_: This<Picture>, _palette: usize) -> u32 {
    NO_PALETTE
}
/// A part of the picture as left, top, width and height. Null stands for all of it.
unsafe fn area(part: *const [i32; 4], p: &Pixels) -> Result<[u32; 4], u32> {
    if part.is_null() {
        return Ok([0, 0, p.width, p.height]);
    }
    let [x, y, width, height] = *part;
    let fits = |at: i32, len: i32, all: u32| at >= 0 && len > 0 && i64::from(at) + i64::from(len) <= i64::from(all);
    if fits(x, width, p.width) && fits(y, height, p.height) {
        Ok([x as u32, y as u32, width as u32, height as u32])
    } else {
        Err(E_INVALIDARG)
    }
}
unsafe extern "win64" fn CopyPixels(this: This<Picture>, part: *const [i32; 4], stride: u32, size: u32, out: *mut u8) -> u32 {
    const SMALL_BUFFER: u32 = 0x8898_2f8c;
    if out.is_null() {
        return E_INVALIDARG;
    }
    code(this.pixels().and_then(|p| {
        let [x, y, width, height] = area(part, p)?.map(|n| n as usize);
        let row = width * p.pixel_size();
        if (stride as usize) < row || (size as usize) < (height - 1) * stride as usize + row {
            return Err(SMALL_BUFFER);
        }
        for i in 0..height {
            let from = p.data().add((y + i) * p.stride() + x * p.pixel_size());
            std::ptr::copy_nonoverlapping(from, out.add(i * stride as usize), row);
        }
        Ok(())
    }))
}
unsafe extern "win64" fn NoMetadata(_: usize, out: *mut usize) -> u32 {
    if !out.is_null() {
        *out = 0;
    }
    UNSUPPORTED
}
unsafe extern "win64" fn NoThumbnail(_: usize, out: *mut usize) -> u32 {
    if !out.is_null() {
        *out = 0;
    }
    NO_THUMBNAIL
}
/// ImageIO has used the profile already.
unsafe extern "win64" fn GetColorContexts(_: usize, _room: u32, _out: usize, count: *mut u32) -> u32 {
    if count.is_null() {
        return E_INVALIDARG;
    }
    *count = 0;
    S_OK
}
unsafe extern "win64" fn InitializeConverter(
    this: This<Picture>, source: usize, format: *const Guid, _dither: u32, _palette: usize, _threshold: f64, _kind: u32,
) -> u32 {
    this.fill(source, |p| p.converted(&*format))
}
unsafe extern "win64" fn CanConvert(_: This<Picture>, from: *const Guid, to: *const Guid, out: *mut i32) -> u32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    *out = (pixels::is_known(&*from) && pixels::is_known(&*to)) as i32;
    S_OK
}
unsafe extern "win64" fn InitializeScaler(this: This<Picture>, source: usize, width: u32, height: u32, mode: u32) -> u32 {
    const NEAREST_NEIGHBOR: u32 = 0;
    this.fill(source, |p| p.scaled(width, height, mode != NEAREST_NEIGHBOR))
}
unsafe extern "win64" fn InitializeClipper(this: This<Picture>, source: usize, part: *const [i32; 4]) -> u32 {
    this.fill(source, |p| {
        let part = area(part, &p)?;
        p.part(part)
    })
}
unsafe extern "win64" fn InitializeFlipRotator(this: This<Picture>, source: usize, how: u32) -> u32 {
    this.fill(source, |p| p.turned(how))
}

/// The pixels of a bitmap while the program works on them.
struct Lock {
    picture: Ref<Picture>,
    area: [u32; 4],
}
impl Class for Lock {
    fn interfaces(&self) -> &'static [Interface] {
        const ID: Guid = guid(0x00000123, 0xa8f2, 0x4877, 0xba0a_fd2b6645fb94);
        interfaces!(Lock, "IWICBitmapLock"; [ID] { LockSize LockStride LockData LockFormat })
    }
}
unsafe extern "win64" fn Lock(this: This<Picture>, part: *const [i32; 4], _access: u32, out: *mut usize) -> u32 {
    let lock = this.pixels().and_then(|p| area(part, p)).map(|area| Lock { picture: this.object(), area });
    hand(lock, out)
}
unsafe extern "win64" fn LockSize(this: This<Lock>, width: *mut u32, height: *mut u32) -> u32 {
    if width.is_null() || height.is_null() {
        return E_INVALIDARG;
    }
    (*width, *height) = (this.area[2], this.area[3]);
    S_OK
}
unsafe extern "win64" fn LockStride(this: This<Lock>, out: *mut u32) -> u32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    code(this.picture.pixels().map(|p| *out = p.stride() as u32))
}
unsafe extern "win64" fn LockData(this: This<Lock>, size: *mut u32, out: *mut *mut u8) -> u32 {
    if size.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    code(this.picture.pixels().map(|p| {
        let [x, y, width, height] = this.area.map(|n| n as usize);
        *size = ((height - 1) * p.stride() + width * p.pixel_size()) as u32;
        *out = p.data().add(y * p.stride() + x * p.pixel_size());
    }))
}
unsafe extern "win64" fn LockFormat(this: This<Lock>, out: *mut Guid) -> u32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    code(this.picture.pixels().map(|p| *out = p.format()))
}
