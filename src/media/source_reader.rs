//! Reading decoded samples one by one (IMFSourceReader). A program either waits for each
//! sample, or gives a callback. Then a thread of the reader decodes and calls it.
use super::reader::{Format, Movie, Output, Reader};
use super::samples::Sample;
use super::*;
use crate::kernel32::pool::in_thread;
use crate::thread::Blocking;
use std::collections::VecDeque;
use std::sync::Condvar;

const MF_E_INVALIDSTREAMNUMBER: Hresult = 0xc00d_36b3;
const MF_MT_DEFAULT_STRIDE: Guid = guid(0x644b4e48, 0x1e02, 0x4516, 0xb0eb_c01ca9d49ac6);
const MF_MT_SAMPLE_SIZE: Guid = guid(0xdad3ab78, 0x1990, 0x408b, 0xbce2_eba673dacc10);
const MF_MT_FIXED_SIZE_SAMPLES: Guid = guid(0xb8ebefaf, 0xb718, 0x4e04, 0xb0a9_116775e3321b);

/// Numbers that stand for streams.
const ALL_STREAMS: u32 = 0xffff_fffe;
const FIRST_AUDIO_STREAM: u32 = 0xffff_fffd;
const FIRST_VIDEO_STREAM: u32 = 0xffff_fffc;
const MEDIA_SOURCE: u32 = 0xffff_ffff;

/// Flags of a sample.
const ERROR: u32 = 1;
const END_OF_STREAM: u32 = 2;

struct Stream {
    is_selected: bool,
    native: Ref<MediaType>,
    /// What the program has chosen.
    chosen: Option<(Ref<MediaType>, Output)>,
    decoder: Option<Reader>,
    is_over: bool,
    /// The time of the last sample.
    at: i64,
}
enum Request {
    /// The number of the stream as the program has given it.
    Read(u32),
    Flush(u32),
}
#[derive(Default)]
struct Requests {
    waiting: VecDeque<Request>,
    /// The sample that is being decoded is not wanted any more.
    is_cancelled: bool,
    is_closed: bool,
}
struct Core {
    movie: Arc<Movie>,
    streams: Mutex<Vec<Stream>>,
    start: Mutex<i64>,
    callback: Option<Unknown>,
    requests: Mutex<Requests>,
    changed: Condvar,
}
struct Answer {
    status: Hresult,
    stream: u32,
    flags: u32,
    time: i64,
    sample: Option<Ref<Sample>>,
}

impl Core {
    /// The place in the list of streams.
    fn index(&self, stream: u32) -> Option<usize> {
        let first = |audio: bool| {
            self.movie.tracks.iter().position(|t| matches!(t.format, Format::Audio { .. }) == audio)
        };
        match stream {
            FIRST_AUDIO_STREAM => first(true),
            FIRST_VIDEO_STREAM => first(false),
            n => Some(n as usize).filter(|n| *n < self.movie.tracks.len()),
        }
    }
    fn read(&self, stream: u32) -> Answer {
        let failed = |status, stream| Answer { status, stream, flags: ERROR, time: 0, sample: None };
        let mut streams = self.streams.lock().unwrap();
        let index = if stream == ALL_STREAMS {
            // The one that is furthest behind.
            let open = streams.iter().enumerate().filter(|(_, s)| s.is_selected && !s.is_over);
            open.min_by_key(|(_, s)| s.at).map(|(i, _)| i).or_else(|| streams.iter().position(|s| s.is_selected))
        } else {
            self.index(stream)
        };
        let Some(index) = index else { return failed(MF_E_INVALIDSTREAMNUMBER, stream) };
        let stream = &mut streams[index];
        let mut answer = Answer { status: S_OK, stream: index as u32, flags: 0, time: 0, sample: None };
        if !stream.is_selected {
            return failed(MF_E_INVALIDREQUEST, index as u32);
        }
        if stream.is_over {
            answer.flags = END_OF_STREAM;
            return answer;
        }
        let Some((_, output)) = stream.chosen else {
            complain("samples of a movie can only be read after they are decoded");
            return failed(MF_E_INVALIDREQUEST, index as u32);
        };
        if stream.decoder.is_none() {
            match self.movie.read(index, output, *self.start.lock().unwrap()) {
                Ok(decoder) => stream.decoder = Some(decoder),
                Err(e) => {
                    complain(&format!("a movie cannot be decoded: {e}"));
                    return failed(E_FAIL, index as u32);
                }
            }
        }
        match stream.decoder.as_mut().unwrap().next() {
            Some(s) => {
                stream.at = s.time;
                answer.time = s.time;
                answer.sample = Some(Sample::new(s.time, s.duration, s.data));
            }
            None => {
                stream.is_over = true;
                answer.flags = END_OF_STREAM;
            }
        }
        answer
    }
    /// Answers the requests of a program with a callback, until the reader goes away.
    fn work(&self) {
        const ON_READ_SAMPLE: usize = 3;
        const ON_FLUSH: usize = 4;
        let Some(callback) = &self.callback else { return };
        loop {
            let request = {
                let _blocking = Blocking::enter();
                let mut requests = self.requests.lock().unwrap();
                loop {
                    if requests.is_closed {
                        return;
                    }
                    if let Some(request) = requests.waiting.pop_front() {
                        requests.is_cancelled = false;
                        break request;
                    }
                    requests = self.changed.wait(requests).unwrap();
                }
            };
            match request {
                Request::Read(stream) => {
                    let a = self.read(stream);
                    let requests = self.requests.lock().unwrap();
                    let is_wanted = !requests.is_cancelled && !requests.is_closed;
                    drop(requests);
                    if is_wanted {
                        let sample = a.sample.as_ref().map_or(0, |s| s.address());
                        unsafe {
                            call!(callback.0, ON_READ_SAMPLE, a.status => Hresult, a.stream => u32, a.flags => u32,
                                a.time => i64, sample => usize)
                        };
                    }
                }
                Request::Flush(stream) => drop(unsafe { call!(callback.0, ON_FLUSH, stream => u32) }),
            }
        }
    }
    fn request(&self, request: Request) {
        self.requests.lock().unwrap().waiting.push_back(request);
        self.changed.notify_one();
    }
}

struct SourceReader(Arc<Core>);
impl Drop for SourceReader {
    fn drop(&mut self) {
        let mut requests = self.0.requests.lock().unwrap();
        requests.is_closed = true;
        requests.waiting.clear();
        drop(requests);
        self.0.changed.notify_all();
    }
}
impl Class for SourceReader {
    fn interfaces(&self) -> &'static [Interface] {
        const IMF_SOURCE_READER: Guid = guid(0x70ae66f2, 0xc809, 0x4e4f, 0x8915_bdcb406b7993);
        interfaces!(SourceReader, "IMFSourceReader"; [IMF_SOURCE_READER] {
            GetStreamSelection SetStreamSelection GetNativeMediaType GetCurrentType SetCurrentType SetCurrentPosition
            ReadSample Flush GetServiceForStream GetPresentationAttribute })
    }
}

unsafe fn give_reader(movie: Arc<Movie>, attributes: usize, out: *mut usize) -> Hresult {
    const MF_SOURCE_READER_ASYNC_CALLBACK: Guid = guid(0x1e3dbeac, 0xbb43, 0x4c35, 0xb507_cd644464c965);
    const IMF_SOURCE_READER_CALLBACK: Guid = guid(0xdeec8d99, 0xfa1d, 0x4d82, 0x84c2_2c8969944867);
    const GET_UNKNOWN: usize = 17;
    let mut callback = 0;
    if attributes != 0 {
        let (key, id) = (&MF_SOURCE_READER_ASYNC_CALLBACK, &IMF_SOURCE_READER_CALLBACK);
        call!(attributes, GET_UNKNOWN, key => *const Guid, id => *const Guid, &mut callback => *mut usize);
    }
    let own = Unknown::new(callback);
    if callback != 0 {
        call!(callback, 2); // `own` has a reference too
    }
    let first = |audio: bool| movie.tracks.iter().position(|t| matches!(t.format, Format::Audio { .. }) == audio);
    let selected = [first(false), first(true)];
    let stream = |(i, track): (usize, &reader::Track)| Stream {
        is_selected: selected.contains(&Some(i)),
        native: MediaType::of(&track.format),
        chosen: None,
        decoder: None,
        is_over: false,
        at: 0,
    };
    let streams = movie.tracks.iter().enumerate().map(stream).collect();
    let core = Arc::new(Core {
        streams: Mutex::new(streams),
        movie,
        start: Mutex::new(0),
        callback: own,
        requests: Mutex::default(),
        changed: Condvar::new(),
    });
    if callback != 0 {
        let core = core.clone();
        in_thread(move || core.work());
    }
    Ref::new(SourceReader(core)).give_to(out);
    S_OK
}
pub unsafe extern "win64" fn MFCreateSourceReaderFromMediaSource(
    source: usize, attributes: usize, out: *mut usize,
) -> Hresult {
    *out = 0;
    let Some(source) = own::<Source>(source, &OWN_SOURCE) else {
        complain("only movies in files can be read, not sources of the program itself");
        return E_INVALIDARG;
    };
    give_reader(source.movie.clone(), attributes, out)
}
unsafe fn from_object(status: Hresult, source: usize, attributes: usize, out: *mut usize) -> Hresult {
    if status != S_OK {
        return status;
    }
    let status = MFCreateSourceReaderFromMediaSource(source, attributes, out);
    call!(source, 2);
    status
}
pub unsafe extern "win64" fn MFCreateSourceReaderFromURL(
    url: *const u16, attributes: usize, out: *mut usize,
) -> Hresult {
    let mut source = 0;
    *out = 0;
    let resolver = Ref::new(Resolver);
    let resolver = from_address(resolver.address());
    let status = CreateObjectFromURL(resolver, url, 0, 0, std::ptr::null_mut(), &mut source);
    from_object(status, source, attributes, out)
}
pub unsafe extern "win64" fn MFCreateSourceReaderFromByteStream(
    stream: usize, attributes: usize, out: *mut usize,
) -> Hresult {
    let mut source = 0;
    *out = 0;
    let resolver = Ref::new(Resolver);
    let resolver = from_address(resolver.address());
    let status =
        CreateObjectFromByteStream(resolver, stream, std::ptr::null(), 0, 0, std::ptr::null_mut(), &mut source);
    from_object(status, source, attributes, out)
}

unsafe extern "win64" fn GetStreamSelection(this: This<SourceReader>, stream: u32, out: *mut Bool) -> Hresult {
    let Some(i) = this.0.index(stream) else { return MF_E_INVALIDSTREAMNUMBER };
    *out = this.0.streams.lock().unwrap()[i].is_selected as Bool;
    S_OK
}
unsafe extern "win64" fn SetStreamSelection(this: This<SourceReader>, stream: u32, yes: Bool) -> Hresult {
    let index = this.0.index(stream);
    if index.is_none() && stream != ALL_STREAMS {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    let mut streams = this.0.streams.lock().unwrap();
    for (i, s) in streams.iter_mut().enumerate() {
        if index.is_none_or(|index| index == i) {
            s.is_selected = yes != 0;
        }
    }
    S_OK
}
unsafe extern "win64" fn GetNativeMediaType(
    this: This<SourceReader>, stream: u32, index: u32, out: *mut usize,
) -> Hresult {
    const CURRENT: u32 = 0xffff_ffff;
    let Some(i) = this.0.index(stream) else { return MF_E_INVALIDSTREAMNUMBER };
    if index != 0 && index != CURRENT {
        return MF_E_NO_MORE_TYPES;
    }
    // A copy, since the program may change it.
    let native = this.0.streams.lock().unwrap()[i].native.0.all();
    Ref::new(MediaType(Store::with(native))).give_to(out);
    S_OK
}
unsafe extern "win64" fn GetCurrentType(this: This<SourceReader>, stream: u32, out: *mut usize) -> Hresult {
    let Some(i) = this.0.index(stream) else { return MF_E_INVALIDSTREAMNUMBER };
    let streams = this.0.streams.lock().unwrap();
    let current = streams[i].chosen.as_ref().map_or(&streams[i].native, |(kind, _)| kind).0.all();
    Ref::new(MediaType(Store::with(current))).give_to(out);
    S_OK
}
unsafe extern "win64" fn SetCurrentType(
    this: This<SourceReader>, stream: u32, _reserved: usize, kind: This<MediaType>,
) -> Hresult {
    let Some(i) = this.0.index(stream) else { return MF_E_INVALIDSTREAMNUMBER };
    let Some(kind) = kind.get() else { return E_INVALIDARG };
    let format = this.0.movie.tracks[i].format;
    let Some(output) = topology::output(&kind, &format) else { return MF_E_INVALIDMEDIATYPE };
    let mut streams = this.0.streams.lock().unwrap();
    let full = complete(&kind, &streams[i].native, format, output);
    let s = &mut streams[i];
    let old = (s.chosen.replace((full, output)), s.decoder.take());
    s.is_over = false;
    drop(streams);
    drop(old);
    S_OK
}
/// The program names little more than the kind of data. The rest comes from the movie.
fn complete(wanted: &MediaType, native: &MediaType, format: Format, output: Output) -> Ref<MediaType> {
    let store = Store::with(native.0.all());
    let set = |key, value: u32| store.set(key, Value::Number(value));
    set(MF_MT_ALL_SAMPLES_INDEPENDENT, 1);
    set(MF_MT_FIXED_SIZE_SAMPLES, 1);
    match (format, output) {
        (_, Output::Pcm { bits, channels, rate, .. }) => {
            let block = channels * bits / 8;
            set(MF_MT_AUDIO_BITS_PER_SAMPLE, bits);
            set(MF_MT_AUDIO_NUM_CHANNELS, channels);
            set(MF_MT_AUDIO_SAMPLES_PER_SECOND, rate);
            set(MF_MT_AUDIO_BLOCK_ALIGNMENT, block);
            set(MF_MT_AUDIO_AVG_BYTES_PER_SECOND, block * rate);
            set(MF_MT_SAMPLE_SIZE, block);
        }
        (Format::Video { width, height, .. }, _) => {
            let even = width.next_multiple_of(2);
            let (stride, size) = match output {
                Output::Nv12 => (even, even * (height + height.div_ceil(2))),
                Output::Yuy2 | Output::Uyvy => (even * 2, even * 2 * height),
                _ => (width * 4, width * 4 * height),
            };
            set(MF_MT_DEFAULT_STRIDE, stride); // from top to bottom
            set(MF_MT_SAMPLE_SIZE, size);
        }
        _ => {}
    }
    if let Some(subtype) = wanted.0.get(&MF_MT_SUBTYPE) {
        store.set(MF_MT_SUBTYPE, subtype);
    }
    Ref::new(MediaType(store))
}
unsafe extern "win64" fn SetCurrentPosition(
    this: This<SourceReader>, _format: *const Guid, to: *const Variant,
) -> Hresult {
    if (*to).kind != vt::I8 {
        return MF_E_INVALIDREQUEST;
    }
    let to = ((*to).data[0] as i64).max(0);
    let mut streams = this.0.streams.lock().unwrap();
    *this.0.start.lock().unwrap() = to;
    for s in streams.iter_mut() {
        s.decoder = None;
        (s.is_over, s.at) = (false, to);
    }
    S_OK
}
unsafe extern "win64" fn ReadSample(
    this: This<SourceReader>, stream: u32, _control: u32, actual: *mut u32, flags: *mut u32, time: *mut i64, out: *mut usize,
) -> Hresult {
    let core = &this.0;
    if core.callback.is_some() {
        if !actual.is_null() || !flags.is_null() || !time.is_null() || !out.is_null() {
            return E_INVALIDARG;
        }
        if stream != ALL_STREAMS && core.index(stream).is_none() {
            return MF_E_INVALIDSTREAMNUMBER;
        }
        core.request(Request::Read(stream));
        return S_OK;
    }
    if flags.is_null() || out.is_null() {
        return E_POINTER;
    }
    let answer = core.read(stream);
    *flags = answer.flags;
    if !actual.is_null() {
        *actual = answer.stream;
    }
    if !time.is_null() {
        *time = answer.time;
    }
    *out = answer.sample.map_or(0, |s| s.give());
    answer.status
}
/// Drops the requests that are left. The callback hears of it after all samples before.
unsafe extern "win64" fn Flush(this: This<SourceReader>, stream: u32) -> Hresult {
    let core = &this.0;
    let index = core.index(stream);
    if index.is_none() && stream != ALL_STREAMS {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    if core.callback.is_none() {
        return S_OK;
    }
    let mut requests = core.requests.lock().unwrap();
    requests.waiting.retain(|r| match r {
        Request::Read(s) => stream != ALL_STREAMS && core.index(*s) != index,
        Request::Flush(_) => true,
    });
    requests.is_cancelled = true;
    drop(requests);
    core.request(Request::Flush(stream));
    S_OK
}
unsafe extern "win64" fn GetServiceForStream(
    _this: This<SourceReader>, _stream: u32, _service: *const Guid, _id: *const Guid, out: *mut usize,
) -> Hresult {
    *out = 0;
    MF_E_UNSUPPORTED_SERVICE
}
unsafe extern "win64" fn GetPresentationAttribute(
    this: This<SourceReader>, stream: u32, key: *const Guid, out: *mut Variant,
) -> Hresult {
    const CHARACTERISTICS: Guid = guid(0x6d23f5c8, 0xc5d7, 0x4a9b, 0x9971_5d11f8bca880);
    const CAN_SEEK_AND_PAUSE: usize = 4 | 8;
    let (kind, value) = match *key {
        MF_PD_DURATION if stream == MEDIA_SOURCE => (vt::UI8, this.0.movie.duration as usize),
        CHARACTERISTICS if stream == MEDIA_SOURCE => (vt::UI4, CAN_SEEK_AND_PAUSE),
        _ => return MF_E_ATTRIBUTENOTFOUND,
    };
    *out = Variant { kind, data: [value, 0], ..Variant::default() };
    S_OK
}
