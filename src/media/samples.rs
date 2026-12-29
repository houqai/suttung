//! Decoded data (IMFSample with its IMFMediaBuffer objects), and files as byte streams.
use super::attributes::{with_attributes, HasStore, Store};
use super::*;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};

// --- Buffers ---

struct Contents {
    data: Box<[u8]>,
    used: usize,
}
pub struct Buffer(Mutex<Contents>);
impl Buffer {
    pub fn new(data: Vec<u8>) -> Ref<Buffer> {
        Ref::new(Buffer(Mutex::new(Contents { used: data.len(), data: data.into_boxed_slice() })))
    }
}
impl Class for Buffer {
    fn interfaces(&self) -> &'static [Interface] {
        const IMF_MEDIA_BUFFER: Guid = guid(0x045fa593, 0x8799, 0x42b8, 0xbc8d_8968c6453507);
        interfaces!(Buffer, "IMFMediaBuffer"; [IMF_MEDIA_BUFFER] {
            Lock Unlock GetCurrentLength SetCurrentLength GetMaxLength })
    }
}
/// The data never moves, so the address stays valid as long as the object.
unsafe extern "win64" fn Lock(this: This<Buffer>, out: *mut *mut u8, room: *mut u32, used: *mut u32) -> Hresult {
    let mut contents = this.0.lock().unwrap();
    *out = contents.data.as_mut_ptr();
    if !room.is_null() {
        *room = contents.data.len() as u32;
    }
    if !used.is_null() {
        *used = contents.used as u32;
    }
    S_OK
}
unsafe extern "win64" fn Unlock(_this: This<Buffer>) -> Hresult {
    S_OK
}
unsafe extern "win64" fn GetCurrentLength(this: This<Buffer>, out: *mut u32) -> Hresult {
    *out = this.0.lock().unwrap().used as u32;
    S_OK
}
unsafe extern "win64" fn SetCurrentLength(this: This<Buffer>, len: u32) -> Hresult {
    let mut contents = this.0.lock().unwrap();
    if len as usize > contents.data.len() {
        return E_INVALIDARG;
    }
    contents.used = len as usize;
    S_OK
}
unsafe extern "win64" fn GetMaxLength(this: This<Buffer>, out: *mut u32) -> Hresult {
    *out = this.0.lock().unwrap().data.len() as u32;
    S_OK
}
pub unsafe extern "win64" fn MFCreateMemoryBuffer(room: u32, out: *mut usize) -> Hresult {
    let buffer = Buffer::new(vec![0; room as usize]);
    buffer.0.lock().unwrap().used = 0;
    buffer.give_to(out);
    S_OK
}
/// `alignment` is one less than a power of two. Memory here is always aligned to 16 bytes.
pub unsafe extern "win64" fn MFCreateAlignedMemoryBuffer(room: u32, alignment: u32, out: *mut usize) -> Hresult {
    if alignment > 15 {
        complain("memory buffers of Media Foundation are aligned to 16 bytes at most");
    }
    MFCreateMemoryBuffer(room, out)
}

/// The contents of any buffer, also one of the program.
unsafe fn read_buffer(buffer: usize, out: &mut Vec<u8>) -> Hresult {
    let (mut data, mut used) = (std::ptr::null_mut::<u8>(), 0u32);
    let status = call!(buffer, 3, &mut data => *mut *mut u8, std::ptr::null_mut() => *mut u32, &mut used => *mut u32);
    if status == S_OK {
        out.extend_from_slice(std::slice::from_raw_parts(data, used as usize));
        call!(buffer, 4);
    }
    status
}

// --- Samples ---

pub struct Sample {
    store: Store,
    flags: Mutex<u32>,
    time: Mutex<Option<i64>>,
    duration: Mutex<Option<i64>>,
    buffers: Mutex<Vec<Unknown>>,
}
impl Sample {
    pub fn new(time: i64, duration: i64, data: Vec<u8>) -> Ref<Sample> {
        const CLEAN_POINT: Guid = guid(0x9cdf01d8, 0xa0f0, 0x43ba, 0xb077_eaa06cbd728e);
        let buffer = Buffer::new(data);
        Ref::new(Sample {
            store: Store::with(vec![(CLEAN_POINT, Value::Number(1))]),
            flags: Mutex::new(0),
            time: Mutex::new(Some(time)),
            duration: Mutex::new(Some(duration)),
            buffers: Mutex::new(unsafe { Unknown::new(buffer.address()) }.into_iter().collect()),
        })
    }
}
impl HasStore for Sample {
    fn store(&self) -> &Store {
        &self.store
    }
}
impl Class for Sample {
    fn interfaces(&self) -> &'static [Interface] {
        const IMF_SAMPLE: Guid = guid(0xc40a00f2, 0xb93a, 0x4d80, 0xae8c_5a1c634f58e4);
        with_attributes!(Sample, "IMFSample"; [IMF_SAMPLE] {
            GetSampleFlags SetSampleFlags GetSampleTime SetSampleTime GetSampleDuration SetSampleDuration
            GetBufferCount GetBufferByIndex ConvertToContiguousBuffer AddBuffer RemoveBufferByIndex RemoveAllBuffers
            GetTotalLength CopyToBuffer })
    }
}
pub unsafe extern "win64" fn MFCreateSample(out: *mut usize) -> Hresult {
    let sample = Sample {
        store: Store::default(),
        flags: Mutex::new(0),
        time: Mutex::new(None),
        duration: Mutex::new(None),
        buffers: Mutex::new(Vec::new()),
    };
    Ref::new(sample).give_to(out);
    S_OK
}
const MF_E_NO_SAMPLE_TIMESTAMP: Hresult = 0xc00d_36c8;
const MF_E_NO_SAMPLE_DURATION: Hresult = 0xc00d_36c9;
unsafe extern "win64" fn GetSampleFlags(this: This<Sample>, out: *mut u32) -> Hresult {
    *out = *this.flags.lock().unwrap();
    S_OK
}
unsafe extern "win64" fn SetSampleFlags(this: This<Sample>, flags: u32) -> Hresult {
    *this.flags.lock().unwrap() = flags;
    S_OK
}
unsafe extern "win64" fn GetSampleTime(this: This<Sample>, out: *mut i64) -> Hresult {
    let Some(time) = *this.time.lock().unwrap() else { return MF_E_NO_SAMPLE_TIMESTAMP };
    *out = time;
    S_OK
}
unsafe extern "win64" fn SetSampleTime(this: This<Sample>, time: i64) -> Hresult {
    *this.time.lock().unwrap() = Some(time);
    S_OK
}
unsafe extern "win64" fn GetSampleDuration(this: This<Sample>, out: *mut i64) -> Hresult {
    let Some(duration) = *this.duration.lock().unwrap() else { return MF_E_NO_SAMPLE_DURATION };
    *out = duration;
    S_OK
}
unsafe extern "win64" fn SetSampleDuration(this: This<Sample>, duration: i64) -> Hresult {
    *this.duration.lock().unwrap() = Some(duration);
    S_OK
}
unsafe extern "win64" fn GetBufferCount(this: This<Sample>, out: *mut u32) -> Hresult {
    *out = this.buffers.lock().unwrap().len() as u32;
    S_OK
}
unsafe extern "win64" fn GetBufferByIndex(this: This<Sample>, index: u32, out: *mut usize) -> Hresult {
    let Some(buffer) = this.buffers.lock().unwrap().get(index as usize).cloned() else { return E_INVALIDARG };
    *out = give_unknown(&buffer);
    S_OK
}
unsafe fn read_all(this: This<Sample>) -> Result<Vec<u8>, Hresult> {
    let buffers = this.buffers.lock().unwrap().clone();
    let mut all = Vec::new();
    for buffer in &buffers {
        let status = read_buffer(buffer.0, &mut all);
        if status != S_OK {
            return Err(status);
        }
    }
    Ok(all)
}
unsafe extern "win64" fn ConvertToContiguousBuffer(this: This<Sample>, out: *mut usize) -> Hresult {
    let count = this.buffers.lock().unwrap().len();
    if count == 0 {
        const E_UNEXPECTED: Hresult = 0x8000_ffff;
        return E_UNEXPECTED;
    }
    if count > 1 {
        let all = match read_all(this) {
            Ok(all) => Buffer::new(all),
            Err(e) => return e,
        };
        let joined = Unknown::new(all.address()).into_iter().collect();
        let old = std::mem::replace(&mut *this.buffers.lock().unwrap(), joined);
        drop(old);
    }
    if out.is_null() { S_OK } else { GetBufferByIndex(this, 0, out) }
}
unsafe extern "win64" fn AddBuffer(this: This<Sample>, buffer: usize) -> Hresult {
    let Some(buffer) = Unknown::new(buffer) else { return E_INVALIDARG };
    this.buffers.lock().unwrap().push(buffer);
    S_OK
}
unsafe extern "win64" fn RemoveBufferByIndex(this: This<Sample>, index: u32) -> Hresult {
    let mut buffers = this.buffers.lock().unwrap();
    if index as usize >= buffers.len() {
        return E_INVALIDARG;
    }
    let old = buffers.remove(index as usize);
    drop(buffers);
    drop(old);
    S_OK
}
unsafe extern "win64" fn RemoveAllBuffers(this: This<Sample>) -> Hresult {
    let old = std::mem::take(&mut *this.buffers.lock().unwrap());
    drop(old);
    S_OK
}
unsafe extern "win64" fn GetTotalLength(this: This<Sample>, out: *mut u32) -> Hresult {
    match read_all(this) {
        Ok(all) => *out = all.len() as u32,
        Err(e) => return e,
    }
    S_OK
}
unsafe extern "win64" fn CopyToBuffer(this: This<Sample>, to: usize) -> Hresult {
    let all = match read_all(this) {
        Ok(all) => all,
        Err(e) => return e,
    };
    let (mut data, mut room) = (std::ptr::null_mut::<u8>(), 0u32);
    let status = call!(to, 3, &mut data => *mut *mut u8, &mut room => *mut u32, std::ptr::null_mut() => *mut u32);
    if status != S_OK {
        return status;
    }
    let fits = all.len() <= room as usize;
    if fits {
        std::ptr::copy_nonoverlapping(all.as_ptr(), data, all.len());
    }
    call!(to, 4);
    if fits { call!(to, 6, all.len() as u32 => u32) } else { E_NOT_SUFFICIENT_BUFFER }
}

// --- Files ---

/// Where the bytes of a stream come from.
enum Origin {
    File(File),
    /// An IStream of the program.
    Stream(Unknown),
}
impl Origin {
    fn len(&mut self) -> u64 {
        if let Origin::File(file) = self {
            return file.metadata().map_or(0, |m| m.len());
        }
        let place = self.stream_position().unwrap_or(0);
        let len = self.seek(SeekFrom::End(0)).unwrap_or(0);
        let _ = self.seek(SeekFrom::Start(place));
        len
    }
}
impl Read for Origin {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        const READ: usize = 3;
        match self {
            Origin::File(file) => file.read(out),
            Origin::Stream(stream) => {
                let mut done = 0;
                let len = u32::try_from(out.len()).unwrap_or(u32::MAX);
                // At the end, this can also be S_FALSE.
                let status = unsafe { call!(stream.0, READ, out.as_mut_ptr() => *mut u8, len => u32, &mut done => *mut u32) };
                if status >> 31 != 0 { Err(std::io::ErrorKind::Other.into()) } else { Ok(done as usize) }
            }
        }
    }
}
impl Seek for Origin {
    fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
        const SEEK: usize = 5;
        match self {
            Origin::File(file) => file.seek(to),
            Origin::Stream(stream) => {
                let (from, by) = match to {
                    SeekFrom::Start(n) => (0, n as i64),
                    SeekFrom::Current(n) => (1, n),
                    SeekFrom::End(n) => (2, n),
                };
                let mut at = 0u64;
                let status = unsafe { call!(stream.0, SEEK, by => i64, from => u32, &mut at => *mut u64) };
                if status >> 31 != 0 { Err(std::io::ErrorKind::Other.into()) } else { Ok(at) }
            }
        }
    }
}
struct FileStream {
    store: Store,
    file: Mutex<Origin>,
}
impl HasStore for FileStream {
    fn store(&self) -> &Store {
        &self.store
    }
}
impl Class for FileStream {
    fn interfaces(&self) -> &'static [Interface] {
        const IMF_BYTE_STREAM: Guid = guid(0xad4c1b00, 0x4bf7, 0x422f, 0x9175_756693d9130d);
        interfaces!(FileStream, "IMFByteStream"; [IMF_BYTE_STREAM] {
            GetCapabilities GetLength "SetLength" GetCurrentPosition SetCurrentPosition IsEndOfStream ReadFrom BeginRead
            EndRead "Write" "BeginWrite" "EndWrite" SeekTo Flush Close })
    }
}
/// Only for reading.
pub unsafe extern "win64" fn MFCreateFile(
    access: u32, open: u32, _flags: u32, url: *const u16, out: *mut usize,
) -> Hresult {
    const READ: u32 = 1;
    const FAIL_IF_NOT_EXIST: u32 = 0;
    const NOT_FOUND: Hresult = 0x8007_0002;
    *out = 0;
    if access != READ || open != FAIL_IF_NOT_EXIST {
        complain("MFCreateFile only opens files for reading");
        return E_NOTIMPL;
    }
    let Some(file) = local_file(&str_w(url)).and_then(|p| File::open(p).ok()) else { return NOT_FOUND };
    Ref::new(FileStream { store: Store::default(), file: Mutex::new(Origin::File(file)) }).give_to(out);
    S_OK
}
pub unsafe extern "win64" fn MFCreateMFByteStreamOnStream(stream: usize, out: *mut usize) -> Hresult {
    *out = 0;
    let Some(stream) = Unknown::new(stream) else { return E_POINTER };
    Ref::new(FileStream { store: Store::default(), file: Mutex::new(Origin::Stream(stream)) }).give_to(out);
    S_OK
}
unsafe extern "win64" fn GetCapabilities(_this: This<FileStream>, out: *mut u32) -> Hresult {
    const READABLE: u32 = 1;
    const SEEKABLE: u32 = 4;
    *out = READABLE | SEEKABLE;
    S_OK
}
unsafe extern "win64" fn GetLength(this: This<FileStream>, out: *mut u64) -> Hresult {
    *out = this.file.lock().unwrap().len();
    S_OK
}
unsafe extern "win64" fn GetCurrentPosition(this: This<FileStream>, out: *mut u64) -> Hresult {
    *out = this.file.lock().unwrap().stream_position().unwrap_or(0);
    S_OK
}
unsafe extern "win64" fn SetCurrentPosition(this: This<FileStream>, to: u64) -> Hresult {
    if this.file.lock().unwrap().seek(SeekFrom::Start(to)).is_ok() { S_OK } else { E_INVALIDARG }
}
unsafe extern "win64" fn IsEndOfStream(this: This<FileStream>, out: *mut Bool) -> Hresult {
    let mut file = this.file.lock().unwrap();
    let len = file.len();
    *out = (file.stream_position().unwrap_or(0) >= len) as Bool;
    S_OK
}
unsafe extern "win64" fn ReadFrom(this: This<FileStream>, out: *mut u8, len: u32, done: *mut u32) -> Hresult {
    let mut file = this.file.lock().unwrap();
    let room = std::slice::from_raw_parts_mut(out, len as usize);
    let mut n = 0;
    while n < room.len() {
        match file.read(&mut room[n..]) {
            Ok(0) => break,
            Ok(more) => n += more,
            Err(_) => return E_FAIL,
        }
    }
    *done = n as u32;
    S_OK
}
/// How much BeginRead has read, for EndRead.
struct Done(u32);
const OWN_DONE: Guid = guid(0x5a7e1b0c, 0x6d1f, 0x4d5e, 0x9c55_0a5b5d2c7e14);
impl Class for Done {
    fn interfaces(&self) -> &'static [Interface] {
        interfaces!(Done, "IUnknown"; [OWN_DONE] {})
    }
}
unsafe extern "win64" fn BeginRead(
    this: This<FileStream>, out: *mut u8, len: u32, callback: usize, state: usize,
) -> Hresult {
    let mut done = 0;
    let status = ReadFrom(this, out, len, &mut done);
    if status == S_OK {
        invoke(AsyncResult::new(Ref::new(Done(done)).address(), callback, state));
    }
    status
}
unsafe extern "win64" fn EndRead(_this: This<FileStream>, result: usize, out: *mut u32) -> Hresult {
    let done = own_result(result).and_then(|r| own::<Done>(r.object_address(), &OWN_DONE));
    let Some(done) = done else { return E_INVALIDARG };
    *out = done.0;
    S_OK
}
unsafe extern "win64" fn SeekTo(this: This<FileStream>, from: u32, by: i64, _flags: u32, out: *mut u64) -> Hresult {
    const FROM_CURRENT: u32 = 1;
    let to = if from == FROM_CURRENT { SeekFrom::Current(by) } else { SeekFrom::Start(by as u64) };
    let Ok(at) = this.file.lock().unwrap().seek(to) else { return E_INVALIDARG };
    if !out.is_null() {
        *out = at;
    }
    S_OK
}
unsafe extern "win64" fn Flush(_this: This<FileStream>) -> Hresult {
    S_OK
}
unsafe extern "win64" fn Close(_this: This<FileStream>) -> Hresult {
    S_OK
}
