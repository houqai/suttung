//! Reading and decoding movies with AVFoundation. All times are in units of 100 ns, as in
//! Media Foundation.
use gunnlod::metal::{self, Id, Obj, Pool};
use gunnlod::msg;
use std::ffi::{c_int, c_void};
use std::path::{Path, PathBuf};

type CfType = *const c_void;

#[repr(C)]
#[derive(Clone, Copy)]
struct CmTime {
    value: i64,
    scale: i32,
    flags: u32,
    epoch: i64,
}
#[repr(C)]
#[derive(Clone, Copy)]
struct CmTimeRange {
    start: CmTime,
    len: CmTime,
}
#[repr(C)]
#[derive(Clone, Copy)]
struct Size {
    width: f64,
    height: f64,
}
/// AudioStreamBasicDescription
#[repr(C)]
struct AudioDescription {
    rate: f64,
    format: u32,
    flags: u32,
    packet_bytes: u32,
    packet_frames: u32,
    frame_bytes: u32,
    channels: u32,
    bits: u32,
    reserved: u32,
}

#[link(name = "AVFoundation", kind = "framework")]
extern "C" {}
#[link(name = "CoreMedia", kind = "framework")]
extern "C" {
    fn CMFormatDescriptionGetMediaSubType(d: CfType) -> u32;
    fn CMAudioFormatDescriptionGetStreamBasicDescription(d: CfType) -> *const AudioDescription;
    fn CMSampleBufferGetPresentationTimeStamp(s: CfType) -> CmTime;
    fn CMSampleBufferGetDuration(s: CfType) -> CmTime;
    fn CMSampleBufferGetImageBuffer(s: CfType) -> CfType;
    fn CMSampleBufferGetDataBuffer(s: CfType) -> CfType;
    fn CMBlockBufferGetDataLength(b: CfType) -> usize;
    fn CMBlockBufferCopyDataBytes(b: CfType, offset: usize, len: usize, out: *mut u8) -> i32;
}
#[link(name = "CoreVideo", kind = "framework")]
extern "C" {
    fn CVPixelBufferLockBaseAddress(b: CfType, flags: u64) -> c_int;
    fn CVPixelBufferUnlockBaseAddress(b: CfType, flags: u64) -> c_int;
    fn CVPixelBufferIsPlanar(b: CfType) -> u8;
    fn CVPixelBufferGetPlaneCount(b: CfType) -> usize;
    fn CVPixelBufferGetBaseAddress(b: CfType) -> *const u8;
    fn CVPixelBufferGetBytesPerRow(b: CfType) -> usize;
    fn CVPixelBufferGetHeight(b: CfType) -> usize;
    fn CVPixelBufferGetBaseAddressOfPlane(b: CfType, plane: usize) -> *const u8;
    fn CVPixelBufferGetBytesPerRowOfPlane(b: CfType, plane: usize) -> usize;
    fn CVPixelBufferGetHeightOfPlane(b: CfType, plane: usize) -> usize;
}
#[link(name = "objc")]
extern "C" {
    fn objc_msgSend_stret();
}

const SECOND: i64 = 10_000_000;
impl CmTime {
    const VALID: u32 = 1;
    fn new(value: i64) -> CmTime {
        CmTime { value, scale: SECOND as i32, flags: CmTime::VALID, epoch: 0 }
    }
    const INFINITE: CmTime = CmTime { value: 0, scale: 0, flags: 5, epoch: 0 };
    fn units(self) -> i64 {
        if self.flags & 0x1d != CmTime::VALID || self.scale == 0 {
            return 0;
        }
        (self.value as i128 * SECOND as i128 / self.scale as i128) as i64
    }
}

/// A four-character code, as macOS writes them.
const fn code(text: &[u8; 4]) -> u32 {
    u32::from_be_bytes(*text)
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Format {
    Video {
        /// The code of the compression, such as "avc1".
        codec: [u8; 4],
        width: u32,
        height: u32,
        /// Frames in 1000 seconds.
        rate: u32,
    },
    Audio { codec: [u8; 4], channels: u32, rate: u32 },
}
/// What the program wants to get.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Output {
    Nv12,
    Yuy2,
    Uyvy,
    Bgra,
    Pcm { bits: u32, float: bool, channels: u32, rate: u32 },
}
pub struct Track {
    object: Obj,
    pub format: Format,
}
pub struct Movie {
    asset: Obj,
    pub duration: i64,
    pub tracks: Vec<Track>,
    /// A file of our own, which goes away with the movie.
    temporary: Option<PathBuf>,
}
// AVFoundation allows any thread to use these.
unsafe impl Send for Movie {}
unsafe impl Sync for Movie {}
impl Drop for Movie {
    fn drop(&mut self) {
        if let Some(path) = &self.temporary {
            let _ = std::fs::remove_file(path);
        }
    }
}

impl Movie {
    pub fn open(path: &Path, is_temporary: bool) -> Option<Movie> {
        let _pool = Pool::new();
        let url = msg!(metal::class(c"NSURL"), "fileURLWithPath:", metal::string(path.to_str()?) => Id; Id);
        let asset = Obj::retain(msg!(metal::class(c"AVURLAsset"), "URLAssetWithURL:options:",
            url => Id, std::ptr::null_mut() => Id; Id))?;
        let list = msg!(asset.0, "tracks"; Id);
        let mut tracks = Vec::new();
        for i in 0..msg!(list, "count"; usize) {
            let track = msg!(list, "objectAtIndex:", i => usize; Id);
            tracks.extend(unsafe { describe(track) }.and_then(|format| Some(Track { object: Obj::retain(track)?, format })));
        }
        // This structure comes back through memory, which needs another function on x86-64.
        let duration = unsafe {
            let f: unsafe extern "C" fn(Id, *const c_void) -> CmTime = std::mem::transmute(objc_msgSend_stret as *const ());
            f(asset.0, metal::sel_registerName(c"duration".as_ptr()))
        };
        let temporary = is_temporary.then(|| path.to_owned());
        let movie = Movie { asset, duration: duration.units(), tracks, temporary };
        (!movie.tracks.is_empty()).then_some(movie)
    }

    /// Starts to decode a track from a point in time.
    pub fn read(&self, track: usize, output: Output, start: i64) -> Result<Reader, String> {
        let _pool = Pool::new();
        let settings = metal::new(c"NSMutableDictionary");
        let set = |key: &str, value: u32| {
            let number = msg!(metal::class(c"NSNumber"), "numberWithUnsignedInt:", value => u32; Id);
            msg!(settings.0, "setObject:forKey:", number => Id, metal::string(key) => Id; ());
        };
        match output {
            Output::Pcm { bits, float, channels, rate } => {
                set("AVFormatIDKey", code(b"lpcm"));
                set("AVSampleRateKey", rate);
                set("AVNumberOfChannelsKey", channels);
                set("AVLinearPCMBitDepthKey", bits);
                set("AVLinearPCMIsFloatKey", float as u32);
                set("AVLinearPCMIsBigEndianKey", 0);
                set("AVLinearPCMIsNonInterleaved", 0);
            }
            _ => set("PixelFormatType", match output {
                Output::Nv12 => code(b"420v"),
                Output::Yuy2 => code(b"yuvs"),
                Output::Uyvy => code(b"2vuy"),
                _ => code(b"BGRA"),
            }),
        }
        let track = &self.tracks.get(track).ok_or("no such track")?.object;
        let mut problem: Id = std::ptr::null_mut();
        let reader = Obj::retain(msg!(metal::class(c"AVAssetReader"), "assetReaderWithAsset:error:",
            self.asset.0 => Id, &mut problem => *mut Id; Id)).ok_or_else(|| metal::error(problem))?;
        let source = Obj::retain(msg!(metal::class(c"AVAssetReaderTrackOutput"),
            "assetReaderTrackOutputWithTrack:outputSettings:", track.0 => Id, settings.0 => Id; Id)).ok_or("no output")?;
        msg!(source.0, "setAlwaysCopiesSampleData:", false => bool; ());
        if !msg!(reader.0, "canAddOutput:", source.0 => Id; bool) {
            return Err("macOS cannot decode a track into the wanted format".into());
        }
        msg!(reader.0, "addOutput:", source.0 => Id; ());
        let range = CmTimeRange { start: CmTime::new(start), len: CmTime::INFINITE };
        msg!(reader.0, "setTimeRange:", range => CmTimeRange; ());
        if !msg!(reader.0, "startReading"; bool) {
            return Err(metal::error(msg!(reader.0, "error"; Id)));
        }
        Ok(Reader { reader, source, output })
    }
}

unsafe fn describe(track: Id) -> Option<Format> {
    let list = msg!(track, "formatDescriptions"; Id);
    if msg!(list, "count"; usize) == 0 {
        return None;
    }
    let description = msg!(list, "objectAtIndex:", 0 => usize; CfType);
    let codec = CMFormatDescriptionGetMediaSubType(description).to_be_bytes();
    match &metal::text(msg!(track, "mediaType"; Id))[..] {
        "vide" => {
            let size = msg!(track, "naturalSize"; Size);
            let rate = msg!(track, "nominalFrameRate"; f32);
            Some(Format::Video { codec, width: size.width as u32, height: size.height as u32, rate: (rate * 1000.0).round() as u32 })
        }
        "soun" => {
            let d = CMAudioFormatDescriptionGetStreamBasicDescription(description).as_ref()?;
            Some(Format::Audio { codec, channels: d.channels, rate: d.rate as u32 })
        }
        _ => None,
    }
}

pub struct Sample {
    pub time: i64,
    pub duration: i64,
    pub data: Vec<u8>,
}
pub struct Reader {
    reader: Obj,
    source: Obj,
    output: Output,
}
impl Reader {
    /// None at the end.
    pub fn next(&mut self) -> Option<Sample> {
        let _pool = Pool::new();
        loop {
            // Released at the end of its block.
            let sample = Obj::owned(msg!(self.source.0, "copyNextSampleBuffer"; Id))?;
            let s = sample.0 as CfType;
            let data = unsafe {
                match self.output {
                    Output::Pcm { .. } => sound(CMSampleBufferGetDataBuffer(s)),
                    _ => picture(CMSampleBufferGetImageBuffer(s), self.output),
                }
            };
            let Some(data) = data else { continue }; // only a marker
            let (time, duration) = unsafe { (CMSampleBufferGetPresentationTimeStamp(s), CMSampleBufferGetDuration(s)) };
            return Some(Sample { time: time.units(), duration: duration.units(), data });
        }
    }
}
impl Drop for Reader {
    fn drop(&mut self) {
        let _pool = Pool::new();
        msg!(self.reader.0, "cancelReading"; ());
    }
}

unsafe fn sound(block: CfType) -> Option<Vec<u8>> {
    if block.is_null() {
        return None;
    }
    let mut data = vec![0; CMBlockBufferGetDataLength(block)];
    (CMBlockBufferCopyDataBytes(block, 0, data.len(), data.as_mut_ptr()) == 0).then_some(data)
}
/// Copies the rows without the gaps between them.
unsafe fn picture(image: CfType, output: Output) -> Option<Vec<u8>> {
    #[link(name = "CoreVideo", kind = "framework")]
    extern "C" {
        fn CVPixelBufferGetWidth(b: CfType) -> usize;
    }
    const READ_ONLY: u64 = 1;
    if image.is_null() || CVPixelBufferLockBaseAddress(image, READ_ONLY) != 0 {
        return None;
    }
    let width = CVPixelBufferGetWidth(image);
    let row = match output {
        Output::Nv12 => width.next_multiple_of(2),
        Output::Yuy2 | Output::Uyvy => width.next_multiple_of(2) * 2,
        _ => width * 4,
    };
    let planes: Vec<(*const u8, usize, usize)> = if CVPixelBufferIsPlanar(image) != 0 {
        (0..CVPixelBufferGetPlaneCount(image))
            .map(|i| {
                let stride = CVPixelBufferGetBytesPerRowOfPlane(image, i);
                (CVPixelBufferGetBaseAddressOfPlane(image, i), stride, CVPixelBufferGetHeightOfPlane(image, i))
            })
            .collect()
    } else {
        vec![(CVPixelBufferGetBaseAddress(image), CVPixelBufferGetBytesPerRow(image), CVPixelBufferGetHeight(image))]
    };
    let mut data = Vec::with_capacity(planes.iter().map(|(_, _, h)| h * row).sum());
    for (start, stride, height) in planes {
        for y in 0..height {
            data.extend_from_slice(std::slice::from_raw_parts(start.add(y * stride), row.min(stride)));
        }
    }
    CVPixelBufferUnlockBaseAddress(image, READ_ONLY);
    Some(data)
}
